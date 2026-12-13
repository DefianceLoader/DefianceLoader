//! The game builds plugin tests check their sites against, on top of the
//! generic site lookup in [`defiance_sites`].
//!
//! A plugin names each native site by signature or RTTI class through
//! [`Image`], which reads a running module and a DLL mapped from disk alike.
//! What lives here is this project's knowledge of the game: the builds kept in
//! `bin/` and the mapped reference DLLs that let plugin tests check every one.
//! `tools/site_signatures.py` writes the signatures from the addresses known
//! for each build, in `tools/sigs.py`'s encoding.

pub use defiance_sites::{code_ranges, sig, FindError, Image, Signature};

/// Every game build kept in `bin/<store>/<date>/`, oldest first.
pub const BUILDS: [&str; 10] = [
    "gog/2025-12-23",
    "steam/2025-12-23",
    "gog/2026-09-14",
    "steam/2026-09-22",
    "gog/2026-09-25",
    "steam/2026-09-25",
    "gog/2026-10-07",
    "steam/2026-10-07",
    "gog/2026-12-10",
    "steam/2026-12-10",
];

/// The 2026 builds: [`BUILDS`] without the December 2025 ones, which predate
/// much of what the plugins hook.
pub const BUILDS_2026: [&str; 8] = [
    "gog/2026-09-14",
    "steam/2026-09-22",
    "gog/2026-09-25",
    "steam/2026-09-25",
    "gog/2026-10-07",
    "steam/2026-10-07",
    "gog/2026-12-10",
    "steam/2026-12-10",
];

/// `bin/<build>/<dll>` mapped, or `None` when this checkout lacks it (the game
/// files are never committed). For tests.
pub fn reference(build: &str, dll: &str) -> Option<crate::pe::Mapped> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../bin")
        .join(build)
        .join(dll);
    path.exists()
        .then(|| crate::pe::map(&path).unwrap_or_else(|e| panic!("{e}")))
}

/// Every `world2.dll` in `bin/`, as (build, mapped).
pub fn reference_world2() -> Vec<(&'static str, crate::pe::Mapped)> {
    BUILDS
        .iter()
        .filter_map(|build| reference(build, "world2.dll").map(|m| (*build, m)))
        .collect()
}
