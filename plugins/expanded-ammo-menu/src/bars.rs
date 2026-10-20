//! Reload bar overlays: per-soldier bands stacked in a card's reload bar, and
//! red for the share of the bar that disabled users keep from filling.
//!
//! Overlays are extra image children of the reload bar, built by the game's
//! own fill builder ([`crate::sites::Overlays::image_child`]) from the native
//! fill's texture, given views by the game's view builder
//! ([`crate::sites::Overlays::create_views`]) since the bar's were made before
//! them, given the fill's alpha and draw order, and placed with the same clip
//! the native refresh applies (`Sites::combined[7]`). Each overlay is checked
//! to still be the bar's child before it is touched, so a rebuilt bar gets
//! fresh overlays.
use crate::combined::{self, Band, Reload};
use crate::read;
use crate::sites::Overlays;
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
};

static IMAGE_CHILD: AtomicUsize = AtomicUsize::new(0);
static CREATE_VIEWS: AtomicUsize = AtomicUsize::new(0);
static UPDATE_VIEWS: AtomicUsize = AtomicUsize::new(0);
/// The most bands a bar stacks; 0 shows the average.
static MAX_BANDS: AtomicUsize = AtomicUsize::new(0);
static SPRITE_VTABLE: AtomicUsize = AtomicUsize::new(0);

/// The bar's fill, which the fill builder also writes.
const BAR_FILL: usize = 0x1a0;
const WIDGET_VISIBLE: usize = 0x5b;
/// Whether the pointer hit test (Steam 2026-09-25 game.dll 0x2c0740) can
/// return the widget. The menu takes a click only from its card's own
/// widgets, so an overlay that can be hit swallows the card's clicks.
const WIDGET_HITTABLE: usize = 0x5e;
const WIDGET_PARENT: usize = 0x38;
/// The owning child pointers, `[begin, end)`.
const WIDGET_CHILDREN: usize = 0x40;
const WIDGET_REGION: usize = 0x40;
const WIDGET_CLIP: usize = 0x68;
const WIDGET_VIEW: usize = 0xa8;
/// The alpha (an `f32`) the image view gives its sprite.
const WIDGET_ALPHA: usize = 0xc0;
/// Two `i32`s whose sum is the sprite's draw order.
const WIDGET_ORDER: usize = 0x160;
const VIEW_REFRESH: usize = 0x20;
/// The fill's texture name, a `std::string`.
const FILL_TEXTURE: usize = 0x60;
const VIEW_SPRITE: usize = 0x18;
/// RGBA floats.
const SPRITE_COLOUR: usize = 0xb8;
const SPRITE_SET_COLOUR: usize = 0xc8;
/// The colour setter's prologue, as unit-inspection checks it.
const SET_COLOUR_START: [u8; 19] = [
    0x48, 0x83, 0xec, 0x38, 0x48, 0x8b, 0xc2, 0x4c, 0x8b, 0xc1, 0x48, 0x8b, 0xc8, 0x48, 0x8d, 0x54,
    0x24, 0x20, 0xe8,
];
const RED: u32 = bgra(0xff, 0x46, 0x46);

const fn bgra(r: u32, g: u32, b: u32) -> u32 {
    b | g << 8 | r << 16 | 0xff << 24
}

/// Enable the overlays with game.dll's `base` and the functions they call;
/// a nonzero `max_bands` stacks one band per counted user, up to that many,
/// instead of the average.
pub fn configure(base: usize, functions: &Overlays, max_bands: usize, log: LogFn) {
    MAX_BANDS.store(max_bands, Ordering::Relaxed);
    LOG.store(log as usize, Ordering::Relaxed);
    CREATE_VIEWS.store(base + functions.create_views, Ordering::Relaxed);
    UPDATE_VIEWS.store(base + functions.update_views, Ordering::Relaxed);
    IMAGE_CHILD.store(base + functions.image_child, Ordering::Relaxed);
}

type LogFn = unsafe extern "C" fn(u32, *const std::ffi::c_char);
static LOG: AtomicUsize = AtomicUsize::new(0);
// diagnostic: how many bars have reported their overlay state, so the log
// shows the first few bars once each.
#[cfg(feature = "diagnostics")]
static REPORTS: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "diagnostics")]
const MAX_REPORTS: usize = 6;

#[cfg(feature = "diagnostics")]
unsafe fn log(text: &str) {
    let log = LOG.load(Ordering::Relaxed);
    if let (true, Ok(text)) = (log != 0, std::ffi::CString::new(text)) {
        std::mem::transmute::<usize, LogFn>(log)(defiance_api::LOG_INFO, text.as_ptr());
    }
}

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> usize;
    fn GetWindowThreadProcessId(window: usize, process: *mut u32) -> u32;
    fn GetClientRect(window: usize, rect: *mut [i32; 4]) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
}

/// The last scale read, `pixels << 32 | units`; zero before the first.
static SCALE: AtomicU64 = AtomicU64::new(0);

/// How many screen rows one GUI unit covers: the game window's client height
/// over the GUI root's (the topmost parent of `widget`). While the game is not
/// the foreground window the last scale read stands.
unsafe fn screen_scale(widget: usize) -> Option<Scale> {
    let mut root = widget;
    for _ in 0..64 {
        let parent = read(root + WIDGET_PARENT);
        if parent == 0 {
            break;
        }
        root = parent;
    }
    let window = GetForegroundWindow();
    let mut process = 0;
    let mut client = [0; 4];
    if root != widget
        && read(root + WIDGET_PARENT) == 0
        && window != 0
        && GetWindowThreadProcessId(window, &mut process) != 0
        && process == GetCurrentProcessId()
        && GetClientRect(window, &mut client) != 0
    {
        let [_, top, _, bottom] = region(root);
        let (pixels, units) = (client[3] - client[1], bottom - top);
        if pixels > 0 && units > 0 {
            SCALE.store((pixels as u64) << 32 | units as u64, Ordering::Relaxed);
        }
    }
    let packed = SCALE.load(Ordering::Relaxed);
    (packed != 0).then_some(Scale {
        pixels: (packed >> 32) as i64,
        units: (packed & 0xffff_ffff) as i64,
    })
}

unsafe fn region(widget: usize) -> [i32; 4] {
    *std::mem::transmute::<usize, unsafe extern "C" fn(usize) -> *const [i32; 4]>(read(
        read(widget) + WIDGET_REGION,
    ))(widget)
}

/// One overlay rectangle, `[minx, miny, maxx, maxy]` in the bar's region
/// coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    rect: [i32; 4],
    red: bool,
}
/// What a bar shows: the native fill's value to set, if any, and one entry
/// per overlay (`None` hides it).
#[derive(Debug, PartialEq)]
struct Layout {
    native: Option<f32>,
    pieces: Vec<Option<Piece>>,
}
/// The GUI-to-screen scale, `pixels / units`, kept exact.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Scale {
    pixels: i64,
    units: i64,
}

impl Scale {
    /// The screen rows a clip from `top` to `bottom` (GUI units) covers,
    /// under the two roundings that bracket every one consistent with what
    /// the game was seen to draw: a
    /// floored top plus a floored height, and edges shifted by -11/12 of a
    /// pixel with the top rounded up and the bottom to nearest.
    fn rows(self, top: i32, bottom: i32) -> [(i64, i64); 2] {
        let (p, u) = (self.pixels, self.units);
        let (t, b) = (i64::from(top), i64::from(bottom));
        let floored = (t * p).div_euclid(u);
        // ceil(y - 11/12) = -floor(11/12 - y); round(y - 11/12) = floor(y - 5/12).
        let up = -(11 * u - 12 * t * p).div_euclid(12 * u);
        let near = (12 * b * p - 5 * u).div_euclid(12 * u);
        [(floored, floored + ((b - t) * p).div_euclid(u)), (up, near)]
    }

    /// Whether a band ending at `bottom` meets, on screen, one starting at
    /// `next`, with neither gap nor overlap: under the floored rounding, and
    /// with `both` under the shifted one too.
    fn touches(self, top: i32, bottom: i32, next: i32, both: bool) -> bool {
        let upper = self.rows(top, bottom);
        let lower = self.rows(next, next + 1);
        upper[0].1 == lower[0].0 && (!both || upper[1].1 == lower[1].0)
    }
}

/// The `[top, bottom)` of `n` bands splitting `t..b`. Each seam moves by up
/// to two units and each band's bottom by up to two rows from the even split,
/// to where the bands meet on screen under both roundings, or failing that
/// (they cannot both hold at every scale) under the floored one; without a
/// scale, or where no nearby seam meets, neighbours share their edge.
fn bands(t: i32, b: i32, n: i32, scale: Option<Scale>) -> Vec<(i32, i32)> {
    let mut out = Vec::with_capacity(n as usize);
    let mut top = t;
    for i in 1..n {
        let even = t + i * (b - t) / n;
        let meet = scale.and_then(|scale| {
            [true, false].into_iter().find_map(|both| {
                [0, 1, -1, 2, -2]
                    .into_iter()
                    .map(|d| even + d)
                    .filter(|&next| next > top && next < b)
                    .find_map(|next| {
                        [next, next + 1, next - 1, next + 2]
                            .into_iter()
                            .find(|&bottom| bottom > top && scale.touches(top, bottom, next, both))
                            .map(|bottom| (next, bottom))
                    })
            })
        });
        let (next, bottom) = meet.unwrap_or((even, even));
        out.push((top, bottom));
        top = next;
    }
    out.push((top, b));
    out
}

/// More bands than `max_bands`, or than the bar has GUI rows, fall back to
/// the average view.
fn layout(reload: &Reload, region: [i32; 4], max_bands: usize, scale: Option<Scale>) -> Layout {
    let [l, t, r, b] = region;
    let (width, height) = (r - l, b - t);
    let bands = &reload.bands;
    if !bands.is_empty() && bands.len() <= max_bands.min(height.max(0) as usize) {
        let edges = self::bands(t, b, bands.len() as i32, scale);
        let pieces = bands
            .iter()
            .zip(edges)
            .map(|(&Band { ready, disabled }, (top, bottom))| {
                // Truncated like the native clip.
                let right = if disabled {
                    r
                } else {
                    l + (ready.clamp(0.0, 1.0) * width as f32) as i32
                };
                (right > l).then_some(Piece {
                    rect: [l, top, right, bottom],
                    red: disabled,
                })
            })
            .collect();
        return Layout {
            native: Some(0.0),
            pieces,
        };
    }
    if reload.total == 0 || reload.enabled >= reload.total {
        return Layout {
            native: None,
            pieces: Vec::new(),
        };
    }
    let left = l + (reload.enabled as f32 / reload.total as f32 * width as f32) as i32;
    Layout {
        native: Some(reload.share),
        pieces: vec![(left < r).then_some(Piece {
            rect: [left, t, r, b],
            red: true,
        })],
    }
}

struct Overlay {
    widget: usize,
    colour: Option<u32>,
}
/// A bar's overlays, and why building one failed, if it did.
#[derive(Default)]
struct Bar {
    overlays: Vec<Overlay>,
    failure: Option<String>,
    #[cfg(feature = "diagnostics")]
    reported: bool,
}
thread_local! { static OVERLAYS: RefCell<HashMap<usize, Bar>> = RefCell::new(HashMap::new()); }

// diagnostic: one line per bar for the first few bars drawn, with the bar's
// and its fill's regions, the overlay build result and each overlay's region,
// visibility byte and view, to show why overlays do not appear in game.
#[cfg(feature = "diagnostics")]
unsafe fn report(bar: usize, fill: usize, bar_region: [i32; 4], state: &Bar, layout: &Layout) {
    let children = (read(bar + WIDGET_CHILDREN + 8) - read(bar + WIDGET_CHILDREN)) / 8;
    let overlays: Vec<String> = state
        .overlays
        .iter()
        .map(|o| {
            format!(
                "{:#x} region {:?} visible {} view {:#x}",
                o.widget,
                region(o.widget),
                *((o.widget + WIDGET_VISIBLE) as *const u8),
                read(o.widget + WIDGET_VIEW)
            )
        })
        .collect();
    log(&format!(
        "reload bars diagnostic: bar {bar:#x} region {bar_region:?} fill {fill:#x} region {:?} \
         visible {} view {:#x}; children {children}; failure {:?}; native {:?}; pieces {:?}; \
         overlays [{}]",
        region(fill),
        *((fill + WIDGET_VISIBLE) as *const u8),
        read(fill + WIDGET_VIEW),
        state.failure,
        layout.native,
        layout.pieces,
        overlays.join("; ")
    ));
}

/// Draw the reload overlays of a menu's first `count` cards. `reloads` are the
/// combined view's bars by slot; without them the focused unit's are read.
pub unsafe fn draw(menu: usize, count: usize, entity: usize, reloads: Option<&[Reload]>) {
    if IMAGE_CHILD.load(Ordering::Relaxed) == 0 {
        return;
    }
    let Some(functions) = combined::functions() else {
        return;
    };
    let owned;
    let reloads = match reloads {
        Some(reloads) => reloads,
        None => {
            owned = combined::native(entity).unwrap_or_default();
            &owned[..]
        }
    };
    let max_bands = MAX_BANDS.load(Ordering::Relaxed);
    OVERLAYS.with(|overlays| {
        let mut overlays = overlays.borrow_mut();
        let mut seen = Vec::with_capacity(count);
        for index in 0..count {
            let bar = read(menu + 0x180 + index * 0xb8 + 0x48);
            if bar == 0 {
                continue;
            }
            seen.push(bar);
            let state = overlays.entry(bar).or_default();
            let list = &mut state.overlays;
            list.retain(|o| owned_by(bar, o.widget));
            let fill = read(bar + BAR_FILL);
            let reload = reloads.get(index);
            let shown = *((bar + WIDGET_VISIBLE) as *const u8) != 0;
            let (Some(reload), true, true) = (reload, shown, fill != 0) else {
                hide(list, 0);
                continue;
            };
            let region = region(bar);
            let scale = (max_bands != 0).then(|| screen_scale(bar)).flatten();
            let mut layout = layout(reload, region, max_bands, scale);
            // Each bar gets one try at building its overlays: a failed build
            // may still have added a child, so it is not repeated per frame.
            while state.failure.is_none() && list.len() < layout.pieces.len() {
                match create(bar, fill) {
                    Ok(widget) => list.push(Overlay {
                        widget,
                        colour: None,
                    }),
                    Err(error) => state.failure = Some(error),
                }
            }
            if list.len() < layout.pieces.len() {
                // Without its overlays the bar keeps the native average.
                hide(list, 0);
                layout = Layout {
                    native: None,
                    pieces: Vec::new(),
                };
            }
            if let Some(value) = layout.native {
                combined::progress(bar, value, functions);
            }
            let colour = colour_of(fill);
            for (i, piece) in layout.pieces.iter().enumerate() {
                let o = &mut list[i];
                let Some(piece) = piece else {
                    combined::visibility(o.widget, 0);
                    continue;
                };
                let want = if piece.red { Some(RED) } else { colour };
                if let Some(want) = want {
                    if o.colour != Some(want) && set_colour(o.widget, want) {
                        o.colour = Some(want);
                    }
                }
                match_fill(o.widget, fill);
                clip(o.widget, piece.rect);
                combined::visibility(o.widget, 1);
            }
            hide(list, layout.pieces.len());
            #[cfg(feature = "diagnostics")]
            if !state.reported && REPORTS.fetch_add(1, Ordering::Relaxed) < MAX_REPORTS {
                state.reported = true;
                report(bar, fill, region, state, &layout);
            }
        }
        overlays.retain(|bar, _| seen.contains(bar));
    });
}

unsafe fn hide(list: &[Overlay], from: usize) {
    for o in list.iter().skip(from) {
        combined::visibility(o.widget, 0);
    }
}

/// Whether `child` is one of `bar`'s children and not its fill. Reads only
/// `bar`, so a stale `child` is never dereferenced before it passes.
unsafe fn owned_by(bar: usize, child: usize) -> bool {
    if child == 0 || child == read(bar + BAR_FILL) {
        return false;
    }
    let (begin, end) = (read(bar + WIDGET_CHILDREN), read(bar + WIDGET_CHILDREN + 8));
    if begin == 0 || end < begin || (end - begin) % 8 != 0 || end - begin > 0x1000 {
        return false;
    }
    let children = std::slice::from_raw_parts(begin as *const usize, (end - begin) / 8);
    children.contains(&child) && read(child + WIDGET_PARENT) == bar
}

/// Build one more image child of `bar` with `fill`'s texture, and its view.
/// The builder stores its child as the bar's fill, so the fill is restored
/// after it.
unsafe fn create(bar: usize, fill: usize) -> Result<usize, String> {
    let texture = fill + FILL_TEXTURE;
    let (len, capacity) = (read(texture + 0x10), read(texture + 0x18));
    if len == 0 || len > 0x400 || capacity < len {
        return Err(format!(
            "fill texture length {len:#x} capacity {capacity:#x}"
        ));
    }
    std::mem::transmute::<usize, unsafe extern "C" fn(usize, usize) -> usize>(
        IMAGE_CHILD.load(Ordering::Relaxed),
    )(bar, texture);
    let child = read(bar + BAR_FILL);
    *((bar + BAR_FILL) as *mut usize) = fill;
    if !owned_by(bar, child) {
        return Err(format!("built {child:#x} is not a child of the bar"));
    }
    for pass in [&CREATE_VIEWS, &UPDATE_VIEWS] {
        std::mem::transmute::<usize, unsafe extern "C" fn(usize)>(pass.load(Ordering::Relaxed))(
            child,
        );
    }
    if read(child + WIDGET_VIEW) == 0 {
        return Err(format!("built {child:#x} has no view"));
    }
    *((child + WIDGET_HITTABLE) as *mut u8) = 0;
    // diagnostic: the first overlays' alpha, draw order and colour as built,
    // beside the fill's, to show which of them made the overlays darker.
    #[cfg(feature = "diagnostics")]
    if REPORTS.load(Ordering::Relaxed) < MAX_REPORTS {
        let looks = |w: usize| {
            format!(
                "alpha {} order {:?} colour {:?}",
                *((w + WIDGET_ALPHA) as *const f32),
                *((w + WIDGET_ORDER) as *const [i32; 2]),
                colour_of(w).map(|c| format!("{c:#010x}"))
            )
        };
        log(&format!(
            "reload bars diagnostic: overlay {child:#x} built with {}; fill {}",
            looks(child),
            looks(fill)
        ));
    }
    Ok(child)
}

/// Give an overlay the fill's alpha and draw order, which the image view
/// passes to its sprite on the next refresh; a fresh child has its own.
unsafe fn match_fill(widget: usize, fill: usize) {
    *((widget + WIDGET_ALPHA) as *mut u32) = *((fill + WIDGET_ALPHA) as *const u32);
    *((widget + WIDGET_ORDER) as *mut [i32; 2]) = *((fill + WIDGET_ORDER) as *const [i32; 2]);
}

/// Apply a clip as the native refresh does: `vt+0x68` with a 20-byte rect,
/// then the view's refresh.
unsafe fn clip(widget: usize, rect: [i32; 4]) {
    #[repr(C)]
    struct Clip {
        empty: u8,
        rect: [i32; 4],
    }
    let clip = Clip { empty: 0, rect };
    std::mem::transmute::<usize, unsafe extern "C" fn(usize, *const Clip)>(read(
        read(widget) + WIDGET_CLIP,
    ))(widget, &clip);
    let view = read(widget + WIDGET_VIEW);
    if view != 0 {
        std::mem::transmute::<usize, unsafe extern "C" fn(usize)>(read(read(view) + VIEW_REFRESH))(
            view,
        );
    }
}

unsafe fn sprite(widget: usize) -> usize {
    let view = read(widget + WIDGET_VIEW);
    if view == 0 {
        0
    } else {
        read(view + VIEW_SPRITE)
    }
}

/// The native fill's colour, so that overlays match any tint other plugins
/// give it.
unsafe fn colour_of(widget: usize) -> Option<u32> {
    let sprite = sprite(widget);
    if sprite == 0 {
        return None;
    }
    let [r, g, b, a] = (*((sprite + SPRITE_COLOUR) as *const [f32; 4]))
        .map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u32);
    Some(b | g << 8 | r << 16 | a << 24)
}

unsafe fn set_colour(widget: usize, colour: u32) -> bool {
    let sprite = sprite(widget);
    if sprite == 0 {
        return false;
    }
    let vtable = read(sprite);
    let setter = read(vtable + SPRITE_SET_COLOUR);
    if SPRITE_VTABLE.load(Ordering::Relaxed) != vtable {
        let start = std::slice::from_raw_parts(setter as *const u8, SET_COLOUR_START.len());
        if start != SET_COLOUR_START {
            return false;
        }
        SPRITE_VTABLE.store(vtable, Ordering::Relaxed);
    }
    std::mem::transmute::<usize, unsafe extern "C" fn(usize, *const u32)>(setter)(sprite, &colour);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reload(enabled: u32, total: u32, share: f32, bands: &[(f32, bool)]) -> Reload {
        Reload {
            enabled,
            total,
            share,
            bands: bands
                .iter()
                .map(|&(ready, disabled)| Band { ready, disabled })
                .collect(),
        }
    }
    fn piece(rect: [i32; 4], red: bool) -> Option<Piece> {
        Some(Piece { rect, red })
    }

    #[test]
    fn a_fully_enabled_average_bar_is_left_native() {
        let layout = layout(
            &reload(2, 2, 0.5, &[(1.0, false), (0.0, false)]),
            [0, 0, 100, 8],
            0,
            None,
        );
        assert_eq!(
            layout,
            Layout {
                native: None,
                pieces: vec![]
            }
        );
    }

    #[test]
    fn disabled_users_redden_their_share_of_the_average_bar() {
        let half = layout(
            &reload(1, 2, 0.5, &[(1.0, false), (0.0, true)]),
            [10, 0, 110, 8],
            0,
            None,
        );
        assert_eq!(half.native, Some(0.5));
        assert_eq!(half.pieces, vec![piece([60, 0, 110, 8], true)]);
        let all = layout(&reload(0, 1, 0.0, &[(0.0, true)]), [0, 0, 100, 8], 0, None);
        assert_eq!(all.pieces, vec![piece([0, 0, 100, 8], true)]);
    }

    #[test]
    fn individual_bands_stack_top_to_bottom_and_fill_left_to_right() {
        let bands = [(1.0, false), (0.25, false), (0.0, true), (0.0, false)];
        let layout = layout(&reload(3, 4, 0.3125, &bands), [0, 0, 100, 8], 16, None);
        assert_eq!(layout.native, Some(0.0));
        assert_eq!(
            layout.pieces,
            vec![
                piece([0, 0, 100, 2], false),
                piece([0, 2, 25, 4], false),
                piece([0, 4, 100, 6], true),
                None,
            ]
        );
    }

    #[test]
    fn band_seams_meet_on_screen() {
        // The seven-band bar seen at 1440 rows for 1080 units, where shared
        // edges left a gap at every other seam and one-row overlaps a line.
        let scale = Scale {
            pixels: 1440,
            units: 1080,
        };
        assert_eq!(
            bands(992, 1045, 7, Some(scale)),
            [
                (992, 1000),
                (999, 1007),
                (1007, 1015),
                (1014, 1022),
                (1022, 1030),
                (1029, 1037),
                (1037, 1045)
            ]
        );
        for (pixels, units) in [
            (1440, 1080),
            (1080, 1080),
            (2160, 1080),
            (1200, 1080),
            (900, 1080),
        ] {
            let scale = Scale { pixels, units };
            for n in 2..=16 {
                for t in 980..1000 {
                    for b in t + 2 * n..t + 80 {
                        let edges = bands(t, b, n, Some(scale));
                        assert_eq!((edges[0].0, edges[edges.len() - 1].1), (t, b));
                        for pair in edges.windows(2) {
                            let ((top, bottom), (next, _)) = (pair[0], pair[1]);
                            assert!(top < next && next < b, "{pixels}/{units} {t}..{b} {n}");
                            let both = (pixels, units) == (1440, 1080);
                            let meets = scale.touches(top, bottom, next, both);
                            assert!(meets, "{pixels}/{units} {t}..{b} {n}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn more_bands_than_rows_fall_back_to_the_average() {
        let bands = [(0.5, false), (0.0, true), (0.5, false)];
        let layout = layout(&reload(2, 3, 1.0 / 3.0, &bands), [0, 0, 90, 2], 16, None);
        assert_eq!(layout.pieces, vec![piece([60, 0, 90, 2], true)]);
    }

    #[test]
    fn more_bands_than_the_setting_fall_back_to_the_average() {
        let bands = [(0.5, false), (0.0, true), (0.5, false)];
        let capped = layout(&reload(2, 3, 1.0 / 3.0, &bands), [0, 0, 90, 8], 2, None);
        assert_eq!(capped.pieces, vec![piece([60, 0, 90, 8], true)]);
        let fits = layout(&reload(2, 3, 1.0 / 3.0, &bands), [0, 0, 90, 8], 3, None);
        assert_eq!(fits.pieces.len(), 3);
    }

    #[test]
    fn red_is_opaque_bgra() {
        assert_eq!(RED, 0xffff4646);
        assert_eq!(bgra(0x01, 0x02, 0x03), 0xff010203);
    }
}
