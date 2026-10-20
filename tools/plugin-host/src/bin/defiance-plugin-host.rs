//! `defiance-plugin-host`: runs plugin DLLs against the stock game modules of
//! a local install, without starting the game.
//!
//! Each plugin's `init` runs against relocated copies of `logic.dll` and
//! `game.dll`, plus `world2.dll`, `galileo.dll` and `platform.dll` where the
//! install has them ([`REQUIRED`], [`OPTIONAL`]), in this process. The tool reports every signature, vtable and write the plugin asks
//! for, checks the manifest, the descriptor and the patch contract, then stops
//! the plugin and checks that rollback restored every byte. Core's `sites` v1
//! and v2 services are served over the same images ([`host_sites`]). It reads game files
//! from the install the user points it at and never writes or ships them.
//! Usage and the report format are in `docs/plugin-authoring.md` ("Test
//! offline"). `defiance-plugin-host new`
//! writes a plugin project to start from instead ([`scaffold`]).
use core::ffi::{c_char, c_void, CStr};
use defiance_api::{
    Api, Entry, PatchContractEntry, PatchContractV1, LOG_INFO, LOG_WARN, PATCH_KIND_BYTES,
    PATCH_KIND_CALL, PATCH_KIND_ENTRY,
};
use defiance_core::json::{self, Value};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

#[path = "../scaffold.rs"]
mod scaffold;

#[path = "../host_sites.rs"]
mod host_sites;
/// Core's `sites` service, unchanged; [`host_sites`] serves it.
#[path = "../../../../plugins/core/src/sites_service.rs"]
mod sites_service;
// Core names the SDK by its internal re-export; the function it uses
// (`services::original`) is the public SDK's.
extern crate defiance_plugin as defiance_feature_sdk;

/// The one item of Core's `plan` that [`sites_service`] uses.
mod plan {
    /// The host's stock copy of the mapped module at `base`, which is the
    /// original image Core would read in game.
    pub(crate) fn original_image_from(
        base: *const u8,
        size: usize,
        _view: Option<&defiance_api::OriginalV1>,
    ) -> Option<Vec<u8>> {
        let module = crate::modules().iter().find(|m| m.base == base as usize)?;
        Some(module.stock[..size.min(module.stock.len())].to_vec())
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn VirtualAlloc(at: *mut c_void, size: usize, kind: u32, protect: u32) -> *mut c_void;
    fn LoadLibraryW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(key: isize, sub: *const u16, options: u32, sam: u32, out: *mut isize) -> i32;
    fn RegEnumKeyExW(
        key: isize,
        index: u32,
        name: *mut u16,
        name_len: *mut u32,
        reserved: *mut u32,
        class: *mut u16,
        class_len: *mut u32,
        written: *mut u64,
    ) -> i32;
    fn RegQueryValueExW(
        key: isize,
        name: *const u16,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        len: *mut u32,
    ) -> i32;
    fn RegCloseKey(key: isize) -> i32;
}

/// The modules a game folder must hold; the tool finds the game by them.
const REQUIRED: [&str; 2] = ["logic.dll", "game.dll"];
/// Modules mapped when the folder holds them. In game, `module_base` answers
/// for any loaded module, so a plugin may scan these too; a folder without
/// them (an older build, or `bin/` copies) is still a game folder.
const OPTIONAL: [&str; 3] = ["world2.dll", "galileo.dll", "platform.dll"];
/// The modules `vtable_slot` searches, in order. This mirrors the loader's
/// RTTI lookup (`crates/loader/src/rtti.rs`, `MODULES`), so a class that
/// resolves here also resolves in game.
const VTABLE_MODULES: [&str; 2] = ["logic.dll", "game.dll"];
const USAGE: &str =
    "usage: defiance-plugin-host [--game-dir DIR] [--json] [--set KEY=VALUE]... PLUGIN.dll...
       defiance-plugin-host new NAME [--lang rust|cpp] [--id ID] [--dir DIR]

Runs each plugin's init against the stock logic.dll and game.dll of a local
install (and world2.dll, galileo.dll and platform.dll where present) and
reports every site as resolved, refused or ambiguous. A refused site is a
warning when the plugin refused that part cleanly: init returned 0, a
warning follows the lookup before any write, and its feature line names a
refused part. DIR is the install folder (or a folder holding the DLLs);
without it the tool looks for a GOG or Steam install. --set overrides a
manifest setting default. Exits nonzero when any check fails.

new writes a plugin project to start from; `new --help` says more.";

/// One mapped module: its live relocated copy and the stock bytes it started as.
struct Module {
    name: &'static str,
    base: usize,
    stock: Vec<u8>,
    file: defiance_core::pe::Mapped,
}
static MODULES: OnceLock<Vec<Module>> = OnceLock::new();

fn modules() -> &'static [Module] {
    MODULES.get().unwrap()
}

/// The module holding `address` and its rva there.
fn locate(address: usize) -> Option<(usize, usize)> {
    modules().iter().enumerate().find_map(|(i, m)| {
        (address >= m.base && address < m.base + m.stock.len()).then(|| (i, address - m.base))
    })
}

type RecordedWrite = (u32, Option<usize>, usize, usize, bool, Vec<u8>, Vec<u8>);
type RecordedLog = (u32, String, Option<(usize, usize)>);

#[derive(Default)]
struct Run {
    /// (call, module, rva, detail, status)
    sites: Vec<(String, String, Option<usize>, String, &'static str)>,
    /// How many writes were recorded before each site, by its index.
    site_writes: Vec<usize>,
    /// (kind, module, rva, length, accepted, before, after)
    writes: Vec<RecordedWrite>,
    /// (level, text, (sites, writes) recorded before it while `init` ran).
    logs: Vec<RecordedLog>,
    /// Lowercased plugin id, and the effective settings it reads.
    id: String,
    settings: Vec<(String, CString)>,
}
impl Run {
    /// Records a site and where it falls among the writes.
    fn site(&mut self, site: (String, String, Option<usize>, String, &'static str)) {
        self.sites.push(site);
        self.site_writes.push(self.writes.len());
    }

    /// Why the refused lookup at `index` is an error, or `None` when the
    /// plugin refused the optional part it belongs to cleanly: init returned
    /// 0, a warning follows the lookup with no write recorded between them,
    /// and a startup feature line (`defiance::Features`,
    /// `defiance_plugin::startup::Features`) names a refused part. A part's
    /// writes are those between its lookup and its warning, so a plugin
    /// refuses a part as soon as its lookup fails.
    fn unclean_refusal(&self, index: usize, init: i32) -> Option<&'static str> {
        if init != 0 {
            return Some("init failed");
        }
        let during_init = || {
            self.logs
                .iter()
                .filter_map(|(l, t, at)| Some((*l, t, (*at)?)))
        };
        let Some((_, _, (_, writes))) =
            during_init().find(|(level, _, (sites, _))| *level == LOG_WARN && *sites > index)
        else {
            return Some("no warning follows it");
        };
        if writes != self.site_writes[index] {
            return Some("the plugin wrote before warning");
        }
        if !during_init().any(|(level, text, _)| level == LOG_INFO && names_refused(text)) {
            return Some("no feature line names a refused part");
        }
        None
    }
}

/// Whether `text` is a startup feature line with a refused group:
/// "label: active: a; refused: b (reason)".
fn names_refused(text: &str) -> bool {
    text.split_once(": ").is_some_and(|(label, groups)| {
        !label.is_empty() && (groups.starts_with("refused: ") || groups.contains("; refused: "))
    })
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);
/// Sites and writes are recorded only while `init` runs, not while the
/// contract export reads them back.
static RECORDING: AtomicBool = AtomicBool::new(false);

fn with_run<T>(f: impl FnOnce(&mut Run) -> T) -> T {
    f(RUN.lock().unwrap().get_or_insert_with(Run::default))
}

fn text(pointer: *const c_char) -> String {
    if pointer.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(pointer) }
        .to_string_lossy()
        .into_owned()
}

fn module_label(index: Option<usize>) -> String {
    index
        .map_or("(outside game modules)", |i| modules()[i].name)
        .to_string()
}

type FindPattern = unsafe extern "C" fn(*mut c_void, usize, *const c_char) -> *mut c_void;
type FindPatternAt = unsafe extern "C" fn(*mut c_void, usize, *const c_char, usize) -> *mut c_void;
type Hook = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> i32;
type HookExact = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, *mut *mut c_void) -> i32;
type PatchBytes = unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize) -> i32;
static REAL: OnceLock<Api> = OnceLock::new();
fn real() -> &'static Api {
    REAL.get().unwrap()
}

/// Counts the matches of `pattern` in the stock bytes of `[base, base+size)`
/// and records the site. The loader's own resolver supplies the return value.
fn record_scan(
    call: &str,
    base: *mut c_void,
    size: usize,
    pattern: *const c_char,
    offset: Option<usize>,
) {
    if !RECORDING.load(Ordering::SeqCst) {
        return;
    }
    let source = text(pattern);
    let place = locate(base as usize);
    let parsed = defiance_core::parse_pattern(&source);
    let (rva, detail, status) = match parsed {
        Err(error) => (None, format!("`{source}`: {error}"), "invalid"),
        Ok(parsed) if offset.is_some_and(|o| o > parsed.len()) => (
            None,
            format!(
                "offset {} is outside the {}-byte `{source}`",
                offset.unwrap(),
                parsed.len()
            ),
            "invalid",
        ),
        Ok(parsed) => {
            let (start, bytes): (usize, &[u8]) = match place {
                Some((i, rva)) => {
                    let stock = &modules()[i].stock;
                    (rva, &stock[rva..(rva + size).min(stock.len())])
                }
                None => (0, unsafe {
                    std::slice::from_raw_parts(base as *const u8, size)
                }),
            };
            let found = defiance_core::scan(bytes, &parsed);
            let detail = format!("{} bytes, {} match(es)", parsed.len(), found.len());
            match found.as_slice() {
                [one] => (Some(start + one + offset.unwrap_or(0)), detail, "resolved"),
                [] => (None, detail, "refused"),
                _ => (None, detail, "ambiguous"),
            }
        }
    };
    let module = module_label(place.map(|p| p.0));
    with_run(|run| run.site((call.into(), module, rva, detail, status)));
}

unsafe extern "C" fn find_pattern(
    base: *mut c_void,
    size: usize,
    pattern: *const c_char,
) -> *mut c_void {
    record_scan("find_pattern", base, size, pattern, None);
    unsafe { (real().find_pattern as FindPattern)(base, size, pattern) }
}

unsafe extern "C" fn find_pattern_at(
    base: *mut c_void,
    size: usize,
    pattern: *const c_char,
    offset: usize,
) -> *mut c_void {
    record_scan("find_pattern_at", base, size, pattern, Some(offset));
    unsafe { (real().find_pattern_at as FindPatternAt)(base, size, pattern, offset) }
}

/// The mapped module called `name`, in any case.
fn mapped(name: &str) -> Option<&'static Module> {
    modules().iter().find(|m| m.name.eq_ignore_ascii_case(name))
}

/// Why `name` has no mapped module: an optional module the folder lacks, or
/// one the tool never maps.
fn absent_detail(name: &str) -> String {
    if OPTIONAL.iter().any(|n| n.eq_ignore_ascii_case(name)) {
        format!("{name} is not in the game folder")
    } else {
        format!("{name} is not a module this tool maps")
    }
}

unsafe extern "C" fn module_base(name: *const c_char) -> *mut c_void {
    let name = text(name);
    let found = mapped(&name);
    if found.is_none() && RECORDING.load(Ordering::SeqCst) {
        let detail = absent_detail(&name);
        with_run(|run| run.site(("module_base".into(), name.clone(), None, detail, "refused")));
    }
    found.map_or(std::ptr::null_mut(), |m| m.base as *mut c_void)
}

unsafe extern "C" fn module_size(base: *mut c_void) -> usize {
    modules()
        .iter()
        .find(|m| m.base == base as usize)
        .map_or(0, |m| m.stock.len())
}

/// Resolves the slot from the unrelocated file image at its preferred base,
/// as the loader resolves it from the live process, then returns the live
/// copy's address. Only [`VTABLE_MODULES`] are searched, in that order.
unsafe extern "C" fn vtable_slot(class: *const c_char, slot: usize) -> *mut c_void {
    let name = text(class);
    let found = VTABLE_MODULES.iter().find_map(|wanted| {
        let i = modules().iter().position(|m| m.name == *wanted)?;
        let m = &modules()[i];
        defiance_core::rtti::method(&m.file.image, m.file.base, &name, slot, &|rva| {
            m.file.is_code(rva)
        })
        .map(|rva| (i, rva))
    });
    if RECORDING.load(Ordering::SeqCst) {
        let (module, rva, status) = match found {
            Some((i, rva)) => (module_label(Some(i)), Some(rva), "resolved"),
            None => ("-".to_string(), None, "refused"),
        };
        with_run(|run| {
            run.site((
                "vtable_slot".into(),
                module,
                rva,
                format!("{name} slot {slot}"),
                status,
            ))
        });
    }
    found.map_or(std::ptr::null_mut(), |(i, rva)| {
        (modules()[i].base + rva) as *mut c_void
    })
}

unsafe extern "C" fn rtti_method(class: *const c_char, method: *const c_char) -> *mut c_void {
    if RECORDING.load(Ordering::SeqCst) {
        let detail = format!(
            "{}::{}: not available offline; use vtable_slot",
            text(class),
            text(method)
        );
        with_run(|run| run.site(("rtti_method".into(), "-".into(), None, detail, "refused")));
    }
    std::ptr::null_mut()
}

unsafe extern "C" fn config_get(section: *const c_char, key: *const c_char) -> *const c_char {
    let (section, key) = (text(section), text(key));
    with_run(|run| {
        if section.to_ascii_lowercase() != run.id {
            return std::ptr::null();
        }
        run.settings
            .iter()
            .find(|(k, _)| *k == key)
            .map_or(std::ptr::null(), |(_, v)| v.as_ptr())
    })
}

unsafe extern "C" fn log(level: u32, message: *const c_char) {
    let message = text(message);
    let recording = RECORDING.load(Ordering::SeqCst);
    with_run(|run| {
        let at = recording.then_some((run.sites.len(), run.writes.len()));
        run.logs.push((level, message, at))
    });
}

/// Records a write the plugin asked for once the loader has answered it: the
/// stock bytes it covers and the live bytes it left.
fn record_write(kind: u32, target: *mut c_void, status: i32, fallback: usize) {
    if !RECORDING.load(Ordering::SeqCst) {
        return;
    }
    let target = target as usize;
    let length = defiance_loader::test_host::installed()
        .iter()
        .rev()
        .find(|entry| entry.1 == target)
        .map_or(fallback, |entry| entry.2);
    let place = locate(target);
    let (before, after) = match place {
        Some((i, rva)) if rva + length <= modules()[i].stock.len() => (
            modules()[i].stock[rva..rva + length].to_vec(),
            unsafe { std::slice::from_raw_parts(target as *const u8, length) }.to_vec(),
        ),
        _ => (Vec::new(), Vec::new()),
    };
    let rva = place.map_or(target, |p| p.1);
    with_run(|run| {
        run.writes.push((
            kind,
            place.map(|p| p.0),
            rva,
            length,
            status == 0,
            before,
            after,
        ))
    });
}

unsafe extern "C" fn hook(
    target: *mut c_void,
    detour: *mut c_void,
    original: *mut *mut c_void,
) -> i32 {
    let status = unsafe { (real().hook as Hook)(target, detour, original) };
    record_write(PATCH_KIND_ENTRY, target, status, 0);
    status
}

unsafe extern "C" fn hook_exact(
    target: *mut c_void,
    detour: *mut c_void,
    displaced: usize,
    original: *mut *mut c_void,
) -> i32 {
    let status = unsafe { (real().hook_exact as HookExact)(target, detour, displaced, original) };
    record_write(PATCH_KIND_ENTRY, target, status, displaced);
    status
}

unsafe extern "C" fn hook_call(
    site: *mut c_void,
    detour: *mut c_void,
    original: *mut *mut c_void,
) -> i32 {
    let status = unsafe { (real().hook_call as Hook)(site, detour, original) };
    record_write(PATCH_KIND_CALL, site, status, 5);
    status
}

unsafe extern "C" fn patch_bytes(
    target: *mut c_void,
    before: *const u8,
    after: *const u8,
    length: usize,
) -> i32 {
    let status = unsafe { (real().patch_bytes as PatchBytes)(target, before, after, length) };
    record_write(PATCH_KIND_BYTES, target, status, length);
    status
}

/// Applies the image's base relocations for `base`.
fn relocate(image: &mut [u8], base: usize) -> Result<(), String> {
    let u16_at = |image: &[u8], at: usize| u16::from_le_bytes([image[at], image[at + 1]]);
    let u32_at =
        |image: &[u8], at: usize| u32::from_le_bytes(image[at..at + 4].try_into().unwrap());
    let optional = u32_at(image, 0x3c) as usize + 24;
    if u16_at(image, optional) != 0x20b {
        return Err("not a PE32+ image".into());
    }
    let preferred = u64::from_le_bytes(image[optional + 24..optional + 32].try_into().unwrap());
    let delta = (base as u64).wrapping_sub(preferred);
    let directory = optional + 112 + 5 * 8;
    let mut at = u32_at(image, directory) as usize;
    let end = at + u32_at(image, directory + 4) as usize;
    while at + 8 <= end {
        let (page, size) = (u32_at(image, at) as usize, u32_at(image, at + 4) as usize);
        if size < 8 {
            return Err("malformed relocation block".into());
        }
        for entry in (at + 8..at + size).step_by(2) {
            let entry = u16_at(image, entry);
            match entry >> 12 {
                0 => {}
                10 => {
                    let at = page + usize::from(entry & 0xfff);
                    let value = u64::from_le_bytes(image[at..at + 8].try_into().unwrap());
                    image[at..at + 8].copy_from_slice(&value.wrapping_add(delta).to_le_bytes());
                }
                kind => return Err(format!("unsupported relocation type {kind}")),
            }
        }
        at += size;
    }
    Ok(())
}

/// Maps every [`REQUIRED`] module and each [`OPTIONAL`] one `dir` holds.
fn map_modules(dir: &Path) -> Result<Vec<Module>, String> {
    REQUIRED
        .iter()
        .chain(OPTIONAL.iter().filter(|name| dir.join(name).is_file()))
        .map(|&name| {
            let path = dir.join(name);
            let file =
                defiance_core::pe::map(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let mut stock = file.image.clone();
            let base =
                unsafe { VirtualAlloc(std::ptr::null_mut(), stock.len(), 0x3000, 0x40) } as usize;
            if base == 0 {
                return Err(format!("cannot reserve {} bytes for {name}", stock.len()));
            }
            relocate(&mut stock, base).map_err(|e| format!("{name}: {e}"))?;
            unsafe { std::ptr::copy_nonoverlapping(stock.as_ptr(), base as *mut u8, stock.len()) };
            Ok(Module {
                name,
                base,
                stock,
                file,
            })
        })
        .collect()
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn reg_open(root: isize, path: &str) -> Option<isize> {
    let mut key = 0;
    (unsafe { RegOpenKeyExW(root, wide(path).as_ptr(), 0, 0x20019, &mut key) } == 0).then_some(key)
}

fn reg_string(key: isize, name: &str) -> Option<String> {
    let mut buffer = vec![0u16; 1024];
    let mut len = (buffer.len() * 2) as u32;
    let mut kind = 0;
    let name = wide(name);
    let status = unsafe {
        RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            buffer.as_mut_ptr().cast(),
            &mut len,
        )
    };
    // REG_SZ or REG_EXPAND_SZ
    if status != 0 || !(kind == 1 || kind == 2) {
        return None;
    }
    buffer.truncate(len as usize / 2);
    Some(
        String::from_utf16_lossy(&buffer)
            .trim_end_matches('\0')
            .to_string(),
    )
}

const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
const STEAM_FOLDER: &str = "Terminator Dark Fate - Defiance";

/// GOG installs whose registered game name contains "Defiance".
fn gog_installs() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Some(games) = reg_open(HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\GOG.com\Games") else {
        return found;
    };
    for index in 0.. {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                games,
                index,
                name.as_mut_ptr(),
                &mut len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            break;
        }
        let sub = String::from_utf16_lossy(&name[..len as usize]);
        if let Some(game) = reg_open(games, &sub) {
            if reg_string(game, "gameName").is_some_and(|n| n.contains("Defiance")) {
                found.extend(reg_string(game, "path").map(PathBuf::from));
            }
            unsafe { RegCloseKey(game) };
        }
    }
    unsafe { RegCloseKey(games) };
    found
}

/// Steam installs in the Steam folder and every library `libraryfolders.vdf`
/// lists.
fn steam_installs() -> Vec<PathBuf> {
    let Some(key) = reg_open(HKEY_CURRENT_USER, r"Software\Valve\Steam") else {
        return Vec::new();
    };
    let steam = reg_string(key, "SteamPath");
    unsafe { RegCloseKey(key) };
    let Some(steam) = steam.map(PathBuf::from) else {
        return Vec::new();
    };
    let mut libraries = vec![steam.clone()];
    if let Ok(vdf) = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")) {
        for line in vdf.lines() {
            let parts: Vec<&str> = line.split('"').collect();
            if parts.len() >= 4 && parts[1] == "path" {
                libraries.push(PathBuf::from(parts[3].replace(r"\\", r"\")));
            }
        }
    }
    libraries
        .into_iter()
        .map(|library| library.join("steamapps").join("common").join(STEAM_FOLDER))
        .collect()
}

/// The folder holding the [`REQUIRED`] DLLs: `dir/bin`, else `dir` itself.
fn dll_folder(dir: &Path) -> Option<PathBuf> {
    [dir.join("bin"), dir.to_path_buf()]
        .into_iter()
        .find(|d| REQUIRED.iter().all(|n| d.join(n).is_file()))
}

fn find_game(explicit: Option<&Path>) -> Result<(PathBuf, String), String> {
    if let Some(dir) = explicit {
        return dll_folder(dir)
            .map(|d| (d, "--game-dir".into()))
            .ok_or_else(|| {
                format!(
                    "{} holds no logic.dll and game.dll (checked bin\\ too)",
                    dir.display()
                )
            });
    }
    let gog = gog_installs().into_iter().map(|p| (p, "GOG"));
    let steam = steam_installs().into_iter().map(|p| (p, "Steam"));
    gog.chain(steam)
        .find_map(|(p, store)| dll_folder(&p).map(|d| (d, format!("{store} install"))))
        .ok_or_else(|| "found no GOG or Steam install of the game; pass --game-dir".into())
}

/// The manifest's setting defaults, overridden by `--set`.
fn settings(manifest: &Value, overrides: &[(String, String)]) -> Vec<(String, CString)> {
    let mut out: Vec<(String, String)> = manifest
        .get("settings")
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|setting| {
            let key = setting.get("key")?.as_str()?.to_string();
            let value = match setting.get("default")? {
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                other => json::render(other),
            };
            Some((key, value))
        })
        .collect();
    for (key, value) in overrides {
        match out.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value.clone(),
            None => out.push((key.clone(), value.clone())),
        }
    }
    out.into_iter()
        .map(|(k, v)| (k, CString::new(v).unwrap_or_default()))
        .collect()
}

fn kind_name(kind: u32) -> &'static str {
    match kind {
        PATCH_KIND_ENTRY => "entry",
        PATCH_KIND_BYTES => "bytes",
        PATCH_KIND_CALL => "call",
        _ => "unknown",
    }
}

/// Reads the plugin's contract as the loader does and matches it one to one
/// against the writes `init` made.
fn check_contract(
    library: *mut c_void,
    api: &Api,
    declared: bool,
    writes: &[RecordedWrite],
) -> Result<String, Vec<String>> {
    let export = unsafe { GetProcAddress(library, defiance_api::PATCH_CONTRACT_ENTRY.as_ptr()) };
    if export.is_null() {
        return if declared {
            Err(vec!["manifest sets patch_contract but the DLL does not export defiance_patch_contract_v1".into()])
        } else {
            Ok("none (patch_contract is false)".into())
        };
    }
    if !declared {
        return Err(vec![
            "the DLL exports a patch contract but the manifest does not set patch_contract".into(),
        ]);
    }
    let read: PatchContractEntry = unsafe { core::mem::transmute(export) };
    // The loader reads the contract while managed writes are still staged, so
    // the export sees stock modules; the harness installs writes at once and
    // swaps the stock bytes in around the call.
    let live: Vec<Vec<u8>> = modules()
        .iter()
        .map(|m| {
            let live =
                unsafe { std::slice::from_raw_parts(m.base as *const u8, m.stock.len()) }.to_vec();
            unsafe {
                std::ptr::copy_nonoverlapping(m.stock.as_ptr(), m.base as *mut u8, m.stock.len())
            };
            live
        })
        .collect();
    let contract = unsafe { read(api) };
    for (m, live) in modules().iter().zip(&live) {
        unsafe { std::ptr::copy_nonoverlapping(live.as_ptr(), m.base as *mut u8, live.len()) };
    }
    if contract.is_null() {
        return Err(vec!["defiance_patch_contract_v1 returned null".into()]);
    }
    let contract: &PatchContractV1 = unsafe { &*contract };
    if contract.version != 1 || (contract.size as usize) < size_of::<PatchContractV1>() {
        return Err(vec![format!(
            "contract version {} size {} is not v1",
            contract.version, contract.size
        )]);
    }
    if contract.count > 4096 || (contract.count > 0 && contract.entries.is_null()) {
        return Err(vec![format!(
            "contract lists {} entries without a valid table",
            contract.count
        )]);
    }
    let entries = if contract.count == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(contract.entries, contract.count) }
    };
    let mut errors = Vec::new();
    let mut matched = vec![false; writes.len()];
    for entry in entries {
        let module = text(entry.module);
        let place = format!("{module}+{:#x}", entry.rva);
        if entry.module.is_null()
            || entry.before.is_null()
            || entry.before_len == 0
            || entry.before_len > 4096
        {
            errors.push(format!(
                "contract entry {place}: missing module or before bytes"
            ));
            continue;
        }
        let after_ok = (entry.after.is_null() && entry.after_len == 0)
            || (!entry.after.is_null() && entry.after_len == entry.before_len);
        if !after_ok || ![PATCH_KIND_ENTRY, PATCH_KIND_BYTES, PATCH_KIND_CALL].contains(&entry.kind)
        {
            errors.push(format!("contract entry {place}: bad kind or after length"));
            continue;
        }
        let before = unsafe { std::slice::from_raw_parts(entry.before, entry.before_len) };
        let index = modules()
            .iter()
            .position(|m| m.name.eq_ignore_ascii_case(&module));
        let hit = writes.iter().enumerate().position(|(i, w)| {
            !matched[i]
                && w.4
                && w.1.is_some()
                && w.1 == index
                && w.2 == entry.rva
                && w.0 == entry.kind
        });
        let Some(i) = hit else {
            errors.push(format!(
                "missing expected {} request at {place}",
                kind_name(entry.kind)
            ));
            continue;
        };
        matched[i] = true;
        if writes[i].5 != before {
            errors.push(format!(
                "contract before bytes at {place} differ from the stock module"
            ));
        }
        if !entry.after.is_null() {
            let after = unsafe { std::slice::from_raw_parts(entry.after, entry.after_len) };
            if writes[i].6 != after {
                errors.push(format!(
                    "contract after bytes at {place} differ from the bytes written"
                ));
            }
        }
    }
    for (i, w) in writes.iter().enumerate() {
        if w.4 && !matched[i] {
            errors.push(format!(
                "unexpected {} request at {}+{:#x}",
                kind_name(w.0),
                module_label(w.1),
                w.2
            ));
        }
    }
    if errors.is_empty() {
        Ok(format!(
            "{} entr{} matched",
            entries.len(),
            if entries.len() == 1 { "y" } else { "ies" }
        ))
    } else {
        Err(errors)
    }
}

fn s(text: impl Into<String>) -> Value {
    Value::String(text.into())
}

fn obj(fields: Vec<(&str, Value)>) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn hex_rva(rva: Option<usize>) -> Value {
    rva.map_or(Value::Null, |r| s(format!("{r:#x}")))
}

/// Runs one plugin and returns its JSON report; `"ok"` says whether it passed.
fn run_plugin(
    dll: &Path,
    api: &'static Api,
    owner: usize,
    overrides: &[(String, String)],
) -> Value {
    let mut errors: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut report = vec![("dll", s(dll.display().to_string()))];
    let finish = |mut report: Vec<(&str, Value)>, errors: Vec<String>, warnings: Vec<String>| {
        report.push(("ok", Value::Bool(errors.is_empty())));
        report.push(("errors", Value::Array(errors.into_iter().map(s).collect())));
        report.push((
            "warnings",
            Value::Array(warnings.into_iter().map(s).collect()),
        ));
        obj(report)
    };
    let basename = dll
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let manifest_path = dll.with_file_name(defiance_loader::sidecar_name(&basename));
    let manifest_text = match std::fs::read_to_string(&manifest_path) {
        Ok(text) => text,
        Err(e) => {
            errors.push(format!(
                "cannot read manifest {}: {e}",
                manifest_path.display()
            ));
            return finish(report, errors, warnings);
        }
    };
    if let Err(e) = defiance_loader::check_manifest(&manifest_text, &basename) {
        errors.push(format!("manifest: {e}"));
        return finish(report, errors, warnings);
    }
    let manifest = json::parse(&manifest_text).unwrap_or(Value::Null);
    let field = |key: &str| {
        manifest
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let (id, version) = (field("id"), field("version"));
    report.push(("id", s(&id)));
    report.push(("version", s(&version)));
    let wide_path = wide(&dll.to_string_lossy());
    let library = unsafe { LoadLibraryW(wide_path.as_ptr()) };
    if library.is_null() {
        errors.push(format!(
            "LoadLibrary failed: {}",
            std::io::Error::last_os_error()
        ));
        return finish(report, errors, warnings);
    }
    let entry = unsafe { GetProcAddress(library, defiance_api::PLUGIN_ENTRY.as_ptr()) };
    if entry.is_null() {
        errors.push("the DLL does not export defiance_plugin".into());
        return finish(report, errors, warnings);
    }
    let entry: Entry = unsafe { core::mem::transmute(entry) };
    let plugin = unsafe { entry().as_ref() };
    let Some(plugin) = plugin else {
        errors.push("defiance_plugin returned null".into());
        return finish(report, errors, warnings);
    };
    if plugin.abi_version != api.abi_version {
        errors.push(format!(
            "plugin ABI {} is not the loader's {}",
            plugin.abi_version, api.abi_version
        ));
        return finish(report, errors, warnings);
    }
    let (name, exported_version) = (text(plugin.name), text(plugin.version));
    if !name.eq_ignore_ascii_case(&id) {
        errors.push(format!(
            "descriptor name `{name}` is not the manifest id `{id}`"
        ));
        return finish(report, errors, warnings);
    }
    if exported_version != version {
        warnings.push(format!(
            "descriptor version `{exported_version}` differs from the manifest's `{version}`"
        ));
    }
    let depends: Vec<String> = manifest
        .get("depends")
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|d| {
            d.as_str()
                .or_else(|| d.get("id")?.as_str())
                .map(str::to_string)
        })
        .collect();
    // The host serves Core's `sites` itself, so only other providers are missing.
    let absent: Vec<&str> = depends
        .iter()
        .map(String::as_str)
        .filter(|d| !d.eq_ignore_ascii_case("defiance.core"))
        .collect();
    if !absent.is_empty() {
        warnings.push(format!(
            "depends on {}; this tool loads one plugin at a time, so their services are absent",
            absent.join(", ")
        ));
    }
    *RUN.lock().unwrap() = Some(Run {
        id: id.to_ascii_lowercase(),
        settings: settings(&manifest, overrides),
        ..Run::default()
    });
    defiance_loader::test_host::begin_plugin(owner, &name);
    defiance_loader::test_host::begin_services(owner, &name, depends);
    let services = unsafe { GetProcAddress(library, defiance_api::SERVICES_ENTRY.as_ptr()) };
    let mut status = 0;
    if !services.is_null() {
        let handshake: unsafe extern "C" fn(*const defiance_api::ServiceApiV1) -> i32 =
            unsafe { core::mem::transmute(services) };
        status = unsafe { handshake(defiance_loader::test_host::service_api()) };
        if status != 0 {
            errors.push(format!("service handshake returned {status}"));
        }
    }
    if status == 0 {
        RECORDING.store(true, Ordering::SeqCst);
        status = unsafe { (plugin.init)(api) };
        RECORDING.store(false, Ordering::SeqCst);
        if status != 0 {
            errors.push(format!("init returned {status}"));
        }
    }
    report.push(("init", Value::Number(status as f64)));
    // The contract export reads settings, logs and queries services like init,
    // so the run, the plugin scope and the service window stay open until it
    // returns, as the loader keeps them.
    let writes = with_run(|run| run.writes.clone());
    let manifest_contract = manifest
        .get("patch_contract")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut contract_errors = Vec::new();
    let contract = if status == 0 {
        match check_contract(library, api, manifest_contract, &writes) {
            Ok(summary) => s(summary),
            Err(list) => {
                contract_errors.extend(list.into_iter().map(|e| format!("contract: {e}")));
                s("mismatch")
            }
        }
    } else {
        s("not checked (init failed)")
    };
    defiance_loader::test_host::finish_services(owner, status == 0 && contract_errors.is_empty());
    defiance_loader::test_host::end_plugin();
    let run = RUN.lock().unwrap().take().unwrap_or_default();
    for (index, site) in run.sites.iter().enumerate() {
        // A cast that answers no is a type check's result, not a failed lookup.
        if site.4 == "resolved" || site.4 == "not a" {
            continue;
        }
        let line = format!("{} in {}: {} ({})", site.0, site.1, site.4, site.3);
        // An optional lookup the plugin refused cleanly is a warning: the
        // part stays off in game too, and the rest of the plugin works.
        match (site.4, run.unclean_refusal(index, status)) {
            ("refused", None) => warnings.push(format!("{line}; the plugin refused that part")),
            ("refused", Some(why)) if status == 0 => errors.push(format!("{line}; {why}")),
            _ => errors.push(line),
        }
    }
    for w in &run.writes {
        if !w.4 {
            errors.push(format!(
                "{} write at {}+{:#x} was refused",
                kind_name(w.0),
                module_label(w.1),
                w.2
            ));
        }
    }
    errors.extend(contract_errors);
    if let Some(stop) = plugin.stop {
        unsafe { stop() };
    }
    let (removed, unrestored) = defiance_loader::test_host::remove_owned_report(owner);
    defiance_loader::test_host::remove_services(owner);
    if unrestored != 0 {
        errors.push(format!("rollback left {unrestored} write(s) in place"));
    }
    for m in modules() {
        let live = unsafe { std::slice::from_raw_parts(m.base as *const u8, m.stock.len()) };
        if let Some(at) = live.iter().zip(&m.stock).position(|(a, b)| a != b) {
            errors.push(format!(
                "after rollback {}+{at:#x} differs from stock",
                m.name
            ));
        }
    }
    report.push((
        "sites",
        Value::Array(
            run.sites
                .iter()
                .map(|(call, module, rva, detail, status)| {
                    obj(vec![
                        ("call", s(call)),
                        ("module", s(module)),
                        ("rva", hex_rva(*rva)),
                        ("detail", s(detail)),
                        ("status", s(*status)),
                    ])
                })
                .collect(),
        ),
    ));
    report.push((
        "writes",
        Value::Array(
            run.writes
                .iter()
                .map(|w| {
                    obj(vec![
                        ("kind", s(kind_name(w.0))),
                        ("module", s(module_label(w.1))),
                        ("rva", hex_rva(Some(w.2))),
                        ("length", Value::Number(w.3 as f64)),
                        ("accepted", Value::Bool(w.4)),
                    ])
                })
                .collect(),
        ),
    ));
    report.push(("contract", contract));
    report.push(("removed", Value::Number(removed as f64)));
    report.push((
        "logs",
        Value::Array(
            run.logs
                .iter()
                .map(|(level, text, _)| {
                    obj(vec![
                        ("level", Value::Number(*level as f64)),
                        ("text", s(text)),
                    ])
                })
                .collect(),
        ),
    ));
    finish(report, errors, warnings)
}

fn print_human(report: &Value) {
    let field = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("-").to_string();
    let game = report.get("game").unwrap();
    println!("game  {} ({})", field(game, "dir"), field(game, "source"));
    for m in game
        .get("modules")
        .and_then(Value::as_array)
        .unwrap_or_default()
    {
        println!("  {}  sha256 {}", field(m, "name"), field(m, "sha256"));
    }
    for name in game
        .get("absent")
        .and_then(Value::as_array)
        .unwrap_or_default()
    {
        println!("  {}  not in this folder", name.as_str().unwrap_or("-"));
    }
    for p in report
        .get("plugins")
        .and_then(Value::as_array)
        .unwrap_or_default()
    {
        let ok = p.get("ok").and_then(Value::as_bool).unwrap_or(false);
        println!();
        println!(
            "{}  {} {}",
            if ok { "PASS" } else { "FAIL" },
            field(p, "id"),
            field(p, "version")
        );
        println!("  dll       {}", field(p, "dll"));
        for site in p.get("sites").and_then(Value::as_array).unwrap_or_default() {
            // A site with no address (a module or class not found) names the module alone.
            let at = match site.get("rva").and_then(Value::as_str) {
                Some(rva) => format!("{}+{rva}", field(site, "module")),
                None => field(site, "module"),
            };
            println!(
                "  site      {:<9} {:<15} {at}  {}",
                field(site, "status"),
                field(site, "call"),
                field(site, "detail")
            );
        }
        for w in p
            .get("writes")
            .and_then(Value::as_array)
            .unwrap_or_default()
        {
            let accepted = w.get("accepted").and_then(Value::as_bool).unwrap_or(false);
            let length = w.get("length").and_then(Value::as_usize).unwrap_or(0);
            println!(
                "  write     {:<9} {:<15} {}+{}  {length} bytes",
                if accepted { "accepted" } else { "refused" },
                field(w, "kind"),
                field(w, "module"),
                field(w, "rva")
            );
        }
        if p.get("contract").is_some() {
            println!("  contract  {}", field(p, "contract"));
        }
        if let Some(Value::Number(removed)) = p.get("removed") {
            println!("  rollback  {removed} write(s) removed");
        }
        for log in p.get("logs").and_then(Value::as_array).unwrap_or_default() {
            let level = match log.get("level").and_then(Value::as_usize) {
                Some(0) => "info",
                Some(1) => "warn",
                Some(2) => "error",
                _ => "debug",
            };
            println!("  log       {level}: {}", field(log, "text"));
        }
        for w in p
            .get("warnings")
            .and_then(Value::as_array)
            .unwrap_or_default()
        {
            println!("  warning   {}", w.as_str().unwrap_or_default());
        }
        for e in p
            .get("errors")
            .and_then(Value::as_array)
            .unwrap_or_default()
        {
            println!("  error     {}", e.as_str().unwrap_or_default());
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().map(String::as_str) == Some("new") {
        args.next();
        std::process::exit(scaffold::run(args));
    }
    let (mut game_dir, mut as_json, mut overrides, mut dlls) =
        (None, false, Vec::new(), Vec::new());
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--game-dir" => game_dir = args.next().map(PathBuf::from),
            "--json" => as_json = true,
            "--set" => match args.next().as_deref().and_then(|s| s.split_once('=')) {
                Some((k, v)) => overrides.push((k.to_string(), v.to_string())),
                None => {
                    eprintln!("--set takes KEY=VALUE\n\n{USAGE}");
                    std::process::exit(2);
                }
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            _ if arg.starts_with("--") => {
                eprintln!("unknown option {arg}\n\n{USAGE}");
                std::process::exit(2);
            }
            _ => dlls.push(PathBuf::from(arg)),
        }
    }
    if dlls.is_empty() {
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    let (dir, source) = match find_game(game_dir.as_deref()) {
        Ok(found) => found,
        Err(e) => {
            eprintln!("defiance-plugin-host: {e}");
            std::process::exit(2);
        }
    };
    match map_modules(&dir) {
        Ok(mapped) => {
            let _ = MODULES.set(mapped);
        }
        Err(e) => {
            eprintln!("defiance-plugin-host: {e}");
            std::process::exit(2);
        }
    }
    let mut api = defiance_loader::test_host::build_api();
    let _ = REAL.set(api);
    api.log = log;
    api.module_base = module_base;
    api.module_size = module_size;
    api.find_pattern = find_pattern;
    api.find_pattern_at = find_pattern_at;
    api.hook = hook;
    api.hook_exact = hook_exact;
    api.hook_call = hook_call;
    api.unhook = real().unhook;
    api.rtti_method = rtti_method;
    api.vtable_slot = vtable_slot;
    api.config_get = config_get;
    api.patch_bytes = patch_bytes;
    host_sites::serve(&api);
    let api: &'static Api = Box::leak(Box::new(api));
    let module_reports = modules()
        .iter()
        .map(|m| {
            let sha = defiance_core::sha256::file(&dir.join(m.name)).unwrap_or_default();
            obj(vec![("name", s(m.name)), ("sha256", s(sha))])
        })
        .collect();
    let absent = OPTIONAL
        .iter()
        .filter(|name| !modules().iter().any(|m| m.name == **name))
        .map(|name| s(*name))
        .collect();
    let plugins: Vec<Value> = dlls
        .iter()
        .enumerate()
        .map(|(i, dll)| {
            let dll = std::fs::canonicalize(dll)
                .map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\")))
                .unwrap_or_else(|_| dll.clone());
            run_plugin(&dll, api, 1000 + i, &overrides)
        })
        .collect();
    let ok = plugins
        .iter()
        .all(|p| p.get("ok").and_then(Value::as_bool) == Some(true));
    let report = obj(vec![
        (
            "game",
            obj(vec![
                ("dir", s(dir.display().to_string())),
                ("source", s(source)),
                ("modules", Value::Array(module_reports)),
                ("absent", Value::Array(absent)),
            ]),
        ),
        ("plugins", Value::Array(plugins)),
        ("ok", Value::Bool(ok)),
    ]);
    if as_json {
        println!("{}", json::render(&report));
    } else {
        print_human(&report);
    }
    std::process::exit(if ok { 0 } else { 1 });
}
