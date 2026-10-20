//! A plugin's own patch units (`tools/units.py`), compiled in for every build
//! it supports and installed through Core's `patch` service.
//!
//! A plugin's `build.rs` calls `defiance_build_support::embed_units` with its
//! plugin name; the plugin includes the result as its [`Embedded`] slice and
//! calls [`install`] from its init.

use core::ffi::{c_void, CStr};
use defiance_api::{
    Api, NativeReplacementV1, PatchContractV1, PatchUnitV1, ABI_VERSION, LOG_ERROR, LOG_INFO,
};
use std::sync::atomic::{AtomicUsize, Ordering};

/// One unit compiled into a plugin: the build it was resolved for
/// (`reference` or a variant's name, `tools/variants/<build>/units/`), its
/// descriptor and its blob.
pub struct Embedded {
    pub build: &'static str,
    pub name: &'static str,
    pub descriptor: &'static str,
    pub code: &'static [u8],
}

// Core's prepared handle is process-lifetime and records the relocated sites
// accepted by the most recent successful install.
static UNIT_PREPARED: AtomicUsize = AtomicUsize::new(0);

fn log_at(api: &Api, level: u32, message: &str) {
    let text = std::ffi::CString::new(message.replace('\0', "")).unwrap_or_default();
    unsafe { (api.log)(level, text.as_ptr()) };
}

fn log(api: &Api, message: &str) {
    log_at(api, LOG_ERROR, message);
}

/// Install the units of `units` resolved for the build Core recognised:
/// Core prepares them, `cells` fills any named cell the hooks read (given a
/// lookup from cell name to address) before they go live, and Core writes
/// every site under this plugin's ownership. `replacements` and `call_detour`
/// are `PatchV1::install`'s. Returns 0 when everything was written, and then
/// logs the plugin's one startup line naming the installed units.
///
/// # Safety
/// Call only during init, with the `api` the host passed; the replacements'
/// detours must match their functions' ABI and stay for the process's life.
pub unsafe fn install(
    api: *const Api,
    units: &[Embedded],
    cells: impl FnOnce(&dyn Fn(&CStr) -> Option<usize>),
    replacements: &[NativeReplacementV1],
    call_detour: *mut c_void,
) -> i32 {
    let Some(host) = (unsafe { api.as_ref() }) else {
        return 1;
    };
    if host.abi_version != ABI_VERSION || host.reserved != 0 {
        return 1;
    }
    // Build v2 names the build whose units this plugin takes, which on an
    // unrecognized pair may differ from Core's; v1 names Core's.
    let name = match (unsafe { crate::services::build_v2() }, units.first()) {
        (Some(build), Some(unit)) => match std::ffi::CString::new(unit.name) {
            Ok(unit) => unsafe { (build.unit_build)(unit.as_ptr()) },
            Err(_) => return 1,
        },
        _ => unsafe { crate::services::build() }
            .map_or(core::ptr::null(), |build| unsafe { (build.name)() }),
    };
    let Some(patch) = (unsafe { crate::services::patch() }) else {
        log(host, "this plugin needs Core's patch and build services");
        return 1;
    };
    if name.is_null() {
        log(host, "Core names no build whose units apply");
        return 1;
    }
    let build = unsafe { CStr::from_ptr(name) }
        .to_string_lossy()
        .into_owned();
    let chosen: Vec<PatchUnitV1> = units
        .iter()
        .filter(|unit| unit.build == build)
        .map(|unit| PatchUnitV1 {
            descriptor: unit.descriptor.as_ptr(),
            descriptor_len: unit.descriptor.len(),
            code: unit.code.as_ptr(),
            code_len: unit.code.len(),
        })
        .collect();
    if chosen.is_empty() {
        log(
            host,
            &format!("this plugin has no units for the build {build}"),
        );
        return 1;
    }
    let prepared = unsafe { (patch.prepare)(api, chosen.as_ptr(), chosen.len()) };
    if prepared.is_null() {
        return 1;
    }
    cells(&|name: &CStr| {
        let address = unsafe { (patch.cell)(prepared, name.as_ptr()) };
        (address != 0).then_some(address)
    });
    let status = unsafe {
        (patch.install)(
            api,
            prepared,
            replacements.as_ptr(),
            replacements.len(),
            call_detour,
        )
    };
    if status == 0 {
        UNIT_PREPARED.store(prepared as usize, Ordering::Release);
        let names: Vec<&str> = units
            .iter()
            .filter(|unit| unit.build == build)
            .map(|unit| unit.name)
            .collect();
        log_at(
            host,
            LOG_INFO,
            &format!(
                "installed units for the build {build}: {}",
                names.join(", ")
            ),
        );
    }
    status
}

/// Return the expected requests Core accepted for this plugin's prepared
/// units. Core owns relocation, so its prepared handle is the source of truth
/// for each site and original byte span.
///
/// # Safety
/// Call after a successful [`install`] from the managed plugin's init
/// transaction, with the host API passed to init.
pub unsafe fn patch_contract(
    api: *const Api,
    _units: &[Embedded],
    _native_names: &[&str],
    _calls: bool,
) -> *const PatchContractV1 {
    let Some(host) = (unsafe { api.as_ref() }) else {
        return core::ptr::null();
    };
    if host.abi_version != ABI_VERSION || host.reserved != 0 {
        return core::ptr::null();
    }
    let prepared = UNIT_PREPARED.load(Ordering::Acquire) as *mut c_void;
    if prepared.is_null() {
        log(
            host,
            "Core has no successfully installed patch units to describe",
        );
        return core::ptr::null();
    }
    let Some(patch) = (unsafe { crate::services::patch() }) else {
        log(host, "Core's patch service is unavailable");
        return core::ptr::null();
    };
    unsafe { (patch.contract)(api, prepared) }
}

/// Export a unit-derived patch contract from a built-in feature DLL.
#[macro_export]
macro_rules! export_unit_patch_contract {
    ($units:expr, $native_names:expr, $calls:expr $(,)?) => {
        #[no_mangle]
        pub unsafe extern "C" fn defiance_patch_contract_v1(
            api: *const $crate::Api,
        ) -> *const $crate::PatchContractV1 {
            unsafe { $crate::units::patch_contract(api, $units, $native_names, $calls) }
        }
    };
}
