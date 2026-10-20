//! Configuration schema version and the explicit migration operation.
//!
//! The config schema version is not the plugin ABI and not the product version.
//! It lives in a Core-owned metadata file under the config directory, never in
//! a plugin's own namespace.
//!
//! Migration is explicit, idempotent, previewable and backed up. A plan is
//! computed from the current bytes; applying it writes every file through a
//! temporary file plus replace, keeping a `.defiance-backup` copy first, and
//! only records the new schema version once every write has succeeded. If a
//! write fails, the files already written are put back, and reruns leave
//! explicit new values alone because the plan is recomputed from disk.
//!
//! Startup also consolidates legacy group files through [`super::consolidation`].
//! Below schema
//! [`UNKNOWN_BUILD_DEFAULT_SCHEMA`], an `allow_unknown_build = false` that is
//! still exactly the text the loader generated takes the new default
//! ([`plan_unknown_build_default`]), backed up like any other change. It only
//! rewrites the loader's own generated text, never a value the user chose.

use super::parse::{self, Document};
use std::io;
use std::path::{Path, PathBuf};

/// The configuration schema this loader understands.
pub const SCHEMA_VERSION: u32 = 3;
pub const METADATA_FILE: &str = "defiance-config.ini";

/// The core-owned metadata, as read from disk or about to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub schema_version: u32,
}

impl Default for State {
    fn default() -> Self {
        State {
            schema_version: SCHEMA_VERSION,
        }
    }
}

/// Read the metadata file. A missing file is an initial state of version 0,
/// distinct from "could not read", which the caller reports.
pub fn read_state(config_dir: &Path) -> io::Result<State> {
    let path = config_dir.join(METADATA_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let document = parse::parse(&text);
            if !document.issues.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "config metadata is not parseable",
                ));
            }
            let schema_version = document
                .lookup("config", "schema_version")
                .and_then(|(entry, _)| entry.value.trim().parse().ok())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "config metadata has no valid schema_version",
                    )
                })?;
            Ok(State { schema_version })
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State { schema_version: 0 }),
        Err(e) => Err(e),
    }
}

/// Write the metadata atomically. Never leaves a half-written file.
pub fn write_state(config_dir: &Path, state: &State) -> io::Result<()> {
    let path = config_dir.join(METADATA_FILE);
    let text = format!(
        "; Written by DefianceLoader. Do not edit.\n[config]\nschema_version = {}\n",
        state.schema_version
    );
    replace_file(&path, text.as_bytes())
}

/// One file to change, with the exact bytes before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub before: Option<String>,
    pub after: String,
}

impl Change {
    pub fn changed(&self) -> bool {
        self.before.as_deref() != Some(self.after.as_str())
    }
}

/// A preview of a migration: the changes to write, or a refusal.
#[derive(Debug, Clone)]
pub struct Plan {
    pub changes: Vec<Change>,
    pub refuse: Option<String>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.refuse.is_none() && self.changes.iter().all(|change| !change.changed())
    }
}

/// Whether the loader can migrate from `state`. A newer schema is never
/// downgraded or rewritten.
pub fn check_supported(state: &State) -> Result<(), String> {
    if state.schema_version > SCHEMA_VERSION {
        return Err(format!(
            "configuration schema {} is newer than this loader's {SCHEMA_VERSION}; \
             not touching it",
            state.schema_version
        ));
    }
    Ok(())
}

/// Plan the move of legacy bootstrap loader keys into `[loader]` of the core
/// settings file, and of the performance plugin's settings out of `[loader]`
/// into `[defiance.performance]`. It is idempotent: a key already written
/// explicitly is left alone, and a key with no legacy value is left to the
/// declared default.
pub fn plan_loader_keys(bootstrap: &Document, core_path: &Path, core_text: Option<&str>) -> Plan {
    let existing = core_text.unwrap_or("");
    let document = parse::parse(existing);
    let (existing, moved) = take_moved_loader_keys(existing, &document);
    let mut changed = !moved.is_empty();
    let mut after = existing;
    if !after.is_empty() && !after.ends_with('\n') {
        after.push('\n');
    }
    for decl in super::builtin::LOADER_SETTINGS {
        if document
            .lookup(super::builtin::LOADER_SECTION, decl.key)
            .is_some()
        {
            continue;
        }
        let Some((entry, _)) = bootstrap.top(decl.key) else {
            continue;
        };
        after = super::defaults::insert_setting(
            &after,
            super::builtin::LOADER_SECTION,
            decl.key,
            &entry.value,
            decl.description,
            decl.default,
        );
        changed = true;
    }
    let performance = super::builtin::PERFORMANCE_ID;
    for decl in super::builtin::performance_settings() {
        if document.lookup(performance, decl.key).is_some() {
            continue;
        }
        let value = match moved.iter().find(|(key, _)| key == decl.key) {
            Some((_, value)) => value.clone(),
            None => match bootstrap.top(decl.key) {
                Some((entry, _)) => entry.value.clone(),
                None => continue,
            },
        };
        after = super::defaults::insert_setting(
            &after,
            performance,
            decl.key,
            &value,
            decl.description,
            decl.default,
        );
        changed = true;
    }
    Plan {
        changes: vec![Change {
            path: core_path.to_path_buf(),
            before: core_text.map(str::to_string),
            after,
        }],
        refuse: None,
    }
    .normalize(changed)
}

/// `text` without the performance settings `[loader]` still holds, and the
/// last value of each, in file order. A removed line takes its generated help
/// comment with it when that comment is exactly what the loader wrote; any
/// other comment stays.
fn take_moved_loader_keys(text: &str, document: &Document) -> (String, Vec<(String, String)>) {
    let mut drop = std::collections::BTreeSet::new();
    let mut moved: Vec<(String, String)> = Vec::new();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    for entry in &document.entries {
        if entry.section != super::builtin::LOADER_SECTION {
            continue;
        }
        let performance = super::builtin::PERFORMANCE_ID;
        let Some(key) = super::builtin::moved_from_loader(performance, &entry.key) else {
            continue;
        };
        let decl = super::builtin::performance_settings()
            .iter()
            .find(|decl| decl.key == key)
            .expect("moved keys are declared");
        drop.insert(entry.line);
        let help = super::defaults::setting_help(decl.description, decl.default, "\n");
        let help: Vec<&str> = help.lines().collect();
        let first = entry.line - 1;
        if first >= help.len()
            && lines[first - help.len()..first]
                .iter()
                .map(|line| line.trim_end_matches(['\r', '\n']))
                .eq(help.iter().copied())
        {
            drop.extend(first - help.len() + 1..entry.line);
        }
        moved.retain(|(name, _)| name != key);
        moved.push((key.to_string(), entry.value.clone()));
    }
    let kept = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| !drop.contains(&(index + 1)))
        .map(|(_, line)| *line)
        .collect();
    (kept, moved)
}

/// Plan removing a legacy `plugins` override that resolves to the default
/// `root/plugins`: it changes nothing about discovery, but the loader warns
/// about every override at startup. Conservative on purpose: `None` unless the
/// bootstrap declares `plugins` exactly once and its resolved path equals the
/// default exactly. A duplicate, or an override pointing anywhere else, is the
/// user's to change. Only that one line goes; comments, the BOM, line endings
/// and every other key are kept.
pub fn plan_default_plugins_override(
    paths: &super::paths::Paths,
    bootstrap: &Document,
    bootstrap_text: &str,
) -> Option<Change> {
    let (entry, earlier) = bootstrap.top("plugins")?;
    if !earlier.is_empty()
        || !paths.plugin_override
        || paths.plugin_dir != paths.root.join(super::paths::DEFAULT_PLUGINS)
    {
        return None;
    }
    let body = parse::strip_bom(bootstrap_text);
    let bom = &bootstrap_text[..bootstrap_text.len() - body.len()];
    let mut after = bom.to_string();
    for (index, line) in body.split_inclusive('\n').enumerate() {
        if index + 1 != entry.line {
            after.push_str(line);
        }
    }
    Some(Change {
        path: paths.bootstrap.clone(),
        before: Some(bootstrap_text.to_string()),
        after,
    })
}

/// The schema below which `[loader] allow_unknown_build` defaulted to false.
pub const UNKNOWN_BUILD_DEFAULT_SCHEMA: u32 = 2;

/// Every description the loader has written above `allow_unknown_build` while
/// its default was false. Only a value under one of these, exactly as written,
/// counts as an untouched default.
const FALSE_DEFAULT_HELP: &[&str] = &[
    "Allow Core to attempt loading gameplay changes on an unrecognized game version. Leave false for normal play; true does not guarantee compatibility or bypass every plugin's version checks. Restart required.",
    "Install the patches in a build no signature was checked against.",
];

/// Plan turning an untouched `allow_unknown_build = false` in `[loader]` of
/// the settings file into the new default, true, with the current help.
///
/// Conservative on purpose: the key must appear once in `[loader]`, its line
/// must be exactly `allow_unknown_build = false`, the lines above it exactly a
/// help block the loader wrote with the old default, and the bootstrap must not
/// hold the key (a value moved from there is explicit). Anything else is the
/// user's value and is kept. The rewritten help says `Default: true`, so a
/// false set afterwards never matches and replanning changes nothing.
pub fn plan_unknown_build_default(
    bootstrap: &Document,
    core_path: &Path,
    core_text: Option<&str>,
) -> Plan {
    let after = core_text
        .filter(|_| bootstrap.top("allow_unknown_build").is_none())
        .and_then(flip_unknown_build_default);
    let changed = after.is_some();
    Plan {
        changes: after
            .map(|after| Change {
                path: core_path.to_path_buf(),
                before: core_text.map(str::to_string),
                after,
            })
            .into_iter()
            .collect(),
        refuse: None,
    }
    .normalize(changed)
}

fn flip_unknown_build_default(text: &str) -> Option<String> {
    const KEY: &str = "allow_unknown_build";
    let document = parse::parse(text);
    let mut entries = document
        .entries
        .iter()
        .filter(|entry| entry.section == super::builtin::LOADER_SECTION && entry.key == KEY);
    let entry = entries.next()?;
    if entries.next().is_some() {
        return None;
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let line = lines.get(entry.line - 1)?;
    if line.trim_end_matches(['\r', '\n']) != "allow_unknown_build = false" {
        return None;
    }
    let first = entry.line - 1;
    let start = FALSE_DEFAULT_HELP.iter().find_map(|description| {
        let with_default = super::defaults::setting_help(description, "false", "\n");
        let bare = format!("; {description}\n");
        [with_default, bare].into_iter().find_map(|help| {
            let help: Vec<&str> = help.lines().collect();
            (first >= help.len()
                && lines[first - help.len()..first]
                    .iter()
                    .map(|line| line.trim_end_matches(['\r', '\n']))
                    .eq(help.iter().copied()))
            .then(|| first - help.len())
        })
    })?;
    let newline = if line.ends_with("\r\n") || (!line.ends_with('\n') && text.contains("\r\n")) {
        "\r\n"
    } else {
        "\n"
    };
    let decl = super::builtin::LOADER_SETTINGS
        .iter()
        .find(|decl| decl.key == KEY)
        .expect("allow_unknown_build is declared");
    let mut after: String = lines[..start].concat();
    after.push_str(&super::defaults::setting_help(
        decl.description,
        decl.default,
        newline,
    ));
    after.push_str(&format!("{KEY} = {}", decl.default));
    if line.ends_with('\n') {
        after.push_str(newline);
    }
    after.push_str(&lines[entry.line..].concat());
    Some(after)
}

impl Plan {
    fn normalize(mut self, changed: bool) -> Plan {
        if !changed {
            self.changes.clear();
        }
        self
    }
}

/// Why a migration stopped, and what rollback could not undo.
///
/// A caller must not report a clean rollback when `restoration_failures` is
/// non-empty: `Display` names the file that failed and every file that could
/// not be put back, with the restore error.
#[derive(Debug)]
pub struct ApplyError {
    /// The file whose write failed, or `None` when the plan was refused.
    pub failed: Option<PathBuf>,
    /// The write failure itself.
    pub source: io::Error,
    /// Earlier files whose previous state could not be restored, with why.
    pub restoration_failures: Vec<(PathBuf, io::Error)>,
}

impl ApplyError {
    fn refused(reason: String) -> ApplyError {
        ApplyError {
            failed: None,
            source: io::Error::new(io::ErrorKind::InvalidInput, reason),
            restoration_failures: Vec::new(),
        }
    }

    /// Whether every earlier file was put back, so the transaction is clean.
    pub fn rolled_back(&self) -> bool {
        self.restoration_failures.is_empty()
    }
}

impl core::fmt::Display for ApplyError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match &self.failed {
            Some(path) => write!(formatter, "{}: {}", path.display(), self.source)?,
            None => write!(formatter, "{}", self.source)?,
        }
        if !self.restoration_failures.is_empty() {
            write!(formatter, "; rollback incomplete:")?;
            for (path, error) in &self.restoration_failures {
                write!(formatter, " {} ({error})", path.display())?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for ApplyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Apply a plan, backing up and replacing each file. On failure the files
/// already written are put back; the error carries the original failure and
/// every restoration that did not succeed, so a caller never implies a fully
/// restored transaction.
pub fn apply(plan: &Plan) -> Result<(), ApplyError> {
    apply_with(plan, write_change, |change| {
        write_change_raw(&change.path, change.before.as_deref())
    })
}

/// The apply loop, with the write and restore operations injectable so tests
/// can force a failure at either boundary.
fn apply_with(
    plan: &Plan,
    mut write: impl FnMut(&Change) -> io::Result<()>,
    mut restore: impl FnMut(&Change) -> io::Result<()>,
) -> Result<(), ApplyError> {
    if let Some(reason) = &plan.refuse {
        return Err(ApplyError::refused(reason.clone()));
    }
    let mut written: Vec<&Change> = Vec::new();
    for change in &plan.changes {
        if !change.changed() {
            continue;
        }
        if let Err(source) = write(change) {
            let mut restoration_failures = Vec::new();
            for done in written.iter().rev() {
                if let Err(error) = restore(done) {
                    restoration_failures.push((done.path.clone(), error));
                }
            }
            return Err(ApplyError {
                failed: Some(change.path.clone()),
                source,
                restoration_failures,
            });
        }
        written.push(change);
    }
    Ok(())
}

fn write_change(change: &Change) -> io::Result<()> {
    backup(&change.path)?;
    write_change_raw(&change.path, Some(&change.after))
}

/// A best-effort `.defiance-backup` copy before the first change to a file.
fn backup(path: &Path) -> io::Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let backup = path.with_extension("defiance-backup");
    if !backup.exists() {
        std::fs::copy(path, &backup)?;
    }
    Ok(())
}

/// Write `text` (or remove the file when `None`), through a temporary file and
/// a replace.
fn write_change_raw(path: &Path, text: Option<&str>) -> io::Result<()> {
    match text {
        Some(text) => replace_file(path, text.as_bytes()),
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        },
    }
}

fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse::parse;

    fn unknown_build_description() -> &'static str {
        crate::config::builtin::LOADER_SETTINGS
            .iter()
            .find(|decl| decl.key == "allow_unknown_build")
            .unwrap()
            .description
    }

    #[test]
    fn missing_state_is_version_zero_and_writes_back() {
        let dir = unique_dir("state");
        assert_eq!(read_state(&dir).unwrap().schema_version, 0);
        write_state(
            &dir,
            &State {
                schema_version: SCHEMA_VERSION,
            },
        )
        .unwrap();
        assert_eq!(read_state(&dir).unwrap().schema_version, SCHEMA_VERSION);
    }

    #[test]
    fn a_newer_schema_is_refused() {
        assert!(check_supported(&State {
            schema_version: SCHEMA_VERSION + 1
        })
        .is_err());
        assert!(check_supported(&State::default()).is_ok());
    }

    #[test]
    fn planning_is_idempotent_and_preserves_explicit_values() {
        let bootstrap = parse("wait = 15\nallow_unknown_build = yes\n");
        let path = PathBuf::from("C:/cfg/core.ini");
        let plan = plan_loader_keys(&bootstrap, &path, Some("[loader]\nwait = 5\n"));
        assert!(!plan.is_empty());
        let after = &plan.changes[0].after;
        assert!(after.contains("wait = 5"), "{after}");
        assert!(after.contains("allow_unknown_build = yes"), "{after}");
        // Replanning against the new text changes nothing.
        let again = plan_loader_keys(&bootstrap, &path, Some(after));
        assert!(again.is_empty(), "not idempotent: {again:?}");
    }

    #[test]
    fn performance_settings_move_out_of_loader_with_their_values() {
        let decl = crate::config::builtin::performance_settings()
            .iter()
            .find(|decl| decl.key == "grass_sort")
            .unwrap();
        let help = crate::config::defaults::setting_help(decl.description, decl.default, "\n");
        let core = format!(
            "[loader]\nwait = 5\n{help}grass_sort = engine\n; mine\nview_sort = engine\n[logging]\nlevel = info\n"
        );
        let bootstrap = parse("tree_sway = half\nview_sort = cached\n");
        let path = PathBuf::from("C:/cfg/core.ini");
        let plan = plan_loader_keys(&bootstrap, &path, Some(&core));
        let after = &plan.changes[0].after;
        let document = parse(after);
        let value = |section, key| {
            document
                .lookup(section, key)
                .map(|(entry, _)| entry.value.clone())
        };
        assert_eq!(value("loader", "grass_sort"), None, "{after}");
        assert_eq!(value("loader", "view_sort"), None, "{after}");
        assert_eq!(value("loader", "wait").as_deref(), Some("5"));
        let performance = "defiance.performance";
        assert_eq!(value(performance, "grass_sort").as_deref(), Some("engine"));
        // `[loader]` wins over the bootstrap, as it does when resolving.
        assert_eq!(value(performance, "view_sort").as_deref(), Some("engine"));
        assert_eq!(value(performance, "tree_sway").as_deref(), Some("half"));
        assert_eq!(value(performance, "shadow_fit"), None, "{after}");
        // The generated help went with its key; the user's comment stayed.
        assert_eq!(
            after
                .matches(decl.description.lines().next().unwrap())
                .count(),
            1
        );
        assert!(after.contains("; mine\n"), "{after}");
        assert!(plan_loader_keys(&bootstrap, &path, Some(after)).is_empty());
    }

    #[test]
    fn no_legacy_keys_means_no_plan() {
        let plan = plan_loader_keys(
            &parse("root = ../X\n"),
            &PathBuf::from("C:/cfg/core.ini"),
            None,
        );
        assert!(plan.is_empty());
    }

    /// `[loader]` with `wait`, then `allow_unknown_build = <value>` under
    /// `help`, then `[logging]`, joined with `newline`.
    fn unknown_build_core(help: &str, value: &str, newline: &str) -> String {
        format!(
            "[loader]\nwait = 60\n{help}allow_unknown_build = {value}\n[logging]\nlevel = info\n"
        )
        .replace('\n', newline)
    }

    fn flip(bootstrap: &str, core: &str) -> Option<String> {
        let plan = plan_unknown_build_default(
            &parse(bootstrap),
            &PathBuf::from("C:/cfg/core.ini"),
            Some(core),
        );
        plan.changes.into_iter().next().map(|change| change.after)
    }

    #[test]
    fn an_untouched_false_default_takes_the_new_default() {
        let decl = crate::config::builtin::LOADER_SETTINGS
            .iter()
            .find(|decl| decl.key == "allow_unknown_build")
            .unwrap();
        for newline in ["\n", "\r\n"] {
            let new_help = crate::config::defaults::setting_help(decl.description, "true", "\n");
            let expected = unknown_build_core(&new_help, "true", newline);
            for description in FALSE_DEFAULT_HELP {
                for old_help in [
                    crate::config::defaults::setting_help(description, "false", "\n"),
                    format!("; {description}\n"),
                ] {
                    let core = unknown_build_core(&old_help, "false", newline);
                    let after = flip("wait = 15\n", &core).expect("an untouched default flips");
                    assert_eq!(after, expected, "{newline:?} {old_help:?}");
                    // The new help says true, so replanning changes nothing.
                    assert_eq!(flip("wait = 15\n", &after), None);
                }
            }
            // The key on the file's last line, without a newline.
            let old_help =
                crate::config::defaults::setting_help(FALSE_DEFAULT_HELP[0], "false", "\n");
            let core =
                format!("[loader]\n{old_help}allow_unknown_build = false").replace('\n', newline);
            assert_eq!(
                flip("", &core).unwrap(),
                format!("[loader]\n{new_help}allow_unknown_build = true").replace('\n', newline)
            );
        }
    }

    #[test]
    fn a_chosen_unknown_build_value_is_kept() {
        let help = crate::config::defaults::setting_help(FALSE_DEFAULT_HELP[0], "false", "\n");
        let new_help =
            crate::config::defaults::setting_help(unknown_build_description(), "true", "\n");
        let edited = help.replacen("; Allow", "; I want this off. Allow", 1);
        for core in [
            // The user wrote false under the new help, or wrote another value.
            unknown_build_core(&new_help, "false", "\n"),
            unknown_build_core(&help, "no", "\n"),
            unknown_build_core(&help, "true", "\n"),
            unknown_build_core(&help, "false ; mine", "\n"),
            // Their own comment, or none.
            unknown_build_core(&edited, "false", "\n"),
            unknown_build_core("", "false", "\n"),
            unknown_build_core(&format!("{help}; mine\n"), "false", "\n"),
            // Declared twice: which one counts is theirs to settle.
            unknown_build_core(
                &format!("{help}allow_unknown_build = false\n{help}"),
                "false",
                "\n",
            ),
            // Not in `[loader]`.
            format!("[logging]\n{help}allow_unknown_build = false\n"),
        ] {
            assert_eq!(flip("", &core), None, "{core}");
        }
        assert!(
            plan_unknown_build_default(&parse(""), &PathBuf::from("C:/cfg/core.ini"), None)
                .is_empty()
        );
    }

    #[test]
    fn a_value_moved_from_the_bootstrap_is_explicit() {
        // plan_loader_keys writes a moved value under the declared help, which
        // was false's: the bootstrap key that stays behind marks it as chosen.
        let help = crate::config::defaults::setting_help(FALSE_DEFAULT_HELP[0], "false", "\n");
        let core = unknown_build_core(&help, "false", "\n");
        assert_eq!(flip("allow_unknown_build = false\n", &core), None);
        assert_eq!(flip("allow_unknown_build = yes\n", &core), None);
    }

    fn override_plan(text: &str) -> Option<Change> {
        let bootstrap = parse(text);
        let (paths, _) =
            crate::config::paths::Paths::resolve(&PathBuf::from("C:/Game/bin"), &bootstrap);
        plan_default_plugins_override(&paths, &bootstrap, text)
    }

    #[test]
    fn a_plugins_override_equal_to_the_default_is_removed_alone() {
        let text = "\u{feff}; mine\r\nwait = 15\r\nplugins = ../DefianceLoader/plugins/\r\nroot = ../DefianceLoader\r\n";
        let change = override_plan(text).expect("the default override is removed");
        assert_eq!(
            change.path,
            PathBuf::from("C:/Game/bin/defiance-loader.ini")
        );
        assert_eq!(
            change.after,
            "\u{feff}; mine\r\nwait = 15\r\nroot = ../DefianceLoader\r\n"
        );
        // On the first line, without a trailing newline, the BOM stays.
        let first = override_plan("\u{feff}plugins = ../DefianceLoader/plugins").unwrap();
        assert_eq!(first.after, "\u{feff}");
        // Replanning against the result changes nothing.
        assert!(override_plan(&change.after).is_none());
    }

    #[test]
    fn other_plugins_overrides_are_left_alone() {
        for text in [
            "wait = 15\n",
            "plugins = ../old/plugins\n",
            // Default for the default root, but `root` moved elsewhere.
            "root = D:/Mods/Defiance\nplugins = ../DefianceLoader/plugins\n",
            // Declared twice: which one the user means is theirs to settle.
            "plugins = ../DefianceLoader/plugins\nplugins = ../DefianceLoader/plugins\n",
        ] {
            assert!(override_plan(text).is_none(), "{text:?}");
        }
    }

    #[test]
    fn apply_writes_then_rolls_back_on_failure() {
        let dir = unique_dir("apply");
        let good = dir.join("core.ini");
        std::fs::write(&good, "[loader]\nwait = 60\n").unwrap();
        let bad = dir.join("blocked");
        std::fs::create_dir(&bad).unwrap();
        let plan = Plan {
            changes: vec![
                Change {
                    path: good.clone(),
                    before: Some("[loader]\nwait = 60\n".into()),
                    after: "[loader]\nwait = 15\n".into(),
                },
                Change {
                    path: bad.clone(),
                    before: None,
                    after: "x = 1\n".into(),
                },
            ],
            refuse: None,
        };
        let error = apply(&plan).unwrap_err();
        assert_eq!(error.failed.as_deref(), Some(bad.as_path()));
        assert!(
            error.rolled_back(),
            "the earlier file was restored: {error}"
        );
        // The first file was restored to its original bytes.
        assert_eq!(
            std::fs::read_to_string(&good).unwrap(),
            "[loader]\nwait = 60\n"
        );
    }

    #[test]
    fn rollback_failures_are_reported_with_their_paths() {
        let dir = unique_dir("rollback");
        let first = dir.join("core.ini");
        let second = dir.join("infantry.ini");
        let plan = Plan {
            changes: vec![
                Change {
                    path: first.clone(),
                    before: Some("old\n".into()),
                    after: "new\n".into(),
                },
                Change {
                    path: second.clone(),
                    before: None,
                    after: "x\n".into(),
                },
            ],
            refuse: None,
        };
        // The second write fails; putting the first back then fails too. The
        // error must carry both facts, not imply a clean rollback.
        let error = apply_with(
            &plan,
            |change| {
                if change.path == second {
                    Err(io::Error::other("injected write failure"))
                } else {
                    Ok(())
                }
            },
            |change| {
                if change.path == first {
                    Err(io::Error::other("injected restore failure"))
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();
        assert_eq!(error.failed.as_deref(), Some(second.as_path()));
        assert!(!error.rolled_back());
        assert_eq!(error.restoration_failures.len(), 1);
        assert_eq!(error.restoration_failures[0].0, first);
        let text = error.to_string();
        assert!(text.contains("injected write failure"), "{text}");
        assert!(text.contains("rollback incomplete"), "{text}");
        assert!(text.contains(first.to_string_lossy().as_ref()), "{text}");
    }

    fn unique_dir(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "defiance-config-test-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }
}
