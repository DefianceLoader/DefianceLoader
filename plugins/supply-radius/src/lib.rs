//! Per-species ammo, fuel and spares supply radii from the species tables'
//! `supply_radius_*` columns, with `gameplay.ini` defaults.
use core::ffi::c_void;
use defiance_api::{
    Api, PatchContractV1, Plugin, ABI_VERSION, LOG_ERROR, LOG_INFO, LOG_WARN, PATCH_KIND_BYTES,
    PATCH_KIND_ENTRY,
};
use defiance_plugin::contract::Patch;
use defiance_sites::Image;
use native::Kind;
use std::sync::atomic::{AtomicPtr, Ordering};

mod native;
mod sites;

const ID: &str = "defiance.supply-radius";

type FacetSite = (
    usize,
    &'static [u8],
    *mut c_void,
    &'static AtomicPtr<c_void>,
    &'static str,
);

enum InstallError {
    /// The sites did not resolve: this build is not one the plugin supports.
    UnsupportedBuild(String),
    Failed(String),
}

unsafe fn log(api: &Api, level: u32, text: &str) {
    if let Ok(text) = std::ffi::CString::new(text) {
        (api.log)(level, text.as_ptr());
    }
}

/// The settings: `None` when disabled, else each supply's default radius in
/// [`Kind::ALL`] order (`None` when unset).
unsafe fn configured(api: &Api) -> Result<Option<[Option<f32>; 3]>, String> {
    let enabled =
        defiance_plugin::boolean(api, ID, "enabled").map_err(|error| error.to_string())?;
    if !enabled {
        return Ok(None);
    }
    let mut defaults = [None; 3];
    for (default, kind) in defaults.iter_mut().zip(Kind::ALL) {
        let key = format!("default_{}", kind.name());
        let text = defiance_plugin::string(api, ID, &key).map_err(|error| error.to_string())?;
        *default = native::parse(&text).map_err(|error| format!("{key}: {error}"))?;
    }
    Ok(Some(defaults))
}

/// Resolves `name` in Core's game-symbol catalog as a logic.dll call target,
/// as an rva.
unsafe fn catalog_call(name: &core::ffi::CStr) -> Result<usize, String> {
    let symbol = defiance_plugin::services::game_symbol(name, 1, defiance_api::SYMBOL_USE_CALL)?;
    if symbol.module != c"logic.dll" {
        return Err(format!(
            "{} resolves in {}, not logic.dll",
            name.to_string_lossy(),
            symbol.module.to_string_lossy()
        ));
    }
    Ok(symbol.rva)
}

/// logic.dll's base and the sites in it.
unsafe fn resolve(api: &Api) -> Result<(*mut u8, Image<'static>, sites::Sites), InstallError> {
    let base = (api.module_base)(c"logic.dll".as_ptr()).cast::<u8>();
    if base.is_null() {
        return Err(InstallError::Failed("logic.dll is not loaded".into()));
    }
    let image = Image::loaded(base, (api.module_size)(base.cast()));
    let sites = catalog_call(sites::LOOKUP)
        .and_then(|lookup| sites::find(&image, lookup))
        .map_err(InstallError::UnsupportedBuild)?;
    Ok((base, image, sites))
}

/// The facet entries, their detours and originals, and what each is.
fn facets(sites: &sites::Sites) -> [FacetSite; 5] {
    [
        (
            sites.ammo_query,
            sites::FACET_BEFORE,
            native::ammo_query as *mut c_void,
            &native::AMMO_QUERY,
            "the ammo supply query",
        ),
        (
            sites.ammo_visual,
            sites::FACET_BEFORE,
            native::ammo_visual as *mut c_void,
            &native::AMMO_VISUAL,
            "the ammo supply visual",
        ),
        (
            sites.fuel_refresh,
            sites::FACET_BEFORE,
            native::fuel_refresh as *mut c_void,
            &native::FUEL_REFRESH,
            "the fuel supply refresh",
        ),
        (
            sites.fuel_visual,
            sites::FACET_BEFORE,
            native::fuel_visual as *mut c_void,
            &native::FUEL_VISUAL,
            "the fuel supply visual",
        ),
        (
            sites.spares_query,
            sites::SPARES_BEFORE,
            native::spares_query as *mut c_void,
            &native::SPARES_QUERY,
            "the spares supply query",
        ),
    ]
}

/// Every write the plugin makes: the reader's and facets' entries and the
/// spares radius load.
fn patches(image: &Image, sites: &sites::Sites) -> Vec<Patch> {
    let entry = |rva, before: &[u8]| Patch {
        module: c"logic.dll",
        rva,
        kind: PATCH_KIND_ENTRY,
        before: before.to_vec(),
        after: None,
    };
    let mut patches = vec![entry(sites.reader, sites::READER_BEFORE)];
    for (rva, before, ..) in facets(sites) {
        patches.push(entry(rva, before));
    }
    let load = sites.spares_load;
    patches.push(Patch {
        module: c"logic.dll",
        rva: load,
        kind: PATCH_KIND_BYTES,
        before: image.image[load..load + sites::SPARES_LOAD_AFTER.len()].to_vec(),
        after: Some(sites::SPARES_LOAD_AFTER.to_vec()),
    });
    patches
}

/// Undoes the hooks already placed, last first.
unsafe fn unhook(api: &Api, placed: &[*mut c_void]) {
    for &target in placed.iter().rev() {
        (api.unhook)(target);
    }
}

unsafe fn hook(
    api: &Api,
    placed: &mut Vec<*mut c_void>,
    target: *mut c_void,
    detour: *mut c_void,
    displaced: usize,
    original: &AtomicPtr<c_void>,
    what: &str,
) -> Result<(), InstallError> {
    let mut out = core::ptr::null_mut();
    let status = (api.hook_exact)(target, detour, displaced, &mut out);
    if status != 0 || out.is_null() {
        unhook(api, placed);
        return Err(InstallError::Failed(format!(
            "{what} hook refused; host will finish owned rollback"
        )));
    }
    original.store(out, Ordering::Release);
    placed.push(target);
    Ok(())
}

/// How the defaults read in the install message.
fn describe(defaults: &[Option<f32>; 3]) -> String {
    let set: Vec<String> = Kind::ALL
        .iter()
        .zip(defaults)
        .filter_map(|(kind, default)| default.map(|value| format!("{} {value}", kind.name())))
        .collect();
    if set.is_empty() {
        "no defaults".into()
    } else {
        format!("defaults {}", set.join(", "))
    }
}

unsafe fn install(api: &Api) -> Result<String, InstallError> {
    let Some(defaults) = configured(api).map_err(InstallError::Failed)? else {
        return Ok("supply radius: disabled; no hooks installed".into());
    };
    let (base, image, sites) = resolve(api)?;
    native::API.store((api as *const Api).cast_mut(), Ordering::Release);
    native::LOOKUP.store(base.add(sites.lookup).cast(), Ordering::Release);
    native::GLOBAL.store(base.add(sites.radius).cast(), Ordering::Release);
    for (slot, default) in native::DEFAULTS.iter().zip(defaults) {
        slot.store(default.map_or(0, f32::to_bits), Ordering::Relaxed);
    }
    let mut placed = Vec::new();
    hook(
        api,
        &mut placed,
        base.add(sites.reader).cast(),
        native::read_row as *mut c_void,
        sites::READER_BEFORE.len(),
        &native::READER,
        "the species row reader",
    )?;
    for (rva, before, detour, original, what) in facets(&sites) {
        hook(
            api,
            &mut placed,
            base.add(rva).cast(),
            detour,
            before.len(),
            original,
            what,
        )?;
    }
    // The load is patched last, after the spares hook that fills the field
    // it reads, so a refusal only has hooks to undo.
    let load = sites.spares_load;
    let before = &image.image[load..load + sites::SPARES_LOAD_AFTER.len()];
    let status = (api.patch_bytes)(
        base.add(load).cast(),
        before.as_ptr(),
        sites::SPARES_LOAD_AFTER.as_ptr(),
        sites::SPARES_LOAD_AFTER.len(),
    );
    if status != 0 {
        unhook(api, &placed);
        return Err(InstallError::Failed(format!(
            "the spares radius load at logic+{load:#x} was refused"
        )));
    }
    Ok(format!(
        "supply radius installed (logic+{:#x}): species columns, {}",
        sites.reader,
        describe(&defaults)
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
    let Ok(enabled) = configured(host) else {
        return core::ptr::null();
    };
    let patches = match enabled.map(|_| resolve(host)) {
        None => vec![],
        Some(Ok((_, image, sites))) => patches(&image, &sites),
        // An unsupported build installs nothing, so claims nothing.
        Some(Err(InstallError::UnsupportedBuild(_))) => vec![],
        Some(Err(InstallError::Failed(_))) => return core::ptr::null(),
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
                &format!("supply radius: not a supported build ({reason}); no writes made"),
            );
            0
        }
        Err(InstallError::Failed(error)) => {
            log(api, LOG_ERROR, &format!("supply radius refused: {error}"));
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn defiance_plugin() -> *const Plugin {
    defiance_api::leak(Plugin {
        abi_version: ABI_VERSION,
        name: c"defiance.supply-radius".as_ptr(),
        version: concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
        init,
        stop: None,
    })
}

defiance_plugin::crash_handshake!();
defiance_plugin::service_handshake!();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_install_message_names_the_set_defaults() {
        assert_eq!(describe(&[None; 3]), "no defaults");
        assert_eq!(
            describe(&[Some(30.0), None, Some(12.5)]),
            "defaults ammo 30, spares 12.5"
        );
    }
}
