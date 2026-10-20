//! `defiance-plugin-host new`: writes a buildable plugin project from the
//! templates in `templates/`.
//!
//! The templates are compiled into the exe rather than read from the SDK zip,
//! so the exe still scaffolds when copied out of the zip on its own, and every
//! project it writes targets the API, ABI, header and schema this exe was
//! built with. The project carries its own copy of the manifest schema (and,
//! for C++, the SDK headers), so it builds and validates without the SDK.
//!
//! A template file's path and text may hold the tokens in [`Tokens`]; nothing
//! else is substituted, so the workflows' GitHub `${{ ... }}` expressions pass
//! through. `tools/test_sdk_smoke.py` checks that every file under
//! `templates/` is embedded here and that both projects build from the SDK
//! zip alone.
use std::path::{Path, PathBuf};

pub const USAGE: &str =
    "usage: defiance-plugin-host new NAME [--lang rust|cpp] [--id ID] [--dir DIR]

Writes a plugin project that builds, packages and releases as written. NAME is
the plugin's name in lowercase kebab case (my-plugin); its DLL is my_plugin.dll
and its config group is NAME. --lang picks Rust (the default) or C++. --id sets
the manifest id (default local.NAME); namespace it by author (yourname.NAME)
before publishing. DIR defaults to ./NAME and must be empty or missing.";

/// (path below `templates/`, text).
type Template = (&'static str, &'static str);

macro_rules! templates {
    ($($path:literal),* $(,)?) => {
        &[$(($path, include_str!(concat!("../../../templates/", $path)))),*]
    };
}

/// Every project gets these.
const COMMON: &[Template] = templates![
    "common/.gitignore",
    "common/package.ps1",
    "common/{{crate}}.plugin.json",
];
const RUST: &[Template] = templates![
    "rust/.github/workflows/build.yml",
    "rust/Cargo.toml",
    "rust/README.md",
    "rust/build.rs",
    "rust/src/lib.rs",
];
const CPP: &[Template] = templates![
    "cpp/.github/workflows/build.yml",
    "cpp/CMakeLists.txt",
    "cpp/README.md",
    "cpp/build.cmd",
    "cpp/src/plugin.cpp",
];
/// SDK files copied into the project verbatim: (path in the project, text).
const SCHEMA: Template = (
    "schema/plugin.schema.json",
    include_str!("../../../schema/plugin.schema.json"),
);
const HEADERS: &[Template] = &[
    (
        "include/defiance.h",
        include_str!("../../../crates/api/include/defiance.h"),
    ),
    (
        "include/defiance_sites.h",
        include_str!("../../../crates/api/include/defiance_sites.h"),
    ),
    (
        "include/defiance.hpp",
        include_str!("../../../crates/api/include/defiance.hpp"),
    ),
];
const API_MANIFEST: &str = include_str!("../../../crates/api/Cargo.toml");

#[derive(Clone, Copy, PartialEq)]
enum Lang {
    Rust,
    Cpp,
}

/// The values substituted for `{{name}}`, `{{crate}}`, `{{id}}`,
/// `{{sdk_version}}`, `{{abi}}` and `{{build_dir}}`.
struct Tokens {
    name: String,
    krate: String,
    id: String,
    sdk_version: String,
    abi: String,
    build_dir: &'static str,
}

impl Tokens {
    fn fill(&self, text: &str) -> String {
        text.replace("{{name}}", &self.name)
            .replace("{{crate}}", &self.krate)
            .replace("{{id}}", &self.id)
            .replace("{{sdk_version}}", &self.sdk_version)
            .replace("{{abi}}", &self.abi)
            .replace("{{build_dir}}", self.build_dir)
    }
}

/// The SDK's version: `defiance-api`'s `[package]` version, which `defiance-plugin`
/// shares (`mise run bump <level> sdk` moves both).
fn sdk_version() -> String {
    API_MANIFEST
        .lines()
        .skip_while(|line| line.trim() != "[package]")
        .find_map(|line| line.trim().strip_prefix("version = "))
        .map(|quoted| quoted.trim_matches('"').to_string())
        .expect("crates/api/Cargo.toml has a package version")
}

/// A plugin name: lowercase kebab case, so it is also a valid crate name,
/// config group and file stem.
fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && !name.ends_with('-')
        && !name.contains("--")
        && bytes
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// An id the templates can hold in a C, Rust and JSON string literal as is.
fn valid_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Runs `new` with the arguments after it; returns the exit code.
pub fn run(args: impl Iterator<Item = String>) -> i32 {
    let (mut name, mut lang, mut id, mut dir) = (None, Lang::Rust, None, None);
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--lang" => match args.next().as_deref() {
                Some("rust") => lang = Lang::Rust,
                Some("cpp" | "c++") => lang = Lang::Cpp,
                _ => return usage("--lang takes rust or cpp"),
            },
            "--id" => match args.next() {
                Some(value) => id = Some(value),
                None => return usage("--id takes a value"),
            },
            "--dir" => match args.next() {
                Some(value) => dir = Some(PathBuf::from(value)),
                None => return usage("--dir takes a value"),
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            _ if arg.starts_with('-') => return usage(&format!("unknown option {arg}")),
            _ if name.is_none() => name = Some(arg),
            _ => return usage(&format!("unexpected argument {arg}")),
        }
    }
    let Some(name) = name else {
        return usage("NAME is required");
    };
    if !valid_name(&name) {
        return usage(&format!(
            "{name:?} is not a plugin name: use 1-64 lowercase letters, digits and single \
             hyphens, starting with a letter"
        ));
    }
    let id = id.unwrap_or_else(|| format!("local.{name}"));
    if !valid_id(&id) {
        return usage(&format!(
            "{id:?} is not a plugin id: use letters, digits, '.', '_' and '-'"
        ));
    }
    let dir = dir.unwrap_or_else(|| PathBuf::from(&name));
    let tokens = Tokens {
        krate: name.replace('-', "_"),
        name,
        id,
        sdk_version: sdk_version(),
        abi: defiance_api::ABI_VERSION.to_string(),
        build_dir: match lang {
            Lang::Rust => "target/release",
            Lang::Cpp => "build/Release",
        },
    };
    match write_project(&dir, lang, &tokens) {
        Ok(()) => {
            let build = match lang {
                Lang::Rust => "cargo build --release",
                Lang::Cpp => "cmake -S . -B build -A x64 && cmake --build build --config Release",
            };
            println!(
                "Wrote {} plugin {} (id {}) to {}.\nBuild it there with: {build}\nThen see its README.md.",
                if lang == Lang::Rust { "Rust" } else { "C++" },
                tokens.name,
                tokens.id,
                dir.display()
            );
            if tokens.id.starts_with("local.") {
                println!(
                    "Choose an id namespaced by author (--id yourname.{}) before publishing.",
                    tokens.name
                );
            }
            0
        }
        Err(e) => {
            eprintln!("defiance-plugin-host new: {e}");
            1
        }
    }
}

fn usage(problem: &str) -> i32 {
    eprintln!("{problem}\n\n{USAGE}");
    2
}

fn write_project(dir: &Path, lang: Lang, tokens: &Tokens) -> Result<(), String> {
    if dir.exists() {
        let mut entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if entries.next().is_some() {
            return Err(format!("{} exists and is not empty", dir.display()));
        }
    }
    let (own, prefix) = match lang {
        Lang::Rust => (RUST, "rust/"),
        Lang::Cpp => (CPP, "cpp/"),
    };
    let mut files: Vec<(String, String)> = COMMON
        .iter()
        .map(|(path, text)| (path.strip_prefix("common/").unwrap(), *text))
        .chain(
            own.iter()
                .map(|(path, text)| (path.strip_prefix(prefix).unwrap(), *text)),
        )
        .map(|(path, text)| (tokens.fill(path), tokens.fill(text)))
        .collect();
    files.push((SCHEMA.0.to_string(), SCHEMA.1.to_string()));
    if lang == Lang::Cpp {
        files.extend(HEADERS.iter().map(|(p, t)| (p.to_string(), t.to_string())));
    }
    for (path, text) in files {
        // cmd.exe reads batch files most reliably with CRLF line ends.
        let text = if path.ends_with(".cmd") {
            text.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            text
        };
        let target = dir.join(&path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&target, text).map_err(|e| format!("{}: {e}", target.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_ids() {
        assert!(valid_name("my-plugin2"));
        for bad in ["", "My", "2x", "a_b", "a-", "a--b", "a.b"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(valid_id("author.my-plugin_2"));
        for bad in ["", ".a", "a\"b", "a b", "a\\b"] {
            assert!(!valid_id(bad), "{bad}");
        }
    }

    #[test]
    fn sdk_version_is_the_api_crate_version() {
        assert_eq!(sdk_version().split('.').count(), 3);
    }
}
