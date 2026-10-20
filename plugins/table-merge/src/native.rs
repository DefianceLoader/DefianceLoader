//! The provider detours and the game's table and string layouts.
//!
//! A Galileo table is 0x28 bytes: a `std::vector<std::string>` of
//! `rows * cols` cells (begin +0, end +8, capacity end +0x10), then `cols`
//! at +0x18 and `rows` at +0x20. Row 0 is the header. Readers find columns
//! and rows by scanning, so a table can grow columns and rows freely.
//!
//! The vector and the strings live on galileo.dll's CRT heap (ucrtbase
//! `malloc`/`free`), with the MSVC rule for blocks of 0x1000 bytes or more:
//! the block is 32-byte aligned and the raw pointer is stored just before it.
use crate::merge::{self, Grid, Owners};
use crate::{mods, zfs};
use core::ffi::{c_char, c_void};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Mutex, OnceLock};

/// The trampolines of the ANSI and UTF-8 dispatchers.
pub(super) static ORIGINALS: [AtomicPtr<c_void>; 2] = [
    AtomicPtr::new(core::ptr::null_mut()),
    AtomicPtr::new(core::ptr::null_mut()),
];
/// The enabled mods' folders in the order patches apply, the reverse of
/// `mods.json`, so the first mod listed there applies last and wins.
pub(super) static MODS: OnceLock<Vec<String>> = OnceLock::new();
/// Whether each mod's full copy of a table is merged as its differences from
/// stock; set only once the zfs hooks are in.
pub(super) static FULL_DIFF: AtomicBool = AtomicBool::new(false);
pub(super) static LOG: OnceLock<unsafe extern "C" fn(u32, *const c_char)> = OnceLock::new();
static HEAP: OnceLock<Heap> = OnceLock::new();

type Provide =
    unsafe extern "C" fn(provider: *mut c_void, name: *const MsvcString, out: *mut Table) -> bool;

/// An MSVC x64 `std::string`.
#[repr(C)]
pub(super) struct MsvcString {
    buffer: [u8; 16],
    size: usize,
    capacity: usize,
}

const INLINE: usize = 15;

#[repr(C)]
pub(super) struct Table {
    begin: *mut MsvcString,
    end: *mut MsvcString,
    capacity_end: *mut MsvcString,
    cols: usize,
    rows: usize,
}

const CELL: usize = core::mem::size_of::<MsvcString>();
const _: () = assert!(CELL == 0x20 && core::mem::size_of::<Table>() == 0x28);

struct Heap {
    malloc: unsafe extern "C" fn(usize) -> *mut u8,
    free: unsafe extern "C" fn(*mut u8),
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
}

/// Find ucrtbase's `malloc` and `free`, which galileo.dll's containers use.
pub(super) fn find_heap() -> bool {
    let ucrt: Vec<u16> = "ucrtbase.dll\0".encode_utf16().collect();
    let module = unsafe { GetModuleHandleW(ucrt.as_ptr()) };
    if module.is_null() {
        return false;
    }
    let malloc = unsafe { GetProcAddress(module, c"malloc".as_ptr().cast()) };
    let free = unsafe { GetProcAddress(module, c"free".as_ptr().cast()) };
    if malloc.is_null() || free.is_null() {
        return false;
    }
    let _ = HEAP.set(unsafe {
        Heap {
            malloc: core::mem::transmute::<*mut c_void, unsafe extern "C" fn(usize) -> *mut u8>(
                malloc,
            ),
            free: core::mem::transmute::<*mut c_void, unsafe extern "C" fn(*mut u8)>(free),
        }
    });
    true
}

const BIG: usize = 0x1000;

/// MSVC `_Allocate` on galileo.dll's heap, or null.
unsafe fn allocate(heap: &Heap, bytes: usize) -> *mut u8 {
    if bytes < BIG {
        return (heap.malloc)(bytes.max(1));
    }
    let Some(padded) = bytes.checked_add(0x27) else {
        return core::ptr::null_mut();
    };
    let raw = (heap.malloc)(padded);
    if raw.is_null() {
        return raw;
    }
    let aligned = ((raw as usize + 0x27) & !0x1f) as *mut u8;
    aligned.cast::<*mut u8>().sub(1).write(raw);
    aligned
}

/// MSVC `_Deallocate` of `bytes` bytes at `block`.
unsafe fn deallocate(heap: &Heap, block: *mut u8, bytes: usize) {
    if block.is_null() {
        return;
    }
    if bytes >= BIG {
        (heap.free)(block.cast::<*mut u8>().sub(1).read());
    } else {
        (heap.free)(block);
    }
}

impl MsvcString {
    unsafe fn bytes(&self) -> &[u8] {
        let data = if self.capacity > INLINE {
            self.buffer.as_ptr().cast::<*const u8>().read_unaligned()
        } else {
            self.buffer.as_ptr()
        };
        core::slice::from_raw_parts(data, self.size)
    }

    /// A string borrowing `text`, for passing as a read-only name only.
    fn borrowed(text: &[u8]) -> (Self, Vec<u8>) {
        let mut owned = text.to_vec();
        owned.push(0);
        let mut string = MsvcString {
            buffer: [0; 16],
            size: text.len(),
            capacity: INLINE,
        };
        if text.len() <= INLINE {
            string.buffer[..owned.len()].copy_from_slice(&owned);
        } else {
            string.capacity = text.len();
            string.buffer[..8].copy_from_slice(&(owned.as_ptr() as usize).to_ne_bytes());
        }
        (string, owned)
    }

    /// Write a game-owned copy of `text` into `self`, or false when out of
    /// memory (`self` is then an empty string).
    unsafe fn write(this: *mut Self, heap: &Heap, text: &[u8]) -> bool {
        this.write(MsvcString {
            buffer: [0; 16],
            size: 0,
            capacity: INLINE,
        });
        let string = &mut *this;
        if text.len() <= INLINE {
            string.buffer[..text.len()].copy_from_slice(text);
        } else {
            let data = allocate(heap, text.len() + 1);
            if data.is_null() {
                return false;
            }
            core::ptr::copy_nonoverlapping(text.as_ptr(), data, text.len());
            data.add(text.len()).write(0);
            string.capacity = text.len();
            string.buffer[..8].copy_from_slice(&(data as usize).to_ne_bytes());
        }
        string.size = text.len();
        true
    }

    unsafe fn release(&mut self, heap: &Heap) {
        if self.capacity > INLINE {
            deallocate(
                heap,
                self.buffer.as_ptr().cast::<*mut u8>().read_unaligned(),
                self.capacity + 1,
            );
        }
    }
}

impl Table {
    /// The cells, if the table is well formed.
    unsafe fn cells(&self) -> Option<&[MsvcString]> {
        if self.begin.is_null() {
            return (self.end.is_null() && self.cols * self.rows == 0).then_some(&[]);
        }
        let count = (self.end as usize).checked_sub(self.begin as usize)? / CELL;
        (self.cols.checked_mul(self.rows) == Some(count) && self.capacity_end >= self.end)
            .then(|| core::slice::from_raw_parts(self.begin, count))
    }

    unsafe fn grid(&self) -> Option<Grid> {
        let cells = self.cells()?;
        Some(Grid {
            cols: self.cols,
            cells: cells.iter().map(|cell| cell.bytes().to_vec()).collect(),
        })
    }

    /// Free the cells and the vector, leaving an empty table.
    unsafe fn release(&mut self, heap: &Heap) {
        if self.begin.is_null() {
            return;
        }
        let count = (self.end as usize - self.begin as usize) / CELL;
        for i in 0..count {
            (*self.begin.add(i)).release(heap);
        }
        deallocate(
            heap,
            self.begin.cast(),
            self.capacity_end as usize - self.begin as usize,
        );
        *self = Table::empty();
    }

    fn empty() -> Self {
        Table {
            begin: core::ptr::null_mut(),
            end: core::ptr::null_mut(),
            capacity_end: core::ptr::null_mut(),
            cols: 0,
            rows: 0,
        }
    }

    /// Replace the contents with `grid`, or leave the table as it was when
    /// out of memory.
    unsafe fn replace(&mut self, heap: &Heap, grid: &Grid) -> bool {
        let count = grid.cells.len();
        let Some(bytes) = count.checked_mul(CELL) else {
            return false;
        };
        let begin = allocate(heap, bytes).cast::<MsvcString>();
        if begin.is_null() {
            return false;
        }
        for (i, cell) in grid.cells.iter().enumerate() {
            if !MsvcString::write(begin.add(i), heap, cell) {
                for j in 0..i {
                    (*begin.add(j)).release(heap);
                }
                deallocate(heap, begin.cast(), bytes);
                return false;
            }
        }
        self.release(heap);
        *self = Table {
            begin,
            end: begin.add(count),
            capacity_end: begin.add(count),
            cols: grid.cols,
            rows: grid.rows(),
        };
        true
    }
}

pub(super) fn say(level: u32, text: &str) {
    if let (Some(log), Ok(text)) = (LOG.get(), std::ffi::CString::new(text)) {
        unsafe { log(level, text.as_ptr()) };
    }
}

/// [`say`] at `level` the first time this session, then at debug: the game
/// reloads the same tables at every menu, mission and save, and each load
/// merges them the same way.
pub(super) fn say_once(level: u32, text: &str) {
    static SAID: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let first = SAID
        .lock()
        .map(|mut said| {
            said.get_or_insert_with(HashSet::new)
                .insert(text.to_owned())
        })
        .unwrap_or(true);
    say(
        if first {
            level
        } else {
            defiance_api::LOG_DEBUG
        },
        text,
    );
}

pub(super) unsafe extern "C" fn provide_ansi(
    provider: *mut c_void,
    name: *const MsvcString,
    out: *mut Table,
) -> bool {
    provide(0, provider, name, out)
}

pub(super) unsafe extern "C" fn provide_utf8(
    provider: *mut c_void,
    name: *const MsvcString,
    out: *mut Table,
) -> bool {
    provide(1, provider, name, out)
}

/// Load the table, then merge into it each enabled mod's full copy (as its
/// differences from stock, when [`FULL_DIFF`] is set) and then each mod's
/// patch.
unsafe fn provide(
    site: usize,
    provider: *mut c_void,
    name: *const MsvcString,
    out: *mut Table,
) -> bool {
    let original: Provide = core::mem::transmute(ORIGINALS[site].load(Ordering::Acquire));
    let (loaded, probe) = if FULL_DIFF.load(Ordering::Acquire) {
        let (loaded, visit) = zfs::forced(zfs::Target::Probe, || original(provider, name, out));
        (loaded, Some(visit))
    } else {
        (original(provider, name, out), None)
    };
    if !loaded || name.is_null() || out.is_null() {
        return loaded;
    }
    let (Some(heap), Some(mods)) = (HEAP.get(), MODS.get()) else {
        return loaded;
    };
    let key = (*name).bytes().to_vec();
    let mut sources = Vec::new();
    let base = match probe {
        Some(probe) if !probe.mods.is_empty() => full_copies(
            original,
            provider,
            heap,
            name,
            &key,
            mods,
            &probe,
            &mut sources,
        ),
        _ => None,
    };
    for folder in mods {
        if let Some(grid) = load_patch(original, provider, heap, &key, folder) {
            sources.push(Source {
                folder,
                label: folder.clone(),
                grid,
            });
        }
    }
    if base.is_some() || !sources.is_empty() {
        merge_into(heap, &key, &mut *out, base, &sources);
    }
    loaded
}

/// What [`merge_into`] applies: a mod's patch, or the differences of its
/// full copy from stock.
struct Source<'a> {
    folder: &'a str,
    label: String,
    grid: Grid,
}

/// Read table `name` from the zfs layer `target` names.
unsafe fn load_from(
    original: Provide,
    provider: *mut c_void,
    heap: &Heap,
    name: *const MsvcString,
    target: zfs::Target,
) -> (Option<Grid>, zfs::Visit) {
    let mut table = Table::empty();
    let (found, visit) = zfs::forced(target, || original(provider, name, &mut table));
    let grid = table.grid();
    table.release(heap);
    let read = found && visit.opened > 0 && !visit.missed;
    (grid.filter(|_| read), visit)
}

/// The stock table, with each listed mod's full copy pushed onto `sources`
/// as its differences from it; none when the stock copy cannot be read.
#[allow(clippy::too_many_arguments)]
unsafe fn full_copies<'a>(
    original: Provide,
    provider: *mut c_void,
    heap: &Heap,
    name: *const MsvcString,
    key: &[u8],
    mods: &'a [String],
    probe: &zfs::Visit,
    sources: &mut Vec<Source<'a>>,
) -> Option<Grid> {
    let table = merge::text(key);
    let notes = |visit: &zfs::Visit| {
        for note in &visit.notes {
            say(
                defiance_api::LOG_DEBUG,
                &format!("table merge: zfs: {note}"),
            );
        }
    };
    notes(probe);
    let (stock, visit) = load_from(original, provider, heap, name, zfs::Target::Stock);
    notes(&visit);
    let Some(stock) = stock else {
        say(
            defiance_api::LOG_WARN,
            &format!("table merge: {table}: the stock copy was not read; full copies replace it as the game loads them"),
        );
        return None;
    };
    for folder in mods.iter().filter(|folder| probe.mods.contains(folder)) {
        let target = zfs::Target::Mod(folder.clone());
        let (copy, visit) = load_from(original, provider, heap, name, target);
        notes(&visit);
        let result = copy
            .ok_or_else(|| "it was not read".to_string())
            .and_then(|copy| merge::diff(&stock, &copy));
        match result {
            Ok(grid) => sources.push(Source {
                folder,
                label: format!("{folder}'s full copy"),
                grid,
            }),
            // A stock table without a sysname column (an .lbox, say) is not
            // one the plugin merges: the game uses the mod's copy whole, as
            // it would without the plugin, so that is no fault.
            Err(error) => say_once(
                if error == merge::NO_STOCK_KEY {
                    defiance_api::LOG_INFO
                } else {
                    defiance_api::LOG_WARN
                },
                &format!("table merge: {table}: {folder}'s full copy skipped: {error}"),
            ),
        }
    }
    Some(stock)
}

/// Mod `folder`'s patch for table `key`, if it ships one.
unsafe fn load_patch(
    original: Provide,
    provider: *mut c_void,
    heap: &Heap,
    key: &[u8],
    folder: &str,
) -> Option<Grid> {
    let patch_name = mods::patch_name(key, folder)?;
    let (string, _storage) = MsvcString::borrowed(&patch_name);
    let mut table = Table::empty();
    let found = original(provider, &string, &mut table);
    let grid = table.grid();
    table.release(heap);
    if !found {
        return None;
    }
    if grid.is_none() {
        say(
            defiance_api::LOG_WARN,
            &format!(
                "table merge: {} has a malformed table; skipped",
                merge::text(&patch_name)
            ),
        );
    }
    grid
}

/// Apply `sources` in order to `base`, or to the loaded table without one,
/// and write the result to `out`. A mod's sources share its folder as owner,
/// so only another mod's change to the same cell is reported.
unsafe fn merge_into(
    heap: &Heap,
    key: &[u8],
    out: &mut Table,
    base: Option<Grid>,
    sources: &[Source],
) {
    let table = merge::text(key);
    let mut changed = base.is_some();
    let Some(mut grid) = base.or_else(|| out.grid()) else {
        say(
            defiance_api::LOG_WARN,
            &format!("table merge: {table} is malformed; its patches were not applied"),
        );
        return;
    };
    let mut owners = Owners::new();
    for Source {
        folder,
        label,
        grid: patch,
    } in sources
    {
        match merge::apply(&mut grid, patch, folder, &mut owners) {
            Ok(report) => {
                changed |= report.changed();
                say_once(defiance_api::LOG_INFO, &describe(&table, label, &report));
                for conflict in &report.conflicts {
                    say_once(
                        defiance_api::LOG_WARN,
                        &format!("table merge: {table}: {folder} overrides {conflict}"),
                    );
                }
            }
            Err(error) => say(
                defiance_api::LOG_WARN,
                &format!("table merge: {table}: {label} skipped: {error}"),
            ),
        }
    }
    if changed && !out.replace(heap, &grid) {
        say(
            defiance_api::LOG_ERROR,
            &format!("table merge: {table}: out of memory; the stock table is kept"),
        );
    }
}

fn describe(table: &str, folder: &str, report: &merge::Report) -> String {
    let mut text = format!(
        "table merge: {table}: {folder} updated {} rows, added {}, deleted {}",
        report.updated, report.added, report.deleted
    );
    if !report.columns.is_empty() {
        text += &format!(", new columns {}", report.columns.join(", "));
    }
    if !report.missing.is_empty() {
        text += &format!("; no rows to delete named {}", report.missing.join(", "));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A malloc that records each block's size before it, for `test_free`.
    unsafe extern "C" fn test_malloc(bytes: usize) -> *mut u8 {
        let base = std::alloc::alloc(std::alloc::Layout::from_size_align(bytes + 16, 16).unwrap());
        base.cast::<usize>().write(bytes + 16);
        base.add(16)
    }

    unsafe extern "C" fn test_free(block: *mut u8) {
        let base = block.sub(16);
        let bytes = base.cast::<usize>().read();
        std::alloc::dealloc(
            base,
            std::alloc::Layout::from_size_align(bytes, 16).unwrap(),
        );
    }

    const HEAP_FOR_TESTS: Heap = Heap {
        malloc: test_malloc,
        free: test_free,
    };

    #[test]
    fn strings_round_trip_inline_and_on_the_heap() {
        let heap = &HEAP_FOR_TESTS;
        for text in [&b""[..], b"tank", &[b'x'; 15], &[b'y'; 16], &[b'z'; 5000]] {
            let mut string = core::mem::MaybeUninit::<MsvcString>::uninit();
            unsafe {
                assert!(MsvcString::write(string.as_mut_ptr(), heap, text));
                let string = string.assume_init_mut();
                assert_eq!(string.bytes(), text);
                assert_eq!(string.capacity, text.len().max(INLINE));
                string.release(heap);
            }
            let (borrowed, _storage) = MsvcString::borrowed(text);
            assert_eq!(unsafe { borrowed.bytes() }, text);
        }
    }

    #[test]
    fn big_blocks_are_aligned_and_freed_through_the_raw_pointer() {
        let heap = &HEAP_FOR_TESTS;
        unsafe {
            let block = allocate(heap, 0x2000);
            assert_eq!(block as usize % 32, 0);
            block.write_bytes(0xab, 0x2000);
            deallocate(heap, block, 0x2000);
        }
    }

    #[test]
    fn a_table_is_replaced_and_read_back() {
        let heap = &HEAP_FOR_TESTS;
        let first = Grid::from_rows(&[&["sysname", "mass"], &["tank", "40"]]);
        let long = "a cell long enough to need the heap";
        let second = Grid::from_rows(&[
            &["sysname", "mass", "x"],
            &["tank", "41", long],
            &["jeep", "2", ""],
        ]);
        let mut table = Table::empty();
        unsafe {
            assert_eq!(
                table.grid(),
                Some(Grid {
                    cols: 0,
                    cells: vec![]
                })
            );
            assert!(table.replace(heap, &first));
            assert_eq!(table.grid().as_ref(), Some(&first));
            assert!(table.replace(heap, &second));
            assert_eq!((table.cols, table.rows), (3, 3));
            assert_eq!(table.grid().as_ref(), Some(&second));
            table.cols = 2;
            assert_eq!(
                table.grid(),
                None,
                "a table whose size does not match is refused"
            );
            table.cols = 3;
            table.release(heap);
            assert!(table.begin.is_null());
        }
    }
}
