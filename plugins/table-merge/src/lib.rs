//! Per-record merge of mod patch tables into Galileo's data tables.
//!
//! Each enabled mod may ship `<table>.<mod folder>.patch.xml` (or `.txt`)
//! beside the table it changes; when the game loads `<table>`, every mod's
//! patch is merged into it row by row, matched on `sysname`; the rules are
//! in [`merge`].
use core::ffi::c_void;
use defiance_api::{
    Api, PatchContractV1, Plugin, ABI_VERSION, LOG_ERROR, LOG_INFO, LOG_WARN, PATCH_KIND_ENTRY,
};
use defiance_sites::Image;

mod merge;
mod mods;
mod native;
mod sites;
mod zfs;

const ID: &str = "defiance.table-merge";
enum InstallError {
    /// The dispatchers did not resolve: this build is not one the plugin supports.
    UnsupportedBuild(String),
    Failed(String),
}

unsafe fn log(api: &Api, level: u32, text: &str) {
    if let Ok(text) = std::ffi::CString::new(text) {
        (api.log)(level, text.as_ptr());
    }
}

unsafe fn enabled(api: &Api) -> Result<bool, String> {
    defiance_plugin::boolean(api, ID, "enabled").map_err(|error| error.to_string())
}

/// galileo.dll's base and the ANSI and UTF-8 dispatchers in it.
unsafe fn resolve(api: &Api) -> Result<(*mut u8, [sites::Dispatcher; 2]), InstallError> {
    let base = (api.module_base)(c"galileo.dll".as_ptr()).cast::<u8>();
    if base.is_null() {
        return Err(InstallError::UnsupportedBuild(
            "galileo.dll is not loaded".into(),
        ));
    }
    let image = Image::loaded(base, (api.module_size)(base.cast()));
    let rvas = sites::dispatchers(&image).map_err(InstallError::UnsupportedBuild)?;
    Ok((base, rvas))
}

unsafe fn full_file_diff(api: &Api) -> Result<bool, String> {
    defiance_plugin::boolean(api, ID, "full_file_diff").map_err(|error| error.to_string())
}

/// zfs.dll's base and layout, when full copies are diffed. An error leaves
/// the explicit patches working alone.
unsafe fn resolve_zfs(api: &Api) -> Result<Option<(usize, zfs::Layout)>, String> {
    if !full_file_diff(api)? {
        return Ok(None);
    }
    let base = (api.module_base)(c"zfs.dll".as_ptr()).cast::<u8>();
    if base.is_null() {
        return Err("zfs.dll is not loaded".into());
    }
    let image = core::slice::from_raw_parts(base, (api.module_size)(base.cast()));
    zfs::layout(image, base as usize).map(|layout| Some((base as usize, layout)))
}

/// The enabled mods from the game's `mods.json`; none when it is missing.
fn read_mods() -> Result<Vec<String>, String> {
    let Some(path) = mods::mods_json() else {
        return Err("Windows names no Documents folder".into());
    };
    match std::fs::read(&path) {
        Ok(bytes) => mods::enabled(&String::from_utf8_lossy(&bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(error) => Err(format!("mods.json: {error}")),
    }
}

unsafe fn install(api: &Api) -> Result<String, InstallError> {
    if !enabled(api).map_err(InstallError::Failed)? {
        return Ok("table merge: disabled; no hook installed".into());
    }
    // The hooks install even with no enabled mods, so the writes match the
    // contract; each table load then passes straight through.
    // The game lets the first-listed mod's copy of a file shadow the others,
    // so patches apply last-listed first and the first-listed one wins.
    let mut mods = read_mods().map_err(InstallError::Failed)?;
    mods.reverse();
    let (base, found) = resolve(api)?;
    let zfs = resolve_zfs(api);
    if !native::find_heap() {
        return Err(InstallError::Failed(
            "ucrtbase malloc/free not found".into(),
        ));
    }
    let _ = native::LOG.set(api.log);
    let count = mods.len();
    let list = mods.join(", ");
    let _ = native::MODS.set(mods);
    let detours = [
        native::provide_ansi as *mut c_void,
        native::provide_utf8 as *mut c_void,
    ];
    for (site, dispatcher) in found.into_iter().enumerate() {
        if (api.hook_exact)(
            base.add(dispatcher.rva).cast(),
            detours[site],
            dispatcher.entry.len(),
            native::ORIGINALS[site].as_ptr(),
        ) != 0
        {
            return Err(InstallError::Failed(
                "table merge hook refused; host will finish owned rollback".into(),
            ));
        }
    }
    let diffs = match zfs {
        Ok(None) => "full copies load as the game picks them".to_string(),
        Ok(Some((zfs_base, layout))) => {
            let detours = [zfs::open_hdd as *mut c_void, zfs::open_zip as *mut c_void];
            for (kind, class) in layout.classes.iter().enumerate() {
                if (api.hook_exact)(
                    (zfs_base + class.open) as *mut c_void,
                    detours[kind],
                    zfs::ENTRIES[kind].len(),
                    zfs::OPENS[kind].as_ptr(),
                ) != 0
                {
                    return Err(InstallError::Failed(
                        "zfs open hook refused; host will finish owned rollback".into(),
                    ));
                }
            }
            let _ = zfs::LIVE.set((zfs_base, layout));
            native::FULL_DIFF.store(true, core::sync::atomic::Ordering::Release);
            format!(
                "full copies merge as their differences from stock (zfs+{:#x}, +{:#x})",
                layout.classes[0].open, layout.classes[1].open
            )
        }
        Err(error) => {
            log(
                api,
                LOG_WARN,
                &format!("table merge: full copies are not diffed: {error}"),
            );
            "full copies load as the game picks them".to_string()
        }
    };
    Ok(format!(
        "table merge installed (galileo+{:#x}, +{:#x}): {count} enabled mods, the first in mods.json wins; applied in order: {list}; {diffs}",
        found[0].rva, found[1].rva
    ))
}

#[no_mangle]
/// # Safety
/// `api` must point to a readable API table for the duration of this call.
pub unsafe extern "C" fn defiance_patch_contract_v1(api: *const Api) -> *const PatchContractV1 {
    let Some(host) = api.as_ref() else {
        return core::ptr::null();
    };
    if host.abi_version != ABI_VERSION || host.reserved != 0 {
        return core::ptr::null();
    }
    let Ok(enabled) = enabled(host) else {
        return core::ptr::null();
    };
    let patches = if !enabled {
        vec![]
    } else {
        match resolve(host) {
            Ok((_, found)) => {
                let mut patches: Vec<_> = found
                    .into_iter()
                    .map(|dispatcher| defiance_plugin::contract::Patch {
                        module: c"galileo.dll",
                        rva: dispatcher.rva,
                        kind: PATCH_KIND_ENTRY,
                        before: dispatcher.entry.to_vec(),
                        after: None,
                    })
                    .collect();
                // install hooks zfs.dll exactly when this resolves.
                if let Ok(Some((_, layout))) = resolve_zfs(host) {
                    for (class, entry) in layout.classes.iter().zip(zfs::ENTRIES) {
                        patches.push(defiance_plugin::contract::Patch {
                            module: c"zfs.dll",
                            rva: class.open,
                            kind: PATCH_KIND_ENTRY,
                            before: entry.to_vec(),
                            after: None,
                        });
                    }
                }
                patches
            }
            // An unsupported build installs nothing, so claims nothing.
            Err(InstallError::UnsupportedBuild(_)) => vec![],
            Err(InstallError::Failed(_)) => return core::ptr::null(),
        }
    };
    defiance_plugin::contract::build(api, patches)
}

unsafe extern "C" fn init(api: *const Api) -> i32 {
    let Some(api) = api.as_ref() else {
        return 1;
    };
    if api.abi_version != ABI_VERSION || api.reserved != 0 {
        return 1;
    }
    match install(api) {
        Ok(message) => {
            log(api, LOG_INFO, &message);
            0
        }
        Err(InstallError::UnsupportedBuild(reason)) => {
            log(
                api,
                LOG_WARN,
                &format!("table merge: not a supported build ({reason}); no writes made"),
            );
            0
        }
        Err(InstallError::Failed(error)) => {
            log(api, LOG_ERROR, &format!("table merge refused: {error}"));
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn defiance_plugin() -> *const Plugin {
    defiance_api::leak(Plugin {
        abi_version: ABI_VERSION,
        name: c"defiance.table-merge".as_ptr(),
        version: concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
        init,
        stop: None,
    })
}

defiance_plugin::crash_handshake!();
