//! The detours. The species row reader records each row's
//! `supply_radius_ammo`, `supply_radius_fuel` and `supply_radius_spares`
//! cells in a side table keyed by the species sysname. Each supply
//! facet's query and visual entries then write the owner's radius into the
//! facet before the stock code reads it: the row's column, else the
//! `gameplay.ini` default, else the stock radius.
use core::ffi::c_void;
use defiance_api::{Api, LOG_INFO, LOG_WARN};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

/// The bytes of an MSVC `std::string`.
const STRING_SIZE: usize = 0x20;
/// The reader's species info object and row view.
const READER_OBJECT: usize = 0xc8;
const READER_VIEW: usize = 0x20;
/// The row view's column header: `{ names, count }`.
const VIEW_HEADER: usize = 0x58;
/// A facet's junction, the junction's entity, and the entity's virtual
/// getter of its species info.
const FACET_JUNCTION: usize = 0x10;
const JUNCTION_ENTITY: usize = 0x10;
const ENTITY_INFO_SLOT: usize = 0x50;
/// The species info's sysname: the `IScriptInfo` base name string.
const INFO_SYSNAME: usize = 0x08;

/// One of the three supplies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Ammo,
    Fuel,
    Spares,
}

impl Kind {
    pub(crate) const ALL: [Kind; 3] = [Kind::Ammo, Kind::Fuel, Kind::Spares];

    fn index(self) -> usize {
        self as usize
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Ammo => "ammo",
            Kind::Fuel => "fuel",
            Kind::Spares => "spares",
        }
    }

    /// The species table column.
    fn column(self) -> &'static str {
        match self {
            Kind::Ammo => "supply_radius_ammo",
            Kind::Fuel => "supply_radius_fuel",
            Kind::Spares => "supply_radius_spares",
        }
    }

    /// Where the facet keeps its radius. The spares facet has no field: +0x5c
    /// is padding, which the patched load in the spares query reads instead
    /// of its constant.
    fn field(self) -> usize {
        match self {
            Kind::Ammo => 0x5c,
            Kind::Fuel => 0x78,
            Kind::Spares => 0x5c,
        }
    }
}

/// Where a facet's radius came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Column,
    Default,
    Stock,
}

impl Source {
    fn describe(self) -> &'static str {
        match self {
            Source::Column => "its species column",
            Source::Default => "the gameplay.ini default",
            Source::Stock => "the stock radius",
        }
    }
}

pub(crate) static API: AtomicPtr<Api> = AtomicPtr::new(core::ptr::null_mut());
pub(crate) static READER: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
pub(crate) static LOOKUP: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());
/// The game's global ammo and fuel radius.
pub(crate) static GLOBAL: AtomicPtr<f32> = AtomicPtr::new(core::ptr::null_mut());
/// The `gameplay.ini` defaults as `f32` bits, in [`Kind::ALL`] order; 0 is
/// unset.
pub(crate) static DEFAULTS: [AtomicU32; 3] =
    [AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)];

/// Species rows with a radius column, by sysname. The sysname, not the info
/// object, is the key: an entity can report a different info object for the
/// same species than the one its row was read into.
static SPECIES: Mutex<BTreeMap<Vec<u8>, [Option<f32>; 3]>> = Mutex::new(BTreeMap::new());

fn species() -> std::sync::MutexGuard<'static, BTreeMap<Vec<u8>, [Option<f32>; 3]>> {
    SPECIES.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe fn log(level: u32, text: &str) {
    let Some(api) = API.load(Ordering::Acquire).as_ref() else {
        return;
    };
    if let Ok(text) = std::ffi::CString::new(text) {
        (api.log)(level, text.as_ptr());
    }
}

/// Logs `text` the first time it is seen.
unsafe fn log_once(level: u32, text: String) {
    static SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let first = SEEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(text.clone());
    if first {
        log(level, &text);
    }
}

/// An MSVC `std::string`: the text inline when `cap` is at most 15, else a
/// pointer to it in the first eight bytes.
#[repr(C)]
pub(crate) struct MsvcString {
    buf: [u8; 16],
    size: usize,
    cap: usize,
}

const _: () = assert!(core::mem::size_of::<MsvcString>() == STRING_SIZE);

impl MsvcString {
    /// A NUL-terminated copy of `bytes`, inline when it fits; a longer one is
    /// kept in `heap`, which must outlive the string.
    pub(crate) fn new(bytes: &[u8], heap: &mut Vec<Box<[u8]>>) -> Self {
        let mut buf = [0; 16];
        if bytes.len() < 16 {
            buf[..bytes.len()].copy_from_slice(bytes);
            return MsvcString {
                buf,
                size: bytes.len(),
                cap: 15,
            };
        }
        let mut text = Vec::with_capacity(bytes.len() + 1);
        text.extend_from_slice(bytes);
        text.push(0);
        let text = text.into_boxed_slice();
        buf[..8].copy_from_slice(&(text.as_ptr() as usize).to_le_bytes());
        heap.push(text);
        MsvcString {
            buf,
            size: bytes.len(),
            cap: bytes.len(),
        }
    }

    /// The text.
    ///
    /// # Safety
    /// `self` must be a live MSVC string.
    pub(crate) unsafe fn bytes(&self) -> &[u8] {
        let text = if self.cap > 15 {
            usize::from_le_bytes(self.buf[..8].try_into().unwrap()) as *const u8
        } else {
            self.buf.as_ptr()
        };
        core::slice::from_raw_parts(text, self.size)
    }
}

/// A radius from a cell or setting: a finite number that is not negative.
/// Empty text is unset; 0 is unset too, so a row can opt out of a default.
pub(crate) fn parse(text: &str) -> Result<Option<f32>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    match text.parse::<f32>() {
        Ok(value) if value.is_finite() && value >= 0.0 => Ok((value > 0.0).then_some(value)),
        _ => Err(format!("{text:?} is not a radius")),
    }
}

/// The radius and its source: the column, else the default, else stock.
pub(crate) fn choose(column: Option<f32>, default: Option<f32>, stock: f32) -> (f32, Source) {
    match (column, default) {
        (Some(value), _) => (value, Source::Column),
        (None, Some(value)) => (value, Source::Default),
        (None, None) => (stock, Source::Stock),
    }
}

type Reader = unsafe extern "C" fn(usize);
type Lookup =
    unsafe extern "C" fn(usize, *const MsvcString, *const MsvcString, usize) -> *const MsvcString;
type Facet = unsafe extern "C" fn(usize) -> usize;
type InfoGetter = unsafe extern "C" fn(usize) -> usize;

/// The species row reader: runs the stock reader, then records the row's
/// radius columns, or forgets its species when it has none.
pub(crate) unsafe extern "C" fn read_row(reader: usize) {
    let original: Reader = core::mem::transmute(READER.load(Ordering::Acquire));
    original(reader);
    let info = *((reader + READER_OBJECT) as *const usize);
    if info == 0 {
        return;
    }
    let lookup: Lookup = core::mem::transmute(LOOKUP.load(Ordering::Acquire));
    let radii = columns(reader + READER_VIEW, |view, key, default| {
        lookup(view, key, default, 0)
    });
    let name = sysname(info);
    if name.is_empty() {
        return;
    }
    if radii.iter().any(Option::is_some) {
        species().insert(name, radii);
    } else {
        species().remove(&name);
    }
}

/// The sysname of the species `info`, or nothing when the string does not
/// look live.
unsafe fn sysname(info: usize) -> Vec<u8> {
    let name = &*((info + INFO_SYSNAME) as *const MsvcString);
    if name.cap < 15 || name.size > name.cap || name.size > 0x100 {
        return Vec::new();
    }
    name.bytes().to_vec()
}

/// The row's radius cells. `lookup` is the game's cell lookup on the row
/// view; it is asked only for columns the header has, so it never takes its
/// missing-column path.
unsafe fn columns(
    view: usize,
    lookup: impl Fn(usize, *const MsvcString, *const MsvcString) -> *const MsvcString,
) -> [Option<f32>; 3] {
    let mut radii = [None; 3];
    let header = *((view + VIEW_HEADER) as *const *const usize);
    if header.is_null() || *header == 0 {
        return radii;
    }
    let names = core::slice::from_raw_parts(*header as *const MsvcString, *header.add(1));
    let mut heap = Vec::new();
    let empty = MsvcString::new(b"", &mut heap);
    for kind in Kind::ALL {
        let name = kind.column().as_bytes();
        if !names.iter().any(|column| column.bytes() == name) {
            continue;
        }
        let key = MsvcString::new(name, &mut heap);
        let cell = &*lookup(view, &key, &empty);
        let text = String::from_utf8_lossy(cell.bytes());
        match parse(&text) {
            Ok(value) => radii[kind.index()] = value,
            Err(error) => log_once(
                LOG_WARN,
                format!(
                    "supply radius: {} {error}; the cell is ignored",
                    kind.column()
                ),
            ),
        }
    }
    radii
}

/// The entity that owns `facet` and its species info, or zeros.
unsafe fn owner(facet: usize) -> (usize, usize) {
    let junction = *((facet + FACET_JUNCTION) as *const usize);
    if junction == 0 {
        return (0, 0);
    }
    let entity = *((junction + JUNCTION_ENTITY) as *const usize);
    if entity == 0 {
        return (0, 0);
    }
    let vtable = *(entity as *const usize);
    let info: InfoGetter = core::mem::transmute(*((vtable + ENTITY_INFO_SLOT) as *const usize));
    (entity, info(entity))
}

/// Writes the owner's radius into `facet`. Ammo and fuel facets keep their
/// own field when the radius is stock; the spares facet always gets one,
/// since the patched spares load reads padding.
unsafe fn apply(facet: usize, kind: Kind) {
    let (entity, info) = owner(facet);
    let name = if info == 0 { Vec::new() } else { sysname(info) };
    let column = species().get(&name).and_then(|radii| radii[kind.index()]);
    let default = match DEFAULTS[kind.index()].load(Ordering::Relaxed) {
        0 => None,
        bits => Some(f32::from_bits(bits)),
    };
    let stock = match kind {
        Kind::Spares => crate::sites::SPARES_STOCK,
        Kind::Ammo | Kind::Fuel => *GLOBAL.load(Ordering::Acquire),
    };
    let (radius, source) = choose(column, default, stock);
    if info != 0 {
        log_once(
            LOG_INFO,
            format!(
                "supply radius: {} (entity {entity:#x}, species {info:#x}) {} radius {radius} from {}",
                String::from_utf8_lossy(&name),
                kind.name(),
                source.describe()
            ),
        );
    }
    if source != Source::Stock || kind == Kind::Spares {
        *((facet + kind.field()) as *mut f32) = radius;
    }
}

/// A facet entry detour and its original. The original's result passes
/// through in `rax`.
macro_rules! facet {
    ($detour:ident, $original:ident, $kind:expr) => {
        pub(crate) static $original: AtomicPtr<c_void> = AtomicPtr::new(core::ptr::null_mut());

        pub(crate) unsafe extern "C" fn $detour(facet: usize) -> usize {
            apply(facet, $kind);
            let original: Facet = core::mem::transmute($original.load(Ordering::Acquire));
            original(facet)
        }
    };
}

facet!(ammo_query, AMMO_QUERY, Kind::Ammo);
facet!(ammo_visual, AMMO_VISUAL, Kind::Ammo);
facet!(fuel_refresh, FUEL_REFRESH, Kind::Fuel);
facet!(fuel_visual, FUEL_VISUAL, Kind::Fuel);
facet!(spares_query, SPARES_QUERY, Kind::Spares);

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(texts: &[&str], heap: &mut Vec<Box<[u8]>>) -> Vec<MsvcString> {
        texts
            .iter()
            .map(|text| MsvcString::new(text.as_bytes(), heap))
            .collect()
    }

    /// A row view over `columns` whose lookup returns `values`.
    fn read(columns_: &[&str], values: &[&str]) -> [Option<f32>; 3] {
        let mut heap = Vec::new();
        let names = strings(columns_, &mut heap);
        let values = strings(values, &mut heap);
        let header = [names.as_ptr() as usize, names.len()];
        let mut view = [0usize; 12];
        view[VIEW_HEADER / 8] = header.as_ptr() as usize;
        unsafe {
            columns(view.as_ptr() as usize, |_, key, _| {
                let key = (*key).bytes();
                let at = names.iter().position(|n| n.bytes() == key).unwrap();
                &values[at]
            })
        }
    }

    #[test]
    fn cells_are_read_from_the_columns_present() {
        let row = read(
            &["name", "supply_radius_fuel", "supply_radius_spares"],
            &["x", "35.5", ""],
        );
        assert_eq!(row, [None, Some(35.5), None]);
        let row = read(
            &[
                "supply_radius_ammo",
                "supply_radius_fuel",
                "supply_radius_spares",
            ],
            &["10", "-1", "0"],
        );
        assert_eq!(row, [Some(10.0), None, None]);
        assert_eq!(read(&["name"], &["x"]), [None; 3]);
    }

    #[test]
    fn an_empty_header_reads_nothing() {
        let view = [0usize; 12];
        let radii = unsafe { columns(view.as_ptr() as usize, |_, _, _| unreachable!()) };
        assert_eq!(radii, [None; 3]);
    }

    #[test]
    fn radii_parse_as_finite_non_negative_numbers() {
        assert_eq!(parse(" 25 "), Ok(Some(25.0)));
        assert_eq!(parse("0"), Ok(None));
        assert_eq!(parse(""), Ok(None));
        assert!(parse("-3").is_err());
        assert!(parse("inf").is_err());
        assert!(parse("NaN").is_err());
        assert!(parse("far").is_err());
    }

    #[test]
    fn the_column_beats_the_default_which_beats_stock() {
        assert_eq!(choose(Some(5.0), Some(9.0), 20.0), (5.0, Source::Column));
        assert_eq!(choose(None, Some(9.0), 20.0), (9.0, Source::Default));
        assert_eq!(choose(None, None, 20.0), (20.0, Source::Stock));
    }

    /// A facet whose owner reports `info`.
    struct Owned {
        facet: Box<[u8; 0x80]>,
        _junction: Box<[usize; 4]>,
        _entity: Box<[usize; 1]>,
        _vtable: Box<[usize; 16]>,
    }

    /// A species info: a vtable slot, then the sysname.
    #[repr(C)]
    struct Info {
        _vtable: usize,
        name: MsvcString,
    }

    const NAME: &[u8] = b"Fnd_test";

    /// The entity's info: a different object from the one the row reader
    /// saw, sharing its sysname.
    static INFO: Info = Info {
        _vtable: 0,
        name: MsvcString {
            buf: *b"Fnd_test\0\0\0\0\0\0\0\0",
            size: 8,
            cap: 15,
        },
    };

    unsafe extern "C" fn info_of(_entity: usize) -> usize {
        &INFO as *const Info as usize
    }

    fn owned() -> Owned {
        let mut vtable = Box::new([0usize; 16]);
        vtable[ENTITY_INFO_SLOT / 8] = info_of as *const () as usize;
        let entity = Box::new([vtable.as_ptr() as usize]);
        let mut junction = Box::new([0usize; 4]);
        junction[JUNCTION_ENTITY / 8] = entity.as_ptr() as usize;
        let mut facet = Box::new([0u8; 0x80]);
        facet[FACET_JUNCTION..FACET_JUNCTION + 8]
            .copy_from_slice(&(junction.as_ptr() as usize).to_le_bytes());
        Owned {
            facet,
            _junction: junction,
            _entity: entity,
            _vtable: vtable,
        }
    }

    fn field(owned: &Owned, kind: Kind) -> f32 {
        let at = kind.field();
        f32::from_le_bytes(owned.facet[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn a_facet_gets_its_owners_radius() {
        static STOCK: f32 = 40.0;
        GLOBAL.store((&STOCK as *const f32).cast_mut(), Ordering::Release);
        let mut owned = owned();
        let facet = owned.facet.as_mut_ptr() as usize;
        species().insert(NAME.to_vec(), [None, Some(12.0), None]);
        unsafe {
            // Stock ammo leaves the facet's own field alone.
            owned.facet[0x5c..0x60].copy_from_slice(&7.0f32.to_le_bytes());
            apply(facet, Kind::Ammo);
            assert_eq!(field(&owned, Kind::Ammo), 7.0);
            apply(facet, Kind::Fuel);
            assert_eq!(field(&owned, Kind::Fuel), 12.0);
            // Spares always writes, stock included.
            apply(facet, Kind::Spares);
            assert_eq!(field(&owned, Kind::Spares), 20.0);
        }
        species().remove(NAME);
    }

    #[test]
    fn an_unowned_facet_keeps_stock() {
        let mut facet = [0u8; 0x80];
        unsafe { apply(facet.as_mut_ptr() as usize, Kind::Spares) };
        assert_eq!(
            f32::from_le_bytes(facet[0x5c..0x60].try_into().unwrap()),
            20.0
        );
    }
}
