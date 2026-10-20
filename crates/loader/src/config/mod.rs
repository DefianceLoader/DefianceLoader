//! Configuration: where the loader's files live, what the settings are, and
//! immutable snapshots, with each plugin reading the settings from its last
//! successful load.
//!
//! `defiance-loader.ini` beside the executable is bootstrap only (`root`, and
//! the legacy `plugins` override). Everything else lives under `root`:
//! `config/settings.ini`, `logs/`, `plugins/`. Core parses and validates; a
//! plugin only declares settings. The plugin-facing contract is in
//! `docs/plugin-api.md`.

pub mod builtin;
pub mod consolidation;
pub mod defaults;
pub mod migration;
pub mod parse;
pub mod paths;
pub mod schema;
pub mod snapshot;

pub use consolidation::SETTINGS_FILE;
pub use paths::Paths;
pub use snapshot::{Declared, GroupInput, Snapshot};

use super::manifest;
use crate::config::schema::SettingDecl;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const BOOTSTRAP_DEFAULTS: &str = "\
; Bootstrap for the DefianceLoader. This file is read beside trm.exe before
; anything else. Everything else lives under `root`.

; The loader's data directory, relative to this executable's directory.
; Default: ../DefianceLoader
root = ../DefianceLoader

; Optional legacy override for the plugin directory. Relative paths are
; resolved against this executable's directory, not `root`. Leave it out to use
; root/plugins. Uncomment to keep an existing bin/plugins installation:
; Default: <root>/plugins (no override)
; plugins = plugins

";

static SNAPSHOT: OnceLock<Snapshot> = OnceLock::new();

/// The executable directory (bin), independent of the working directory.
pub fn game_dir() -> PathBuf {
    let mut buffer = vec![0u16; 1024];
    let length = unsafe {
        crate::win::GetModuleFileNameW(
            core::ptr::null_mut(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
        )
    } as usize;
    let length = length.min(buffer.len());
    let exe = PathBuf::from(crate::win::from_wide(&buffer[..length]));
    exe.parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Read one settings file. `None` means it does not exist; `Some(Err(..))` means
/// it exists but could not be read or decoded (which is not the same thing).
fn read_group(path: &Path) -> Option<Result<String, String>> {
    match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some(Err(e.to_string())),
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => Some(Ok(text)),
            Err(_) => Some(Err("file is not valid UTF-8".into())),
        },
    }
}

/// Fill [`Paths::extra_plugin_dirs`] from `[loader] extra_plugin_dirs`. The
/// catalog has to exist before defaults are generated (manifests declare
/// settings), so this reads `settings.ini` first, or `core.ini` before migration.
/// The legacy unsectioned bootstrap key is the fallback. A file that is
/// missing or unreadable here means no extra folders: the full read reports
/// it. Returns the warnings for refused entries.
fn read_extra_plugin_dirs(paths: &mut Paths, bootstrap: &parse::Document) -> Vec<String> {
    let core = read_group(&paths.config_dir.join(SETTINGS_FILE))
        .or_else(|| read_group(&paths.config_dir.join("core.ini")))
        .and_then(Result::ok)
        .map(|text| parse::parse(&text));
    let value = core
        .as_ref()
        .and_then(|doc| doc.lookup(builtin::LOADER_SECTION, paths::EXTRA_PLUGIN_DIRS))
        .or_else(|| bootstrap.top(paths::EXTRA_PLUGIN_DIRS))
        .map(|(entry, _)| entry.value.clone())
        .unwrap_or_default();
    let (dirs, warnings) = paths::parse_extra_plugin_dirs(&value, &paths.plugin_dir);
    paths.extra_plugin_dirs = dirs;
    warnings
}

/// Everything reading the files produced, before validation.
struct Discovered {
    paths: Paths,
    bootstrap: parse::Document,
    inputs: Vec<GroupInput>,
    extras: Vec<Declared>,
    failures: Vec<String>,
    catalog: manifest::Catalog,
}

/// Load the whole configuration, once. Consolidate legacy files and add only
/// missing declarations, preserving existing settings and comments.
pub fn load() -> &'static Snapshot {
    SNAPSHOT.get_or_init(load_once)
}

/// Read the bootstrap and settings. Generation consolidates legacy groups and
/// adds commented defaults; inspection reads the existing layout without writes.
fn read(exe_dir: &Path, generate: bool) -> Discovered {
    let bootstrap_path = exe_dir.join(paths::BOOTSTRAP_FILE);
    let mut failures = Vec::new();
    let mut missing_bootstrap = false;
    let bootstrap_text = match std::fs::read_to_string(&bootstrap_path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            missing_bootstrap = true;
            BOOTSTRAP_DEFAULTS.to_string()
        }
        Err(e) => {
            failures.push(format!("could not read {}: {e}", bootstrap_path.display()));
            String::new()
        }
    };
    let bootstrap = parse::parse(&bootstrap_text);
    for issue in &bootstrap.issues {
        crate::log::warn(&format!(
            "{}:{}: {}",
            bootstrap_path.display(),
            issue.line,
            issue.message
        ));
    }
    let (mut paths, warnings) = Paths::resolve(exe_dir, &bootstrap);
    for warning in &warnings {
        crate::log::warn(warning);
    }
    for warning in read_extra_plugin_dirs(&mut paths, &bootstrap) {
        crate::log::warn(&warning);
    }
    if !bootstrap.issues.is_empty() {
        failures.push("bootstrap configuration is not parseable".into());
    }
    let schema = match migration::read_state(&paths.config_dir) {
        Ok(state) => {
            if let Err(reason) = migration::check_supported(&state) {
                failures.push(reason);
            }
            state.schema_version
        }
        Err(e) => {
            failures.push(format!("could not read config metadata: {e}"));
            migration::SCHEMA_VERSION
        }
    };
    // Do not create or interpret configuration owned by an unsupported schema.
    if !failures.is_empty() {
        return Discovered {
            catalog: manifest::catalog_dirs(&paths.plugin_dirs()),
            paths,
            bootstrap,
            inputs: Vec::new(),
            extras: Vec::new(),
            failures,
        };
    }
    if generate && missing_bootstrap {
        if let Err(e) = std::fs::write(&bootstrap_path, &bootstrap_text) {
            crate::log::warn(&format!(
                "could not write bootstrap defaults: {e}; using in-memory defaults"
            ));
        }
    }
    if generate {
        if let Err(e) = std::fs::create_dir_all(&paths.config_dir) {
            crate::log::warn(&format!(
                "could not create {}: {e}; defaults are in memory only",
                paths.config_dir.display()
            ));
        }
    }

    // Manifest groups identify legacy sources only; every current declaration
    // resolves from its own section of the shared settings file.
    let catalog = manifest::catalog_dirs(&paths.plugin_dirs());
    let (extras, extra_groups) = manifest_declarations(&catalog);
    let mut groups: Vec<String> = builtin::GROUPS
        .iter()
        .map(|group| (*group).to_string())
        .collect();
    for group in extra_groups {
        if !groups.contains(&group) {
            groups.push(group);
        }
    }

    let settings_path = paths.config_dir.join(SETTINGS_FILE);
    let mut generate_settings = generate;
    if generate && read_group(&settings_path).is_none() {
        let result = consolidation::plan(&paths.config_dir).and_then(|plan| {
            migration::apply(&plan).map_err(|error| error.to_string())?;
            if let Some(change) = plan.changes.first() {
                crate::log::info(&format!(
                    "consolidated configuration into {}",
                    settings_path.display()
                ));
                consolidation::archive_sources(&paths.config_dir, &change.after, &change.after)?;
            }
            Ok(())
        });
        if let Err(error) = result {
            crate::log::warn(&format!("could not finish configuration consolidation: {error}; retaining the available configuration"));
            generate_settings = false;
        }
    }
    if generate_settings && schema < migration::UNKNOWN_BUILD_DEFAULT_SCHEMA {
        flip_unknown_build_default(&settings_path, &bootstrap);
    }
    let settings = read_group(&settings_path);
    let inputs = if settings.is_some() || generate_settings {
        vec![settings_input(
            &settings_path,
            settings,
            generate_settings,
            &bootstrap,
            &extras,
        )]
    } else {
        // Read-only inspection and a refused migration keep the original
        // group boundaries, including their per-group failure isolation.
        groups
            .iter()
            .map(|group| {
                let path = paths.config_dir.join(format!("{group}.ini"));
                match read_group(&path) {
                    None => GroupInput::missing(group, path),
                    Some(Ok(text)) => GroupInput::present(group, path, &text),
                    Some(Err(reason)) => GroupInput::unreadable(group, path, &reason),
                }
            })
            .collect()
    };
    Discovered {
        paths,
        bootstrap,
        inputs,
        extras,
        failures,
        catalog,
    }
}

/// Materialize only missing declarations; failed writes retain the exact
/// original snapshot and resolve any missing declarations from defaults.
fn settings_input(
    path: &Path,
    source: Option<Result<String, String>>,
    generate: bool,
    bootstrap: &parse::Document,
    extras: &[Declared],
) -> GroupInput {
    let before = match source {
        Some(Err(reason)) => return GroupInput::unreadable("settings", path.into(), &reason),
        Some(Ok(text)) => Some(text),
        None => None,
    };
    if generate {
        let after = complete_settings(before.as_deref().unwrap_or_default(), bootstrap, extras);
        if before.as_deref() != Some(&after) {
            match save_defaults(path, before.as_deref(), &after) {
                Ok(()) => return GroupInput::present("settings", path.into(), &after),
                Err(error) => crate::log::warn(&format!(
                    "could not update {}: {error}; missing defaults remain in memory",
                    path.display()
                )),
            }
        }
    }
    match before {
        Some(text) => GroupInput::present("settings", path.into(), &text),
        None => GroupInput::missing("settings", path.into()),
    }
}

/// Turn every third-party manifest found by the shared catalog into core
/// declarations and group names. An invalid or orphan manifest contributes
/// nothing; the catalog reports those to the planner. Strings are leaked once,
/// for the process's life.
fn manifest_declarations(catalog: &manifest::Catalog) -> (Vec<Declared>, Vec<String>) {
    let mut extras = Vec::new();
    let mut groups = BTreeSet::new();
    for entry in &catalog.entries {
        let Some(manifest) = &entry.manifest else {
            continue;
        };
        // Core declares no settings; its packaged file is checked, not read.
        if builtin::find(&manifest.id).is_some() || !builtin::safe_group(&manifest.group) {
            continue;
        }
        groups.insert(manifest.group.clone());
        for setting in &manifest.settings {
            extras.push(leak_setting(&manifest.id, &manifest.group, setting));
        }
    }
    (extras, groups.into_iter().collect())
}

/// The declarations of every shipped feature plugin's committed manifest, as
/// startup reads them from an installation that has them all.
#[cfg(test)]
pub(crate) fn feature_declarations() -> Vec<Declared> {
    manifest::FEATURE_MANIFESTS
        .iter()
        .flat_map(|(dll, _)| {
            let manifest = manifest::feature_manifest(dll).unwrap();
            manifest
                .settings
                .iter()
                .map(|setting| leak_setting(&manifest.id, &manifest.group, setting))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn leak_setting(owner: &str, group: &str, setting: &manifest::ManifestSetting) -> Declared {
    let decl = manifest::leak_decl(setting);
    Declared {
        owner: Box::leak(owner.to_string().into_boxed_str()),
        group: Box::leak(group.to_string().into_boxed_str()),
        decl: Box::leak(Box::new(decl)),
    }
}

/// One declaration path for new files and upgrades, with a section per plugin.
pub fn complete_settings(
    existing: &str,
    bootstrap: &parse::Document,
    extras: &[Declared],
) -> String {
    let mut declared: Vec<(&str, &SettingDecl)> = defaults::blocks("core")
        .into_iter()
        .flat_map(|(owner, settings)| settings.iter().map(move |decl| (owner, decl)))
        .collect();
    declared.extend(extras.iter().map(|e| (e.owner, e.decl)));
    let initial = if existing.is_empty() {
        "; DefianceLoader settings. Each plugin has its own section.\n\
         ; Edit and save to apply supported live changes when enabled under [loader].\n\
         ; Settings marked restart required take effect on the next game start.\n"
            .to_string()
    } else {
        existing.to_string()
    };
    defaults::extend_missing(&initial, &declared, bootstrap)
}

fn save_defaults(
    path: &Path,
    before: Option<&str>,
    after: &str,
) -> Result<(), migration::ApplyError> {
    migration::apply(&migration::Plan {
        changes: vec![migration::Change {
            path: path.to_path_buf(),
            before: before.map(str::to_string),
            after: after.to_string(),
        }],
        refuse: None,
    })
}

fn build_snapshot(
    paths: Paths,
    inputs: &[GroupInput],
    bootstrap: &parse::Document,
    extras: &[Declared],
    failures: &[String],
    catalog: manifest::Catalog,
) -> Snapshot {
    let mut snapshot = Snapshot::build_with_extras(paths, inputs, bootstrap, extras);
    snapshot.catalog = catalog;
    for message in failures {
        snapshot.blocked.insert(builtin::LOADER_SECTION.into());
        snapshot.problems.push(snapshot::Problem {
            owner: builtin::LOADER_SECTION.into(),
            file: snapshot.paths.config_dir.display().to_string(),
            line: None,
            message: message.clone(),
        });
    }
    snapshot
}

fn discover(exe_dir: &Path) -> Discovered {
    read(exe_dir, true)
}

/// Build the configuration snapshot from the files as they are, touching
/// nothing. Used by the diagnostic report.
pub fn inspect(exe_dir: &Path) -> Snapshot {
    let Discovered {
        paths,
        bootstrap,
        inputs,
        extras,
        failures,
        catalog,
    } = read(exe_dir, false);
    build_snapshot(paths, &inputs, &bootstrap, &extras, &failures, catalog)
}

fn load_once() -> Snapshot {
    let Discovered {
        paths,
        bootstrap,
        inputs,
        extras,
        failures,
        catalog,
    } = discover(&game_dir());

    // From here the log directory is known; switch the sink to it.
    let log_path = crate::log::relocate(&paths);
    crate::log::info(&format!(
        "DefianceLoader {} (ABI {}); {}; exe {}; root {}; config {}; plugins {}; log {}",
        env!("CARGO_PKG_VERSION"),
        defiance_api::ABI_VERSION,
        match crate::win::wine_version() {
            Some(version) => format!("Wine {version}"),
            None => "Windows".to_string(),
        },
        paths.exe_dir.display(),
        paths.root.display(),
        paths.config_dir.display(),
        paths.plugin_dir.display(),
        log_path.display()
    ));
    if paths.plugin_override {
        crate::log::warn(&format!(
            "plugin discovery uses the legacy `plugins` override: {}",
            paths.plugin_dir.display()
        ));
    }

    let snapshot = build_snapshot(
        paths.clone(),
        &inputs,
        &bootstrap,
        &extras,
        &failures,
        catalog,
    );
    for warning in &snapshot.warnings {
        crate::log::warn(warning);
    }
    for problem in &snapshot.problems {
        crate::log::error(&format!(
            "{}: {}{}",
            problem.owner,
            problem.message,
            problem
                .line
                .map(|line| format!(" ({}:{line})", problem.file))
                .unwrap_or_else(|| format!(" ({})", problem.file))
        ));
    }
    for owner in &snapshot.blocked {
        crate::log::error(&format!("{owner} blocked by invalid configuration"));
    }

    if snapshot.startup_error().is_some() {
        return snapshot;
    }

    // Record the configuration schema, but not while an explicit legacy
    // migration is still pending: the version is a claim about the files.
    match migration::read_state(&paths.config_dir) {
        Ok(state) => {
            if let Err(reason) = migration::check_supported(&state) {
                crate::log::error(&reason);
            } else if state.schema_version < migration::SCHEMA_VERSION {
                let pending = legacy_pending(&bootstrap, &inputs);
                if !paths.config_dir.join(SETTINGS_FILE).is_file() {
                    crate::log::warn(
                        "settings.ini could not be saved; configuration schema is unchanged",
                    );
                } else if pending {
                    crate::log::warn(
                        "legacy loader settings are still in defiance-loader.ini; \
                         an explicit migration can move them into settings.ini",
                    );
                } else if let Err(e) =
                    migration::write_state(&paths.config_dir, &migration::State::default())
                {
                    crate::log::warn(&format!("could not write config metadata: {e}"));
                }
            }
        }
        Err(e) => crate::log::warn(&format!("could not read config metadata: {e}")),
    }

    snapshot
}

/// Give an untouched generated `allow_unknown_build = false` in `path` the new
/// default ([`migration::plan_unknown_build_default`]). A file that cannot be
/// read or written keeps its value, with a warning.
fn flip_unknown_build_default(path: &Path, bootstrap: &parse::Document) {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            crate::log::warn(&format!("could not read {}: {e}", path.display()));
            return;
        }
    };
    let plan = migration::plan_unknown_build_default(bootstrap, path, Some(&text));
    if plan.is_empty() {
        return;
    }
    match migration::apply(&plan) {
        Ok(()) => crate::log::info(&format!(
            "{}: allow_unknown_build was the old generated default, false; \
             it now has the new default, true",
            path.display()
        )),
        Err(e) => crate::log::warn(&format!(
            "could not give allow_unknown_build its new default: {e}; keeping false"
        )),
    }
}

/// Whether the bootstrap still holds a loader key that has no explicit value
/// in settings, or `[loader]` still holds a performance setting.
fn legacy_pending(bootstrap: &parse::Document, inputs: &[GroupInput]) -> bool {
    let Some(core) = inputs
        .iter()
        .find(|input| input.group == "settings")
        .or_else(|| inputs.iter().find(|input| input.group == "core"))
    else {
        return false;
    };
    let document = core
        .text
        .as_ref()
        .and_then(|text| text.as_ref().ok())
        .map(|text| parse::parse(text))
        .unwrap_or_default();
    let loader = builtin::LOADER_SETTINGS.iter().any(|decl| {
        bootstrap.top(decl.key).is_some()
            && document.lookup(builtin::LOADER_SECTION, decl.key).is_none()
    });
    let performance = builtin::PERFORMANCE_ID;
    loader
        || builtin::performance_settings().iter().any(|decl| {
            document.lookup(builtin::LOADER_SECTION, decl.key).is_some()
                || (bootstrap.top(decl.key).is_some()
                    && document.lookup(performance, decl.key).is_none())
        })
}

/// The loaded snapshot, if `load` has run.
pub fn current() -> Option<&'static Snapshot> {
    SNAPSHOT.get()
}

/// The latest candidate snapshot. It supplies settings for plugins that were
/// added after startup; existing plugins use their last committed snapshot.
static LATER: std::sync::Mutex<Option<&'static Snapshot>> = std::sync::Mutex::new(None);

/// Read the configuration again, including defaults for newly added plugins,
/// and keep it as a candidate for [`get`]. A reload stages it for the plugin
/// being loaded and commits it only after that load succeeds.
pub fn refresh_later() -> &'static Snapshot {
    let Discovered {
        paths,
        bootstrap,
        inputs,
        extras,
        failures,
        catalog,
    } = discover(&game_dir());
    let snapshot: &'static Snapshot = Box::leak(Box::new(build_snapshot(
        paths, &inputs, &bootstrap, &extras, &failures, catalog,
    )));
    for problem in &snapshot.problems {
        crate::log::warn(&format!("{}: {}", problem.owner, problem.message));
    }
    *LATER.lock().unwrap_or_else(|p| p.into_inner()) = Some(snapshot);
    snapshot
}

fn later() -> Option<&'static Snapshot> {
    *LATER.lock().unwrap_or_else(|p| p.into_inner())
}

#[derive(Default)]
struct PluginSettings {
    /// Snapshot each plugin's last successful load committed.
    committed: BTreeMap<String, &'static Snapshot>,
    /// Candidate exposed while that plugin initializes.
    pending: BTreeMap<String, &'static Snapshot>,
}

impl PluginSettings {
    fn planning_snapshot(&self, startup: &Snapshot) -> Snapshot {
        let mut snapshot = startup.clone();
        for (id, accepted) in &self.committed {
            snapshot.use_plugin_config(id, accepted);
        }
        snapshot
    }
}

static PLUGIN_SETTINGS: std::sync::Mutex<PluginSettings> = std::sync::Mutex::new(PluginSettings {
    committed: BTreeMap::new(),
    pending: BTreeMap::new(),
});

/// A candidate view visible only while a plugin initializes; drop discards it.
pub(crate) struct ReloadSettings {
    plugin_id: String,
    snapshot: &'static Snapshot,
    previous_pending: Option<&'static Snapshot>,
    settled: bool,
}

pub(crate) fn stage_reload(plugin_id: &str, snapshot: &'static Snapshot) -> ReloadSettings {
    let plugin_id = plugin_id.to_ascii_lowercase();
    let previous_pending = PLUGIN_SETTINGS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .pending
        .insert(plugin_id.clone(), snapshot);
    ReloadSettings {
        plugin_id,
        snapshot,
        previous_pending,
        settled: false,
    }
}

impl ReloadSettings {
    pub(crate) fn commit(mut self) {
        let mut settings = PLUGIN_SETTINGS.lock().unwrap_or_else(|p| p.into_inner());
        let staged = settings
            .pending
            .get(&self.plugin_id)
            .is_some_and(|current| std::ptr::eq(*current, self.snapshot));
        if staged {
            settings.pending.remove(&self.plugin_id);
            settings
                .committed
                .insert(self.plugin_id.clone(), self.snapshot);
        }
        self.settled = true;
    }
}

impl Drop for ReloadSettings {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        let mut settings = PLUGIN_SETTINGS.lock().unwrap_or_else(|p| p.into_inner());
        let staged = settings
            .pending
            .get(&self.plugin_id)
            .is_some_and(|current| std::ptr::eq(*current, self.snapshot));
        if staged {
            if let Some(previous) = self.previous_pending.take() {
                settings.pending.insert(self.plugin_id.clone(), previous);
            } else {
                settings.pending.remove(&self.plugin_id);
            }
        }
    }
}

fn selected_settings(section: &str) -> Option<&'static Snapshot> {
    let section_id = section.to_ascii_lowercase();
    let settings = PLUGIN_SETTINGS.lock().unwrap_or_else(|p| p.into_inner());
    settings
        .pending
        .get(&section_id)
        .or_else(|| settings.committed.get(&section_id))
        .copied()
}

/// Plan DLL reloads with each plugin's last successful configuration, without
/// publishing a pending candidate or an unrelated edit from the config files.
pub(crate) fn reload_snapshot() -> Option<Snapshot> {
    let startup = current()?;
    let settings = PLUGIN_SETTINGS.lock().unwrap_or_else(|p| p.into_inner());
    Some(settings.planning_snapshot(startup))
}

/// The complete settings map a running copy last accepted, excluding enabled.
pub(crate) fn accepted_settings(id: &str) -> Option<BTreeMap<String, String>> {
    let startup = current()?;
    let settings = PLUGIN_SETTINGS.lock().unwrap_or_else(|p| p.into_inner());
    let accepted = settings
        .committed
        .get(&id.to_ascii_lowercase())
        .copied()
        .unwrap_or(startup);
    Some(accepted.settings(id))
}

/// The compatibility adapter: a value from the configuration by `(section,
/// key)`, both case-insensitive. Declared settings return their validated
/// canonical string; a section that is not declared falls back to the legacy
/// bootstrap file's own sections, keeping ABI 5 third-party plugins working.
pub fn get(section: &str, key: &str) -> Option<String> {
    value_from(
        SNAPSHOT.get()?,
        selected_settings(section),
        later(),
        section,
        key,
    )
}

fn value_from(
    startup: &Snapshot,
    selected: Option<&Snapshot>,
    later: Option<&Snapshot>,
    section: &str,
    key: &str,
) -> Option<String> {
    let snapshot = selected.unwrap_or(startup);
    // The old loader keys were unsectioned; accept both spellings.
    if section.is_empty() {
        if let Some(value) = snapshot.text(builtin::LOADER_SECTION, key) {
            return Some(value);
        }
    }
    if let Some(resolved) = snapshot.get(section, key) {
        return Some(api_setting(snapshot, section, key, resolved.canonical()));
    }
    if let Some(value) = snapshot.legacy(section, key) {
        return Some(value.to_string());
    }
    // A plugin absent from the startup catalog can only have settings in the
    // later candidate. Startup plugins never inherit another plugin's edits.
    if selected.is_none()
        && !startup
            .catalog
            .entries
            .iter()
            .any(|entry| entry.id().eq_ignore_ascii_case(section))
    {
        let later = later?;
        if later
            .catalog
            .entries
            .iter()
            .any(|entry| entry.id().eq_ignore_ascii_case(section))
        {
            return later
                .get(section, key)
                .map(|resolved| api_setting(later, section, key, resolved.canonical()));
        }
    }
    None
}

/// Probe filenames belong to the accepted loader config tree, including a
/// bootstrap root override. Invalid relative paths remain intact so the
/// diagnostics plugin can refuse them rather than losing their meaning.
fn api_setting(snapshot: &Snapshot, section: &str, key: &str, value: String) -> String {
    if section.eq_ignore_ascii_case("defiance.diagnostics")
        && key.eq_ignore_ascii_case("probe_file")
        && !value.is_empty()
        && std::path::Path::new(&value)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
    {
        return paths::resolve_against(&snapshot.paths.config_dir, &value)
            .to_string_lossy()
            .into_owned();
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Install the shipped feature plugins, with their committed manifests,
    /// under the loader root `root`, as a release does.
    pub(super) fn install_features(root: &Path) {
        let plugins = root.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        for (dll, json) in manifest::FEATURE_MANIFESTS {
            std::fs::write(plugins.join(dll), b"fixture; never loaded here").unwrap();
            std::fs::write(plugins.join(manifest::sidecar_name(dll)), json).unwrap();
        }
    }

    fn unique_dir(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "defiance-config-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    /// A hand-written manifest with the real ABI, so a version bump cannot
    /// change what a config test exercises.
    fn host_abi(json: &str) -> String {
        json.replace(
            "\"abi\":5",
            &format!("\"abi\":{}", defiance_api::ABI_VERSION),
        )
    }

    #[test]
    fn first_run_writes_the_bootstrap_and_one_settings_file() {
        let base = unique_dir("first-run");
        let exe = base.join("bin");
        std::fs::create_dir_all(&exe).unwrap();
        install_features(&base.join("DefianceLoader"));
        let discovered = discover(&exe);
        assert!(exe.join(paths::BOOTSTRAP_FILE).is_file());
        // The default root is a sibling of bin.
        let config = base.join("DefianceLoader").join("config");
        assert!(config.join(SETTINGS_FILE).is_file());
        assert_eq!(std::fs::read_dir(&config).unwrap().count(), 1);
        // The generated sections validate against the schema.
        let snapshot = Snapshot::build_with_extras(
            discovered.paths.clone(),
            &discovered.inputs,
            &discovered.bootstrap,
            &discovered.extras,
        );
        assert!(snapshot.problems.is_empty(), "{:?}", snapshot.problems);
        assert_eq!(snapshot.integer(builtin::LOADER_SECTION, "wait"), Some(60));
        assert_eq!(snapshot.enabled("defiance.selection"), Some(true));
    }

    #[test]
    fn diagnostics_probe_files_use_the_resolved_config_tree() {
        let base = unique_dir("diagnostics-path").canonicalize().unwrap();
        let exe = base.join("bin");
        std::fs::create_dir_all(&exe).unwrap();
        std::fs::write(exe.join(paths::GAME_EXE), b"").unwrap();
        for root in ["../DefianceLoader", "../custom-loader-root"] {
            std::fs::write(exe.join(paths::BOOTSTRAP_FILE), format!("root = {root}\n")).unwrap();
            install_features(&paths::resolve_against(&exe, root));
            let config = paths::resolve_against(&exe, root).join("config");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(
                config.join(SETTINGS_FILE),
                "[defiance.diagnostics]\nprobe_file = selection.json\n",
            )
            .unwrap();
            let expected = config.join("selection.json");
            std::fs::write(&expected, br#"{"version":1,"probes":[]}"#).unwrap();
            let snapshot = inspect(&exe);
            assert_eq!(
                value_from(&snapshot, None, None, "DEFIANCE.DIAGNOSTICS", "PROBE_FILE"),
                Some(expected.to_string_lossy().into_owned())
            );
            assert_eq!(
                snapshot
                    .text("defiance.diagnostics", "probe_file")
                    .as_deref(),
                Some("selection.json")
            );
            for unchanged in ["", "../outside.json", "C:relative.json"] {
                assert_eq!(
                    api_setting(
                        &snapshot,
                        "defiance.diagnostics",
                        "probe_file",
                        unchanged.into()
                    ),
                    unchanged
                );
            }
            let absolute = base.join("absolute.json").to_string_lossy().into_owned();
            assert_eq!(
                api_setting(
                    &snapshot,
                    "defiance.diagnostics",
                    "probe_file",
                    absolute.clone()
                ),
                absolute
            );
            assert_eq!(
                api_setting(
                    &snapshot,
                    "another.plugin",
                    "probe_file",
                    "selection.json".into()
                ),
                "selection.json"
            );
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn a_second_run_adds_missing_settings_and_preserves_edits() {
        let base = unique_dir("preserve");
        let exe = base.join("bin");
        std::fs::create_dir_all(&exe).unwrap();
        std::fs::write(exe.join(paths::BOOTSTRAP_FILE), "root = data\n").unwrap();
        let first = discover(&exe);
        let core = exe.join("data").join("config").join(SETTINGS_FILE);
        let edited = "; my own comment\n[loader]\nwait = 7\n";
        std::fs::write(&core, edited).unwrap();
        let second = discover(&exe);
        let extended = std::fs::read_to_string(&core).unwrap();
        assert!(extended.starts_with(edited));
        assert_eq!(
            std::fs::read_to_string(core.with_extension("defiance-backup")).unwrap(),
            edited
        );
        discover(&exe);
        assert_eq!(std::fs::read_to_string(&core).unwrap(), extended);
        let snapshot = Snapshot::build(second.paths.clone(), &second.inputs, &second.bootstrap);
        assert_eq!(snapshot.integer(builtin::LOADER_SECTION, "wait"), Some(7));
        // The first snapshot still saw the generated default.
        let before = Snapshot::build(first.paths, &first.inputs, &first.bootstrap);
        assert_eq!(before.integer(builtin::LOADER_SECTION, "wait"), Some(60));
    }

    #[test]
    fn the_bootstrap_plugins_override_beats_root_for_discovery() {
        let base = unique_dir("override");
        let exe = base.join("bin");
        std::fs::create_dir_all(&exe).unwrap();
        std::fs::write(
            exe.join(paths::BOOTSTRAP_FILE),
            "root = data\nplugins = ../old/plugins\n",
        )
        .unwrap();
        let discovered = discover(&exe);
        assert_eq!(
            discovered.paths.plugin_dir,
            base.join("old").join("plugins")
        );
        assert!(discovered.paths.plugin_override);
    }

    #[test]
    fn resolving_does_not_depend_on_the_working_directory() {
        // Paths are derived from the executable directory alone, so a relative
        // root is the same however the process was started.
        let base = unique_dir("cwd");
        let exe = base.join("bin");
        std::fs::create_dir_all(&exe).unwrap();
        let document = parse::parse("root = ../DefianceLoader\n");
        let (paths, _) = Paths::resolve(&exe, &document);
        assert_eq!(paths.config_dir, base.join("DefianceLoader").join("config"));
    }

    #[test]
    fn a_third_party_manifest_declares_its_group_and_settings() {
        let base = unique_dir("third-party");
        let exe = base.join("bin");
        std::fs::create_dir_all(&exe).unwrap();
        std::fs::write(exe.join(paths::BOOTSTRAP_FILE), "root = data\n").unwrap();
        let plugins = exe.join("data").join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        // The catalog pairs a sidecar with its DLL, so both must be present.
        std::fs::write(plugins.join("demo.dll"), b"fixture; never loaded here").unwrap();
        std::fs::write(
            plugins.join("demo.plugin.json"),
            host_abi(r#"{"schema":1,"id":"author.demo","dll":"demo.dll","version":"1.0.0","abi":5,"group":"author.demo","settings":[{"key":"enabled","type":"bool","default":"true","description":"Toggle."},{"key":"token","type":"text","default":"","description":"Secret.","sensitive":true}],"depends":[],"conflicts":[]}"#),
        )
        .unwrap();
        // The first load generates the third-party section with its defaults.
        let _ = discover(&exe);
        let group = exe.join("data").join("config").join(SETTINGS_FILE);
        assert!(
            group.is_file(),
            "the shared settings file was not generated"
        );
        assert!(std::fs::read_to_string(&group)
            .unwrap()
            .contains("enabled = true"));
        // A user edit is honored, and an invalid one blocks the owner.
        std::fs::write(&group, "[author.demo]\nenabled = false\ntoken = s3cret\n").unwrap();
        let snapshot = inspect(&exe);
        assert_eq!(snapshot.enabled("author.demo"), Some(false));
        assert!(snapshot.problems.is_empty(), "{:?}", snapshot.problems);
        let report = snapshot.report();
        assert!(
            report.contains("author.demo.token = <redacted>"),
            "{report}"
        );
        assert!(!report.contains("s3cret"), "{report}");
        std::fs::write(&group, "[author.demo]\nenabled = maybe\n").unwrap();
        let snapshot = inspect(&exe);
        assert!(snapshot.is_blocked("author.demo"));
    }

    #[test]
    fn extra_plugin_dirs_add_a_build_folder_to_the_catalog() {
        let base = unique_dir("extra-dirs");
        let exe = base.join("bin");
        std::fs::create_dir_all(&exe).unwrap();
        std::fs::write(exe.join(paths::BOOTSTRAP_FILE), "root = data\n").unwrap();
        std::fs::create_dir_all(exe.join("data").join("plugins")).unwrap();
        let out = base.join("dev").join("target").join("release");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("demo.dll"), b"fixture; never loaded here").unwrap();
        std::fs::write(
            out.join("demo.plugin.json"),
            host_abi(r#"{"schema":1,"id":"author.demo","dll":"demo.dll","version":"1.0.0","abi":5,"group":"author.demo","settings":[{"key":"enabled","type":"bool","default":"true","description":"Toggle."}],"depends":[],"conflicts":[]}"#),
        )
        .unwrap();
        // The first load seeds settings.ini with an empty list; name the folder
        // there unquoted, backslashes and all, as a user would.
        let _ = discover(&exe);
        let core = exe.join("data").join("config").join(SETTINGS_FILE);
        let seeded = std::fs::read_to_string(&core).unwrap();
        assert!(seeded.contains("extra_plugin_dirs = \"\"\n"), "{seeded}");
        std::fs::write(
            &core,
            seeded.replace(
                "extra_plugin_dirs = \"\"\n",
                &format!("extra_plugin_dirs = {}\n", out.display()),
            ),
        )
        .unwrap();

        let snapshot = discover(&exe).paths;
        assert_eq!(snapshot.extra_plugin_dirs, vec![out.clone()]);
        let snapshot = inspect(&exe);
        assert!(snapshot.problems.is_empty(), "{:?}", snapshot.problems);
        let entry = snapshot
            .catalog
            .entries
            .iter()
            .find(|entry| entry.id() == "author.demo")
            .expect("the build folder's plugin is in the catalog");
        assert_eq!(entry.path, out.join("demo.dll"));
        assert_eq!(snapshot.enabled("author.demo"), Some(true));
        assert!(exe
            .join("data")
            .join("config")
            .join(SETTINGS_FILE)
            .is_file());
        assert!(snapshot
            .report()
            .contains(&format!("plugins+ {}", out.display())));
    }

    #[test]
    fn mixed_case_sidecar_extensions_still_declare_their_group() {
        let base = unique_dir("mixed-case");
        let exe = base.join("bin");
        std::fs::create_dir_all(&exe).unwrap();
        std::fs::write(exe.join(paths::BOOTSTRAP_FILE), "root = data\n").unwrap();
        let plugins = exe.join("data").join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        // The DLL and sidecar are both uppercase; discovery must pair them and
        // strip the extension without regard to case.
        std::fs::write(plugins.join("DEMO.DLL"), b"fixture").unwrap();
        std::fs::write(
            plugins.join("DEMO.PLUGIN.JSON"),
            host_abi(r#"{"schema":1,"id":"author.demo","dll":"demo.dll","version":"1.0.0","abi":5,"group":"author.demo","settings":[{"key":"enabled","type":"bool","default":"true","description":"Toggle."}],"depends":[],"conflicts":[]}"#),
        )
        .unwrap();
        let _ = discover(&exe);
        let group = exe.join("data").join("config").join(SETTINGS_FILE);
        assert!(
            group.is_file(),
            "the mixed-case sidecar did not declare its group"
        );
        let (nodes, warnings) = crate::plan::discover(&plugins);
        assert_eq!(nodes.len(), 1);
        assert!(nodes[0].manifest.is_some(), "{warnings:?}");
        assert!(nodes[0].error.is_none(), "{:?}", nodes[0].error);
    }

    #[test]
    fn repository_fixtures_parse_and_resolve() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tools")
            .join("fixtures");
        let exe = PathBuf::from("C:/Game/bin");

        let text = std::fs::read_to_string(root.join("paths").join("bootstrap_root.ini")).unwrap();
        let (paths, warnings) = Paths::resolve(&exe, &parse::parse(&text));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(paths.root, PathBuf::from("C:/Game/Mods/Defiance"));

        let text =
            std::fs::read_to_string(root.join("paths").join("bootstrap_legacy.ini")).unwrap();
        let (paths, _) = Paths::resolve(&exe, &parse::parse(&text));
        assert_eq!(paths.plugin_dir, PathBuf::from("C:/Game/Legacy/plugins"));
        assert!(paths.plugin_override);

        let text = std::fs::read_to_string(root.join("config").join("quirks.ini")).unwrap();
        let document = parse::parse(&text);
        assert!(document.issues.is_empty(), "{:?}", document.issues);
        assert_eq!(
            document
                .lookup("defiance.example", "greeting")
                .unwrap()
                .0
                .value,
            "hello"
        );
        assert_eq!(
            document
                .lookup("defiance.example", "quoted")
                .unwrap()
                .0
                .value,
            "a; b # c = d"
        );
        assert_eq!(
            document
                .lookup("defiance.example", "duplicate")
                .unwrap()
                .0
                .value,
            "second"
        );

        let text = std::fs::read_to_string(root.join("manifest").join("demo.plugin.json")).unwrap();
        let manifest = manifest::parse(&text, "demo.dll").unwrap();
        assert_eq!(manifest.id, "author.demo");
        assert_eq!(manifest.version.to_string(), "1.2.3");
        assert_eq!(manifest.depends[0].id, "defiance.core");
    }
}

#[cfg(test)]
mod startup_regressions {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "defiance-config-startup-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(path.join("bin")).unwrap();
            super::tests::install_features(&path.join("DefianceLoader"));
            Self(path)
        }
        fn load(&self) -> (Snapshot, bool) {
            let Discovered {
                paths,
                bootstrap,
                inputs,
                extras,
                failures,
                catalog,
            } = read(&self.0.join("bin"), true);
            let pending = legacy_pending(&bootstrap, &inputs);
            (
                build_snapshot(paths, &inputs, &bootstrap, &extras, &failures, catalog),
                pending,
            )
        }

        fn plugin(&self, id: &str) {
            let directory = self.0.join("DefianceLoader/plugins");
            std::fs::create_dir_all(&directory).unwrap();
            let stem = id.replace('.', "_");
            let dll = format!("{stem}.dll");
            std::fs::write(directory.join(&dll), b"fixture; never loaded here").unwrap();
            let manifest = format!(
                r#"{{"schema":1,"id":"{id}","dll":"{dll}","version":"1.0.0","abi":{},"group":"test","settings":[{{"key":"enabled","type":"bool","default":"true","description":"Config view test."}},{{"key":"label","type":"text","default":"default","description":"Config view test."}},{{"key":"fail_init","type":"bool","default":"false","description":"Config view test."}}],"depends":[],"conflicts":[]}}"#,
                defiance_api::ABI_VERSION
            );
            std::fs::write(directory.join(format!("{stem}.plugin.json")), manifest).unwrap();
        }

        fn snapshot(&self, config: &str) -> &'static Snapshot {
            let directory = self.0.join("DefianceLoader/config");
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join(SETTINGS_FILE), config).unwrap();
            Box::leak(Box::new(self.load().0))
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn plugin_snapshot(ids: &[&str], config: &str) -> &'static Snapshot {
        let fixture = Fixture::new();
        for id in ids {
            fixture.plugin(id);
        }
        fixture.snapshot(config)
    }

    fn clear_plugin_settings(ids: &[&str]) {
        let mut settings = PLUGIN_SETTINGS.lock().unwrap_or_else(|p| p.into_inner());
        for id in ids {
            let id = id.to_ascii_lowercase();
            settings.pending.remove(&id);
            settings.committed.remove(&id);
        }
    }

    struct ClearPluginSettings(&'static [&'static str]);

    impl Drop for ClearPluginSettings {
        fn drop(&mut self) {
            clear_plugin_settings(self.0);
        }
    }

    #[test]
    fn startup_migrates_every_legacy_file_and_preserves_originals() {
        let f = Fixture::new();
        let dir = f.0.join("DefianceLoader/config");
        std::fs::create_dir_all(&dir).unwrap();
        let core = "; loader preference\n[loader]\nwait=7\n";
        let infantry = "\u{feff}; custom selection\r\n[defiance.selection]\r\nenabled=false\r\n";
        let absent = "; keep for reinstall\n[author.absent]\ncustom=preserved";
        for (name, text) in [
            ("core", core),
            ("infantry", infantry),
            ("author.absent", absent),
        ] {
            std::fs::write(dir.join(format!("{name}.ini")), text).unwrap();
        }
        // Inspection reports the existing layout and never starts migration.
        assert_eq!(
            inspect(&f.0.join("bin")).enabled("defiance.selection"),
            Some(false)
        );
        assert!(!dir.join(SETTINGS_FILE).exists());
        let (snapshot, _) = f.load();
        assert!(snapshot.problems.is_empty(), "{:?}", snapshot.problems);
        assert_eq!(snapshot.integer("loader", "wait"), Some(7));
        assert_eq!(snapshot.enabled("defiance.selection"), Some(false));
        let settings = std::fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap();
        assert!(settings.contains("; keep for reinstall"));
        assert_eq!(
            parse::parse(&settings)
                .lookup("author.absent", "custom")
                .unwrap()
                .0
                .value,
            "preserved"
        );
        for (name, text) in [
            ("core", core),
            ("infantry", infantry),
            ("author.absent", absent),
        ] {
            assert!(!dir.join(format!("{name}.ini")).exists());
            assert_eq!(
                std::fs::read_to_string(dir.join(format!("{name}.ini.defiance-backup"))).unwrap(),
                text
            );
        }
        f.load();
        assert_eq!(
            std::fs::read_to_string(dir.join(SETTINGS_FILE)).unwrap(),
            settings
        );
        // A stale group file cannot override the now authoritative file.
        std::fs::write(
            dir.join("infantry.ini"),
            "[defiance.selection]\nenabled=true\n",
        )
        .unwrap();
        assert_eq!(f.load().0.enabled("defiance.selection"), Some(false));
    }

    #[test]
    fn migration_write_failure_keeps_legacy_values_and_sources() {
        let f = Fixture::new();
        let dir = f.0.join("DefianceLoader/config");
        std::fs::create_dir_all(&dir).unwrap();
        let original = "[defiance.selection]\nenabled=false\n";
        std::fs::write(dir.join("infantry.ini"), original).unwrap();
        std::fs::create_dir(dir.join("settings.tmp")).unwrap();
        assert_eq!(f.load().0.enabled("defiance.selection"), Some(false));
        assert_eq!(
            std::fs::read_to_string(dir.join("infantry.ini")).unwrap(),
            original
        );
        assert!(!dir.join(SETTINGS_FILE).exists());
    }

    #[test]
    fn shared_manifest_defaults_upgrade_without_overwriting_or_repeating() {
        let f = Fixture::new();
        let plugins = f.0.join("DefianceLoader/plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(
            plugins.join("defiance_plugin_regroup.dll"),
            b"fixture; never loaded here",
        )
        .unwrap();
        std::fs::write(
            plugins.join("defiance_plugin_regroup.plugin.json"),
            include_str!("../../../../plugins/regroup/defiance_plugin_regroup.plugin.json"),
        )
        .unwrap();
        let (snapshot, _) = f.load();
        assert_eq!(
            snapshot
                .text("defiance.regroup", "regroup_hotkey")
                .as_deref(),
            Some("Ctrl+Alt+R")
        );
        let ini = f.0.join("DefianceLoader/config/settings.ini");
        let first = std::fs::read_to_string(&ini).unwrap();
        assert!(first.contains("regroup_hotkey = Ctrl+Alt+R"));
        let manifest = crate::manifest::parse(
            include_str!("../../../../plugins/regroup/defiance_plugin_regroup.plugin.json"),
            "defiance_plugin_regroup.dll",
        )
        .unwrap();
        let help = &manifest
            .settings
            .iter()
            .find(|s| s.key == "regroup_hotkey")
            .unwrap()
            .description;
        for line in help.lines() {
            assert!(
                first.contains(&format!("; {line}\n")),
                "manifest help was not materialized"
            );
        }
        assert!(first.contains("; Default: Ctrl+Alt+R\n"));
        assert!(first.contains("[defiance.selection]"));
        let edited = "\u{feff}; my settings\r\n[defiance.regroup]\r\nregroup_hotkey = F9 ; keep\r\ncustom = untouched\r\n[defiance.selection]\r\nenabled = false";
        std::fs::write(&ini, edited).unwrap();
        inspect(&f.0.join("bin"));
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), edited);
        let (snapshot, _) = f.load();
        let after = std::fs::read_to_string(&ini).unwrap();
        assert!(after.starts_with("\u{feff}; my settings\r\n[defiance.regroup]\r\nregroup_hotkey = F9 ; keep\r\ncustom = untouched\r\n"));
        let document = parse::parse(&after);
        assert!(document.issues.is_empty());
        assert_eq!(
            document
                .lookup("defiance.regroup", "restore_hotkey")
                .unwrap()
                .0
                .value,
            "Ctrl+Alt+U"
        );
        assert!(after.contains("; Default: Ctrl+Alt+U\r\n"));
        assert!(document
            .lookup("defiance.selection", "restore_hotkey")
            .is_none());
        assert_eq!(
            snapshot
                .text("defiance.regroup", "regroup_hotkey")
                .as_deref(),
            Some("F9")
        );
        assert_eq!(snapshot.enabled("defiance.selection"), Some(false));
        assert_eq!(
            std::fs::read_to_string(ini.with_extension("defiance-backup")).unwrap(),
            edited
        );
        f.load();
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), after);
        // Malformed files are never materialized.
        let broken = "[defiance.regroup]\nnot an entry\n";
        std::fs::write(&ini, broken).unwrap();
        assert!(f.load().0.is_blocked("defiance.regroup"));
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), broken);
    }

    #[test]
    fn failed_replacement_preserves_file_and_uses_missing_defaults_in_memory() {
        let f = Fixture::new();
        let dir = f.0.join("DefianceLoader/config");
        std::fs::create_dir_all(&dir).unwrap();
        let ini = dir.join(SETTINGS_FILE);
        let original = "[defiance.selection]\nenabled=false\n";
        std::fs::write(&ini, original).unwrap();
        // Occupy the temporary replacement path to force a write failure.
        std::fs::create_dir(ini.with_extension("tmp")).unwrap();
        let (snapshot, _) = f.load();
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), original);
        assert_eq!(snapshot.enabled("defiance.selection"), Some(false));
        assert_eq!(snapshot.enabled("defiance.movement"), Some(true));
    }

    #[test]
    fn generation_preserves_legacy_policy_across_restarts_until_migration() {
        let f = Fixture::new();
        std::fs::write(
            f.0.join("bin/defiance-loader.ini"),
            "wait=7\nallow_unknown_build=true\n",
        )
        .unwrap();
        for _ in 0..2 {
            let (snapshot, pending) = f.load();
            assert!(pending);
            assert_eq!(snapshot.integer("loader", "wait"), Some(7));
            assert_eq!(
                snapshot.text("loader", "allow_unknown_build").as_deref(),
                Some("true")
            );
            assert!(matches!(
                snapshot.get("loader", "wait").unwrap().provenance,
                snapshot::Provenance::Bootstrap { .. }
            ));
        }
        let core = f.0.join("DefianceLoader/config/settings.ini");
        let original = std::fs::read_to_string(&core).unwrap();
        let bootstrap = parse::parse("wait=7\nallow_unknown_build=true\n");
        migration::apply(&migration::plan_loader_keys(
            &bootstrap,
            &core,
            Some(&original),
        ))
        .unwrap();
        let (snapshot, pending) = f.load();
        assert!(!pending);
        assert_eq!(snapshot.integer("loader", "wait"), Some(7));
        assert!(matches!(
            snapshot.get("loader", "wait").unwrap().provenance,
            snapshot::Provenance::Group { .. }
        ));
    }

    #[test]
    fn startup_gives_an_old_generated_unknown_build_default_the_new_one() {
        let old_help = defaults::setting_help(
            "Allow Core to attempt loading gameplay changes on an unrecognized game version. Leave false for normal play; true does not guarantee compatibility or bypass every plugin's version checks. Restart required.",
            "false",
            "\r\n",
        );
        let old = format!("[loader]\r\n{old_help}allow_unknown_build = false\r\n");
        for (schema, flips) in [(None, true), (Some(1), true), (Some(2), false)] {
            let f = Fixture::new();
            let directory = f.0.join("DefianceLoader/config");
            std::fs::create_dir_all(&directory).unwrap();
            let core = directory.join(SETTINGS_FILE);
            std::fs::write(&core, &old).unwrap();
            if let Some(schema_version) = schema {
                migration::write_state(&directory, &migration::State { schema_version }).unwrap();
            }
            let (snapshot, _) = f.load();
            assert_eq!(
                snapshot.text("loader", "allow_unknown_build").as_deref(),
                Some(if flips { "true" } else { "false" }),
                "schema {schema:?}"
            );
            let text = std::fs::read_to_string(&core).unwrap();
            assert_eq!(
                text.contains("allow_unknown_build = true\r\n"),
                flips,
                "{text}"
            );
            if flips {
                assert_eq!(
                    std::fs::read_to_string(core.with_extension("defiance-backup")).unwrap(),
                    old
                );
            }
            // A false the user writes afterwards stays false.
            std::fs::write(&core, text.replace("= true", "= false")).unwrap();
            let (snapshot, _) = f.load();
            assert_eq!(
                snapshot.text("loader", "allow_unknown_build").as_deref(),
                Some("false")
            );
        }
    }

    #[test]
    fn performance_settings_left_in_loader_keep_applying_until_migrated() {
        let f = Fixture::new();
        std::fs::write(f.0.join("bin/defiance-loader.ini"), "tree_sway=half\n").unwrap();
        let directory = f.0.join("DefianceLoader/config");
        std::fs::create_dir_all(&directory).unwrap();
        let core = directory.join(SETTINGS_FILE);
        std::fs::write(
            &core,
            "[loader]\ngrass_sort = engine\nview_sort = engine\n\
             [defiance.performance]\nview_sort = cached\n",
        )
        .unwrap();
        let performance = builtin::PERFORMANCE_ID;
        let check = |snapshot: &Snapshot| {
            assert_eq!(
                snapshot.text(performance, "grass_sort").as_deref(),
                Some("engine")
            );
            assert_eq!(
                snapshot.text(performance, "view_sort").as_deref(),
                Some("cached")
            );
            assert_eq!(
                snapshot.text(performance, "tree_sway").as_deref(),
                Some("half")
            );
            assert_eq!(
                snapshot.text(performance, "shadow_fit").as_deref(),
                Some("trimmed")
            );
            assert!(snapshot.unknown.is_empty(), "{:?}", snapshot.unknown);
            assert!(snapshot.problems.is_empty());
        };
        for _ in 0..2 {
            let (snapshot, pending) = f.load();
            assert!(pending);
            check(&snapshot);
            let warnings = snapshot.warnings.join("\n");
            assert!(
                warnings.contains("moved from [loader] to [defiance.performance]"),
                "{warnings}"
            );
            assert!(
                warnings.contains("[defiance.performance] wins"),
                "{warnings}"
            );
            // Generation adds no default that would hide a legacy value.
            let text = std::fs::read_to_string(&core).unwrap();
            assert!(
                parse::parse(&text)
                    .lookup(performance, "grass_sort")
                    .is_none(),
                "{text}"
            );
            assert!(
                parse::parse(&text)
                    .lookup(performance, "tree_sway")
                    .is_none(),
                "{text}"
            );
        }
        let original = std::fs::read_to_string(&core).unwrap();
        let bootstrap = parse::parse("tree_sway=half\n");
        migration::apply(&migration::plan_loader_keys(
            &bootstrap,
            &core,
            Some(&original),
        ))
        .unwrap();
        let (snapshot, pending) = f.load();
        assert!(!pending);
        check(&snapshot);
        assert!(
            !snapshot.warnings.join("\n").contains("[loader]"),
            "{:?}",
            snapshot.warnings
        );
    }

    #[test]
    fn performance_tuning_is_not_unloaded_while_the_game_runs() {
        let manifest = manifest::parse(
            include_str!(
                "../../../../plugins/performance/defiance_plugin_feature_performance.plugin.json"
            ),
            "defiance_plugin_feature_performance.dll",
        )
        .unwrap();
        assert_eq!(manifest.id, builtin::PERFORMANCE_ID);
        assert!(!manifest.hot_reload);
        assert_eq!(manifest.group, "core");
    }

    #[test]
    fn invalid_legacy_policy_is_not_hidden_by_generated_defaults() {
        let f = Fixture::new();
        std::fs::write(
            f.0.join("bin/defiance-loader.ini"),
            "allow_unknown_build=maybe\n",
        )
        .unwrap();
        for _ in 0..2 {
            assert!(f.load().0.startup_error().is_some());
        }
    }

    #[test]
    fn unsupported_or_broken_metadata_blocks_before_any_default_writes() {
        for bytes in [
            b"[config]\nschema_version=99\n".as_slice(),
            b"[config]\nschema_version=invalid\n",
            b"\xff\xfe",
        ] {
            let f = Fixture::new();
            let dir = f.0.join("DefianceLoader/config");
            std::fs::create_dir_all(&dir).unwrap();
            let meta = dir.join(migration::METADATA_FILE);
            std::fs::write(&meta, bytes).unwrap();
            assert!(f.load().0.startup_error().is_some());
            assert!(!f.0.join("bin/defiance-loader.ini").exists());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            assert_eq!(std::fs::read(&meta).unwrap(), bytes);
            assert!(inspect(&f.0.join("bin")).startup_error().is_some());
        }
    }

    #[test]
    fn a_failed_reload_restores_settings_after_init_reads_the_candidate() {
        const ID: &str = "test.failed-reload";
        clear_plugin_settings(&[ID]);
        let _cleanup = ClearPluginSettings(&[ID]);
        let startup = plugin_snapshot(
            &[ID],
            "[test.failed-reload]\nlabel = startup\nfail_init = false\n",
        );
        let committed = plugin_snapshot(
            &[ID],
            "[test.failed-reload]\nlabel = committed\nfail_init = false\n",
        );
        let candidate = plugin_snapshot(
            &[ID],
            "[test.failed-reload]\nlabel = candidate\nfail_init = false\n",
        );
        stage_reload(ID, committed).commit();

        let pending = stage_reload(ID, candidate);
        assert_eq!(
            value_from(startup, selected_settings(ID), Some(candidate), ID, "label").as_deref(),
            Some("candidate")
        );
        drop(pending);

        assert_eq!(
            value_from(startup, selected_settings(ID), Some(candidate), ID, "label").as_deref(),
            Some("committed")
        );
    }

    #[test]
    fn dll_reload_planning_uses_accepted_values_and_ignores_pending_candidates() {
        let ids = &["test.reload-plan", "test.unchanged-plan"];
        let startup = plugin_snapshot(
            ids,
            "[test.reload-plan]\nenabled=false\nlabel=startup\n\
             [test.unchanged-plan]\nenabled=false\nlabel=unchanged\n",
        );
        let accepted = plugin_snapshot(
            ids,
            "[test.reload-plan]\nenabled=true\nlabel=accepted\n\
             [test.unchanged-plan]\nenabled=true\nlabel=unrelated-edit\n",
        );
        let candidate = plugin_snapshot(ids, "[test.reload-plan]\nenabled=false\nlabel=pending\n");
        let settings = PluginSettings {
            committed: [("test.reload-plan".to_string(), accepted)].into(),
            pending: [("test.reload-plan".to_string(), candidate)].into(),
        };
        let planning = settings.planning_snapshot(startup);
        assert_eq!(planning.enabled("test.reload-plan"), Some(true));
        assert_eq!(
            planning.text("test.reload-plan", "label").as_deref(),
            Some("accepted")
        );
        assert_eq!(planning.enabled("test.unchanged-plan"), Some(false));
        assert_eq!(
            planning.text("test.unchanged-plan", "label").as_deref(),
            Some("unchanged")
        );
        assert_eq!(startup.enabled("test.reload-plan"), Some(false));
    }

    #[test]
    fn refreshing_one_plugin_does_not_publish_settings_to_another() {
        const A: &str = "test.a";
        const B: &str = "test.b";
        const C: &str = "test.c";
        let ids = &[A, B, C];
        clear_plugin_settings(ids);
        let _cleanup = ClearPluginSettings(&[A, B, C]);
        let startup = plugin_snapshot(
            ids,
            "[test.a]\nlabel = startup-a\nfail_init = false\n\
             [test.b]\nlabel = startup-b\nfail_init = false\n\
             [test.c]\nlabel = startup-c\nfail_init = false\n",
        );
        let accepted_a = plugin_snapshot(
            ids,
            "[test.a]\nlabel = accepted-a\nfail_init = false\n\
             [test.b]\nlabel = startup-b\nfail_init = false\n\
             [test.c]\nlabel = startup-c\nfail_init = false\n",
        );
        let candidate_b = plugin_snapshot(
            ids,
            "[test.a]\nlabel = unapplied-a\nfail_init = false\n\
             [test.b]\nlabel = changed-b\nfail_init = false\n\
             [test.c]\nlabel = unapplied-c\nfail_init = false\n",
        );
        stage_reload(A, accepted_a).commit();

        let pending_b = stage_reload(B, candidate_b);
        assert_eq!(
            value_from(startup, selected_settings(A), Some(candidate_b), A, "label").as_deref(),
            Some("accepted-a")
        );
        assert_eq!(
            value_from(startup, selected_settings(B), Some(candidate_b), B, "label").as_deref(),
            Some("changed-b")
        );
        assert_eq!(
            value_from(startup, selected_settings(C), Some(candidate_b), C, "label").as_deref(),
            Some("startup-c")
        );
        pending_b.commit();

        assert_eq!(
            value_from(startup, selected_settings(A), Some(candidate_b), A, "label").as_deref(),
            Some("accepted-a")
        );
    }

    #[test]
    fn invalid_refresh_leaves_the_last_successful_settings_published() {
        const ID: &str = "test.invalid-refresh";
        clear_plugin_settings(&[ID]);
        let _cleanup = ClearPluginSettings(&[ID]);
        let startup = plugin_snapshot(
            &[ID],
            "[test.invalid-refresh]\nlabel = startup\nfail_init = false\n",
        );
        let committed = plugin_snapshot(
            &[ID],
            "[test.invalid-refresh]\nlabel = committed\nfail_init = false\n",
        );
        let rejected = plugin_snapshot(
            &[ID],
            "[test.invalid-refresh]\nlabel = rejected\nfail_init = maybe\n",
        );
        assert!(rejected.is_blocked(ID));
        stage_reload(ID, committed).commit();

        assert_eq!(
            value_from(startup, selected_settings(ID), Some(rejected), ID, "label").as_deref(),
            Some("committed")
        );
    }
}
