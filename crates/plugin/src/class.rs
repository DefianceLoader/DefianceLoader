//! Type checks on live objects: find the subobject of a class in an object
//! through Core's sites service v4, which walks the MSVC RTTI the object's
//! vtable points at, and the rva of a class's type descriptor.
//!
//! The walk reads only memory it has checked, so a dangling or
//! non-polymorphic pointer returns [`CastError::NotA`] instead of faulting.
//! A check is not a lock: an object freed after the check still faults when
//! it is read. Classes are matched by mangled name, so a class from any module
//! is checked the same way, and an access check is skipped: a private base
//! still matches.
//!
//! The C++ twin is `defiance::SitesV4`'s `cast`, `is_a` and `type_descriptor`
//! in `crates/api/include/defiance.hpp`, over the same service calls.

use core::ffi::{c_void, CStr};
use defiance_api::{SitesV4, SYMBOL_AMBIGUOUS, SYMBOL_OK, SYMBOL_UNAVAILABLE};

/// Why [`cast`] found no subobject.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastError {
    /// The object is not a `class`, or its RTTI is not readable: not an
    /// object, freed, or a class without a vtable.
    NotA,
    /// `class` is more than one base of the object.
    Ambiguous,
    /// Core refused the request with this sites status.
    Refused(u32),
}

/// The `class` subobject (mangled, `c".?AVWidget@@"`) of the live object at
/// `object`: the address `dynamic_cast<Widget*>` gives, as `*mut T`.
///
/// # Safety
/// `sites` must be Core's sites service v4 ([`crate::services::sites_v4`]).
/// `object` may be any pointer; the result is valid only while the object
/// lives.
pub unsafe fn cast<T>(
    sites: &SitesV4,
    object: *const c_void,
    class: &CStr,
) -> Result<*mut T, CastError> {
    let mut out = core::ptr::null_mut();
    match unsafe { (sites.cast)(object, class.as_ptr(), &mut out) } {
        SYMBOL_OK => Ok(out.cast()),
        SYMBOL_UNAVAILABLE => Err(CastError::NotA),
        SYMBOL_AMBIGUOUS => Err(CastError::Ambiguous),
        status => Err(CastError::Refused(status)),
    }
}

/// True when the live object at `object` is a `class` (mangled) exactly once.
///
/// # Safety
/// As [`cast`].
pub unsafe fn is_a(sites: &SitesV4, object: *const c_void, class: &CStr) -> bool {
    unsafe { cast::<c_void>(sites, object, class) }.is_ok()
}

/// The rva of `class`'s type descriptor (mangled, `c".?AVWidget@@"`) in
/// `module`: the `type_info` that module's RTTI names the class by. The error
/// names the class and why it was refused.
///
/// # Safety
/// As [`cast`].
pub unsafe fn type_descriptor(
    sites: &SitesV4,
    module: &CStr,
    class: &CStr,
) -> Result<usize, String> {
    let mut rva = 0usize;
    match unsafe { (sites.type_descriptor)(module.as_ptr(), class.as_ptr(), &mut rva) } {
        SYMBOL_OK => Ok(rva),
        status => Err(format!(
            "{} {}: no type descriptor ({})",
            module.to_string_lossy(),
            class.to_string_lossy(),
            describe(status)
        )),
    }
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

    unsafe extern "C" fn fake_cast(
        object: *const c_void,
        class: *const c_char,
        out: *mut *mut c_void,
    ) -> u32 {
        if object.is_null() {
            return defiance_api::SYMBOL_INVALID;
        }
        match unsafe { CStr::from_ptr(class) }.to_bytes() {
            b".?AVWidget@@" => {
                unsafe { out.write((object as usize + 8) as *mut c_void) };
                SYMBOL_OK
            }
            b".?AVBase@@" => SYMBOL_AMBIGUOUS,
            _ => SYMBOL_UNAVAILABLE,
        }
    }

    unsafe extern "C" fn fake_type_descriptor(
        module: *const c_char,
        class: *const c_char,
        out: *mut usize,
    ) -> u32 {
        if unsafe { CStr::from_ptr(module) } != c"widget.dll" {
            return defiance_api::SYMBOL_UNKNOWN_NAME;
        }
        if unsafe { CStr::from_ptr(class) } != c".?AVWidget@@" {
            return SYMBOL_UNAVAILABLE;
        }
        unsafe { out.write(0x4_2000) };
        SYMBOL_OK
    }

    unsafe extern "C" fn unused() {
        unreachable!("the fake table entry is not part of the test");
    }

    fn sites() -> SitesV4 {
        let mut table = MaybeUninit::<SitesV4>::uninit();
        let words = table.as_mut_ptr() as *mut usize;
        for i in 0..size_of::<SitesV4>() / size_of::<usize>() {
            unsafe { words.add(i).write(unused as *const () as usize) };
        }
        let mut sites = unsafe { table.assume_init() };
        sites.cast = fake_cast;
        sites.type_descriptor = fake_type_descriptor;
        sites
    }

    #[test]
    fn casts_report_each_status() {
        let sites = sites();
        let object = 0x1000 as *const c_void;
        let to = |class| unsafe { cast::<u8>(&sites, object, class) };
        assert_eq!(to(c".?AVWidget@@"), Ok(0x1008 as *mut u8));
        assert_eq!(to(c".?AVBase@@"), Err(CastError::Ambiguous));
        assert_eq!(to(c".?AVGadget@@"), Err(CastError::NotA));
        assert_eq!(
            unsafe { cast::<u8>(&sites, core::ptr::null(), c".?AVWidget@@") },
            Err(CastError::Refused(defiance_api::SYMBOL_INVALID))
        );
        assert!(unsafe { is_a(&sites, object, c".?AVWidget@@") });
        assert!(!unsafe { is_a(&sites, object, c".?AVBase@@") });
    }

    #[test]
    fn type_descriptors_name_what_was_refused() {
        let sites = sites();
        let find = |module, class| unsafe { type_descriptor(&sites, module, class) };
        assert_eq!(find(c"widget.dll", c".?AVWidget@@"), Ok(0x4_2000));
        assert_eq!(
            find(c"widget.dll", c".?AVGadget@@"),
            Err("widget.dll .?AVGadget@@: no type descriptor (not found)".into())
        );
        assert_eq!(
            find(c"other.dll", c".?AVWidget@@"),
            Err("other.dll .?AVWidget@@: no type descriptor (module not loaded)".into())
        );
    }
}
