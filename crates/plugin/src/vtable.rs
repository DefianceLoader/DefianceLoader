//! Vtable slot redirects: find a slot by RTTI class and index through Core's
//! sites service, check that it still points at the stock method, write the
//! detour through [`Api::patch_bytes`], and describe that write for the patch
//! contract.
//!
//! A slot write claims the slot's eight bytes, so two plugins redirecting one
//! slot conflict, while an entry hook on the stock method can coexist with it.
//! On a new build the slot resolves again from RTTI, and a class, slot or
//! stock target that is not found refuses only that slot.
//!
//! The C++ twin is `defiance::resolve_slot` and `defiance::SlotRedirect` in
//! `crates/api/include/defiance.hpp`, over the same service calls.

use crate::contract::Patch;
use core::ffi::{c_void, CStr};
use defiance_api::{Api, SitesV1, SYMBOL_OK};

/// One resolved vtable slot of a loaded module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// the module that holds the vtable, `c"world2.dll"`
    pub module: &'static CStr,
    /// the mangled class name, `c".?AVWidget@@"`
    pub class: &'static CStr,
    /// the zero-based slot in the class's primary vtable
    pub index: usize,
    /// the slot's rva: the eight-byte pointer the redirect replaces
    pub rva: usize,
    /// the rva of the stock method the slot points at
    pub stock: usize,
    /// where the module is loaded
    pub base: usize,
}

impl Slot {
    /// The slot's live address.
    pub fn address(&self) -> usize {
        self.base + self.rva
    }

    /// The stock method's live address: the pointer the slot holds unpatched.
    pub fn stock_address(&self) -> usize {
        self.base + self.stock
    }

    /// The pointer the slot holds now.
    ///
    /// # Safety
    /// The module must still be loaded.
    pub unsafe fn current(&self) -> usize {
        unsafe { core::ptr::read_volatile(self.address() as *const usize) }
    }

    /// Ok while the slot still holds the stock pointer; otherwise an error
    /// naming the slot, which another patch has changed.
    ///
    /// # Safety
    /// The module must still be loaded.
    pub unsafe fn expect_stock(&self) -> Result<(), String> {
        if unsafe { self.current() } == self.stock_address() {
            Ok(())
        } else {
            Err(format!("{} already modified", self.label()))
        }
    }

    /// The contract entry for this slot's write: eight bytes at the slot,
    /// expected to hold the stock pointer.
    pub fn patch(&self) -> Patch {
        Patch::bytes(
            self.module,
            self.rva,
            &(self.stock_address() as u64).to_le_bytes(),
        )
    }

    /// Requests the write of `detour` over the stock pointer. The loader
    /// compares the slot again and refuses a mismatch or an overlapping claim;
    /// a managed write stages until the plan commits.
    ///
    /// # Safety
    /// `api` must be the table the host passed to `init`, and `detour` a
    /// function with the stock method's signature that stays loaded.
    pub unsafe fn redirect(&self, api: &Api, detour: *const c_void) -> Result<(), String> {
        let before = (self.stock_address() as u64).to_le_bytes();
        let after = (detour as u64).to_le_bytes();
        let status = unsafe {
            (api.patch_bytes)(
                self.address() as *mut c_void,
                before.as_ptr(),
                after.as_ptr(),
                before.len(),
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(format!("{}: patch_bytes refused ({status})", self.label()))
        }
    }

    /// `world2.dll .?AVWidget@@ slot 76`, for messages.
    pub fn label(&self) -> String {
        format!(
            "{} {} slot {}",
            self.module.to_string_lossy(),
            self.class.to_string_lossy(),
            self.index
        )
    }
}

/// Resolves slot `index` of `class`'s primary vtable in `module`: the slot's
/// rva from `primary_vtable`, the stock method from `vtable_method`, and the
/// module's load address from [`Api::module_base`]. The error names the slot
/// and why it was refused.
///
/// # Safety
/// `api` must be the table the host passed to `init` and `sites` Core's sites
/// service ([`crate::services::sites`]).
pub unsafe fn resolve(
    api: &Api,
    sites: &SitesV1,
    module: &'static CStr,
    class: &'static CStr,
    index: usize,
) -> Result<Slot, String> {
    let label = format!(
        "{} {} slot {index}",
        module.to_string_lossy(),
        class.to_string_lossy()
    );
    let base = unsafe { (api.module_base)(module.as_ptr()) } as usize;
    if base == 0 {
        return Err(format!("{label}: module not loaded"));
    }
    let (mut first, mut count) = (0usize, 0usize);
    let status =
        unsafe { (sites.primary_vtable)(module.as_ptr(), class.as_ptr(), &mut first, &mut count) };
    if status != SYMBOL_OK {
        return Err(format!("{label}: no primary vtable ({})", describe(status)));
    }
    if index >= count {
        return Err(format!("{label}: the vtable has {count} methods"));
    }
    let mut stock = 0usize;
    let status =
        unsafe { (sites.vtable_method)(module.as_ptr(), class.as_ptr(), index, &mut stock) };
    if status != SYMBOL_OK {
        return Err(format!("{label}: no stock method ({})", describe(status)));
    }
    Ok(Slot {
        module,
        class,
        index,
        rva: first + 8 * index,
        stock,
        base,
    })
}

/// Checks that every slot still holds its stock pointer, then requests each
/// redirect. Nothing is requested when any slot has changed; a refusal part
/// way through is returned for `init` to fail with, and the loader discards
/// the requests a failed `init` staged.
///
/// # Safety
/// As [`Slot::redirect`], for every pair.
pub unsafe fn redirect_all(api: &Api, redirects: &[(Slot, *const c_void)]) -> Result<(), String> {
    for (slot, _) in redirects {
        unsafe { slot.expect_stock() }.map_err(|e| format!("{e}; no writes made"))?;
    }
    for (slot, detour) in redirects {
        unsafe { slot.redirect(api, *detour) }?;
    }
    Ok(())
}

/// A short reason for a sites status.
fn describe(status: u32) -> &'static str {
    use defiance_api::*;
    match status {
        SYMBOL_UNKNOWN_NAME => "module not loaded",
        SYMBOL_UNAVAILABLE => "not found",
        SYMBOL_AMBIGUOUS => "ambiguous",
        _ => "invalid request",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::ffi::c_char;
    use core::mem::{size_of, MaybeUninit};
    use std::sync::Mutex;

    /// A fake module: a vtable of three methods at rva 0x10.
    #[repr(C, align(8))]
    struct Module([usize; 8]);
    static MODULE: Mutex<Module> = Mutex::new(Module([0; 8]));
    /// The writes the fake `patch_bytes` received: (target, before, after).
    static WRITES: Mutex<Vec<(usize, u64, u64)>> = Mutex::new(Vec::new());
    /// Serializes the tests that share `MODULE` and `WRITES`.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn base() -> usize {
        MODULE.lock().unwrap().0.as_ptr() as usize
    }

    unsafe extern "C" fn module_base(name: *const c_char) -> *mut c_void {
        if unsafe { CStr::from_ptr(name) } == c"widget.dll" {
            base() as *mut c_void
        } else {
            core::ptr::null_mut()
        }
    }

    unsafe extern "C" fn primary_vtable(
        _: *const c_char,
        class: *const c_char,
        out_rva: *mut usize,
        out_count: *mut usize,
    ) -> u32 {
        if unsafe { CStr::from_ptr(class) } != c".?AVWidget@@" {
            return defiance_api::SYMBOL_UNAVAILABLE;
        }
        unsafe {
            out_rva.write(0x10);
            out_count.write(3);
        }
        SYMBOL_OK
    }

    unsafe extern "C" fn vtable_method(
        _: *const c_char,
        _: *const c_char,
        slot: usize,
        out_rva: *mut usize,
    ) -> u32 {
        unsafe { out_rva.write(0x100 + slot * 0x10) };
        SYMBOL_OK
    }

    unsafe extern "C" fn patch_bytes(
        target: *mut c_void,
        before: *const u8,
        after: *const u8,
        length: usize,
    ) -> i32 {
        assert_eq!(length, 8);
        let read = |p: *const u8| u64::from_le_bytes(unsafe { *(p as *const [u8; 8]) });
        WRITES
            .lock()
            .unwrap()
            .push((target as usize, read(before), read(after)));
        0
    }

    unsafe extern "C" fn unused() {
        unreachable!("the fake table entry is not part of the test");
    }

    /// A table of fn pointers whose every entry is [`unused`], so no entry is
    /// null; the test then sets the entries it calls.
    fn table<T>() -> T {
        assert_eq!(size_of::<T>() % size_of::<usize>(), 0);
        let mut table = MaybeUninit::<T>::uninit();
        let words = table.as_mut_ptr() as *mut usize;
        for i in 0..size_of::<T>() / size_of::<usize>() {
            unsafe { words.add(i).write(unused as *const () as usize) };
        }
        unsafe { table.assume_init() }
    }

    fn api() -> Api {
        let mut api: Api = table();
        api.module_base = module_base;
        api.patch_bytes = patch_bytes;
        api
    }

    fn sites() -> SitesV1 {
        let mut sites: SitesV1 = table();
        sites.primary_vtable = primary_vtable;
        sites.vtable_method = vtable_method;
        sites
    }

    /// Fills the fake vtable with stock pointers and forgets past writes.
    fn reset() {
        let base = base();
        let mut module = MODULE.lock().unwrap();
        for slot in 0..3 {
            module.0[2 + slot] = base + 0x100 + slot * 0x10;
        }
        WRITES.lock().unwrap().clear();
    }

    #[test]
    fn redirects_a_stock_slot_and_describes_the_write() {
        let _serial = SERIAL.lock().unwrap();
        reset();
        let (api, sites) = (api(), sites());
        let slot = unsafe { resolve(&api, &sites, c"widget.dll", c".?AVWidget@@", 2) }.unwrap();
        assert_eq!((slot.rva, slot.stock), (0x20, 0x120));
        let detour = 0x1234_5678usize as *const c_void;
        unsafe { redirect_all(&api, &[(slot, detour)]) }.unwrap();
        assert_eq!(
            *WRITES.lock().unwrap(),
            [(base() + 0x20, (base() + 0x120) as u64, 0x1234_5678)]
        );
        let patch = slot.patch();
        assert_eq!((patch.module, patch.rva), (c"widget.dll", 0x20));
        assert_eq!(patch.before, ((base() + 0x120) as u64).to_le_bytes());
    }

    #[test]
    fn a_changed_slot_refuses_every_redirect() {
        let _serial = SERIAL.lock().unwrap();
        reset();
        let (api, sites) = (api(), sites());
        let resolve = |index| {
            unsafe { resolve(&api, &sites, c"widget.dll", c".?AVWidget@@", index) }.unwrap()
        };
        let (first, last) = (resolve(0), resolve(2));
        MODULE.lock().unwrap().0[2] = 0xdead;
        let detour = 0x1234_5678usize as *const c_void;
        let error = unsafe { redirect_all(&api, &[(last, detour), (first, detour)]) }.unwrap_err();
        assert_eq!(
            error,
            "widget.dll .?AVWidget@@ slot 0 already modified; no writes made"
        );
        assert!(WRITES.lock().unwrap().is_empty());
    }

    #[test]
    fn refuses_what_does_not_resolve() {
        let _serial = SERIAL.lock().unwrap();
        let (api, sites) = (api(), sites());
        let refused = |module, class, index| {
            unsafe { resolve(&api, &sites, module, class, index) }.unwrap_err()
        };
        assert_eq!(
            refused(c"other.dll", c".?AVWidget@@", 0),
            "other.dll .?AVWidget@@ slot 0: module not loaded"
        );
        assert_eq!(
            refused(c"widget.dll", c".?AVGadget@@", 0),
            "widget.dll .?AVGadget@@ slot 0: no primary vtable (not found)"
        );
        assert_eq!(
            refused(c"widget.dll", c".?AVWidget@@", 3),
            "widget.dll .?AVWidget@@ slot 3: the vtable has 3 methods"
        );
    }
}
