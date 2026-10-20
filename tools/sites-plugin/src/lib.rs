//! A test plugin for `defiance-plugin-host`: it resolves logic.dll sites
//! through Core's `sites` v1 to v4 services, so
//! `tools/test_plugin_host_cli.py` can check that the host serves each and
//! records each call, then redirects one logic.dll vtable slot through
//! `defiance_plugin::vtable` so the host records the write. It is never shipped
//! or run in game.
use core::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicPtr, Ordering};

use defiance_api::{
    Api, Plugin, ServiceApiV1, SiteAlternativeV1, SitesV1, SitesV2, SitesV3, SitesV4, ABI_VERSION,
    LOG_ERROR, SYMBOL_OK,
};

#[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
compile_error!("Build this test plugin for x86_64-pc-windows-msvc.");

const ID: &CStr = c"test.plugin-host.sites";
const VERSION: &CStr = c"0.1.0";
const CORE: &CStr = c"defiance.core";
const SITES: &CStr = c"sites";
const MODULE: &CStr = c"logic.dll";
// The one name every logic.dll in bin/ exports.
const EXPORT: &CStr = c"CreateComponent";
// A class whose primary vtable has a slot 12 in every logic.dll in bin/.
const CLASS: &CStr = c".?AVAiFacet@Leonardo@@";
const SLOT: usize = 12;

// The vehicle-braking arrival callback, as examples/vehicle-braking/rust finds
// it: one match in every logic.dll in bin/.
const ARRIVAL_PATTERN: &CStr = c"48895c2410574883ec20488bf9488bda8b892003000083e901743d83f9020f85????????488b07488bcfff5058f30f1183d00100008b87540300008987640400008b8758030000898768040000488b5c24384883c4205fc3f6824402000001488bcb4889742430488db200020000488bd67407e8????????eb05e8????????488b07488bcfff505848638bc8020000f30f1183d001000085c975050f57d2eb45f68419a702000002744e8d04490f57d24863c8f30f108c8b54020000f30f5c8be8010000f30f10848b5c020000f30f5c83f0010000f30f59c9f30f59c0f30f58c8f30f51d1f30f1083340200000f2fd07706f30f5ed0eb08f30f1015????????f30f1193d4010000f30f5993d0010000f30f1193d00100000f28c2f30f59060f28caf30f1106f30f594e04f30f114e04f30f595608f30f115608488b742430488b5c24384883c4205fc3";
// The entry's first instructions, which `expect` checks.
const ENTRY_BEFORE: &[u8] = &[0x48, 0x89, 0x5c, 0x24, 0x10, 0x57, 0x48, 0x83, 0xec, 0x20];

static SERVICES: AtomicPtr<ServiceApiV1> = AtomicPtr::new(core::ptr::null_mut());

/// Keeps the services table for `init`.
///
/// # Safety
/// api must be null or the loader's process-lifetime services table.
#[no_mangle]
pub unsafe extern "C" fn defiance_plugin_services(api: *const ServiceApiV1) -> i32 {
    match api.as_ref() {
        Some(services) if services.version == 1 => {
            SERVICES.store(api.cast_mut(), Ordering::Release);
            0
        }
        _ => 1,
    }
}

unsafe fn query<T>(version: u32) -> Option<&'static T> {
    let services = SERVICES.load(Ordering::Acquire).as_ref()?;
    let table = (services.query)(CORE.as_ptr(), SITES.as_ptr(), version, size_of::<T>());
    table.cast::<T>().as_ref()
}

unsafe fn find(v1: &SitesV1) -> (u32, usize) {
    let alternative = SiteAlternativeV1 {
        pattern: ARRIVAL_PATTERN.as_ptr(),
        offset: 0,
    };
    let mut rva = 0;
    let status = (v1.find)(
        MODULE.as_ptr(),
        &alternative,
        1,
        &mut rva,
        core::ptr::null_mut(),
    );
    (status, rva)
}

/// Stands in for the redirected method; the host never calls it.
unsafe extern "C" fn detour() {}

/// Checks v4 against an object whose vtable is [`CLASS`]'s, built from the
/// resolved `slot` before it is redirected: [`CLASS`] has a type descriptor,
/// the object casts to itself, and an unknown class and a pointer that is not
/// an object each answer no without faulting.
unsafe fn check_class(
    v4: &SitesV4,
    slot: &defiance_plugin::vtable::Slot,
) -> Result<(), &'static CStr> {
    use defiance_plugin::class::{cast, type_descriptor, CastError};
    type_descriptor(v4, MODULE, CLASS)
        .map_err(|_| c"sites test: AiFacet has no type descriptor")?;
    let object = [slot.address() - SLOT * size_of::<usize>()];
    let at = object.as_ptr().cast::<c_void>();
    if cast::<c_void>(v4, at, CLASS) != Ok(at.cast_mut()) {
        return Err(c"sites test: an AiFacet is not an AiFacet");
    }
    if cast::<c_void>(v4, at, c".?AVNoSuchClass@@") != Err(CastError::NotA) {
        return Err(c"sites test: an AiFacet casts to an unknown class");
    }
    let not_an_object = [1usize];
    if cast::<c_void>(v4, not_an_object.as_ptr().cast(), CLASS) != Err(CastError::NotA) {
        return Err(c"sites test: a non-object casts to AiFacet");
    }
    Ok(())
}

/// Resolves the arrival entry with v1, checks its bytes, and finds its
/// function bounds with v2, finds an export with v3, checks class casts with
/// v4 ([`check_class`]), then redirects [`CLASS`]'s slot [`SLOT`].
unsafe fn resolve(api: &Api) -> Result<(), &'static CStr> {
    let v1 = query::<SitesV1>(1).ok_or(c"sites test: no sites v1 service")?;
    let v2 = query::<SitesV2>(2).ok_or(c"sites test: no sites v2 service")?;
    let v3 = query::<SitesV3>(3).ok_or(c"sites test: no sites v3 service")?;
    let v4 = query::<SitesV4>(4).ok_or(c"sites test: no sites v4 service")?;
    let (status, entry) = find(v1);
    if status != SYMBOL_OK {
        return Err(c"sites test: arrival signature not found");
    }
    let module: *const c_char = MODULE.as_ptr();
    if (v1.expect)(module, entry, ENTRY_BEFORE.as_ptr(), ENTRY_BEFORE.len()) != SYMBOL_OK {
        return Err(c"sites test: arrival entry bytes differ");
    }
    let (mut begin, mut end, mut root) = (0, 0, 0);
    if (v2.function_of)(module, entry, &mut begin, &mut end, &mut root) != SYMBOL_OK
        || begin != entry
    {
        return Err(c"sites test: arrival entry is not a function start");
    }
    let mut export = 0;
    if (v3.find_export)(module, EXPORT.as_ptr(), &mut export) != SYMBOL_OK || export == 0 {
        return Err(c"sites test: CreateComponent is not exported");
    }
    let slot = defiance_plugin::vtable::resolve(api, v1, MODULE, CLASS, SLOT)
        .map_err(|_| c"sites test: AiFacet slot does not resolve")?;
    check_class(v4, &slot)?;
    defiance_plugin::vtable::redirect_all(api, &[(slot, detour as *const c_void)])
        .map_err(|_| c"sites test: AiFacet slot redirect refused")
}

unsafe extern "C" fn init(api: *const Api) -> i32 {
    let Some(api) = api.as_ref() else {
        return 1;
    };
    if api.abi_version != ABI_VERSION || api.reserved != 0 {
        return 1;
    }
    match resolve(api) {
        Ok(()) => 0,
        Err(message) => {
            (api.log)(LOG_ERROR, message.as_ptr());
            1
        }
    }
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
