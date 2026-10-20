//! A test plugin for `defiance-plugin-host`: it finds one world2.dll entry by
//! signature, hooks it and declares the hook in its patch contract, so
//! `tools/test_plugin_host_cli.py` can check that the host maps world2.dll.
//! The detour only forwards; it is never shipped or run in game.
use core::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicPtr, Ordering};

use defiance_api::{
    Api, PatchContractEntryV1, PatchContractV1, Plugin, ABI_VERSION, LOG_ERROR, PATCH_KIND_ENTRY,
};

#[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
compile_error!("Build this test plugin for x86_64-pc-windows-msvc.");

const ID: &CStr = c"test.plugin-host.world2";
const VERSION: &CStr = c"0.1.0";
const MODULE: &CStr = c"world2.dll";

// The render-node attach entry, as plugins/moving-actions-render-sync/src/sites.rs
// finds it: one match in every world2.dll in bin/.
const ATTACH_PATTERN: &CStr = c"48895c241848896c2420488954241056574154415641574883ec50";
// Three register saves and two pushes: whole instructions, long enough for
// any jump the loader writes.
const ENTRY_BEFORE: &[u8] = &[
    0x48, 0x89, 0x5c, 0x24, 0x18, 0x48, 0x89, 0x6c, 0x24, 0x20, 0x48, 0x89, 0x54, 0x24, 0x10, 0x56,
    0x57,
];

type Attach = unsafe extern "C" fn(usize, usize, usize, usize) -> usize;

static ORIGINAL: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());

unsafe fn host<'a>(api: *const Api) -> Option<&'a Api> {
    let api = api.as_ref()?;
    (api.abi_version == ABI_VERSION && api.reserved == 0).then_some(api)
}

/// world2.dll's base and the attach entry, or why there is none.
unsafe fn site(api: &Api) -> Result<(*mut c_void, *mut c_void), &'static CStr> {
    let base = (api.module_base)(MODULE.as_ptr());
    if base.is_null() {
        return Err(c"world2 test: world2.dll is not loaded");
    }
    let size = (api.module_size)(base);
    let site = (api.find_pattern)(base, size, ATTACH_PATTERN.as_ptr());
    if site.is_null() {
        return Err(c"world2 test: attach signature missing or ambiguous");
    }
    Ok((base, site))
}

unsafe extern "C" fn attach(a: usize, b: usize, c: usize, d: usize) -> usize {
    let original: Attach = core::mem::transmute(ORIGINAL.load(Ordering::Acquire));
    original(a, b, c, d)
}

unsafe extern "C" fn init(api: *const Api) -> i32 {
    let Some(api) = host(api) else {
        return 1;
    };
    let site = match site(api) {
        Ok((_, site)) => site,
        Err(message) => {
            (api.log)(LOG_ERROR, message.as_ptr());
            return 1;
        }
    };
    if (api.hook_exact)(
        site,
        attach as *mut c_void,
        ENTRY_BEFORE.len(),
        ORIGINAL.as_ptr(),
    ) != 0
    {
        (api.log)(LOG_ERROR, c"world2 test: hook refused".as_ptr());
        return 1;
    }
    0
}

/// Declare the one entry hook init requests.
///
/// # Safety
/// api must be null or a valid loader API table.
#[no_mangle]
pub unsafe extern "C" fn defiance_patch_contract_v1(api: *const Api) -> *const PatchContractV1 {
    let Some(api) = host(api) else {
        return core::ptr::null();
    };
    let (base, site) = match site(api) {
        Ok(found) => found,
        Err(message) => {
            (api.log)(LOG_ERROR, message.as_ptr());
            return core::ptr::null();
        }
    };
    let entry = Box::into_raw(Box::new(PatchContractEntryV1 {
        module: MODULE.as_ptr(),
        rva: site as usize - base as usize,
        kind: PATCH_KIND_ENTRY,
        before: ENTRY_BEFORE.as_ptr(),
        before_len: ENTRY_BEFORE.len(),
        after: core::ptr::null(),
        after_len: 0,
    }));
    Box::into_raw(Box::new(PatchContractV1 {
        version: 1,
        size: core::mem::size_of::<PatchContractV1>() as u32,
        entries: entry,
        count: 1,
    }))
}

#[no_mangle]
pub extern "C" fn defiance_plugin() -> *const Plugin {
    defiance_api::leak(Plugin {
        abi_version: ABI_VERSION,
        name: ID.as_ptr(),
        version: VERSION.as_ptr(),
        init,
        stop: None,
    })
}
