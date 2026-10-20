//! Vehicle braking: vehicles keep their speed until closer to their
//! destination. The plugin hooks the game's vehicle arrival callback, lets it
//! run, then scales the speed it asked for. ../README.md walks through it.
//!
//! Suggested reading order: [`init`], then [`sites::update`] (where the
//! callback is), then [`detour::arrival_update`] (what the hook does), then
//! [`defiance_patch_contract_v1`] (what the loader checks before writing).
use core::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};

use defiance_plugin::defiance_api::{
    self, Api, PatchContractV1, Plugin, ABI_VERSION, LOG_ERROR, LOG_INFO, LOG_WARN,
    PATCH_KIND_ENTRY,
};
use defiance_plugin::{contract, services, startup::Features};

mod detour;
mod sites;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
compile_error!("Build this example for x86_64-pc-windows-msvc.");

/// The manifest's `id`; the loader checks the descriptor's name against it.
const ID: &str = "example.vehicle-braking.rust";

/// The contract `init` recorded, or null when it has not decided one. The
/// export returns this instead of searching again: the bytes it would read may
/// already have changed, and `init` has done that work.
static CONTRACT: AtomicPtr<PatchContractV1> = AtomicPtr::new(core::ptr::null_mut());

/// Records the plan the export declares. `contract::build` keeps its storage
/// for the DLL's lifetime, as the loader borrows it.
unsafe fn record(api: &Api, patches: Vec<contract::Patch>) {
    let built = contract::build(api, patches);
    CONTRACT.store(built.cast_mut(), Ordering::Release);
}

/// Why the plugin installs nothing.
enum Refusal {
    /// This game build has no callback the plugin recognizes. That is not an
    /// error: the plugin stays loaded, writes nothing and says so.
    UnsupportedBuild(String),
    /// The setting or the host is wrong; init fails and the loader reports it.
    Failed(String),
}

unsafe fn log(api: &Api, level: u32, text: &str) {
    if let Ok(text) = std::ffi::CString::new(text) {
        (api.log)(level, text.as_ptr());
    }
}

/// The `braking_window_percent` setting, 50 to 100. The loader supplies the
/// manifest's default when the player has not changed it; the manifest's
/// `int` type does not enforce this plugin's range, so it is checked here.
unsafe fn percent(api: &Api) -> Result<i64, Refusal> {
    let percent = defiance_plugin::integer(api, ID, "braking_window_percent")
        .map_err(|error| Refusal::Failed(format!("braking_window_percent: {error}")))?;
    if !(50..=100).contains(&percent) {
        return Err(Refusal::Failed(
            "braking_window_percent must be an integer from 50 to 100".into(),
        ));
    }
    Ok(percent)
}

/// The callback's rva in the running logic.dll, through Core's sites service.
/// `init` calls it once and records the result for the contract export. It
/// reads the loaded game and changes nothing.
unsafe fn resolve() -> Result<usize, Refusal> {
    // Needs "defiance.core" in the manifest's depends and
    // `service_handshake!` below.
    let sites = services::sites()
        .ok_or_else(|| Refusal::Failed("Core's sites service is unavailable".into()))?;
    sites::update(sites).map_err(Refusal::UnsupportedBuild)
}

/// Stages the hook, or says why it does not. `Ok(None)` is the stock setting.
unsafe fn install(api: &Api) -> Result<Option<i64>, Refusal> {
    let percent = percent(api)?;
    if percent == 100 {
        record(api, vec![]);
        return Ok(None);
    }
    let rva = match resolve() {
        Ok(rva) => rva,
        Err(refusal @ Refusal::UnsupportedBuild(_)) => {
            record(api, vec![]);
            return Err(refusal);
        }
        Err(refusal) => return Err(refusal),
    };
    // Record the plan before staging it, so the contract describes the
    // request the loader is about to check.
    record(
        api,
        vec![contract::Patch {
            module: c"logic.dll",
            rva,
            kind: PATCH_KIND_ENTRY,
            before: sites::ENTRY_BEFORE.to_vec(),
            // The loader builds the jump; an entry hook names no new bytes.
            after: None,
        }],
    );
    let base = (api.module_base)(c"logic.dll".as_ptr()).cast::<u8>();
    detour::MULTIPLIER.store((100.0 / percent as f32).to_bits(), Ordering::Relaxed);
    // The loader owns installation and rollback: it writes the hook only once
    // every plugin's init and contract agree, and publishes the trampoline
    // into ORIGINAL before the hook goes live.
    if (api.hook_exact)(
        base.add(rva).cast(),
        detour::arrival_update as *mut c_void,
        sites::ENTRY_BEFORE.len(),
        detour::ORIGINAL.as_ptr(),
    ) != 0
    {
        return Err(Refusal::Failed("hook refused; loader owns rollback".into()));
    }
    Ok(Some(percent))
}

/// Returns zero to accept initialization; anything else fails the plugin and
/// the loader rolls back what it asked for. The loader skips the plugin
/// entirely when its `enabled` setting is false.
unsafe extern "C" fn init(api: *const Api) -> i32 {
    // Each init decides afresh; until it does, the export reports no plan.
    CONTRACT.store(core::ptr::null_mut(), Ordering::Release);
    let Some(api) = api.as_ref() else {
        return 1;
    };
    if api.abi_version != ABI_VERSION || api.reserved != 0 {
        return 1;
    }
    let mut features = Features::new("vehicle braking");
    match install(api) {
        Ok(Some(percent)) => {
            log(
                api,
                LOG_INFO,
                &format!("vehicle braking: installed ({percent}% braking window)"),
            );
            features.record("braking window", true);
        }
        Ok(None) => {
            log(
                api,
                LOG_INFO,
                "vehicle braking: stock braking; no hook installed",
            );
            features.record("braking window", false);
        }
        Err(Refusal::UnsupportedBuild(reason)) => {
            log(
                api,
                LOG_WARN,
                &format!("vehicle braking: not a supported build ({reason}); no writes made"),
            );
            features.record("braking window", Err::<(), _>(reason));
        }
        Err(Refusal::Failed(error)) => {
            log(api, LOG_ERROR, &format!("vehicle braking: {error}"));
            return 1;
        }
    }
    // One line naming what is active, for bug reports.
    features.log(api);
    0
}

/// Declares the write `init` staged, so the loader can check the request
/// against the bytes it expects before touching game memory: the entry hook's
/// site and its original bytes. The stock setting and an unsupported build
/// stage nothing, so they declare nothing; null, before `init` or after it
/// failed, tells the loader the plugin cannot say.
///
/// # Safety
/// `api` must be null or the loader's API table; the export does not read it.
#[no_mangle]
pub unsafe extern "C" fn defiance_patch_contract_v1(_api: *const Api) -> *const PatchContractV1 {
    CONTRACT.load(Ordering::Acquire)
}

/// The fixed C export the loader discovers; the descriptor outlives every call.
#[no_mangle]
pub extern "C" fn defiance_plugin() -> *const Plugin {
    defiance_api::leak(Plugin {
        abi_version: ABI_VERSION,
        name: c"example.vehicle-braking.rust".as_ptr(),
        version: concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
        init,
        // No threads or resources of its own: the loader owns the hook.
        stop: None,
    })
}

// Reports a panic in this DLL to the loader's crash log.
defiance_plugin::crash_handshake!();
// Receives the loader's service table, which `services::sites` queries.
defiance_plugin::service_handshake!();
