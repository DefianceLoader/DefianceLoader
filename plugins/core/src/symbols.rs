//! Core's `game-symbols` service: game functions that several features bind,
//! resolved once by name.
//!
//! Each [`Symbol`] carries what a feature used to keep beside its own copy of
//! the signature: the module, the ABI it is called with, the uses it allows,
//! and the bytes that must be at the site. Resolution reads the module's
//! original image, so another feature's hook on the same entry does not hide
//! it. A symbol is found by the name its module exports it as, when it has
//! one, or by a signature that finds exactly one place, and resolves only when
//! its expected bytes are there.
//!
//! The service only names addresses. A feature still hooks through the
//! loader's exclusive `hook_exact` and declares the write in its contract, so
//! a symbol is owned and refused exactly as a site the feature found itself.
use core::ffi::{c_char, CStr};
use std::sync::OnceLock;

use defiance_api::{
    GameSymbolV1, GameSymbolsV1, SYMBOL_ABI_MISMATCH, SYMBOL_AMBIGUOUS, SYMBOL_INVALID,
    SYMBOL_KNOWN_BUILD, SYMBOL_MISUSE, SYMBOL_OK, SYMBOL_UNAVAILABLE, SYMBOL_UNKNOWN_NAME,
    SYMBOL_USE_ADDRESS, SYMBOL_USE_CALL, SYMBOL_USE_CALL_SITE, SYMBOL_USE_ENTRY_HOOK,
};
use defiance_core::sites::Image;

/// How firmly an entry's name, ABI and uses are kept across Core releases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tier {
    /// Kept: a change to its ABI comes with a new ABI version.
    Stable,
    /// May be renamed, narrowed or removed in a later Core release.
    Experimental,
}

/// One catalog entry. `tools/game_symbols_doc.py` reads these literals to
/// write `docs/game-symbols.md`, so each string field stays on one line.
pub(crate) struct Symbol {
    pub name: &'static str,
    /// One line for `docs/game-symbols.md`: the prototype where it is known,
    /// and what the function does. Only the page and the tests read it.
    #[allow(dead_code)]
    pub doc: &'static str,
    /// Only the page and the tests read it.
    #[allow(dead_code)]
    pub tier: Tier,
    pub module: &'static CStr,
    /// The ABI version a caller must ask for; `doc` describes ABI 1.
    pub abi: u32,
    /// The `SYMBOL_USE_*` values allowed beyond `SYMBOL_USE_ADDRESS`, as bits.
    pub uses: u32,
    /// The name the module exports the symbol as, decorated for a C++ member.
    /// [`find`] looks it up before `signature`: an export survives any build
    /// that keeps it.
    pub export: Option<&'static str>,
    /// `tools/sigs.py`'s encoding; the symbol is at its start. Empty when
    /// `export` alone finds the symbol.
    pub signature: &'static str,
    /// The bytes that must be at the symbol in the original image.
    pub expected: &'static [u8],
    /// The entry hook's instruction-aligned span: a prefix of `expected`, 0
    /// unless `uses` allows an entry hook.
    pub span: u32,
}

const fn bit(use_: u32) -> u32 {
    1 << use_
}

/// The symbols Core resolves, listed in `docs/game-symbols.md`.
pub(crate) const CATALOG: &[Symbol] = &[
    Symbol {
        name: "ammo menu redraw",
        doc: "`(menu, entity)`: redraws the vehicle ammunition menu for the entity. First-party `defiance.expanded-ammo-menu` hooks its entry.",
        tier: Tier::Stable,
        module: c"game.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "488954241048894c24085741544881ece8000000488b02488bf9",
        // mov [rsp+10],rdx; mov [rsp+8],rcx; push rdi; push r12;
        // sub rsp,0xe8
        expected: &[
            0x48, 0x89, 0x54, 0x24, 0x10, 0x48, 0x89, 0x4c, 0x24, 0x08, 0x57, 0x41, 0x54, 0x48,
            0x81, 0xec, 0xe8, 0x00, 0x00, 0x00,
        ],
        span: 20,
    },
    Symbol {
        name: "widget move",
        doc: "`(widget, *const [i32; 2] delta)`: moves a widget by the delta.",
        tier: Tier::Stable,
        module: c"game.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL),
        export: None,
        signature: "4889742410574883ec40833a00488bf2488bf9750a837a0400",
        expected: &[
            0x48, 0x89, 0x74, 0x24, 0x10, 0x57, 0x48, 0x83, 0xec, 0x40, 0x83, 0x3a, 0x00, 0x48,
            0x8b, 0xf2,
        ],
        span: 0,
    },
    Symbol {
        name: "progress bar clip",
        doc: "`(bar)`: recomputes a progress bar's clip from its value.",
        tier: Tier::Stable,
        module: c"game.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c2418488974242055574156488d6c24b94881ec90000000488bf9",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x18, 0x48, 0x89, 0x74, 0x24, 0x20, 0x55, 0x57, 0x41, 0x56],
        span: 5,
    },
    Symbol {
        name: "strong reference release",
        doc: "`(*mut *mut object)`: releases the strong reference the holder points at; the holder keeps its pointer, so clear or replace it yourself. The count is intrusive (inside the object), not a `std::shared_ptr`.",
        tier: Tier::Stable,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "40534883ec20488bd9488b094885c9740e48837910007407",
        expected: &[0x40, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0xd9, 0x48, 0x8b, 0x09, 0x48, 0x85, 0xc9],
        span: 6,
    },
    Symbol {
        name: "weak bind",
        doc: "Points a weak reference at an object.",
        tier: Tier::Stable,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c2418565741564883ec204c8bc24c8bf133c089442440",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x18, 0x56, 0x57, 0x41, 0x56, 0x48, 0x83, 0xec, 0x20, 0x4c, 0x8b, 0xc2],
        span: 5,
    },
    Symbol {
        name: "animation action queue",
        doc: "`(animator, i32 action)`: queues an animation action.",
        tier: Tier::Stable,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c2408574883ec2048837928008bfa488bd90f85????????",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x08, 0x57, 0x48, 0x83, 0xec, 0x20, 0x48, 0x83, 0x79, 0x28, 0x00],
        span: 5,
    },
    Symbol {
        name: "weapon change step",
        doc: "`(gunner, f32 dt) -> bool`: advances a weapon change, handing the model and animation over. First-party `defiance.moving-actions-sync` hooks its entry.",
        tier: Tier::Stable,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "40574883ec5048638194000000488bf90f297c24200f28f9",
        expected: &[0x40, 0x57, 0x48, 0x83, 0xec, 0x50, 0x48, 0x63, 0x81, 0x94, 0x00, 0x00, 0x00, 0x48, 0x8b, 0xf9],
        span: 6,
    },
    Symbol {
        name: "table cell lookup",
        doc: "Looks up a cell of a loaded data table by row and column.",
        tier: Tier::Stable,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c240848896c241048897424185741544155415641574881ec30010000",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x6c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57],
        span: 5,
    },
    Symbol {
        name: "model record rebind",
        doc: "`(entity, *const record)`: rebinds an entity's model to a record.",
        tier: Tier::Stable,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c2410488974241855574156488bec4883ec60488bf1",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x55, 0x57, 0x41, 0x56],
        span: 5,
    },
    Symbol {
        name: "squad member creation",
        doc: "Creates a squad member, as reinforcement does.",
        tier: Tier::Stable,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "4889542410555356574154415541564157488dac2438ffffff",
        expected: &[0x48, 0x89, 0x54, 0x24, 0x10, 0x55, 0x53, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56],
        span: 5,
    },
    Symbol {
        name: "squad member wiring",
        doc: "Wires a new member into its squad.",
        tier: Tier::Stable,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "488954241048894c2408555356574154415541564157488d6c24e14881ecb80000004c8be9",
        expected: &[0x48, 0x89, 0x54, 0x24, 0x10, 0x48, 0x89, 0x4c, 0x24, 0x08, 0x55, 0x53, 0x56, 0x57, 0x41, 0x54],
        span: 5,
    },
    Symbol {
        name: "string assign",
        doc: "`(string, data, len) -> string`: assigns bytes to a game `std::string` (`defiance_plugin::msvc::MsvcString`) with the game's allocator.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c241048896c2418565741574883ec20488b6918498bf0",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x6c, 0x24, 0x18, 0x56, 0x57, 0x41, 0x57],
        span: 5,
    },
    Symbol {
        name: "string copy",
        doc: "`(dest, src) -> dest`: copies a game string.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c240848896c24104889742418574883ec2033c0488bfa",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x6c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57],
        span: 5,
    },
    Symbol {
        name: "string destroy",
        doc: "`(string)`: frees a game string's storage.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "40534883ec20488b5118488bd94883fa10722c488b0948ffc24881fa0010000072184c8b41f84883c227492bc8488d41f84883f81f7721498bc8e8????????48c743100000000048c743180f000000c603004883c4205bc3ff15????????cccc33c0",
        expected: &[0x40, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0x51, 0x18, 0x48, 0x8b, 0xd9],
        span: 6,
    },
    Symbol {
        name: "strong reference copy",
        doc: "Copies a strong reference, taking a count inside the object; not a `std::shared_ptr`.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "40534883ec20488bd9488b0a48890b4885c974148b51088d420189410885d27507488b01ff500890488b03",
        expected: &[0x40, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0xd9, 0x48, 0x8b, 0x0a, 0x48, 0x89, 0x0b],
        span: 6,
    },
    Symbol {
        name: "junction bind",
        doc: "Binds a junction to its object.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c24104889742418574883ec20488bc2488bf133c9894c2430",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57, 0x48, 0x83, 0xec, 0x20],
        span: 5,
    },
    Symbol {
        name: "vehicle arrival callback",
        doc: "Runs when a vehicle reaches its destination. First-party `defiance.vehicle-arrival` hooks its entry.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c2410574883ec20488bf9488bda8b892003000083e901",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x57, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0xf9, 0x48, 0x8b, 0xda],
        span: 5,
    },
    Symbol {
        name: "gun constructor",
        doc: "Constructs a gun object.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c241848894c2408555657415641574883ec20498be9",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x18, 0x48, 0x89, 0x4c, 0x24, 0x08, 0x55, 0x56, 0x57, 0x41, 0x56],
        span: 5,
    },
    Symbol {
        name: "gun shot",
        doc: "`(gun)`: fires one shot.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "488bc4488958104889702055574156488d68a14881ec90000000",
        expected: &[0x48, 0x8b, 0xc4, 0x48, 0x89, 0x58, 0x10, 0x48, 0x89, 0x70, 0x20, 0x55, 0x57, 0x41, 0x56],
        span: 7,
    },
    Symbol {
        name: "death handler",
        doc: "Two pointer arguments: handles an entity's death.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c2418555657415641574883ec400f297424304c8bf2",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x18, 0x55, 0x56, 0x57, 0x41, 0x56, 0x41, 0x57, 0x48, 0x83, 0xec, 0x40],
        span: 5,
    },
    Symbol {
        name: "ai facet update",
        doc: "`(facet, f32 dt)`: updates an AI facet.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c241048896c2420565741564883ec500f297424400f297c2430",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x6c, 0x24, 0x20, 0x56, 0x57, 0x41, 0x56],
        span: 5,
    },
    Symbol {
        name: "gunner update",
        doc: "`(gunner, u8, u8, u32, f32 dt)`: updates a gunner.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c2410488974241848897c2420554154415541564157488bec4883ec600f29742450",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x48, 0x89, 0x7c, 0x24, 0x20, 0x55],
        span: 5,
    },
    Symbol {
        name: "squad add",
        doc: "Adds an entity to a squad.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c24204889542410565741564883ec30488bf2488bf9",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x20, 0x48, 0x89, 0x54, 0x24, 0x10, 0x56, 0x57, 0x41, 0x56],
        span: 5,
    },
    Symbol {
        name: "move order factory",
        doc: "Creates a move order.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c241048896c2418488974242048894c2408574883ec500f29742440",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x6c, 0x24, 0x18, 0x48, 0x89, 0x74, 0x24, 0x20],
        span: 5,
    },
    Symbol {
        name: "experience level row reader",
        doc: "One argument: reads a row of `exp_levels.txt`.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "488bc4488958185556574154415541564157488da8c8fdffff",
        expected: &[0x48, 0x8b, 0xc4, 0x48, 0x89, 0x58, 0x18, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56],
        span: 7,
    },
    Symbol {
        name: "ammo supply query",
        doc: "Asks whether an entity is within an ammunition supply.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c240848896c24104889742418574883ec700f29742460",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x6c, 0x24, 0x10, 0x48, 0x89, 0x74, 0x24, 0x18, 0x57],
        span: 5,
    },
    Symbol {
        name: "canonical squad",
        doc: "Returns the squad an entity belongs to.",
        tier: Tier::Experimental,
        module: c"logic.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "40534883ec20488bd94885c97452488b01ba10000000ff909800000084c07409",
        expected: &[0x40, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0xd9, 0x48, 0x85, 0xc9, 0x74, 0x52],
        span: 6,
    },
    Symbol {
        name: "selection manager update",
        doc: "Updates the per-player selection manager.",
        tier: Tier::Experimental,
        module: c"game.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "40564883ec20488bf1488b49184885c90f84????????488b4910",
        expected: &[0x40, 0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0xf1, 0x48, 0x8b, 0x49, 0x18, 0x48, 0x85, 0xc9],
        span: 6,
    },
    Symbol {
        name: "input dispatch",
        doc: "`(input, *const u32 event, *const usize, *const usize)`: dispatches an input event. First-party `defiance.regroup` hooks its entry.",
        tier: Tier::Experimental,
        module: c"game.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c241048896c24184889742420574883ec308b1a488bf9",
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x6c, 0x24, 0x18, 0x48, 0x89, 0x74, 0x24, 0x20, 0x57],
        span: 5,
    },
    Symbol {
        name: "aim lock constructor",
        doc: "`(lock)`: constructs a `Galileo::World2::IK::RotationLimitAimLock` in place.",
        tier: Tier::Experimental,
        module: c"world2.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL),
        export: Some("??0RotationLimitAimLock@IK@World2@Galileo@@QEAA@XZ"),
        signature: "",
        // xor edx,edx; lea rax,[rip+vtable]
        expected: &[0x33, 0xd2, 0x48, 0x8d, 0x05],
        span: 0,
    },
    Symbol {
        name: "aim lock set target",
        doc: "`(lock, *mut std::shared_ptr<INode> node)`: sets the node the aim lock turns toward; the shared_ptr is passed by value, so the callee releases it.",
        tier: Tier::Experimental,
        module: c"world2.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL),
        export: Some("?setTarget@RotationLimitAimLock@IK@World2@Galileo@@QEAAXV?$shared_ptr@VINode@World2@Galileo@@@std@@@Z"),
        signature: "",
        // mov [rsp+8],rbx; push rdi; sub rsp,0x20; mov rax,rcx; mov rbx,rdx
        expected: &[0x48, 0x89, 0x5c, 0x24, 0x08, 0x57, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0xc1, 0x48, 0x8b, 0xda],
        span: 0,
    },
    Symbol {
        name: "aim lock apply limit",
        doc: "`(lock)`: turns the aim lock's node toward its target; `RotationLimitAimLock` vtable slot 4, called every frame after animation and IK.",
        tier: Tier::Experimental,
        module: c"world2.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: Some("?applyLimit@RotationLimitAimLock@IK@World2@Galileo@@UEAAXXZ"),
        signature: "",
        // mov [rsp+8],rbx; mov [rsp+0x10],rdi; push rbp; mov rbp,rsp;
        // sub rsp,0x80
        expected: &[
            0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x7c, 0x24, 0x10, 0x55, 0x48, 0x8b, 0xec,
            0x48, 0x81, 0xec, 0x80, 0x00, 0x00, 0x00,
        ],
        span: 5,
    },
    Symbol {
        name: "model instance builder",
        doc: "`(this, *mut std::shared_ptr out, *const std::shared_ptr model, *mut std::shared_ptr) -> out`: builds a model instance with its nodes and constraints; the last shared_ptr is passed by value.",
        tier: Tier::Experimental,
        module: c"world2.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "488bc44c8948204c8940184889501048894808555356574154415541564157488da8e8fbffff",
        // mov rax,rsp; mov [rax+0x20],r9; mov [rax+0x18],r8;
        // mov [rax+0x10],rdx; mov [rax+8],rcx; push rbp
        expected: &[
            0x48, 0x8b, 0xc4, 0x4c, 0x89, 0x48, 0x20, 0x4c, 0x89, 0x40, 0x18, 0x48, 0x89, 0x50,
            0x10, 0x48, 0x89, 0x48, 0x08, 0x55,
        ],
        span: 7,
    },
    Symbol {
        name: "node find",
        doc: "`(node, *mut std::shared_ptr<INode> out, *const std::string name) -> out`: finds a node by name below `node`; `Galileo::World2::NodeImpl` vtable slot 76.",
        tier: Tier::Experimental,
        module: c"world2.dll",
        abi: 1,
        uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
        export: None,
        signature: "48895c240848896c2418488974242048895424105741544155415641574883ec604d8be8488bfa4983781000",
        // mov [rsp+8],rbx; mov [rsp+0x18],rbp; mov [rsp+0x20],rsi;
        // mov [rsp+0x10],rdx
        expected: &[
            0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x6c, 0x24, 0x18, 0x48, 0x89, 0x74, 0x24,
            0x20, 0x48, 0x89, 0x54, 0x24, 0x10,
        ],
        span: 5,
    },
];

/// The rva of `symbol` in `image`, or the status that refuses it.
///
/// An exported symbol is found by its export when the module has it; the
/// signature is the fallback for a build that does not export it. Either way
/// the expected bytes must be at the rva: an export whose code changed is
/// refused, not searched for again by signature.
pub(crate) fn find(symbol: &Symbol, image: &Image) -> Result<usize, u32> {
    let expected =
        |rva: usize| image.image.get(rva..rva + symbol.expected.len()) == Some(symbol.expected);
    if let Some(rva) = symbol.export.and_then(|name| image.export(name).ok()) {
        return if expected(rva) {
            Ok(rva)
        } else {
            Err(SYMBOL_UNAVAILABLE)
        };
    }
    if symbol.signature.is_empty() {
        return Err(SYMBOL_UNAVAILABLE);
    }
    let pattern = defiance_core::pattern::parse(symbol.signature).map_err(|_| SYMBOL_INVALID)?;
    match defiance_core::scan::scan(image.image, &pattern)[..] {
        [rva] if expected(rva) => Ok(rva),
        [] | [_] => Err(SYMBOL_UNAVAILABLE),
        _ => Err(SYMBOL_AMBIGUOUS),
    }
}

/// The rva of the catalog entry `name` in a module image laid out as mapped
/// at `base`, or `usize::MAX` when the catalog refuses it. Plugin parity tests
/// resolve their catalog names through it, so they test the catalog's
/// signatures rather than copies of them.
///
/// # Safety
/// A nonnull `image` must point to at least `size` readable bytes of the
/// entry's module, and a nonnull `name` must be nul-terminated.
#[cfg(feature = "parity-test")]
#[no_mangle]
pub unsafe extern "C" fn defiance_test_game_symbol(
    image: *const u8,
    size: usize,
    base: usize,
    name: *const c_char,
) -> usize {
    if image.is_null() || name.is_null() {
        return usize::MAX;
    }
    let Ok(name) = CStr::from_ptr(name).to_str() else {
        return usize::MAX;
    };
    let Some(symbol) = CATALOG.iter().find(|symbol| symbol.name == name) else {
        return usize::MAX;
    };
    let image = Image {
        image: core::slice::from_raw_parts(image, size),
        base,
    };
    find(symbol, &image).unwrap_or(usize::MAX)
}

/// The catalog index of `name` if `abi` and `use_` fit it, else the status
/// that refuses the request.
pub(crate) fn check(catalog: &[Symbol], name: &str, abi: u32, use_: u32) -> Result<usize, u32> {
    if use_ > SYMBOL_USE_CALL_SITE {
        return Err(SYMBOL_INVALID);
    }
    let index = catalog
        .iter()
        .position(|symbol| symbol.name == name)
        .ok_or(SYMBOL_UNKNOWN_NAME)?;
    let symbol = &catalog[index];
    if symbol.abi != abi {
        return Err(SYMBOL_ABI_MISMATCH);
    }
    if use_ != SYMBOL_USE_ADDRESS && symbol.uses & bit(use_) == 0 {
        return Err(SYMBOL_MISUSE);
    }
    Ok(index)
}

struct Resolved {
    /// Per catalog entry: (module base, rva), or the status that refuses it.
    found: Vec<Result<(usize, usize), u32>>,
    /// Core's build name when the build is one Core knows.
    build: Option<&'static CStr>,
}

static RESOLVED: OnceLock<Resolved> = OnceLock::new();

/// Resolves every catalog entry in the loaded modules' original images.
/// `build` is Core's build name, or None for a build Core does not know.
pub(crate) fn resolve_loaded(api: &defiance_api::Api, build: Option<&'static CStr>) {
    type CapturedImage<'a> = (&'a CStr, Option<(usize, Vec<u8>)>);
    let mut images: Vec<CapturedImage<'_>> = Vec::new();
    let found = CATALOG
        .iter()
        .map(|symbol| {
            let at = match images.iter().position(|(m, _)| *m == symbol.module) {
                Some(at) => at,
                None => {
                    let base = unsafe { (api.module_base)(symbol.module.as_ptr()) } as *const u8;
                    let image = (!base.is_null())
                        .then(|| {
                            let size = unsafe { (api.module_size)(base.cast_mut().cast()) };
                            crate::plan::original_image(base, size)
                        })
                        .flatten()
                        .map(|image| (base as usize, image));
                    images.push((symbol.module, image));
                    images.len() - 1
                }
            };
            let (base, image) = images[at].1.as_ref().ok_or(SYMBOL_UNAVAILABLE)?;
            let rva = find(symbol, &Image { image, base: *base })?;
            Ok((*base, rva))
        })
        .collect();
    let _ = RESOLVED.set(Resolved { found, build });
}

/// The names that did not resolve, with their statuses, for Core's log.
pub(crate) fn unresolved() -> Vec<(&'static str, u32)> {
    RESOLVED.get().map_or(Vec::new(), |resolved| {
        CATALOG
            .iter()
            .zip(&resolved.found)
            .filter_map(|(symbol, found)| found.err().map(|status| (symbol.name, status)))
            .collect()
    })
}

fn fill(symbol: &Symbol, base: usize, rva: usize, build: Option<&'static CStr>) -> GameSymbolV1 {
    GameSymbolV1 {
        module: symbol.module.as_ptr(),
        build: build.map_or(core::ptr::null(), CStr::as_ptr),
        rva,
        address: base + rva,
        expected: symbol.expected.as_ptr(),
        expected_len: symbol.expected.len(),
        span: if symbol.uses & bit(SYMBOL_USE_ENTRY_HOOK) != 0 {
            symbol.span
        } else {
            0
        },
        flags: if build.is_some() {
            SYMBOL_KNOWN_BUILD
        } else {
            0
        },
    }
}

unsafe extern "C" fn resolve(
    name: *const c_char,
    abi: u32,
    use_: u32,
    out: *mut GameSymbolV1,
) -> u32 {
    if name.is_null() || out.is_null() {
        return SYMBOL_INVALID;
    }
    let Ok(name) = unsafe { CStr::from_ptr(name) }.to_str() else {
        return SYMBOL_INVALID;
    };
    let index = match check(CATALOG, name, abi, use_) {
        Ok(index) => index,
        Err(status) => return status,
    };
    let Some(resolved) = RESOLVED.get() else {
        return SYMBOL_UNAVAILABLE;
    };
    match resolved.found[index] {
        Ok((base, rva)) => {
            unsafe { out.write(fill(&CATALOG[index], base, rva, resolved.build)) };
            SYMBOL_OK
        }
        Err(status) => status,
    }
}

pub static API: GameSymbolsV1 = GameSymbolsV1 { resolve };

#[cfg(test)]
mod tests {
    use super::*;
    use defiance_core::sites::{reference, BUILDS};

    /// Per build: the redraw's and the widget move's game.dll rvas.
    const RVAS: [(&str, usize, usize); 10] = [
        ("gog/2025-12-23", 0x3ed10, 0x2d1920),
        ("steam/2025-12-23", 0x3ed10, 0x2d6cb0),
        ("gog/2026-09-14", 0x3eeb0, 0x2d3ab0),
        ("steam/2026-09-22", 0x3eeb0, 0x2d8e70),
        ("gog/2026-09-25", 0x3eeb0, 0x2d3ab0),
        ("steam/2026-09-25", 0x3eeb0, 0x2d8e70),
        ("gog/2026-10-07", 0x3efc0, 0x2e2650),
        ("steam/2026-10-07", 0x3efc0, 0x2e79e0),
        ("gog/2026-12-10", 0x3efc0, 0x2e2ab0),
        ("steam/2026-12-10", 0x3efc0, 0x2e7e30),
    ];

    /// Every entry's rva in the reference build's image, which pins each
    /// signature to the function it was written for.
    const REFERENCE_RVAS: &[(&str, usize)] = &[
        ("ammo menu redraw", 0x3ed10),
        ("widget move", 0x2d1920),
        ("progress bar clip", 0x2c3380),
        ("strong reference release", 0x23ed0),
        ("weak bind", 0x244d0),
        ("animation action queue", 0x2b45e0),
        ("weapon change step", 0x2c9e50),
        ("table cell lookup", 0x3ab6e0),
        ("model record rebind", 0x420610),
        ("squad member creation", 0x444de0),
        ("squad member wiring", 0x4476a0),
        ("string assign", 0x24690),
        ("string copy", 0x249d0),
        ("string destroy", 0x24af0),
        ("strong reference copy", 0x12250),
        ("junction bind", 0x23f20),
        ("vehicle arrival callback", 0x124be0),
        ("gun constructor", 0x287440),
        ("gun shot", 0x28c820),
        ("death handler", 0x2849a0),
        ("ai facet update", 0x2adf40),
        ("gunner update", 0x2c93c0),
        ("squad add", 0x446140),
        ("move order factory", 0x10db30),
        ("experience level row reader", 0x38cd50),
        ("ammo supply query", 0x115030),
        ("canonical squad", 0x109170),
        ("selection manager update", 0x332510),
        ("input dispatch", 0x2db9a0),
    ];

    /// The world2.dll entries' rvas in the first build that ships world2.dll,
    /// which the reference build does not.
    const WORLD2_BUILD: &str = "gog/2026-09-25";
    const WORLD2_RVAS: &[(&str, usize)] = &[
        ("aim lock constructor", 0x170a90),
        ("aim lock set target", 0x170dc0),
        ("aim lock apply limit", 0x170ef0),
        ("model instance builder", 0x179b00),
        ("node find", 0x1562a0),
    ];

    #[test]
    fn the_catalog_resolves_on_every_build_in_bin() {
        assert_eq!(RVAS.map(|(build, ..)| build), BUILDS);
        assert_eq!(
            REFERENCE_RVAS
                .iter()
                .chain(WORLD2_RVAS)
                .map(|(name, _)| *name)
                .collect::<Vec<_>>(),
            CATALOG.iter().map(|s| s.name).collect::<Vec<_>>()
        );
        for (build, redraw, widget_move) in RVAS {
            let images: Vec<_> = [c"game.dll", c"logic.dll", c"world2.dll"]
                .into_iter()
                .filter_map(|module| {
                    let mapped = reference(build, module.to_str().unwrap())?;
                    Some((module, mapped))
                })
                .collect();
            for symbol in CATALOG {
                let Some((_, mapped)) = images.iter().find(|(m, _)| *m == symbol.module) else {
                    continue;
                };
                let found = find(symbol, &Image::mapped(mapped));
                assert!(found.is_ok(), "{build} {}: {found:?}", symbol.name);
                let pinned = match symbol.module == c"world2.dll" {
                    false if build == RVAS[0].0 => Some(REFERENCE_RVAS),
                    true if build == WORLD2_BUILD => Some(WORLD2_RVAS),
                    _ => None,
                };
                if let Some(pinned) = pinned {
                    let rva = pinned.iter().find(|(n, _)| *n == symbol.name);
                    assert_eq!(found.ok(), rva.map(|(_, rva)| *rva), "{}", symbol.name);
                }
                match symbol.name {
                    "ammo menu redraw" => assert_eq!(found, Ok(redraw), "{build}"),
                    "widget move" => assert_eq!(found, Ok(widget_move), "{build}"),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn the_catalog_is_consistent() {
        for (i, symbol) in CATALOG.iter().enumerate() {
            let hook = symbol.uses & bit(SYMBOL_USE_ENTRY_HOOK) != 0;
            assert_eq!(hook, symbol.span > 0, "{}", symbol.name);
            assert!(
                symbol.span as usize <= symbol.expected.len(),
                "{}",
                symbol.name
            );
            assert!(
                symbol.export.is_some() || !symbol.signature.is_empty(),
                "{}",
                symbol.name
            );
            assert!(
                symbol.signature.is_empty()
                    || defiance_core::pattern::parse(symbol.signature).is_ok(),
                "{}",
                symbol.name
            );
            assert!(
                symbol
                    .export
                    .is_none_or(|name| !name.is_empty() && !name.contains(['"', '|'])),
                "{}",
                symbol.name
            );
            assert!(
                !symbol.doc.is_empty() && !symbol.doc.contains(['\n', '"', '|']),
                "{}",
                symbol.name
            );
            assert!(CATALOG[..i].iter().all(|s| s.name != symbol.name));
            if symbol.uses & bit(SYMBOL_USE_CALL_SITE) != 0 {
                assert_eq!(symbol.expected.first(), Some(&0xe8), "{}", symbol.name);
            }
        }
    }

    /// A catalog with a call site, which no shipped entry is yet.
    const SYNTHETIC: &[Symbol] = &[
        Symbol {
            name: "entry",
            doc: "",
            tier: Tier::Stable,
            module: c"game.dll",
            abi: 2,
            uses: bit(SYMBOL_USE_CALL) | bit(SYMBOL_USE_ENTRY_HOOK),
            export: None,
            signature: "5548 89e5 ????",
            expected: &[0x55, 0x48, 0x89, 0xe5],
            span: 4,
        },
        Symbol {
            name: "call site",
            doc: "",
            tier: Tier::Experimental,
            module: c"game.dll",
            abi: 1,
            uses: bit(SYMBOL_USE_CALL_SITE),
            export: None,
            signature: "e8???????? 90 c3",
            expected: &[0xe8],
            span: 0,
        },
    ];

    #[test]
    fn requests_are_checked_against_the_entry() {
        assert_eq!(check(SYNTHETIC, "entry", 2, SYMBOL_USE_ENTRY_HOOK), Ok(0));
        assert_eq!(check(SYNTHETIC, "entry", 2, SYMBOL_USE_ADDRESS), Ok(0));
        assert_eq!(
            check(SYNTHETIC, "call site", 1, SYMBOL_USE_CALL_SITE),
            Ok(1)
        );
        assert_eq!(
            check(SYNTHETIC, "missing", 1, SYMBOL_USE_CALL),
            Err(SYMBOL_UNKNOWN_NAME)
        );
        assert_eq!(
            check(SYNTHETIC, "entry", 1, SYMBOL_USE_CALL),
            Err(SYMBOL_ABI_MISMATCH)
        );
        // Entry versus call site, either way round.
        assert_eq!(
            check(SYNTHETIC, "call site", 1, SYMBOL_USE_ENTRY_HOOK),
            Err(SYMBOL_MISUSE)
        );
        assert_eq!(
            check(SYNTHETIC, "call site", 1, SYMBOL_USE_CALL),
            Err(SYMBOL_MISUSE)
        );
        assert_eq!(
            check(SYNTHETIC, "entry", 2, SYMBOL_USE_CALL_SITE),
            Err(SYMBOL_MISUSE)
        );
        assert_eq!(check(SYNTHETIC, "entry", 2, 9), Err(SYMBOL_INVALID));
        // The shipped widget move allows no entry hook.
        assert_eq!(
            check(CATALOG, "widget move", 1, SYMBOL_USE_ENTRY_HOOK),
            Err(SYMBOL_MISUSE)
        );
    }

    #[test]
    fn missing_ambiguous_and_altered_sites_are_refused() {
        let entry = &SYNTHETIC[0];
        let at = |image: &[u8]| {
            find(
                entry,
                &Image {
                    image,
                    base: 0x1000,
                },
            )
        };
        let one = [0xcc, 0x55, 0x48, 0x89, 0xe5, 1, 2, 0xcc];
        assert_eq!(at(&one), Ok(1));
        assert_eq!(at(&[0xcc; 8]), Err(SYMBOL_UNAVAILABLE));
        let two = [one, one].concat();
        assert_eq!(at(&two), Err(SYMBOL_AMBIGUOUS));
        // The signature still matches, but a byte it wildcards is not the
        // expected one.
        let call = Symbol {
            expected: &[0xe8, 1],
            ..SYNTHETIC[1]
        };
        let site = [0xe8, 2, 0, 0, 0, 0x90, 0xc3];
        let image = Image {
            image: &site,
            base: 0,
        };
        assert_eq!(find(&call, &image), Err(SYMBOL_UNAVAILABLE));
        assert_eq!(find(&SYNTHETIC[1], &image), Ok(0));
    }

    /// A PE32+ image of 0x1000 bytes that exports `Aim` at `rva` (none when
    /// `rva` is 0), with `code` at 0x400 and again at 0x600.
    fn exporting(rva: u32, code: &[u8]) -> Vec<u8> {
        let mut image = vec![0u8; 0x1000];
        let put = |image: &mut [u8], at: usize, value: u32| {
            image[at..at + 4].copy_from_slice(&value.to_le_bytes())
        };
        put(&mut image, 0x3c, 0x40);
        image[0x40..0x44].copy_from_slice(b"PE\0\0");
        // The optional header's magic, then its export data directory.
        image[0x58..0x5a].copy_from_slice(&0x20bu16.to_le_bytes());
        put(&mut image, 0x58 + 112, 0x800);
        put(&mut image, 0x58 + 116, 0x100);
        if rva != 0 {
            for (at, value) in [
                (0x814, 1),
                (0x818, 1),
                (0x81c, 0x840),
                (0x820, 0x880),
                (0x824, 0x8c0),
            ] {
                put(&mut image, at, value);
            }
            put(&mut image, 0x840, rva);
            put(&mut image, 0x880, 0x900);
            image[0x900..0x903].copy_from_slice(b"Aim");
        }
        image[0x400..0x400 + code.len()].copy_from_slice(code);
        image[0x600..0x600 + code.len()].copy_from_slice(code);
        image
    }

    #[test]
    fn an_export_is_found_before_the_signature() {
        let code = [0x55, 0x48, 0x89, 0xe5, 1, 2];
        let by_export = Symbol {
            export: Some("Aim"),
            ..SYNTHETIC[0]
        };
        let at = |symbol: &Symbol, bytes: &[u8]| {
            find(
                symbol,
                &Image {
                    image: bytes,
                    base: 0,
                },
            )
        };
        // The signature alone matches twice; the export names one of them.
        assert_eq!(
            at(&SYNTHETIC[0], &exporting(0x600, &code)),
            Err(SYMBOL_AMBIGUOUS)
        );
        assert_eq!(at(&by_export, &exporting(0x600, &code)), Ok(0x600));
        // Exported over other bytes: refused, not searched for by signature.
        assert_eq!(
            at(&by_export, &exporting(0x500, &code)),
            Err(SYMBOL_UNAVAILABLE)
        );
        // Not exported: the signature decides.
        let mut once = exporting(0, &code);
        once[0x600] = 0xcc;
        assert_eq!(at(&by_export, &once), Ok(0x400));
        assert_eq!(at(&by_export, &exporting(0, &code)), Err(SYMBOL_AMBIGUOUS));
        // An export-only entry has nothing to fall back on.
        let only = Symbol {
            signature: "",
            ..by_export
        };
        assert_eq!(at(&only, &exporting(0x400, &code)), Ok(0x400));
        assert_eq!(at(&only, &once), Err(SYMBOL_UNAVAILABLE));
    }

    #[test]
    fn a_changed_redraw_prologue_is_refused() {
        let Some(mapped) = reference(RVAS[0].0, "game.dll") else {
            return;
        };
        for at in [0, 10, 16] {
            let mut changed = mapped.image.clone();
            changed[RVAS[0].1 + at] ^= 8;
            let image = Image {
                image: &changed,
                base: mapped.base,
            };
            assert_eq!(find(&CATALOG[0], &image), Err(SYMBOL_UNAVAILABLE), "{at}");
        }
    }

    /// The release decrements the count inside the object but leaves the
    /// holder alone, as its description tells callers: the function keeps
    /// the holder in `rbx`, and no `mov [rbx], ...` follows.
    #[test]
    fn the_strong_reference_release_leaves_its_holder() {
        let symbol = CATALOG
            .iter()
            .find(|s| s.name == "strong reference release")
            .unwrap();
        assert!(symbol.doc.contains("holder keeps its pointer"));
        for (build, ..) in RVAS {
            let Some(mapped) = reference(build, "logic.dll") else {
                continue;
            };
            let image = Image::mapped(&mapped);
            let rva = find(symbol, &image).unwrap();
            let function = image.function_of(rva).unwrap();
            let body = &mapped.image[function.begin..function.end];
            assert!(
                body.starts_with(&[0x40, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b, 0xd9]),
                "{build}"
            );
            let decrement = [0x83, 0x41, 0x08, 0xff];
            assert!(
                body.windows(4).any(|w| w == decrement),
                "{build}: no decrement"
            );
            let store = body
                .windows(3)
                .any(|w| w[0] == 0x48 && matches!(w[1], 0x89 | 0xc7) && w[2] & 0xc7 == 0x03);
            assert!(!store, "{build}: writes through the holder");
        }
    }

    #[test]
    fn a_resolved_symbol_reports_its_build() {
        let known = fill(&CATALOG[0], 0x1000, 0x20, Some(c"gog/2025-12-23"));
        assert_eq!(
            (known.address, known.span, known.flags),
            (0x1020, 20, SYMBOL_KNOWN_BUILD)
        );
        assert_eq!(unsafe { CStr::from_ptr(known.build) }, c"gog/2025-12-23");
        // On an unknown build the address is still given, without the claim.
        let unknown = fill(&CATALOG[1], 0x1000, 0x20, None);
        assert_eq!((unknown.span, unknown.flags), (0, 0));
        assert!(unknown.build.is_null());
    }

    #[test]
    fn invalid_arguments_are_refused() {
        let mut out = core::mem::MaybeUninit::<GameSymbolV1>::uninit();
        unsafe {
            assert_eq!(
                resolve(core::ptr::null(), 1, 0, out.as_mut_ptr()),
                SYMBOL_INVALID
            );
            assert_eq!(
                resolve(c"widget move".as_ptr(), 1, 0, core::ptr::null_mut()),
                SYMBOL_INVALID
            );
            assert_eq!(
                resolve(c"nothing".as_ptr(), 1, 0, out.as_mut_ptr()),
                SYMBOL_UNKNOWN_NAME
            );
        }
    }
}
