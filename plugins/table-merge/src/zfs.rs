//! Which zfs layer serves a table file, so a mod's full copy of a table can be
//! read beside the stock one.
//!
//! zfs.dll mounts the game's folders and archives, and each enabled mod, as
//! layers (`hdd_sub_fs` for a folder, `zip_sub_fs` for an archive) on
//! directories of its file tree. Opening a file finds the deepest mounted
//! directory on its path and calls `r_open_file` on the layer that wins it.
//! The hooks on both `r_open_file`s pass straight through unless [`forced`]
//! is running on the thread; then they record which mods have the file and
//! may serve it from another layer of the same directory instead.
//!
//! Everything is found by export name and checked before use: each hooked
//! entry's bytes, each method's place in its class's exported vtable, and the
//! system's `find` (vtable +0x30) by its call to the `fs_guider` constructor.
//! Layouts read at run time: a directory holds its layers in a `std::list`
//! (sentinel +0, size +8; a node's next +0, layer +0x10) and its name as a
//! `std::wstring` at +0x10; a `find` result is `{node*, depth}` and a node's
//! directory is behind the pointer at +0x28 (`*(*(node + 0x28))`, as
//! `fs_guider::item` reads it); an `fs_path` starts with its `std::wstring`.
use core::ffi::c_void;
use std::cell::RefCell;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::OnceLock;

/// The two layer classes, in the order of [`OPENS`].
const KINDS: [&str; 2] = ["hdd", "zip"];

/// The entry instructions each hook relocates, all position-independent:
/// hdd `mov [rsp+0x18],rbx; mov [rsp+0x10],rdx; push rbp; push rsi; push rdi;
/// push r12`, zip `push rbx; sub rsp,0x30`.
pub(crate) const ENTRIES: [&[u8]; 2] = [
    &[
        0x48, 0x89, 0x5c, 0x24, 0x18, 0x48, 0x89, 0x54, 0x24, 0x10, 0x55, 0x56, 0x57, 0x41, 0x54,
    ],
    &[0x40, 0x53, 0x48, 0x83, 0xec, 0x30],
];

const PRIORITY: &str = "?priority@sub_fs@zfs@@UEBAHXZ";
const INSTANCE: &str = "?instance@system@zfs@@SAPEAV12@XZ";
const GUIDER: &str = "??0fs_guider@zfs@@QEAA@AEBVfs_path@1@@Z";
/// The system vtable slot of `find`, and how far into it the guider call is.
const FIND_SLOT: usize = 0x30;
const FIND_REACH: usize = 0x60;
const MAX_LAYERS: usize = 256;

fn open_name(kind: &str) -> String {
    format!(
        "?r_open_file@{kind}_sub_fs@zfs@@UEBA?AV?$unique_ptr@V?$basic_istream@DU?$char_traits@D@std@@@std@@U?$default_delete@V?$basic_istream@DU?$char_traits@D@std@@@std@@@2@@std@@AEBVfs_path@2@_N@Z"
    )
}

/// One layer class's vtable and methods, as rvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Class {
    pub vtable: usize,
    pub open: usize,
    exists: usize,
    date: usize,
    disk_path: usize,
}

/// zfs.dll's exports this module uses, as rvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layout {
    pub classes: [Class; 2],
    priority: usize,
    instance: usize,
    guider: usize,
}

/// The rva of export `name` in a mapped PE `image`.
fn export(image: &[u8], name: &str) -> Option<usize> {
    let u32_at = |at: usize| -> Option<usize> {
        Some(u32::from_le_bytes(image.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    let pe = u32_at(0x3c)?;
    // The export directory is the first data directory of a PE32+ header.
    let directory = u32_at(pe + 0x18 + 0x70)?;
    let count = u32_at(directory + 0x18)?;
    let functions = u32_at(directory + 0x1c)?;
    let names = u32_at(directory + 0x20)?;
    let ordinals = u32_at(directory + 0x24)?;
    (0..count).find_map(|i| {
        let at = u32_at(names + 4 * i)?;
        let end = at + image.get(at..)?.iter().position(|&b| b == 0)?;
        if &image[at..end] != name.as_bytes() {
            return None;
        }
        let ordinal = u16::from_le_bytes(image.get(ordinals + 2 * i..)?.get(..2)?.try_into().ok()?);
        u32_at(functions + 4 * ordinal as usize)
    })
}

/// Resolve and check zfs.dll's layout in `image`, loaded at `base` (for a
/// mapped file, its preferred base, as its vtables hold).
pub(crate) fn layout(image: &[u8], base: usize) -> Result<Layout, String> {
    let find = |name: &str| export(image, name).ok_or_else(|| format!("zfs.dll lacks {name}"));
    let priority = find(PRIORITY)?;
    let mut classes = Vec::new();
    for (kind, entry) in KINDS.into_iter().zip(ENTRIES) {
        let class = Class {
            vtable: find(&format!("??_7{kind}_sub_fs@zfs@@6B@"))?,
            open: find(&open_name(kind))?,
            exists: find(&format!("?file_exists@{kind}_sub_fs@zfs@@UEBA_NAEBVfs_path@2@@Z"))?,
            date: find(&format!("?date@{kind}_sub_fs@zfs@@UEBA_JAEBVfs_path@2@@Z"))?,
            disk_path: find(&format!(
                "?disk_path@{kind}_sub_fs@zfs@@UEBAAEBV?$basic_string@_WU?$char_traits@_W@std@@V?$allocator@_W@2@@std@@XZ"
            ))?,
        };
        if image.get(class.open..class.open + entry.len()) != Some(entry) {
            return Err(format!("{kind}_sub_fs::r_open_file starts with other code"));
        }
        // Each method is called directly, so it must be the one the class's
        // vtable dispatches to.
        let slots: Vec<usize> = (0..32)
            .map_while(|slot| {
                let at = class.vtable + 8 * slot;
                let value = u64::from_le_bytes(image.get(at..at + 8)?.try_into().ok()?) as usize;
                value.checked_sub(base).filter(|&rva| rva < image.len())
            })
            .collect();
        for (what, rva) in [
            ("r_open_file", class.open),
            ("file_exists", class.exists),
            ("date", class.date),
            ("disk_path", class.disk_path),
            ("priority", priority),
        ] {
            if !slots.contains(&rva) {
                return Err(format!("{kind}_sub_fs's vtable lacks its {what}"));
            }
        }
        classes.push(class);
    }
    Ok(Layout {
        classes: [classes[0], classes[1]],
        priority,
        instance: find(INSTANCE)?,
        guider: find(GUIDER)?,
    })
}

/// The `r_open_file` trampolines, hdd then zip.
pub(crate) static OPENS: [AtomicPtr<c_void>; 2] = [
    AtomicPtr::new(core::ptr::null_mut()),
    AtomicPtr::new(core::ptr::null_mut()),
];
/// zfs.dll's base and layout, set once the hooks are installed.
pub(crate) static LIVE: OnceLock<(usize, Layout)> = OnceLock::new();

type Open = unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void, bool) -> *mut c_void;
type Exists = unsafe extern "C" fn(*mut c_void, *const c_void) -> bool;
type Date = unsafe extern "C" fn(*mut c_void, *const c_void) -> i64;
type DiskPath = unsafe extern "C" fn(*mut c_void) -> *const u8;
type Priority = unsafe extern "C" fn(*mut c_void) -> i32;
type Instance = unsafe extern "C" fn() -> *mut c_void;
type Find = unsafe extern "C" fn(*mut c_void, *mut [usize; 2], *const c_void) -> *mut c_void;

/// Which layer a forced open reads from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// The layer zfs picks; only record which mods have the file.
    Probe,
    /// The best layer that is not an enabled mod.
    Stock,
    /// The named enabled mod's layer.
    Mod(String),
}

/// What the opens under [`forced`] found.
#[derive(Debug, Default)]
pub(crate) struct Visit {
    pub opened: u32,
    /// An open was served by zfs's own pick: the target lacks the file, or
    /// the layers could not be read.
    pub missed: bool,
    /// Enabled mods whose layer has a file that was opened.
    pub mods: Vec<String>,
    /// One line per open, for the log.
    pub notes: Vec<String>,
}

thread_local! {
    static FORCE: RefCell<Option<(Target, Visit)>> = const { RefCell::new(None) };
}

/// Run `body` with this thread's zfs opens sent to `target`.
pub(crate) fn forced<R>(target: Target, body: impl FnOnce() -> R) -> (R, Visit) {
    let outer = FORCE.with(|force| force.borrow_mut().replace((target, Visit::default())));
    let result = body();
    let (_, visit) = FORCE
        .with(|force| core::mem::replace(&mut *force.borrow_mut(), outer))
        .expect("forced state is restored only here");
    (result, visit)
}

pub(crate) unsafe extern "C" fn open_hdd(
    this: *mut c_void,
    out: *mut c_void,
    path: *const c_void,
    flag: bool,
) -> *mut c_void {
    open(0, this, out, path, flag)
}

pub(crate) unsafe extern "C" fn open_zip(
    this: *mut c_void,
    out: *mut c_void,
    path: *const c_void,
    flag: bool,
) -> *mut c_void {
    open(1, this, out, path, flag)
}

unsafe fn open(
    kind: usize,
    this: *mut c_void,
    out: *mut c_void,
    path: *const c_void,
    flag: bool,
) -> *mut c_void {
    let original = |kind: usize, this: *mut c_void| {
        let open: Open = core::mem::transmute(OPENS[kind].load(Ordering::Acquire));
        open(this, out, path, flag)
    };
    // The borrow is never held across a call into the game.
    let target = FORCE.with(|force| force.borrow().as_ref().map(|(target, _)| target.clone()));
    let (Some(target), Some((base, layout)), Some(mods)) =
        (target, LIVE.get(), crate::native::MODS.get())
    else {
        return original(kind, this);
    };
    let name = wide(path.cast()).unwrap_or_default();
    let (pick, mods_with_file, note) = match layers(*base, layout, path) {
        Ok(layers) => {
            let (pick, mods_with_file, note) = choose(&layers, &target, this, mods, &name);
            (pick.cloned(), mods_with_file, note)
        }
        Err(error) => (None, vec![], format!("{name}: layers unread ({error})")),
    };
    let served = match &pick {
        Some(layer) if layer.this != this => {
            original(layer.kind, layer.this);
            true
        }
        _ => false,
    };
    FORCE.with(|force| {
        if let Some((_, visit)) = force.borrow_mut().as_mut() {
            visit.opened += 1;
            visit.missed |= pick.is_none() && target != Target::Probe;
            for folder in mods_with_file {
                if !visit.mods.contains(&folder) {
                    visit.mods.push(folder);
                }
            }
            visit.notes.push(note);
        }
    });
    if served {
        out
    } else {
        original(kind, this)
    }
}

/// One layer of the directory that holds a file.
#[derive(Debug, Clone)]
pub(crate) struct Layer {
    pub this: *mut c_void,
    pub kind: usize,
    pub priority: i32,
    pub date: i64,
    pub disk: String,
    pub has: bool,
}

/// The layers of the deepest mounted directory on `path`. That directory is
/// often the mount root, whose name is no folder of `path`, so the name is only
/// read for the log; the list's size and each layer's vtable check the layout.
unsafe fn layers(base: usize, layout: &Layout, path: *const c_void) -> Result<Vec<Layer>, String> {
    let instance: Instance = core::mem::transmute(base + layout.instance);
    let system = instance();
    if system.is_null() {
        return Err("no zfs system".into());
    }
    let find = *(*(system as *const *const usize)).add(FIND_SLOT / 8);
    if !calls(find, base + layout.guider) {
        return Err(format!(
            "the system's find (+{:#x}) does not walk a guider",
            find - base
        ));
    }
    let find: Find = core::mem::transmute(find);
    let mut found = [0usize; 2];
    find(system, &mut found, path);
    let node = found[0] as *const u8;
    if node.is_null() {
        return Err("no mounted directory".into());
    }
    let holder = *(node.add(0x28) as *const *const *const u8);
    if holder.is_null() {
        return Err("the node has no directory".into());
    }
    let directory = *holder;
    if directory.is_null() {
        return Err("the node has no directory".into());
    }
    let name = wide(directory.add(0x10)).ok_or("unreadable directory name")?;
    let sentinel = *(directory as *const *const u8);
    let size = *(directory.add(8) as *const usize);
    if sentinel.is_null() || size > MAX_LAYERS {
        return Err(format!("directory {name} holds {size} layers"));
    }
    let priority: Priority = core::mem::transmute(base + layout.priority);
    let mut layers = Vec::with_capacity(size);
    let mut node = *(sentinel as *const *const u8);
    for _ in 0..size {
        if node.is_null() || node == sentinel {
            return Err(format!("directory {name}'s list is shorter than {size}"));
        }
        let this = *(node.add(0x10) as *const *mut c_void);
        let vtable = *(this as *const usize);
        let Some(kind) = (0..2).find(|&k| vtable == base + layout.classes[k].vtable) else {
            return Err(format!("a layer of {name} is neither hdd nor zip"));
        };
        let class = &layout.classes[kind];
        let exists: Exists = core::mem::transmute(base + class.exists);
        let date: Date = core::mem::transmute(base + class.date);
        let disk_path: DiskPath = core::mem::transmute(base + class.disk_path);
        let has = exists(this, path);
        layers.push(Layer {
            this,
            kind,
            priority: priority(this),
            date: if has { date(this, path) } else { 0 },
            disk: wide(disk_path(this)).unwrap_or_default(),
            has,
        });
        node = *(node as *const *const u8);
    }
    if node != sentinel {
        return Err(format!("directory {name}'s list is longer than {size}"));
    }
    Ok(layers)
}

/// The layer `target` reads, the enabled mods that have the file, and a log
/// line. `chosen` is the layer zfs picked.
fn choose<'a>(
    layers: &'a [Layer],
    target: &Target,
    chosen: *mut c_void,
    mods: &[String],
    name: &str,
) -> (Option<&'a Layer>, Vec<String>, String) {
    let owner = |layer: &Layer| mod_folder(&layer.disk, mods);
    let with_file: Vec<String> = layers
        .iter()
        .filter(|layer| layer.has)
        .filter_map(|layer| owner(layer).cloned())
        .collect();
    let pick = match target {
        Target::Probe => layers.iter().find(|layer| layer.this == chosen),
        Target::Stock => layers
            .iter()
            .filter(|layer| layer.has && owner(layer).is_none())
            .max_by_key(|layer| (layer.priority, layer.date)),
        Target::Mod(folder) => layers
            .iter()
            .find(|layer| layer.has && owner(layer) == Some(folder)),
    };
    let describe = |layer: &Layer| {
        format!(
            "{} ({}, priority {}{})",
            layer.disk,
            KINDS[layer.kind],
            layer.priority,
            if layer.has { "" } else { ", lacks it" }
        )
    };
    let zfs_pick = layers
        .iter()
        .find(|layer| layer.this == chosen)
        .map_or_else(|| "a layer outside the directory".into(), describe);
    let note = match pick {
        Some(layer) => format!(
            "{name}: {target:?} reads {}; zfs picked {zfs_pick}",
            describe(layer)
        ),
        None => format!(
            "{name}: no layer for {target:?} among {}; zfs picked {zfs_pick}",
            layers.iter().map(describe).collect::<Vec<_>>().join(", ")
        ),
    };
    (pick, with_file, note)
}

/// The enabled mod whose folder `disk` is in: its path has the components
/// `mods` then the folder, in any case.
pub(crate) fn mod_folder<'a>(disk: &str, mods: &'a [String]) -> Option<&'a String> {
    let parts: Vec<&str> = disk.split(['/', '\\']).collect();
    parts.windows(2).rev().find_map(|pair| {
        if !pair[0].eq_ignore_ascii_case("mods") {
            return None;
        }
        mods.iter()
            .find(|folder| folder.eq_ignore_ascii_case(pair[1]))
    })
}

/// Whether the code at `function` calls `target` within its first bytes.
unsafe fn calls(function: usize, target: usize) -> bool {
    let code = core::slice::from_raw_parts(function as *const u8, FIND_REACH);
    (0..FIND_REACH - 4).any(|i| {
        code[i] == 0xe8 && {
            let offset = i32::from_le_bytes(code[i + 1..i + 5].try_into().unwrap());
            (function + i + 5).wrapping_add_signed(offset as isize) == target
        }
    })
}

/// An MSVC x64 `std::wstring` at `at`.
unsafe fn wide(at: *const u8) -> Option<String> {
    if at.is_null() {
        return None;
    }
    let size = *(at.add(0x10) as *const usize);
    let capacity = *(at.add(0x18) as *const usize);
    if size > capacity || capacity > 0x8000 {
        return None;
    }
    let data = if capacity >= 8 {
        *(at as *const *const u16)
    } else {
        at as *const u16
    };
    Some(String::from_utf16_lossy(core::slice::from_raw_parts(
        data, size,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use defiance_core::sites::{reference, BUILDS};

    /// The builds that ship zfs.dll in `bin/`, with each class's
    /// `r_open_file` (hdd, zip).
    const EXPECTED: [(&str, [usize; 2]); 5] = [
        ("gog/2026-09-25", [0x6c70, 0x13270]),
        ("gog/2026-10-07", [0x63e0, 0x13bb0]),
        ("steam/2026-10-07", [0x63e0, 0x13bb0]),
        ("gog/2026-12-10", [0x6ba0, 0x25a50]),
        ("steam/2026-12-10", [0x6ba0, 0x25a50]),
    ];

    #[test]
    fn the_layout_resolves_in_every_build_with_zfs() {
        for build in BUILDS {
            let Some(mapped) = reference(build, "zfs.dll") else {
                continue;
            };
            let found = layout(&mapped.image, mapped.base);
            let found = found.unwrap_or_else(|error| panic!("{build}: {error}"));
            if let Some((_, opens)) = EXPECTED.iter().find(|(name, _)| *name == build) {
                assert_eq!(found.classes.map(|class| class.open), *opens, "{build}");
            }
        }
    }

    #[test]
    fn a_changed_entry_is_refused() {
        let Some(mut mapped) = reference("gog/2026-10-07", "zfs.dll") else {
            return;
        };
        let open = layout(&mapped.image, mapped.base).unwrap().classes[1].open;
        mapped.image[open] = 0xcc;
        assert_eq!(
            layout(&mapped.image, mapped.base),
            Err("zip_sub_fs::r_open_file starts with other code".into())
        );
    }

    #[test]
    fn mod_layers_are_found_by_folder() {
        let mods = vec!["Long Supply".to_string(), "tanks".to_string()];
        let found = |disk| mod_folder(disk, &mods).map(String::as_str);
        assert_eq!(
            found(r"C:\Games\Defiance\mods\long supply\data.zip"),
            Some("Long Supply")
        );
        assert_eq!(found("D:/x/Mods/TANKS"), Some("tanks"));
        assert_eq!(found(r"C:\Games\Defiance\mods\other"), None);
        assert_eq!(found(r"C:\Games\Defiance\tanks"), None);
    }

    #[test]
    fn the_stock_pick_skips_mods_and_ranks_by_priority_then_date() {
        let layer = |n: usize, priority, date, disk: &str, has| Layer {
            this: n as *mut c_void,
            kind: 0,
            priority,
            date,
            disk: disk.into(),
            has,
        };
        let layers = [
            layer(1, 5, 9, "game/mods/a", true),
            layer(2, 1, 3, "game/data.zip", true),
            layer(3, 1, 4, "game/patch.zip", true),
            layer(4, 2, 0, "game/new.zip", false),
            layer(5, 0, 0, "game/mods/b", false),
        ];
        let mods = vec!["a".to_string(), "b".to_string()];
        let pick = |target| {
            choose(
                &layers,
                &target,
                std::ptr::dangling_mut::<c_void>(),
                &mods,
                "x",
            )
            .0
            .map(|l| l.this as usize)
        };
        assert_eq!(pick(Target::Stock), Some(3));
        assert_eq!(pick(Target::Mod("a".into())), Some(1));
        assert_eq!(pick(Target::Mod("b".into())), None);
        assert_eq!(pick(Target::Probe), Some(1));
        assert_eq!(
            choose(
                &layers,
                &Target::Probe,
                std::ptr::dangling_mut::<c_void>(),
                &mods,
                "x"
            )
            .1,
            ["a"]
        );
    }
}
