//! Optional union view. All native pointers are reacquired on the game thread.
use super::{read, Offsets, Pair};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
};
static SNAPSHOT: OnceLock<&'static defiance_api::SelectionSnapshotV1> = OnceLock::new();
static FUNCTIONS: OnceLock<[usize; 8]> = OnceLock::new();
pub static CLICK: AtomicUsize = AtomicUsize::new(0);
/// The hover trampoline, and the hover's callees in [`crate::sites::Sites::hover`] order.
pub static HOVER: AtomicUsize = AtomicUsize::new(0);
static HOVER_FUNCTIONS: OnceLock<[usize; 8]> = OnceLock::new();
/// The selected build's class offsets, set by `install` before any render.
static OFFSETS: OnceLock<Offsets> = OnceLock::new();
pub fn set_offsets(offsets: Offsets) {
    let _ = OFFSETS.set(offsets);
}
/// The reference build's values, used only if offsets were never set.
const REFERENCE: Offsets = Offsets {
    roster: 0x3b8,
    gunner_count: 0x130,
    gunner_get: 0x120,
    pool_get: 0x1b8,
    ai_set: 0x3e0,
    tooltip: 0x238,
};
fn offsets() -> Offsets {
    *OFFSETS.get().unwrap_or(&REFERENCE)
}
type Get = unsafe extern "C" fn(usize) -> usize;
type Set = unsafe extern "C" fn(usize, usize, u32);
type Fill = unsafe extern "C" fn(usize, usize, usize);
unsafe fn get(p: usize, offset: usize) -> usize {
    std::mem::transmute::<usize, Get>(read(read(p) + offset))(p)
}
unsafe fn kind(p: usize, flag: u32) -> bool {
    std::mem::transmute::<usize, unsafe extern "C" fn(usize, u32) -> u8>(read(read(p) + 0x98))(
        p, flag,
    ) != 0
}
unsafe fn vector(header: usize, stride: usize, bound: usize) -> Option<Vec<usize>> {
    let (a, b) = (read(header), read(header + 8));
    if b < a || (b - a) % stride != 0 || (b - a) / stride > bound || (a == 0 && b != 0) {
        return None;
    }
    Some((a..b).step_by(stride).collect())
}
#[derive(Clone)]
struct Source {
    entity: usize,
    ai: usize,
    records: Vec<[u64; 9]>,
    states: Vec<State>,
    /// Each record's counted users, in [`state`]'s order.
    bands: Vec<Vec<Band>>,
}
/// One counted user of a card: its readiness ([`readiness`]), or disabled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub ready: f32,
    pub disabled: bool,
}
/// What a card's reload bar shows: its enabled and counted users, its ready
/// share ([`State::reload_share`]) and each counted user's band.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reload {
    pub enabled: u32,
    pub total: u32,
    pub share: f32,
    pub bands: Vec<Band>,
}
impl Reload {
    fn new(state: State, bands: Vec<Band>) -> Self {
        Self {
            enabled: state.enabled,
            total: state.total,
            share: state.reload_share(),
            bands,
        }
    }
}
#[derive(Clone, Copy, Default)]
struct State {
    enabled: u32,
    total: u32,
    /// The users' summed readiness ([`readiness`]); a disabled user adds 0.
    ready: f32,
}
/// A user's readiness from the reload progress (Gun::vt+c8) of each gun that
/// has this ammunition loaded: the lowest progress in [0,1), or 1 when none
/// is reloading. A ready gun reports 1; NaN and out-of-range values are not
/// reloads. The same rule as the single-squad panel's `ammo_ui_ready`.
fn readiness(progress: impl IntoIterator<Item = f32>) -> f32 {
    progress
        .into_iter()
        .filter(|p| (0.0..1.0).contains(p))
        .fold(1.0, f32::min)
}
impl State {
    fn merge(&mut self, other: Self) {
        self.enabled = self.enabled.saturating_add(other.enabled);
        self.total = self.total.saturating_add(other.total);
        self.ready += other.ready;
    }
    /// The reload bar: the ready share of the selected users. Full when every
    /// user is enabled and ready; 2/3 at rest with two of three enabled.
    fn reload_share(self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.ready / self.total as f32).clamp(0.0, 1.0)
        }
    }
    fn mixed(self) -> bool {
        self.enabled > 0 && self.enabled < self.total
    }
    fn label(self) -> String {
        if self.mixed() {
            format!("{}/{}", self.enabled, self.total)
        } else {
            self.total.to_string()
        }
    }
}
#[derive(Clone)]
struct Card {
    record: [u64; 9],
    state: State,
    bands: Vec<Band>,
}
fn field(r: &[u64; 9], at: usize) -> u32 {
    (r[at / 8] >> ((at % 8) * 8)) as u32
}
fn set_field(r: &mut [u64; 9], at: usize, v: u32) {
    let shift = (at % 8) * 8;
    r[at / 8] = (r[at / 8] & !(0xffff_ffffu64 << shift)) | ((v as u64) << shift);
}
fn cards(sources: &[Source]) -> Vec<Card> {
    let mut result = BTreeMap::<u64, Card>::new();
    for source in sources {
        let records = source.records.iter().zip(&source.states);
        for ((r, state), bands) in records.zip(&source.bands) {
            if r[0] == 0 || state.total == 0 {
                continue;
            }
            if let Some(card) = result.get_mut(&r[0]) {
                for at in [0x28, 0x2c, 0x30, 0x34] {
                    let sum = field(&card.record, at).saturating_add(field(r, at));
                    set_field(&mut card.record, at, sum);
                }
                let disabled = u32::from(field(&card.record, 0x3c) != 0 && field(r, 0x3c) != 0);
                set_field(&mut card.record, 0x3c, disabled);
                card.state.merge(*state);
                card.bands.extend_from_slice(bands);
            } else {
                result.insert(
                    r[0],
                    Card {
                        record: *r,
                        state: *state,
                        bands: bands.clone(),
                    },
                );
            }
        }
    }
    result.into_values().collect()
}
unsafe fn indexed(p: usize, offset: usize, index: usize) -> usize {
    std::mem::transmute::<usize, unsafe extern "C" fn(usize, usize) -> usize>(read(
        read(p) + offset,
    ))(p, index)
}
// Same recipient rules as ammunition's single-squad panel: live members of
// this squad; a partial individual selection takes precedence over the squad.
// A unit without a squad roster (a vehicle: a plain AiFacet whose gunners are
// its turrets) is one user, with no individual pins (facet 0).
unsafe fn members(ai: usize, parent: usize) -> Option<Vec<(usize, usize)>> {
    let roster = get(ai, offsets().roster);
    if roster == 0 {
        return Some(vec![(ai, 0)]);
    }
    let header = get(roster, 0x68);
    if header == 0 {
        return None;
    }
    let mut members = Vec::new();
    for at in vector(header, 8, 100_000)? {
        let entity = read(at);
        if entity == 0 {
            continue;
        }
        let facets = get(entity, 0xb0);
        if facets == 0 {
            continue;
        }
        let facet = read(facets + 0x50);
        if facet == 0 || *((facet + 0x18) as *const u8) == 0 || read(facet + 0x28) != parent {
            continue;
        }
        members.push((read(facets + 0x28), facet));
    }
    let marked = members
        .iter()
        .filter(|(_, f)| get(*f, 0x58) as u8 != 0)
        .count();
    if marked > 0 && marked < members.len() {
        members.retain(|(_, f)| get(*f, 0x58) as u8 != 0);
    }
    Some(members)
}
unsafe fn guns(ai: usize) -> Vec<usize> {
    let mut result = Vec::new();
    if ai == 0 {
        return result;
    }
    for index in 0..get(ai, offsets().gunner_count).min(1024) {
        let gunner = indexed(ai, offsets().gunner_get, index);
        if gunner == 0 {
            continue;
        }
        for index in 0..get(gunner, 0xf0).min(1024) {
            let gun = indexed(gunner, 0xf8, index);
            if gun != 0 {
                result.push(gun);
            }
        }
    }
    result
}
unsafe fn state(
    record: &[u64; 9],
    index: usize,
    users: &[(Vec<usize>, usize)],
) -> (State, Vec<Band>) {
    let mut state = State::default();
    let mut bands = Vec::new();
    for (guns, facet) in users {
        let mut usable = false;
        let mut disabled = field(record, 0x3c) != 0;
        if index < 8
            && *facet != 0
            && *((facet + 0x19) as *const u8) == 0xa5
            && *((facet + 0x1e) as *const u8) & (1 << index) != 0
        {
            disabled = *((facet + 0x1f) as *const u8) & (1 << index) != 0;
        }
        let mut progress = Vec::new();
        for &gun in guns {
            // Compatibility includes alternative ammo; reload belongs only to
            // the ammo currently loaded into this gun (native vt+158).
            usable |= indexed(gun, 0x148, record[0] as usize) as u8 != 0;
            if get(gun, 0x158) != record[0] as usize {
                continue;
            }
            progress.push(std::mem::transmute::<
                usize,
                unsafe extern "C" fn(usize) -> f32,
            >(read(read(gun) + 0xc8))(gun));
        }
        if usable {
            state.total += 1;
            let ready = if disabled { 0.0 } else { readiness(progress) };
            if !disabled {
                state.enabled += 1;
                state.ready += ready;
            }
            bands.push(Band { ready, disabled });
        }
    }
    (state, bands)
}
/// Core's snapshot of the selected entities, in the game's selection order.
/// The count is checked again after the copy, so a selection that changes
/// between the two calls reads as unavailable for this frame.
unsafe fn selected(context: usize) -> Option<Vec<usize>> {
    let snapshot = SNAPSHOT.get()?;
    let player = context as *mut std::ffi::c_void;
    let count = (snapshot.copy_selected)(player, std::ptr::null_mut(), 0);
    if count == usize::MAX {
        return None;
    }
    let mut out = vec![std::ptr::null_mut(); count];
    if count > 0 && (snapshot.copy_selected)(player, out.as_mut_ptr(), count) != count {
        return None;
    }
    Some(out.into_iter().map(|e| e as usize).collect())
}
unsafe fn sources(menu: usize) -> Option<Vec<Source>> {
    // AmmunitionMenu's constructor (game+3df21) copies the server context
    // to +128 and LogicUtils world facade to +130. Other UI classes use the
    // opposite order. The context is the player context the snapshot takes;
    // the facade is not.
    let context = read(menu + 0x128);
    if context == 0 {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for e in selected(context)? {
        let e = squad_of(e);
        if e != 0 && seen.insert(e) {
            result.extend(source(e)?);
        }
    }
    Some(result)
}
/// The entity whose ammunition a selected entity shows: a soldier's squad, or
/// the entity itself; 0 when it has no squad facet or a soldier's squad is gone.
unsafe fn squad_of(e: usize) -> usize {
    let f = get(e, 0xb0);
    if f == 0 {
        return 0;
    }
    let facet = read(f + 0x50);
    if facet == 0 {
        return 0;
    }
    // A soldier stands for his squad. Any other selected unit (a squad or a
    // vehicle) is its own source; [`source`] leaves out anything without
    // ammunition of its own.
    if !kind(e, 0x20) {
        return e;
    }
    let parent = read(facet + 0x28);
    if parent == 0 {
        return 0;
    }
    let weak = read(parent + 0x10);
    if weak == 0 {
        return 0;
    }
    read(weak + 0x10)
}
/// An entity's pool records with their selected users. `Some(None)` skips an
/// entity without ammunition of its own; `None` is an unreadable roster or pool.
unsafe fn source(e: usize) -> Option<Option<Source>> {
    let facets = get(e, 0xb0);
    if facets == 0 {
        return Some(None);
    }
    let team = read(facets + 0x20);
    if team == 0 || get(team, 0x80) as u8 == 0 {
        return Some(None);
    }
    let ai = read(facets + 0x28);
    if ai == 0 {
        return Some(None);
    }
    let pool = get(ai, offsets().pool_get);
    if pool == 0 {
        return Some(None);
    }
    let header = get(pool, 0x48);
    if header == 0 {
        return Some(None);
    }
    let users: Vec<_> = members(ai, read(facets + 0x50))?
        .into_iter()
        .map(|(ai, facet)| (guns(ai), facet))
        .collect();
    // Only a source with guns has ammunition of its own to show.
    if users.iter().all(|(guns, _)| guns.is_empty()) {
        return Some(None);
    }
    let mut records = Vec::new();
    let mut states = Vec::new();
    let mut bands = Vec::new();
    for at in vector(header, 0x48, 128)? {
        let mut record = *(at as *const [u64; 9]);
        // Count selected compatible users, including partial-squad pins.
        let index = records.len();
        let (state, users) = state(&record, index, &users);
        set_field(&mut record, 0x3c, u32::from(state.enabled == 0));
        set_field(&mut record, 0x34, state.total);
        records.push(record);
        states.push(state);
        bands.push(users);
    }
    Some(Some(Source {
        entity: e,
        ai,
        records,
        states,
        bands,
    }))
}
/// The focused unit's reload bars in pool order, which is the native view's
/// slot order (`fillSlot` takes the record index as its slot).
pub unsafe fn native(entity: usize) -> Option<Vec<Reload>> {
    if entity == 0 {
        return None;
    }
    let e = squad_of(entity);
    if e == 0 {
        return None;
    }
    let source = source(e)??;
    let reloads = source.states.into_iter().zip(source.bands);
    Some(reloads.map(|(s, b)| Reload::new(s, b)).collect())
}
#[derive(Default)]
struct View {
    menu: usize,
    entities: Vec<usize>,
    types: Vec<u64>,
}
thread_local! { static VIEW: RefCell<View> = RefCell::new(View::default()); }
pub unsafe fn configure(base: usize, rvas: &[usize; 8], hover: &[usize; 8]) -> Result<(), String> {
    let snapshot = defiance_plugin::services::selection_snapshot()
        .ok_or("selection snapshot service unavailable")?;
    SNAPSHOT.get_or_init(|| snapshot);
    set_functions(base, rvas);
    HOVER_FUNCTIONS.get_or_init(|| hover.map(|rva| base + rva));
    Ok(())
}
/// The card helpers, in [`crate::sites::Sites::combined`] order. The reload
/// bars need only these, not the selection snapshot.
pub fn set_functions(base: usize, rvas: &[usize; 8]) {
    FUNCTIONS.get_or_init(|| rvas.map(|rva| base + rva));
}
pub fn functions() -> Option<&'static [usize; 8]> {
    FUNCTIONS.get()
}
pub unsafe fn visibility(widget: usize, value: u8) {
    if widget != 0 {
        std::mem::transmute::<usize, unsafe extern "C" fn(usize, u8)>(read(read(widget) + 0x48))(
            widget, value,
        );
    }
}
pub unsafe fn progress(widget: usize, value: f32, functions: &[usize; 8]) {
    if widget == 0 {
        return;
    }
    let value = value.clamp(0.0, 1.0);
    let stored = (widget + 0x1a8) as *mut f32;
    if *stored != value {
        *stored = value;
        std::mem::transmute::<usize, unsafe extern "C" fn(usize)>(functions[7])(widget);
    }
    visibility(widget, 1);
}
unsafe fn decorate(slot: usize, card: &Card, functions: &[usize; 8]) {
    let state = card.state;
    // fillSlot sets the quantity colour, so a mixed card keeps the native one.
    if state.mixed() {
        *((slot + 8) as *mut u32) = 1; // Like single-squad: next click enables all.
    }
    let label = read(slot + 0x40);
    if label != 0 {
        let text = state.label();
        // Borrowed MSVC long-string layout. Setter copies; it never owns text.
        let string = [text.as_ptr() as usize, 0, text.len(), text.len().max(16)];
        std::mem::transmute::<usize, Pair>(functions[6])(label, string.as_ptr() as usize);
    }
    progress(read(slot + 0x48), state.reload_share(), functions);
    let capacity = field(&card.record, 0x28);
    let fraction = if capacity == 0 {
        0.0
    } else {
        field(&card.record, 0x2c) as f32 / capacity as f32
    };
    progress(read(slot + 0x50), fraction, functions);
}
/// Draw combined cards over the native ones when two or more units with
/// ammunition are selected, and return the reload bars drawn, by slot.
pub unsafe fn render(menu: usize, count: usize) -> Option<Vec<Reload>> {
    VIEW.with(|v| *v.borrow_mut() = View::default());
    let sources = sources(menu)?;
    if sources.len() < 2 {
        return None;
    }
    let functions = FUNCTIONS.get()?;
    let cards = cards(&sources);
    for index in 0..count {
        let slot = menu + 0x180 + index * 0xb8;
        if let Some(card) = cards.get(index) {
            // Helpers change only this card's widgets. Never rewrite game pools.
            std::mem::transmute::<usize, Get>(functions[3])(slot);
            std::mem::transmute::<usize, Fill>(functions[1])(
                menu,
                index,
                card.record.as_ptr() as usize,
            );
            if field(&card.record, 0x3c) == 0 {
                std::mem::transmute::<usize, Get>(functions[5])(slot);
            } else {
                std::mem::transmute::<usize, Get>(functions[4])(slot);
            }
            decorate(slot, card, functions);
        } else {
            std::mem::transmute::<usize, Pair>(functions[2])(menu, index);
        }
    }
    VIEW.with(|v| {
        *v.borrow_mut() = View {
            menu,
            entities: sources.iter().map(|s| s.entity).collect(),
            types: cards.iter().take(count).map(|c| c.record[0]).collect(),
        }
    });
    let reloads = cards.into_iter().take(count);
    Some(reloads.map(|c| Reload::new(c.state, c.bands)).collect())
}

unsafe fn card_index(menu: usize, widget: usize, count: usize) -> Option<usize> {
    (0..count).find(|&index| {
        let slot = menu + 0x180 + index * 0xb8;
        [0x18, 0x20, 0x28, 0x30, 0x38]
            .iter()
            .any(|&at| read(slot + at) == widget)
    })
}

unsafe fn refresh(menu: usize) {
    std::mem::transmute::<usize, unsafe extern "C" fn(usize, f32)>(read(read(menu) + 0x38))(
        menu, 0.0,
    );
}

/// Step one eligible user for a combined card, using each squad's local pin
/// index. A nonzero result consumes the input even when every user is there.
pub unsafe extern "C" fn step(
    menu: *mut core::ffi::c_void,
    widget: *mut core::ffi::c_void,
    direction: i32,
) -> i32 {
    let menu = menu as usize;
    let widget = widget as usize;
    let cached = VIEW.with(|view| {
        let view = view.borrow();
        (view.menu, view.entities.clone(), view.types.clone())
    });
    if cached.0 != menu {
        return 0;
    }
    let Some(index) = card_index(menu, widget, cached.2.len()) else {
        return 0;
    };
    let ammo = cached.2[index] as usize;
    let Some(current) = sources(menu) else {
        refresh(menu);
        return 1;
    };
    if current
        .iter()
        .map(|source| source.entity)
        .collect::<Vec<_>>()
        != cached.1
    {
        refresh(menu);
        return 1;
    }
    let combined = cards(&current);
    if combined
        .get(index)
        .is_none_or(|card| card.record[0] != ammo as u64 || card.state.total == 0)
    {
        refresh(menu);
        return 1;
    }

    let mut chosen = None;
    'sources: for source in &current {
        let Some((local_index, record)) = source
            .records
            .iter()
            .enumerate()
            .find(|(_, record)| record[0] == ammo as u64 && field(record, 0x34) > 0)
        else {
            continue;
        };
        if local_index >= 8 {
            continue;
        }
        let facets = get(source.entity, 0xb0);
        if facets == 0 {
            continue;
        }
        let parent = read(facets + 0x50);
        let Some(users) = members(source.ai, parent) else {
            continue;
        };
        for (member_ai, facet) in users {
            // Slot steps use per-soldier pins, which vehicles do not have.
            if facet == 0 {
                continue;
            }
            let compatible = guns(member_ai)
                .into_iter()
                .any(|gun| indexed(gun, 0x148, ammo) as u8 != 0);
            if !compatible {
                continue;
            }
            let mut disabled = field(record, 0x3c) != 0;
            if *((facet + 0x19) as *const u8) == 0xa5
                && *((facet + 0x1e) as *const u8) & (1 << local_index) != 0
            {
                disabled = *((facet + 0x1f) as *const u8) & (1 << local_index) != 0;
            }
            if direction > 0 {
                if disabled {
                    chosen = Some((member_ai, facet, local_index));
                    break 'sources;
                }
            } else if !disabled {
                chosen = Some((member_ai, facet, local_index));
            }
        }
    }

    if let Some((member_ai, facet, local_index)) = chosen {
        let marker = (facet + 0x19) as *mut u8;
        let valid = (facet + 0x1e) as *mut u8;
        let disabled = (facet + 0x1f) as *mut u8;
        let bit = 1u8 << local_index;
        if *marker != 0xa5 {
            *valid = 0;
            *disabled = 0;
            *marker = 0xa5;
        }
        *valid |= bit;
        if direction > 0 {
            *disabled &= !bit;
        } else {
            *disabled |= bit;
            release_disabled(member_ai, ammo);
        }
    }
    refresh(menu);
    1
}

/// Release loaded rounds for the disabled weapon, returning its reservation.
unsafe fn release_disabled(ai: usize, ammo: usize) {
    for gun in guns(ai) {
        if *((gun + 0xdc) as *const u32) == 0 || read(gun + 0x50) != ammo {
            continue;
        }
        let release = read(read(gun) + 0xf8);
        if release != 0 {
            std::mem::transmute::<usize, unsafe extern "C" fn(usize) -> usize>(release)(gun);
        }
    }
}

pub unsafe extern "C" fn click(menu: usize, widget: usize) {
    let cached = VIEW.with(|v| {
        let v = v.borrow();
        (v.menu, v.entities.clone(), v.types.clone())
    });
    if cached.0 != menu {
        std::mem::transmute::<usize, Pair>(CLICK.load(Ordering::Relaxed))(menu, widget);
        return;
    }
    let index = card_index(menu, widget, cached.2.len());
    let Some(index) = index else {
        return;
    };
    // Never apply a stale displayed type to a newly selected set of squads.
    let Some(current) = sources(menu) else {
        return;
    };
    if current.iter().map(|s| s.entity).collect::<Vec<_>>() != cached.1 {
        return;
    }
    let ammo = cached.2[index];
    let targets: Vec<_> = current
        .iter()
        .flat_map(|s| {
            s.records
                .iter()
                .enumerate()
                .filter(move |(_, r)| r[0] == ammo && field(r, 0x34) > 0)
                .map(move |(i, r)| (s.ai, i, field(r, 0x3c)))
        })
        .collect();
    let combined = cards(&current);
    let Some(card) = combined.iter().find(|card| card.record[0] == ammo) else {
        return;
    };
    let disable = u32::from(card.state.enabled == card.state.total);
    for (ai, index, _) in targets {
        std::mem::transmute::<usize, Set>(read(read(ai) + offsets().ai_set))(ai, index, disable);
    }
    // Request the ordinary menu refresh; do not retain record/string pointers.
    refresh(menu);
}

/// Free a vector the game allocated, as the hover's inlined MSVC deallocate
/// does: large blocks are over-aligned and keep their real start before them.
unsafe fn release(header: &[usize; 3], free: usize) {
    let mut start = header[0];
    if start == 0 {
        return;
    }
    let mut bytes = (header[2] - start) & !7;
    if bytes >= 0x1000 {
        bytes += 0x27;
        start = read(start - 8);
    }
    std::mem::transmute::<usize, Pair>(free)(start, bytes);
}

/// Draw the hovered combined card's highlight, carrier markers and range
/// circles, as the native hover does for one squad, from every selected user
/// of the card's type.
unsafe fn draw(menu: usize, card: usize, ammo: usize, sources: &[Source], f: &[usize; 8]) {
    let slot =
        std::mem::transmute::<usize, unsafe extern "C" fn(usize, usize) -> i32>(f[1])(menu, card);
    std::mem::transmute::<usize, Get>(f[2])(
        (menu as isize + 0x180 + slot as isize * 0xb8) as usize,
    );
    let mut carriers = Vec::<usize>::new();
    for source in sources {
        if !source
            .records
            .iter()
            .any(|r| r[0] as usize == ammo && field(r, 0x34) > 0)
        {
            continue;
        }
        let mut list = [0usize; 3];
        std::mem::transmute::<usize, unsafe extern "C" fn(usize, usize, usize, usize) -> usize>(
            f[3],
        )(menu, list.as_mut_ptr() as usize, source.entity, ammo);
        if let Some(found) = vector(list.as_ptr() as usize, 8, 100_000) {
            carriers.extend(found.into_iter().map(|at| read(at)));
        }
        release(&list, f[7]);
    }
    // The helpers only read the list's begin and end.
    let end = carriers.as_ptr() as usize + carriers.len() * 8;
    let list = [carriers.as_ptr() as usize, end, end];
    let list = list.as_ptr() as usize;
    let (inner, outer) = (
        *((ammo + 0x1b4) as *const f32),
        *((ammo + 0x1b0) as *const f32),
    );
    let context = get(read(menu + 0x128), 0x50);
    // Like the native `ja`, a NaN on either side still draws.
    let beyond = |minimum: f32| minimum.partial_cmp(&outer) == Some(std::cmp::Ordering::Greater);
    if context != 0 && !beyond(*((context + 0x2a8) as *const f32)) {
        let circle = |at: usize, radius: f32| {
            std::mem::transmute::<usize, unsafe extern "C" fn(usize, usize, f32)>(at)(
                menu, list, radius,
            )
        };
        circle(f[4], inner);
        circle(f[5], outer);
    }
    std::mem::transmute::<usize, Fill>(f[6])(menu, list, ammo);
}

/// The card hover. Natively it reads the hovered card's type from the focused
/// squad's records at the card index, but combined cards are ordered by type,
/// so the combined view draws its own card's type and lets the native hover
/// run with no card hovered, which finishes the circle lists after them.
pub unsafe extern "C" fn hover(menu: usize, entity: usize) {
    let native = std::mem::transmute::<usize, Pair>(HOVER.load(Ordering::Relaxed));
    let cached = VIEW.with(|v| {
        let v = v.borrow();
        (v.menu == menu).then(|| (v.entities.clone(), v.types.clone()))
    });
    let (Some((entities, types)), Some(functions)) = (cached, HOVER_FUNCTIONS.get()) else {
        return native(menu, entity);
    };
    let hovered = (menu + 0x178) as *mut i32;
    let card = *hovered;
    // The native hover's own check that the focused unit can show ranges.
    let unit = if entity == 0 { 0 } else { get(entity, 0xb0) };
    if unit != 0 && read(unit + 0x28) != 0 {
        if let Some(&ammo) = usize::try_from(card).ok().and_then(|i| types.get(i)) {
            // A selection change since the render draws nothing until the next one.
            if let Some(current) = sources(menu) {
                if current.iter().map(|s| s.entity).collect::<Vec<_>>() == entities {
                    draw(menu, card as usize, ammo as usize, &current, functions);
                }
            }
        }
    }
    *hovered = -1;
    native(menu, entity);
    *hovered = card;
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readiness_is_the_lowest_reload_or_ready() {
        assert_eq!(readiness([]), 1.0);
        assert_eq!(readiness([1.0, f32::NAN, f32::INFINITY, -1.0, 2.0]), 1.0);
        assert_eq!(readiness([0.75, 1.0, 0.25]), 0.25);
        assert_eq!(readiness([0.0]), 0.0);
    }
    #[test]
    fn reload_share_counts_disabled_users_as_empty() {
        let at_rest = State {
            enabled: 2,
            total: 3,
            ready: 2.0,
        };
        assert!((at_rest.reload_share() - 2.0 / 3.0).abs() < 1e-6);
        let mut all = State {
            enabled: 3,
            total: 3,
            ready: 3.0,
        };
        assert_eq!(all.reload_share(), 1.0);
        all.merge(State {
            enabled: 1,
            total: 1,
            ready: 0.5,
        });
        assert_eq!(all.reload_share(), 3.5 / 4.0);
        assert_eq!(State::default().reload_share(), 0.0);
    }
    fn band(ready: f32, disabled: bool) -> Band {
        Band { ready, disabled }
    }
    fn record(id: u64, capacity: u32, rounds: u32, disabled: u32) -> [u64; 9] {
        let mut r = [0; 9];
        r[0] = id;
        for (at, v) in [
            (0x28, capacity),
            (0x2c, rounds),
            (0x34, 1),
            (0x3c, disabled),
        ] {
            set_field(&mut r, at, v);
        }
        r
    }
    #[test]
    fn union_merges_identity_not_local_slot_and_handles_mixed_state() {
        let sources = vec![
            Source {
                entity: 1,
                ai: 11,
                records: vec![record(100, 10, 8, 0), record(200, 20, 9, 1)],
                bands: vec![vec![band(1.0, false)], vec![band(0.0, true)]],
                states: vec![
                    State {
                        enabled: 1,
                        total: 1,
                        ..State::default()
                    },
                    State {
                        total: 1,
                        ..State::default()
                    },
                ],
            },
            Source {
                entity: 2,
                ai: 22,
                records: vec![record(300, 5, 2, 0), record(100, 10, 3, 1)],
                bands: vec![vec![band(0.5, false)], vec![band(0.0, true)]],
                states: vec![
                    State {
                        enabled: 1,
                        total: 1,
                        ..State::default()
                    },
                    State {
                        total: 1,
                        ..State::default()
                    },
                ],
            },
        ];
        let cards = cards(&sources);
        assert_eq!(
            cards.iter().map(|c| c.record[0]).collect::<Vec<_>>(),
            vec![100, 200, 300]
        );
        assert_eq!(field(&cards[0].record, 0x2c), 11);
        assert_eq!(field(&cards[0].record, 0x28), 20);
        assert_eq!(field(&cards[0].record, 0x34), 2);
        assert_eq!(field(&cards[0].record, 0x3c), 0);
        assert_eq!(field(&cards[1].record, 0x3c), 1);
        assert_eq!(cards[0].state.label(), "1/2");
        assert_eq!(cards[1].state.label(), "1");
        // A card's bands are its sources' users in selection order.
        assert_eq!(cards[0].bands, vec![band(1.0, false), band(0.0, true)]);
        assert_eq!(cards[2].bands, vec![band(0.5, false)]);
    }
}
