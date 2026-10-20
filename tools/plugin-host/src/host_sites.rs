//! Core's `sites` v1 to v4 services, offered to every plugin the host runs.
//!
//! The lookups are Core's own (`plugins/core/src/sites_service.rs`, included
//! by path into the binary as `sites_service`), run over the host's relocated
//! stock images. Each table entry here forwards to Core's and, while `init`
//! runs, records the call as a site in the report: resolved, refused (no match,
//! or a module the folder lacks), ambiguous or invalid, or for a cast that
//! answers no, "not a", which is a result rather than an error. The verdict
//! lets a refused lookup pass when the plugin refused that part cleanly
//! (`Run::unclean_refusal`).
use crate::sites_service::{API, API_V2, API_V3, API_V4};
use core::ffi::{c_char, c_void};
use defiance_api::{
    Api, SiteAlternativeV1, SitesV1, SitesV2, SitesV3, SitesV4, SYMBOL_AMBIGUOUS, SYMBOL_INVALID,
    SYMBOL_OK, SYMBOL_UNAVAILABLE, SYMBOL_UNKNOWN_NAME,
};
use std::sync::atomic::Ordering;

/// The owner the services registry files the host's tables under; plugins
/// are owners 1000 and up.
const OWNER: usize = 1;

/// Hands Core's service the host's module lookups, then registers "sites" v1 to
/// v4 as `defiance.core`, active for every plugin that depends on it.
pub(crate) fn serve(api: &Api) {
    let mut quiet = *api;
    quiet.module_base = stock_module_base;
    crate::sites_service::install(&quiet);
    defiance_loader::test_host::begin_services(OWNER, "defiance.core", Vec::new());
    let register = defiance_loader::test_host::service_api().register;
    let v1 = unsafe {
        register(
            c"sites".as_ptr(),
            1,
            (&TABLE_V1 as *const SitesV1).cast::<c_void>(),
            size_of::<SitesV1>(),
        )
    };
    let v2 = unsafe {
        register(
            c"sites".as_ptr(),
            2,
            (&TABLE_V2 as *const SitesV2).cast::<c_void>(),
            size_of::<SitesV2>(),
        )
    };
    let v3 = unsafe {
        register(
            c"sites".as_ptr(),
            3,
            (&TABLE_V3 as *const SitesV3).cast::<c_void>(),
            size_of::<SitesV3>(),
        )
    };
    let v4 = unsafe {
        register(
            c"sites".as_ptr(),
            4,
            (&TABLE_V4 as *const SitesV4).cast::<c_void>(),
            size_of::<SitesV4>(),
        )
    };
    assert_eq!(
        (v1, v2, v3, v4),
        (0, 0, 0, 0),
        "registering the sites service"
    );
    defiance_loader::test_host::finish_services(OWNER, true);
}

/// `module_base` without the refused site the plugin-facing one records:
/// the service records its own call instead.
unsafe extern "C" fn stock_module_base(name: *const c_char) -> *mut c_void {
    crate::mapped(&crate::text(name)).map_or(std::ptr::null_mut(), |m| m.base as *mut c_void)
}

/// Records one service call as `sites.<call>` in the report, while `init`
/// runs. `rva` is the place the call resolved or examined.
fn record(call: &str, module: *const c_char, rva: Option<usize>, detail: String, status: u32) {
    if !crate::RECORDING.load(Ordering::SeqCst) {
        return;
    }
    let name = crate::text(module);
    let label = crate::mapped(&name).map_or(name.clone(), |m| m.name.to_string());
    let (detail, status) = match status {
        SYMBOL_OK => (detail, "resolved"),
        SYMBOL_AMBIGUOUS => (detail, "ambiguous"),
        SYMBOL_INVALID => (detail, "invalid"),
        SYMBOL_UNAVAILABLE if call == "cast" => (detail, "not a"),
        SYMBOL_UNKNOWN_NAME => (crate::absent_detail(&name), "refused"),
        _ => (detail, "refused"),
    };
    let rva = rva.filter(|_| status == "resolved");
    crate::with_run(|run| run.site((format!("sites.{call}"), label, rva, detail, status)));
}

/// `*out` when the call succeeded and `out` is not null.
unsafe fn output(status: u32, out: *const usize) -> Option<usize> {
    (status == SYMBOL_OK && !out.is_null()).then(|| unsafe { out.read() })
}

unsafe extern "C" fn find(
    module: *const c_char,
    alternatives: *const SiteAlternativeV1,
    count: usize,
    out_rva: *mut usize,
    out_index: *mut usize,
) -> u32 {
    // Core leaves `out_index` optional; the report names the alternative.
    let mut index = usize::MAX;
    let status = unsafe { (API.find)(module, alternatives, count, out_rva, &mut index) };
    if status == SYMBOL_OK && !out_index.is_null() {
        unsafe { out_index.write(index) };
    }
    let mut patterns = Vec::new();
    if !alternatives.is_null() {
        for a in unsafe { core::slice::from_raw_parts(alternatives, count) } {
            patterns.push(format!("{} +{:#x}", crate::text(a.pattern), a.offset));
        }
    }
    let mut detail = patterns.join(" | ");
    if status == SYMBOL_OK && count > 1 {
        detail.push_str(&format!(" (alternative {index})"));
    }
    record(
        "find",
        module,
        unsafe { output(status, out_rva) },
        detail,
        status,
    );
    status
}

unsafe extern "C" fn call_target(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32 {
    let status = unsafe { (API.call_target)(module, rva, out_rva) };
    let target = unsafe { output(status, out_rva) };
    record(
        "call_target",
        module,
        target,
        format!("call at {rva:#x}"),
        status,
    );
    status
}

unsafe extern "C" fn branch_target(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32 {
    let status = unsafe { (API.branch_target)(module, rva, out_rva) };
    let target = unsafe { output(status, out_rva) };
    record(
        "branch_target",
        module,
        target,
        format!("branch at {rva:#x}"),
        status,
    );
    status
}

unsafe extern "C" fn rip_target(
    module: *const c_char,
    field: usize,
    next: usize,
    out_rva: *mut usize,
) -> u32 {
    let status = unsafe { (API.rip_target)(module, field, next, out_rva) };
    let target = unsafe { output(status, out_rva) };
    let detail = format!("operand at {field:#x}, next {next:#x}");
    record("rip_target", module, target, detail, status);
    status
}

unsafe extern "C" fn expect(
    module: *const c_char,
    rva: usize,
    bytes: *const u8,
    len: usize,
) -> u32 {
    let status = unsafe { (API.expect)(module, rva, bytes, len) };
    record(
        "expect",
        module,
        Some(rva),
        format!("{len} bytes at {rva:#x}"),
        status,
    );
    status
}

unsafe extern "C" fn primary_vtable(
    module: *const c_char,
    class: *const c_char,
    out_rva: *mut usize,
    out_count: *mut usize,
) -> u32 {
    let status = unsafe { (API.primary_vtable)(module, class, out_rva, out_count) };
    let mut detail = crate::text(class);
    if let Some(count) = unsafe { output(status, out_count) } {
        detail.push_str(&format!(", {count} slots"));
    }
    let table = unsafe { output(status, out_rva) };
    record("primary_vtable", module, table, detail, status);
    status
}

unsafe extern "C" fn vtable_method(
    module: *const c_char,
    class: *const c_char,
    slot: usize,
    out_rva: *mut usize,
) -> u32 {
    let status = unsafe { (API.vtable_method)(module, class, slot, out_rva) };
    let method = unsafe { output(status, out_rva) };
    let detail = format!("{} slot {slot}", crate::text(class));
    record("vtable_method", module, method, detail, status);
    status
}

unsafe extern "C" fn read(module: *const c_char, rva: usize, out: *mut u8, len: usize) -> u32 {
    let status = unsafe { (API.read)(module, rva, out, len) };
    record(
        "read",
        module,
        Some(rva),
        format!("{len} bytes at {rva:#x}"),
        status,
    );
    status
}

unsafe extern "C" fn function_of(
    module: *const c_char,
    rva: usize,
    out_begin: *mut usize,
    out_end: *mut usize,
    out_entry: *mut usize,
) -> u32 {
    let status = unsafe { (API_V2.function_of)(module, rva, out_begin, out_end, out_entry) };
    let begin = unsafe { output(status, out_begin) };
    let mut detail = format!("around {rva:#x}");
    if let (Some(b), Some(e)) = (begin, unsafe { output(status, out_end) }) {
        detail = format!("{b:#x}..{e:#x} around {rva:#x}");
    }
    record("function_of", module, begin, detail, status);
    status
}

unsafe extern "C" fn calls(
    module: *const c_char,
    target: usize,
    begin: usize,
    end: usize,
    out_rvas: *mut usize,
    capacity: usize,
    out_count: *mut usize,
) -> u32 {
    let status =
        unsafe { (API_V2.calls)(module, target, begin, end, out_rvas, capacity, out_count) };
    let mut detail = format!("to {target:#x} in {begin:#x}..{end:#x}");
    if let Some(count) = unsafe { output(status, out_count) } {
        detail.push_str(&format!(", {count} found"));
    }
    record("calls", module, Some(target), detail, status);
    status
}

unsafe extern "C" fn first_call(
    module: *const c_char,
    begin: usize,
    end: usize,
    pattern: *const c_char,
    out_call: *mut usize,
    out_target: *mut usize,
) -> u32 {
    let status = unsafe { (API_V2.first_call)(module, begin, end, pattern, out_call, out_target) };
    let call = unsafe { output(status, out_call) };
    let detail = format!("{} in {begin:#x}..{end:#x}", crate::text(pattern));
    record("first_call", module, call, detail, status);
    status
}

unsafe extern "C" fn find_export(
    module: *const c_char,
    name: *const c_char,
    out_rva: *mut usize,
) -> u32 {
    let status = unsafe { (API_V3.find_export)(module, name, out_rva) };
    let rva = unsafe { output(status, out_rva) };
    let detail = format!("export {}", crate::text(name));
    record("find_export", module, rva, detail, status);
    status
}

unsafe extern "C" fn type_descriptor(
    module: *const c_char,
    class: *const c_char,
    out_rva: *mut usize,
) -> u32 {
    let status = unsafe { (API_V4.type_descriptor)(module, class, out_rva) };
    let rva = unsafe { output(status, out_rva) };
    record("type_descriptor", module, rva, crate::text(class), status);
    status
}

/// Records a cast under "live object", since it names no module, with the
/// subobject's offset into the object rather than either address.
unsafe extern "C" fn cast(
    object: *const c_void,
    class: *const c_char,
    out_object: *mut *mut c_void,
) -> u32 {
    let status = unsafe { (API_V4.cast)(object, class, out_object) };
    let mut detail = crate::text(class);
    if status == SYMBOL_OK && !out_object.is_null() {
        let offset = unsafe { out_object.read() } as usize - object as usize;
        detail.push_str(&format!(" at +{offset:#x}"));
    }
    record("cast", c"live object".as_ptr(), None, detail, status);
    status
}

static TABLE_V1: SitesV1 = SitesV1 {
    find,
    call_target,
    branch_target,
    rip_target,
    expect,
    primary_vtable,
    vtable_method,
    read,
};

static TABLE_V2: SitesV2 = SitesV2 {
    find,
    call_target,
    branch_target,
    rip_target,
    expect,
    primary_vtable,
    vtable_method,
    read,
    function_of,
    calls,
    first_call,
};

static TABLE_V3: SitesV3 = SitesV3 {
    find,
    call_target,
    branch_target,
    rip_target,
    expect,
    primary_vtable,
    vtable_method,
    read,
    function_of,
    calls,
    first_call,
    find_export,
};

static TABLE_V4: SitesV4 = SitesV4 {
    find,
    call_target,
    branch_target,
    rip_target,
    expect,
    primary_vtable,
    vtable_method,
    read,
    function_of,
    calls,
    first_call,
    find_export,
    type_descriptor,
    cast,
};
