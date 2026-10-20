//! Replaces the game's post-crash bug reporter with a modded-game notice.
//!
//! After a crash, `trm.exe`'s unhandled-exception filter runs
//! `BugReporter.exe --crash ...` through its `SHELL32!ShellExecuteW` import, and
//! that window offers to send the report to the game's developers. A crash in
//! a game whose code the loader has changed is not theirs to chase, so the
//! loader points that import slot at [`shell_execute`], which runs
//! `defiance-crash-helper.exe --notice` instead. The helper explains that the
//! game is modded and where the loader's own reports are. Every other
//! `ShellExecuteW` call, including `BugReporter.exe --report` from the main
//! menu, passes through unchanged.
//!
//! The import is found by name in the running module's import table, so it
//! holds for every build that keeps that import. The replacement runs inside
//! the crashing process: it allocates nothing and takes no lock, using only
//! what [`install`] prepared.
use core::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use crate::win::{self, Handle};

type ShellExecute = unsafe extern "system" fn(
    Handle,
    *const u16,
    *const u16,
    *const u16,
    *const u16,
    i32,
) -> Handle;

#[repr(C)]
struct StartupInfo {
    cb: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    columns: u32,
    rows: u32,
    fill: u32,
    flags: u32,
    show: u16,
    reserved2_size: u16,
    reserved2: *mut u8,
    input: Handle,
    output: Handle,
    error: Handle,
}
#[repr(C)]
struct ProcessInformation {
    process: Handle,
    thread: Handle,
    pid: u32,
    tid: u32,
}
#[link(name = "kernel32")]
extern "system" {
    fn CreateProcessW(
        application: *const u16,
        command: *mut u16,
        process_attributes: *mut c_void,
        thread_attributes: *mut c_void,
        inherit: i32,
        flags: u32,
        environment: *mut c_void,
        directory: *const u16,
        startup: *mut StartupInfo,
        information: *mut ProcessInformation,
    ) -> i32;
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const PAGE_READWRITE: u32 = 0x04;
/// `ShellExecuteW` reports success as a value above 32.
const LAUNCHED: usize = 42;
/// `SE_ERR_FNF`: the notice could not start. The stock reporter stays off.
const NOT_LAUNCHED: usize = 2;

/// The `ShellExecuteW` the slot held before [`install`].
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
/// The helper's path, NUL-terminated, leaked by [`install`].
static HELPER: AtomicPtr<u16> = AtomicPtr::new(core::ptr::null_mut());
/// The helper's command line, NUL-terminated and writable as `CreateProcessW`
/// requires, leaked by [`install`]. Only the first crash uses it.
static COMMAND: AtomicPtr<u16> = AtomicPtr::new(core::ptr::null_mut());

/// Point the game executable's `ShellExecuteW` import at [`shell_execute`].
/// The notice names `reports`: the run's report stem, or the report folder.
/// Called once on the host thread.
pub fn install(helper: &Path, reports: &Path) -> Result<(), String> {
    let module = unsafe { win::GetModuleHandleW(core::ptr::null()) };
    let slot = unsafe { import_slot(module as usize, b"shell32.dll", b"ShellExecuteW") }
        .ok_or("the game does not import SHELL32!ShellExecuteW")?;
    let helper_wide = win::wide(&helper.to_string_lossy());
    let command = win::wide(&format!(
        "\"{}\" --notice \"{}\"",
        helper.display(),
        reports.display()
    ));
    if HELPER
        .compare_exchange(
            core::ptr::null_mut(),
            Box::leak(helper_wide.into_boxed_slice()).as_mut_ptr(),
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return Err("already installed".into());
    }
    COMMAND.store(
        Box::leak(command.into_boxed_slice()).as_mut_ptr(),
        Ordering::Release,
    );
    unsafe {
        let mut previous = 0;
        if win::VirtualProtect(slot.cast(), 8, PAGE_READWRITE, &mut previous) == 0 {
            return Err(format!(
                "could not unprotect the import slot: Win32 {}",
                win::GetLastError()
            ));
        }
        let slot = &*slot.cast::<AtomicUsize>();
        ORIGINAL.store(slot.load(Ordering::Acquire), Ordering::Release);
        slot.store(shell_execute as *const () as usize, Ordering::Release);
        win::VirtualProtect(slot.as_ptr().cast(), 8, previous, &mut previous);
    }
    Ok(())
}

/// The import address table slot through which the PE image at `base` calls
/// `dll!function`, matched by name (case-insensitive for the DLL).
///
/// # Safety
/// `base` must be a loaded PE32+ image.
unsafe fn import_slot(base: usize, dll: &[u8], function: &[u8]) -> Option<*mut usize> {
    let read32 = |at: usize| (at as *const u32).read_unaligned() as usize;
    let header = base + read32(base + 0x3c);
    // IMAGE_DIRECTORY_ENTRY_IMPORT in the PE32+ optional header.
    let directory = read32(header + 24 + 112 + 8);
    if directory == 0 {
        return None;
    }
    let mut descriptor = base + directory;
    loop {
        let (lookup, name, addresses) = (
            read32(descriptor),
            read32(descriptor + 12),
            read32(descriptor + 16),
        );
        if name == 0 {
            return None;
        }
        let module = core::ffi::CStr::from_ptr((base + name) as *const _).to_bytes();
        if module.eq_ignore_ascii_case(dll) {
            // The lookup table keeps the names after binding overwrites the
            // address table; an image without one names its imports in place.
            let names = base + if lookup != 0 { lookup } else { addresses };
            for index in 0.. {
                let entry = ((names + index * 8) as *const u64).read();
                if entry == 0 {
                    break;
                }
                if entry >> 63 == 0 {
                    let symbol = (base + (entry as usize & 0x7fff_ffff) + 2) as *const _;
                    if core::ffi::CStr::from_ptr(symbol).to_bytes() == function {
                        return Some((base + addresses + index * 8) as *mut usize);
                    }
                }
            }
        }
        descriptor += 20;
    }
}

/// The length of the NUL-terminated `text`.
unsafe fn length(text: *const u16) -> usize {
    let mut count = 0;
    while *text.add(count) != 0 {
        count += 1;
    }
    count
}

/// Whether ASCII `pattern` matches `text` ignoring ASCII case.
fn same(text: &[u16], pattern: &str) -> bool {
    text.len() == pattern.len()
        && text
            .iter()
            .zip(pattern.bytes())
            .all(|(&c, p)| c < 0x80 && (c as u8).eq_ignore_ascii_case(&p))
}

/// Whether a `ShellExecuteW` call starts the game's post-crash reporter: a
/// file named `BugReporter.exe` given parameters that start with `--crash`.
///
/// # Safety
/// Each pointer is null or NUL-terminated.
unsafe fn is_crash_report(file: *const u16, parameters: *const u16) -> bool {
    if file.is_null() || parameters.is_null() {
        return false;
    }
    let file = core::slice::from_raw_parts(file, length(file));
    let name = match file
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
    {
        Some(separator) => &file[separator + 1..],
        None => file,
    };
    let parameters = core::slice::from_raw_parts(parameters, length(parameters));
    let blank = |c: &u16| *c == b' ' as u16 || *c == b'\t' as u16;
    let start = &parameters[parameters.iter().take_while(|c| blank(c)).count()..];
    same(name, "BugReporter.exe")
        && start.len() >= 7
        && same(&start[..7], "--crash")
        && start.get(7).is_none_or(blank)
}

unsafe extern "system" fn shell_execute(
    window: Handle,
    operation: *const u16,
    file: *const u16,
    parameters: *const u16,
    directory: *const u16,
    show: i32,
) -> Handle {
    if !is_crash_report(file, parameters) {
        let original = ORIGINAL.load(Ordering::Acquire);
        return core::mem::transmute::<usize, ShellExecute>(original)(
            window, operation, file, parameters, directory, show,
        );
    }
    // Taking the command line keeps a second crash from reusing a buffer that
    // CreateProcessW may have written to.
    let command = COMMAND.swap(core::ptr::null_mut(), Ordering::AcqRel);
    if command.is_null() {
        return NOT_LAUNCHED as Handle;
    }
    let mut startup: StartupInfo = core::mem::zeroed();
    startup.cb = core::mem::size_of::<StartupInfo>() as u32;
    let mut information: ProcessInformation = core::mem::zeroed();
    if CreateProcessW(
        HELPER.load(Ordering::Acquire),
        command,
        core::ptr::null_mut(),
        core::ptr::null_mut(),
        0,
        CREATE_NO_WINDOW,
        core::ptr::null_mut(),
        core::ptr::null(),
        &mut startup,
        &mut information,
    ) == 0
    {
        return NOT_LAUNCHED as Handle;
    }
    win::CloseHandle(information.thread);
    win::CloseHandle(information.process);
    LAUNCHED as Handle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_an_import_by_name() {
        // This test binary imports WaitForSingleObject from kernel32 through
        // crate::crash; its slot must hold the address the loader resolved.
        let base = unsafe { win::GetModuleHandleW(core::ptr::null()) } as usize;
        let slot =
            unsafe { import_slot(base, b"KERNEL32.dll", b"WaitForSingleObject") }.expect("slot");
        let kernel32 = unsafe { win::GetModuleHandleW(win::wide("kernel32.dll").as_ptr()) };
        let resolved =
            unsafe { win::GetProcAddress(kernel32, c"WaitForSingleObject".as_ptr().cast()) };
        assert_eq!(unsafe { *slot }, resolved as usize);
        assert!(unsafe { import_slot(base, b"kernel32.dll", b"NoSuchFunction") }.is_none());
        assert!(unsafe { import_slot(base, b"nosuch.dll", b"WaitForSingleObject") }.is_none());
    }

    #[test]
    fn only_the_post_crash_reporter_is_replaced() {
        let check = |file: &str, parameters: &str| unsafe {
            is_crash_report(win::wide(file).as_ptr(), win::wide(parameters).as_ptr())
        };
        assert!(check(
            r"C:\Games\Defiance\bin\BugReporter.exe",
            r#"--crash -v "1.0" -d "x.dmp" -l "x.log""#
        ));
        assert!(check("bugreporter.EXE", " --crash"));
        assert!(!check(r"C:\Games\Defiance\bin\BugReporter.exe", "--report"));
        assert!(!check(
            r"C:\Games\Defiance\bin\BugReporter.exe",
            "--crashed"
        ));
        assert!(!check(
            r"C:\Games\Defiance\bin\NotBugReporter.exe",
            "--crash"
        ));
        assert!(!check("https://example.com/", ""));
        assert!(!unsafe { is_crash_report(core::ptr::null(), core::ptr::null()) });
    }
}
