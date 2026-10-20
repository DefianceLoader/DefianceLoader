//! Lossless first-run consolidation of per-group INI files.
//!
//! `settings.ini` becomes the sole authority once it exists. Planning never
//! rewrites source files; after the new file is durable, callers can archive
//! the verified originals beside it.

use super::{migration, parse};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// The consolidated configuration file.
pub const SETTINGS_FILE: &str = "settings.ini";

/// Plan the first consolidation. Existing settings always win, including an
/// empty file, so a later run cannot silently re-import stale group files.
pub fn plan(config_dir: &Path) -> Result<migration::Plan, String> {
    let settings_path = config_dir.join(SETTINGS_FILE);
    if settings_path.exists() {
        return Ok(empty_plan());
    }

    if !config_dir.exists() {
        return Ok(empty_plan());
    }
    let (_, after) = collect(config_dir)?;
    Ok(migration::Plan {
        changes: if after.is_empty() {
            Vec::new()
        } else {
            vec![migration::Change {
                path: settings_path,
                before: None,
                after,
            }]
        },
        refuse: None,
    })
}

/// Archive source INIs after `migration::apply` has durably written settings.
/// Both the destination and recomputed source snapshot must match the planned
/// output, so edits made between planning and applying are never discarded.
pub fn archive_sources(
    config_dir: &Path,
    expected_sources: &str,
    expected_settings: &str,
) -> Result<(), String> {
    let settings_path = config_dir.join(SETTINGS_FILE);
    let installed = fs::read_to_string(&settings_path)
        .map_err(|error| format!("could not verify {}: {error}", settings_path.display()))?;
    if installed != expected_settings {
        return Err(format!(
            "{} changed before legacy files could be archived",
            settings_path.display()
        ));
    }
    let (sources, current) = match collect(config_dir) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            abandon_unchanged_settings(&settings_path, expected_settings)?;
            return Err(format!(
                "{error}; removed this migration's settings.ini so the originals can be retried"
            ));
        }
    };
    if current != expected_sources {
        abandon_unchanged_settings(&settings_path, expected_settings)?;
        return Err(
            "legacy INI files changed after settings.ini was planned; removed this migration's settings.ini so the originals can be retried".into(),
        );
    }
    let backups: Vec<_> = sources
        .iter()
        .map(|source| (source.clone(), unique_backup_path(source)))
        .collect();
    for (source, backup) in &backups {
        if backup.exists() {
            return Err(format!(
                "could not archive {}: {} already exists",
                source.display(),
                backup.display()
            ));
        }
    }
    for (source, backup) in backups {
        fs::rename(&source, &backup)
            .map_err(|error| format!("could not archive {}: {error}", source.display()))?;
    }
    Ok(())
}

fn abandon_unchanged_settings(path: &Path, expected: &str) -> Result<(), String> {
    let current = fs::read_to_string(path).map_err(|error| {
        format!(
            "could not recheck {} before cleanup: {error}",
            path.display()
        )
    })?;
    if current != expected {
        return Err(format!(
            "{} changed during archival; kept it and preserved the legacy files",
            path.display()
        ));
    }
    fs::remove_file(path).map_err(|error| {
        format!(
            "could not remove unchanged {} after archival conflict: {error}",
            path.display()
        )
    })
}

fn collect(config_dir: &Path) -> Result<(Vec<PathBuf>, String), String> {
    let entries = fs::read_dir(config_dir)
        .map_err(|error| format!("could not enumerate {}: {error}", config_dir.display()))?;
    let mut sources = Vec::new();
    for entry in entries {
        let entry = entry
            .map_err(|error| format!("could not enumerate {}: {error}", config_dir.display()))?;
        let path = entry.path();
        let is_ini = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("ini"));
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if is_ini
            && !name.eq_ignore_ascii_case(SETTINGS_FILE)
            && !name.eq_ignore_ascii_case(migration::METADATA_FILE)
            && !entry
                .file_type()
                .map_err(|error| format!("could not inspect {}: {error}", path.display()))?
                .is_file()
        {
            return Err(format!(
                "could not consolidate {}: expected a regular file",
                path.display()
            ));
        }
        if !entry
            .file_type()
            .map_err(|error| format!("could not inspect {}: {error}", path.display()))?
            .is_file()
        {
            continue;
        }
        if is_ini
            && !name.eq_ignore_ascii_case(SETTINGS_FILE)
            && !name.eq_ignore_ascii_case(migration::METADATA_FILE)
        {
            sources.push(path);
        }
    }
    sources.sort_by_key(|path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    });

    let mut sections = BTreeMap::<String, PathBuf>::new();
    let mut keys = BTreeMap::<(String, String), PathBuf>::new();
    let mut preambles = Vec::new();
    let mut bodies = Vec::new();
    let mut preserve_bom = false;
    for path in &sources {
        let text = fs::read_to_string(path)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        if preambles.is_empty() && bodies.is_empty() && text.starts_with('\u{feff}') {
            preserve_bom = true;
        }
        let document = parse::parse(&text);
        if !document.issues.is_empty() {
            return Err(format!(
                "could not consolidate {}: invalid INI at line {}: {}",
                path.display(),
                document.issues[0].line,
                document.issues[0].message
            ));
        }
        for section in section_headers(&text) {
            if let Some(previous) = sections.get(&section) {
                if previous != path {
                    return Err(format!(
                        "could not consolidate {}: section [{}] also appears in {}",
                        path.display(),
                        section,
                        previous.display()
                    ));
                }
            } else {
                sections.insert(section, path.clone());
            }
        }
        for entry in &document.entries {
            let key = (entry.section.clone(), entry.key.clone());
            if let Some(previous) = keys.get(&key) {
                if previous != path {
                    return Err(format!(
                        "could not consolidate {}: [{}] {} also appears in {}",
                        path.display(),
                        entry.section,
                        entry.key,
                        previous.display()
                    ));
                }
            } else {
                keys.insert(key, path.clone());
            }
        }

        let (preamble, body) = split_preamble(&text);
        if parse::parse(&preamble)
            .entries
            .iter()
            .any(|entry| entry.section.is_empty())
        {
            preambles.push(preamble);
            bodies.push(body);
        } else {
            preambles.push(String::new());
            let mut source = preamble;
            source.push_str(&body);
            bodies.push(source);
        }
    }

    // Each legacy file had its own top-level scope. Emit every preamble before
    // any section so those unsectioned values remain top-level in the merged
    // file instead of inheriting the prior file's final section.
    let mut output = String::new();
    if preserve_bom {
        output.push('\u{feff}');
    }
    for preamble in preambles {
        let preamble = if preamble.starts_with('\u{feff}') {
            parse::strip_bom(&preamble)
        } else {
            &preamble
        };
        append_piece(&mut output, preamble);
    }
    for body in bodies {
        let body = if body.starts_with('\u{feff}') {
            parse::strip_bom(&body)
        } else {
            &body
        };
        append_piece(&mut output, body);
    }

    Ok((sources, output))
}

fn split_preamble(text: &str) -> (String, String) {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line
            .strip_suffix('\n')
            .unwrap_or(line)
            .strip_suffix('\r')
            .unwrap_or(line.strip_suffix('\n').unwrap_or(line))
            .trim_start();
        let trimmed = parse::strip_bom(trimmed);
        if trimmed.starts_with('[') {
            return (text[..offset].to_string(), text[offset..].to_string());
        }
        offset += line.len();
    }
    (text.to_string(), String::new())
}

fn append_piece(output: &mut String, piece: &str) {
    if piece.is_empty() {
        return;
    }
    if !output.is_empty() && !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(piece);
}

fn section_headers(text: &str) -> Vec<String> {
    parse::strip_bom(text)
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let rest = line.strip_prefix('[')?;
            let end = rest.find(']')?;
            Some(rest[..end].trim().to_ascii_lowercase())
        })
        .collect()
}

fn unique_backup_path(source: &Path) -> PathBuf {
    let base = source.with_extension(format!(
        "{}.defiance-backup",
        source
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("ini")
    ));
    if !base.exists() {
        return base;
    }
    for suffix in 2u32.. {
        let candidate = source.with_extension(format!(
            "{}.defiance-backup-{suffix}",
            source
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or("ini")
        ));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!("the backup suffix range is unbounded")
}

fn empty_plan() -> migration::Plan {
    migration::Plan {
        changes: Vec::new(),
        refuse: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!("defiance-consolidation-{nonce}"));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn combines_text_and_preserves_comments_bom_and_line_endings() {
        let fixture = Fixture::new();
        let first = "\u{feff}; core comment\r\n[core]\r\nvalue = one\r\n";
        let second = "; plugin comment\n[author.plugin]\nunknown = kept\n";
        fs::write(fixture.0.join("core.ini"), first).unwrap();
        fs::write(fixture.0.join("plugin.ini"), second).unwrap();
        let plan = plan(&fixture.0).unwrap();
        let after = &plan.changes[0].after;
        assert!(after.contains("; core comment\r\n[core]\r\nvalue = one\r\n"));
        assert!(after.contains("; plugin comment\n"));
        assert!(after.contains("[author.plugin]\nunknown = kept\n"));
        assert!(parse::parse(after).issues.is_empty());
        assert!(fixture.0.join("core.ini").exists());
    }

    #[test]
    fn refuses_cross_file_collisions_but_keeps_last_duplicate_within_file() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("a.ini"), "[x]\na=first\na=last\n").unwrap();
        let single_file = plan(&fixture.0).unwrap();
        let parsed = parse::parse(&single_file.changes[0].after);
        assert_eq!(parsed.lookup("x", "a").unwrap().0.value, "last");

        fs::write(fixture.0.join("b.ini"), "[X]\nA=other\n").unwrap();
        let error = plan(&fixture.0).unwrap_err();
        assert!(error.contains("also appears in"));
    }

    #[test]
    fn existing_settings_are_authoritative_and_plan_is_idempotent() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("core.ini"), "[core]\na=old\n").unwrap();
        fs::write(fixture.0.join(SETTINGS_FILE), "").unwrap();
        assert!(plan(&fixture.0).unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(fixture.0.join("core.ini")).unwrap(),
            "[core]\na=old\n"
        );
    }

    #[test]
    fn unsectioned_values_stay_in_the_top_level_scope() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("a.ini"), "root=one\n[plugin]\nx=1\n").unwrap();
        fs::write(
            fixture.0.join("b.ini"),
            "; comment\nother=two\n[other.plugin]\ny=2\n",
        )
        .unwrap();
        let plan = plan(&fixture.0).unwrap();
        let doc = parse::parse(&plan.changes[0].after);
        assert_eq!(doc.top("root").unwrap().0.value, "one");
        assert_eq!(doc.top("other").unwrap().0.value, "two");
        assert_eq!(doc.lookup("plugin", "x").unwrap().0.value, "1");
        assert_eq!(doc.lookup("other.plugin", "y").unwrap().0.value, "2");
    }

    #[test]
    fn archive_checks_snapshot_and_preserves_original_contents() {
        let fixture = Fixture::new();
        let original = "[core]\na=1\n";
        fs::write(fixture.0.join("core.ini"), original).unwrap();
        let plan = plan(&fixture.0).unwrap();
        let settings = &plan.changes[0].after;
        fs::write(fixture.0.join(SETTINGS_FILE), settings).unwrap();
        archive_sources(&fixture.0, settings, settings).unwrap();
        assert!(!fixture.0.join("core.ini").exists());
        assert_eq!(
            fs::read_to_string(fixture.0.join("core.ini.defiance-backup")).unwrap(),
            original
        );
    }

    #[test]
    fn refuses_malformed_or_non_utf8_sources_without_changing_any_file() {
        for bytes in [b"[broken\nkey=value\n".as_slice(), &[0xff, 0xfe]] {
            let fixture = Fixture::new();
            let source = fixture.0.join("core.ini");
            fs::write(&source, bytes).unwrap();
            assert!(plan(&fixture.0).is_err());
            assert_eq!(fs::read(&source).unwrap(), bytes);
            assert!(!fixture.0.join(SETTINGS_FILE).exists());
        }
    }

    #[test]
    fn source_edits_after_planning_prevent_archival() {
        let fixture = Fixture::new();
        let source = fixture.0.join("core.ini");
        fs::write(&source, "[core]\na=1\n").unwrap();
        let migration = plan(&fixture.0).unwrap();
        let expected = &migration.changes[0].after;
        fs::write(fixture.0.join(SETTINGS_FILE), expected).unwrap();
        fs::write(&source, "[core]\na=2\n").unwrap();
        assert!(archive_sources(&fixture.0, expected, expected).is_err());
        assert_eq!(fs::read_to_string(&source).unwrap(), "[core]\na=2\n");
        assert!(!fixture.0.join(SETTINGS_FILE).exists());
        let retry = plan(&fixture.0).unwrap();
        let parsed = parse::parse(&retry.changes[0].after);
        assert_eq!(parsed.lookup("core", "a").unwrap().0.value, "2");
    }

    #[test]
    fn archive_uses_a_unique_backup_and_completed_migration_is_idempotent() {
        let fixture = Fixture::new();
        let source = fixture.0.join("core.ini");
        fs::write(&source, "[core]\na=1\n").unwrap();
        fs::write(fixture.0.join("core.ini.defiance-backup"), "older backup").unwrap();
        let migration = plan(&fixture.0).unwrap();
        let expected = &migration.changes[0].after;
        fs::write(fixture.0.join(SETTINGS_FILE), expected).unwrap();
        archive_sources(&fixture.0, expected, expected).unwrap();
        assert_eq!(
            fs::read_to_string(fixture.0.join("core.ini.defiance-backup")).unwrap(),
            "older backup"
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("core.ini.defiance-backup-2")).unwrap(),
            "[core]\na=1\n"
        );
        assert!(plan(&fixture.0).unwrap().is_empty());
    }

    #[test]
    fn excludes_metadata_and_handles_later_bom_and_missing_final_newline() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join(migration::METADATA_FILE), "not a group file").unwrap();
        fs::write(fixture.0.join("a.ini"), "[first]\na=1\n").unwrap();
        fs::write(fixture.0.join("b.ini"), "\u{feff}[second]\nb=2").unwrap();
        let plan = plan(&fixture.0).unwrap();
        let after = &plan.changes[0].after;
        let parsed = parse::parse(after);
        assert!(parsed.issues.is_empty(), "{:?}", parsed.issues);
        assert_eq!(parsed.lookup("second", "b").unwrap().0.value, "2");
        assert!(!after.contains("not a group file"));
        assert!(fixture.0.join("b.ini").exists());
    }
}
