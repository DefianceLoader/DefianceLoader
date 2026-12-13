//! Where regroup's native code and class fields live, found by signature and
//! RTTI instead of looked up by build hash.
//!
//! Functions are found by byte signature (`tools/sigs.py`'s encoding: rel32
//! targets and RIP displacements wildcarded, struct offsets kept), the three
//! vtables regroup compares against by RTTI, and the four hooked call sites by
//! the code around them plus the function each must call. The class offsets
//! are read from the game code that uses the same fields. Each site must
//! resolve to exactly one place and every hooked entry must decode to the span
//! the hook displaces, so a build where any of it moved or changed shape
//! resolves to an error and the plugin hooks nothing.
//!
//! Functions Core's game-symbol catalog names come from the catalog instead of
//! a private signature, so a signature fixed there reaches regroup too. The
//! checks above still run on the rvas the catalog gives.
use core::ffi::CStr;
use defiance_api::{SYMBOL_USE_ADDRESS, SYMBOL_USE_CALL, SYMBOL_USE_ENTRY_HOOK};
use defiance_sites::{decode, sig, Image, Signature};

/// How one site is found: by regroup's own signature, or by name and use
/// (`SYMBOL_USE_*`) in Core's catalog.
enum Site {
    Find(Signature),
    Catalog(&'static CStr, u32),
}

impl Site {
    fn name(&self) -> &'static str {
        match self {
            Site::Find(signature) => signature.name,
            Site::Catalog(name, _) => name.to_str().unwrap_or("catalog symbol"),
        }
    }
}

/// Resolves a catalog name for a use in a module (`c"logic.dll"`) to its rva.
pub type Catalog<'a> = &'a dyn Fn(&CStr, u32, &CStr) -> Result<usize, String>;

pub const SPAWN: usize = 0;
pub const ADD: usize = 1;
pub const REMOVE: usize = 2;
pub const REMOVE_GUNNER: usize = 3;
pub const CLEANUP: usize = 4;
pub const RESERVE: usize = 5;
pub const BIND: usize = 6;
pub const FREE_STRINGS: usize = 7;
pub const APPEND: usize = 8;
/// The member creator [`CREATE_CALL`] calls.
pub const MEMBERS: usize = 9;
/// The wiring [`WIRE_CALL`] calls.
pub const WIRE: usize = 10;
/// The template preparation [`TEMPLATES_CALL`] calls.
pub const TEMPLATES: usize = 11;
/// The string assignment [`SPAWN_GUARD_CALL`] calls on a
/// [`SpawnGuard::Fallback`] build.
pub const STRING_ASSIGN: usize = 12;
pub const WEAK_BIND: usize = 13;
pub const SQUAD_UPDATE: usize = 14;
pub const PERK_REFRESH: usize = 15;
pub const PERK_PREPARE: usize = 16;
pub const PERK_UPDATE: usize = 17;
pub const PERK_MEMBER: usize = 18;
pub const EXPORT_ROSTER: usize = 19;
pub const RESIZE_ROSTER: usize = 20;
pub const CREATE_CALL: usize = 21;
pub const WIRE_CALL: usize = 22;
pub const TEMPLATES_CALL: usize = 23;
/// The call in [`SPAWN`] that guards the requested squad type; what it calls
/// is [`Sites::guard`].
pub const SPAWN_GUARD_CALL: usize = 24;
/// The Gun primary vtable.
pub const GUN: usize = 25;
/// The number of logic.dll sites.
pub const COUNT: usize = 26;

/// The game.dll input dispatch, hooked.
pub const INPUT: usize = 0;
/// The game.dll stock keyboard shortcuts.
pub const SHORTCUTS: usize = 1;
/// The game.dll selection-manager update.
pub const SELECTION_MANAGER: usize = 2;
/// The game.dll hover update, hooked.
pub const HOVER: usize = 3;
/// The number of game.dll sites.
pub const GAME_COUNT: usize = 4;

/// Class offsets regroup reads, which differ between builds while the
/// functions that use them do not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offsets {
    /// The SquadAiFacet vtable slot of the roster-holder getter.
    pub roster: usize,
    /// The world vtable slot of the per-team selection-manager lookup.
    pub world_manager: usize,
    /// The input object's player-context field.
    pub input_player: usize,
    /// The input object's UI field, whose +0x18 is set while the UI has
    /// captured the keyboard.
    pub input_ui: usize,
}

/// How [`SPAWN`] treats a squad type absent from the spawn menu's list
/// (`scripts/species/squads.txt`), which [`SPAWN_GUARD_CALL`] decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnGuard {
    /// The call is [`STRING_ASSIGN`], which copies the list's default type
    /// over the requested one: `(dst, src, len) -> dst`.
    Fallback,
    /// The call is the list lookup, and the factory spawns nothing when it
    /// answers false: `(world, list path, name) -> bool`.
    Listed,
}

/// The resolved sites of both modules, as rvas, and the class offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sites {
    pub logic: [usize; COUNT],
    pub game: [usize; GAME_COUNT],
    pub offsets: Offsets,
    pub guard: SpawnGuard,
}

const LOGIC: [Site; 25] = [
    Site::Find(sig(
        "spawn",
        &[
            (
                "488bc44c8948204c894018488950104889480853565741544155415641574881ecb0030000",
                0x0,
            ),
            (
                "4c8bdc4d894b204d8943184989531049894b0853565741544155415641574881ec80030000",
                0x0,
            ),
        ],
    )),
    Site::Catalog(c"squad add", SYMBOL_USE_CALL),
    Site::Find(sig(
        "remove",
        &[
            (
                "4053564883ec38488bf1488bda488b89a8000000488b86a0000000",
                0x0,
            ),
            (
                "4055564883ec38488be9488bf2488b89a8000000488b85a0000000",
                0x0,
            ),
        ],
    )),
    Site::Find(sig(
        "remove gunner",
        &[("4c8b89e801000033c04c8b81f00100004c8bda4d2bc14c8bd1", 0x0)],
    )),
    Site::Find(sig(
        "cleanup",
        &[(
            "40534883ec2080b93001000000488bd90f85????????488b89c8010000",
            0x0,
        )],
    )),
    Site::Find(sig(
        "reserve",
        &[(
            "48895c24104889742418574883ec20488b590848b8ffffffffffffff1f",
            0x0,
        )],
    )),
    Site::Find(sig(
        "bind",
        &[(
            "48895c2408574883ec20488bd9488bfa488b094885c974094c8b41104d85c075034533c0493bf8742f4885c9740d48837910007406ff15????????488bd7488bcbe8????????488b034885c0740a48837810007403ff4018488bc3",
            0x0,
        )],
    )),
    Site::Find(sig(
        "free strings",
        &[(
            "48895c2410564883ec20488b19488bf14885db746548897c2430488b7908483bdf7411488bcbe8????????4883c320483bdf75ef488b0e488b5610488b7c2430482bd14883e2e04881fa0010000072184c8b41f84883c227492bc8488d41f84883f81f7720498bc8e8????????33c04889064889460848894610488b5c24384883c4205ec3ff15????????cccccccccc488b09",
            0x0,
        )],
    )),
    Site::Find(sig(
        "append",
        &[(
            "405355415541574883ec28488b41084c8bfa488b11498bef482bea482bc24d8be848c1fd03",
            0x0,
        )],
    )),
    Site::Catalog(c"squad member creation", SYMBOL_USE_CALL),
    Site::Catalog(c"squad member wiring", SYMBOL_USE_CALL),
    Site::Find(sig(
        "templates",
        &[(
            "48894c2408555356574154415541564157488d6c24e14881eca80000004533ff",
            0x0,
        )],
    )),
    Site::Catalog(c"string assign", SYMBOL_USE_CALL),
    Site::Catalog(c"weak bind", SYMBOL_USE_CALL),
    Site::Find(sig(
        "squad update",
        &[
            (
                "40534883ec400f29742430488bd90f297c24200f28f1e8????????",
                0x0,
            ),
            (
                "40534883ec300f29742420488bd90f28f1e8????????488bcb",
                0x0,
            ),
        ],
    )),
    Site::Find(sig(
        "perk refresh",
        &[("40534881ecc0000000488bd9488b89600100004885c9743c", 0x0)],
    )),
    Site::Find(sig(
        "perk prepare",
        &[("48895c240848896c24104889742418574883ec40488bf10f57c0", 0x0)],
    )),
    Site::Find(sig(
        "perk update",
        &[("48895c2408574883ec40488bf90f29742430488b8960010000", 0x0)],
    )),
    Site::Find(sig(
        "perk member",
        &[(
            "48895c24084889742410574883ec40488bf90f29742430488b8960010000",
            0x0,
        )],
    )),
    Site::Find(sig(
        "export roster",
        &[("48895c2408574883ec20488bda498bc8ba14000000498bf8", 0x0)],
    )),
    Site::Find(sig(
        "resize roster",
        &[(
            "4889742410574883ec20488b7108488bf94c8b01488bce492bc848c1f903",
            0x0,
        )],
    )),
    Site::Find(sig(
        "create call",
        &[("e8????????4c8b6dd7488b5dcf488b75c74c8b75ff4d85f6", 0x0)],
    )),
    Site::Find(sig(
        "wire call",
        &[("e8????????488b06488bceff90b0000000488b48184885c97409", 0x0)],
    )),
    Site::Find(sig(
        "templates call",
        &[("e8????????488bd6498bcee8????????90498bc6488b5c2478", 0x0)],
    )),
    Site::Find(sig(
        "spawn guard call",
        &[
            (
                "e8????????4c8bac24c00000004c89ac24e0000000488bbc24b8000000",
                0x0,
            ),
            (
                "4d8bc6488d942480000000488bcee8????????84c0400f94c7488b942498000000",
                0xe,
            ),
        ],
    )),
];

const GAME: [Site; GAME_COUNT] = [
    Site::Catalog(c"input dispatch", SYMBOL_USE_ENTRY_HOOK),
    Site::Find(sig(
        "stock shortcuts",
        &[(
            "48895c241055565741564157488dac2440ffffff4881ecc0010000",
            0x0,
        )],
    )),
    // Only read for a field offset.
    Site::Catalog(c"selection manager update", SYMBOL_USE_ADDRESS),
    Site::Find(sig(
        "hover",
        &[("40574883ec20488bf9488b89700100004885c90f84????????", 0x0)],
    )),
];

const SQUAD_AI_CLASS: &str = ".?AVSquadAiFacet@Leonardo@@";
const GUN_CLASS: &str = ".?AVGun@Leonardo@@";

/// Each hooked call site and the function it must call. [`SPAWN_GUARD_CALL`]
/// is checked by [`guard`].
const CALLS: [(usize, usize); 3] = [
    (CREATE_CALL, MEMBERS),
    (WIRE_CALL, WIRE),
    (TEMPLATES_CALL, TEMPLATES),
];
/// The list lookup's entry up to its frame setup and argument moves
/// (`mov rdi, r8; mov r14, rdx`): every byte fixed, so a lookup that changed
/// shape is refused.
const LISTED: &[u8] = b"\x48\x89\x5c\x24\x08\x48\x89\x74\x24\x10\x48\x89\x7c\x24\x18\x4c\x89\x74\x24\x20\x55\x48\x8d\x6c\x24\xa9\x48\x81\xec\xd0\x00\x00\x00\x49\x8b\xf8\x4c\x8b\xf2";
/// The bytes each entry hook displaces: whole instructions covering the
/// loader's 14-byte absolute jump, so a detour of any distance fits.
pub const PERK_DISPLACED: usize = 19;
pub const ROSTER_DISPLACED: usize = 16;
pub const CLEANUP_DISPLACED: usize = 16;
pub const UPDATE_DISPLACED: usize = 14;
/// Three five-byte register saves.
pub const INPUT_DISPLACED: usize = 15;
pub const HOVER_DISPLACED: usize = 16;
/// The hooked logic.dll entries and the bytes each hook displaces.
pub const LOGIC_ENTRIES: [(usize, usize); 4] = [
    (PERK_REFRESH, PERK_DISPLACED),
    (EXPORT_ROSTER, ROSTER_DISPLACED),
    (CLEANUP, CLEANUP_DISPLACED),
    (SQUAD_UPDATE, UPDATE_DISPLACED),
];
/// The hooked game.dll entries and the bytes each hook displaces.
pub const GAME_ENTRIES: [(usize, usize); 2] = [(INPUT, INPUT_DISPLACED), (HOVER, HOVER_DISPLACED)];

/// The roster-holder getter: `mov rax, [rcx+0x1c8]; test rax, rax; jz ...;
/// mov rax, [rax+0x10]`. Exactly one SquadAiFacet slot holds it.
const ROSTER_GETTER: &[u8] = b"\x48\x8b\x81\xc8\x01\x00\x00\x48\x85\xc0\x74";
const ROSTER_GETTER_TAIL: &[u8] = b"\x48\x8b\x40\x10";

/// The resolved sites, or why this build is not supported.
pub fn sites(logic: &Image, game: &Image, catalog: Catalog) -> Result<Sites, String> {
    let find = |image: &Image, module: &CStr, site: &Site| match site {
        Site::Find(signature) => image.find(signature),
        Site::Catalog(name, use_) => catalog(name, *use_, module),
    };
    let mut sites = Sites {
        logic: [0; COUNT],
        game: [0; GAME_COUNT],
        offsets: Offsets {
            roster: 0,
            world_manager: 0,
            input_player: 0,
            input_ui: 0,
        },
        guard: SpawnGuard::Fallback,
    };
    for (rva, site) in sites.logic.iter_mut().zip(&LOGIC) {
        *rva = find(logic, c"logic.dll", site)?;
    }
    sites.logic[GUN] = logic.primary_vtable(GUN_CLASS)?.methods_at;
    for (site, callee) in CALLS {
        if logic.branch_target(sites.logic[site]) != Some(sites.logic[callee]) {
            return Err(format!(
                "{} does not call {}",
                LOGIC[site].name(),
                LOGIC[callee].name()
            ));
        }
    }
    sites.guard = guard(logic, &sites)?;
    for (index, span) in LOGIC_ENTRIES {
        entry(logic, LOGIC[index].name(), sites.logic[index], span)?;
    }
    for (rva, site) in sites.game.iter_mut().zip(&GAME) {
        *rva = find(game, c"game.dll", site)?;
    }
    for (index, span) in GAME_ENTRIES {
        entry(game, GAME[index].name(), sites.game[index], span)?;
    }
    sites.offsets = offsets(logic, game, &sites)?;
    Ok(sites)
}

/// What [`SPAWN_GUARD_CALL`] calls: the string assignment, or a function
/// that starts as the list lookup does.
fn guard(logic: &Image, sites: &Sites) -> Result<SpawnGuard, String> {
    let target = logic.branch_target(sites.logic[SPAWN_GUARD_CALL]);
    if target == Some(sites.logic[STRING_ASSIGN]) {
        return Ok(SpawnGuard::Fallback);
    }
    match target {
        Some(rva) if logic.starts_with(rva, LISTED) => Ok(SpawnGuard::Listed),
        _ => Err(format!(
            "{} calls neither {} nor the squad-list lookup",
            LOGIC[SPAWN_GUARD_CALL].name(),
            LOGIC[STRING_ASSIGN].name()
        )),
    }
}

/// Checks that the hook at `rva` displaces exactly `span` bytes of whole,
/// position-independent instructions.
fn entry(image: &Image, what: &str, rva: usize, span: usize) -> Result<(), String> {
    let code = image
        .image
        .get(rva..rva + 32)
        .ok_or_else(|| format!("{what} runs off the image"))?;
    let displaced = decode::displaced(code, 14).map_err(|e| format!("{what}: {e}"))?;
    if displaced != span {
        return Err(format!(
            "{what} displaces {displaced} bytes where the hook copies {span}"
        ));
    }
    decode::validate_copy(&code[..span]).map_err(|e| format!("{what}: {e}"))
}

/// The class offsets, each read from game code that uses the same field.
fn offsets(logic: &Image, game: &Image, sites: &Sites) -> Result<Offsets, String> {
    let squad_ai = logic.primary_vtable(SQUAD_AI_CLASS)?;
    let mut roster = None;
    for (slot, &method) in squad_ai.methods.iter().enumerate() {
        let Some(code) = logic.image.get(method..method + 16) else {
            continue;
        };
        if code.starts_with(ROSTER_GETTER) && &code[12..16] == ROSTER_GETTER_TAIL {
            if roster.is_some() {
                return Err("more than one SquadAiFacet slot reads the roster".into());
            }
            roster = Some(slot * 8);
        }
    }
    let roster = roster.ok_or("no SquadAiFacet slot reads the roster")?;
    // Each field is the disp32 of a `mov r64, [reg+disp32]` at a fixed place
    // in the function the plugin reproduces.
    let field = |what: &str, rva: usize, opcode: &[u8]| -> Result<usize, String> {
        game.expect(what, rva, opcode)?;
        game.u32(rva + 3)
            .map(|disp| disp as usize)
            .ok_or_else(|| format!("{what} runs off the image"))
    };
    Ok(Offsets {
        roster,
        // The selection-manager update loads the lookup from the world vtable.
        world_manager: field(
            "world manager lookup",
            sites.game[SELECTION_MANAGER] + 0x5a,
            b"\x48\x8b\x99",
        )?,
        // The stock shortcuts read the player context from the input object.
        input_player: field(
            "input player field",
            sites.game[SHORTCUTS] + 0x90,
            b"\x48\x8b\x8e",
        )?,
        // The input dispatch guards its stock shortcuts on the UI field.
        input_ui: field("input ui field", sites.game[INPUT] + 0x7c, b"\x48\x8b\x81")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use defiance_core::{
        pe::Mapped,
        sites::{reference, BUILDS},
    };

    /// The logic.dll rvas the per-build hash table held before the plugin
    /// resolved them, in [`BUILDS`] order.
    const LOGIC_TABLE: [(&str, [usize; COUNT]); 10] = [
        (
            "gog/2025-12-23",
            [
                0x5138f0, 0x446140, 0x4463d0, 0x43dc70, 0x43d8c0, 0x55c20, 0x9dcb0, 0x5f4e0,
                0x5a070, 0x444de0, 0x4476a0, 0x443460, 0x24690, 0x244d0, 0x43d3c0, 0x331420,
                0x3311c0, 0x332e80, 0x3315b0, 0x110240, 0xcf4a0, 0x443f7d, 0x446260, 0x442a42,
                0x513c9a, 0x714738,
            ],
        ),
        (
            "steam/2025-12-23",
            [
                0x513980, 0x4461d0, 0x446460, 0x43dd00, 0x43d950, 0x55cb0, 0x9dd40, 0x5f570,
                0x5a100, 0x444e70, 0x447730, 0x4434f0, 0x24690, 0x244d0, 0x43d450, 0x3314b0,
                0x331250, 0x332f10, 0x331640, 0x1102d0, 0xcf530, 0x44400d, 0x4462f0, 0x442ad2,
                0x513d2a, 0x714568,
            ],
        ),
        (
            "gog/2026-09-14",
            [
                0x526590, 0x459470, 0x4597f0, 0x450fa0, 0x450bf0, 0x56010, 0xa60b0, 0x5f560,
                0x5a0e0, 0x458110, 0x45a500, 0x456790, 0x24830, 0x24670, 0x4507a0, 0x3400c0,
                0x33fe60, 0x341b20, 0x340250, 0x118360, 0xd7540, 0x4572ad, 0x459672, 0x455d72,
                0x52693a, 0x729858,
            ],
        ),
        (
            "steam/2026-09-22",
            [
                0x526620, 0x459500, 0x459880, 0x451030, 0x450c80, 0x560a0, 0xa6140, 0x5f5f0,
                0x5a170, 0x4581a0, 0x45a590, 0x456820, 0x24830, 0x24670, 0x450830, 0x340150,
                0x33fef0, 0x341bb0, 0x3402e0, 0x1183f0, 0xd75d0, 0x45733d, 0x459702, 0x455e02,
                0x5269ca, 0x729888,
            ],
        ),
        (
            "gog/2026-09-25",
            [
                0x526d10, 0x459ab0, 0x459e30, 0x4515e0, 0x451230, 0x56010, 0xa60b0, 0x5f560,
                0x5a0e0, 0x458750, 0x45ab40, 0x456dd0, 0x24830, 0x24670, 0x450de0, 0x3400c0,
                0x33fe60, 0x341b20, 0x340250, 0x118360, 0xd7540, 0x4578ed, 0x459cb2, 0x4563b2,
                0x5270ba, 0x72a858,
            ],
        ),
        (
            "steam/2026-09-25",
            [
                0x526da0, 0x459b40, 0x459ec0, 0x451670, 0x4512c0, 0x560a0, 0xa6140, 0x5f5f0,
                0x5a170, 0x4587e0, 0x45abd0, 0x456e60, 0x24830, 0x24670, 0x450e70, 0x340150,
                0x33fef0, 0x341bb0, 0x3402e0, 0x1183f0, 0xd75d0, 0x45797d, 0x459d42, 0x456442,
                0x52714a, 0x72a888,
            ],
        ),
        (
            "gog/2026-10-07",
            [
                0x52b2e0, 0x45d4f0, 0x45d870, 0x455030, 0x454c80, 0x56010, 0xa60b0, 0x5f560,
                0x5a0e0, 0x45c190, 0x45e580, 0x45a810, 0x24830, 0x24670, 0x454830, 0x3433a0,
                0x343140, 0x344e00, 0x343530, 0x118360, 0xd7540, 0x45b32d, 0x45d6f2, 0x459df2,
                0x52b68a, 0x72fa48,
            ],
        ),
        (
            "steam/2026-10-07",
            [
                0x52b370, 0x45d580, 0x45d900, 0x4550c0, 0x454d10, 0x560a0, 0xa6140, 0x5f5f0,
                0x5a170, 0x45c220, 0x45e610, 0x45a8a0, 0x24830, 0x24670, 0x4548c0, 0x343430,
                0x3431d0, 0x344e90, 0x3435c0, 0x1183f0, 0xd75d0, 0x45b3bd, 0x45d782, 0x459e82,
                0x52b71a, 0x72fac8,
            ],
        ),
        (
            "gog/2026-12-10",
            [
                0x52b130, 0x45d600, 0x45d980, 0x455140, 0x454d90, 0x55ff0, 0xa6090, 0x5f540,
                0x5a0c0, 0x45c2a0, 0x45e690, 0x45a920, 0x24830, 0x24670, 0x454940, 0x3434b0,
                0x343250, 0x344f10, 0x343640, 0x118340, 0xd7520, 0x45b43d, 0x45d802, 0x459f02,
                0x52b1f7, 0x72f828,
            ],
        ),
        (
            "steam/2026-12-10",
            [
                0x52b1c0, 0x45d690, 0x45da10, 0x4551d0, 0x454e20, 0x56080, 0xa6120, 0x5f5d0,
                0x5a150, 0x45c330, 0x45e720, 0x45a9b0, 0x24830, 0x24670, 0x4549d0, 0x343540,
                0x3432e0, 0x344fa0, 0x3436d0, 0x1183d0, 0xd75b0, 0x45b4cd, 0x45d892, 0x459f92,
                0x52b287, 0x72f858,
            ],
        ),
    ];

    /// The game.dll rvas the per-build hash table held, in [`BUILDS`] order.
    const GAME_TABLE: [(&str, [usize; GAME_COUNT]); 10] = [
        ("gog/2025-12-23", [0x2db9a0, 0x2da980, 0x332510, 0x1d0290]),
        ("steam/2025-12-23", [0x2e0cf0, 0x2dfcd0, 0x3389c0, 0x1d4b80]),
        ("gog/2026-09-14", [0x2ddb30, 0x2dcb10, 0x3346f0, 0x1d1b10]),
        ("steam/2026-09-22", [0x2e2eb0, 0x2e1e90, 0x33abd0, 0x1d6430]),
        ("gog/2026-09-25", [0x2ddb30, 0x2dcb10, 0x3346f0, 0x1d1b10]),
        ("steam/2026-09-25", [0x2e2eb0, 0x2e1e90, 0x33abd0, 0x1d6430]),
        ("gog/2026-10-07", [0x2ec6e0, 0x2eb6c0, 0x342f10, 0x1df2c0]),
        ("steam/2026-10-07", [0x2f1a30, 0x2f0a10, 0x3493c0, 0x1e3bb0]),
        ("gog/2026-12-10", [0x2ecc00, 0x2ebbd0, 0x343430, 0x1df5c0]),
        ("steam/2026-12-10", [0x2f1f40, 0x2f0f10, 0x3498d0, 0x1e3eb0]),
    ];

    /// The class offsets each build reads, in [`BUILDS`] order. The roster
    /// slot and the world-manager slot equal the old per-build table. The two
    /// input fields are where every build's own input code reads them; the old
    /// table had 0x870 and 0x890 for the 2026 builds, which no game code uses.
    /// The November 2026 logic.dll adds a world virtual, which moves the
    /// world-manager slot.
    const OFFSETS: [(&str, Offsets); 10] = {
        const DECEMBER: Offsets = Offsets {
            roster: 0x3b8,
            world_manager: 0x700,
            input_player: 0x860,
            input_ui: 0x888,
        };
        const SEPTEMBER: Offsets = Offsets {
            roster: 0x3d0,
            world_manager: 0x708,
            input_player: 0x860,
            input_ui: 0x888,
        };
        const NOVEMBER: Offsets = Offsets {
            roster: 0x3d0,
            world_manager: 0x710,
            input_player: 0x860,
            input_ui: 0x888,
        };
        [
            ("gog/2025-12-23", DECEMBER),
            ("steam/2025-12-23", DECEMBER),
            ("gog/2026-09-14", SEPTEMBER),
            ("steam/2026-09-22", SEPTEMBER),
            ("gog/2026-09-25", SEPTEMBER),
            ("steam/2026-09-25", SEPTEMBER),
            ("gog/2026-10-07", SEPTEMBER),
            ("steam/2026-10-07", SEPTEMBER),
            ("gog/2026-12-10", NOVEMBER),
            ("steam/2026-12-10", NOVEMBER),
        ]
    };

    /// The builds whose factory refuses an unlisted squad type
    /// ([`SpawnGuard::Listed`]); every other build substitutes the default.
    const LISTED_BUILDS: [&str; 2] = ["gog/2026-12-10", "steam/2026-12-10"];

    /// Stands in for Core's catalog: answers each catalog name with the rva
    /// the build's table holds for it.
    fn table_catalog<'a>(
        logic: &'a [usize; COUNT],
        game: &'a [usize; GAME_COUNT],
    ) -> impl Fn(&CStr, u32, &CStr) -> Result<usize, String> + 'a {
        move |name, _, module| {
            let (sites, rvas): (&[Site], &[usize]) = if module == c"logic.dll" {
                (&LOGIC, logic)
            } else {
                (&GAME, game)
            };
            sites
                .iter()
                .position(|site| matches!(site, Site::Catalog(n, _) if *n == name))
                .map(|index| rvas[index])
                .ok_or_else(|| format!("{name:?} is not in the catalog"))
        }
    }

    fn modules(build: &str) -> Option<(Mapped, Mapped)> {
        Some((
            reference(build, "logic.dll")?,
            reference(build, "game.dll")?,
        ))
    }

    #[test]
    fn every_build_resolves_to_the_old_table() {
        assert_eq!(LOGIC_TABLE.map(|(build, _)| build), BUILDS);
        assert_eq!(GAME_TABLE.map(|(build, _)| build), BUILDS);
        assert_eq!(OFFSETS.map(|(build, _)| build), BUILDS);
        for (((build, logic), (_, game)), (_, offsets)) in
            LOGIC_TABLE.iter().zip(&GAME_TABLE).zip(&OFFSETS)
        {
            let Some((logic_dll, game_dll)) = modules(build) else {
                continue;
            };
            let catalog = table_catalog(logic, game);
            let resolved = sites(
                &Image::mapped(&logic_dll),
                &Image::mapped(&game_dll),
                &catalog,
            )
            .unwrap_or_else(|e| panic!("{build}: {e}"));
            assert_eq!(resolved.logic, *logic, "{build} logic.dll");
            assert_eq!(resolved.game, *game, "{build} game.dll");
            assert_eq!(resolved.offsets, *offsets, "{build} offsets");
            let guard = if LISTED_BUILDS.contains(build) {
                SpawnGuard::Listed
            } else {
                SpawnGuard::Fallback
            };
            assert_eq!(resolved.guard, guard, "{build} spawn guard");
        }
    }

    #[test]
    fn a_changed_entry_or_call_site_is_refused() {
        let Some((logic_dll, game_dll)) = modules(BUILDS[0]) else {
            return;
        };
        let (logic, game) = (Image::mapped(&logic_dll), Image::mapped(&game_dll));
        let catalog = table_catalog(&LOGIC_TABLE[0].1, &GAME_TABLE[0].1);
        let resolved = sites(&logic, &game, &catalog).unwrap();
        for (index, _) in LOGIC_ENTRIES {
            let mut changed = logic.image.to_vec();
            changed[resolved.logic[index] + 4] ^= 1;
            let image = Image {
                image: &changed,
                base: logic.base,
            };
            assert!(
                sites(&image, &game, &catalog).is_err(),
                "{}",
                LOGIC[index].name()
            );
        }
        // Core refuses a changed catalog entry before regroup sees its rva,
        // so only the entries regroup finds itself are changed here.
        for (index, _) in GAME_ENTRIES {
            if matches!(GAME[index], Site::Catalog(..)) {
                continue;
            }
            let mut changed = game.image.to_vec();
            changed[resolved.game[index] + 4] ^= 1;
            let image = Image {
                image: &changed,
                base: game.base,
            };
            assert!(
                sites(&logic, &image, &catalog).is_err(),
                "{}",
                GAME[index].name()
            );
        }
        // A call site that calls elsewhere is refused even though its
        // surroundings still match.
        let mut changed = logic.image.to_vec();
        changed[resolved.logic[CREATE_CALL] + 1] ^= 1;
        let image = Image {
            image: &changed,
            base: logic.base,
        };
        assert!(sites(&image, &game, &catalog).is_err());
    }

    #[test]
    fn a_changed_squad_list_lookup_is_refused() {
        let Some(index) = BUILDS.iter().position(|b| LISTED_BUILDS.contains(b)) else {
            return;
        };
        let Some((logic_dll, game_dll)) = modules(BUILDS[index]) else {
            return;
        };
        let (logic, game) = (Image::mapped(&logic_dll), Image::mapped(&game_dll));
        let catalog = table_catalog(&LOGIC_TABLE[index].1, &GAME_TABLE[index].1);
        let resolved = sites(&logic, &game, &catalog).unwrap();
        let lookup = logic
            .branch_target(resolved.logic[SPAWN_GUARD_CALL])
            .unwrap();
        // The lookup's frame size, and the call aimed at the next byte.
        for at in [lookup + 0x1d, resolved.logic[SPAWN_GUARD_CALL] + 1] {
            let mut changed = logic.image.to_vec();
            changed[at] ^= 1;
            let image = Image {
                image: &changed,
                base: logic.base,
            };
            let error = sites(&image, &game, &catalog).unwrap_err();
            assert!(error.contains("squad-list lookup"), "{error}");
        }
    }
}
