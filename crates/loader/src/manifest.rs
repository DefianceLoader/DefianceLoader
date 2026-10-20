//! Versioned sidecar manifests, `<dll-stem>.plugin.json`.
//!
//! Discovery reads a manifest *instead of* executing the DLL, so a disabled or
//! blocked managed plugin is never loaded just to learn what it wants. The
//! manifest declares the stable plugin ID, the DLL basename, the plugin
//! version, the supported host ABI, the config group, the declared settings and
//! the hard dependencies with supported version ranges.
//!
//! Every plugin's manifest is committed beside its source, the feature
//! plugins shipped with the loader included, except Core's: the loader owns
//! Core's facts (`config::builtin`) and its manifest is generated from them. A
//! Core whose manifest is missing or disagrees with them is a packaging error,
//! not a reason to fall back to the legacy path.

use super::config::builtin::{self, Builtin};
use super::config::schema::{Restart, SettingDecl, ValueType};
use super::json::{self, Value};
use defiance_api::ABI_VERSION;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The manifest schema this loader understands. Independent of the plugin ABI
/// and the config schema.
pub const SCHEMA: u32 = 1;

/// The setting types a manifest may declare.
pub const SETTING_TYPES: [&str; 5] = ["bool", "int", "number", "choice", "text"];

/// The longest DLL basename, in bytes.
pub const DLL_MAX_LEN: usize = 128;

/// Where the published JSON Schema for manifests lives.
pub const SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/DefianceLoader/DefianceLoader/main/schema/plugin.schema.json";

/// A parsed, validated manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub schema: u32,
    pub id: String,
    pub dll: String,
    pub version: Version,
    pub abi: u32,
    pub group: String,
    pub settings: Vec<ManifestSetting>,
    pub depends: Vec<Dependency>,
    pub conflicts: Vec<String>,
    /// `multiplayer_safe`: the plugin changes nothing another player's game
    /// would need to match, so it may stay active in multiplayer. Absent means
    /// false; an active plugin without it blocks multiplayer.
    pub multiplayer_safe: bool,
    /// `hot_reload`: the plugin may be unloaded and loaded again while the game
    /// runs (development reloads). Absent means true; a plugin that changes
    /// the game only at startup declares false.
    pub hot_reload: bool,
    /// `patch_contract`: successful init must match the optional v1 expected-
    /// write export. Absent means false for older manifests.
    pub patch_contract: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ManifestSetting {
    pub key: String,
    pub ty: String,
    pub default: String,
    pub description: String,
    pub sensitive: bool,
    /// `choices`: the accepted spellings of a `choice` setting, the default
    /// among them. Empty for other types, and for a `choice` that lists none
    /// (any text is then accepted).
    pub choices: Vec<String>,
    /// `min` and `max`: the inclusive bounds of an `int` or `number` setting,
    /// the default within them. `None` leaves that side open.
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub id: String,
    pub min: Option<Version>,
    pub max: Option<Version>,
}

/// A dotted numeric version, as the product versions are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub fn parse(text: &str) -> Result<Version, String> {
        let mut parts = text.split('.');
        let mut numbers = [0u32; 3];
        let mut count = 0;
        for part in &mut parts {
            if count == 3 {
                return Err(format!("`{text}` has too many components"));
            }
            numbers[count] = part
                .parse()
                .map_err(|_| format!("`{text}` is not a dotted numeric version"))?;
            count += 1;
        }
        if count == 0 {
            return Err(format!("`{text}` is not a version"));
        }
        Ok(Version {
            major: numbers[0],
            minor: numbers[1],
            patch: numbers[2],
        })
    }
}

impl core::fmt::Display for Version {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Whether `version` is within a dependency's declared range.
pub fn satisfies(version: Version, dependency: &Dependency) -> bool {
    dependency.min.is_none_or(|min| version >= min)
        && dependency.max.is_none_or(|max| version <= max)
}

/// Strip a trailing `suffix`, ignoring ASCII case, without allocating.
fn strip_suffix_ignore_case<'a>(text: &'a str, suffix: &str) -> Option<&'a str> {
    let start = text.len().checked_sub(suffix.len())?;
    if text.is_char_boundary(start) && text[start..].eq_ignore_ascii_case(suffix) {
        Some(&text[..start])
    } else {
        None
    }
}

/// The stem of a DLL basename: a trailing `.dll` is removed regardless of case.
/// Every place that turns a filename into an identity uses this, so `Example.DLL`
/// and `example.dll` agree.
pub fn dll_stem(dll: &str) -> &str {
    strip_suffix_ignore_case(dll, ".dll").unwrap_or(dll)
}

/// The stem of a sidecar filename, or `None` when it is not `<stem>.plugin.json`
/// regardless of case. A bare `.plugin.json` (empty stem) is not a sidecar.
pub fn sidecar_stem(sidecar: &str) -> Option<&str> {
    strip_suffix_ignore_case(sidecar, ".plugin.json").filter(|stem| !stem.is_empty())
}

/// The sidecar file name for a DLL basename.
pub fn sidecar_name(dll: &str) -> String {
    format!("{}.plugin.json", dll_stem(dll))
}

/// Whether a string is a bare DLL basename: no directory, no traversal.
pub fn safe_dll(dll: &str) -> bool {
    !dll.is_empty()
        && dll.len() <= DLL_MAX_LEN
        && dll.to_ascii_lowercase().ends_with(".dll")
        && !dll.contains(['/', '\\'])
        && !dll.contains("..")
        && !dll.contains(':')
}

fn string_field(map: &[(String, Value)], key: &str) -> Result<String, String> {
    match json_object(map).get(key) {
        Some(Value::String(text)) => Ok(text.clone()),
        Some(other) => Err(format!(
            "`{key}` must be a string, not {}",
            json::kind(other)
        )),
        None => Err(format!("missing `{key}`")),
    }
}

/// Build a keyed view of an object, rejecting duplicate keys.
fn json_object(entries: &[(String, Value)]) -> std::collections::BTreeMap<String, Value> {
    let mut map = std::collections::BTreeMap::new();
    for (key, value) in entries {
        map.insert(key.clone(), value.clone());
    }
    map
}

pub fn parse(text: &str, expected_dll: &str) -> Result<Manifest, String> {
    let entries = json::parse_object(text)?;
    // Duplicate keys are a hard error: a manifest must not hide one value.
    if let Some(key) = duplicate_keys(&entries).into_iter().next() {
        return Err(format!("duplicate key `{key}`"));
    }
    let map = json_object(&entries);

    let schema = match map.get("schema") {
        Some(Value::Number(number)) if number.fract() == 0.0 => *number as u32,
        Some(_) => return Err("`schema` must be a number".into()),
        None => return Err("missing `schema`".into()),
    };
    if schema > SCHEMA {
        return Err(format!("manifest schema {schema} is newer than {SCHEMA}"));
    }

    let id = string_field(&entries, "id")?;
    if id.is_empty() {
        return Err("`id` must not be empty".into());
    }
    let dll = string_field(&entries, "dll")?;
    if !safe_dll(&dll) {
        return Err(format!("`dll` `{dll}` is not a DLL basename"));
    }
    if !dll.eq_ignore_ascii_case(expected_dll) {
        return Err(format!(
            "manifest names `{dll}` but is the sidecar for `{expected_dll}`"
        ));
    }
    let version = Version::parse(&string_field(&entries, "version")?)?;
    let abi = match map.get("abi") {
        Some(Value::Number(number)) if number.fract() == 0.0 => *number as u32,
        Some(_) => return Err("`abi` must be a number".into()),
        None => return Err("missing `abi`".into()),
    };
    let group = string_field(&entries, "group")?;
    if !builtin::safe_group(&group) {
        return Err(format!(
            "`group` `{group}` is not a safe filename component"
        ));
    }

    let mut settings = Vec::new();
    if let Some(value) = map.get("settings") {
        for item in value.as_array().ok_or("`settings` must be an array")? {
            settings.push(parse_setting(item)?);
        }
    }
    for (index, setting) in settings.iter().enumerate() {
        if settings[..index]
            .iter()
            .any(|other| other.key.eq_ignore_ascii_case(&setting.key))
        {
            return Err(format!("setting `{}` is declared twice", setting.key));
        }
    }

    let mut depends = Vec::new();
    if let Some(value) = map.get("depends") {
        for item in value.as_array().ok_or("`depends` must be an array")? {
            depends.push(parse_dependency(item)?);
        }
    }
    for (index, dependency) in depends.iter().enumerate() {
        if dependency.id.eq_ignore_ascii_case(&id) {
            return Err("a plugin cannot depend on itself".into());
        }
        if depends[..index]
            .iter()
            .any(|other| other.id.eq_ignore_ascii_case(&dependency.id))
        {
            return Err(format!("dependency `{}` is declared twice", dependency.id));
        }
    }

    let mut conflicts = Vec::new();
    if let Some(value) = map.get("conflicts") {
        for item in value.as_array().ok_or("`conflicts` must be an array")? {
            let other = item.as_str().ok_or("`conflicts` entries must be strings")?;
            if other.eq_ignore_ascii_case(&id) {
                return Err("a plugin cannot conflict with itself".into());
            }
            conflicts.push(other.to_string());
        }
    }

    let multiplayer_safe = match map.get("multiplayer_safe") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(other) => {
            return Err(format!(
                "`multiplayer_safe` must be a boolean, not {}",
                json::kind(other)
            ))
        }
    };

    let hot_reload = match map.get("hot_reload") {
        None | Some(Value::Bool(true)) => true,
        Some(Value::Bool(false)) => false,
        Some(other) => {
            return Err(format!(
                "`hot_reload` must be a boolean, not {}",
                json::kind(other)
            ))
        }
    };

    let patch_contract = match map.get("patch_contract") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(other) => {
            return Err(format!(
                "`patch_contract` must be a boolean, not {}",
                json::kind(other)
            ))
        }
    };

    if multiplayer_safe
        && builtin::NOT_MULTIPLAYER_SAFE
            .iter()
            .any(|locked| locked.eq_ignore_ascii_case(&id))
    {
        return Err(format!(
            "`{id}` changes gameplay and cannot be multiplayer_safe"
        ));
    }

    Ok(Manifest {
        schema,
        id,
        dll,
        version,
        abi,
        group,
        settings,
        depends,
        conflicts,
        multiplayer_safe,
        hot_reload,
        patch_contract,
    })
}

fn duplicate_keys(entries: &[(String, Value)]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut duplicates = Vec::new();
    for (key, _) in entries {
        if !seen.insert(key.clone()) && !duplicates.contains(key) {
            duplicates.push(key.clone());
        }
    }
    duplicates
}

fn parse_setting(value: &Value) -> Result<ManifestSetting, String> {
    let Value::Object(entries) = value else {
        return Err("a setting must be an object".into());
    };
    let entries: Vec<(String, Value)> = entries.clone();
    let key = string_field(&entries, "key")?;
    if key.is_empty() {
        return Err("a setting `key` must not be empty".into());
    }
    let ty = string_field(&entries, "type")?;
    if !SETTING_TYPES.contains(&ty.as_str()) {
        return Err(format!("setting `{key}` has unknown type `{ty}`"));
    }
    let default = string_field(&entries, "default")?;
    let description = string_field(&entries, "description")?;
    let sensitive = match json_object(&entries).get("sensitive") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(other) => {
            return Err(format!(
                "setting `{key}` `sensitive` must be a boolean, not {}",
                json::kind(other)
            ))
        }
    };
    let choices = match json_object(&entries).get("choices") {
        None => Vec::new(),
        Some(Value::Array(items)) if ty == "choice" => {
            let mut choices = Vec::new();
            for item in items {
                let Value::String(choice) = item else {
                    return Err(format!("setting `{key}` `choices` must be strings"));
                };
                choices.push(choice.clone());
            }
            if !choices.contains(&default) {
                return Err(format!(
                    "setting `{key}` default `{default}` is not one of its `choices`"
                ));
            }
            choices
        }
        Some(Value::Array(_)) => {
            return Err(format!("setting `{key}` has `choices` but is not a choice"))
        }
        Some(other) => {
            return Err(format!(
                "setting `{key}` `choices` must be an array, not {}",
                json::kind(other)
            ))
        }
    };
    let min = parse_bound(&entries, &key, &ty, "min")?;
    let max = parse_bound(&entries, &key, &ty, "max")?;
    if let (Some(min), Some(max)) = (min, max) {
        if min > max {
            return Err(format!("setting `{key}` has `min` above `max`"));
        }
    }
    if min.is_some() || max.is_some() {
        let value: f64 = default
            .trim()
            .parse()
            .map_err(|_| format!("setting `{key}` default `{default}` is not a number"))?;
        if min.is_some_and(|min| value < min) || max.is_some_and(|max| value > max) {
            return Err(format!(
                "setting `{key}` default `{default}` is outside its `min`/`max`"
            ));
        }
    }
    Ok(ManifestSetting {
        key,
        ty,
        default,
        description,
        sensitive,
        choices,
        min,
        max,
    })
}

/// The optional bound `name` (`min` or `max`) of setting `key`: a number, a
/// whole one for an `int`, and allowed only on `int` and `number` settings.
fn parse_bound(
    entries: &[(String, Value)],
    key: &str,
    ty: &str,
    name: &str,
) -> Result<Option<f64>, String> {
    match json_object(entries).get(name) {
        None => Ok(None),
        Some(Value::Number(bound)) if ty == "number" => Ok(Some(*bound)),
        Some(Value::Number(bound)) if ty == "int" && bound.fract() == 0.0 => Ok(Some(*bound)),
        Some(Value::Number(_)) if ty == "int" => {
            Err(format!("setting `{key}` `{name}` must be a whole number"))
        }
        Some(Value::Number(_)) => Err(format!(
            "setting `{key}` has `{name}` but is not an int or number"
        )),
        Some(other) => Err(format!(
            "setting `{key}` `{name}` must be a number, not {}",
            json::kind(other)
        )),
    }
}

/// The core declaration for a manifest setting. A `choice` with `choices` is
/// checked against them; one without is accepted as text. Strings are leaked,
/// for the process's life.
pub fn leak_decl(setting: &ManifestSetting) -> SettingDecl {
    let leak = |text: &str| -> &'static str { Box::leak(text.to_string().into_boxed_str()) };
    let ty = match setting.ty.as_str() {
        "bool" => ValueType::Bool,
        "int" => ValueType::Integer {
            min: setting.min.map_or(i64::MIN, |min| min as i64),
            max: setting.max.map_or(i64::MAX, |max| max as i64),
        },
        "number" => ValueType::Number {
            min: setting.min.unwrap_or(f64::MIN),
            max: setting.max.unwrap_or(f64::MAX),
        },
        "choice" if !setting.choices.is_empty() => {
            let choices: Vec<&'static str> = setting.choices.iter().map(|c| leak(c)).collect();
            ValueType::Choice(Box::leak(choices.into_boxed_slice()))
        }
        _ => ValueType::Text,
    };
    SettingDecl {
        key: leak(&setting.key),
        ty,
        default: leak(&setting.default),
        description: leak(&setting.description),
        restart: Restart::Startup,
        sensitive: setting.sensitive,
    }
}

fn parse_dependency(value: &Value) -> Result<Dependency, String> {
    let Value::Object(entries) = value else {
        return Err("a dependency must be an object".into());
    };
    let entries: Vec<(String, Value)> = entries.clone();
    let id = string_field(&entries, "id")?;
    if id.is_empty() {
        return Err("a dependency `id` must not be empty".into());
    }
    let bound = |key: &str| -> Result<Option<Version>, String> {
        match json_object(&entries).get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(Version::parse(text)?)),
            Some(other) => Err(format!(
                "`{key}` must be a version string, not {}",
                json::kind(other)
            )),
        }
    };
    Ok(Dependency {
        id,
        min: bound("min")?,
        max: bound("max")?,
    })
}

/// Render a built-in's manifest from the loader's facts about it.
pub fn render_builtin(builtin: &Builtin) -> String {
    let document = Value::Object(vec![
        ("schema".into(), Value::Number(SCHEMA as f64)),
        ("id".into(), Value::String(builtin.id.into())),
        ("dll".into(), Value::String(builtin.dll.into())),
        ("version".into(), Value::String(builtin.version.into())),
        ("abi".into(), Value::Number(ABI_VERSION as f64)),
        ("group".into(), Value::String(builtin.group.into())),
        ("settings".into(), Value::Array(Vec::new())),
        ("depends".into(), Value::Array(Vec::new())),
        ("conflicts".into(), Value::Array(Vec::new())),
        ("multiplayer_safe".into(), Value::Bool(true)),
        ("hot_reload".into(), Value::Bool(false)),
        ("patch_contract".into(), Value::Bool(builtin.patch_contract)),
    ]);
    json::render(&document)
}

/// Every built-in's `(dll basename, manifest JSON)`, for the generator.
pub fn builtin_manifests() -> Vec<(String, String)> {
    builtin::BUILTINS
        .iter()
        .map(|builtin| (builtin.dll.to_string(), render_builtin(builtin)))
        .collect()
}

/// The JSON Schema (draft 2020-12) for sidecar manifests, for editors and
/// external tooling. It is built from the constants [`parse`] uses, and it is
/// stricter than [`parse`] in one way: it rejects unknown keys, so a misspelt
/// optional key shows up in the editor instead of silently taking its default.
/// Rules the schema cannot express (no duplicate setting keys, a choice
/// default among its choices, no self-dependency) stay with [`parse`].
pub fn json_schema() -> String {
    fn s(text: &str) -> Value {
        Value::String(text.into())
    }
    /// A rule that a setting whose `type` is not one of `types` has none of
    /// the keys `keys`.
    fn only_for_types(types: &[&str], keys: &[&str]) -> Value {
        let absent = keys
            .iter()
            .map(|key| obj(vec![("not", obj(vec![("required", strings(&[key]))]))]))
            .collect();
        obj(vec![
            (
                "if",
                obj(vec![(
                    "not",
                    obj(vec![(
                        "properties",
                        obj(vec![("type", obj(vec![("enum", strings(types))]))]),
                    )]),
                )]),
            ),
            ("then", obj(vec![("allOf", Value::Array(absent))])),
        ])
    }
    fn obj(entries: Vec<(&str, Value)>) -> Value {
        Value::Object(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }
    fn strings(items: &[&str]) -> Value {
        Value::Array(items.iter().map(|item| s(item)).collect())
    }
    fn typed(ty: &str, description: &str) -> Value {
        obj(vec![("type", s(ty)), ("description", s(description))])
    }
    let version_pattern = "^[0-9]+(\\.[0-9]+){0,2}$";
    let version = obj(vec![
        ("type", s("string")),
        ("pattern", s(version_pattern)),
        (
            "description",
            s("A version: one to three dot-separated whole numbers, such as `1.2.0`."),
        ),
    ]);
    let bound = |which: &str| {
        obj(vec![
            ("type", strings(&["string", "null"])),
            ("pattern", s(version_pattern)),
            ("description", s(which)),
        ])
    };
    let setting = obj(vec![
        ("type", s("object")),
        ("required", strings(&["key", "type", "default", "description"])),
        ("additionalProperties", Value::Bool(false)),
        (
            "properties",
            obj(vec![
                (
                    "key",
                    obj(vec![
                        ("type", s("string")),
                        ("minLength", Value::Number(1.0)),
                        (
                            "description",
                            s("The setting's key in the plugin ID's section of settings.ini. Unique, ignoring case."),
                        ),
                    ]),
                ),
                (
                    "type",
                    obj(vec![
                        ("enum", strings(&SETTING_TYPES)),
                        ("description", s("The value type the config editor offers.")),
                    ]),
                ),
                (
                    "default",
                    typed("string", "The default value, written as it would appear in the config file."),
                ),
                ("description", typed("string", "Shown beside the setting in the config editor.")),
                (
                    "sensitive",
                    typed("boolean", "Hide the value in reports and logs. Absent means false."),
                ),
                (
                    "choices",
                    obj(vec![
                        ("type", s("array")),
                        ("items", obj(vec![("type", s("string"))])),
                        (
                            "description",
                            s("The allowed values of a `choice` setting; must include the default."),
                        ),
                    ]),
                ),
                (
                    "min",
                    typed("number", "The lowest value of an `int` or `number` setting, inclusive; whole for an `int`."),
                ),
                (
                    "max",
                    typed("number", "The highest value of an `int` or `number` setting, inclusive; whole for an `int`."),
                ),
            ]),
        ),
        (
            "allOf",
            Value::Array(vec![
                only_for_types(&["choice"], &["choices"]),
                only_for_types(&["int", "number"], &["min", "max"]),
            ]),
        ),
    ]);
    let dependency = obj(vec![
        ("type", s("object")),
        ("required", strings(&["id"])),
        ("additionalProperties", Value::Bool(false)),
        (
            "properties",
            obj(vec![
                (
                    "id",
                    obj(vec![
                        ("type", s("string")),
                        ("minLength", Value::Number(1.0)),
                        ("description", s("The ID of the plugin this one needs.")),
                    ]),
                ),
                (
                    "min",
                    bound("The lowest supported version, inclusive. Null or absent means any."),
                ),
                (
                    "max",
                    bound("The highest supported version, inclusive. Null or absent means any."),
                ),
            ]),
        ),
    ]);
    let group_pattern = format!(
        "^(?!\\.)(?!.*\\.\\.)(?!.*\\.$)[A-Za-z0-9_.-]{{1,{}}}$",
        builtin::GROUP_MAX_LEN
    );
    // `.dll` takes four of the basename's bytes.
    let dll_pattern = format!(
        "^(?!.*\\.\\.)[^/\\\\:]{{1,{}}}\\.[Dd][Ll][Ll]$",
        DLL_MAX_LEN - 4
    );
    let document = obj(vec![
        ("$schema", s("https://json-schema.org/draft/2020-12/schema")),
        ("$id", s(SCHEMA_URL)),
        ("title", s("DefianceLoader plugin manifest")),
        (
            "description",
            s("The sidecar manifest `<dll-stem>.plugin.json` beside a plugin DLL. Generated by `mise run manifest-schema`; do not hand edit."),
        ),
        ("type", s("object")),
        ("required", strings(&["schema", "id", "dll", "version", "abi", "group"])),
        ("additionalProperties", Value::Bool(false)),
        (
            "properties",
            obj(vec![
                ("$schema", typed("string", "This schema's location, for editors.")),
                (
                    "schema",
                    obj(vec![
                        ("type", s("integer")),
                        ("minimum", Value::Number(1.0)),
                        ("maximum", Value::Number(SCHEMA as f64)),
                        ("description", s("The manifest format version.")),
                    ]),
                ),
                (
                    "id",
                    obj(vec![
                        ("type", s("string")),
                        ("minLength", Value::Number(1.0)),
                        (
                            "description",
                            s("The stable plugin ID, namespaced by author: `author.plugin`."),
                        ),
                    ]),
                ),
                (
                    "dll",
                    obj(vec![
                        ("type", s("string")),
                        ("pattern", s(&dll_pattern)),
                        (
                            "description",
                            s("The plugin DLL's basename. Must match the DLL beside the manifest, ignoring case."),
                        ),
                    ]),
                ),
                ("version", version.clone()),
                (
                    "abi",
                    obj(vec![
                        ("type", s("integer")),
                        ("minimum", Value::Number(1.0)),
                        (
                            "description",
                            s(&format!(
                                "The plugin ABI the DLL was built for (`DEFIANCE_ABI_VERSION`). The current ABI is {ABI_VERSION}."
                            )),
                        ),
                    ]),
                ),
                (
                    "group",
                    obj(vec![
                        ("type", s("string")),
                        ("pattern", s(&group_pattern)),
                        (
                            "description",
                            s("Legacy config file stem, retained for migration and compatibility. Current settings use the plugin ID as a section in settings.ini."),
                        ),
                    ]),
                ),
                (
                    "settings",
                    obj(vec![
                        ("type", s("array")),
                        ("items", setting),
                        ("description", s("The settings the config editor shows for this plugin.")),
                    ]),
                ),
                (
                    "depends",
                    obj(vec![
                        ("type", s("array")),
                        ("items", dependency),
                        (
                            "description",
                            s("Plugins that must be active, with supported version ranges."),
                        ),
                    ]),
                ),
                (
                    "conflicts",
                    obj(vec![
                        ("type", s("array")),
                        ("items", obj(vec![("type", s("string"))])),
                        ("description", s("IDs of plugins that cannot be active with this one.")),
                    ]),
                ),
                (
                    "multiplayer_safe",
                    typed(
                        "boolean",
                        "The plugin changes nothing another player's game would need to match. Absent means false: an active plugin without it blocks multiplayer.",
                    ),
                ),
                (
                    "hot_reload",
                    typed(
                        "boolean",
                        "The plugin may be unloaded and loaded again while the game runs (development reloads). Absent means true; a plugin that changes the game only at startup declares false.",
                    ),
                ),
                (
                    "patch_contract",
                    typed(
                        "boolean",
                        "A successful init must match the plugin's optional v1 expected-write export. Absent means false.",
                    ),
                ),
            ]),
        ),
    ]);
    json::render(&document)
}

/// Whether a packaged built-in's version is in the release series the loader
/// names: the same major and minor, any patch. A patch release of one plugin
/// then loads under a loader built for a neighbouring patch, in either
/// direction; every field the loader acts on is still checked exactly.
fn same_series(version: Version, table: &str) -> bool {
    Version::parse(table)
        .is_ok_and(|table| (version.major, version.minor) == (table.major, table.minor))
}

/// Check a packaged built-in manifest against the loader's facts. Any
/// disagreement is a packaging error rather than a silent downgrade, except a
/// patch-level version difference (see [`same_series`]).
pub fn check_builtin(manifest: &Manifest, builtin: &Builtin) -> Result<(), String> {
    if manifest.abi != ABI_VERSION {
        return Err(format!(
            "manifest ABI {} is not {ABI_VERSION}",
            manifest.abi
        ));
    }
    if manifest.id != builtin.id {
        return Err(format!(
            "manifest id `{}` is not built-in `{}`",
            manifest.id, builtin.id
        ));
    }
    if !same_series(manifest.version, builtin.version) {
        return Err(format!(
            "manifest version {} is not in the {} series",
            manifest.version, builtin.version
        ));
    }
    if !manifest.dll.eq_ignore_ascii_case(builtin.dll) {
        return Err(format!(
            "manifest dll `{}` is not `{}`",
            manifest.dll, builtin.dll
        ));
    }
    if manifest.group != builtin.group {
        return Err(format!(
            "manifest group `{}` is not `{}`",
            manifest.group, builtin.group
        ));
    }
    if manifest.hot_reload {
        return Err("manifest hot_reload true is not false".into());
    }
    if manifest.patch_contract != builtin.patch_contract {
        return Err(format!(
            "manifest patch_contract {} is not {}",
            manifest.patch_contract, builtin.patch_contract
        ));
    }
    if !manifest.multiplayer_safe {
        return Err("manifest multiplayer_safe false is not true".into());
    }
    if let Some(dependency) = manifest.depends.first() {
        return Err(format!("manifest depends on `{}`", dependency.id));
    }
    if let Some(setting) = manifest.settings.first() {
        return Err(format!("manifest declares setting `{}`", setting.key));
    }
    Ok(())
}

/// One plugin DLL found in the discovery directory, with what its manifest (or
/// its absence) says about it. Discovery never loads a DLL.
#[derive(Debug, Clone)]
pub struct Entry {
    pub dll: String,
    pub path: PathBuf,
    pub builtin: Option<&'static Builtin>,
    pub manifest: Option<Manifest>,
    /// Why the node cannot be used, if the manifest is missing or invalid.
    pub error: Option<String>,
    /// A file that is present but deliberately not loaded (obsolete pilot).
    pub ignored: Option<String>,
}

impl Entry {
    /// The stable identity: a manifest's plugin ID, else the DLL stem. The
    /// stem is only a display identity for a legacy plugin.
    pub fn id(&self) -> String {
        match &self.manifest {
            Some(manifest) => manifest.id.clone(),
            None => dll_stem(&self.dll).to_string(),
        }
    }

    pub fn is_legacy(&self) -> bool {
        self.manifest.is_none()
            && self.builtin.is_none()
            && self.error.is_none()
            && self.ignored.is_none()
    }
}

/// The plugin directory as one scan found it: every plugin DLL, paired with
/// its sidecar manifest when one is present, and the discovery warnings
/// (orphan manifests and the obsolete pilot).
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub warnings: Vec<String>,
}

/// Scan `dir` once. Configuration loading calls this and keeps the result in
/// its snapshot ([`crate::config::Snapshot::catalog`]), which startup planning
/// then uses, so settings and plan come from the same files. Each pair is
/// validated here (built-in packaging, schema, DLL agreement).
pub fn catalog(dir: &Path) -> Catalog {
    let mut entries = Vec::new();
    let mut warnings = Vec::new();
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(e) => {
            warnings.push(format!("no plugin directory {}: {e}", dir.display()));
            return Catalog { entries, warnings };
        }
    };
    let mut files: Vec<PathBuf> = listing.flatten().map(|entry| entry.path()).collect();
    files.sort();
    let mut seen_manifests: BTreeSet<String> = BTreeSet::new();
    for path in &files {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if sidecar_stem(&name).is_some() {
            seen_manifests.insert(name.to_ascii_lowercase());
        }
    }

    for path in files {
        let dll = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if !dll.to_ascii_lowercase().ends_with(".dll") {
            continue;
        }
        if dll.eq_ignore_ascii_case("defiance_plugin_pickup.dll") {
            warnings.push(
                "obsolete pickup pilot ignored; use defiance_plugin_feature_pickup.dll".into(),
            );
            entries.push(Entry {
                dll,
                path,
                builtin: None,
                manifest: None,
                error: None,
                ignored: Some("obsolete pickup pilot".into()),
            });
            continue;
        }
        let builtin = builtin::by_dll(&dll);
        let sidecar = dir.join(sidecar_name(&dll));
        let mut entry = Entry {
            dll: dll.clone(),
            path,
            builtin,
            manifest: None,
            error: None,
            ignored: None,
        };
        if sidecar.is_file() {
            seen_manifests.remove(&sidecar_name(&dll).to_ascii_lowercase());
            match std::fs::read_to_string(&sidecar) {
                Ok(text) => match parse(&text, &dll) {
                    Ok(parsed) => {
                        if let Some(builtin) = builtin {
                            if let Err(e) = check_builtin(&parsed, builtin) {
                                entry.error = Some(format!("packaging error: {e}"));
                            }
                        }
                        entry.manifest = Some(parsed);
                    }
                    Err(e) => entry.error = Some(format!("{}: {e}", sidecar.display())),
                },
                Err(e) => entry.error = Some(format!("{}: {e}", sidecar.display())),
            }
        } else if builtin.is_some() {
            entry.error = Some(format!(
                "{} is a managed built-in but has no {}",
                dll,
                sidecar_name(&dll)
            ));
        }
        entries.push(entry);
    }

    for orphan in seen_manifests {
        warnings.push(format!("{orphan} has no matching DLL; ignored"));
    }
    Catalog { entries, warnings }
}

/// Scan each of `dirs` in order (the plugins folder, then
/// [`crate::config::Paths::extra_plugin_dirs`]) and merge the results. A plugin
/// whose id (compared without case) an earlier folder already supplied is
/// refused: it is left out of the catalog, so it neither loads nor blocks the
/// first copy, and a warning names both files. Duplicates within one folder
/// stay in the catalog, where planning blocks every copy, as it always has.
pub fn catalog_dirs(dirs: &[PathBuf]) -> Catalog {
    let mut merged = Catalog::default();
    for dir in dirs {
        let scanned = catalog(dir);
        let earlier: BTreeMap<String, PathBuf> = merged
            .entries
            .iter()
            .map(|entry| (entry.id().to_ascii_lowercase(), entry.path.clone()))
            .collect();
        for entry in scanned.entries {
            match earlier.get(&entry.id().to_ascii_lowercase()) {
                Some(first) => merged.warnings.push(format!(
                    "duplicate plugin id `{}`: {} is refused; {} is used (it was found \
                     first). Remove one copy.",
                    entry.id(),
                    entry.path.display(),
                    first.display()
                )),
                None => merged.entries.push(entry),
            }
        }
        merged.warnings.extend(scanned.warnings);
    }
    merged
}

/// The committed manifests of the feature plugins shipped with the loader, as
/// `(dll basename, manifest JSON)`, for tests that plan or reload them.
#[cfg(any(test, feature = "test-host"))]
pub(crate) const FEATURE_MANIFESTS: &[(&str, &str)] = &[
    (
        "defiance_plugin_feature_ammunition.dll",
        include_str!("../../../plugins/ammunition/defiance_plugin_feature_ammunition.plugin.json"),
    ),
    (
        "defiance_plugin_feature_attack.dll",
        include_str!("../../../plugins/attack/defiance_plugin_feature_attack.plugin.json"),
    ),
    (
        "defiance_plugin_feature_diagnostics.dll",
        include_str!("../../../plugins/diagnostics/defiance_plugin_feature_diagnostics.plugin.json"),
    ),
    (
        "defiance_plugin_feature_firing.dll",
        include_str!("../../../plugins/firing/defiance_plugin_feature_firing.plugin.json"),
    ),
    (
        "defiance_plugin_feature_garrison.dll",
        include_str!("../../../plugins/garrison/defiance_plugin_feature_garrison.plugin.json"),
    ),
    (
        "defiance_plugin_feature_movement.dll",
        include_str!("../../../plugins/movement/defiance_plugin_feature_movement.plugin.json"),
    ),
    (
        "defiance_plugin_feature_performance.dll",
        include_str!("../../../plugins/performance/defiance_plugin_feature_performance.plugin.json"),
    ),
    (
        "defiance_plugin_feature_pickup.dll",
        include_str!("../../../plugins/pickup/defiance_plugin_feature_pickup.plugin.json"),
    ),
    (
        "defiance_plugin_feature_posture.dll",
        include_str!("../../../plugins/posture/defiance_plugin_feature_posture.plugin.json"),
    ),
    (
        "defiance_plugin_feature_preview_weapon.dll",
        include_str!("../../../plugins/preview-weapon/defiance_plugin_feature_preview_weapon.plugin.json"),
    ),
    (
        "defiance_plugin_feature_selection.dll",
        include_str!("../../../plugins/selection/defiance_plugin_feature_selection.plugin.json"),
    ),
    (
        "defiance_plugin_feature_vehicle_special_fire.dll",
        include_str!("../../../plugins/vehicle-special-fire/defiance_plugin_feature_vehicle_special_fire.plugin.json"),
    ),
];

/// The committed manifest of the shipped feature plugin `dll`, parsed.
#[cfg(any(test, feature = "test-host"))]
pub(crate) fn feature_manifest(dll: &str) -> Option<Manifest> {
    FEATURE_MANIFESTS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(dll))
        .map(|(name, json)| parse(json, name).unwrap_or_else(|e| panic!("{name}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::builtin::BUILTINS;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    /// Every committed `*.plugin.json` under `plugins/` and `examples/`.
    fn committed_manifests() -> Vec<PathBuf> {
        fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    if name != "target" && !name.starts_with('.') {
                        walk(&path, found);
                    }
                } else if name.ends_with(".plugin.json") {
                    found.push(path);
                }
            }
        }
        let mut found = Vec::new();
        walk(&repo_root().join("plugins"), &mut found);
        walk(&repo_root().join("examples"), &mut found);
        found.sort();
        found
    }

    fn object_keys(value: &Value) -> Vec<String> {
        match value {
            Value::Object(entries) => entries.iter().map(|(k, _)| k.clone()).collect(),
            _ => Vec::new(),
        }
    }

    fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
        let Value::Object(entries) = value else {
            panic!("not an object looking up `{key}`");
        };
        &entries
            .iter()
            .find(|(k, _)| k == key)
            .unwrap_or_else(|| panic!("no `{key}`"))
            .1
    }

    fn string_list(value: &Value) -> Vec<String> {
        let Value::Array(items) = value else {
            panic!("not an array");
        };
        items
            .iter()
            .map(|item| match item {
                Value::String(text) => text.clone(),
                other => panic!("not a string: {}", json::kind(other)),
            })
            .collect()
    }

    #[test]
    fn committed_json_schema_is_generated() {
        let path = repo_root().join("schema/plugin.schema.json");
        let committed = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            committed == json_schema(),
            "{} is stale: run `mise run manifest-schema`",
            path.display()
        );
    }

    /// The schema and the parser agree on every committed manifest: each one
    /// the parser accepts uses only keys the schema declares and has every key
    /// the schema requires. The schema's patterns are checked by editors, not
    /// here; the constants they are built from are shared with [`parse`].
    #[test]
    fn json_schema_agrees_with_committed_manifests() {
        let schema = json::parse_object(&json_schema()).unwrap();
        let schema = Value::Object(schema);
        let top = field(&schema, "properties");
        let top_keys = object_keys(top);
        let top_required = string_list(field(&schema, "required"));
        let setting = field(field(top, "settings"), "items");
        let setting_keys = object_keys(field(setting, "properties"));
        let setting_required = string_list(field(setting, "required"));
        let dependency = field(field(top, "depends"), "items");
        let dependency_keys = object_keys(field(dependency, "properties"));
        let types = string_list(field(field(field(setting, "properties"), "type"), "enum"));
        assert_eq!(types, SETTING_TYPES);

        let manifests = committed_manifests();
        assert!(manifests.len() > 10, "found only {manifests:?}");
        for path in manifests {
            let text = std::fs::read_to_string(&path).unwrap();
            let dll = format!(
                "{}.dll",
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .trim_end_matches(".plugin.json")
            );
            parse(&text, &dll).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let document = Value::Object(json::parse_object(&text).unwrap());
            let keys = object_keys(&document);
            for key in &keys {
                assert!(
                    top_keys.contains(key),
                    "{}: `{key}` not in schema",
                    path.display()
                );
            }
            for key in &top_required {
                assert!(keys.contains(key), "{}: missing `{key}`", path.display());
            }
            let Value::Object(entries) = &document else {
                unreachable!()
            };
            for (key, value) in entries {
                let (allowed, required): (&[String], &[String]) = match key.as_str() {
                    "settings" => (&setting_keys, &setting_required),
                    "depends" => (&dependency_keys, &["id".to_string()]),
                    _ => continue,
                };
                let Value::Array(items) = value else { continue };
                for item in items {
                    let item_keys = object_keys(item);
                    for k in &item_keys {
                        assert!(
                            allowed.contains(k),
                            "{}: {key} `{k}` not in schema",
                            path.display()
                        );
                    }
                    for k in required {
                        assert!(
                            item_keys.contains(k),
                            "{}: {key} missing `{k}`",
                            path.display()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn json_schema_patterns_match_the_parser_limits() {
        let schema = json_schema();
        assert!(schema.contains(&format!("{{1,{}}}", builtin::GROUP_MAX_LEN)));
        assert!(schema.contains(&format!("{{1,{}}}", DLL_MAX_LEN - 4)));
        assert!(schema.contains(&format!("\"maximum\": {SCHEMA}")));
        for group in ["a", "author.plugin", "a-b_c"] {
            assert!(builtin::safe_group(group), "{group}");
        }
        assert!(!builtin::safe_group(
            &"a".repeat(builtin::GROUP_MAX_LEN + 1)
        ));
        assert!(safe_dll(&format!("{}.dll", "a".repeat(DLL_MAX_LEN - 4))));
        assert!(!safe_dll(&format!("{}.dll", "a".repeat(DLL_MAX_LEN - 3))));
    }

    /// A hand-written manifest with the real ABI, so a version bump cannot make
    /// a rejection test pass for an accidental ABI mismatch.
    fn with_host_abi(json: &str) -> String {
        json.replace("\"abi\":5", &format!("\"abi\":{ABI_VERSION}"))
    }

    #[test]
    fn shipped_gameplay_plugins_cannot_claim_multiplayer_safety() {
        let manifest = |id: &str, safe: &str| {
            with_host_abi(&format!(
                r#"{{"schema":1,"id":"{id}","dll":"x.dll","version":"1.0.0","abi":5,"group":"g","multiplayer_safe":{safe}}}"#
            ))
        };
        for &id in builtin::NOT_MULTIPLAYER_SAFE {
            let error = parse(&manifest(id, "true"), "x.dll").unwrap_err();
            assert!(
                error.contains("cannot be multiplayer_safe"),
                "{id}: {error}"
            );
            assert!(
                !parse(&manifest(id, "false"), "x.dll")
                    .unwrap()
                    .multiplayer_safe,
                "{id}"
            );
        }
        assert!(
            parse(&manifest("author.display", "true"), "x.dll")
                .unwrap()
                .multiplayer_safe
        );
        assert!(parse(&manifest("author.display", "1"), "x.dll").is_err());
    }

    /// Every committed plugin manifest either declares `multiplayer_safe`, is
    /// locked out of it by [`builtin::NOT_MULTIPLAYER_SAFE`], or is exempt
    /// below, so a new gameplay plugin cannot ship without a decision.
    #[test]
    fn every_committed_plugin_decides_multiplayer_safety() {
        // Private test plugins, never packaged (`tools/package.py`).
        const PRIVATE: &[&str] = &["lbox-cover", "testing-god-mode"];
        // Shipped plugins that change only what the local player sees.
        const DISPLAY_ONLY: &[&str] = &["defiance.cover-markers"];

        let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let mut ids = BTreeSet::new();
        for folder in std::fs::read_dir(&plugins).unwrap() {
            let folder = folder.unwrap().path();
            let name = folder.file_name().unwrap().to_string_lossy().into_owned();
            if PRIVATE.contains(&name.as_str()) {
                continue;
            }
            for file in std::fs::read_dir(&folder).unwrap() {
                let file = file.unwrap().path();
                let file_name = file.file_name().unwrap().to_string_lossy().into_owned();
                let Some(stem) = file_name.strip_suffix(".plugin.json") else {
                    continue;
                };
                let text = std::fs::read_to_string(&file).unwrap();
                let manifest = parse(&text, &format!("{stem}.dll"))
                    .unwrap_or_else(|e| panic!("{}: {e}", file.display()));
                let locked = builtin::NOT_MULTIPLAYER_SAFE.contains(&manifest.id.as_str());
                assert!(
                    manifest.multiplayer_safe
                        || locked
                        || DISPLAY_ONLY.contains(&manifest.id.as_str()),
                    "{}: `{}` neither declares multiplayer_safe nor is listed in \
                     NOT_MULTIPLAYER_SAFE",
                    file.display(),
                    manifest.id
                );
                ids.insert(manifest.id);
            }
        }
        for &id in builtin::NOT_MULTIPLAYER_SAFE.iter().chain(DISPLAY_ONLY) {
            assert!(
                ids.contains(id),
                "{id} has no committed manifest under plugins/"
            );
        }
    }

    #[test]
    fn committed_feature_manifests_parse_and_are_ordinary_plugins() {
        let mut ids = Vec::new();
        for (dll, json) in FEATURE_MANIFESTS {
            let manifest = parse(json, dll).unwrap_or_else(|e| panic!("{dll}: {e}"));
            assert!(builtin::by_dll(dll).is_none(), "{dll}");
            assert_eq!(manifest.abi, ABI_VERSION, "{dll}");
            assert!(builtin::safe_group(&manifest.group), "{dll}");
            assert!(builtin::GROUPS.contains(&manifest.group.as_str()), "{dll}");
            assert_eq!(
                manifest.settings.first().map(|s| s.key.as_str()),
                Some("enabled"),
                "{dll}"
            );
            assert_eq!(
                manifest.multiplayer_safe,
                !builtin::NOT_MULTIPLAYER_SAFE.contains(&manifest.id.as_str()),
                "{dll}"
            );
            ids.push(manifest.id);
        }
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len());
    }

    #[test]
    fn generated_manifests_parse_and_match_the_table() {
        for builtin in BUILTINS {
            let json = render_builtin(builtin);
            let manifest =
                parse(&json, builtin.dll).unwrap_or_else(|e| panic!("{}: {e}\n{json}", builtin.id));
            check_builtin(&manifest, builtin).unwrap_or_else(|e| panic!("{}: {e}", builtin.id));
            assert_eq!(manifest.abi, ABI_VERSION);
        }
    }

    #[test]
    fn a_builtin_accepts_any_patch_in_its_series() {
        let builtin = builtin::find(builtin::CORE_ID).unwrap();
        let table = Version::parse(builtin.version).unwrap();
        let mut manifest = parse(&render_builtin(builtin), builtin.dll).unwrap();
        let checked = |manifest: &Manifest| check_builtin(manifest, builtin);
        for patch in [0, table.patch + 1, table.patch + 20] {
            manifest.version = Version { patch, ..table };
            checked(&manifest).unwrap_or_else(|e| panic!("{}: {e}", manifest.version));
        }
        for version in [
            Version {
                minor: table.minor + 1,
                ..table
            },
            Version {
                major: table.major + 1,
                ..table
            },
        ] {
            manifest.version = version;
            let error = checked(&manifest).unwrap_err();
            assert!(error.contains("series"), "{version}: {error}");
        }
    }

    #[test]
    fn a_dll_that_is_not_a_basename_is_refused() {
        let json = render_builtin(&BUILTINS[0]);
        assert!(parse(&json.replace(BUILTINS[0].dll, "../evil.dll"), "../evil.dll").is_err());
    }

    #[test]
    fn moving_action_sidecars_parse_with_the_loader() {
        let sidecars = [
            ("defiance_plugin_moving_actions.dll", include_str!("../../../plugins/moving-actions/defiance_plugin_moving_actions.plugin.json")),
            ("defiance_plugin_moving_actions_animation.dll", include_str!("../../../plugins/moving-actions-animation/defiance_plugin_moving_actions_animation.plugin.json")),
            ("defiance_plugin_moving_actions_sync.dll", include_str!("../../../plugins/moving-actions-sync/defiance_plugin_moving_actions_sync.plugin.json")),
            ("defiance_plugin_moving_actions_render_sync.dll", include_str!("../../../plugins/moving-actions-render-sync/defiance_plugin_moving_actions_render_sync.plugin.json")),
            ("defiance_plugin_moving_grenades.dll", include_str!("../../../plugins/moving-grenades/defiance_plugin_moving_grenades.plugin.json")),
        ];
        let movement = parse(sidecars[0].1, sidecars[0].0).unwrap();
        for (index, (dll, text)) in sidecars.into_iter().enumerate() {
            let manifest = parse(text, dll).unwrap_or_else(|e| panic!("{dll}: {e}"));
            assert_eq!(manifest.abi, ABI_VERSION);
            if index != 0 {
                let on_movement: Vec<_> = manifest
                    .depends
                    .iter()
                    .filter(|d| d.id == movement.id)
                    .collect();
                assert_eq!(on_movement.len(), 1, "{dll}");
                assert!(satisfies(movement.version, on_movement[0]), "{dll}");
            }
        }
    }

    #[test]
    fn vehicle_braking_examples_are_valid_managed_plugins() {
        let examples = [
            (
                "rust",
                include_str!("../../../examples/vehicle-braking/rust/defiance_example_vehicle_braking_rust.plugin.json"),
            ),
            (
                "cpp",
                include_str!("../../../examples/vehicle-braking/cpp/defiance_example_vehicle_braking_cpp.plugin.json"),
            ),
        ];
        for (language, text) in examples {
            let dll = format!("defiance_example_vehicle_braking_{language}.dll");
            let manifest = parse(text, &dll).unwrap();
            assert_eq!(manifest.id, format!("example.vehicle-braking.{language}"));
            assert_eq!(manifest.group, "examples");
            assert_eq!(manifest.abi, ABI_VERSION);
            assert!(manifest.patch_contract);
            assert!(!manifest.hot_reload);
            assert!(!manifest.multiplayer_safe);
            // Both reach Core's sites service.
            let depends: Vec<&str> = manifest.depends.iter().map(|d| d.id.as_str()).collect();
            assert_eq!(depends, ["defiance.core"]);
            let peer = if language == "rust" { "cpp" } else { "rust" };
            assert_eq!(
                manifest.conflicts,
                [
                    format!("example.vehicle-braking.{peer}"),
                    "defiance.vehicle-arrival".to_string(),
                ]
            );
            let setting = manifest
                .settings
                .iter()
                .find(|setting| setting.key == "braking_window_percent")
                .unwrap();
            assert_eq!(setting.ty, "int");
            assert_eq!(setting.default, "50");
        }
    }

    #[test]
    fn sidecar_names_strip_the_dll_suffix() {
        assert_eq!(
            sidecar_name("defiance_plugin_core.dll"),
            "defiance_plugin_core.plugin.json"
        );
    }

    #[test]
    fn mixed_case_extensions_share_one_interpretation() {
        // Discovery accepts `.DLL`; the sidecar for it must be the same file as
        // for the lowercase basename, and the stem must come back unchanged.
        assert_eq!(sidecar_name("Example.DLL"), "Example.plugin.json");
        assert_eq!(sidecar_name("EXAMPLE.Dll"), "EXAMPLE.plugin.json");
        assert_eq!(dll_stem("Example.DLL"), "Example");
        assert_eq!(sidecar_stem("Example.PLUGIN.JSON"), Some("Example"));
        assert_eq!(sidecar_stem("Example.plugin.json"), Some("Example"));
        assert_eq!(sidecar_stem(".plugin.json"), None);
        assert_eq!(sidecar_stem("Example.txt"), None);
    }

    #[test]
    fn duplicate_keys_are_refused() {
        let json = r#"{"schema":1,"schema":2,"id":"x","dll":"x.dll","version":"1.0.0","abi":5,"group":"g"}"#;
        assert!(parse(&with_host_abi(json), "x.dll")
            .unwrap_err()
            .contains("duplicate key"));
    }

    #[test]
    fn a_newer_manifest_schema_is_refused() {
        let json = r#"{"schema":99,"id":"x","dll":"x.dll","version":"1.0.0","abi":5,"group":"g"}"#;
        assert!(parse(&with_host_abi(json), "x.dll")
            .unwrap_err()
            .contains("newer"));
    }

    #[test]
    fn version_ranges_are_checked() {
        let dependency = Dependency {
            id: "a".into(),
            min: Some(Version::parse("0.3.0").unwrap()),
            max: Some(Version::parse("1.0.0").unwrap()),
        };
        assert!(satisfies(Version::parse("0.3.0").unwrap(), &dependency));
        assert!(satisfies(Version::parse("1.0.0").unwrap(), &dependency));
        assert!(!satisfies(Version::parse("0.2.9").unwrap(), &dependency));
        assert!(!satisfies(Version::parse("1.0.1").unwrap(), &dependency));
    }

    fn parse_setting_json(setting: &str) -> Result<Manifest, String> {
        let json = format!(
            r#"{{"schema":1,"id":"x","dll":"x.dll","version":"1.0.0","abi":5,"group":"g","settings":[{setting}]}}"#
        );
        parse(&with_host_abi(&json), "x.dll")
    }

    #[test]
    fn setting_bounds_reach_the_declaration() {
        let manifest = parse_setting_json(
            r#"{"key":"n","type":"int","default":"4","min":3,"max":42,"description":"d"}"#,
        )
        .unwrap();
        let decl = leak_decl(&manifest.settings[0]);
        assert!(matches!(decl.ty, ValueType::Integer { min: 3, max: 42 }));
        let manifest = parse_setting_json(
            r#"{"key":"f","type":"number","default":"0.5","min":0,"description":"d"}"#,
        )
        .unwrap();
        let decl = leak_decl(&manifest.settings[0]);
        assert!(matches!(decl.ty, ValueType::Number { min, max } if min == 0.0 && max == f64::MAX));
    }

    #[test]
    fn bad_setting_bounds_are_refused() {
        for (setting, error) in [
            (
                r#"{"key":"n","type":"int","default":"1","min":0.5,"description":"d"}"#,
                "whole number",
            ),
            (
                r#"{"key":"n","type":"text","default":"1","min":0,"description":"d"}"#,
                "not an int or number",
            ),
            (
                r#"{"key":"n","type":"int","default":"1","min":"0","description":"d"}"#,
                "must be a number",
            ),
            (
                r#"{"key":"n","type":"int","default":"1","min":5,"max":2,"description":"d"}"#,
                "above `max`",
            ),
            (
                r#"{"key":"n","type":"int","default":"9","max":2,"description":"d"}"#,
                "outside",
            ),
        ] {
            let err = parse_setting_json(setting).unwrap_err();
            assert!(err.contains(error), "{setting}: {err}");
        }
    }

    #[test]
    fn a_self_dependency_is_refused() {
        let json = r#"{"schema":1,"id":"x","dll":"x.dll","version":"1.0.0","abi":5,"group":"g","depends":[{"id":"x"}]}"#;
        assert!(parse(&with_host_abi(json), "x.dll")
            .unwrap_err()
            .contains("depend on itself"));
    }

    #[test]
    fn a_mismatched_dll_is_refused() {
        let json = render_builtin(&BUILTINS[0]);
        assert!(parse(&json, "other.dll").is_err());
    }

    #[test]
    fn a_later_folders_duplicate_id_is_refused_and_the_first_copy_kept() {
        let base = std::env::temp_dir().join(format!(
            "defiance-catalog-dirs-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let (first, second) = (base.join("plugins"), base.join("dev"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(first.join("Shared.dll"), b"fixture").unwrap();
        std::fs::write(second.join("shared.dll"), b"fixture").unwrap();
        std::fs::write(second.join("only_dev.dll"), b"fixture").unwrap();

        let catalog = catalog_dirs(&[first.clone(), second.clone()]);
        let found: Vec<(String, PathBuf)> = catalog
            .entries
            .iter()
            .map(|entry| (entry.id().to_ascii_lowercase(), entry.path.clone()))
            .collect();
        assert_eq!(
            found,
            vec![
                ("shared".to_string(), first.join("Shared.dll")),
                ("only_dev".to_string(), second.join("only_dev.dll")),
            ]
        );
        let refusal = catalog
            .warnings
            .iter()
            .find(|w| w.starts_with("duplicate plugin id `shared`"))
            .unwrap_or_else(|| panic!("no duplicate warning: {:?}", catalog.warnings));
        assert!(refusal.contains(&second.join("shared.dll").display().to_string()));
        assert!(refusal.contains(&first.join("Shared.dll").display().to_string()));
        let _ = std::fs::remove_dir_all(&base);
    }
}
