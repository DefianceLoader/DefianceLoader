//! Keep the game offline while gameplay plugins are active.
//!
//! The gameplay plugins change local simulation and send nothing over the
//! network, so an online game with one active would desync. The loader lists
//! the active plugins that do not declare themselves multiplayer-safe
//! (`defiance.loader` / `multiplayer`); while that list is not empty, the game's
//! connection to its lobby server (`Leonardo::Network::connectToLobbyServer`,
//! the `lobby_connect` site in `tools/icon.py`) fails at once, and the log names
//! them. Skirmish and the campaign never make that connection.
//!
//! The game's multiplayer error window shows the result's message as a string
//! table key ([`MESSAGE_KEY`]). `galileo.dll`'s lookup (found by
//! [`LOOKUP_PATTERNS`]) answers that one key with [`MESSAGE`], in every
//! language; a mod cannot add it to the table, since the table is one file
//! (`locale/strres`) and a mod's language layers are all mounted at once.
//! Without the lookup hook the window shows `String [key] not found`.
//!
//! The connection runs on a worker thread and returns its result through a
//! hidden pointer, a 0x48-byte struct:
//!
//! ```text
//! +0x00 u8      connected
//! +0x08 u32     error code (4: lobby server not found)
//! +0x10 string  the error message (MSVC std::string: 16-byte buffer or pointer,
//!               +0x20 size, +0x28 capacity)
//! +0x30 u32     -1
//! +0x38, +0x40  zero on failure
//! ```
//!
//! The message longer than the inline buffer is allocated with the game's own
//! C runtime (`ucrtbase` `malloc`), which its `std::string` frees.
//!
//! Before hooking, Core checks that layout against the game's own function
//! ([`result_layout`]): its stores through the result pointer must cover
//! those fields and stay inside the 0x48 bytes. A build whose stores do not
//! is not guarded, so the loader keeps every plugin that is not
//! multiplayer-safe from starting.
use crate::plan::{Kind, Plan, Write};
use core::ffi::{c_char, c_void};
use defiance_api::{Api, MultiplayerV1, LOG_INFO, LOG_WARN};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

type Connect = unsafe extern "system" fn(network: *mut c_void, out: *mut u8) -> *mut u8;
type Malloc = unsafe extern "C" fn(size: usize) -> *mut u8;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static SERVICE: OnceLock<&'static MultiplayerV1> = OnceLock::new();
static MALLOC: OnceLock<Malloc> = OnceLock::new();
static LOG: OnceLock<unsafe extern "C" fn(u32, *const c_char)> = OnceLock::new();
static LOGGED: AtomicBool = AtomicBool::new(false);

const RESULT_BYTES: usize = 0x48;
const NOT_FOUND: u32 = 4;

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

/// The string table key of the player-facing message.
pub const MESSAGE_KEY: &str = "defiance_multiplayer_blocked";
/// The message the error window shows for [`MESSAGE_KEY`].
pub const MESSAGE: &str =
    "Gameplay plugins are active. Disable them in DefianceLoader and restart the game to play online.";
/// `galileo.dll`'s string table lookup, `(table, const char *key) -> const
/// std::string *`: a binary search that, on a miss, inserts and returns
/// `String [key] not found`. The prologue and the search: an inline binary
/// search, then (from GOG 2026-10-07) a call to a lower-bound helper.
pub const LOOKUP_PATTERNS: [&str; 2] = [
    "48 89 5c 24 10 48 89 74 24 18 48 89 7c 24 20 55 41 54 41 55 41 56 41 57 \
     48 8d 6c 24 b0 48 81 ec 50 01 00 00 4c 8b fa 33 db 89 9d 80 00 00 00 48 8b 41 08 48 8b 48 08 \
     48 89 8d 80 00 00 00 4c 8b 28 48 8b f1 49 2b f5 48 c1 fe 06 4c 8d 73 ff 48 85 f6 7e 63 \
     0f 1f 40 00 0f 1f 84 00 00 00 00 00 4c 8b e6 49 d1 ec 49 8b fc 48 c1 e7 06 49 03 fd 49 8b de \
     48 ff c3 41 80 3c 1f 00 75 f6 48 8b 47 10 48 8b cf 48 83 7f 18 10 72 03 48 8b 0f 4c 8b c0 \
     48 3b d8 4c 0f 42 c3 49 8b d7 e8 ?? ?? ?? ??",
    "48 89 5c 24 18 48 89 54 24 10 55 56 57 48 8d 6c 24 a0 48 81 ec 60 01 00 00 \
     48 8b f2 c7 85 80 00 00 00 00 00 00 00 48 8b 79 08 4c 8b 47 08 48 8b 17 \
     4c 8d 8d 88 00 00 00 48 8d 8d 80 00 00 00 e8 ?? ?? ?? ?? 48 8b 18 48 3b 5f 08 74 ??",
];

type Lookup = unsafe extern "system" fn(table: *mut c_void, key: *const c_char) -> *const u8;
static LOOKUP: AtomicUsize = AtomicUsize::new(0);
/// [`MESSAGE`] as a permanent MSVC `std::string`: pointer, unused, size,
/// capacity (at least 16, so the pointer form).
static MESSAGE_STRING: OnceLock<usize> = OnceLock::new();

/// A permanent MSVC `std::string` holding `text`, in its pointer form.
fn std_string(text: &str) -> usize {
    let bytes: &'static [u8] = Box::leak(format!("{text}\0").into_bytes().into_boxed_slice());
    let string: &'static [usize; 4] = Box::leak(Box::new([
        bytes.as_ptr() as usize,
        0,
        text.len(),
        text.len().max(16),
    ]));
    string as *const [usize; 4] as usize
}

unsafe extern "system" fn lookup(table: *mut c_void, key: *const c_char) -> *const u8 {
    if !key.is_null()
        && unsafe { core::ffi::CStr::from_ptr(key) }.to_bytes() == MESSAGE_KEY.as_bytes()
    {
        if let Some(&string) = MESSAGE_STRING.get() {
            return string as *const u8;
        }
    }
    let original: Lookup = unsafe { core::mem::transmute(LOOKUP.load(Ordering::Acquire)) };
    unsafe { original(table, key) }
}

/// Hook galileo's string lookup so [`MESSAGE_KEY`] reads as [`MESSAGE`].
pub(super) fn message_target(api: &Api) -> Option<usize> {
    let name = c"galileo.dll";
    let base = unsafe { (api.module_base)(name.as_ptr()) };
    if base.is_null() {
        return None;
    }
    let size = unsafe { (api.module_size)(base) };
    let order = crate::matching_first(base, size, &LOOKUP_PATTERNS);
    order.into_iter().find_map(|i| {
        let pattern = std::ffi::CString::new(LOOKUP_PATTERNS[i]).unwrap_or_default();
        let target = unsafe { (api.find_pattern)(base, size, pattern.as_ptr()) };
        (!target.is_null()).then_some(target as usize)
    })
}

/// The string lookup's hook, so [`MESSAGE_KEY`] reads as [`MESSAGE`]; empty
/// when galileo.dll's lookup is not found.
fn message_plan(api: &Api) -> Plan {
    Plan {
        writes: message_target(api)
            .map(|target| Write {
                target,
                kind: Kind::Entry(None),
                detour: lookup as *mut c_void,
                original: Some(&LOOKUP),
            })
            .into_iter()
            .collect(),
    }
}

/// The result bytes [`fail`] writes that the game's own function must also
/// write: `connected`, the code, the string and the -1, the trailing qwords.
/// The bytes between them are padding.
const RESULT_FIELDS: [(i64, i64); 4] =
    [(0, 1), (8, 0xc), (0x10, 0x34), (0x38, RESULT_BYTES as i64)];
/// The longest function [`result_layout`] reads.
const FUNCTION_BYTES: usize = 0x1000;

/// The register the function at the start of `code` keeps its result
/// pointer (rdx, the hidden return pointer after `this`) in: the first
/// `mov reg, rdx` in its first 0x40 bytes. rsp, rbp, r12 and r13 do not
/// count, since they take a SIB byte or a RIP-relative form as a base.
fn result_register(code: &[u8]) -> Option<u8> {
    let head = &code[..code.len().min(0x40)];
    head.windows(3).find_map(|w| {
        let (rex, opcode, modrm) = (w[0], w[1], w[2]);
        if rex & 0xf8 != 0x48 || modrm >> 6 != 3 {
            return None;
        }
        let (reg, rm) = (
            (modrm >> 3 & 7) | (rex & 4) << 1,
            (modrm & 7) | (rex & 1) << 3,
        );
        let register = match opcode {
            0x8b if rm == 2 => reg,
            0x89 if reg == 2 => rm,
            _ => return None,
        };
        (!matches!(register & 7, 4 | 5)).then_some(register)
    })
}

/// The store through `base` whose opcode starts at `code[at]`, as (offset,
/// width), reading a REX and a 66/f2/f3 prefix from the bytes before it.
fn store_at(code: &[u8], at: usize, base: u8) -> Option<(i64, i64)> {
    let before = |n: usize| at.checked_sub(n).map(|i| code[i]);
    let (rex, prefix_at) = match before(1) {
        Some(b @ 0x40..=0x4f) => (b, 2),
        _ => (0, 1),
    };
    let prefix = before(prefix_at).filter(|b| matches!(b, 0x66 | 0xf2 | 0xf3));
    if (rex & 1) << 3 != base & 8 {
        return None;
    }
    let wide = rex & 8 != 0;
    let (width, modrm_at) = match (code[at], code.get(at + 1)?) {
        (0x88, _) => (1, at + 1),
        (0x89, _) if wide => (8, at + 1),
        (0x89, _) if prefix == Some(0x66) => (2, at + 1),
        (0x89, _) => (4, at + 1),
        (0xc6, &m) if m >> 3 & 7 == 0 => (1, at + 1),
        (0xc7, &m) if m >> 3 & 7 == 0 => (if wide { 8 } else { 4 }, at + 1),
        (0x0f, 0x11) => (
            match prefix {
                Some(0xf2) => 8,
                Some(0xf3) => 4,
                _ => 16,
            },
            at + 2,
        ),
        (0x0f, 0x29) => (16, at + 2),
        (0x0f, 0x7f) if prefix.is_some_and(|p| p != 0xf2) => (16, at + 2),
        (0x0f, 0xd6) if prefix == Some(0x66) => (8, at + 2),
        _ => return None,
    };
    let modrm = *code.get(modrm_at)?;
    if modrm & 7 != base & 7 {
        return None;
    }
    let offset = match modrm >> 6 {
        0 => 0,
        1 => *code.get(modrm_at + 1)? as i8 as i64,
        2 => i32::from_le_bytes(code.get(modrm_at + 1..modrm_at + 5)?.try_into().ok()?) as i64,
        _ => return None,
    };
    Some((offset, width))
}

/// Whether the function at the start of `code` writes the result [`fail`]
/// writes: every store through its result pointer, up to its `ret` and the
/// int3 padding after it, stays inside the 0x48 bytes and together they
/// cover [`RESULT_FIELDS`]. The scan reads every byte offset, so it can take
/// operand bytes for a store; one that falls outside the result refuses, so
/// a misreading refuses the guard rather than passing it.
pub(super) fn result_layout(code: &[u8]) -> Result<(), String> {
    let base = result_register(code).ok_or("the result pointer's register was not found")?;
    let end = code
        .windows(2)
        .position(|w| w == [0xc3, 0xcc])
        .ok_or("the function's end was not found")?;
    let mut covered = [false; RESULT_BYTES];
    for at in 0..end {
        let Some((offset, width)) = store_at(&code[..end], at, base) else {
            continue;
        };
        if offset < 0 || offset + width > RESULT_BYTES as i64 {
            return Err(format!("a {width}-byte store at {offset:+#x}"));
        }
        covered[offset as usize..(offset + width) as usize].fill(true);
    }
    match RESULT_FIELDS
        .iter()
        .flat_map(|&(start, end)| start..end)
        .find(|&i| !covered[i as usize])
    {
        Some(i) => Err(format!("+{i:#x} is never written")),
        None => Ok(()),
    }
}

/// [`result_layout`] for the game's function at `address`, read as it was
/// before any hook.
fn check_layout(api: &Api, address: usize) -> Result<(), String> {
    let (_, base, size) =
        crate::plan::location(api, address).ok_or("the function is outside the game's modules")?;
    let length = FUNCTION_BYTES.min(base + size - address);
    let code = crate::plan::original(address, length).ok_or("the function could not be read")?;
    result_layout(&code)
}

/// The lobby connection's guard at `address`, then the refusal message's
/// lookup; empty without the loader's service or the game's malloc, or when
/// the game's result layout is not the one [`fail`] writes.
pub(super) fn plan(api: &Api, address: usize) -> Plan {
    if !guard_available() || check_layout(api, address).is_err() {
        return Plan::default();
    }
    let mut writes = vec![guard(address)];
    writes.extend(message_plan(api).writes);
    Plan { writes }
}

/// The lobby connection's hook at `address`.
fn guard(address: usize) -> Write {
    Write {
        target: address,
        kind: Kind::Entry(None),
        detour: connect as *mut c_void,
        original: Some(&ORIGINAL),
    }
}

fn install_message(api: &Api) {
    let plan = message_plan(api);
    if plan.writes.is_empty() {
        say(api, LOG_WARN, "multiplayer: galileo.dll's string lookup was not found; the refusal shows its message key");
        return;
    }
    let _ = MESSAGE_STRING.set(std_string(MESSAGE));
    if crate::plan::apply(api, &plan).is_err() {
        say(api, LOG_WARN, "multiplayer: galileo.dll's string lookup could not be hooked; the refusal shows its message key");
    }
}

fn game_malloc() -> Option<Malloc> {
    let ucrt: Vec<u16> = "ucrtbase.dll\0".encode_utf16().collect();
    let module = unsafe { GetModuleHandleW(ucrt.as_ptr()) };
    if module.is_null() {
        return None;
    }
    let malloc = unsafe { GetProcAddress(module, c"malloc".as_ptr().cast()) };
    (!malloc.is_null()).then(|| unsafe { core::mem::transmute::<*mut c_void, Malloc>(malloc) })
}

pub(super) fn guard_available() -> bool {
    unsafe { defiance_feature_sdk::services::multiplayer() }.is_some() && game_malloc().is_some()
}

/// The blocking plugins, or `None` when nothing blocks. A service that cannot
/// be read counts as blocking: the guard fails closed.
unsafe fn blockers() -> Option<String> {
    let Some(service) = SERVICE.get() else {
        return Some("(unknown)".into());
    };
    let mut buffer = vec![0 as c_char; 1024];
    let length = unsafe { (service.blockers)(buffer.as_mut_ptr(), buffer.len()) };
    if length == 0 {
        return None;
    }
    if length >= buffer.len() {
        buffer.resize(length + 1, 0);
        unsafe { (service.blockers)(buffer.as_mut_ptr(), buffer.len()) };
    }
    let text = unsafe { core::ffi::CStr::from_ptr(buffer.as_ptr()) };
    Some(text.to_string_lossy().into_owned())
}

/// Fill the connection result with a failure carrying `text`. `alloc` provides
/// the message's storage when it does not fit inline.
///
/// # Safety
/// `out` must be the connection's 0x48-byte result.
pub unsafe fn fail(out: *mut u8, text: &str, alloc: impl Fn(usize) -> *mut u8) {
    unsafe {
        core::ptr::write_bytes(out, 0, RESULT_BYTES);
        (out.add(0x08) as *mut u32).write_unaligned(NOT_FOUND);
        let string = out.add(0x10);
        let bytes = text.as_bytes();
        let (size, capacity) = if bytes.len() <= 15 {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), string, bytes.len());
            (bytes.len(), 15)
        } else {
            let heap = alloc(bytes.len() + 1);
            if heap.is_null() {
                (0, 15)
            } else {
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), heap, bytes.len());
                *heap.add(bytes.len()) = 0;
                (string as *mut *mut u8).write_unaligned(heap);
                (bytes.len(), bytes.len())
            }
        };
        (string.add(0x10) as *mut usize).write_unaligned(size);
        (string.add(0x18) as *mut usize).write_unaligned(capacity);
        (out.add(0x30) as *mut u32).write_unaligned(u32::MAX);
    }
}

unsafe extern "system" fn connect(network: *mut c_void, out: *mut u8) -> *mut u8 {
    match unsafe { blockers() } {
        None => {
            let original: Connect =
                unsafe { core::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
            unsafe { original(network, out) }
        }
        Some(blockers) => {
            let malloc = MALLOC.get().copied();
            unsafe {
                fail(out, MESSAGE_KEY, |size| {
                    malloc.map_or(core::ptr::null_mut(), |malloc| malloc(size))
                })
            };
            if !LOGGED.swap(true, Ordering::Relaxed) {
                if let Some(log) = LOG.get() {
                    let line = std::ffi::CString::new(format!(
                        "multiplayer: refused the lobby connection; active: {blockers}"
                    ))
                    .unwrap_or_default();
                    unsafe { log(LOG_INFO, line.as_ptr()) };
                }
            }
            out
        }
    }
}

fn say(api: &Api, level: u32, text: &str) {
    let text = std::ffi::CString::new(text).unwrap_or_default();
    unsafe { (api.log)(level, text.as_ptr()) };
}

/// Hook the lobby connection at `address`, during Core's `init`. Without the
/// loader's service, the game's allocator or the result layout [`fail`]
/// writes, the guard is not installed and the log says so; the loader then
/// starts no plugin that is not multiplayer-safe.
pub fn install(api: &Api, address: usize) {
    let _ = LOG.set(api.log);
    let Some(service) = (unsafe { defiance_feature_sdk::services::multiplayer() }) else {
        say(
            api,
            LOG_WARN,
            "multiplayer: this loader has no multiplayer service; online play is not guarded",
        );
        return;
    };
    let _ = SERVICE.set(service);
    let Some(malloc) = game_malloc() else {
        say(
            api,
            LOG_WARN,
            "multiplayer: the game's malloc was not found; online play is not guarded",
        );
        return;
    };
    let _ = MALLOC.set(malloc);
    if let Err(reason) = check_layout(api, address) {
        say(
            api,
            LOG_WARN,
            &format!(
                "multiplayer: the lobby connection's result is not the layout Core writes ({reason}); \
                 online play is not guarded, so plugins that are not multiplayer-safe do not start"
            ),
        );
        return;
    }
    let guard = Plan {
        writes: vec![guard(address)],
    };
    if crate::plan::apply(api, &guard).is_err() {
        say(
            api,
            LOG_WARN,
            "multiplayer: the lobby connection could not be hooked; online play is not guarded",
        );
        return;
    }
    unsafe { (service.guard_installed)() };
    install_message(api);
    say(api, LOG_INFO, "multiplayer: lobby connection guarded");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string_of(out: &[u8]) -> String {
        let size = usize::from_le_bytes(out[0x20..0x28].try_into().unwrap());
        let capacity = usize::from_le_bytes(out[0x28..0x30].try_into().unwrap());
        let bytes = if capacity <= 15 {
            out[0x10..0x10 + size].to_vec()
        } else {
            let pointer = usize::from_le_bytes(out[0x10..0x18].try_into().unwrap());
            unsafe { core::slice::from_raw_parts(pointer as *const u8, size) }.to_vec()
        };
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn a_refused_connection_is_a_failure_with_the_message() {
        let mut out = [0xaau8; RESULT_BYTES];
        let mut heap = vec![0u8; 512];
        let text = MESSAGE_KEY;
        let storage = heap.as_mut_ptr();
        unsafe { fail(out.as_mut_ptr(), text, |_| storage) };
        assert_eq!(out[0], 0, "not connected");
        assert_eq!(
            u32::from_le_bytes(out[8..12].try_into().unwrap()),
            NOT_FOUND
        );
        assert_eq!(string_of(&out), text);
        assert_eq!(heap[text.len()], 0, "NUL-terminated");
        assert_eq!(
            u32::from_le_bytes(out[0x30..0x34].try_into().unwrap()),
            u32::MAX
        );
        assert!(out[0x38..0x48].iter().all(|&b| b == 0));
    }

    #[test]
    fn the_message_is_a_permanent_heap_form_string() {
        let string = std_string(MESSAGE) as *const usize;
        let words = unsafe { core::slice::from_raw_parts(string, 4) };
        assert_eq!(words[2], MESSAGE.len());
        assert!(words[3] >= 16, "the pointer form");
        let bytes = unsafe { core::slice::from_raw_parts(words[0] as *const u8, words[2] + 1) };
        assert_eq!(&bytes[..MESSAGE.len()], MESSAGE.as_bytes());
        assert_eq!(bytes[MESSAGE.len()], 0);
        // The patterns are what the loader's find_pattern takes.
        assert!(LOOKUP_PATTERNS.iter().all(|pattern| pattern
            .split_whitespace()
            .all(|b| b == "??" || u8::from_str_radix(b, 16).is_ok())));
    }

    /// A function shaped like the lobby connection's: it saves `rdx` in
    /// `rdi` and writes `stores` through it, then returns.
    fn function(stores: &[&[u8]]) -> Vec<u8> {
        let mut code = vec![0x48, 0x89, 0x5c, 0x24, 0x18, 0x48, 0x8b, 0xfa];
        stores
            .iter()
            .for_each(|store| code.extend_from_slice(store));
        code.extend_from_slice(&[0x48, 0x8b, 0xc7, 0xc3, 0xcc, 0xcc]);
        code
    }

    const STORES: [&[u8]; 7] = [
        &[0xc6, 0x07, 0x01],                         // mov byte [rdi], 1
        &[0xc7, 0x47, 0x08, 0x04, 0x00, 0x00, 0x00], // mov dword [rdi+8], 4
        &[0x0f, 0x11, 0x47, 0x10],                   // movups [rdi+0x10], xmm0
        &[0x0f, 0x11, 0x4f, 0x20],                   // movups [rdi+0x20], xmm1
        &[0x44, 0x89, 0x7f, 0x30],                   // mov [rdi+0x30], r15d
        &[0x48, 0x89, 0x47, 0x38],                   // mov [rdi+0x38], rax
        &[0x48, 0x89, 0x47, 0x40],                   // mov [rdi+0x40], rax
    ];

    #[test]
    fn the_result_layout_is_the_one_fail_writes() {
        assert_eq!(result_layout(&function(&STORES)), Ok(()));
        // A store through another register is not the result's.
        let other: &[u8] = &[0x48, 0x89, 0x46, 0x48]; // mov [rsi+0x48], rax
        assert_eq!(
            result_layout(&function(&[&STORES[..], &[other]].concat())),
            Ok(())
        );
    }

    #[test]
    fn a_field_the_game_does_not_write_refuses() {
        let stores: Vec<&[u8]> = STORES.iter().copied().filter(|s| s[2] != 0x7f).collect();
        assert_eq!(
            result_layout(&function(&stores)),
            Err("+0x30 is never written".into())
        );
    }

    #[test]
    fn a_store_past_the_result_refuses() {
        let past: &[u8] = &[0x48, 0x89, 0x47, 0x48]; // mov [rdi+0x48], rax
        assert!(result_layout(&function(&[&STORES[..], &[past]].concat()))
            .unwrap_err()
            .contains("+0x48"));
        let below: &[u8] = &[0x88, 0x47, 0xf8]; // mov [rdi-8], al
        assert!(result_layout(&function(&[&STORES[..], &[below]].concat())).is_err());
    }

    #[test]
    fn a_function_without_the_result_pointer_refuses() {
        let mut code = function(&STORES);
        code[5..8].copy_from_slice(&[0x48, 0x8b, 0xf9]); // mov rdi, rcx
        assert!(result_layout(&code).is_err());
        let mut endless = function(&STORES);
        endless.truncate(endless.len() - 3);
        assert!(result_layout(&endless).is_err());
    }

    #[test]
    fn a_short_message_stays_inline() {
        let mut out = [0xaau8; RESULT_BYTES];
        unsafe { fail(out.as_mut_ptr(), "offline", |_| panic!("no allocation")) };
        assert_eq!(string_of(&out), "offline");
    }
}
