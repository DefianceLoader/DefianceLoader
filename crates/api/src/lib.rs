//! The plugin ABI. This is the whole contract between the loader and a plugin:
//! one exported symbol, returning a `Plugin`, whose `init` receives an `Api`.
//!
//! Native code has no reflection and no name mangling a plugin could rely on,
//! so nothing here is a Rust trait or a generic. Everything is `#[repr(C)]`,
//! pointers stay opaque to the plugin, and a plugin author in any language can
//! follow `include/defiance.h`, which mirrors these definitions byte for byte.
//!
//! The loader owns the game; a plugin never touches the module image directly.
//! It asks the loader to resolve a name, scan for a signature, or install a
//! hook, and the loader keeps the bookkeeping (the trampoline, the original
//! bytes, whether the site has already moved under an update).

use core::ffi::{c_char, c_void, CStr};

/// Bumped whenever a field changes meaning or position. The loader refuses a
/// plugin whose `abi_version` it does not know, and a plugin that does not
/// recognise the loader's `Api::abi_version` returns non-zero from `init`.
///
/// The rule from here on: a field is only ever *appended* to `Api`, never
/// inserted or removed, so a plugin compiled against an older, shorter `Api`
/// still reads the fields it knows at the offsets it knows. `reserved` is the
/// escape hatch for growing the struct without moving anything. A plugin reads
/// `abi_version` and uses only what it was compiled against.
pub const ABI_VERSION: u32 = 5;

/// The export a plugin DLL must define, named without decoration:
/// `extern "C" fn() -> *const Plugin`.
pub const PLUGIN_ENTRY: &[u8] = b"defiance_plugin\0";

/// Optional extension handshake. Does not change the ABI-5 Api layout.
/// Export `extern "C" fn(*const ServiceApiV1) -> i32` under this name.
pub const SERVICES_ENTRY: &[u8] = b"defiance_plugin_services\0";

/// Optional expected-write declaration for managed plugins. The loader calls
/// `extern "C" fn(*const Api) -> *const PatchContractV1` after successful
/// `init`, before its managed requests are planned or published.
pub const PATCH_CONTRACT_ENTRY: &[u8] = b"defiance_patch_contract_v1\0";

/// Optional crash-report export: `extern "C" fn(CrashReportFnV1)`. The loader
/// calls it once after loading the DLL, before the services handshake and
/// `init`, and only while crash capture is active.
pub const CRASH_ENTRY: &[u8] = b"defiance_plugin_crash_v1\0";

/// The loader's crash-report callback, valid for the process lifetime: it
/// writes `message` (UTF-8, at most 4096 bytes read) to the crash report and
/// captures a dump of the calling thread, then returns.
pub type CrashReportFnV1 = unsafe extern "C" fn(message: *const u8, length: usize);

/// Patch request kinds used by [`PatchContractEntryV1`].
pub const PATCH_KIND_ENTRY: u32 = 1;
pub const PATCH_KIND_BYTES: u32 = 2;
pub const PATCH_KIND_CALL: u32 = 3;

/// Service discovery is permitted only on the thread executing plugin init.
/// Providers register permanent C-compatible tables; consumers resolve tables
/// from declared dependencies and cache them. The loader never owns table memory.
#[repr(C)]
pub struct ServiceApiV1 {
    pub version: u32,
    pub size: u32,
    /// Zero on success. Names are case-insensitive ASCII [a-z0-9._-], 1..128
    /// bytes. Version and size must be nonzero. Duplicate versions are refused.
    /// Tables become visible only after successful init; failed init removes them.
    pub register: unsafe extern "C" fn(
        name: *const c_char,
        version: u32,
        table: *const c_void,
        size: usize,
    ) -> i32,
    /// Exact service version and at least min_size bytes; null on failure.
    /// Provider is a manifest plugin ID listed in the consumer's dependencies,
    /// or [`LOADER_PROVIDER`].
    pub query: unsafe extern "C" fn(
        provider: *const c_char,
        name: *const c_char,
        version: u32,
        min_size: usize,
    ) -> *const c_void,
}

/// The provider ID of the services the loader itself provides. Any plugin may
/// query them without declaring a dependency, since the loader is always
/// present; no plugin may register under this ID.
pub const LOADER_PROVIDER: &CStr = c"defiance.loader";

/// `defiance.loader` / `crash-ranges`, service version 1. Names mod code in
/// crash reports: a fault inside a mapped range is reported as `label+offset`.
/// Attribution only; it changes no protection or handling. Both calls may be
/// made from any thread at any time after the table is resolved.
#[repr(C)]
pub struct CrashRangesV1 {
    /// Map `[start, end)` under `label`: UTF-8, 1..=128 bytes, printable, no
    /// line breaks, copied. A range with the same start replaces the earlier
    /// one. Returns 0, or 1 for an empty range or an invalid label.
    pub map: unsafe extern "C" fn(start: usize, end: usize, label: *const c_char) -> i32,
    /// Stop attributing faults to the range that starts at `start`. Returns 0,
    /// or 1 for a zero start.
    pub unmap: unsafe extern "C" fn(start: usize) -> i32,
}

/// `defiance.loader` / `near-memory`, service version 1. Address space the
/// loader holds near `logic.dll` and `game.dll` from the moment each loads,
/// before the game's own allocations can crowd it. Code a module must reach
/// with a rel32 commits from here before searching for free pages itself. The
/// call may be made from any thread once the table is resolved.
#[repr(C)]
pub struct NearMemoryV1 {
    /// Commit `size` bytes (1..=0x10000) of executable, writable memory in a
    /// held 64K slot within rel32 reach of `hint`. Returns the slot's address,
    /// which `VirtualFree(address, 0, MEM_RELEASE)` releases, or 0 when `size`
    /// is out of range or no held slot reaches `hint`.
    pub take: unsafe extern "C" fn(hint: usize, size: usize) -> usize,
}

/// `defiance.loader` / `trace`, service version 1. Diagnostic call-stack
/// tracing with a hardware breakpoint: each hit at the address is logged to the
/// loader log with its registers and stack, and execution resumes unchanged.
/// Four sites at most, shared with `[trace] sites` in `settings.ini`. Both calls may
/// be made from any thread once the table is resolved. Leave it out of
/// shipping builds; it is for finding callers while developing.
#[repr(C)]
pub struct TraceV1 {
    /// Log the next `hits` (1..=1000) hits at `address`, executable code, under
    /// `label` (as for [`CrashRangesV1::map`]); the site is then released.
    /// Returns 0; 1 for an invalid argument; 2 when all four sites are in use;
    /// 3 when `address` is already traced; 4 when tracing could not start.
    pub trace: unsafe extern "C" fn(address: usize, hits: u32, label: *const c_char) -> i32,
    /// Release `address` before its hits are logged. Returns 0, or 1 when it
    /// is not traced.
    pub stop: unsafe extern "C" fn(address: usize) -> i32,
}

/// Limits of the loader's bounded trace-capture service.
pub const TRACE_FIELDS: usize = 16;
pub const TRACE_FRAMES: usize = 16;
pub const TRACE_REGISTERS: usize = 17;
/// Field encodings; floating-point values are returned as their raw bits.
pub const TRACE_U8: u32 = 1;
pub const TRACE_U16: u32 = 2;
pub const TRACE_U32: u32 = 3;
pub const TRACE_U64: u32 = 4;
pub const TRACE_F32: u32 = 5;
pub const TRACE_F64: u32 = 6;
pub const TRACE_NO_FILTER: u32 = u32::MAX;

/// An at-hit field read, copied by the loader before arming a breakpoint.
/// Registers use the order rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8..r15, rip.
/// With depth zero, capture the register's low bits at the declared width.
/// Otherwise add each signed offset, reading a pointer at intermediate steps
/// and `kind` at the last.
/// An unreadable or overflowing path clears the event's corresponding valid bit.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TraceFieldV1 {
    pub register: u32,
    pub kind: u32,
    pub offsets: [i32; 4],
    pub depth: u32,
    pub reserved: u32,
}

/// A bounded capture plan. `size` must equal `size_of::<TraceRequestV1>()`;
/// reserved fields must be zero. Hits (1..=1_000_000) count all encounters,
/// including filtered and sampled hits. Every must be positive. The minimum
/// interval is per site, measured in milliseconds of system uptime.
/// `filter_field` is [`TRACE_NO_FILTER`] or a valid field index; its read must
/// succeed and its masked value must equal the masked `filter_value`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TraceRequestV1 {
    pub size: u32,
    pub hits: u32,
    pub address: usize,
    pub every: u32,
    pub min_interval_ms: u32,
    pub field_count: u32,
    pub stack_frames: u32,
    pub filter_field: u32,
    pub reserved: u32,
    pub filter_value: u64,
    pub filter_mask: u64,
    pub fields: [TraceFieldV1; TRACE_FIELDS],
}

/// A snapshot owned entirely by the caller after polling. Field values contain
/// raw bits; `valid_fields` marks successful reads. Stack frame addresses are
/// captured at the hit, with scanned-frame bits marking speculative return
/// addresses from a bounded stack scan.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TraceEventV1 {
    pub address: usize,
    pub sequence: u64,
    pub timestamp_ms: u64,
    pub thread_id: u32,
    pub valid_fields: u32,
    pub registers: [u64; TRACE_REGISTERS],
    pub values: [u64; TRACE_FIELDS],
    pub frame_count: u32,
    pub scanned_frames: u32,
    pub frames: [usize; TRACE_FRAMES],
}

/// Cumulative statistics for one capture handle. `active` becomes zero when
/// the hit limit is reached; queued events remain available until stop.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TraceStatsV1 {
    pub hits: u64,
    pub captured: u64,
    pub dropped: u64,
    pub active: u32,
    pub reserved: u32,
}

/// `defiance.loader` / `trace-capture`, version 1. Four hardware sites shared
/// with [`TraceV1`]. Plans and event buffers live in the loader; the exception
/// handler never calls plugin code. A site retains its slot until stopped.
/// The loader automatically closes a plugin's handles on failed init or unload.
#[repr(C)]
pub struct TraceCaptureV1 {
    /// Init-thread only. Creates a plugin-owned session capability; zero when
    /// called outside init. A session permits reconfiguration from a worker.
    pub open: unsafe extern "C" fn() -> u64,
    /// Any thread with a live session. Copies the plan and writes a nonzero
    /// generation handle.
    /// Returns 0 on success; 1 invalid, 2 full, 3 duplicate, 4 unavailable,
    /// 5 closed/unknown session. The request and handle pointers must be valid.
    pub start:
        unsafe extern "C" fn(session: u64, request: *const TraceRequestV1, handle: *mut u64) -> i32,
    /// Any thread until stop. Copies up to capacity events and current stats.
    /// Returns the number copied, or a negative value for invalid/closed handles.
    /// Stats may be null; events may be null only when capacity is zero.
    pub poll: unsafe extern "C" fn(
        handle: u64,
        events: *mut TraceEventV1,
        capacity: usize,
        stats: *mut TraceStatsV1,
    ) -> i32,
    /// Any thread. Discards remaining events and closes the handle. Returns 0
    /// on success, 1 for a closed/unknown handle. Never stops a replacement site.
    pub stop: unsafe extern "C" fn(handle: u64) -> i32,
    /// Any thread. Closes the session and all its sites. Returns 0 on success,
    /// 1 for a closed/unknown session. Plugin unload also closes every session.
    pub close: unsafe extern "C" fn(session: u64) -> i32,
}

/// `defiance.loader` / `multiplayer`, service version 1. Which active plugins
/// block multiplayer: those whose manifest does not declare `multiplayer_safe`.
/// Callable from any thread.
#[repr(C)]
pub struct MultiplayerV1 {
    /// The blocking plugins' IDs, comma-separated, copied NUL-terminated into
    /// `buffer` when `capacity` exceeds their length. Returns that length; 0
    /// when nothing blocks. Before startup has finished it reports a
    /// placeholder, never 0.
    pub blockers: unsafe extern "C" fn(buffer: *mut c_char, capacity: usize) -> usize,
    /// For Core: the guard is installed. Until it is called, the loader starts
    /// no plugin that is not multiplayer-safe.
    pub guard_installed: unsafe extern "C" fn(),
}

/// `defiance.loader` / `session`, service version 1. For Core: whether a
/// mission is loaded, which the loader's hot reload waits on. Any thread.
#[repr(C)]
pub struct SessionV1 {
    /// Core tracks missions from now on.
    pub tracking: unsafe extern "C" fn(),
    /// A mission state's constructor has returned (`delta` 1) or its
    /// destructor has returned (-1). Called after the original, so the whole
    /// construction and destruction count as a mission.
    pub mission: unsafe extern "C" fn(delta: i32),
    /// A mission's state is about to be constructed (a mission starting or a
    /// save loading): from now until `mission(1)` it counts as being built,
    /// and the loader applies pending reloads now, on the calling thread,
    /// waiting for a reload already in progress.
    pub before_mission: unsafe extern "C" fn(),
}

/// [`MissionEventFn`]'s `event`: a mission has loaded (its state is
/// constructed). Game thread.
pub const MISSION_LOADED: u32 = 1;
/// [`MissionEventFn`]'s `event`: the mission has ended (its state is
/// destroyed). Game thread.
pub const MISSION_ENDED: u32 = 2;
/// [`MissionEventFn`]'s `event`: one mission frame is about to run, with
/// `frame` set. Render thread, before world2.dll's `SceneViewImpl` slot 3.
pub const MISSION_FRAME: u32 = 4;

/// What a [`MISSION_FRAME`] event carries. Valid only during the callback.
#[repr(C)]
pub struct MissionFrameV1 {
    /// world2.dll's `SceneViewImpl` running the frame.
    pub scene: *mut c_void,
    /// The frame's time step in seconds.
    pub dt: f32,
}

/// A mission event callback: `event` is one `MISSION_*` value from the
/// subscribed mask; `frame` is set for [`MISSION_FRAME`] and null otherwise.
pub type MissionEventFn =
    unsafe extern "C" fn(context: *mut c_void, event: u32, frame: *const MissionFrameV1);

/// `defiance.loader` / `mission-events`, service version 1. Mission load, end
/// and frame callbacks, so plugins share one hook on each instead of
/// installing their own (the loader allows one hook per address).
#[repr(C)]
pub struct MissionEventsV1 {
    /// Init thread only (inside `defiance_plugin_init`). Calls `callback` with
    /// `context` for each event in `mask` until the plugin unloads, withdraws
    /// or fails init. Returns a nonzero subscription ID; 0 outside init or for
    /// an empty mask.
    pub subscribe:
        unsafe extern "C" fn(mask: u32, callback: MissionEventFn, context: *mut c_void) -> u64,
    /// Any thread. 1 when Core feeds [`MISSION_FRAME`] events, else 0: without
    /// it, frame subscriptions are never called.
    pub frames: unsafe extern "C" fn() -> i32,
}

/// `defiance.loader` / `mission-feed`, service version 1. For Core: the hook
/// that drives [`MissionEventsV1`]'s frame events.
#[repr(C)]
pub struct MissionFeedV1 {
    /// Core hooks the mission frame; [`MissionEventsV1::frames`] reports 1.
    pub frames: unsafe extern "C" fn(),
    /// A mission frame is about to run. Dispatched only while a mission is
    /// loaded.
    pub frame: unsafe extern "C" fn(scene: *mut c_void, dt: f32),
}

/// Runs after the native infantry squad info panel refresh has returned, on its
/// calling UI thread. `panel` is borrowed for this callback only.
/// Observers may decorate the refreshed panel, but cannot suppress the original,
/// change its arguments or return value, or retain the panel pointer. Do not
/// unwind across this boundary. Nested refreshes still run their original;
/// observer delivery is suppressed while an observer dispatch is on the stack.
pub type SquadPanelRefreshCallback = unsafe extern "C" fn(panel: *mut c_void, context: *mut c_void);

/// `defiance.core` / `squad-panel-refresh`, version 1. Requires a Core manifest
/// dependency. Core owns the infantry refresh entry hook and calls its original
/// exactly once, preserving its return value before notifying observers.
/// Observers run in plugin plan order, then subscription order within a plugin;
/// reloading a consumer preserves its place. No interceptor role is supported.
#[repr(C)]
pub struct SquadPanelRefreshV1 {
    /// Init thread only. The registration belongs to the initializing plugin
    /// and becomes callable after successful init and patch publication.
    /// Returns a nonzero token, or 0 for a null callback, unavailable provider
    /// or invalid init context.
    /// The loader retires registrations on failure, withdrawal and unload.
    /// Keep `context` valid until retirement is quiescent; it may be null.
    pub subscribe: unsafe extern "C" fn(
        callback: Option<SquadPanelRefreshCallback>,
        context: *mut c_void,
    ) -> u64,
    /// Any thread. Retires a token, preventing new invocations immediately.
    /// Returns 0 when quiescent, 1 for an unknown token, or 2 while a callback
    /// is still in flight. Retry after 2 before freeing callback state. Calling
    /// from an observer never waits on that observer's own frame.
    pub unsubscribe: unsafe extern "C" fn(token: u64) -> i32,
}

/// `defiance.loader` / `squad-panel-feed`, version 1. Reserved for Core.
/// The companion loader table `squad-panel-observers` is forwarded by Core as
/// [`SquadPanelRefreshV1`]; consumers query Core to retain dependency ownership.
#[repr(C)]
pub struct SquadPanelFeedV1 {
    /// Init thread only, Core only. Announces that the native hook is ready.
    /// Returns 0 on success. Publication becomes active only after successful
    /// init and patch publication, and is retired with the provider, including
    /// any failed patch plan.
    pub publish: unsafe extern "C" fn() -> i32,
    /// Called after the original refresh. Ignores null panels,
    /// unpublished providers and nested observer dispatch on the same thread.
    pub dispatch: unsafe extern "C" fn(panel: *mut c_void),
}

/// `defiance.loader` / `original`, service version 1. Memory as it was before
/// any plugin hooked or patched it through the loader, so checking bytes a
/// plugin only reads or calls does not depend on which plugin started first.
/// Check the live bytes where you write. Callable from any thread.
#[repr(C)]
pub struct OriginalV1 {
    /// Copy `length` bytes at `address` into `out`, with every loader-owned
    /// hook and byte patch they overlap undone. The range must lie in one
    /// readable region (one section of a module). Returns 0; 1 for a null
    /// argument or zero length; 2 when the range is not readable.
    pub read: unsafe extern "C" fn(address: usize, out: *mut u8, length: usize) -> i32,
}

/// One loader-owned write, as [`PatchOwnersV1::owner_of`] reports it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PatchOwnerV1 {
    /// the first byte the write covers
    pub start: usize,
    /// the bytes it covers
    pub length: usize,
    /// [`PATCH_KIND_ENTRY`], [`PATCH_KIND_BYTES`] or [`PATCH_KIND_CALL`]
    pub kind: u32,
    /// 1 when the write is live; 0 while it is staged in the startup plan
    pub published: u32,
    /// the owner's full name in bytes, without the terminating zero, even when
    /// the caller's buffer holds less
    pub name_len: usize,
}

/// `defiance.loader` / `patch-owners`, service version 1. Which plugin owns
/// the hooks and byte patches over a range, so a plugin can fall back to a
/// call-site hook before asking for a contested entry, or name the owner after
/// a refusal. Callable from any thread.
#[repr(C)]
pub struct PatchOwnersV1 {
    /// Find the first loader-owned write overlapping `[address, address +
    /// length)`, live writes before staged ones. Fills `out`, and copies the
    /// owner's name into `name` truncated to `name_capacity - 1` bytes and
    /// zero-terminated (`name` may be null when `name_capacity` is 0). Returns
    /// 0 when found; 1 when nothing overlaps; 2 for zero length, null `out`,
    /// or null `name` with a nonzero capacity.
    pub owner_of: unsafe extern "C" fn(
        address: usize,
        length: usize,
        out: *mut PatchOwnerV1,
        name: *mut c_char,
        name_capacity: usize,
    ) -> i32,
}

/// `defiance.selection` / `selection`, service version 1. Read-only, game-thread
/// only. A non-null argument must be a live selectable facet of this game build.
/// Null returns zero; pointers are never retained. No Rust-owned values cross ABI.
#[repr(C)]
pub struct SelectionV1 {
    pub is_selected: unsafe extern "C" fn(selectable: *mut c_void) -> u8,
}

/// A plugin's override of the move cursor, given to [`MovePreviewV1`]. Both
/// calls run on the game thread with the infantry members the cursor would
/// move (soldier entities, as `GameAccessV1::copy_members` returns them) and
/// the cursor's ground point (`x, y, z`). No pointer is retained after a call.
#[repr(C)]
pub struct MovePreviewHandlerV1 {
    pub context: *mut c_void,
    /// While the cursor is shown. Returns -1 when the handler is inactive, so
    /// the stock formation preview stays. Otherwise writes up to `capacity`
    /// points and returns how many it wrote: the first `*assigned` are the
    /// members' destinations, drawn as arrows; the rest are candidates, drawn
    /// as smaller markers.
    pub preview: unsafe extern "C" fn(
        context: *mut c_void,
        cursor: *const f32,
        members: *const *mut c_void,
        count: usize,
        points: *mut f32,
        capacity: usize,
        assigned: *mut usize,
    ) -> i32,
    /// When the cursor issues its move order. Nonzero means the handler gave
    /// the orders itself and the stock move is skipped.
    pub confirm: unsafe extern "C" fn(
        context: *mut c_void,
        cursor: *const f32,
        members: *const *mut c_void,
        count: usize,
    ) -> u8,
}

/// `defiance.cover-markers` / `move-preview`, service version 1. Lets one
/// plugin take over the move cursor's preview and order.
#[repr(C)]
pub struct MovePreviewV1 {
    /// Init thread only. Copies `handler`; returns 0, 1 for null, 2 when
    /// another plugin already set one.
    pub set_handler: unsafe extern "C" fn(handler: *const MovePreviewHandlerV1) -> i32,
}

/// A copied view, not ownership of a game object. All fields describe the same
/// game-thread observation. A pin of zero means no valid override.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MemberStateV1 {
    pub selectable: *mut c_void,
    pub squad_selectable: *mut c_void,
    pub selected: u8,
    pub enabled: u8,
    pub firing_pin: u8,
    pub posture_pin: u8,
    /// Bit 0 firing marker valid; bit 1 posture marker valid. Distinguishes
    /// uninitialized storage from a valid marker with a zero pin byte.
    pub pin_flags: u8,
    pub raw_mark: u8,
    pub reserved: [u8; 2],
}

/// `defiance.core` / `game-access`, version 1. All calls require live game
/// objects on their owning game thread. Null objects are handled; arbitrary
/// non-null pointers are not validated. No pointers or buffers are retained.
#[repr(C)]
pub struct GameAccessV1 {
    pub entity_from_facet: unsafe extern "C" fn(facet: *mut c_void) -> *mut c_void,
    pub selectable: unsafe extern "C" fn(entity: *mut c_void) -> *mut c_void,
    /// Required count, or usize::MAX on unavailable/invalid roster. Capacity 0
    /// queries the count. Copies nothing if capacity is smaller than the count.
    pub copy_members:
        unsafe extern "C" fn(entity: *mut c_void, out: *mut *mut c_void, capacity: usize) -> usize,
    /// Requires a soldier with SquadUnitSelectableFacet. 0 success;
    /// 1 unavailable/not a member of expected_squad (if non-null). No RTTI check.
    pub read_member: unsafe extern "C" fn(
        entity: *mut c_void,
        expected_squad: *mut c_void,
        out: *mut MemberStateV1,
    ) -> i32,
    /// Requires SquadUnitSelectableFacet. has_pin==0 clears only a valid firing pin. Otherwise stores value+1,
    /// wrapping as the assembly does, and initializes its shared marker if needed.
    pub set_firing_pin:
        unsafe extern "C" fn(selectable: *mut c_void, value: u8, has_pin: u8) -> i32,
    pub squad_firing: unsafe extern "C" fn(ai: *mut c_void) -> u8,
    pub set_squad_firing: unsafe extern "C" fn(ai: *mut c_void, value: u8) -> i32,
}

/// [`RelationV1::relation`]'s answers. None also covers an entity without a
/// control or owner.
pub const RELATION_NONE: u32 = 0;
pub const RELATION_ALLY: u32 = 1;
pub const RELATION_ENEMY: u32 = 2;
pub const RELATION_NEUTRAL: u32 = 3;
pub const RELATION_ABANDONED: u32 = 4;

/// `defiance.core` / `relation`, version 1. Read-only, game thread only. An
/// argument must be null or a live entity; arbitrary non-null pointers are not
/// validated. Nothing is retained.
#[repr(C)]
pub struct RelationV1 {
    /// 1 if the player owns the entity, else 0 (also for null, or an entity
    /// without a control or owner).
    pub owned: unsafe extern "C" fn(entity: *mut c_void) -> u8,
    /// How the player stands towards the entity's owner, one of the
    /// `RELATION_*` values: the first of ally, enemy, neutral and abandoned
    /// that holds, as the native unit label asks them.
    pub relation: unsafe extern "C" fn(entity: *mut c_void) -> u32,
}

/// `defiance.core` / `facets`, version 1. Read-only, game thread only. An
/// argument must be null or a live entity; arbitrary non-null pointers are not
/// validated. Each query returns null for a missing facet or a facet of
/// another live type. Nothing is retained.
#[repr(C)]
pub struct FacetsV1 {
    /// The entity's `SquadAiFacet`, as logic.dll's own accessor answers it.
    pub squad_ai: unsafe extern "C" fn(entity: *mut c_void) -> *mut c_void,
}

/// `defiance.core` / `facets`, version 2: `FacetsV1`, and the human AI facet.
/// The same contract: read-only, game thread only, null or live entities.
#[repr(C)]
pub struct FacetsV2 {
    /// `FacetsV1::squad_ai`.
    pub squad_ai: unsafe extern "C" fn(entity: *mut c_void) -> *mut c_void,
    /// The entity's `HumanAiFacet` (a soldier's), as logic.dll's own accessor
    /// answers it: the AI facet when its type is `HumanAiFacet` or derives
    /// from it, else null.
    pub human_ai: unsafe extern "C" fn(entity: *mut c_void) -> *mut c_void,
}

/// `defiance.core` / `selection-snapshot`, version 1. Read-only, game thread
/// only. `player` must be null or the live player context the game's own
/// selection gatherer takes (its team getter at vtable +0x40). Each copy
/// returns the count, or `usize::MAX` when unavailable (null player, team or
/// manager, or a malformed entity vector). Capacity zero queries the count; a
/// too-small buffer receives no writes; a sufficient one receives borrowed
/// entity pointers in the game's selection order. Nothing is retained.
#[repr(C)]
pub struct SelectionSnapshotV1 {
    /// The selected entities: those whose selectable facet says so.
    pub copy_selected:
        unsafe extern "C" fn(player: *mut c_void, out: *mut *mut c_void, capacity: usize) -> usize,
    /// The selected entities the game would give an order to, as its own
    /// gatherer picks them.
    pub copy_command_targets:
        unsafe extern "C" fn(player: *mut c_void, out: *mut *mut c_void, capacity: usize) -> usize,
}

/// Read the symbol's address and expected bytes; never call or patch it.
pub const SYMBOL_USE_ADDRESS: u32 = 0;
/// Call the symbol as a function of its named ABI.
pub const SYMBOL_USE_CALL: u32 = 1;
/// Hook the symbol's entry over its published span.
pub const SYMBOL_USE_ENTRY_HOOK: u32 = 2;
/// Patch the call instruction the symbol names.
pub const SYMBOL_USE_CALL_SITE: u32 = 3;

/// Resolved; `out` is filled.
pub const SYMBOL_OK: u32 = 0;
/// The catalog has no symbol of that name.
pub const SYMBOL_UNKNOWN_NAME: u32 = 1;
/// The symbol's signature or expected bytes are not in this build.
pub const SYMBOL_UNAVAILABLE: u32 = 2;
/// The signature matches more than one place in this build.
pub const SYMBOL_AMBIGUOUS: u32 = 3;
/// The caller asked for an ABI version the catalog does not publish.
pub const SYMBOL_ABI_MISMATCH: u32 = 4;
/// The symbol does not allow that use (an entry hook of a call site, say).
pub const SYMBOL_MISUSE: u32 = 5;
/// A null or non-UTF-8 argument, or an unknown use.
pub const SYMBOL_INVALID: u32 = 6;

/// [`GameSymbolV1::flags`]: the module is one of the builds Core knows, so
/// the symbol's ABI was checked for it. Clear when Core runs an unknown build
/// under `allow_unknown_build`: the signature matched, but a signature match
/// is not proof of the ABI.
pub const SYMBOL_KNOWN_BUILD: u32 = 1;

/// One resolved game symbol. Every pointer is Core's and lives for the
/// process.
#[repr(C)]
pub struct GameSymbolV1 {
    /// The module the symbol is in, such as `game.dll`.
    pub module: *const c_char,
    /// The build's name, such as `gog/2025-12-23`, or null on an unknown build.
    pub build: *const c_char,
    /// The symbol's RVA in `module`.
    pub rva: usize,
    /// `module`'s base plus `rva`.
    pub address: usize,
    /// The bytes Core checked at `rva` in the original image.
    pub expected: *const u8,
    pub expected_len: usize,
    /// For an entry hook, the instruction-aligned span the hook may cover,
    /// a prefix of `expected`; 0 when the symbol allows no entry hook.
    pub span: u32,
    /// `SYMBOL_KNOWN_BUILD` or 0.
    pub flags: u32,
}

/// `defiance.core` / `game-symbols`, version 1. Thread-safe. Resolves a game
/// function by catalog name against the module's original image, so another
/// feature's hook on the entry does not hide it. Resolution only: a feature
/// still patches through the loader's exclusive hooks and declares the patch
/// in its contract, so ownership and conflicts work as for any other site.
#[repr(C)]
pub struct GameSymbolsV1 {
    /// Resolves `name` for ABI version `abi` and use `use_` (a
    /// `SYMBOL_USE_*`), writing `out` and returning `SYMBOL_OK`, or another
    /// `SYMBOL_*` status with `out` untouched.
    pub resolve: unsafe extern "C" fn(
        name: *const c_char,
        abi: u32,
        use_: u32,
        out: *mut GameSymbolV1,
    ) -> u32,
}

/// One signature for a site: hex bytes with `??` wildcards (spaces ignored),
/// and how far into a match the site lies.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SiteAlternativeV1 {
    pub pattern: *const c_char,
    pub offset: usize,
}

/// Core service "sites", version 1 (`include/defiance_sites.h`): signature and
/// RTTI resolution in a loaded module's stock code, for plugins that do not
/// link `defiance-sites`. Thread-safe. `module` names a loaded module such as
/// `c"game.dll"`; every position in and out is an rva. Each function returns a
/// `SYMBOL_*` status and fills its outputs only on `SYMBOL_OK`:
/// `SYMBOL_UNKNOWN_NAME` when the module is not loaded, `SYMBOL_UNAVAILABLE`
/// when nothing matches, `SYMBOL_AMBIGUOUS` when several places do, and
/// `SYMBOL_INVALID` for a null pointer, unparsable signature or position
/// outside the module.
#[repr(C)]
pub struct SitesV1 {
    /// The one place `alternatives` find together, and the index of the
    /// first alternative that finds it (`out_index` may be null).
    pub find: unsafe extern "C" fn(
        module: *const c_char,
        alternatives: *const SiteAlternativeV1,
        count: usize,
        out_rva: *mut usize,
        out_index: *mut usize,
    ) -> u32,
    /// The target of the direct call (`e8 rel32`) at `rva`.
    pub call_target:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32,
    /// The target of the call or jmp (`e8`/`e9 rel32`) at `rva`.
    pub branch_target:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32,
    /// What a RIP-relative operand points at: `field` is the rva of its
    /// displacement, `next` the rva of the next instruction.
    pub rip_target: unsafe extern "C" fn(
        module: *const c_char,
        field: usize,
        next: usize,
        out_rva: *mut usize,
    ) -> u32,
    /// `SYMBOL_OK` when the code at `rva` starts with `bytes[..len]`,
    /// `SYMBOL_UNAVAILABLE` when it differs.
    pub expect: unsafe extern "C" fn(
        module: *const c_char,
        rva: usize,
        bytes: *const u8,
        len: usize,
    ) -> u32,
    /// The primary vtable of exactly `class` (mangled, `.?AVWidget@@`): the
    /// rva of its first method pointer and the method count (`out_count` may
    /// be null).
    pub primary_vtable: unsafe extern "C" fn(
        module: *const c_char,
        class: *const c_char,
        out_rva: *mut usize,
        out_count: *mut usize,
    ) -> u32,
    /// The method rva in `slot` of `class`'s primary vtable.
    pub vtable_method: unsafe extern "C" fn(
        module: *const c_char,
        class: *const c_char,
        slot: usize,
        out_rva: *mut usize,
    ) -> u32,
    /// Copies `len` stock bytes at `rva` into `out`.
    pub read:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out: *mut u8, len: usize) -> u32,
}

/// Core service "sites", version 2 (`include/defiance_sites.h`): every
/// [`SitesV1`] function, in the same order with the same meaning, then
/// function and call lookups. The statuses are [`SitesV1`]'s. A range is
/// `begin..end` in rvas; `0..0` means every executable section of the module.
#[repr(C)]
pub struct SitesV2 {
    /// As [`SitesV1::find`].
    pub find: unsafe extern "C" fn(
        module: *const c_char,
        alternatives: *const SiteAlternativeV1,
        count: usize,
        out_rva: *mut usize,
        out_index: *mut usize,
    ) -> u32,
    /// As [`SitesV1::call_target`].
    pub call_target:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32,
    /// As [`SitesV1::branch_target`].
    pub branch_target:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32,
    /// As [`SitesV1::rip_target`].
    pub rip_target: unsafe extern "C" fn(
        module: *const c_char,
        field: usize,
        next: usize,
        out_rva: *mut usize,
    ) -> u32,
    /// As [`SitesV1::expect`].
    pub expect: unsafe extern "C" fn(
        module: *const c_char,
        rva: usize,
        bytes: *const u8,
        len: usize,
    ) -> u32,
    /// As [`SitesV1::primary_vtable`].
    pub primary_vtable: unsafe extern "C" fn(
        module: *const c_char,
        class: *const c_char,
        out_rva: *mut usize,
        out_count: *mut usize,
    ) -> u32,
    /// As [`SitesV1::vtable_method`].
    pub vtable_method: unsafe extern "C" fn(
        module: *const c_char,
        class: *const c_char,
        slot: usize,
        out_rva: *mut usize,
    ) -> u32,
    /// As [`SitesV1::read`].
    pub read:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out: *mut u8, len: usize) -> u32,
    /// The function around `rva`, from the module's unwind table: the covering
    /// entry's `begin..end`, and the function's `entry`, which follows chained
    /// entries (a split-off cold part) to the part whose prologue runs first.
    /// `out_entry` may be null. `SYMBOL_UNAVAILABLE` when no entry covers
    /// `rva` (a leaf function, or not code).
    pub function_of: unsafe extern "C" fn(
        module: *const c_char,
        rva: usize,
        out_begin: *mut usize,
        out_end: *mut usize,
        out_entry: *mut usize,
    ) -> u32,
    /// Every direct call (`e8 rel32`) to `target` that starts in `begin..end`,
    /// ascending. Writes the first `capacity` call rvas to `out_rvas` (null
    /// when `capacity` is 0) and the true count to `out_count`, which may
    /// exceed `capacity`: call again with a larger buffer. `SYMBOL_OK` with a
    /// count of 0 when there are none. A byte scan, not a disassembly: check a
    /// hit before writing there.
    pub calls: unsafe extern "C" fn(
        module: *const c_char,
        target: usize,
        begin: usize,
        end: usize,
        out_rvas: *mut usize,
        capacity: usize,
        out_count: *mut usize,
    ) -> u32,
    /// The first direct call starting in `begin..end` whose target's code
    /// starts with `pattern` (hex with `??` wildcards): the call's rva and its
    /// target's. `SYMBOL_UNAVAILABLE` when none does.
    pub first_call: unsafe extern "C" fn(
        module: *const c_char,
        begin: usize,
        end: usize,
        pattern: *const c_char,
        out_call: *mut usize,
        out_target: *mut usize,
    ) -> u32,
}

/// Core service "sites", version 3 (`include/defiance_sites.h`): every
/// [`SitesV2`] function, in the same order with the same meaning, then export
/// lookup. The statuses are [`SitesV1`]'s.
#[repr(C)]
pub struct SitesV3 {
    /// As [`SitesV1::find`].
    pub find: unsafe extern "C" fn(
        module: *const c_char,
        alternatives: *const SiteAlternativeV1,
        count: usize,
        out_rva: *mut usize,
        out_index: *mut usize,
    ) -> u32,
    /// As [`SitesV1::call_target`].
    pub call_target:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32,
    /// As [`SitesV1::branch_target`].
    pub branch_target:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32,
    /// As [`SitesV1::rip_target`].
    pub rip_target: unsafe extern "C" fn(
        module: *const c_char,
        field: usize,
        next: usize,
        out_rva: *mut usize,
    ) -> u32,
    /// As [`SitesV1::expect`].
    pub expect: unsafe extern "C" fn(
        module: *const c_char,
        rva: usize,
        bytes: *const u8,
        len: usize,
    ) -> u32,
    /// As [`SitesV1::primary_vtable`].
    pub primary_vtable: unsafe extern "C" fn(
        module: *const c_char,
        class: *const c_char,
        out_rva: *mut usize,
        out_count: *mut usize,
    ) -> u32,
    /// As [`SitesV1::vtable_method`].
    pub vtable_method: unsafe extern "C" fn(
        module: *const c_char,
        class: *const c_char,
        slot: usize,
        out_rva: *mut usize,
    ) -> u32,
    /// As [`SitesV1::read`].
    pub read:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out: *mut u8, len: usize) -> u32,
    /// As [`SitesV2::function_of`].
    pub function_of: unsafe extern "C" fn(
        module: *const c_char,
        rva: usize,
        out_begin: *mut usize,
        out_end: *mut usize,
        out_entry: *mut usize,
    ) -> u32,
    /// As [`SitesV2::calls`].
    pub calls: unsafe extern "C" fn(
        module: *const c_char,
        target: usize,
        begin: usize,
        end: usize,
        out_rvas: *mut usize,
        capacity: usize,
        out_count: *mut usize,
    ) -> u32,
    /// As [`SitesV2::first_call`].
    pub first_call: unsafe extern "C" fn(
        module: *const c_char,
        begin: usize,
        end: usize,
        pattern: *const c_char,
        out_call: *mut usize,
        out_target: *mut usize,
    ) -> u32,
    /// The rva `name` is exported as, from the module's export table: the
    /// exact name, decorated for a C++ symbol (`??0Class@@QEAA@XZ`). An export
    /// survives any build that keeps it, so it needs no signature.
    /// `SYMBOL_UNAVAILABLE` when the module does not export `name` or forwards
    /// it to another module.
    pub find_export: unsafe extern "C" fn(
        module: *const c_char,
        name: *const c_char,
        out_rva: *mut usize,
    ) -> u32,
}

/// Core service "sites", version 4 (`include/defiance_sites.h`): every
/// [`SitesV3`] function, in the same order with the same meaning, then type
/// checks on live objects through MSVC RTTI. The statuses are [`SitesV1`]'s.
#[repr(C)]
pub struct SitesV4 {
    /// As [`SitesV3::find`].
    pub find: unsafe extern "C" fn(
        module: *const c_char,
        alternatives: *const SiteAlternativeV1,
        count: usize,
        out_rva: *mut usize,
        out_index: *mut usize,
    ) -> u32,
    /// As [`SitesV3::call_target`].
    pub call_target:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32,
    /// As [`SitesV3::branch_target`].
    pub branch_target:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out_rva: *mut usize) -> u32,
    /// As [`SitesV3::rip_target`].
    pub rip_target: unsafe extern "C" fn(
        module: *const c_char,
        field: usize,
        next: usize,
        out_rva: *mut usize,
    ) -> u32,
    /// As [`SitesV3::expect`].
    pub expect: unsafe extern "C" fn(
        module: *const c_char,
        rva: usize,
        bytes: *const u8,
        len: usize,
    ) -> u32,
    /// As [`SitesV3::primary_vtable`].
    pub primary_vtable: unsafe extern "C" fn(
        module: *const c_char,
        class: *const c_char,
        out_rva: *mut usize,
        out_count: *mut usize,
    ) -> u32,
    /// As [`SitesV3::vtable_method`].
    pub vtable_method: unsafe extern "C" fn(
        module: *const c_char,
        class: *const c_char,
        slot: usize,
        out_rva: *mut usize,
    ) -> u32,
    /// As [`SitesV3::read`].
    pub read:
        unsafe extern "C" fn(module: *const c_char, rva: usize, out: *mut u8, len: usize) -> u32,
    /// As [`SitesV3::function_of`].
    pub function_of: unsafe extern "C" fn(
        module: *const c_char,
        rva: usize,
        out_begin: *mut usize,
        out_end: *mut usize,
        out_entry: *mut usize,
    ) -> u32,
    /// As [`SitesV3::calls`].
    pub calls: unsafe extern "C" fn(
        module: *const c_char,
        target: usize,
        begin: usize,
        end: usize,
        out_rvas: *mut usize,
        capacity: usize,
        out_count: *mut usize,
    ) -> u32,
    /// As [`SitesV3::first_call`].
    pub first_call: unsafe extern "C" fn(
        module: *const c_char,
        begin: usize,
        end: usize,
        pattern: *const c_char,
        out_call: *mut usize,
        out_target: *mut usize,
    ) -> u32,
    /// As [`SitesV3::find_export`].
    pub find_export: unsafe extern "C" fn(
        module: *const c_char,
        name: *const c_char,
        out_rva: *mut usize,
    ) -> u32,
    /// The rva of the type descriptor of exactly `class` (mangled,
    /// `.?AVWidget@@`) in the module: the `type_info` the module's RTTI
    /// names the class by. `SYMBOL_UNAVAILABLE` when the module holds none,
    /// `SYMBOL_AMBIGUOUS` when it holds more than one.
    pub type_descriptor: unsafe extern "C" fn(
        module: *const c_char,
        class: *const c_char,
        out_rva: *mut usize,
    ) -> u32,
    /// The address of the `class` subobject (mangled, `.?AVWidget@@`) of the
    /// live object at `object`, found as `dynamic_cast` finds it: through
    /// the RTTI the object's vtable points at, to its complete object and
    /// that class's base list, following virtual bases. Classes compare by
    /// mangled name, so the object's module need not be named. Every read is
    /// checked first, so a dangling or non-polymorphic pointer returns a
    /// status instead of faulting. Positions here are addresses, not rvas.
    ///
    /// `SYMBOL_UNAVAILABLE` when the object is not a `class`, or has no
    /// readable RTTI; `SYMBOL_AMBIGUOUS` when `class` is more than one of its
    /// bases; `SYMBOL_INVALID` for a null argument. It skips
    /// `dynamic_cast`'s access check: a private base still matches.
    pub cast: unsafe extern "C" fn(
        object: *const c_void,
        class: *const c_char,
        out_object: *mut *mut c_void,
    ) -> u32,
}

/// A function a patch unit names in its `natives`, replaced outright by
/// `detour` instead of the unit's own jmp: the rest of the unit still installs.
#[repr(C)]
pub struct NativeReplacementV1 {
    pub name: *const c_char,
    pub detour: *mut c_void,
}

/// One patch unit for Core's `patch` service: its descriptor (UTF-8 JSON, the
/// format `tools/units.py` writes) and its blob. Neither is retained after
/// `PatchV1::prepare` returns.
#[repr(C)]
pub struct PatchUnitV1 {
    pub descriptor: *const u8,
    pub descriptor_len: usize,
    pub code: *const u8,
    pub code_len: usize,
}

/// `defiance.core` / `patch`, version 1: install patch units for the calling
/// plugin. Call during init, in this order: `prepare` finds (relocating if the
/// build calls for it) and links the units near their module, writing
/// nothing to the game; `cell` gives a prepared unit's named cell, for the
/// plugin to fill before its hooks go live; `install` checks every site and
/// writes them all under the calling plugin's ownership, or none. `contract`
/// describes those installed writes using the same relocated units. The host
/// restores them when the plugin fails or is unloaded; the linked code stays
/// for the process's life.
#[repr(C)]
pub struct PatchV1 {
    /// A handle for the prepared units, or null (the reason is logged). The
    /// handle is valid for the process's life.
    pub prepare: unsafe extern "C" fn(
        api: *const Api,
        units: *const PatchUnitV1,
        count: usize,
    ) -> *mut c_void,
    /// The address of the cell `name` of a unit in `prepared`, or 0.
    pub cell: unsafe extern "C" fn(prepared: *mut c_void, name: *const c_char) -> usize,
    /// 0 when every site was written. `replacements` name `natives` replaced
    /// in Rust; a non-null `call_detour` takes the units' one call write
    /// instead of its entry. Nonzero leaves the game unchanged.
    pub install: unsafe extern "C" fn(
        api: *const Api,
        prepared: *mut c_void,
        replacements: *const NativeReplacementV1,
        count: usize,
        call_detour: *mut c_void,
    ) -> i32,
    /// The expected writes accepted by `install`, or null before a successful
    /// install. The returned contract and its storage stay valid for the
    /// process's life.
    pub contract:
        unsafe extern "C" fn(api: *const Api, prepared: *mut c_void) -> *const PatchContractV1,
}

/// `defiance.core` / `build`, version 1: the game build Core recognised.
#[repr(C)]
pub struct BuildV1 {
    /// The build whose units apply: `reference` (the build they are written
    /// for, or one Core finds them in by signature) or a layout variant's
    /// name (`tools/variants/<name>`). NUL-terminated, process lifetime.
    /// Null when no build's units apply (an unknown build no supported
    /// build matches); `PatchV1::prepare` then refuses every unit.
    pub name: unsafe extern "C" fn() -> *const c_char,
}

/// `defiance.core` / `build`, version 2: `BuildV1`, and the build whose units
/// apply to each plugin. They differ only for a pair `allow_unknown_build`
/// let through, where a plugin whose sites moved from those of `name`'s build
/// takes another build's units that are the same code.
#[repr(C)]
pub struct BuildV2 {
    /// `BuildV1::name`.
    pub name: unsafe extern "C" fn() -> *const c_char,
    /// The build whose units apply to the plugin owning the unit named
    /// `unit` (NUL-terminated, e.g. `selection-logic`): `name` unless that
    /// plugin's sites call for another build. NUL-terminated, process
    /// lifetime; null exactly when `name` is.
    pub unit_build: unsafe extern "C" fn(unit: *const c_char) -> *const c_char,
}

pub const LOG_INFO: u32 = 0;
pub const LOG_WARN: u32 = 1;
pub const LOG_ERROR: u32 = 2;
/// Written only when `[logging] level = debug`. A loader older than this
/// level writes it as info.
pub const LOG_DEBUG: u32 = 3;

/// What the loader hands a plugin at `init`. Every function pointer is valid
/// for the life of the process. Strings passed in are NUL-terminated UTF-8;
/// strings a plugin passes in must outlive the call.
///
/// `reserved` must be zero: a plugin checks it so a future ABI can add fields
/// without old plugins reading them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    pub abi_version: u32,
    pub reserved: u32,
    /// level: one of the `LOG_*` constants. The loader attributes messages to
    /// this API table's plugin ID, including calls from worker threads.
    pub log: unsafe extern "C" fn(level: u32, message: *const c_char),
    /// The base address of a loaded module by file name (`logic.dll`), or null.
    pub module_base: unsafe extern "C" fn(name: *const c_char) -> *mut c_void,
    /// The mapped size of a module, or zero.
    pub module_size: unsafe extern "C" fn(base: *mut c_void) -> usize,
    /// The address of the one match of `pattern` in `[base, base + size)`, or
    /// null if there is none or more than one. `pattern` is the same text
    /// `tools/sigs.py` writes: hex bytes with `??` for a wildcard, spaces
    /// optional.
    pub find_pattern:
        unsafe extern "C" fn(base: *mut c_void, size: usize, pattern: *const c_char) -> *mut c_void,
    /// As `find_pattern`, but the address asked for is `offset` bytes into the
    /// signature's window, as `tools/sigs.py`'s `site_offset` records. The
    /// signature vouches for every address in its window, so an offset that is
    /// one of those is resolved with the same guarantee; an offset past the
    /// window is refused. The common `offset` is zero, which is `find_pattern`.
    pub find_pattern_at: unsafe extern "C" fn(
        base: *mut c_void,
        size: usize,
        pattern: *const c_char,
        offset: usize,
    ) -> *mut c_void,
    /// Redirect `target` to `detour`, writing a trampoline that runs the
    /// instructions overwritten at `target` and then returns. The loader works
    /// out how many bytes to displace by decoding whole instructions. On
    /// success `*original` receives the trampoline to call for the stock
    /// behaviour, and the loader remembers how to `unhook`. Managed requests
    /// publish with their staged group before the next legacy initializer or at
    /// the end of startup.
    /// Returns zero when accepted, non-zero otherwise. Displaced instructions requiring relocation
    /// (relative branches/calls or RIP/EIP-relative operands) are refused.
    /// A distant detour uses an owned nearby relay when the displaced span is
    /// too short for an absolute jump; the original trampoline is unchanged.
    pub hook: unsafe extern "C" fn(
        target: *mut c_void,
        detour: *mut c_void,
        original: *mut *mut c_void,
    ) -> i32,
    /// As `hook`, but with an explicit byte count. Managed requests are staged
    /// until the runtime patch plan commits. The loader still validates
    /// instruction boundaries and rejects instructions requiring relocation.
    /// The count is never expanded to accommodate a distant detour.
    pub hook_exact: unsafe extern "C" fn(
        target: *mut c_void,
        detour: *mut c_void,
        displaced: usize,
        original: *mut *mut c_void,
    ) -> i32,
    /// Redirect the direct call at `site` to `detour`, and put the address the
    /// call reached before into `*original` for the stock behaviour. Unlike
    /// `hook`, which takes a function over for every caller, this changes one
    /// call site: the function's other callers are untouched. A stub near the
    /// site carries the jump, so `detour` may be anywhere. Returns zero when
    /// accepted; managed requests are published with the runtime plan.
    /// `unhook(site)` drops a staged request or puts a published call back.
    pub hook_call: unsafe extern "C" fn(
        site: *mut c_void,
        detour: *mut c_void,
        original: *mut *mut c_void,
    ) -> i32,
    /// Drop a staged request or put the bytes `hook` displaced back. Returns
    /// zero on success.
    pub unhook: unsafe extern "C" fn(target: *mut c_void) -> i32,
    /// The address of a method of an RTTI class by name, or null. `class` is
    /// the decorated or bare class name (`Squad`, `.?AVSquad@@`), matched as a
    /// substring. The name is resolved through the loader's `defiance-rtti.ini`
    /// table (section = class, `name = slot`); with no table, or no such name,
    /// this is null — RTTI itself carries no method names. Use `vtable_slot`
    /// when only the slot is known.
    pub rtti_method:
        unsafe extern "C" fn(class: *const c_char, method: *const c_char) -> *mut c_void,
    /// The function in vtable slot `slot` (zero-based) of an RTTI class, or
    /// null. The class is matched as a substring and the first vtable found in
    /// `logic.dll` then `game.dll` is used.
    pub vtable_slot: unsafe extern "C" fn(class: *const c_char, slot: usize) -> *mut c_void,
    /// A validated setting from the loader's configuration, by its stable
    /// `plugin_id` and key, both matched case-insensitively. A plugin's section
    /// is its own ID (`[defiance.movement]`), so it gets its own namespace.
    ///
    /// The host returns the *canonical* string form of the declared setting:
    /// booleans are `true`/`false`, integers are decimal, a choice keeps its
    /// declared spelling. A setting that was declared but not written in its
    /// file still returns its default. Null means there is no such value, or
    /// the owning plugin is blocked by invalid configuration; a blocked plugin
    /// must not initialize.
    ///
    /// The returned string is owned by the loader and stays valid for the
    /// process's life; copy it if you mean to keep it elsewhere. A legacy
    /// ABI 5 plugin's own bootstrap sections (in `defiance-loader.ini`) remain
    /// readable here until it ships a manifest. Rust plugins should prefer the
    /// typed accessors in `defiance-feature-sdk`.
    pub config_get:
        unsafe extern "C" fn(section: *const c_char, key: *const c_char) -> *const c_char,
    /// Compare and replace an exact byte span, owned by the initializing plugin.
    /// Conflicts/mismatches are refused. Managed writes are staged for their
    /// group; unhook drops a staged request or restores a published one.
    /// Failed init discards all staged requests. Caller supplies valid spans.
    pub patch_bytes: unsafe extern "C" fn(
        target: *mut c_void,
        before: *const u8,
        after: *const u8,
        length: usize,
    ) -> i32,
}

/// What a plugin exports. `defiance_plugin()` returns a pointer to one of
/// these; it must stay valid for the process.
#[repr(C)]
pub struct Plugin {
    /// Must be `ABI_VERSION`.
    pub abi_version: u32,
    pub name: *const c_char,
    pub version: *const c_char,
    /// Called once, after the game's modules are loaded. Return zero to accept
    /// initialization, non-zero to be treated as failed. A managed plugin may
    /// still be stopped after successful init if runtime patch planning refuses
    /// one of its writes or a required provider.
    pub init: unsafe extern "C" fn(api: *const Api) -> i32,
    /// Called on unload, after failed `init`, or after runtime patch planning
    /// refuses a successfully initialized managed plugin. Optional.
    pub stop: Option<unsafe extern "C" fn()>,
}

/// A managed plugin's expected writes for the currently loaded game build.
/// This versioned export is separate from `Plugin` and does not change ABI 5.
/// The returned object, its entries and all pointed-to data stay valid for the
/// DLL's lifetime. An empty list declares that `init` must request no writes.
#[repr(C)]
pub struct PatchContractV1 {
    /// Must be 1.
    pub version: u32,
    /// Must be at least `size_of::<PatchContractV1>()`.
    pub size: u32,
    pub entries: *const PatchContractEntryV1,
    pub count: usize,
}

/// One expected loader-owned write, addressed relative to a loaded module.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PatchContractEntryV1 {
    /// Loaded module basename, such as `logic.dll`.
    pub module: *const c_char,
    pub rva: usize,
    /// One of `PATCH_KIND_ENTRY`, `PATCH_KIND_BYTES` or `PATCH_KIND_CALL`.
    pub kind: u32,
    /// Exact bytes `init` must submit as its expected original span.
    pub before: *const u8,
    pub before_len: usize,
    /// Optional exact replacement bytes. Leave null/zero when runtime linking
    /// determines the branch target or the plugin intentionally uses a hook.
    pub after: *const u8,
    pub after_len: usize,
}

/// Type of the optional `defiance_patch_contract_v1` export.
pub type PatchContractEntry = unsafe extern "C" fn(api: *const Api) -> *const PatchContractV1;

/// The type of the exported entry point, for a plugin to define. The loader
/// resolves it by that exact name with `GetProcAddress`, so it must be
/// `extern "C"` and `#[no_mangle]` on the Rust side.
pub type Entry = unsafe extern "C" fn() -> *const Plugin;

/// Leak a `Plugin` so it can be returned from `defiance_plugin`. A plugin
/// exports something like:
///
/// ```ignore
/// #[no_mangle]
/// pub extern "C" fn defiance_plugin() -> *const defiance_api::Plugin {
///     defiance_api::leak(defiance_api::Plugin { /* ... */ })
/// }
/// ```
///
/// The leak is deliberate and happens once: the loader holds the pointer for
/// the process's life. `Plugin` is not `Sync` (it holds raw pointers), so it
/// cannot be a `static` a plugin returns a reference to; this is the way round
/// that.
pub fn leak(plugin: Plugin) -> *const Plugin {
    Box::into_raw(Box::new(plugin)) as *const Plugin
}

/// Core service "ammo-menu", version 1. Process-lifetime, thread-safe callbacks.
/// capacity returns installed UI slots (stock: 9), not a configuration request.
/// publish is reserved for the menu layout provider during startup. Call only
/// after all patches succeed, as the last fallible operation in init; after a
/// successful publication init MUST succeed. No hot reload/unload is supported.
/// Returns 0 once, 1 for invalid capacity, 2 if already published.
#[repr(C)]
pub struct AmmoMenuV1 {
    pub capacity: unsafe extern "C" fn() -> u32,
    pub publish: unsafe extern "C" fn(u32) -> i32,
}

/// A handler for stepping a displayed ammunition card across selected squads.
/// Return nonzero when the card is handled, including a step with no eligible
/// user; the ammunition input hook then consumes the step.
pub type AmmoStepHandlerV1 = unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> i32;

/// Optional combined-menu step callback registered by a consumer plugin.
/// Consumers clear their handler before unloading its code.
#[repr(C)]
pub struct AmmoStepV1 {
    pub set_handler: unsafe extern "C" fn(Option<AmmoStepHandlerV1>),
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{align_of, size_of};

    #[test]
    fn layout_is_stable() {
        // The C header has to agree with these. The Api layout is ABI_VERSION;
        // the service tables carry their own version and minimum size.
        assert_eq!(align_of::<Api>(), align_of::<*const c_void>());
        // abi_version, padding, name, version, init, stop
        assert_eq!(size_of::<Plugin>(), 8 + 4 * size_of::<*const c_void>());
        assert_eq!(
            core::mem::offset_of!(Api, patch_bytes),
            8 + 12 * size_of::<*const c_void>()
        );
        assert_eq!(size_of::<Api>(), 8 + 13 * size_of::<*const c_void>());
        assert_eq!(core::mem::offset_of!(ServiceApiV1, register), 8);
        assert_eq!(
            core::mem::offset_of!(ServiceApiV1, query),
            8 + size_of::<*const c_void>()
        );
        assert_eq!(
            size_of::<ServiceApiV1>(),
            8 + 2 * size_of::<*const c_void>()
        );
        assert_eq!(size_of::<SelectionV1>(), size_of::<*const c_void>());
        assert_eq!(
            size_of::<MovePreviewHandlerV1>(),
            3 * size_of::<*const c_void>()
        );
        assert_eq!(size_of::<MovePreviewV1>(), size_of::<*const c_void>());
        assert_eq!(size_of::<AmmoMenuV1>(), 2 * size_of::<*const c_void>());
        assert_eq!(size_of::<GameAccessV1>(), 7 * size_of::<*const c_void>());
        assert_eq!(size_of::<RelationV1>(), 2 * size_of::<*const c_void>());
        assert_eq!(size_of::<FacetsV1>(), size_of::<*const c_void>());
        assert_eq!(size_of::<FacetsV2>(), 2 * size_of::<*const c_void>());
        assert_eq!(
            size_of::<SelectionSnapshotV1>(),
            2 * size_of::<*const c_void>()
        );
        assert_eq!(size_of::<GameSymbolsV1>(), size_of::<*const c_void>());
        assert_eq!(size_of::<SitesV1>(), 8 * size_of::<*const c_void>());
        assert_eq!(
            core::mem::offset_of!(SitesV1, read),
            7 * size_of::<*const c_void>()
        );
        assert_eq!(size_of::<SitesV2>(), 11 * size_of::<*const c_void>());
        assert_eq!(
            core::mem::offset_of!(SitesV2, read),
            core::mem::offset_of!(SitesV1, read)
        );
        assert_eq!(
            core::mem::offset_of!(SitesV2, function_of),
            8 * size_of::<*const c_void>()
        );
        assert_eq!(
            core::mem::offset_of!(SitesV2, first_call),
            10 * size_of::<*const c_void>()
        );
        assert_eq!(size_of::<SitesV3>(), 12 * size_of::<*const c_void>());
        assert_eq!(
            core::mem::offset_of!(SitesV3, first_call),
            core::mem::offset_of!(SitesV2, first_call)
        );
        assert_eq!(
            core::mem::offset_of!(SitesV3, find_export),
            11 * size_of::<*const c_void>()
        );
        assert_eq!(size_of::<SitesV4>(), 14 * size_of::<*const c_void>());
        assert_eq!(
            core::mem::offset_of!(SitesV4, find_export),
            core::mem::offset_of!(SitesV3, find_export)
        );
        assert_eq!(
            core::mem::offset_of!(SitesV4, type_descriptor),
            12 * size_of::<*const c_void>()
        );
        assert_eq!(
            core::mem::offset_of!(SitesV4, cast),
            13 * size_of::<*const c_void>()
        );
        assert_eq!(
            size_of::<SiteAlternativeV1>(),
            2 * size_of::<*const c_void>()
        );
        assert_eq!(
            size_of::<SquadPanelRefreshV1>(),
            2 * size_of::<*const c_void>()
        );
        assert_eq!(
            size_of::<SquadPanelFeedV1>(),
            2 * size_of::<*const c_void>()
        );
        assert_eq!(
            size_of::<Option<SquadPanelRefreshCallback>>(),
            size_of::<*const c_void>()
        );
        assert_eq!(size_of::<GameSymbolV1>(), 7 * size_of::<*const c_void>());
        assert_eq!(
            core::mem::offset_of!(GameSymbolV1, span),
            6 * size_of::<*const c_void>()
        );
        assert_eq!(size_of::<PatchUnitV1>(), 4 * size_of::<*const c_void>());
        assert_eq!(size_of::<PatchV1>(), 4 * size_of::<*const c_void>());
        assert_eq!(size_of::<BuildV1>(), size_of::<*const c_void>());
        assert_eq!(size_of::<BuildV2>(), 2 * size_of::<*const c_void>());
        assert_eq!(
            size_of::<NativeReplacementV1>(),
            2 * size_of::<*const c_void>()
        );
        assert_eq!(size_of::<MemberStateV1>(), 24);
        assert_eq!(core::mem::offset_of!(MemberStateV1, selected), 16);
        assert_eq!(size_of::<TraceFieldV1>(), 32);
        assert_eq!(size_of::<TraceRequestV1>(), 568);
        assert_eq!(core::mem::offset_of!(TraceRequestV1, fields), 56);
        assert_eq!(size_of::<TraceEventV1>(), 432);
        assert_eq!(core::mem::offset_of!(TraceEventV1, frames), 304);
        assert_eq!(size_of::<TraceStatsV1>(), 32);
        assert_eq!(size_of::<TraceCaptureV1>(), 5 * size_of::<*const c_void>());
    }
}
