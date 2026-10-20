//! Where the loader's files live, from the bootstrap file beside the
//! executable. Pure: given an executable directory and a parsed bootstrap it
//! returns the paths, so staging and the runtime can be tested against the same
//! fixtures regardless of the process working directory.
//!
//! `defiance-loader.ini` keeps only bootstrap settings:
//!
//! ```text
//! root = ../DefianceLoader             ; resolved against the executable dir
//! plugins = ../DefianceLoader/plugins  ; optional legacy override
//! ```
//!
//! Everything else lives under `root`: `config/`, `logs/` and `plugins/`. The
//! legacy unsectioned `plugins` key is an override, resolved against the
//! executable directory exactly as before; it is never reinterpreted against
//! `root`. An absolute `root` or `plugins` is used as written.

use super::parse::Document;
use std::path::{Component, Path, PathBuf};

pub const BOOTSTRAP_FILE: &str = "defiance-loader.ini";
/// The game executable; the directory holding it is the executable directory.
pub const GAME_EXE: &str = "trm.exe";
/// Where [`GAME_EXE`] sits below the game root.
pub const EXE_SUBDIR: &str = "bin";
pub const FALLBACK_LOG_FILE: &str = "defiance-loader.log";
pub const DEFAULT_ROOT: &str = "../DefianceLoader";
pub const DEFAULT_PLUGINS: &str = "plugins";
pub const CONFIG_DIR: &str = "config";
pub const LOG_DIR: &str = "logs";
/// The `[loader]` setting naming further plugin folders; see
/// [`parse_extra_plugin_dirs`].
pub const EXTRA_PLUGIN_DIRS: &str = "extra_plugin_dirs";
/// Separates the folders in [`EXTRA_PLUGIN_DIRS`]. `;` starts an INI comment
/// in an unquoted value, and no Windows path can hold `|`.
pub const EXTRA_PLUGIN_DIRS_SEPARATOR: char = '|';

/// The bootstrap keys this version understands. Anything else is kept and
/// reported rather than acted on.
pub const BOOTSTRAP_KEYS: [&str; 2] = ["root", "plugins"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// The directory `trm.exe` and the proxy DLL sit in.
    pub exe_dir: PathBuf,
    /// The add-on tree; `config`, `logs` and `plugins` hang off it by default.
    pub root: PathBuf,
    pub config_dir: PathBuf,
    pub log_dir: PathBuf,
    /// Where plugin DLLs are discovered.
    pub plugin_dir: PathBuf,
    /// Whether `plugin_dir` came from the legacy `plugins` override rather than
    /// `root/plugins`.
    pub plugin_override: bool,
    /// Further folders scanned like `plugin_dir`, after it and in the order
    /// listed, from `[loader] extra_plugin_dirs`. Empty from [`Paths::resolve`];
    /// `config::read` fills it from `settings.ini` before it builds the catalog.
    pub extra_plugin_dirs: Vec<PathBuf>,
    /// The bootstrap file's own path.
    pub bootstrap: PathBuf,
    /// A best-effort log beside the executable, used when `log_dir` cannot be
    /// opened. Startup failure must still leave a trace.
    pub fallback_log: PathBuf,
}

/// Resolve a path string against the executable directory: absolute values are
/// kept, relative ones are joined to `base`. Never resolves against the
/// process working directory. `.` and `..` components are folded lexically, so
/// a resolved path reads cleanly in the log.
pub fn resolve_against(base: &Path, value: &str) -> PathBuf {
    let path = Path::new(value);
    if path.is_absolute() {
        normalize(path)
    } else {
        normalize(&base.join(path))
    }
}

/// Fold `.` and `..` without consulting the filesystem. A leading `..` with
/// nothing to pop is kept only for a relative path.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let popable = matches!(out.components().next_back(), Some(Component::Normal(_)));
                if popable {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The executable directory for a directory a user named: `dir` itself when it
/// holds [`GAME_EXE`], or `dir/bin` when `dir` is the game root. The flag says
/// whether `bin` was added, so a tool can say which directory it used. A
/// directory with neither is refused: reading a bootstrap from the wrong place
/// would report defaults as if they were the installation's configuration.
pub fn locate_exe_dir(dir: &Path) -> Result<(PathBuf, bool), String> {
    if dir.join(GAME_EXE).is_file() {
        return Ok((dir.to_path_buf(), false));
    }
    let below = dir.join(EXE_SUBDIR);
    if below.join(GAME_EXE).is_file() {
        return Ok((below, true));
    }
    Err(format!(
        "{} has no {GAME_EXE}, and neither has {}; give the game's `{EXE_SUBDIR}` \
         directory or the folder that contains it",
        dir.display(),
        below.display()
    ))
}

impl Paths {
    /// The layout on disk, from the executable directory and the parsed
    /// bootstrap. Returns the paths and any warnings (unknown bootstrap keys,
    /// for which the declared default is kept).
    pub fn resolve(exe_dir: &Path, bootstrap: &Document) -> (Paths, Vec<String>) {
        let mut warnings = Vec::new();
        let mut root_value = DEFAULT_ROOT.to_string();
        if let Some((entry, earlier)) = bootstrap.top("root") {
            root_value = entry.value.clone();
            if !earlier.is_empty() {
                warnings.push(format!(
                    "{}:{}: `root` is declared more than once; using line {}",
                    BOOTSTRAP_FILE, entry.line, entry.line
                ));
            }
        }
        let root = resolve_against(exe_dir, &root_value);

        let mut plugin_override = false;
        let mut plugin_dir = root.join(DEFAULT_PLUGINS);
        if let Some((entry, _)) = bootstrap.top("plugins") {
            plugin_override = true;
            plugin_dir = resolve_against(exe_dir, &entry.value);
        }

        for entry in &bootstrap.entries {
            if entry.section.is_empty()
                && !BOOTSTRAP_KEYS.contains(&entry.key.as_str())
                && !super::builtin::LOADER_SETTINGS
                    .iter()
                    .any(|decl| decl.key == entry.key)
                && super::builtin::moved_from_loader(super::builtin::PERFORMANCE_ID, &entry.key)
                    .is_none()
            {
                warnings.push(format!(
                    "{}:{}: unknown bootstrap key `{}` is kept but not used",
                    BOOTSTRAP_FILE, entry.line, entry.key
                ));
            }
        }

        let paths = Paths {
            exe_dir: exe_dir.to_path_buf(),
            config_dir: root.join(CONFIG_DIR),
            log_dir: root.join(LOG_DIR),
            plugin_dir,
            plugin_override,
            extra_plugin_dirs: Vec::new(),
            root,
            bootstrap: exe_dir.join(BOOTSTRAP_FILE),
            fallback_log: exe_dir.join(FALLBACK_LOG_FILE),
        };
        (paths, warnings)
    }

    /// Every folder plugins are discovered in: `plugin_dir` first, then each
    /// extra folder in the order listed. Discovery keeps the first plugin of
    /// each id, so this order decides which copy loads.
    pub fn plugin_dirs(&self) -> Vec<PathBuf> {
        std::iter::once(self.plugin_dir.clone())
            .chain(self.extra_plugin_dirs.iter().cloned())
            .collect()
    }
}

/// The folders in an `extra_plugin_dirs` value: entries separated by
/// [`EXTRA_PLUGIN_DIRS_SEPARATOR`], trimmed, empty ones skipped. A relative
/// entry is refused, since there is no folder it could sensibly be relative to
/// that a plugin author would expect; so is a repeat, or the plugins folder
/// itself (compared without case, as Windows does). A folder that does not
/// exist is kept: discovery reports it, and hot reload picks it up once it
/// appears. Returns the folders and a warning per refused entry.
pub fn parse_extra_plugin_dirs(value: &str, plugin_dir: &Path) -> (Vec<PathBuf>, Vec<String>) {
    let key = |path: &Path| {
        path.to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase()
    };
    let mut seen = vec![key(plugin_dir)];
    let mut dirs = Vec::new();
    let mut warnings = Vec::new();
    for raw in value.split(EXTRA_PLUGIN_DIRS_SEPARATOR) {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let path = Path::new(raw);
        if !path.is_absolute() {
            warnings.push(format!(
                "[loader] {EXTRA_PLUGIN_DIRS}: `{raw}` is not an absolute path and is ignored; \
                 name the folder in full, e.g. D:/dev/my-plugin/target/release"
            ));
            continue;
        }
        let path = normalize(path);
        if seen.contains(&key(&path)) {
            warnings.push(format!(
                "[loader] {EXTRA_PLUGIN_DIRS}: {} is listed more than once, or is the plugins \
                 folder; it is scanned once",
                path.display()
            ));
            continue;
        }
        seen.push(key(&path));
        dirs.push(path);
    }
    (dirs, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse::parse;

    fn exe() -> PathBuf {
        PathBuf::from("C:/Game/bin")
    }

    #[test]
    fn defaults_hang_off_the_root_beside_the_game() {
        let (paths, warnings) = Paths::resolve(&exe(), &parse(""));
        assert!(warnings.is_empty());
        let top = PathBuf::from("C:/Game/DefianceLoader");
        assert_eq!(paths.root, top);
        assert_eq!(paths.config_dir, top.join("config"));
        assert_eq!(paths.log_dir, top.join("logs"));
        assert_eq!(paths.plugin_dir, top.join("plugins"));
        assert!(!paths.plugin_override);
        assert_eq!(paths.bootstrap, exe().join("defiance-loader.ini"));
        assert_eq!(paths.fallback_log, exe().join("defiance-loader.log"));
    }

    #[test]
    fn absolute_root_is_used_as_written() {
        let (paths, _) = Paths::resolve(&exe(), &parse("root = D:/Mods/Defiance\n"));
        assert_eq!(paths.root, PathBuf::from("D:/Mods/Defiance"));
        assert_eq!(paths.plugin_dir, PathBuf::from("D:/Mods/Defiance/plugins"));
    }

    #[test]
    fn legacy_plugins_override_resolves_against_the_executable() {
        let (paths, _) = Paths::resolve(&exe(), &parse("plugins = ../custom/plugins\n"));
        assert_eq!(paths.plugin_dir, PathBuf::from("C:/Game/custom/plugins"));
        assert!(paths.plugin_override);
        // The root default is untouched: the override is not reinterpreted.
        assert_eq!(paths.root, PathBuf::from("C:/Game/DefianceLoader"));
    }

    #[test]
    fn absolute_plugin_override_wins() {
        let (paths, _) = Paths::resolve(&exe(), &parse("plugins = D:/ThirdParty/plugins\n"));
        assert_eq!(paths.plugin_dir, PathBuf::from("D:/ThirdParty/plugins"));
        assert!(paths.plugin_override);
    }

    fn unique_dir(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "defiance-paths-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join(EXE_SUBDIR)).unwrap();
        base
    }

    #[test]
    fn the_executable_directory_is_used_as_given() {
        let game = unique_dir("exe");
        let bin = game.join(EXE_SUBDIR);
        std::fs::write(bin.join(GAME_EXE), b"").unwrap();
        assert_eq!(locate_exe_dir(&bin).unwrap(), (bin.clone(), false));
    }

    #[test]
    fn the_game_root_resolves_to_its_bin_directory() {
        let game = unique_dir("root");
        let bin = game.join(EXE_SUBDIR);
        std::fs::write(bin.join(GAME_EXE), b"").unwrap();
        assert_eq!(locate_exe_dir(&game).unwrap(), (bin, true));
    }

    #[test]
    fn a_directory_without_the_game_is_refused() {
        let game = unique_dir("none");
        // A bootstrap alone does not make a game directory.
        std::fs::write(game.join(EXE_SUBDIR).join(BOOTSTRAP_FILE), b"wait = 15\n").unwrap();
        let error = locate_exe_dir(&game).unwrap_err();
        assert!(error.contains(GAME_EXE), "{error}");
        assert!(locate_exe_dir(&game.join("missing")).is_err());
    }

    #[test]
    fn extra_plugin_dirs_follow_the_plugins_folder_in_order() {
        let (mut paths, _) = Paths::resolve(&exe(), &parse(""));
        assert!(paths.extra_plugin_dirs.is_empty());
        assert_eq!(paths.plugin_dirs(), vec![paths.plugin_dir.clone()]);
        let (dirs, warnings) = parse_extra_plugin_dirs(
            " D:/dev/b/target/release | | C:\\dev\\a\\out ",
            &paths.plugin_dir,
        );
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("D:/dev/b/target/release"),
                PathBuf::from("C:/dev/a/out"),
            ]
        );
        paths.extra_plugin_dirs = dirs.clone();
        assert_eq!(paths.plugin_dirs()[0], paths.plugin_dir);
        assert_eq!(paths.plugin_dirs()[1..], dirs[..]);
    }

    #[test]
    fn extra_plugin_dirs_refuse_relative_repeated_and_the_plugins_folder() {
        let plugin_dir = PathBuf::from("C:/Game/DefianceLoader/plugins");
        let (dirs, warnings) = parse_extra_plugin_dirs(
            "dev/out|D:/Dev/Out|d:/dev/out/|c:/game/defianceloader/plugins|D:/Dev/Other",
            &plugin_dir,
        );
        assert_eq!(
            dirs,
            vec![PathBuf::from("D:/Dev/Out"), PathBuf::from("D:/Dev/Other")]
        );
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings[0].contains("`dev/out` is not an absolute path"));
        assert!(warnings[1].contains("more than once"));
        assert!(warnings[2].contains("more than once"));
    }

    #[test]
    fn unknown_bootstrap_keys_are_reported_not_used() {
        let (_, warnings) = Paths::resolve(
            &exe(),
            &parse("wait = 15\nallow_unknown_build = yes\nunknown = value\nroot = ../X\n"),
        );
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("unknown bootstrap key `unknown`"));
    }
}
