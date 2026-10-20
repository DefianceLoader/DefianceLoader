//! Where the vehicle arrival callback lives in the running logic.dll, found
//! through Core's sites service the same way on every game build instead of
//! looked up in a table of addresses.
//!
//! The callback is slot 48 of the `BaseTechChassisFacet` vtable, which
//! `CarChassisFacet` and `TankChassisFacet` inherit unchanged; RTTI names the
//! class, so the lookup survives the code moving. [`ARRIVAL_PATTERN`] then
//! checks the whole callback body, with only its two helper calls and one
//! constant wildcarded, so every field offset the detour reads or writes is
//! fixed: a build that changed the algorithm or the layout does not match, and
//! the plugin refuses instead of hooking the wrong code. Core does the
//! searching, so a fix to its resolver reaches this plugin without a rebuild.
use core::ffi::CStr;

use defiance_plugin::defiance_api::{
    SiteAlternativeV1, SitesV1, SYMBOL_AMBIGUOUS, SYMBOL_OK, SYMBOL_UNAVAILABLE,
    SYMBOL_UNKNOWN_NAME,
};

/// The callback's first three instructions (5 + 1 + 4 bytes). The hook
/// relocates them, and the patch contract declares them.
pub(crate) const ENTRY_BEFORE: &[u8] =
    &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x57, 0x48, 0x83, 0xec, 0x20];

const MODULE: &CStr = c"logic.dll";
const CHASSIS: &CStr = c".?AVBaseTechChassisFacet@Leonardo@@";
const SHARING: [&CStr; 2] = [
    c".?AVCarChassisFacet@Leonardo@@",
    c".?AVTankChassisFacet@Leonardo@@",
];
const SLOT: usize = 48;

/// The whole callback. `??` bytes are relative call, branch and constant
/// displacements, which change whenever the surrounding code moves.
const ARRIVAL_PATTERN: &CStr = c"48895c2410574883ec20488bf9488bda8b892003000083e901743d83f9020f85????????488b07488bcfff5058f30f1183d00100008b87540300008987640400008b8758030000898768040000488b5c24384883c4205fc3f6824402000001488bcb4889742430488db200020000488bd67407e8????????eb05e8????????488b07488bcfff505848638bc8020000f30f1183d001000085c975050f57d2eb45f68419a702000002744e8d04490f57d24863c8f30f108c8b54020000f30f5c8be8010000f30f10848b5c020000f30f5c83f0010000f30f59c9f30f59c0f30f58c8f30f51d1f30f1083340200000f2fd07706f30f5ed0eb08f30f1015????????f30f1193d4010000f30f5993d0010000f30f1193d00100000f28c2f30f59060f28caf30f1106f30f594e04f30f114e04f30f595608f30f115608488b742430488b5c24384883c4205fc3";

/// `what` and a short reason for a sites status, or `Ok` on `SYMBOL_OK`.
fn check(what: &str, status: u32) -> Result<(), String> {
    let why = match status {
        SYMBOL_OK => return Ok(()),
        SYMBOL_UNKNOWN_NAME => "module not loaded",
        SYMBOL_UNAVAILABLE => "not found",
        SYMBOL_AMBIGUOUS => "ambiguous",
        _ => "invalid request",
    };
    Err(format!("{what}: {why}"))
}

/// The method in [`SLOT`] of `class`'s vtable.
unsafe fn method(sites: &SitesV1, what: &str, class: &CStr) -> Result<usize, String> {
    let mut rva = 0;
    check(
        what,
        (sites.vtable_method)(MODULE.as_ptr(), class.as_ptr(), SLOT, &mut rva),
    )?;
    Ok(rva)
}

/// The rva of the vehicle arrival callback, or why this build is not supported.
/// Each check refuses on its own: the vtable slot, the classes that share it,
/// the body (exactly one match, at that slot), then the bytes the hook moves.
///
/// # Safety
/// `sites` is Core's table, queried during init.
pub(crate) unsafe fn update(sites: &SitesV1) -> Result<usize, String> {
    let rva = method(sites, "BaseTechChassisFacet's vtable", CHASSIS)?;
    for class in SHARING {
        let name = class.to_string_lossy();
        if method(sites, &name, class)? != rva {
            return Err(format!(
                "{name} does not share the vehicle arrival callback"
            ));
        }
    }
    let alternative = SiteAlternativeV1 {
        pattern: ARRIVAL_PATTERN.as_ptr(),
        offset: 0,
    };
    let mut found = 0;
    check(
        "vehicle arrival callback",
        (sites.find)(
            MODULE.as_ptr(),
            &alternative,
            1,
            &mut found,
            core::ptr::null_mut(),
        ),
    )?;
    if found != rva {
        return Err("the vehicle arrival callback differs".into());
    }
    check(
        "the vehicle arrival callback's entry",
        (sites.expect)(
            MODULE.as_ptr(),
            rva,
            ENTRY_BEFORE.as_ptr(),
            ENTRY_BEFORE.len(),
        ),
    )?;
    Ok(rva)
}
