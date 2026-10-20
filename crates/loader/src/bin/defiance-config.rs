//! Preview or apply the loader's explicit configuration migration.
//!
//! This tool previews by default. `--apply` consolidates legacy group files,
//! migrates bootstrap keys, keeps recoverable backups, and records the schema
//! version only after the settings write succeeds.
//!
//! ```text
//! defiance-config --game "C:\Games\...\bin"    # preview
//! defiance-config --game "..." --apply         # write the changes
//! defiance-config --game "..." --report        # effective config
//! defiance-config --defaults DIR               # explicit developer export
//! ```
//!
//! `--game` (or `DEFIANCE_GAME_DIR`) names the directory holding `trm.exe`,
//! where the bootstrap `defiance-loader.ini` lives. The game root, the folder
//! containing `bin`, is accepted too, and the tool says it used `bin`. A
//! directory with no `trm.exe` at either level is refused, never reported as
//! up to date.
//!
//! Besides moving legacy loader keys into `settings.ini [loader]`, `--apply`
//! removes a legacy `plugins` override that resolves exactly to the default
//! `root/plugins` (see [`migration::plan_default_plugins_override`]).
//!
//! It also reports a legacy `plugins` override that points at a missing
//! directory while plugins exist at the new default, with the exact value to
//! set; it never searches for another path itself.

use std::path::PathBuf;
use std::process::ExitCode;

use defiance_loader::config::{consolidation, migration, parse, paths};
use paths::Paths;

const USAGE: &str = "\
usage: defiance-config [--game DIR] [--apply | --report]
       defiance-config --defaults DIR

  --game DIR      the game's bin directory (holding trm.exe and
                  defiance-loader.ini), or the game folder containing it;
                  defaults to DEFIANCE_GAME_DIR
  (no option)     preview the configuration migration; writes nothing
  --apply         write the previewed changes, keeping .defiance-backup copies
  --report        print every resolved setting with where it came from
  --defaults DIR  write one commented settings.ini into DIR
";

fn main() -> ExitCode {
    let mut game: Option<PathBuf> = std::env::var_os("DEFIANCE_GAME_DIR").map(PathBuf::from);
    let mut apply = false;
    let mut report = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--game" => match args.next() {
                Some(dir) => game = Some(PathBuf::from(dir)),
                None => return fail("--game needs a directory"),
            },
            "--apply" => apply = true,
            "--report" => report = true,
            "--defaults" => match args.next() {
                Some(dir) => return write_defaults(&PathBuf::from(dir)),
                None => return fail("--defaults needs a directory"),
            },
            "--help" | "-h" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => return fail(&format!("unknown argument `{other}`; see --help")),
        }
    }
    let Some(game) = game else {
        return fail(if report {
            "--report needs --game DIR or DEFIANCE_GAME_DIR"
        } else {
            "give --game DIR or set DEFIANCE_GAME_DIR"
        });
    };
    let exe_dir = match paths::locate_exe_dir(&game) {
        Ok((exe_dir, below)) => {
            if below {
                println!(
                    "note: {} is the game root; using {}",
                    game.display(),
                    exe_dir.display()
                );
            }
            exe_dir
        }
        Err(reason) => return fail(&format!("{reason}; no files changed")),
    };
    if report {
        print!("{}", defiance_loader::config::inspect(&exe_dir).report());
        return ExitCode::SUCCESS;
    }

    let bootstrap_text = match read_optional(&exe_dir.join(paths::BOOTSTRAP_FILE)) {
        Ok(text) => text.unwrap_or_default(),
        Err(reason) => return fail(&reason),
    };
    let bootstrap = parse::parse(&bootstrap_text);
    if !bootstrap.issues.is_empty() {
        return fail("bootstrap is not parseable; no files changed");
    }
    let (paths, _) = Paths::resolve(&exe_dir, &bootstrap);

    report_plugin_mismatch(&paths);

    let state = match migration::read_state(&paths.config_dir) {
        Ok(state) => state,
        Err(e) => return fail(&format!("could not read config metadata: {e}")),
    };
    if let Err(reason) = migration::check_supported(&state) {
        return fail(&reason);
    }

    let settings_path = paths.config_dir.join(consolidation::SETTINGS_FILE);
    let settings_text = match read_optional(&settings_path) {
        Ok(text) => text,
        Err(reason) => return fail(&reason),
    };
    if settings_text
        .as_ref()
        .is_some_and(|text| !parse::parse(text).issues.is_empty())
    {
        return fail("settings.ini is not parseable; no files changed");
    }
    let consolidation = if settings_text.is_none() {
        match consolidation::plan(&paths.config_dir) {
            Ok(plan) => plan,
            Err(reason) => return fail(&format!("{reason}; no files changed")),
        }
    } else {
        migration::Plan {
            changes: Vec::new(),
            refuse: None,
        }
    };
    if let Some(reason) = &consolidation.refuse {
        return fail(reason);
    }
    let raw_sources = consolidation
        .changes
        .first()
        .map(|change| change.after.clone());
    let initial_settings = raw_sources
        .as_deref()
        .or(settings_text.as_deref())
        .unwrap_or("");
    if !parse::parse(initial_settings).issues.is_empty() {
        return fail("legacy configuration is not parseable; no files changed");
    }
    let mut settings_plan = migration::plan_loader_keys(
        &bootstrap,
        &settings_path,
        if raw_sources.is_some() {
            Some(initial_settings)
        } else {
            settings_text.as_deref()
        },
    );
    let mut settings_after = settings_plan
        .changes
        .first()
        .map(|change| change.after.clone())
        .unwrap_or_else(|| initial_settings.to_string());
    if let Some(reason) = &settings_plan.refuse {
        return fail(reason);
    }
    // Recording the new schema claims the old generated default is gone, so
    // the plan carries the same flip startup makes, on top of the moved keys.
    if state.schema_version < migration::UNKNOWN_BUILD_DEFAULT_SCHEMA {
        let current = settings_plan
            .changes
            .first()
            .map(|change| change.after.clone())
            .or_else(|| settings_text.clone());
        let flip = migration::plan_unknown_build_default(
            &bootstrap,
            &settings_path,
            current.as_deref().or(Some(initial_settings)),
        );
        if let Some(flipped) = flip.changes.into_iter().next() {
            settings_after = flipped.after.clone();
            match settings_plan.changes.first_mut() {
                Some(change) => change.after = flipped.after,
                None => settings_plan.changes.push(flipped),
            }
        }
    }
    if let Some(change) = settings_plan.changes.first() {
        settings_after = change.after.clone();
    }
    if settings_text.is_none() {
        settings_after =
            defiance_loader::config::complete_settings(&settings_after, &bootstrap, &[]);
        if raw_sources.is_none() {
            match settings_plan.changes.first_mut() {
                Some(change) => change.after = settings_after.clone(),
                None => settings_plan.changes.push(migration::Change {
                    path: settings_path.clone(),
                    before: None,
                    after: settings_after.clone(),
                }),
            }
        }
    }
    let mut plan = migration::Plan {
        changes: Vec::new(),
        refuse: None,
    };
    if raw_sources.is_some() {
        let mut change = consolidation.changes[0].clone();
        change.after = settings_after.clone();
        plan.changes.push(change);
    } else {
        plan.changes.extend(settings_plan.changes.clone());
    }
    if let Some(change) =
        migration::plan_default_plugins_override(&paths, &bootstrap, &bootstrap_text)
    {
        println!(
            "note: the legacy `plugins` override equals the default {}; it only adds \
             a startup warning, so --apply removes it",
            paths.plugin_dir.display()
        );
        plan.changes.push(change);
    }
    if plan.is_empty() {
        println!("configuration is up to date; nothing to migrate");
        if apply {
            if let Err(e) = migration::write_state(&paths.config_dir, &migration::State::default())
            {
                return fail(&format!("could not write config metadata: {e}"));
            }
        }
        return ExitCode::SUCCESS;
    }

    for change in &plan.changes {
        if !change.changed() {
            continue;
        }
        println!("{}", change.path.display());
        for line in change.before.as_deref().unwrap_or("").lines() {
            println!("  - {line}");
        }
        for line in change.after.lines() {
            println!("  + {line}");
        }
    }

    if !apply {
        println!("preview only; pass --apply to write these changes");
        return ExitCode::SUCCESS;
    }
    if let Err(e) = migration::apply(&plan) {
        return fail(&format!("migration failed: {e}"));
    }
    if let Some(expected_sources) = raw_sources.as_deref() {
        if let Err(reason) =
            consolidation::archive_sources(&paths.config_dir, expected_sources, &settings_after)
        {
            return fail(&format!(
                "configuration migrated but legacy files remain: {reason}"
            ));
        }
    }
    if let Err(e) = migration::write_state(&paths.config_dir, &migration::State::default()) {
        return fail(&format!(
            "migration wrote the files but not the metadata: {e}"
        ));
    }
    println!("migration applied");
    ExitCode::SUCCESS
}

/// Write commented defaults for a packaged installation. An existing file is
/// never overwritten, so an upgrade keeps the user's configuration.
fn write_defaults(dir: &std::path::Path) -> ExitCode {
    if let Err(e) = std::fs::create_dir_all(dir) {
        return fail(&format!("could not create {}: {e}", dir.display()));
    }
    let path = dir.join(consolidation::SETTINGS_FILE);
    if path.exists() {
        println!("kept {}", path.display());
        return ExitCode::SUCCESS;
    }
    let state = match migration::read_state(dir) {
        Ok(state) => state,
        Err(error) => return fail(&format!("could not read config metadata: {error}")),
    };
    if let Err(reason) = migration::check_supported(&state) {
        return fail(&reason);
    }
    let sources = match consolidation::plan(dir) {
        Ok(plan) => plan,
        Err(reason) => return fail(&reason),
    };
    if let Some(reason) = sources.refuse {
        return fail(&reason);
    }
    let expected_sources = sources.changes.first().map(|change| change.after.clone());
    let before = expected_sources.as_deref().unwrap_or("");
    if !parse::parse(before).issues.is_empty() {
        return fail("legacy configuration is not parseable; no files changed");
    }
    let text = defiance_loader::config::complete_settings(before, &parse::parse(""), &[]);
    let mut plan = sources;
    if let Some(change) = plan.changes.first_mut() {
        change.after = text.clone();
    } else {
        plan.changes.push(migration::Change {
            path: path.clone(),
            before: None,
            after: text.clone(),
        });
    }
    if let Err(error) = migration::apply(&plan) {
        return fail(&format!("could not write {}: {error}", path.display()));
    }
    if let Some(expected_sources) = expected_sources.as_deref() {
        if let Err(reason) = consolidation::archive_sources(dir, expected_sources, &text) {
            return fail(&format!("wrote defaults but legacy files remain: {reason}"));
        }
    }
    println!("wrote {}", path.display());
    ExitCode::SUCCESS
}

/// Report a legacy `plugins` override that points nowhere while the new default
/// holds plugins. This is a diagnostic, not an automatic move.
fn report_plugin_mismatch(paths: &Paths) {
    if !paths.plugin_override {
        return;
    }
    let has_dlls = |dir: &std::path::Path| {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries.flatten().any(|entry| {
                    entry.path().extension().is_some_and(|extension| {
                        extension.to_string_lossy().eq_ignore_ascii_case("dll")
                    })
                })
            })
            .unwrap_or(false)
    };
    if !has_dlls(&paths.plugin_dir) && has_dlls(&paths.root.join("plugins")) {
        println!(
            "note: the legacy `plugins` override points at {} but it has no DLLs; \
             plugins exist at {}. To migrate, set `plugins = {}` in {}.",
            paths.plugin_dir.display(),
            paths.root.join("plugins").display(),
            paths.root.join("plugins").display(),
            paths.bootstrap.display(),
        );
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("defiance-config: {message}");
    ExitCode::FAILURE
}

fn read_optional(path: &std::path::Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "could not read {}: {e}; no files changed",
            path.display()
        )),
    }
}
