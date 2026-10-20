//! Core service "sites" v1 to v4 ([`defiance_api::SitesV1`],
//! [`defiance_api::SitesV2`], [`defiance_api::SitesV3`],
//! [`defiance_api::SitesV4`], `crates/api/include/defiance_sites.h`): the
//! `defiance-sites` resolver over a loaded module's stock code, for plugins
//! that do not link it (C and C++), and v4's RTTI type check on live objects.
//! Every version shares one set of functions.
//!
//! Each module is copied once, on its first use, through the loader's original
//! view, so a site another plugin has hooked still reads as the game shipped
//! it. Core caches the view during its initialization, while the loader permits
//! these queries, so calls from any thread later read the same stock bytes.
//! Copies stay for the process: game modules do not unload.

use core::ffi::{c_char, c_void, CStr};
use core::ops::Range;
use defiance_api::{
    Api, OriginalV1, SiteAlternativeV1, SitesV1, SitesV2, SitesV3, SitesV4, SYMBOL_AMBIGUOUS,
    SYMBOL_INVALID, SYMBOL_OK, SYMBOL_UNAVAILABLE, SYMBOL_UNKNOWN_NAME,
};
use defiance_core::sites::{FindError, Image};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, OnceLock};

/// How the service finds a module: the loader's lookups and the original view.
struct Loader {
    module_base: unsafe extern "C" fn(name: *const c_char) -> *mut c_void,
    module_size: unsafe extern "C" fn(base: *mut c_void) -> usize,
    original: Option<&'static OriginalV1>,
}

static LOADER: OnceLock<Loader> = OnceLock::new();

/// A module's stock image, keyed by its lowercase name.
struct Module {
    name: String,
    base: usize,
    image: Vec<u8>,
}

static MODULES: Mutex<Vec<&'static Module>> = Mutex::new(Vec::new());

/// Caches what the service needs from the loader. Call during Core's `init`,
/// before registering [`API`].
pub(crate) fn install(api: &Api) {
    let _ = LOADER.set(Loader {
        module_base: api.module_base,
        module_size: api.module_size,
        original: unsafe { defiance_feature_sdk::services::original() },
    });
}

/// The stock image of the loaded module `name`, copied on first use; `None`
/// when no such module is loaded or its code is unreadable.
fn module(name: &str) -> Option<&'static Module> {
    let name = name.to_ascii_lowercase();
    let mut modules = MODULES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = modules.iter().find(|m| m.name == name) {
        return Some(found);
    }
    let loader = LOADER.get()?;
    let c_name = std::ffi::CString::new(name.as_str()).ok()?;
    let base = unsafe { (loader.module_base)(c_name.as_ptr()) };
    if base.is_null() {
        return None;
    }
    let size = unsafe { (loader.module_size)(base) };
    if size == 0 {
        return None;
    }
    let image = crate::plan::original_image_from(base.cast(), size, loader.original)?;
    let found: &'static Module = Box::leak(Box::new(Module {
        name,
        base: base as usize,
        image,
    }));
    modules.push(found);
    Some(found)
}

/// Adds a synthetic module, for tests without a game.
#[cfg(test)]
fn insert(name: &str, base: usize, image: Vec<u8>) {
    let mut modules = MODULES.lock().unwrap();
    modules.retain(|m| m.name != name);
    modules.push(Box::leak(Box::new(Module {
        name: name.to_owned(),
        base,
        image,
    })));
}

/// `text` as UTF-8, or `None` for a null pointer or other bytes.
unsafe fn text<'a>(text: *const c_char) -> Option<&'a str> {
    if text.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(text) }.to_str().ok()
}

/// Runs `body` over the module named by `module`, mapping a null or non-UTF-8
/// name to `SYMBOL_INVALID`, an unloaded module to `SYMBOL_UNKNOWN_NAME` and a
/// panic to `SYMBOL_INVALID`, so none crosses the C boundary.
unsafe fn with_module(module: *const c_char, body: impl FnOnce(Image<'_>) -> u32) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(name) = (unsafe { text(module) }) else {
            return SYMBOL_INVALID;
        };
        let Some(found) = self::module(name) else {
            return SYMBOL_UNKNOWN_NAME;
        };
        body(Image {
            image: &found.image,
            base: found.base,
        })
    }))
    .unwrap_or(SYMBOL_INVALID)
}

/// Whether `rva..rva + len` lies inside `image`.
fn inside(image: &Image<'_>, rva: usize, len: usize) -> bool {
    rva.checked_add(len)
        .is_some_and(|end| end <= image.image.len())
}

/// Writes `value` through `out`, which the caller checked is not null.
unsafe fn put(out: *mut usize, value: usize) -> u32 {
    unsafe { out.write(value) };
    SYMBOL_OK
}

unsafe extern "C" fn find(
    module: *const c_char,
    alternatives: *const SiteAlternativeV1,
    count: usize,
    out_rva: *mut usize,
    out_index: *mut usize,
) -> u32 {
    unsafe {
        with_module(module, |image| {
            if alternatives.is_null() || out_rva.is_null() || count == 0 {
                return SYMBOL_INVALID;
            }
            let given = core::slice::from_raw_parts(alternatives, count);
            let mut parsed = Vec::with_capacity(count);
            for alternative in given {
                let Some(pattern) = text(alternative.pattern) else {
                    return SYMBOL_INVALID;
                };
                parsed.push((pattern, alternative.offset));
            }
            match image.find_any(&parsed) {
                Ok((rva, index)) => {
                    if !out_index.is_null() {
                        out_index.write(index);
                    }
                    put(out_rva, rva)
                }
                Err(FindError::Pattern(..)) => SYMBOL_INVALID,
                Err(FindError::NotFound) => SYMBOL_UNAVAILABLE,
                Err(FindError::Ambiguous(_)) => SYMBOL_AMBIGUOUS,
            }
        })
    }
}

/// The target of the `e8`/`e9 rel32` at `rva`, with `call_only` refusing `e9`.
unsafe fn branch(module: *const c_char, rva: usize, out_rva: *mut usize, call_only: bool) -> u32 {
    unsafe {
        with_module(module, |image| {
            if out_rva.is_null() || !inside(&image, rva, 5) {
                return SYMBOL_INVALID;
            }
            if call_only && image.image[rva] != 0xe8 {
                return SYMBOL_UNAVAILABLE;
            }
            match image.branch_target(rva) {
                Some(target) => put(out_rva, target),
                None => SYMBOL_UNAVAILABLE,
            }
        })
    }
}

unsafe extern "C" fn call_target(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32 {
    unsafe { branch(module, rva, out_rva, true) }
}

unsafe extern "C" fn branch_target(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32 {
    unsafe { branch(module, rva, out_rva, false) }
}

unsafe extern "C" fn rip_target(
    module: *const c_char,
    field: usize,
    next: usize,
    out_rva: *mut usize,
) -> u32 {
    unsafe {
        with_module(module, |image| {
            if out_rva.is_null() || !inside(&image, field, 4) {
                return SYMBOL_INVALID;
            }
            match image.rip_target(field, next) {
                Some(target) => put(out_rva, target),
                None => SYMBOL_INVALID,
            }
        })
    }
}

unsafe extern "C" fn expect(
    module: *const c_char,
    rva: usize,
    bytes: *const u8,
    len: usize,
) -> u32 {
    unsafe {
        with_module(module, |image| {
            if bytes.is_null() || !inside(&image, rva, len) {
                return SYMBOL_INVALID;
            }
            if image.starts_with(rva, core::slice::from_raw_parts(bytes, len)) {
                SYMBOL_OK
            } else {
                SYMBOL_UNAVAILABLE
            }
        })
    }
}

/// The one primary vtable of `class`, as a status on failure.
fn primary(image: &Image<'_>, class: &str) -> Result<defiance_core::rtti::Vtable, u32> {
    let mut found = image.primary_vtables(class);
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(SYMBOL_UNAVAILABLE),
        _ => Err(SYMBOL_AMBIGUOUS),
    }
}

unsafe extern "C" fn primary_vtable(
    module: *const c_char,
    class: *const c_char,
    out_rva: *mut usize,
    out_count: *mut usize,
) -> u32 {
    unsafe {
        with_module(module, |image| {
            let Some(class) = text(class) else {
                return SYMBOL_INVALID;
            };
            if out_rva.is_null() {
                return SYMBOL_INVALID;
            }
            match primary(&image, class) {
                Ok(vtable) => {
                    if !out_count.is_null() {
                        out_count.write(vtable.methods.len());
                    }
                    put(out_rva, vtable.methods_at)
                }
                Err(status) => status,
            }
        })
    }
}

unsafe extern "C" fn vtable_method(
    module: *const c_char,
    class: *const c_char,
    slot: usize,
    out_rva: *mut usize,
) -> u32 {
    unsafe {
        with_module(module, |image| {
            let Some(class) = text(class) else {
                return SYMBOL_INVALID;
            };
            if out_rva.is_null() {
                return SYMBOL_INVALID;
            }
            match primary(&image, class) {
                Ok(vtable) => match vtable.methods.get(slot) {
                    Some(&method) => put(out_rva, method),
                    None => SYMBOL_UNAVAILABLE,
                },
                Err(status) => status,
            }
        })
    }
}

unsafe extern "C" fn read(module: *const c_char, rva: usize, out: *mut u8, len: usize) -> u32 {
    unsafe {
        with_module(module, |image| {
            if out.is_null() || !inside(&image, rva, len) {
                return SYMBOL_INVALID;
            }
            core::ptr::copy_nonoverlapping(image.image[rva..].as_ptr(), out, len);
            SYMBOL_OK
        })
    }
}

unsafe extern "C" fn function_of(
    module: *const c_char,
    rva: usize,
    out_begin: *mut usize,
    out_end: *mut usize,
    out_entry: *mut usize,
) -> u32 {
    unsafe {
        with_module(module, |image| {
            if out_begin.is_null() || out_end.is_null() || !inside(&image, rva, 1) {
                return SYMBOL_INVALID;
            }
            let Some(function) = image.function_of(rva) else {
                return SYMBOL_UNAVAILABLE;
            };
            if !out_entry.is_null() {
                out_entry.write(function.entry);
            }
            out_end.write(function.end);
            put(out_begin, function.begin)
        })
    }
}

/// `begin..end` as a range to scan: `None` (every executable section) for
/// `0..0`, and `Err` when it is backwards or runs past the image.
fn range(image: &Image<'_>, begin: usize, end: usize) -> Result<Option<Range<usize>>, u32> {
    match (begin, end) {
        (0, 0) => Ok(None),
        _ if begin > end || end > image.image.len() => Err(SYMBOL_INVALID),
        _ => Ok(Some(begin..end)),
    }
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
    unsafe {
        with_module(module, |image| {
            if out_count.is_null() || (out_rvas.is_null() && capacity != 0) {
                return SYMBOL_INVALID;
            }
            let within = match range(&image, begin, end) {
                Ok(within) => within,
                Err(status) => return status,
            };
            let found = image.calls_to(target, within);
            for (i, &call) in found.iter().take(capacity).enumerate() {
                out_rvas.add(i).write(call);
            }
            put(out_count, found.len())
        })
    }
}

unsafe extern "C" fn first_call(
    module: *const c_char,
    begin: usize,
    end: usize,
    pattern: *const c_char,
    out_call: *mut usize,
    out_target: *mut usize,
) -> u32 {
    unsafe {
        with_module(module, |image| {
            if out_call.is_null() || out_target.is_null() {
                return SYMBOL_INVALID;
            }
            let Some(pattern) = text(pattern) else {
                return SYMBOL_INVALID;
            };
            let Ok(pattern) = defiance_core::pattern::parse(pattern) else {
                return SYMBOL_INVALID;
            };
            if pattern.is_empty() {
                return SYMBOL_INVALID;
            }
            let within = match range(&image, begin, end) {
                Ok(within) => within,
                Err(status) => return status,
            };
            match image.first_call_matching(within, &pattern) {
                Some((call, target)) => {
                    out_target.write(target);
                    put(out_call, call)
                }
                None => SYMBOL_UNAVAILABLE,
            }
        })
    }
}

unsafe extern "C" fn find_export(
    module: *const c_char,
    name: *const c_char,
    out_rva: *mut usize,
) -> u32 {
    unsafe {
        with_module(module, |image| {
            if out_rva.is_null() {
                return SYMBOL_INVALID;
            }
            let Some(name) = text(name) else {
                return SYMBOL_INVALID;
            };
            match image.export(name) {
                Ok(rva) => put(out_rva, rva),
                Err(_) => SYMBOL_UNAVAILABLE,
            }
        })
    }
}

unsafe extern "C" fn type_descriptor(
    module: *const c_char,
    class: *const c_char,
    out_rva: *mut usize,
) -> u32 {
    unsafe {
        with_module(module, |image| {
            if out_rva.is_null() {
                return SYMBOL_INVALID;
            }
            let Some(class) = text(class) else {
                return SYMBOL_INVALID;
            };
            match image.type_descriptors(class)[..] {
                [] => SYMBOL_UNAVAILABLE,
                [rva] => put(out_rva, rva),
                _ => SYMBOL_AMBIGUOUS,
            }
        })
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn VirtualQuery(
        address: *const c_void,
        info: *mut MemoryBasicInformation,
        length: usize,
    ) -> usize;
}

#[repr(C)]
struct MemoryBasicInformation {
    base: *mut c_void,
    allocation_base: *mut c_void,
    allocation_protect: u32,
    partition_id: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

/// Reads live process memory for [`cast`], asking `VirtualQuery` first so an
/// unmapped, guard or no-access page refuses the read instead of faulting.
/// The regions it has found readable stay cached for one cast. A check is not
/// a lock: memory freed between the check and the copy still faults, so a
/// caller passes objects it knows are alive.
#[derive(Default)]
struct Live {
    readable: Vec<Range<usize>>,
}

impl Live {
    fn read(&mut self, at: usize, out: &mut [u8]) -> bool {
        let Some(end) = at.checked_add(out.len()) else {
            return false;
        };
        let mut from = at;
        while from < end {
            match self.region(from) {
                Some(region) => from = region.end,
                None => return false,
            }
        }
        unsafe { core::ptr::copy_nonoverlapping(at as *const u8, out.as_mut_ptr(), out.len()) };
        true
    }

    /// The committed, readable region holding `at`.
    fn region(&mut self, at: usize) -> Option<Range<usize>> {
        if let Some(found) = self.readable.iter().find(|r| r.contains(&at)) {
            return Some(found.clone());
        }
        let mut info = core::mem::MaybeUninit::<MemoryBasicInformation>::uninit();
        let size = core::mem::size_of::<MemoryBasicInformation>();
        if unsafe { VirtualQuery(at as *const c_void, info.as_mut_ptr(), size) } != size {
            return None;
        }
        let info = unsafe { info.assume_init() };
        // MEM_COMMIT, no PAGE_GUARD, and a protection that allows reading
        let readable = info.state == 0x1000
            && info.protect & 0x100 == 0
            && matches!(info.protect & 0xff, 0x02 | 0x04 | 0x08 | 0x20 | 0x40 | 0x80);
        if !readable {
            return None;
        }
        let start = info.base as usize;
        let region = start..start.checked_add(info.region_size)?;
        self.readable.push(region.clone());
        Some(region)
    }
}

unsafe extern "C" fn cast(
    object: *const c_void,
    class: *const c_char,
    out_object: *mut *mut c_void,
) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        if object.is_null() || out_object.is_null() {
            return SYMBOL_INVALID;
        }
        let Some(class) = (unsafe { text(class) }) else {
            return SYMBOL_INVALID;
        };
        let mut live = Live::default();
        let mut read = |at: usize, out: &mut [u8]| live.read(at, out);
        match defiance_sites::rtti::cast(&mut read, object as usize, class) {
            Ok(at) => {
                unsafe { out_object.write(at as *mut c_void) };
                SYMBOL_OK
            }
            Err(defiance_sites::rtti::CastError::Ambiguous) => SYMBOL_AMBIGUOUS,
            Err(_) => SYMBOL_UNAVAILABLE,
        }
    }))
    .unwrap_or(SYMBOL_INVALID)
}

/// The table Core registers as "sites" v1.
pub(crate) static API: SitesV1 = SitesV1 {
    find,
    call_target,
    branch_target,
    rip_target,
    expect,
    primary_vtable,
    vtable_method,
    read,
};

/// The table Core registers as "sites" v2: v1's functions, then the function
/// and call lookups.
pub(crate) static API_V2: SitesV2 = SitesV2 {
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

/// The table Core registers as "sites" v3: v2's functions, then export lookup.
pub(crate) static API_V3: SitesV3 = SitesV3 {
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

/// The table Core registers as "sites" v4: v3's functions, then the type
/// checks.
pub(crate) static API_V4: SitesV4 = SitesV4 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use core::ptr::{null, null_mut};

    /// Adds the synthetic module `name` holding `image`.
    fn synthetic(name: &CStr, image: Vec<u8>) {
        insert(name.to_str().unwrap(), 0x1_8000_0000, image);
    }

    fn alternative(pattern: &CStr, offset: usize) -> SiteAlternativeV1 {
        SiteAlternativeV1 {
            pattern: pattern.as_ptr(),
            offset,
        }
    }

    #[test]
    fn find_reports_one_place_and_its_alternative() {
        let mut image = vec![0u8; 64];
        image[10..14].copy_from_slice(&[0x48, 0x8b, 0xc4, 0x55]);
        image[30..33].copy_from_slice(&[0x11, 0x22, 0x33]);
        image[40..43].copy_from_slice(&[0x11, 0x22, 0x33]);
        synthetic(c"find.dll", image);
        let (mut rva, mut index) = (0, 0);
        let alts = [alternative(c"aa bb", 0), alternative(c"48 8b ?? 55", 2)];
        let status = unsafe { find(c"find.dll".as_ptr(), alts.as_ptr(), 2, &mut rva, &mut index) };
        assert_eq!((status, rva, index), (SYMBOL_OK, 12, 1));
        // the same place from two alternatives counts once
        let alts = [alternative(c"8b c4", 1), alternative(c"48 8b", 2)];
        let status = unsafe { find(c"find.dll".as_ptr(), alts.as_ptr(), 2, &mut rva, null_mut()) };
        assert_eq!((status, rva), (SYMBOL_OK, 12));
        let alts = [alternative(c"11 22 33", 0)];
        let mut untouched = 99;
        let status = unsafe {
            find(
                c"find.dll".as_ptr(),
                alts.as_ptr(),
                1,
                &mut untouched,
                null_mut(),
            )
        };
        assert_eq!((status, untouched), (SYMBOL_AMBIGUOUS, 99));
        let alts = [alternative(c"de ad be ef", 0)];
        let status = unsafe { find(c"find.dll".as_ptr(), alts.as_ptr(), 1, &mut rva, null_mut()) };
        assert_eq!(status, SYMBOL_UNAVAILABLE);
        let alts = [alternative(c"zz", 0)];
        let status = unsafe { find(c"find.dll".as_ptr(), alts.as_ptr(), 1, &mut rva, null_mut()) };
        assert_eq!(status, SYMBOL_INVALID);
        let alts = [SiteAlternativeV1 {
            pattern: null(),
            offset: 0,
        }];
        let status = unsafe { find(c"find.dll".as_ptr(), alts.as_ptr(), 1, &mut rva, null_mut()) };
        assert_eq!(status, SYMBOL_INVALID);
        let status = unsafe { find(c"find.dll".as_ptr(), null(), 0, &mut rva, null_mut()) };
        assert_eq!(status, SYMBOL_INVALID);
    }

    #[test]
    fn an_unloaded_or_unnamed_module_is_refused() {
        let mut rva = 0;
        assert_eq!(
            unsafe { read(c"absent.dll".as_ptr(), 0, &mut 0u8, 1) },
            SYMBOL_UNKNOWN_NAME
        );
        assert_eq!(unsafe { call_target(null(), 0, &mut rva) }, SYMBOL_INVALID);
    }

    #[test]
    fn module_names_ignore_case() {
        synthetic(c"case.dll", vec![7; 8]);
        let mut byte = 0u8;
        assert_eq!(
            unsafe { read(c"CASE.DLL".as_ptr(), 3, &mut byte, 1) },
            SYMBOL_OK
        );
        assert_eq!(byte, 7);
    }

    #[test]
    fn branches_decode_calls_and_jumps() {
        let mut image = vec![0x90u8; 64];
        image[16..21].copy_from_slice(&[0xe8, 0x0b, 0, 0, 0]); // call 32
        image[24..29].copy_from_slice(&[0xe9, 0xf6, 0xff, 0xff, 0xff]); // jmp 19
        synthetic(c"branch.dll", image);
        let m = c"branch.dll".as_ptr();
        let mut rva = 0;
        assert_eq!(unsafe { call_target(m, 16, &mut rva) }, SYMBOL_OK);
        assert_eq!(rva, 32);
        assert_eq!(unsafe { call_target(m, 24, &mut rva) }, SYMBOL_UNAVAILABLE);
        assert_eq!(unsafe { branch_target(m, 24, &mut rva) }, SYMBOL_OK);
        assert_eq!(rva, 19);
        assert_eq!(unsafe { branch_target(m, 0, &mut rva) }, SYMBOL_UNAVAILABLE);
        assert_eq!(unsafe { branch_target(m, 62, &mut rva) }, SYMBOL_INVALID);
        assert_eq!(unsafe { branch_target(m, 16, null_mut()) }, SYMBOL_INVALID);
    }

    #[test]
    fn rip_targets_add_the_displacement_to_the_next_instruction() {
        let mut image = vec![0u8; 32];
        image[3..7].copy_from_slice(&0x100i32.to_le_bytes());
        image[10..14].copy_from_slice(&(-4i32).to_le_bytes());
        synthetic(c"rip.dll", image);
        let m = c"rip.dll".as_ptr();
        let mut rva = 0;
        assert_eq!(unsafe { rip_target(m, 3, 7, &mut rva) }, SYMBOL_OK);
        assert_eq!(rva, 0x107);
        assert_eq!(unsafe { rip_target(m, 10, 14, &mut rva) }, SYMBOL_OK);
        assert_eq!(rva, 10);
        assert_eq!(unsafe { rip_target(m, 30, 34, &mut rva) }, SYMBOL_INVALID);
    }

    #[test]
    fn expect_and_read_check_bounds() {
        synthetic(c"bytes.dll", vec![0x40, 0x53, 0x48, 0x83, 0xec, 0x20]);
        let m = c"bytes.dll".as_ptr();
        let prologue = [0x40u8, 0x53];
        assert_eq!(unsafe { expect(m, 0, prologue.as_ptr(), 2) }, SYMBOL_OK);
        assert_eq!(
            unsafe { expect(m, 1, prologue.as_ptr(), 2) },
            SYMBOL_UNAVAILABLE
        );
        assert_eq!(
            unsafe { expect(m, 5, prologue.as_ptr(), 2) },
            SYMBOL_INVALID
        );
        assert_eq!(unsafe { expect(m, 0, null(), 2) }, SYMBOL_INVALID);
        let mut out = [0u8; 4];
        assert_eq!(unsafe { read(m, 2, out.as_mut_ptr(), 4) }, SYMBOL_OK);
        assert_eq!(u32::from_le_bytes(out), 0x20ec_8348);
        assert_eq!(unsafe { read(m, 3, out.as_mut_ptr(), 4) }, SYMBOL_INVALID);
        assert_eq!(
            unsafe { read(m, usize::MAX, out.as_mut_ptr(), 2) },
            SYMBOL_INVALID
        );
    }

    #[test]
    fn missing_classes_are_unavailable() {
        synthetic(c"rtti.dll", vec![0; 256]);
        let m = c"rtti.dll".as_ptr();
        let mut rva = 0;
        let class = c".?AVWidget@@".as_ptr();
        assert_eq!(
            unsafe { primary_vtable(m, class, &mut rva, null_mut()) },
            SYMBOL_UNAVAILABLE
        );
        assert_eq!(
            unsafe { vtable_method(m, class, 0, &mut rva) },
            SYMBOL_UNAVAILABLE
        );
        assert_eq!(
            unsafe { vtable_method(m, null(), 0, &mut rva) },
            SYMBOL_INVALID
        );
    }

    /// Writes `call rel32` to `target` at `at`.
    fn call(image: &mut [u8], at: usize, target: usize) {
        image[at] = 0xe8;
        let rel = target as i64 - (at as i64 + 5);
        image[at + 1..at + 5].copy_from_slice(&(rel as i32).to_le_bytes());
    }

    #[test]
    fn calls_report_the_true_count_and_fill_what_fits() {
        let mut image = vec![0x90u8; 0x100];
        call(&mut image, 0x10, 0x80);
        call(&mut image, 0x20, 0x80);
        call(&mut image, 0x30, 0x80);
        call(&mut image, 0x40, 0xa0);
        image[0x80..0x82].copy_from_slice(&[0x40, 0x53]);
        image[0xa0..0xa2].copy_from_slice(&[0x48, 0x89]);
        synthetic(c"calls.dll", image);
        let m = c"calls.dll".as_ptr();
        let mut count = 0;
        assert_eq!(
            unsafe { calls(m, 0x80, 0, 0x60, null_mut(), 0, &mut count) },
            SYMBOL_OK
        );
        assert_eq!(count, 3);
        let mut out = [0usize; 2];
        assert_eq!(
            unsafe { calls(m, 0x80, 0, 0x60, out.as_mut_ptr(), 2, &mut count) },
            SYMBOL_OK
        );
        assert_eq!((count, out), (3, [0x10, 0x20]));
        let mut out = [0usize; 4];
        assert_eq!(
            unsafe { calls(m, 0x80, 0x15, 0x60, out.as_mut_ptr(), 4, &mut count) },
            SYMBOL_OK
        );
        assert_eq!((count, &out[..2]), (2, &[0x20, 0x30][..]));
        assert_eq!(
            unsafe { calls(m, 0x81, 0, 0x60, out.as_mut_ptr(), 4, &mut count) },
            SYMBOL_OK
        );
        assert_eq!(count, 0);
        assert_eq!(
            unsafe { calls(m, 0x80, 0x60, 0x10, out.as_mut_ptr(), 4, &mut count) },
            SYMBOL_INVALID
        );
        assert_eq!(
            unsafe { calls(m, 0x80, 0, 0x101, out.as_mut_ptr(), 4, &mut count) },
            SYMBOL_INVALID
        );
        assert_eq!(
            unsafe { calls(m, 0x80, 0, 0x60, null_mut(), 1, &mut count) },
            SYMBOL_INVALID
        );
        assert_eq!(
            unsafe { calls(m, 0x80, 0, 0x60, out.as_mut_ptr(), 4, null_mut()) },
            SYMBOL_INVALID
        );

        let (mut at, mut target) = (0, 0);
        assert_eq!(
            unsafe { first_call(m, 0, 0x60, c"48 ??".as_ptr(), &mut at, &mut target) },
            SYMBOL_OK
        );
        assert_eq!((at, target), (0x40, 0xa0));
        assert_eq!(
            unsafe { first_call(m, 0, 0x40, c"48 ??".as_ptr(), &mut at, &mut target) },
            SYMBOL_UNAVAILABLE
        );
        assert_eq!(
            unsafe { first_call(m, 0, 0x60, c"zz".as_ptr(), &mut at, &mut target) },
            SYMBOL_INVALID
        );
        assert_eq!(
            unsafe { first_call(m, 0, 0x60, c"".as_ptr(), &mut at, &mut target) },
            SYMBOL_INVALID
        );
        assert_eq!(
            unsafe { first_call(m, 0, 0x60, null(), &mut at, &mut target) },
            SYMBOL_INVALID
        );
    }

    #[test]
    fn function_of_refuses_an_image_without_an_unwind_table() {
        synthetic(c"leaf.dll", vec![0x90; 64]);
        let m = c"leaf.dll".as_ptr();
        let (mut begin, mut end) = (0, 0);
        assert_eq!(
            unsafe { function_of(m, 8, &mut begin, &mut end, null_mut()) },
            SYMBOL_UNAVAILABLE
        );
        assert_eq!(
            unsafe { function_of(m, 64, &mut begin, &mut end, null_mut()) },
            SYMBOL_INVALID
        );
        assert_eq!(
            unsafe { function_of(m, 8, null_mut(), &mut end, null_mut()) },
            SYMBOL_INVALID
        );
    }

    /// The visual-swap function (`plugins/weapon-drops/src/sites.rs`) on the
    /// reference build: its first call, at +0x17, is found by the function,
    /// call and first-call lookups, through the crate and through the service.
    #[test]
    fn reference_calls_match_a_known_caller() {
        const VISUAL_SWAP: &str = "40534881ecd0000000488bda4c8bd9488bd1488d4c2420e8????????";
        let mut checked = false;
        for dll in ["game.dll", "logic.dll"] {
            let Some(mapped) = defiance_core::sites::reference("gog/2025-12-23", dll) else {
                return;
            };
            let direct = Image::mapped(&mapped);
            let Ok(function) = direct.find_any(&[(VISUAL_SWAP, 0)]).map(|(rva, _)| rva) else {
                continue;
            };
            checked = true;
            let site = function + 0x17;
            let target = direct.branch_target(site).unwrap();
            let found = direct.function_of(site).unwrap();
            assert_eq!((found.begin, found.entry), (function, function));
            assert!(found.end > site);
            assert!(direct.calls_to(target, None).contains(&site));
            assert_eq!(
                direct.calls_to(target, Some(function..found.end)),
                vec![site]
            );
            let code: String = direct.image[target..target + 8]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let pattern = defiance_core::pattern::parse(&code).unwrap();
            assert_eq!(
                direct.first_call_matching(Some(function..found.end), &pattern),
                Some((site, target))
            );

            let module = format!("reference-calls-{dll}");
            insert(&module, mapped.base, mapped.image.clone());
            let m = std::ffi::CString::new(module).unwrap();
            let m = m.as_ptr();
            let (mut begin, mut end, mut entry) = (0, 0, 0);
            assert_eq!(
                unsafe { function_of(m, site, &mut begin, &mut end, &mut entry) },
                SYMBOL_OK
            );
            assert_eq!((begin, end, entry), (found.begin, found.end, found.entry));
            let (mut out, mut count) = ([0usize; 4], 0);
            assert_eq!(
                unsafe { calls(m, target, begin, end, out.as_mut_ptr(), 4, &mut count) },
                SYMBOL_OK
            );
            assert_eq!((count, out[0]), (1, site));
            let pattern = std::ffi::CString::new(code).unwrap();
            let (mut at, mut to) = (0, 0);
            assert_eq!(
                unsafe { first_call(m, begin, end, pattern.as_ptr(), &mut at, &mut to) },
                SYMBOL_OK
            );
            assert_eq!((at, to), (site, target));
        }
        assert!(checked, "the visual-swap signature matches neither module");
    }

    /// A chained entry on the reference build reports its parent's start as
    /// the entry, and the parent is its own entry.
    #[test]
    fn reference_chained_entries_lead_to_their_parent() {
        let Some(mapped) = defiance_core::sites::reference("gog/2025-12-23", "logic.dll") else {
            return;
        };
        let image = Image::mapped(&mapped);
        let chained = defiance_core::sites::code_ranges(image.image)
            .into_iter()
            .flat_map(|(start, end)| (start..end).step_by(64))
            .filter_map(|rva| image.function_of(rva))
            .find(|f| f.entry != f.begin)
            .expect("logic.dll has chained unwind entries");
        assert!(chained.begin <= chained.end);
        let parent = image.function_of(chained.entry).unwrap();
        assert_eq!((parent.begin, parent.entry), (chained.entry, chained.entry));
    }

    /// The service agrees with `defiance-sites` on the reference build.
    #[test]
    fn reference_vtables_match_the_crate() {
        for (dll, class, slot) in [
            ("game.dll", c".?AVGameMenu@Leonardo@@", 7),
            ("logic.dll", c".?AVAiFacet@Leonardo@@", 12),
            ("logic.dll", c".?AVAiFacet@Leonardo@@", 13),
        ] {
            let Some(mapped) = defiance_core::sites::reference("gog/2025-12-23", dll) else {
                return;
            };
            let direct = Image::mapped(&mapped);
            let module = format!("reference-{dll}");
            insert(&module, mapped.base, mapped.image.clone());
            let m = std::ffi::CString::new(module).unwrap();
            let name = class.to_str().unwrap();
            let (mut rva, mut count) = (0, 0);
            assert_eq!(
                unsafe { primary_vtable(m.as_ptr(), class.as_ptr(), &mut rva, &mut count) },
                SYMBOL_OK,
                "{name}"
            );
            let vtable = direct.primary_vtable(name).unwrap();
            assert_eq!((rva, count), (vtable.methods_at, vtable.methods.len()));
            assert_eq!(
                unsafe { vtable_method(m.as_ptr(), class.as_ptr(), slot, &mut rva) },
                SYMBOL_OK
            );
            assert_eq!(
                rva,
                direct.method(name, slot).unwrap(),
                "{name} slot {slot}"
            );
        }
    }

    #[test]
    fn type_descriptors_need_one_exact_name() {
        let mut image = vec![0u8; 0x100];
        image[0x10..0x10 + 7].copy_from_slice(b".?AVW@@");
        image[0x50..0x50 + 7].copy_from_slice(b".?AVT@@");
        image[0x90..0x90 + 7].copy_from_slice(b".?AVT@@");
        synthetic(c"descriptors.dll", image);
        let m = c"descriptors.dll".as_ptr();
        let mut rva = 0;
        assert_eq!(
            unsafe { type_descriptor(m, c".?AVW@@".as_ptr(), &mut rva) },
            SYMBOL_OK
        );
        assert_eq!(rva, 0);
        assert_eq!(
            unsafe { type_descriptor(m, c".?AVT@@".as_ptr(), &mut rva) },
            SYMBOL_AMBIGUOUS
        );
        assert_eq!(
            unsafe { type_descriptor(m, c".?AVX@@".as_ptr(), &mut rva) },
            SYMBOL_UNAVAILABLE
        );
        assert_eq!(
            unsafe { type_descriptor(m, null(), &mut rva) },
            SYMBOL_INVALID
        );
        assert_eq!(
            unsafe { type_descriptor(m, c".?AVW@@".as_ptr(), null_mut()) },
            SYMBOL_INVALID
        );
    }

    /// A class `W` laid out in live memory as MSVC lays out its RTTI, with a
    /// `W` at byte 0xc0 and, at 0xd0, an object whose vtable is unmapped.
    fn live_class() -> Vec<u64> {
        let mut words = vec![0u64; 32];
        let base = words.as_ptr() as usize;
        let bytes: &mut [u8] =
            unsafe { core::slice::from_raw_parts_mut(words.as_mut_ptr().cast(), 0x100) };
        let mut put32 = |at: usize, value: u32| {
            bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        };
        // hierarchy at 0x40: one base, its descriptor at 0x60
        put32(0x48, 1);
        put32(0x4c, 0x50);
        put32(0x50, 0x60);
        put32(0x6c, u32::MAX);
        // complete object locator at 0x80
        put32(0x80, 1);
        put32(0x90, 0x40);
        put32(0x94, 0x80);
        bytes[0x10..0x10 + 7].copy_from_slice(b".?AVW@@");
        bytes[0xa0..0xa8].copy_from_slice(&((base + 0x80) as u64).to_le_bytes());
        bytes[0xc0..0xc8].copy_from_slice(&((base + 0xa8) as u64).to_le_bytes());
        bytes[0xd0..0xd8].copy_from_slice(&0x10u64.to_le_bytes());
        words
    }

    #[test]
    fn cast_checks_live_objects_without_faulting() {
        let words = live_class();
        let object = unsafe { words.as_ptr().cast::<u8>().add(0xc0) }.cast::<c_void>();
        let mut out = null_mut();
        assert_eq!(
            unsafe { cast(object, c".?AVW@@".as_ptr(), &mut out) },
            SYMBOL_OK
        );
        assert_eq!(out.cast_const(), object);
        assert_eq!(
            unsafe { cast(object, c".?AVX@@".as_ptr(), &mut out) },
            SYMBOL_UNAVAILABLE
        );
        // a vtable in unmapped memory, and an object there itself
        let dangling = unsafe { words.as_ptr().cast::<u8>().add(0xd0) }.cast::<c_void>();
        assert_eq!(
            unsafe { cast(dangling, c".?AVW@@".as_ptr(), &mut out) },
            SYMBOL_UNAVAILABLE
        );
        assert_eq!(
            unsafe { cast(0x10 as *const c_void, c".?AVW@@".as_ptr(), &mut out) },
            SYMBOL_UNAVAILABLE
        );
        assert_eq!(
            unsafe { cast(null(), c".?AVW@@".as_ptr(), &mut out) },
            SYMBOL_INVALID
        );
        assert_eq!(unsafe { cast(object, null(), &mut out) }, SYMBOL_INVALID);
        assert_eq!(
            unsafe { cast(object, c".?AVW@@".as_ptr(), null_mut()) },
            SYMBOL_INVALID
        );
    }

    /// On the reference build, the service finds `AiFacet`'s one type
    /// descriptor, and an object whose vtable is `AiFacet`'s casts to it
    /// through the module's real class hierarchy.
    #[test]
    fn reference_casts_follow_the_real_hierarchy() {
        const CLASS: &str = ".?AVAiFacet@Leonardo@@";
        let Some(mapped) = defiance_core::sites::reference("gog/2025-12-23", "logic.dll") else {
            return;
        };
        let direct = Image::mapped(&mapped);
        insert(
            "reference-cast-logic.dll",
            mapped.base,
            mapped.image.clone(),
        );
        let mut rva = 0;
        assert_eq!(
            unsafe {
                type_descriptor(
                    c"reference-cast-logic.dll".as_ptr(),
                    c".?AVAiFacet@Leonardo@@".as_ptr(),
                    &mut rva,
                )
            },
            SYMBOL_OK
        );
        assert_eq!(direct.type_descriptors(CLASS), vec![rva]);
        let vtable = direct.primary_vtable(CLASS).unwrap();
        // one object just past the image, holding the vtable pointer
        let object = mapped.base + mapped.image.len() + 0x100;
        let mut read = |at: usize, out: &mut [u8]| {
            if at == object && out.len() == 8 {
                out.copy_from_slice(&((mapped.base + vtable.methods_at) as u64).to_le_bytes());
                return true;
            }
            match at.checked_sub(mapped.base) {
                Some(rva) if rva + out.len() <= mapped.image.len() => {
                    out.copy_from_slice(&mapped.image[rva..rva + out.len()]);
                    true
                }
                _ => false,
            }
        };
        use defiance_sites::rtti::{cast, CastError};
        assert_eq!(cast(&mut read, object, CLASS), Ok(object));
        assert_eq!(
            cast(&mut read, object, ".?AVGameMenu@Leonardo@@"),
            Err(CastError::NotA)
        );
    }

    #[test]
    fn exports_need_a_name_and_an_export_table() {
        synthetic(c"noexports.dll", vec![0x90; 64]);
        let m = c"noexports.dll".as_ptr();
        let mut rva = 0;
        assert_eq!(
            unsafe { find_export(m, c"Aim".as_ptr(), &mut rva) },
            SYMBOL_UNAVAILABLE
        );
        assert_eq!(unsafe { find_export(m, null(), &mut rva) }, SYMBOL_INVALID);
        assert_eq!(
            unsafe { find_export(m, c"Aim".as_ptr(), null_mut()) },
            SYMBOL_INVALID
        );
        assert_eq!(
            unsafe { find_export(c"absent.dll".as_ptr(), c"Aim".as_ptr(), &mut rva) },
            SYMBOL_UNKNOWN_NAME
        );
    }

    /// `world2.dll` exports its IK classes' members by decorated name on every
    /// build that ships it; the service resolves them as the crate does, and
    /// the constructor's first write is the vtable it exports.
    #[test]
    fn reference_world2_exports_resolve() {
        const VTABLE: &str = "??_7RotationLimitAimLock@IK@World2@Galileo@@6B@";
        const NAMES: [&str; 4] = [
            VTABLE,
            "??0RotationLimitAimLock@IK@World2@Galileo@@QEAA@XZ",
            "?setTarget@RotationLimitAimLock@IK@World2@Galileo@@QEAAXV?$shared_ptr@VINode@World2@Galileo@@@std@@@Z",
            "?applyLimit@RotationLimitAimLock@IK@World2@Galileo@@UEAAXXZ",
        ];
        for (build, mapped) in defiance_core::sites::reference_world2() {
            let direct = Image::mapped(&mapped);
            let module = format!("reference-world2-{build}");
            insert(&module, mapped.base, mapped.image.clone());
            let m = std::ffi::CString::new(module).unwrap();
            for name in NAMES {
                let expected = direct
                    .export(name)
                    .unwrap_or_else(|e| panic!("{build}: {e}"));
                let c_name = std::ffi::CString::new(name).unwrap();
                let mut rva = 0;
                assert_eq!(
                    unsafe { find_export(m.as_ptr(), c_name.as_ptr(), &mut rva) },
                    SYMBOL_OK,
                    "{build}: {name}"
                );
                assert_eq!(rva, expected, "{build}: {name}");
            }
            assert!(direct.export("?applyLimit@RotationLimitAimLock").is_err());
        }
    }
}
