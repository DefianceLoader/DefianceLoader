//! Build identity, patch units and shared services for the built-in feature
//! plugins.
//!
//! Core recognises the (logic.dll, game.dll) pair the game loaded: the
//! reference build, a verified build whose sites are found by signature, or a
//! layout variant resolved offline. Each built-in feature's code is a set of
//! patch units (`tools/units.py`), one per module it patches, resolved per
//! build (`tools/variant.py`). Core embeds every supported build's units; when
//! a feature plugin installs, Core relocates that feature's units if the build
//! calls for it, links them into a pool near their module and writes their
//! sites under the calling plugin's ownership (`Api::patch_bytes`).

use core::ffi::{c_char, c_void, CStr};
use defiance_api::{Api, PatchContractV1, Plugin, ABI_VERSION, LOG_ERROR, LOG_INFO, LOG_WARN};
use defiance_core::apply::{module_image, Process};
use defiance_core::install::{needs_relocation, Scan};
use defiance_core::unit::Unit;
use defiance_core::Target;
use defiance_feature_sdk::units::Embedded;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
mod ammo_menu;
mod facets;
mod game;
/// Diagnostic, never shipped (feature `inspect-probe`), kept privately.
#[cfg(feature = "inspect-probe")]
mod inspect_probe;
mod layout_facts;
mod multiplayer;
mod patch;
/// Shared with the performance plugin (`plugins/performance/src/lib.rs`),
/// which uses the kinds Core's own hooks do not.
#[allow(dead_code)]
mod plan;
mod relation;
mod selection;
mod session;
mod sites;
mod sites_service;
mod squad_panel;
mod symbols;
#[cfg(feature = "test-host")]
pub mod test_host;
defiance_feature_sdk::service_handshake!();

#[cfg(feature = "parity-test")]
#[no_mangle]
pub extern "C" fn defiance_test_game_access() -> *const defiance_api::GameAccessV1 {
    &game::API
}

static NAME: &[u8] = b"defiance.core\0";
static VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "\0");

/// Every supported build's units, from `tools/variants/<build>/units/`
/// (`build.rs`).
static UNITS: &[Embedded] = include!(concat!(env!("OUT_DIR"), "/units.rs"));

/// The build the units were written for, and relocated from.
const REFERENCE: &str = "reference";

/// A build whose classes gained members: its units were assembled from the
/// same source with that build's layout (`tools/layouts/*.json`) and resolved
/// against its DLLs (`tools/variant.py`), so they apply without relocation.
/// Both modules' hashes are the variant's identity: a logic.dll from one build
/// with a game.dll from another is refused, never patched.
struct Variant {
    /// The folder under `tools/variants/` its units come from.
    build: &'static str,
    logic_sha: &'static str,
    game_sha: &'static str,
    /// The build's squad AI facet roster getter slot (reference 0x3b8); one
    /// class offset the shared `GameAccessV1` table reads directly.
    roster_slot: usize,
}

static VARIANTS: &[Variant] = &[
    Variant {
        build: "gog-2026-09-14",
        logic_sha: "eb8674f1d16595a3e9cf6a9ec0062735b1184976495d8d6ade36f7e2574e8aab",
        game_sha: "bc2af42369f9f6fe70e206ae4846f8f0e46ac01cca9a325c8159ee04a9b5e405",
        roster_slot: 0x3d0,
    },
    Variant {
        build: "steam-2026-09-22",
        logic_sha: "30264904e1d5199b954bafbd7828cf7190930c246d35fa7b94eefa915e8f0c38",
        game_sha: "d926a213731d73bac8ccc56b50e2b4292fe8613c7a9bb7c8b9fc9132c122ed25",
        roster_slot: 0x3d0,
    },
    Variant {
        build: "gog-2026-09-25",
        logic_sha: "1216d627c7288c7db6940168363be582232ed4d3cb860b8b8c8d7489652eca74",
        game_sha: "8ec30a0b59aebf2240f00229d54a0f58e2e338f9ab3511046c9ff36970dd1489",
        roster_slot: 0x3d0,
    },
    Variant {
        build: "steam-2026-09-25",
        logic_sha: "adb3ad95926036809b4e554b466bef33d4ac7aa5303e59a9e4a940890bc334b5",
        game_sha: "c336b5ed4a367628a9c370457d82b1d4e75cab9007cffe5354e27688e836f98e",
        roster_slot: 0x3d0,
    },
    Variant {
        build: "gog-2026-10-07",
        logic_sha: "da62ed73b43fafa8af0f25fba0501bff641a0cfd1bfb0d3a0b8777a1b0d99271",
        game_sha: "035670a755180bb5adb421952bd38858dfc77ce823096e24dc4a0fdbf7b94d4c",
        roster_slot: 0x3d0,
    },
    Variant {
        build: "steam-2026-10-07",
        logic_sha: "fdb1d3bb7fdd0a47ac1b8a530cf0ee302fa2a96cc7283972504b0aa41ab2336f",
        game_sha: "28e091a611901ea775355d95bbd131b52e4d3ba7f90f81af839b7c2061ce83e2",
        roster_slot: 0x3d0,
    },
    Variant {
        build: "gog-2026-12-10",
        logic_sha: "b86fa7d993d03231cdf4c81c86fd6a52dc21d0b8e104bdee6b495eb80e3bd6a9",
        game_sha: "cf074576833a48a29721cf9e676ab154ae0e2970580ded3e18be1d67e7ac7114",
        roster_slot: 0x3d0,
    },
    Variant {
        build: "steam-2026-12-10",
        logic_sha: "004485625ec6db107ea86c9a572e2c26ff863f5a8efd018b1c33cf3e25234caa",
        game_sha: "be4321e236bda3aa443d0387a806dcdf3334a9ea82a53fb516d7c09c6c304969",
        roster_slot: 0x3d0,
    },
];

/// The reference build's roster getter slot.
const REFERENCE_ROSTER_SLOT: usize = 0x3b8;

fn variant_for(logic_sha: &str, game_sha: &str) -> Option<&'static Variant> {
    VARIANTS
        .iter()
        .find(|v| v.logic_sha == logic_sha && v.game_sha == game_sha)
}

/// Builds whose addresses moved but whose class layout did not, as one
/// (logic.dll, game.dll) hash pair each: relocation carries them. A pair, not
/// two lists, so a logic.dll from one build cannot be paired with a game.dll
/// from another. Each hash must also appear in that module's `verified_sha`.
static VERIFIED_PAIRS: &[(&str, &str)] = &[(
    "d320f848508c45c9f04df235204b5fbc9ffbb1b7f869e4c5a58d80bb2ecc10ed",
    "dc10419f417aed4ecff348b7c96b3c7c574a9a2541f76c5fbc35eb92dbc716d6",
)];

fn verified_pair(logic_sha: &str, game_sha: &str) -> bool {
    VERIFIED_PAIRS
        .iter()
        .any(|&(logic, game)| logic == logic_sha && game == game_sha)
}

/// How Core patches a (logic.dll, game.dll) pair.
enum Choice {
    /// A layout-changing build: its own units, applied without relocation.
    Variant(&'static Variant),
    /// The reference pair, or a verified pair relocation carries.
    Reference,
    /// `allow_unknown_build`: at most one module is recognized; patch by
    /// signature.
    Unknown(Option<Known>),
}

impl Choice {
    /// The builds the probe tries first: the recognized module's, if any.
    fn prefer(&self) -> &[&'static str] {
        match self {
            Choice::Unknown(Some(known)) => &known.builds,
            _ => &[],
        }
    }
}

/// The recognized module of a pair whose other module is not: its name and
/// the builds whose hash it has. Such a pair is patched only as one of those
/// builds, matched in every site ([`mixed_refusal`]).
struct Known {
    module: &'static str,
    builds: Vec<&'static str>,
}

/// The builds whose `module` ("logic.dll" or "game.dll") has `sha`: the
/// reference (its own hash or a verified one) and each variant. `own` is the
/// reference build's Core unit for that module.
fn builds_of(module: &str, sha: &str, own: &Unit) -> Vec<&'static str> {
    let reference =
        (sha == own.source_sha256 || own.verified.iter().any(|v| v == sha)).then_some(REFERENCE);
    let variants = VARIANTS.iter().filter(|v| {
        sha == match module {
            "logic.dll" => v.logic_sha,
            _ => v.game_sha,
        }
    });
    reference
        .into_iter()
        .chain(variants.map(|v| v.build))
        .collect()
}

/// The units for a pair, or None to refuse it. `logic` and `game` are the
/// reference build's Core units, which name its hashes and the verified
/// builds. `allow_unknown_build` opens the signature path when at most one
/// module is one a supported pair names (the reference, a verified build or
/// a variant), so two recognized modules from different builds are never
/// patched together.
fn choose(
    logic_sha: &str,
    game_sha: &str,
    logic: &Unit,
    game: &Unit,
    allow_unknown: bool,
) -> Option<Choice> {
    if let Some(v) = variant_for(logic_sha, game_sha) {
        return Some(Choice::Variant(v));
    }
    if (logic_sha == logic.source_sha256 && game_sha == game.source_sha256)
        || verified_pair(logic_sha, game_sha)
    {
        return Some(Choice::Reference);
    }
    if !allow_unknown {
        return None;
    }
    let known = |module, builds: Vec<_>| (!builds.is_empty()).then_some(Known { module, builds });
    match (
        known("logic.dll", builds_of("logic.dll", logic_sha, logic)),
        known("game.dll", builds_of("game.dll", game_sha, game)),
    ) {
        (Some(_), Some(_)) => None,
        (logic, game) => Some(Choice::Unknown(logic.or(game))),
    }
}

/// Why a pair with one recognized module is refused after probing, or None
/// to patch it: the probe must take one of that module's builds, and every
/// plugin's sites must match it. Anything less would put a build's units on a
/// module whose class offsets they may not have.
fn mixed_refusal(choice: &Choice, probe: Option<&Probe>) -> Option<String> {
    let Choice::Unknown(Some(known)) = choice else {
        return None;
    };
    let builds = known.builds.join(", ");
    let why = match probe {
        Some(Ok(found)) if !known.builds.contains(&found.build) => {
            format!("its sites are those of {}, not {builds}", found.build)
        }
        Some(Ok(found)) if !found.others.is_empty() => format!(
            "not every site of the {} units matches it ({})",
            found.build,
            found.others.keys().cloned().collect::<Vec<_>>().join(", ")
        ),
        Some(Ok(_)) => return None,
        Some(Err(rejected)) => format!(
            "no supported build's sites match it ({})",
            rejected.join("; ")
        ),
        None => "it was not probed".to_string(),
    };
    let other = match known.module {
        "logic.dll" => "game.dll",
        _ => "logic.dll",
    };
    Some(format!(
        "{} is the {builds} build's and {other} is unrecognized, but {why}; refusing rather \
         than patching mismatched modules",
        known.module
    ))
}

/// Every tracked build's unit descriptors, every plugin's: (build, name,
/// descriptor, code digest). Core installs only its own units, but tells an
/// unrecognized build's layout apart by all of them, and lets a plugin take
/// another build's units only where they are the same code.
static SIGNATURES: &[(&str, &str, &str, u64)] =
    include!(concat!(env!("OUT_DIR"), "/signatures.rs"));

/// What probing an unrecognized pair found: the build whose units Core takes,
/// and which plugins take another build's.
#[derive(Debug, PartialEq)]
struct Found {
    /// The build whose units Core takes: its class offsets and roster slot
    /// are the ones Core's services read.
    build: &'static str,
    roster_slot: usize,
    /// Each plugin whose sites do not all match `build`: the build whose
    /// units it takes instead, or why no build's will do. Every other plugin
    /// takes `build`.
    others: BTreeMap<String, Result<&'static str, String>>,
    /// The plugin each of `build`'s units belongs to, by unit name.
    plugins: BTreeMap<&'static str, String>,
    /// How many of `build`'s layout facts the pair's code confirms, of
    /// [`layout_facts::WITNESSES`]; the rest have no unique witness there.
    facts: usize,
}

impl Found {
    /// The build whose units the plugin owning `unit` takes. A plugin no
    /// build fits keeps `build`, whose relocation then names the site it
    /// misses.
    fn build_of(&self, unit: &str) -> &'static str {
        match self
            .plugins
            .get(unit)
            .and_then(|plugin| self.others.get(plugin))
        {
            Some(Ok(build)) => build,
            _ => self.build,
        }
    }
}

/// What probing an unrecognized pair found, or why each build was turned
/// down.
type Probe = Result<Found, Vec<String>>;

/// The candidates for an unrecognized pair, newest variant first and the
/// reference last: a modded build is likeliest to have been made from the
/// latest release.
fn candidates() -> impl Iterator<Item = (&'static str, usize)> {
    VARIANTS
        .iter()
        .rev()
        .map(|v| (v.build, v.roster_slot))
        .chain([(REFERENCE, REFERENCE_ROSTER_SLOT)])
}

/// One candidate build's units matched against a pair.
struct Matched {
    build: &'static str,
    roster_slot: usize,
    /// Each unit, its code digest, and why its sites do not match the pair
    /// (None when they all do).
    units: Vec<(&'static str, Unit, u64, Option<String>)>,
}

impl Matched {
    fn plugins(&self) -> std::collections::BTreeSet<&str> {
        self.units
            .iter()
            .map(|(_, unit, ..)| unit.plugin.as_str())
            .collect()
    }

    fn of<'a>(
        &'a self,
        plugin: &'a str,
    ) -> impl Iterator<Item = &'a (&'static str, Unit, u64, Option<String>)> + 'a {
        self.units
            .iter()
            .filter(move |(_, unit, ..)| unit.plugin == plugin)
    }

    /// Why `plugin`'s units do not all match the pair; None when they do.
    fn miss<'a>(&'a self, plugin: &'a str) -> Option<&'a str> {
        self.of(plugin).find_map(|(.., miss)| miss.as_deref())
    }

    /// Whether `plugin`'s units here are those of `other` but for where their
    /// sites are: the same names, the same blobs, and descriptors alike
    /// ([`Unit::equivalent`]), so either build's relocate to the same patch.
    fn same_code(&self, other: &Matched, plugin: &str) -> bool {
        let mut mine: Vec<_> = self.of(plugin).collect();
        let mut theirs: Vec<_> = other.of(plugin).collect();
        mine.sort_by_key(|(name, ..)| *name);
        theirs.sort_by_key(|(name, ..)| *name);
        mine.len() == theirs.len()
            && mine
                .iter()
                .zip(&theirs)
                .all(|(a, b)| a.0 == b.0 && a.2 == b.2 && a.1.equivalent(&b.1))
    }
}

/// The build Core takes for an unrecognized pair, and the build each plugin
/// takes. A candidate every unit of which, every plugin's, finds all its
/// sites once and unmoved apart in `logic` and `game` is taken whole, the
/// first one there is. Failing that, Core takes the candidate whose Core
/// units match and whose units most plugins' match (the first on a tie): a
/// build like that one in Core's sites but no others is not that build. A
/// plugin whose sites do not all match it takes the first other candidate
/// they all match whose units for it are the same code, so one plugin's moved
/// site stops no other; with none, its units are refused. `prefer`'s builds
/// are tried first, in candidate order: a pair one of whose modules is
/// recognized is that module's build if every site matches. A candidate
/// whose layout facts the pair's code contradicts ([`layout_facts`]) is
/// turned down before its sites are looked at: its units would write its
/// class offsets into a pair that has others. The probe is quiet: init logs
/// what it chose, and relocation explains a miss.
fn probe(logic: &[u8], game: &[u8], prefer: &[&str]) -> Probe {
    // Builds share most of their patterns: each is looked for once per module.
    let mut seen: std::collections::HashMap<(bool, Vec<Option<u8>>), Vec<usize>> =
        Default::default();
    let mut rejected = Vec::new();
    let mut matched = Vec::new();
    let mut order: Vec<_> = candidates().collect();
    order.sort_by_key(|(build, _)| !prefer.contains(build));
    let facts = layout_facts::read(logic, game);
    'builds: for (build, roster_slot) in order {
        let differ = layout_facts::disagreements(build, &facts);
        if !differ.is_empty() {
            rejected.push(format!(
                "{build}: its layout facts differ ({})",
                differ.join("; ")
            ));
            continue;
        }
        let mut units = Vec::new();
        for &(_, name, descriptor, code) in SIGNATURES.iter().filter(|(b, ..)| *b == build) {
            let unit = match Unit::parse(descriptor) {
                Ok(unit) => unit,
                Err(e) => {
                    rejected.push(format!("{build} {name}: {e}"));
                    continue 'builds;
                }
            };
            let (is_logic, image) = match unit.module.as_str() {
                "logic.dll" => (true, logic),
                "game.dll" => (false, game),
                other => {
                    rejected.push(format!("{build} {name}: no module {other}"));
                    continue 'builds;
                }
            };
            let miss = defiance_core::scan::Moves::find_by(&unit.sites, |pattern| {
                seen.entry((is_logic, pattern.to_vec()))
                    .or_insert_with(|| defiance_core::scan::scan(image, pattern))
                    .clone()
            })
            .err()
            .map(|(e, _)| format!("{name}: {e}"));
            units.push((name, unit, code, miss));
        }
        let candidate = Matched {
            build,
            roster_slot,
            units,
        };
        if candidate.units.iter().all(|(.., miss)| miss.is_none()) {
            return Ok(found(&candidate, &[], &facts));
        }
        if let Some(miss) = candidate.miss("core") {
            rejected.push(format!("{build}: {miss}"));
        }
        matched.push(candidate);
    }
    let core = matched
        .iter()
        .enumerate()
        .filter(|(_, candidate)| candidate.miss("core").is_none())
        .max_by_key(|(at, candidate)| {
            let fits = candidate
                .plugins()
                .iter()
                .filter(|plugin| candidate.miss(plugin).is_none())
                .count();
            (fits, std::cmp::Reverse(*at))
        });
    match core {
        Some((_, chosen)) => Ok(found(chosen, &matched, &facts)),
        None => Err(rejected),
    }
}

/// `chosen` as the build Core takes, each plugin it does not fit taking the
/// first of `matched` that fits it with the same code; `facts` are the
/// layout facts read from the pair, none of which contradicts `chosen`.
fn found(chosen: &Matched, matched: &[Matched], facts: &[Option<i32>]) -> Found {
    let others = chosen
        .plugins()
        .into_iter()
        .filter_map(|plugin| {
            let miss = chosen.miss(plugin)?;
            let other = matched
                .iter()
                .find(|other| {
                    other.build != chosen.build
                        && other.miss(plugin).is_none()
                        && chosen.same_code(other, plugin)
                })
                .map(|other| other.build)
                .ok_or_else(|| {
                    format!("{miss}, and no build its sites match has the same {plugin} units")
                });
            Some((plugin.to_string(), other))
        })
        .collect();
    Found {
        build: chosen.build,
        roster_slot: chosen.roster_slot,
        others,
        plugins: chosen
            .units
            .iter()
            .map(|(name, unit, ..)| (*name, unit.plugin.clone()))
            .collect(),
        facts: facts.iter().flatten().count(),
    }
}

/// One probe per process: init and the patch contract must patch an
/// unrecognized pair as the same build, and the scan is not free. `images`
/// reads the unmodified (logic.dll, game.dll) images when nothing has
/// probed yet; `prefer` is [`probe`]'s.
static PROBED: std::sync::OnceLock<Probe> = std::sync::OnceLock::new();

fn probed(
    prefer: &[&str],
    images: impl FnOnce() -> Result<(Vec<u8>, Vec<u8>), String>,
) -> Result<&'static Probe, String> {
    if let Some(found) = PROBED.get() {
        return Ok(found);
    }
    let (logic, game) = images()?;
    Ok(PROBED.get_or_init(|| probe(&logic, &game, prefer)))
}

/// The build whose units patch `choice`, and its roster slot. An unknown
/// pair takes the probed build; None when no build matches it, and then no
/// build's units apply: their class offsets may be stale for this pair.
fn build_for(choice: &Choice, probe: Option<&Probe>) -> Option<(&'static str, usize)> {
    match (choice, probe) {
        (Choice::Variant(v), _) => Some((v.build, v.roster_slot)),
        (Choice::Reference, _) => Some((REFERENCE, REFERENCE_ROSTER_SLOT)),
        (Choice::Unknown(_), Some(Ok(found))) => Some((found.build, found.roster_slot)),
        (Choice::Unknown(_), _) => None,
    }
}

/// Why Core installs no build-specific units: set once, by `init`, when
/// `allow_unknown_build` lets through a pair no supported build's sites all
/// match. Core then stays up with the services that need no units, and its
/// `patch` service refuses every plugin's units with this reason.
static NO_UNITS: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Core's own hook sites in game.dll at `base`, from Core's game unit `own`
/// (already relocated where the build calls for it): the lobby connection,
/// and the tactical state's constructor and destructor. Each is an error when
/// the unit has no such site.
fn self_hook_sites(
    own: &Unit,
    base: usize,
) -> (Result<usize, String>, Result<(usize, usize), String>) {
    let site = |name: &str| {
        own.sites
            .iter()
            .find(|site| site.name == name)
            .map(|site| base + site.start)
            .ok_or_else(|| format!("the build has no {name} site"))
    };
    let tactical_state = site("tactical_state_ctor")
        .and_then(|ctor| site("tactical_state_dtor").map(|dtor| (ctor, dtor)));
    (site("lobby_connect"), tactical_state)
}

/// A build's units, parsed, each beside its embedded form.
fn units_of(build: &str) -> Result<Vec<(Unit, &'static Embedded)>, String> {
    UNITS
        .iter()
        .filter(|embedded| embedded.build == build)
        .map(|embedded| {
            Unit::parse(embedded.descriptor)
                .map(|unit| (unit, embedded))
                .map_err(|e| format!("{build} {}: {e}", embedded.name))
        })
        .collect()
}

/// Core's own unit for `module` ("logic.dll" or "game.dll"): the build
/// anchors, and the sites of the functions Core hooks itself.
fn core_unit(units: &[(Unit, &'static Embedded)], module: &str) -> Result<Unit, String> {
    units
        .iter()
        .find(|(unit, _)| unit.plugin == "core" && unit.module == module)
        .map(|(unit, _)| unit.clone())
        .ok_or_else(|| format!("no Core unit for {module}"))
}

type NativeHookSites = (Option<usize>, Option<(usize, usize)>);

/// Resolve Core's optional self-hook sites with the same build pair and
/// relocation rules used during init, without allocating pools or publishing
/// services. Relocation reads game.dll's original view, so the sites resolve
/// the same before and after Core hooks them.
fn native_hook_sites(api: &Api) -> Result<NativeHookSites, String> {
    let logic_target = module_target(api, "logic.dll").ok_or("logic.dll is not loaded")?;
    let game_target = module_target(api, "game.dll").ok_or("game.dll is not loaded")?;
    let logic_sha = defiance_core::sha256::file(&logic_target.path)
        .map_err(|e| format!("hashing logic.dll: {e}"))?;
    let game_sha = defiance_core::sha256::file(&game_target.path)
        .map_err(|e| format!("hashing game.dll: {e}"))?;
    let scan = if config_flag(api, "", "allow_unknown_build") {
        Scan::Unknown
    } else {
        Scan::Default
    };
    let reference = units_of(REFERENCE)?;
    let choice = choose(
        &logic_sha,
        &game_sha,
        &core_unit(&reference, "logic.dll")?,
        &core_unit(&reference, "game.dll")?,
        scan == Scan::Unknown,
    )
    .ok_or("logic.dll and game.dll are not a supported build pair")?;
    let outcome = match choice {
        Choice::Unknown(_) => Some(probed(choice.prefer(), || {
            let original = |target: &Target, name: &str| {
                plan::original_image(target.base as *const u8, target.size)
                    .ok_or_else(|| format!("{name} is unreadable"))
            };
            Ok((
                original(&logic_target, "logic.dll")?,
                original(&game_target, "game.dll")?,
            ))
        })?),
        _ => None,
    };
    if let Some(why) = mixed_refusal(&choice, outcome) {
        return Err(why);
    }
    // A pair no build matches still has Core's own hooks, at the reference
    // unit's sites found by signature; they are function entries Core hooks
    // with Rust, not unit code.
    let units = match build_for(&choice, outcome) {
        Some((REFERENCE, _)) | None => reference,
        Some((build, _)) => units_of(build)?,
    };
    let own = core_unit(&units, "game.dll")?;
    let pristine = needs_relocation(&game_sha, &own.source_sha256, &own.verified, scan)
        .then(|| {
            plan::original_image(game_target.base as *const u8, game_target.size)
                .ok_or("game.dll is unreadable")
        })
        .transpose()?;
    let own = match pristine {
        Some(image) => own
            .relocate(&image, &game_sha)
            .map_err(|e| format!("game.dll: {e}"))?,
        None => own,
    };
    let (lobby_connect, tactical_state) = self_hook_sites(&own, game_target.base as usize);
    Ok((lobby_connect.ok(), tactical_state.ok()))
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
    fn GetModuleFileNameW(module: *mut c_void, name: *mut u16, size: u32) -> u32;
}

/// The game directory, from this process's executable; `logic.dll` and
/// `game.dll` sit beside it.
fn game_dir() -> PathBuf {
    let mut buffer = vec![0u16; 1024];
    let length = unsafe {
        GetModuleFileNameW(
            core::ptr::null_mut(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
        )
    } as usize;
    let end = buffer[..length.min(buffer.len())]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(length);
    let exe = PathBuf::from(String::from_utf16_lossy(&buffer[..end]));
    exe.parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// A loaded game module as the core's `Target`, with its path on disk so the
/// build can be hashed.
fn module_target(api: &Api, name: &str) -> Option<Target> {
    let symbol: Vec<u8> = name.bytes().chain(core::iter::once(0)).collect();
    let base: *mut c_void = unsafe { (api.module_base)(symbol.as_ptr() as *const c_char) };
    if base.is_null() {
        return None;
    }
    let size = unsafe { (api.module_size)(base) };
    Some(Target {
        process_id: unsafe { GetCurrentProcessId() },
        base: base as *mut u8,
        size,
        path: game_dir().join(name),
    })
}

/// A plugin's setting as text, lower case; empty when it has none. An empty
/// `section` is the loader's own top level (`allow_unknown_build`).
fn config_text(api: &Api, section: &str, key: &str) -> String {
    let section: Vec<u8> = section.bytes().chain(core::iter::once(0)).collect();
    let name: Vec<u8> = key.bytes().chain(core::iter::once(0)).collect();
    let value = unsafe {
        (api.config_get)(
            section.as_ptr() as *const c_char,
            name.as_ptr() as *const c_char,
        )
    };
    if value.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(value) }
        .to_string_lossy()
        .to_ascii_lowercase()
}

/// A yes/no setting from `defiance-loader.ini`.
fn config_flag(api: &Api, section: &str, key: &str) -> bool {
    matches!(
        config_text(api, section, key).as_str(),
        "true" | "yes" | "on" | "1"
    )
}

/// Executable memory near a module, handed out in 16-byte-aligned pieces
/// that stay for the process's life: a unit's code must be within rel32 reach
/// of its module and of the cells it imports.
struct Pool {
    start: usize,
    size: usize,
    used: Mutex<usize>,
}

/// Each module's pool. Every built-in unit of a build fits with room to spare
/// (tools/units.py prints their sizes).
const POOL_BYTES: usize = 0x10000;

impl Pool {
    /// A slot the loader has held near the module since it loaded, or else the
    /// nearest free one: a loader that predates near-memory, or holds none
    /// within reach.
    fn near(target: &Target) -> Result<Self, String> {
        let held = unsafe { defiance_feature_sdk::services::near_memory() }
            .map(|near| unsafe { (near.take)(target.base as usize, POOL_BYTES) })
            .unwrap_or(0);
        let start = match held {
            0 => Process::open(target.process_id)?.reserve_near(target.base, POOL_BYTES)? as usize,
            held => held,
        };
        Ok(Self {
            start,
            size: POOL_BYTES,
            used: Mutex::new(0),
        })
    }

    fn take(&self, bytes: usize) -> Option<usize> {
        let mut used = self.used.lock().unwrap();
        let at = used.next_multiple_of(16);
        if at + bytes > self.size {
            return None;
        }
        *used = at + bytes;
        Some(self.start + at)
    }
}

/// One loaded game module.
struct Module {
    base: usize,
    sha: String,
    /// The module as it was when Core initialized, before any feature wrote
    /// to it, when this build's sites have to be found by signature; None when
    /// the units describe the build as it is.
    pristine: Option<Vec<u8>>,
    pool: Pool,
}

struct Runtime {
    logic: Module,
    game: Module,
    /// The logic manager's trace ring, which diagnostics, posture and
    /// ammunition units import.
    trace_ring: usize,
    /// The build whose units apply (`BuildV1::name`).
    build: &'static CStr,
    /// Whether `build` names the modules, rather than standing in for a pair
    /// `allow_unknown_build` let through.
    known_build: bool,
    /// Every unit linked so far, by name ([`patch`]).
    linked: Mutex<BTreeMap<String, patch::Linked>>,
    crash_ranges: Option<&'static defiance_api::CrashRangesV1>,
}
static RUNTIME: std::sync::OnceLock<Runtime> = std::sync::OnceLock::new();

/// What `init` prepares before it publishes anything.
struct Prepared {
    /// The runtime that installs units; None when no build's units apply
    /// ([`NO_UNITS`]).
    runtime: Option<Runtime>,
    /// The game's lobby connection, which the multiplayer guard hooks; None
    /// when its signature was not found in this build.
    lobby_connect: Option<usize>,
    /// The tactical state's constructor and destructor, which the mission
    /// report hooks; None when either signature was not found.
    tactical_state: Option<(usize, usize)>,
}

/// The logic manager's trace ring: an index, then 32 sixteen-byte entries.
const TRACE_RING_BYTES: usize = 0x10 + 32 * 16;

pub(crate) fn say(api: &Api, level: u32, message: &str) {
    let text = std::ffi::CString::new(message.replace('\0', "")).unwrap_or_default();
    unsafe { (api.log)(level, text.as_ptr()) };
}

/// The indices of `patterns`, those that match once in the live bytes of the
/// module at `base` first, the rest after in their own order.
///
/// A feature with one signature per build tries them in this order, so the
/// loader's `find_pattern`, which warns on every miss, reaches the build's
/// own signature first. The scan is silent and reads the live bytes; a
/// signature another plugin has hooked over misses here and is still tried,
/// against the original bytes, among the rest.
pub(crate) fn matching_first(base: *mut c_void, size: usize, patterns: &[&str]) -> Vec<usize> {
    let image = if base.is_null() || size == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(base as *const u8, size) }
    };
    let (mut hits, misses): (Vec<usize>, Vec<usize>) = (0..patterns.len()).partition(|&i| {
        defiance_core::pattern::parse(patterns[i])
            .is_ok_and(|pattern| defiance_core::scan::scan(image, &pattern).len() == 1)
    });
    hits.extend(misses);
    hits
}

impl Runtime {
    pub(crate) fn module(&self, unit: &Unit) -> &Module {
        if unit.module == "game.dll" {
            &self.game
        } else {
            &self.logic
        }
    }
}

impl Runtime {
    /// Where `--select-probe` finds the diagnostics: the trace hook it checks
    /// still reaches the diagnostics unit, the trace ring, the census and the
    /// ammunition scratch, each once its unit is linked.
    pub(crate) fn record(&self) {
        let linked = self.linked.lock().unwrap();
        let Some(diagnostics) = linked.get("diagnostics-logic").map(|l| &l.prepared) else {
            return;
        };
        let Some(hook) = diagnostics
            .unit
            .writes
            .iter()
            .find(|w| w.label == "select_trace")
        else {
            return;
        };
        let cell = |unit: &str, name: &str| {
            linked
                .get(unit)
                .and_then(|unit| unit.prepared.cell(name))
                .map_or(0, |(address, _)| address)
        };
        let record = format!(
            "pid={:#x}\nbase={:#x}\nblock={:#x}\ntrace={:#x}\nentry={:#x}\nring={:#x}\ncensus={:#x}\nscratch={:#x}\n",
            unsafe { GetCurrentProcessId() },
            self.logic.base,
            diagnostics.at,
            hook.rva,
            hook.entry,
            self.trace_ring,
            cell("diagnostics-logic", "census"),
            cell("ammunition-logic", "scratch"),
        );
        let _ = std::fs::write(game_dir().join("defiance-pickup-inject.block"), record);
    }
}

unsafe extern "C" fn init(api: *const Api) -> i32 {
    if api.is_null() {
        return 1;
    }
    let api = unsafe { &*api };
    if api.abi_version != ABI_VERSION || api.reserved != 0 {
        return 1;
    }
    // Core's own hook sites, each kept or dropped with the warning that says
    // what goes unguarded without it.
    let self_hooks =
        |(lobby, tactical): (Result<usize, String>, Result<(usize, usize), String>)| {
            let lobby_connect = lobby
                .map_err(|e| {
                    say(
                        api,
                        LOG_WARN,
                        &format!("multiplayer: {e}; online play is not guarded"),
                    )
                })
                .ok();
            let tactical_state = tactical
                .map_err(|e| {
                    say(
                        api,
                        LOG_WARN,
                        &format!("session: {e}; hot reload stays off"),
                    )
                })
                .ok();
            (lobby_connect, tactical_state)
        };
    let prepare = || -> Result<Prepared, String> {
        let logic_target = module_target(api, "logic.dll").ok_or("logic.dll is not loaded")?;
        let game_target = module_target(api, "game.dll").ok_or("game.dll is not loaded")?;
        let scan = if config_flag(api, "", "allow_unknown_build") {
            Scan::Unknown
        } else {
            Scan::Default
        };
        // The two hashes together choose the units: a build's classes moved
        // relative to another's, so a logic.dll and game.dll from different
        // builds must never be mixed. A recognized module beside an
        // unrecognized one is patched only as its own build.
        let logic_sha = defiance_core::sha256::file(&logic_target.path)
            .map_err(|e| format!("hashing logic.dll: {e}"))?;
        let game_sha = defiance_core::sha256::file(&game_target.path)
            .map_err(|e| format!("hashing game.dll: {e}"))?;
        let reference = units_of(REFERENCE)?;
        let choice = choose(
            &logic_sha,
            &game_sha,
            &core_unit(&reference, "logic.dll")?,
            &core_unit(&reference, "game.dll")?,
            scan == Scan::Unknown,
        )
        .ok_or_else(|| {
            format!(
                "logic.dll {logic_sha} and game.dll {game_sha} are not a supported build pair; \
                 refusing rather than patching mismatched modules"
            )
        })?;
        // An unknown pair's unmodified images, read once: the probe matches
        // every build's sites against them, and relocation reuses them.
        let mut images = [None, None];
        let outcome = match choice {
            Choice::Unknown(_) => {
                let logic = module_image(&logic_target)?;
                let game = module_image(&game_target)?;
                let found = PROBED.get_or_init(|| probe(&logic, &game, choice.prefer()));
                images = [Some(logic), Some(game)];
                Some(found)
            }
            _ => None,
        };
        if let Some(why) = mixed_refusal(&choice, outcome) {
            return Err(why);
        }
        let Some((build, roster_slot)) = build_for(&choice, outcome) else {
            // No build's class offsets are known to hold for this pair, so no
            // unit is installed and nothing that reads them is published.
            // Core's own hooks are function entries hooked with Rust, found by
            // the reference unit's signatures.
            let rejected = match outcome {
                Some(Err(rejected)) => rejected.join("; "),
                _ => String::new(),
            };
            let reason = format!(
                "logic.dll and game.dll are unrecognized and no supported build's sites all \
                 match them ({rejected})"
            );
            say(
                api,
                LOG_WARN,
                &format!(
                    "allow_unknown_build: {reason}; Core installs no build-specific units: the \
                     patch service refuses every plugin's units and game-access is withheld"
                ),
            );
            let _ = NO_UNITS.set(reason);
            let [_, game_image] = images;
            let game_image = game_image.ok_or("game.dll was not read")?;
            let sites = core_unit(&reference, "game.dll").and_then(|own| {
                own.relocate(&game_image, &game_sha)
                    .map_err(|e| format!("game.dll: {e}"))
            });
            let (lobby_connect, tactical_state) = match sites {
                Ok(own) => self_hooks(self_hook_sites(&own, game_target.base as usize)),
                Err(e) => {
                    say(
                        api,
                        LOG_WARN,
                        &format!("{e}; online play is not guarded and hot reload stays off"),
                    );
                    (None, None)
                }
            };
            return Ok(Prepared {
                runtime: None,
                lobby_connect,
                tactical_state,
            });
        };
        game::set_roster_slot(roster_slot);
        let known_build = !matches!(choice, Choice::Unknown(_));
        match (&choice, outcome) {
            (Choice::Variant(_), _) => say(
                api,
                LOG_INFO,
                &format!("both modules match the supported build {build}; using its units"),
            ),
            (Choice::Unknown(Some(known)), _) => say(
                api,
                LOG_INFO,
                &format!(
                    "allow_unknown_build: {} is the {build} build's, and every site of the \
                     {build} units matches the unrecognized other module; patching them with \
                     those units, relocated by signature",
                    known.module
                ),
            ),
            (Choice::Unknown(None), Some(Ok(found))) if found.others.is_empty() => say(
                api,
                LOG_INFO,
                &format!(
                    "allow_unknown_build: logic.dll and game.dll are unrecognized, but every \
                     site of the {build} units matches them; patching them with those units, \
                     relocated by signature"
                ),
            ),
            (Choice::Unknown(None), Some(Ok(found))) => {
                say(
                    api,
                    LOG_INFO,
                    &format!(
                        "allow_unknown_build: logic.dll and game.dll are unrecognized; no \
                         build's sites all match them, but Core's sites and the most plugins' \
                         are those of {build}; patching them with those units, relocated by \
                         signature"
                    ),
                );
                for (plugin, other) in &found.others {
                    match other {
                        Ok(other) => say(
                            api,
                            LOG_INFO,
                            &format!(
                                "allow_unknown_build: {plugin} takes the {other} units: its \
                                 sites match them, and they are the {build} units' code"
                            ),
                        ),
                        Err(why) => say(
                            api,
                            LOG_WARN,
                            &format!("allow_unknown_build: {plugin}'s units are refused: {why}"),
                        ),
                    }
                }
            }
            _ => {}
        }
        if let (Choice::Unknown(_), Some(Ok(found))) = (&choice, outcome) {
            say(
                api,
                LOG_INFO,
                &format!(
                    "allow_unknown_build: the code confirms {} of the {build} build's {} \
                     witnessed layout facts and contradicts none; {} more have no witness",
                    found.facts,
                    layout_facts::WITNESSES.len(),
                    layout_facts::UNWITNESSED.len()
                ),
            );
        }
        let units = match build {
            REFERENCE => reference,
            build => units_of(build)?,
        };
        // Resolve both unmodified modules before any feature installs hooks:
        // a build found by signature keeps the image as it is now, so a later
        // feature's signatures are matched against it, not against another
        // feature's writes.
        let mut modules = Vec::new();
        for ((target, sha), image) in [(logic_target, logic_sha), (game_target, game_sha)]
            .into_iter()
            .zip(images)
        {
            let name = target
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            let own = core_unit(&units, &name)?;
            let pristine = needs_relocation(&sha, &own.source_sha256, &own.verified, scan)
                .then(|| image.map_or_else(|| module_image(&target), Ok))
                .transpose()?;
            let own = match &pristine {
                Some(image) => own
                    .relocate(image, &sha)
                    .map_err(|e| format!("{name}: {e}"))?,
                None => own,
            };
            // The build anchors every unit relies on: bytes the module must
            // hold before anything is written.
            for anchor in &own.anchors {
                let now = unsafe {
                    core::slice::from_raw_parts(target.base.add(anchor.rva), anchor.bytes.len())
                };
                if anchor.rva + anchor.bytes.len() > target.size || now != anchor.bytes {
                    return Err(format!("{name}: module anchor mismatch"));
                }
            }
            let pool = Pool::near(&target)?;
            modules.push((
                Module {
                    base: target.base as usize,
                    sha,
                    pristine,
                    pool,
                },
                own,
            ));
        }
        let (game, core_game) = modules.pop().unwrap();
        let (logic, _) = modules.pop().unwrap();
        let crash_ranges = unsafe { defiance_feature_sdk::services::crash_ranges() };
        for (label, module) in [
            (c"core.logic unit pool", &logic),
            (c"core.game unit pool", &game),
        ] {
            say(
                api,
                LOG_INFO,
                &format!(
                    "{} at {:#x}..{:#x}",
                    label.to_string_lossy(),
                    module.pool.start,
                    module.pool.start + module.pool.size
                ),
            );
        }
        let trace_ring = logic
            .pool
            .take(TRACE_RING_BYTES)
            .ok_or("no room for the trace ring")?;
        if let Some(ranges) = crash_ranges {
            unsafe {
                (ranges.map)(
                    trace_ring,
                    trace_ring + TRACE_RING_BYTES,
                    c"core.logic trace ring".as_ptr(),
                )
            };
        }
        let (lobby_connect, tactical_state) = self_hooks(self_hook_sites(&core_game, game.base));
        Ok(Prepared {
            runtime: Some(Runtime {
                logic,
                game,
                trace_ring,
                build: std::ffi::CString::new(build)
                    .map(|name| &*Box::leak(name.into_boxed_c_str()))
                    .map_err(|_| "a build name holds a NUL")?,
                known_build,
                linked: Mutex::new(BTreeMap::new()),
                crash_ranges,
            }),
            lobby_connect,
            tactical_state,
        })
    };
    match prepare() {
        Ok(prepared) => {
            let units_apply = prepared.runtime.is_some();
            if let Some(runtime) = prepared.runtime {
                if RUNTIME.set(runtime).is_err() {
                    return 1;
                }
            }
            // game-access reads class offsets of the build whose units apply.
            if units_apply
                && defiance_feature_sdk::services::available()
                && unsafe {
                    defiance_feature_sdk::services::register(c"game-access", 1, &game::API)
                }
                .is_err()
            {
                return 1;
            }
            // A build whose relation queries differ keeps Core's other
            // services; consumers of this one find it absent and refuse.
            if defiance_feature_sdk::services::available() {
                match relation::verify_loaded(api) {
                    Ok(()) => {
                        if unsafe {
                            defiance_feature_sdk::services::register(c"relation", 1, &relation::API)
                        }
                        .is_err()
                        {
                            return 1;
                        }
                    }
                    Err(e) => say(api, LOG_WARN, &format!("relation service unavailable: {e}")),
                }
            }
            if defiance_feature_sdk::services::available() {
                match facets::resolve_loaded(api) {
                    Ok(resolved) => {
                        if unsafe {
                            defiance_feature_sdk::services::register(c"facets", 1, &facets::API)
                        }
                        .is_err()
                        {
                            return 1;
                        }
                        match resolved.human_ai {
                            Ok(()) => {
                                if unsafe {
                                    defiance_feature_sdk::services::register(
                                        c"facets",
                                        2,
                                        &facets::API_V2,
                                    )
                                }
                                .is_err()
                                {
                                    return 1;
                                }
                            }
                            Err(e) => say(api, LOG_WARN, &format!("facets v2 unavailable: {e}")),
                        }
                    }
                    Err(e) => say(api, LOG_WARN, &format!("facets service unavailable: {e}")),
                }
            }
            if defiance_feature_sdk::services::available() {
                match selection::resolve_loaded(api) {
                    Ok(()) => {
                        if unsafe {
                            defiance_feature_sdk::services::register(
                                c"selection-snapshot",
                                1,
                                &selection::API,
                            )
                        }
                        .is_err()
                        {
                            return 1;
                        }
                    }
                    Err(e) => say(
                        api,
                        LOG_WARN,
                        &format!("selection snapshot service unavailable: {e}"),
                    ),
                }
            }
            if defiance_feature_sdk::services::available() {
                let build = RUNTIME.get().filter(|r| r.known_build).map(|r| r.build);
                symbols::resolve_loaded(api, build);
                for (name, status) in symbols::unresolved() {
                    say(
                        api,
                        LOG_WARN,
                        &format!("game symbol \"{name}\" unavailable (status {status})"),
                    );
                }
                if unsafe {
                    defiance_feature_sdk::services::register(c"game-symbols", 1, &symbols::API)
                }
                .is_err()
                {
                    return 1;
                }
                sites_service::install(api);
                if unsafe {
                    defiance_feature_sdk::services::register(c"sites", 1, &sites_service::API)
                }
                .is_err()
                {
                    return 1;
                }
                if unsafe {
                    defiance_feature_sdk::services::register(c"sites", 2, &sites_service::API_V2)
                }
                .is_err()
                {
                    return 1;
                }
                if unsafe {
                    defiance_feature_sdk::services::register(c"sites", 3, &sites_service::API_V3)
                }
                .is_err()
                {
                    return 1;
                }
                if unsafe {
                    defiance_feature_sdk::services::register(c"sites", 4, &sites_service::API_V4)
                }
                .is_err()
                {
                    return 1;
                }
            }
            if defiance_feature_sdk::services::available()
                && unsafe {
                    defiance_feature_sdk::services::register(c"ammo-menu", 1, &ammo_menu::API)
                }
                .is_err()
            {
                return 1;
            }
            if defiance_feature_sdk::services::available()
                && unsafe { defiance_feature_sdk::services::register(c"patch", 1, &patch::API) }
                    .is_err()
            {
                return 1;
            }
            if defiance_feature_sdk::services::available()
                && (unsafe { defiance_feature_sdk::services::register(c"build", 1, &BUILD) }
                    .is_err()
                    || unsafe { defiance_feature_sdk::services::register(c"build", 2, &BUILD_V2) }
                        .is_err())
            {
                return 1;
            }
            if let Some(address) = prepared.lobby_connect {
                multiplayer::install(api, address);
            }
            if let Some((ctor, dtor)) = prepared.tactical_state {
                session::install(api, ctor, dtor);
            }
            squad_panel::install(api);
            session::install_frames(api);
            #[cfg(feature = "inspect-probe")]
            inspect_probe::install(api);
            0
        }
        Err(e) => {
            say(api, LOG_ERROR, &format!("runtime preparation failed: {e}"));
            1
        }
    }
}

unsafe extern "C" fn build_name() -> *const c_char {
    RUNTIME
        .get()
        .map_or(core::ptr::null(), |runtime| runtime.build.as_ptr())
}

/// The build whose units apply to the plugin owning `unit`: the probed
/// choice for a pair `allow_unknown_build` let through, else the runtime's.
fn unit_build_of(unit: &str) -> Option<&'static CStr> {
    let runtime = RUNTIME.get()?;
    let build = match PROBED.get() {
        Some(Ok(found)) if !runtime.known_build => found.build_of(unit),
        _ => return Some(runtime.build),
    };
    // Build names come from the variant table, which holds no NULs.
    static NAMES: std::sync::OnceLock<Vec<(&'static str, std::ffi::CString)>> =
        std::sync::OnceLock::new();
    let names = NAMES.get_or_init(|| {
        candidates()
            .filter_map(|(name, _)| Some((name, std::ffi::CString::new(name).ok()?)))
            .collect()
    });
    names
        .iter()
        .find(|(name, _)| *name == build)
        .map(|(_, c_name)| c_name.as_c_str())
}

unsafe extern "C" fn unit_build(unit: *const c_char) -> *const c_char {
    if unit.is_null() {
        return build_name();
    }
    let unit = unsafe { CStr::from_ptr(unit) }.to_string_lossy();
    unit_build_of(&unit).map_or(core::ptr::null(), CStr::as_ptr)
}

/// Every write Core's installers plan for the current configuration, read
/// from the original view: the same before and after init, and resolving it
/// writes nothing. An installer whose plan does not resolve logs a warning and
/// writes nothing, so it contributes nothing; a resolved plan whose contract
/// cannot be read fails the whole contract.
fn collect_core_contract(api: &Api) -> Result<Vec<defiance_feature_sdk::contract::Patch>, String> {
    let mut plans = vec![session::frames_plan(api)];
    plans.push(squad_panel::plan(api));
    if let Ok((lobby, tactical_state)) = native_hook_sites(api) {
        if let Some(lobby) = lobby {
            plans.push(Ok(multiplayer::plan(api, lobby)));
        }
        if let Some((constructor, destructor)) = tactical_state {
            plans.push(Ok(session::plan(constructor, destructor)));
        }
    }
    #[cfg(feature = "inspect-probe")]
    plans.push(inspect_probe::plan(api));
    let mut patches = Vec::new();
    for plan in plans.iter().flatten() {
        patches.extend(plan::contract(api, plan)?);
    }
    Ok(patches)
}

unsafe extern "C" fn patch_contract(api: *const Api) -> *const PatchContractV1 {
    let Some(host) = (unsafe { api.as_ref() }) else {
        return core::ptr::null();
    };
    if host.abi_version != ABI_VERSION || host.reserved != 0 {
        return core::ptr::null();
    }
    match collect_core_contract(host) {
        Ok(patches) => unsafe { defiance_feature_sdk::contract::build(api, patches) },
        Err(_) => core::ptr::null(),
    }
}

/// `defiance.core` / `build`, version 1.
static BUILD: defiance_api::BuildV1 = defiance_api::BuildV1 { name: build_name };

/// `defiance.core` / `build`, version 2.
static BUILD_V2: defiance_api::BuildV2 = defiance_api::BuildV2 {
    name: build_name,
    unit_build,
};

#[no_mangle]
pub extern "C" fn defiance_plugin() -> *const Plugin {
    defiance_api::leak(Plugin {
        abi_version: ABI_VERSION,
        name: NAME.as_ptr().cast(),
        version: VERSION.as_ptr().cast(),
        init,
        stop: None,
    })
}

#[no_mangle]
/// # Safety
/// When non-null, `api` must point to a valid API table for the duration of this call.
pub unsafe extern "C" fn defiance_patch_contract_v1(api: *const Api) -> *const PatchContractV1 {
    unsafe { patch_contract(api) }
}

defiance_feature_sdk::crash_handshake!();

#[cfg(test)]
mod tests {
    use super::*;
    use defiance_core::unit::Kind;

    /// Every build's units parse, each feature unit has a Core pair beside it,
    /// and each build carries the same set of units.
    #[test]
    fn every_build_has_every_unit() {
        let names = |build: &str| {
            let mut names: Vec<String> = units_of(build)
                .unwrap()
                .into_iter()
                .map(|(unit, _)| unit.name)
                .collect();
            names.sort();
            names
        };
        let reference = names(REFERENCE);
        assert!(reference.contains(&"core-logic".to_string()));
        assert!(reference.contains(&"core-game".to_string()));
        for variant in VARIANTS {
            assert_eq!(names(variant.build), reference, "{}", variant.build);
            let units = units_of(variant.build).unwrap();
            assert_eq!(
                core_unit(&units, "logic.dll").unwrap().source_sha256,
                variant.logic_sha
            );
            assert_eq!(
                core_unit(&units, "game.dll").unwrap().source_sha256,
                variant.game_sha
            );
        }
    }

    /// A tracked unit of a build, read from `tools/variants`: selection's and
    /// firing's are theirs, not Core's.
    fn tracked(build: &str, name: &str) -> Unit {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/variants")
            .join(build)
            .join("units")
            .join(format!("{name}.json"));
        Unit::parse(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// Each variant's roster slot must be the one selection's unit was
    /// assembled with, read back from select-squad's `call [rax+disp32]`, so
    /// the shared service and the payload cannot drift apart.
    #[test]
    fn a_variant_roster_slot_matches_its_units() {
        for (build, slot) in VARIANTS
            .iter()
            .map(|v| (v.build, v.roster_slot))
            .chain([(REFERENCE, REFERENCE_ROSTER_SLOT)])
        {
            let selection = tracked(build, "selection-logic");
            let called: Vec<usize> = selection
                .writes
                .iter()
                .filter(|w| w.kind == Kind::Edit)
                .flat_map(|w| {
                    w.after
                        .windows(6)
                        .filter(|w| w[0] == 0xff && w[1] == 0x90)
                        .map(|w| u32::from_le_bytes(w[2..6].try_into().unwrap()) as usize)
                        .collect::<Vec<_>>()
                })
                .collect();
            assert!(
                called.contains(&slot),
                "{build}: the selection edits call {called:x?}, not the roster slot {slot:#x}"
            );
        }
    }

    /// The Rust replacements name a jmp write of their own unit.
    #[test]
    fn a_native_entry_is_a_jmp_of_its_unit() {
        for build in VARIANTS.iter().map(|v| v.build).chain([REFERENCE]) {
            let units = [
                tracked(build, "selection-logic"),
                tracked(build, "firing-logic"),
            ];
            let mut names = Vec::new();
            for unit in &units {
                for native in &unit.natives {
                    assert!(
                        unit.writes
                            .iter()
                            .any(|w| w.rva == native.rva && w.kind == Kind::Jmp),
                        "{build} {}: {} has no jmp",
                        unit.name,
                        native.name
                    );
                    names.push(native.name.clone());
                }
            }
            names.sort();
            assert_eq!(names, ["firing_set", "firing_ui", "is_selected", "setter"]);
        }
    }

    /// A variant is chosen only when both module hashes match: a logic.dll
    /// from one build with a game.dll from another is never mixed.
    #[test]
    fn a_variant_needs_both_hashes() {
        for variant in VARIANTS {
            assert!(variant_for(variant.logic_sha, variant.game_sha).is_some());
            assert!(variant_for(variant.logic_sha, "not a real hash").is_none());
            assert!(variant_for("not a real hash", variant.game_sha).is_none());
        }
        assert!(variant_for("no", "no").is_none());
    }

    /// Two recognized modules from different builds are never patched
    /// together. `allow_unknown_build` lets a recognized module beside an
    /// unrecognized one through to the probe, naming the builds it may be.
    #[test]
    fn known_modules_from_different_builds_are_never_mixed() {
        let reference = units_of(REFERENCE).unwrap();
        let logic = core_unit(&reference, "logic.dll").unwrap();
        let game = core_unit(&reference, "game.dll").unwrap();
        let pick = |l: &str, g: &str, allow: bool| choose(l, g, &logic, &game, allow);
        let (logic_ref, game_ref) = (logic.source_sha256.clone(), game.source_sha256.clone());
        assert!(matches!(
            pick(&logic_ref, &game_ref, false),
            Some(Choice::Reference)
        ));
        for &(l, g) in VERIFIED_PAIRS {
            assert!(matches!(pick(l, g, false), Some(Choice::Reference)));
        }
        for v in VARIANTS {
            assert!(
                matches!(pick(v.logic_sha, v.game_sha, false), Some(Choice::Variant(found)) if std::ptr::eq(found, v))
            );
            assert!(pick(v.logic_sha, "unknown", false).is_none());
            assert!(pick("unknown", v.game_sha, false).is_none());
            assert!(
                matches!(pick(v.logic_sha, "unknown", true),
                    Some(Choice::Unknown(Some(Known { module: "logic.dll", builds }))) if builds == [v.build]),
                "variant logic with an unknown game"
            );
            assert!(
                matches!(pick("unknown", v.game_sha, true),
                    Some(Choice::Unknown(Some(Known { module: "game.dll", builds }))) if builds == [v.build]),
                "unknown logic with a variant game"
            );
            for allow in [false, true] {
                assert!(
                    pick(v.logic_sha, &game_ref, allow).is_none(),
                    "variant logic with the reference game"
                );
                assert!(
                    pick(&logic_ref, v.game_sha, allow).is_none(),
                    "reference logic with a variant game"
                );
            }
        }
        assert!(pick(&logic_ref, "unknown", false).is_none());
        for (l, g) in [
            (logic_ref.as_str(), "unknown"),
            ("unknown", game_ref.as_str()),
        ] {
            assert!(
                matches!(pick(l, g, true), Some(Choice::Unknown(Some(Known { builds, .. }))) if builds == [REFERENCE])
            );
        }
        for &(l, g) in VERIFIED_PAIRS {
            assert!(
                matches!(pick(l, "unknown", true), Some(Choice::Unknown(Some(Known { builds, .. }))) if builds == [REFERENCE])
            );
            assert!(
                matches!(pick("unknown", g, true), Some(Choice::Unknown(Some(Known { builds, .. }))) if builds == [REFERENCE])
            );
        }
        assert!(pick("unknown", "unknown", false).is_none());
        assert!(matches!(
            pick("unknown", "also unknown", true),
            Some(Choice::Unknown(None))
        ));
    }

    /// (logic.dll, game.dll) images holding exactly `build`'s sites, where
    /// that build has them; zero where a site leaves a byte free.
    fn images_like(build: &str) -> (Vec<u8>, Vec<u8>) {
        let mut images = (vec![0u8; 0x100], vec![0u8; 0x100]);
        for &(_, _, descriptor, _) in SIGNATURES.iter().filter(|(b, ..)| *b == build) {
            let unit = Unit::parse(descriptor).unwrap();
            let image = match unit.module.as_str() {
                "logic.dll" => &mut images.0,
                _ => &mut images.1,
            };
            for site in &unit.sites {
                let end = site.start + site.pattern.len();
                if image.len() < end {
                    image.resize(end + 0x100, 0);
                }
                for (at, byte) in (site.start..).zip(&site.pattern) {
                    if let Some(byte) = byte {
                        image[at] = *byte;
                    }
                }
            }
        }
        images
    }

    type Layout = std::collections::BTreeMap<(String, String), (Vec<Option<u8>>, usize)>;

    /// Every site of `build`'s units, by unit and site, as what the probe can
    /// tell a build by: its pattern and how far it lies into its function's
    /// sites. Where the function moved does not count.
    fn layout(build: &str) -> Layout {
        let mut out = std::collections::BTreeMap::new();
        for &(_, name, descriptor, _) in SIGNATURES.iter().filter(|(b, ..)| *b == build) {
            let sites = Unit::parse(descriptor).unwrap().sites;
            for site in &sites {
                let first = sites
                    .iter()
                    .filter(|other| other.group == site.group)
                    .map(|other| other.start)
                    .min()
                    .unwrap();
                let key = (name.to_string(), site.name.clone());
                out.insert(key, (site.pattern.clone(), site.start - first));
            }
        }
        out
    }

    /// `allow_unknown_build` patches a pair it does not recognize as the
    /// first build, newest first, whose every site matches it; a pair that
    /// is some build in all its sites gets that build's units and slot, or
    /// those of a newer build whose sites are the same bytes laid out alike.
    #[test]
    fn an_unknown_pair_takes_the_build_its_sites_match() {
        let order: Vec<_> = candidates().map(|(build, _)| build).collect();
        assert_eq!(order.last(), Some(&REFERENCE));
        assert_eq!(order[0], VARIANTS.last().unwrap().build);
        for (at, (build, roster_slot)) in candidates().enumerate() {
            let (logic, game) = images_like(build);
            let probed = probe(&logic, &game, &[]).unwrap_or_else(|why| {
                panic!("{build}'s own sites are not found: {}", why.join("; "))
            });
            let found = probed.build;
            let first_alike = order
                .iter()
                .position(|other| layout(other) == layout(build))
                .unwrap();
            assert!(first_alike <= at);
            assert_eq!(
                found, order[first_alike],
                "{build}'s sites were taken for {found}'s"
            );
            assert_eq!(probed.roster_slot, roster_slot);
            assert!(probed.others.is_empty(), "{build}: {:?}", probed.others);
            let choice = Choice::Unknown(None);
            let outcome = Ok(probed);
            assert_eq!(
                build_for(&choice, Some(&outcome)),
                Some((found, roster_slot))
            );
            assert!(units_of(found)
                .unwrap()
                .iter()
                .all(|(unit, _)| unit.plugin == "core"));
        }
    }

    /// A pair no build's sites all match gets no build's units: Core runs
    /// without them. The reference units, which degraded init still relocates
    /// for the self-hooks, fail there naming the site and its near miss.
    #[test]
    fn an_unknown_pair_like_no_build_gets_no_units() {
        let (mut logic, game) = images_like(REFERENCE);
        // One reference site changed in one byte: the reference no longer
        // matches, and no variant does either.
        let unit = Unit::parse(
            SIGNATURES
                .iter()
                .find(|(b, name, ..)| *b == REFERENCE && *name == "core-logic")
                .unwrap()
                .2,
        )
        .unwrap();
        let site = &unit.sites[0];
        let at = site.start + site.pattern.iter().position(Option::is_some).unwrap();
        logic[at] ^= 0xff;
        let rejected = probe(&logic, &game, &[]).unwrap_err();
        assert_eq!(rejected.len(), candidates().count(), "{rejected:?}");
        assert!(
            rejected
                .iter()
                .all(|why| why.contains("is not in this build")),
            "{rejected:?}"
        );
        let outcome = Err(rejected);
        assert_eq!(build_for(&Choice::Unknown(None), Some(&outcome)), None);
        assert_eq!(build_for(&Choice::Unknown(None), None), None);
        let reference = units_of(REFERENCE).unwrap();
        let err = core_unit(&reference, "logic.dll")
            .unwrap()
            .relocate(&logic, "unknown")
            .unwrap_err();
        assert!(err.contains("site is not in this build"), "{err}");
        assert!(err.contains("differs in 1 of its"), "{err}");
    }

    /// A recognized module beside an unrecognized one is patched as its own
    /// build when every site matches it, even where a newer build's sites are
    /// alike; as another build, or with any plugin's site missed, the pair
    /// is refused.
    #[test]
    fn a_known_module_beside_an_unknown_one_is_patched_only_as_its_own_build() {
        let known = |builds: Vec<&'static str>| {
            Choice::Unknown(Some(Known {
                module: "logic.dll",
                builds,
            }))
        };
        let (mut logic, mut game) = images_like(REFERENCE);
        let reference = known(vec![REFERENCE]);
        let found = probe(&logic, &game, reference.prefer()).unwrap();
        assert_eq!(found.build, REFERENCE);
        assert_eq!(mixed_refusal(&reference, Some(&Ok(found))), None);

        let unlike = VARIANTS
            .iter()
            .find(|v| layout(v.build) != layout(REFERENCE))
            .expect("a variant laid out unlike the reference");
        let variant = known(vec![unlike.build]);
        let found = probe(&logic, &game, variant.prefer()).unwrap();
        assert_ne!(found.build, unlike.build);
        let why = mixed_refusal(&variant, Some(&Ok(found))).unwrap();
        assert!(why.contains(&format!("not {}", unlike.build)), "{why}");

        let (_, unit) = some_plugin_unit();
        let site = &unit.sites[0];
        let at = site.start + site.pattern.iter().position(Option::is_some).unwrap();
        match unit.module.as_str() {
            "logic.dll" => logic[at] ^= 0xff,
            _ => game[at] ^= 0xff,
        }
        let found = probe(&logic, &game, reference.prefer()).unwrap();
        let why = mixed_refusal(&reference, Some(&Ok(found))).unwrap();
        assert!(why.contains(&unit.plugin), "{why}");
        let why = mixed_refusal(&reference, Some(&Err(vec!["gone".into()]))).unwrap();
        assert!(why.contains("refusing"), "{why}");
        assert_eq!(mixed_refusal(&Choice::Unknown(None), None), None);
    }

    /// A plugin other than Core whose reference unit, the first there is.
    fn some_plugin_unit() -> (&'static str, Unit) {
        SIGNATURES
            .iter()
            .filter(|(b, ..)| *b == REFERENCE)
            .map(|&(_, name, descriptor, _)| (name, Unit::parse(descriptor).unwrap()))
            .find(|(_, unit)| unit.plugin != "core")
            .expect("a plugin unit in the reference build")
    }

    /// One plugin's site moved out from under it leaves every other plugin,
    /// and Core, on the build the rest of the pair matches; that plugin alone
    /// is refused, and its units keep that build so relocation names the miss.
    #[test]
    fn one_plugins_moved_site_stops_no_other_plugin() {
        let (mut logic, mut game) = images_like(REFERENCE);
        let (name, unit) = some_plugin_unit();
        let site = &unit.sites[0];
        let at = site.start + site.pattern.iter().position(Option::is_some).unwrap();
        match unit.module.as_str() {
            "logic.dll" => logic[at] ^= 0xff,
            _ => game[at] ^= 0xff,
        }
        let found = probe(&logic, &game, &[]).unwrap();
        let alike = candidates()
            .map(|(build, _)| build)
            .find(|other| layout(other) == layout(REFERENCE))
            .unwrap();
        assert_eq!(found.build, alike);
        assert_eq!(
            found.others.keys().collect::<Vec<_>>(),
            [&unit.plugin],
            "{:?}",
            found.others
        );
        let why = found.others[&unit.plugin].as_ref().unwrap_err();
        assert!(why.contains("no build its sites match"), "{why}");
        assert_eq!(found.build_of(name), found.build);
        assert_eq!(found.build_of("core-logic"), found.build);
    }

    /// A plugin no site of Core's build fits takes another build whose sites
    /// it matches, but only one whose units for it are the same code.
    #[test]
    fn a_plugin_takes_another_build_only_where_its_code_is_the_same() {
        let (name, unit) = some_plugin_unit();
        let core = || {
            SIGNATURES
                .iter()
                .filter(|(b, ..)| *b == REFERENCE)
                .map(|&(_, name, descriptor, code)| (name, Unit::parse(descriptor).unwrap(), code))
                .filter(|(_, u, _)| u.plugin == "core")
                .map(|(name, u, code)| (name, u, code, None))
                .collect::<Vec<_>>()
        };
        let matched = |build, code: u64, miss: Option<&str>| Matched {
            build,
            roster_slot: 7,
            units: core()
                .into_iter()
                .chain([(name, unit.clone(), code, miss.map(str::to_string))])
                .collect(),
        };
        let chosen = matched("chosen", 1, Some("moved"));
        let same = matched("same", 1, None);
        let other_code = matched("other code", 2, None);
        let missing = matched("missing too", 1, Some("moved here too"));

        let found = super::found(&chosen, &[missing, other_code, same], &[]);
        assert_eq!((found.build, found.roster_slot), ("chosen", 7));
        assert_eq!(found.others[&unit.plugin], Ok("same"));
        assert_eq!(found.build_of(name), "same");
        assert_eq!(found.build_of("core-logic"), "chosen");

        let other_code = matched("other code", 2, None);
        let found = super::found(&chosen, &[other_code], &[]);
        assert!(found.others[&unit.plugin].is_err());
        assert_eq!(found.build_of(name), "chosen");
    }

    /// Every reference build in `bin/` probes as the reference. Skips the
    /// builds this checkout lacks; the game files are never committed.
    /// `--nocapture` shows what each probe costs at startup.
    #[test]
    fn the_reference_builds_in_bin_probe_as_the_reference() {
        for (build, logic, game) in builds_in_bin(|build| build.ends_with("2025-12-23")) {
            let found = timed_probe(build, &logic, &game).unwrap();
            assert_eq!(
                (found.build, found.roster_slot),
                (REFERENCE, REFERENCE_ROSTER_SLOT),
                "{build}"
            );
            assert!(found.others.is_empty(), "{build}: {:?}", found.others);
            assert_eq!(found.facts, layout_facts::WITNESSES.len(), "{build}");
        }
    }

    /// A pair whose code states another roster slot than every candidate
    /// whose sites it matches is no build: the reference with its roster
    /// witness rewritten to an unknown slot.
    #[test]
    fn a_contradicted_layout_fact_turns_the_build_down() {
        let Some((build, mut logic, game)) =
            builds_in_bin(|build| build == defiance_core::sites::BUILDS[0])
                .into_iter()
                .next()
        else {
            return;
        };
        let witness = &layout_facts::WITNESSES[layout_facts::SQUAD_ROSTER];
        let pattern = defiance_core::parse_pattern(witness.pattern).unwrap();
        let [at] = defiance_core::scan::scan(&logic, &pattern)[..] else {
            panic!("{build}: the roster witness does not match once");
        };
        logic[at + witness.disp..at + witness.disp + 4].copy_from_slice(&0x3e8i32.to_le_bytes());
        let rejected = timed_probe(build, &logic, &game).unwrap_err();
        assert!(
            rejected
                .iter()
                .any(|why| why.starts_with("reference: its layout facts differ")
                    && why.contains("code has 0x3e8, build 0x3b8")),
            "{rejected:?}"
        );
    }

    /// Every variant build in `bin/` probes as a build whose sites land, in
    /// that build's DLLs, on the rvas of its own variant's sites, with its
    /// own roster slot. Builds alike in every site are interchangeable, so
    /// this is not always the build's own name: the probe takes the newest.
    /// Each variant's `site_pattern`s are the bytes of the build it was
    /// resolved for (`tools/variant.py`).
    #[test]
    fn every_variant_in_bin_probes_as_a_build_whose_sites_land_on_its_own() {
        for (build, logic, game) in builds_in_bin(|build| !build.ends_with("2025-12-23")) {
            let own = VARIANTS
                .iter()
                .find(|v| v.build == build.replace('/', "-"))
                .unwrap_or_else(|| panic!("{build}: no variant"));
            let probed = timed_probe(build, &logic, &game).unwrap();
            let found = probed.build;
            assert_eq!(probed.roster_slot, own.roster_slot, "{build}");
            assert_eq!(probed.facts, layout_facts::WITNESSES.len(), "{build}");
            assert!(probed.others.is_empty(), "{build}: {:?}", probed.others);
            // The two builds share most patterns: each is scanned for once.
            let mut seen = Default::default();
            assert_eq!(
                landed(found, &logic, &game, &mut seen),
                landed(own.build, &logic, &game, &mut seen),
                "{build}: probed as {found}"
            );
        }
    }

    /// The builds in `bin/` that `wanted` names, with their (logic, game)
    /// images.
    fn builds_in_bin(wanted: impl Fn(&str) -> bool) -> Vec<(&'static str, Vec<u8>, Vec<u8>)> {
        use defiance_core::sites::{reference, BUILDS};
        BUILDS
            .iter()
            .filter(|build| wanted(build))
            .filter_map(|&build| {
                let logic = reference(build, "logic.dll")?;
                let game = reference(build, "game.dll")?;
                Some((build, logic.image.to_vec(), game.image.to_vec()))
            })
            .collect()
    }

    fn timed_probe(build: &str, logic: &[u8], game: &[u8]) -> Probe {
        let started = std::time::Instant::now();
        let found = probe(logic, game, &[]);
        eprintln!("{build}: {found:?} in {:?}", started.elapsed());
        found
    }

    /// Where each of `build`'s sites, by unit and site name, lies in `logic`
    /// and `game`.
    fn landed(
        build: &str,
        logic: &[u8],
        game: &[u8],
        seen: &mut std::collections::HashMap<(bool, Vec<Option<u8>>), Vec<usize>>,
    ) -> std::collections::BTreeMap<(String, String), usize> {
        let mut out = std::collections::BTreeMap::new();
        for &(_, name, descriptor, _) in SIGNATURES.iter().filter(|(b, ..)| *b == build) {
            let unit = Unit::parse(descriptor).unwrap();
            let is_logic = unit.module == "logic.dll";
            let image = if is_logic { logic } else { game };
            let moves = defiance_core::scan::Moves::find_by(&unit.sites, |pattern| {
                seen.entry((is_logic, pattern.to_vec()))
                    .or_insert_with(|| defiance_core::scan::scan(image, pattern))
                    .clone()
            })
            .unwrap_or_else(|(e, _)| panic!("{build} {name}: {e}"));
            for site in &unit.sites {
                let at = moves.at(site.start).unwrap();
                out.insert((name.to_string(), site.name.clone()), at);
            }
        }
        out
    }

    /// The pair table and the reference units' verified lists must agree: a
    /// pair whose hashes are not both listed would never be relocated, and a
    /// listed hash without a pair would be unreachable.
    #[test]
    fn verified_pairs_are_listed_by_both_core_units() {
        let reference = units_of(REFERENCE).unwrap();
        for (unit, _) in &reference {
            let module_shas: Vec<&str> = VERIFIED_PAIRS
                .iter()
                .map(|&(l, g)| if unit.module == "logic.dll" { l } else { g })
                .collect();
            for sha in module_shas {
                assert!(
                    unit.verified.iter().any(|s| s == sha),
                    "{}: {sha} is not verified",
                    unit.name
                );
            }
        }
    }
}
