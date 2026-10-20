//! {{name}}: a DefianceLoader plugin. `init` runs once the game's modules are
//! loaded; replace `example_feature` with your plugin's features. The README
//! says how to build, install and test it.
use defiance_plugin::defiance_api::{
    self, Api, Plugin, ABI_VERSION, LOG_ERROR, LOG_WARN, SYMBOL_AMBIGUOUS, SYMBOL_OK,
    SYMBOL_UNAVAILABLE, SYMBOL_UNKNOWN_NAME,
};
use defiance_plugin::services;
use defiance_plugin::startup::Features;
use std::ffi::CStr;

#[cfg(not(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc")))]
compile_error!("Build this plugin for x86_64-pc-windows-msvc.");

/// The manifest's `id`; the loader checks the descriptor's name against it.
const ID: &str = "{{id}}";
/// The module whose stock code holds the example site.
const MODULE: &CStr = c"logic.dll";
/// An RTTI class whose vtable this template resolves, to show a lookup that
/// holds across game updates. Replace it with the sites your plugin patches.
const EXAMPLE_CLASS: &CStr = c".?AVSquadAiFacet@Leonardo@@";

unsafe fn log(api: &Api, level: u32, text: &str) {
    if let Ok(text) = std::ffi::CString::new(text) {
        (api.log)(level, text.as_ptr());
    }
}

/// Turns a sites-service status into the refusal reason for `what`.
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

/// Installs the example feature, or says why this game build cannot have it.
unsafe fn example_feature() -> Result<(), String> {
    // Core's sites service finds native code by signature (find) and by RTTI
    // (primary_vtable, vtable_method) in the running game, and refuses a site
    // that no longer matches. It needs "defiance.core" in the manifest's
    // depends and `service_handshake!` below. The SDK's
    // examples/vehicle-braking has a complete hook.
    let sites = services::sites().ok_or("Core's sites service is unavailable")?;
    let mut rva = 0;
    let status = (sites.primary_vtable)(
        MODULE.as_ptr(),
        EXAMPLE_CLASS.as_ptr(),
        &mut rva,
        std::ptr::null_mut(),
    );
    check("SquadAiFacet's vtable", status)
}

/// Returns zero to accept initialization; anything else fails the plugin and
/// the loader rolls back what it asked for. The loader skips the plugin
/// entirely when its `enabled` setting is false.
unsafe extern "C" fn init(api: *const Api) -> i32 {
    let Some(api) = api.as_ref() else {
        return 1;
    };
    if api.abi_version != ABI_VERSION || api.reserved != 0 {
        return 1;
    }
    // One setting per feature: a player turns off the one that misbehaves.
    let wanted = match defiance_plugin::boolean(api, ID, "example_feature") {
        Ok(wanted) => wanted,
        Err(error) => {
            log(api, LOG_ERROR, &format!("{{name}}: {error}"));
            return 1;
        }
    };
    let mut features = Features::new("{{name}}");
    if wanted {
        // A feature whose site does not resolve refuses alone; the rest of
        // the plugin still runs, and the startup line gives the reason.
        let result = example_feature();
        if result.is_err() {
            log(api, LOG_WARN, "{{name}}: example feature refused");
        }
        features.record("example feature", result);
    } else {
        features.record("example feature", false);
    }
    // One line naming what is active, for bug reports.
    features.log(api);
    0
}

/// The fixed C export the loader discovers; the descriptor outlives every call.
#[no_mangle]
pub extern "C" fn defiance_plugin() -> *const Plugin {
    defiance_api::leak(Plugin {
        abi_version: ABI_VERSION,
        name: c"{{id}}".as_ptr(),
        version: concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
        init,
        stop: None,
    })
}

// Reports a panic in this DLL to the loader's crash log.
defiance_plugin::crash_handshake!();

// Receives the loader's service table, which `services::sites` queries.
defiance_plugin::service_handshake!();
