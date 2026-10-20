# Public plugin API

This reference describes the implemented surface, not planned game bindings.
Author workflow: [plugin authoring](plugin-authoring.md). Source of truth:
[Rust ABI](../crates/api/src/lib.rs), [C/C++ header](../crates/api/include/defiance.h),
[Rust SDK](../crates/plugin/src/lib.rs).

## Base ABI 5

`defiance_plugin()` returns a permanent `Plugin` containing `abi_version`,
NUL-terminated UTF-8 `name` and `version`, `init(const Api*) -> i32`, and optional
`stop()`. `init` returns 0 when initialization succeeds. The loader may still
call `stop()` after a managed plugin succeeds if its runtime patch plan loses an
overlap or one of its required providers is refused. `Api.abi_version` must equal 5 and
`Api.reserved` must equal 0. Do not append fields to this structure yourself.
All ABI callbacks use C calling conventions; game detours must match the
original game's Microsoft x64 signature, not merely the loader callback type.

Each plugin receives a process-lifetime API table whose logger is bound to its
loader-plan ID. Cached log callbacks keep that identity after a DLL reload;
callbacks run from any thread and messages need no source prefix. The loader
reserves a logger for at most 256 distinct IDs per process; reloading an ID
reuses its reservation.

| Api function | Result and contract |
|---|---|
| `log(level, message)` | Log UTF-8 text, attributed to this API table's plugin ID on any thread. INFO=0, WARN=1, ERROR=2, DEBUG=3 (written only with `[logging] level = debug`; loaders before 0.4.0 write it as info). Choose the level by the [log level policy](development.md#log-levels). The message must live through the call. Output also obeys the [plugin log filters](development.md#filter-plugin-logs). |
| `module_base(name)` | Loaded module base, or null. Does not load modules. |
| `module_size(base)` | Mapped size, or zero. Use a loaded module base. |
| `find_pattern(base, size, pattern)` | Unique match or null; hex bytes with `??` wildcards, matched against the code as it was before any plugin hooked it (the original service). Caller supplies a valid readable range. |
| `find_pattern_at(base, size, pattern, offset)` | Unique match plus an offset inside the matched window; otherwise null. A signature match alone is not a supported-build guarantee. |
| `hook(target, detour, original_out)` | Requests an entry detour, decoding whole instructions. On acceptance, `original_out` gets a callable trampoline. |
| `hook_exact(target, detour, displaced, original_out)` | Same, with an exact span. Rejects incomplete instructions; never expands the requested span. |
| `hook_call(site, detour, original_out)` | Requests redirecting one direct rel32 call; other callers stay unchanged. Returns the original callee through the output. |
| `unhook(target)` | Drops a staged request or restores the published hook/patch at that address. Storage remains retained if restoration fails. |
| `rtti_method(class, method)` | Method pointer or null, using the loader's `defiance-rtti.ini` name-to-slot table. Class names are substring matches; RTTI contains no method names. |
| `vtable_slot(class, slot)` | Zero-based virtual slot pointer or null, using the first matching vtable in logic.dll then game.dll. Validate ambiguous class matches yourself. |
| `config_get(plugin_id, key)` | For a manifest-declared setting, the canonical validated UTF-8 value or null. If no declared value exists, the loader falls back to a matching legacy `[section] key` in `defiance-loader.ini`; this raw, unvalidated fallback preserves manifestless ABI 5 plugins. IDs/keys are case-insensitive. The diagnostics `probe_file` setting resolves valid relative filenames against the loader's accepted config directory and returns an absolute path. Loader owns the returned process-lifetime string. |
| `patch_bytes(target, before, after, length)` | Compares expected bytes and requests an owned replacement; mismatch/overlap is refused. Caller supplies valid buffers. |

## Optional expected-write contract v1

This export declares the writes a successful managed `init` is expected to
submit. It is separate from `Plugin` and leaves ABI 5 unchanged:

```c
__declspec(dllexport)
const DefiancePatchContractV1 *defiance_patch_contract_v1(const DefianceApi *api);
```

The loader calls it after successful `init`, before planning or publishing that
plugin's staged requests. Return a process-lifetime contract object and entry
array. Each entry names a loaded module basename, RVA, operation kind, and exact
original bytes; `after` may also specify exact replacement bytes. Leave
`after` null/zero for runtime-linked branches and hooks. An empty entry list
declares that `init` must stage no writes.

`before` is the exact bytes the staged request replaces, so `before_len` is
the length that request covers; the loader compares content, not just length:

| Kind | `before` / `before_len` |
| --- | --- |
| `ENTRY` from `hook_exact` | the `displaced` bytes at `target` |
| `ENTRY` from `hook` | the whole instructions `hook` decodes to cover a 5-byte jump; prefer `hook_exact` so the length is yours |
| `CALL` | the 5-byte `E8 rel32` call instruction at `site` |
| `BYTES` | the `before` buffer passed to `patch_bytes`, `length` bytes |

`before_len` is 1 to 4096. `after_len` is either `before_len`, with non-null
`after` that must equal the staged replacement, or 0 with null `after`. A
contract with a null `module` or `before`, more than 4096 entries, or another
kind is refused before matching.

The loader requires a one-to-one match: a missing, unexpected, duplicated, or
different-kind request refuses the plugin before commit and blocks its
dependants. `patch_contract: true` in a managed plugin's sidecar manifest makes
the export mandatory; without that flag, exporting the contract still opts the
plugin into validation. Older manifests default to no requirement.

Built-in unit plugins can use
`defiance_feature_sdk::export_unit_patch_contract!(UNITS, native_names, has_call_detour)`.
The SDK derives the list from the descriptors for Core's selected build, with
the same native replacement names and call-detour mode that `init` passes to
`units::install`. A standalone plugin can instead return an explicit entry
list from its export.
The contract should be maintained independently of the calls made by `init`,
so it can expose an accidentally omitted request.

Hook/patch functions return 0 when the request is accepted, nonzero on failure.
Install during init so ownership is attributed correctly. Managed plugins stage
their hooks and byte writes until the next legacy initializer or the end of
startup. The loader checks each staged group for overlaps and changed live
bytes, stops the later owner and its dependants for each conflict, and publishes
the survivors in one transaction. A manifest dependency may place a legacy
initializer before a managed plugin; that later managed group checks against
already published spans. A conflict may call `stop()` after a successful
`init`. `original_out` is ready during init, but the new detour is not live until
the group commits; a call through the trampoline still reaches the original
code. Hot-added and reloaded managed plugins commit after their own init,
checked against already published spans. Legacy plugins keep immediate
ownership checks. Automatic hook chaining is not provided.
Entry trampolines reject displaced instructions requiring relative/RIP-relative
relocation. Distant detours can use owned near relays. Failed initialization
discards its staged requests; an incomplete published rollback stops further
plugin startup. Never free a detour while any game code can still reach it.

## Hook ownership and coexistence

Every write the loader makes has one owner. `hook`, `hook_exact`, `hook_call`
and `patch_bytes` all claim a byte range in one registry: an entry hook claims
the displaced instructions at the function's start, a call hook the five bytes
of its `call` instruction, and a byte patch exactly the bytes it replaces. Two
claims conflict when their ranges overlap, whatever calls made them. Nothing is
chained or shared, so there is no way for a second plugin to add its detour to
a function another plugin already entry-hooks.

**What conflicts:**

- Two entry hooks on the same function, from any two plugins.
- An entry hook and a call hook or byte patch inside its displaced bytes.
- Two call hooks on the same call instruction.
- Two byte patches that share a byte, including two writes to the same vtable
  slot.
- A plugin's own requests that overlap each other.

**What coexists:**

- Call hooks on different call instructions, including several plugins each
  hooking different calls to the same function, and a call hook on a call to a
  function another plugin entry-hooks. A call hook redirects only its own call;
  its returned original is the callee, which still runs through that entry hook.
- A vtable slot write (`patch_bytes` on the slot's eight bytes) and an entry
  hook on the function the slot points to: the slot and the function's code are
  different ranges. The slot's expected bytes are the function pointer, and a
  call through it still reaches the entry-hooked function. Rust's
  `defiance_plugin::vtable` and C++'s `defiance::resolve_slot` resolve the slot
  by RTTI class and index and make this write.
- Reading. `find_pattern`, `find_pattern_at`, the original service and Core's
  `game-symbols` service match against the image as it was before any plugin
  wrote, so another plugin's hook neither hides nor changes a signature.

Core's `game-symbols` service hands out addresses only. A name's `entry hook`
use means the caller hooks that entry itself through the calls above, so two
plugins using the same name that way conflict like any two entry hooks.

**How a conflict resolves.** Managed plugins stage their requests during `init`,
and each staged call returns 0 even when it overlaps another plugin's staged
range: the loader resolves overlaps afterwards, in plan order. The plan puts
dependencies first and managed plugins before legacy ones, and orders the rest
by plugin ID. For each overlap the earlier owner keeps its range; the later
plugin is refused as a whole, not just the overlapping request, and is
stopped if its `init` succeeded, and every plugin that requires it is blocked.
The loader log names both owners:

```text
unified patch plan: refusing <plugin id>: <owner> <kind> at <module>+<rva> (...) overlaps <owner> <kind> at ...
```

The refused plugin's state reads `unified patch conflict: ...` with the same
description, and its dependants' read ``required `<plugin id>` was refused by
the unified patch plan``. Ranges already published always win: a request that
overlaps one, from any plugin (a legacy plugin, a managed group after a legacy
initializer, a hot-added or reloaded plugin), returns nonzero at once and the
log names the owner, for example
`<address> is already hooked as a function by <owner> (plugin <index>)` or
`byte patch overlaps <owner>`. The return value does not say who the owner is;
the [patch-owners service](#loader-service-patch-owners-v1) does, for a range
already published or staged.

Because the outcome depends on plugin IDs and on which plugins a player has
installed, a plugin that relies on winning a contested entry works on one
install and is refused on another. Avoid contested entries instead.

**When the function you need is taken.** [Hooked sites](hooked-sites.md) lists
every range the shipped plugins write on the reference build and the newest
build of each store, generated from the loader's own startup. At run time, the
[patch-owners service](#loader-service-patch-owners-v1) names the owner of a
range in this install, so a plugin can check its entry during `init` and take
the fallback below instead of being refused. A plugin staged after yours is
not there yet when you ask; the plan still resolves that overlap after every
`init`. If your entry is taken:

1. Hook its call sites. Find each direct `call` to the function you care about
   and give each its own `hook_call`; check that none lies inside a range on
   that page. This sees every call through those sites but not calls through
   function pointers, vtables or tail jumps, so check those paths too.
2. Hook one level up or down: a caller whose entry is free, or a function the
   taken one calls.
3. Ask for a Core service or a catalog symbol that exposes what you need, with
   the *Symbol request* issue template. A service lets several plugins share
   one hook that Core owns.

Never patch over another plugin's range or its trampoline, and never rely on
start order between plugins that do not depend on each other.

## Optional service API v1

The optional plugin export is:

```c
/* Use extern "C" as well when compiling this export as C++. */
__declspec(dllexport)
int32_t defiance_plugin_services(const DefianceServiceApiV1 *services);
```

It runs after manifest/export identity validation, before init. Verify
`version == 1` and `size >= sizeof(DefianceServiceApiV1)`, cache the pointer,
and return 0. A rejected handshake prevents init. A service plugin requires
a manifest. The handshake itself must not register/query; do that during init.
The Rust SDK macro implements this export and validation.

| Function (C header spelling) | Contract |
|---|---|
| `register_service(name, version, table, size)` | Publishes under the current plugin ID after successful init. Table/storage owned by provider, immutable and process-lifetime. Version and size must be nonzero. Returns 0 success, 1 invalid argument, 2 outside init context, 3 duplicate provider/name/version. |
| `query_service(provider, name, version, min_size)` | Returns a table or null. Requires the provider to be an initialized declared dependency (or the loader, `defiance.loader`, which needs no declaration), an exact service version, and at least `min_size` bytes. `min_size` must be nonzero. |

The Rust ABI fields are named `register` and `query`; their layouts/signatures
match the C fields above. Provider IDs and service names are case-insensitive
ASCII letters, digits, `.`, `_`, or `-`, 1–128 bytes. A null query can mean missing
provider/service, wrong version/size, undeclared dependency, invalid name, or a
call outside init. Log the required provider/name/version when refusing init.

Failed init removes registrations without publishing them. Stopping removes
discovery, not cached pointers. Tables are not copied, allocated, or freed by
the registry. Lookup is not a sandbox or proof that a table's callback is safe.

## Rust SDK functions

The Rust SDK is the `defiance-plugin` crate ([crates/plugin](../crates/plugin)),
which depends only on `defiance-api` and `defiance-sites`. Every function in it
is a convenience over the C ABI above: the C column names what a C or C++
plugin calls for the same result. Rows marked *sugar* add no host capability;
they exist because the Rust form needs a safe type, an owned allocation or a
panic hook that C has no counterpart for, and the reason is given. Anything
the SDK can do that C cannot is a bug, not a feature.

All pointer-taking functions marked unsafe retain the ABI's lifetime and
threading obligations; wrappers do not validate game objects.

| Function | Purpose | C equivalent |
|---|---|---|
| `raw(api, plugin_id, key)` | Copy a configuration string into `Option<String>`. | `Api.config_get` |
| `string`, `boolean`, `integer` | Typed configuration lookup returning `Result<_, ConfigError>`. Missing values are errors, not silently chosen defaults. | *Sugar* over `config_get`: the loader already validates manifest settings against their declared type, so a C plugin parses the string it gets with `strtol`/`strcmp`. |
| `parse_bool`, `parse_integer` | Parse the corresponding textual forms without a host. | *Sugar*: the accepted forms are `true`/`false` and decimal `i64`, which `strcmp` and `strtoll` cover. |
| `contract::build(api, patches)`, `contract::Patch` | Build and leak the `PatchContractV1` returned from the contract export. | *Sugar*: a C plugin fills a static `DefiancePatchContractV1` and entry array in `defiance_patch_contract_v1`; Rust needs the builder only to keep the storage alive. |
| `crash_handshake!()` | Export `defiance_plugin_crash_v1` and install a Rust panic hook that reports through it. | The export itself: `defiance_plugin_crash_v1(DefianceCrashReportFnV1)` in `defiance.h`. |
| `crash::install(report)` | The panic hook the macro installs. | *Sugar*: Rust's panic runtime is per DLL; a C plugin calls `report` from its own fatal-error path instead. |
| `service_handshake!()` | Export the optional handshake once per DLL. | `defiance_plugin_services(const DefianceServiceApiV1 *)` |
| `services::accept(ptr)` | Validate/cache the loader extension; normally called only by the macro. | The checks `defiance_plugin_services` does itself: `abi_version`, `size`. |
| `services::available()` | Whether a valid handshake was received; does not mean a provider exists. | *Sugar*: a C plugin keeps the pointer it received. |
| `services::register<T>(name, version, &'static T)` | Register a permanent table, using `size_of::<T>()`; returns an error code. Requires a C-compatible contract, despite the generic type. | `DefianceServiceApiV1.register_service` |
| `services::query<T>(provider, name, version)` | Resolve a table with matching size/alignment. Caller must choose the correct C-compatible type. | `DefianceServiceApiV1.query_service`, then check `size` |
| `services::crash_ranges()`, `trace()`, `trace_capture()`, `near_memory()`, `multiplayer()`, `original()`, `patch_owners()`, `session()`, `mission_events()`, `mission_feed()`, `selection()`, `move_preview()`, `patch()`, `build()`, `build_v2()`, `squad_panel_refresh()`, `squad_panel_feed()`, `ammo_menu()`, `game_access()`, `relation()`, `facets()`, `facets_v2()`, `selection_snapshot()`, `game_symbols()`, `sites()`, `sites_v2()`, `sites_v3()`, `sites_v4()` | Resolve one named table; each function's doc and the table's section below give its provider, name, version and the manifest dependency it needs (none for `defiance.loader`). | `query_service(provider, name, version, sizeof(table))` with the table's C type from `defiance.h` or `defiance_sites.h` |
| `services::patch_owner(address, length)`, `PatchOwner` | The owner of the first loader-owned write over the range, with its name as a `String`; `None` when nothing overlaps or the service is absent. | *Sugar* over `DefiancePatchOwnersV1.owner_of`: the wrapper asks again with a larger buffer when the name is truncated. |
| `services::game_symbol(name, abi, use_)` | Resolve one catalog name into a `GameSymbol` (module, rva, address, expected bytes, span, `known_build`); the error names the symbol and the refusal. `GameSymbol::entry_patch()` is the contract entry for an entry hook over its span. | *Sugar* over `DefianceGameSymbolsV1.resolve`: the wrapper turns the status into text and the result into a contract entry, which a C plugin writes from the same fields. |
| `vtable::resolve(api, sites, module, class, index)`, `vtable::Slot` | Resolve slot `index` of an RTTI class's primary vtable: the slot's rva, the stock method it points at and the module's base. `Slot::expect_stock` checks the slot still holds the stock pointer, `Slot::redirect(api, detour)` writes the detour, and `Slot::patch()` is the slot's contract entry. Errors name the slot and the refusal. | *Sugar* over `primary_vtable`, `vtable_method`, `module_base` and an eight-byte `patch_bytes` whose expected bytes are the stock pointer. |
| `vtable::redirect_all(api, redirects)` | Check every slot first and write none when any has changed, then redirect each. | *Sugar*: compare each slot with its stock pointer before the first `patch_bytes`. |
| `class::cast::<T>(sites, object, class)`, `class::is_a(sites, object, class)` | The `class` subobject (mangled) of a live object, as `dynamic_cast` finds it, or a `CastError`: `NotA` (not that class, or no readable RTTI), `Ambiguous`, or `Refused(status)`. `is_a` is true only for a single match. | *Sugar* over `DefianceSitesV4.cast` |
| `class::type_descriptor(sites, module, class)` | The rva of `class`'s type descriptor in `module`; the error names the class and the refusal. | *Sugar* over `DefianceSitesV4.type_descriptor` |
| `services::members(game, entity)` | Copy the roster pointer array using Core's size/capacity protocol. Returns None on unavailability, malformed/changing data, or allocation failure; entities remain borrowed. | *Sugar* over `DefianceGameAccessV1.copy_members`: call it with a null buffer for the count, then again with a buffer of that size, and treat a changed count as unavailable. |
| `services::recipients(game, squad)` | The squad's selectable members, as `Recipients`. | *Sugar* over `copy_members`, `selectable` and `read_member`, in that order. |
| `msvc::MsvcString` | The game's `std::string` (32 bytes): `as_bytes` reads it in place, `inline` builds one of at most 15 bytes that owns no heap memory. | *Sugar*: no host call, the MSVC STL layout. |
| `msvc::SharedPtr<T>`, `msvc::RefCount`, `retain`, `release`, `release_weak`, `lock`, `is_alive` | The game's `std::shared_ptr` and `std::weak_ptr` and their control block, with the STL's copy, destructor and `weak_ptr::lock` counting. | *Sugar*: no host call, the MSVC STL layout. |
| `startup::Features`, `startup::Feature` | Record each feature's outcome (`Active`, `Off`, or `Refused(reason)`; from a `bool` setting or an installer's `Result`), then `log(api)` writes one info line: "label: active: a, b; off: c; refused: d (reason)". | *Sugar* over `log`: a C plugin formats the same line itself. |

The `defiance_sites` re-export is the signature and RTTI scanner itself; its C
counterpart is Core's sites table (v1; v2 adds function and call lookups, v3 export lookup, v4 type checks on live objects) (`defiance_sites.h`), which a C plugin
queries instead of linking a scanner.

`defiance_api::leak(Plugin)` is a convenience for allocating the permanent
plugin descriptor; call it once from the entry point as the examples do.

## C++ helpers

`include/defiance.hpp` is a header-only C++17 layer over `defiance.h` and
`defiance_sites.h`, in namespace `defiance`. Like the Rust SDK it adds no
host capability: each helper calls the C tables above, and a plugin can mix it
with direct calls. It needs no exceptions or RTTI (it builds with `/EHs-c-
/GR-`) and no C++ library beyond `<cstddef>`, `<cstdint>` and MSVC's
`<intrin.h>`.

| Helper | Purpose | C equivalent |
|---|---|---|
| `compatible(api)` | Whether `api` is non-null, ABI 5 and `reserved == 0`. Check it first. | The same checks on `DefianceApi` |
| `log(api, level, message)` | Log at a `DEFIANCE_LOG_*` level; does nothing when `api` or its `log` is null. | `DefianceApi.log` |
| `Status`, `describe(status)` | The `DEFIANCE_SYMBOL_*` statuses as an `enum class`, and a short name for log lines. | `DEFIANCE_SYMBOL_*` |
| `Result<T>` | A `Status` and, when it is `Status::Ok`, a value; tests true only when ok. | A status plus out-parameters |
| `Feature`, `Features<N>` | The Rust `startup` line: `active`, `off` and `refused(name, reason)` record up to `N` features (default 16; more are dropped), `line(out, size)` formats it, truncating, and `log(api)` writes it at info. Names and reasons are borrowed. | *Sugar* over `DefianceApi.log` |
| `DEFIANCE_SERVICE_HANDSHAKE()` | Define the optional handshake export, once per DLL at file scope. It validates the table and caches it for `services`. | `defiance_plugin_services` |
| `services::accept(table)`, `services::available()` | What the macro calls, and whether a handshake was accepted. | The handshake's own checks |
| `services::query<T>(provider, name, version)` | Resolve a table of at least `sizeof(T)` bytes, or null; null before the handshake. | `query_service(provider, name, version, sizeof(T))` |
| `services::publish<T>(name, version, table)` | Register a process-lifetime table; returns `register_service`'s code, or 1 before the handshake. | `register_service(name, version, table, sizeof(T))` |
| `Service<T>(provider, name, version)` | A move-only scoped handle that acquires a table on construction and drops it at scope exit. The loader never frees tables, so a pointer copied out of it stays valid. | `query_service` |
| `Sites::acquire(module)` | Core's sites v1 bound to one module, such as `"logic.dll"`; tests false when the service is absent. Needs `defiance.core` in `depends`. | `query_service("defiance.core", "sites", 1, sizeof(DefianceSitesV1))` |
| `find_any(alternatives)`, `find(pattern, offset)` | `Result<Found>` (`rva`, `index`) for signature alternatives, or `Result<size_t>` for one. | `DefianceSitesV1.find` |
| `call_target(rva)`, `branch_target(rva)`, `rip_target(field, next)` | `Result<size_t>` targets. | `call_target`, `branch_target`, `rip_target` |
| `expect_bytes(rva, bytes)` | `Status::Ok` when the code at `rva` starts with `bytes`. | `expect` |
| `primary_vtable(class)`, `vtable_method(class, slot)` | `Result<Vtable>` (`rva`, `count`), and a slot's method rva. | `primary_vtable`, `vtable_method` |
| `read_u32(rva)`, `read_u64(rva)`, `read(rva, out, len)` | Stock little-endian values, or raw stock bytes. | `read` |
| `address(api, rva)` | The live address of an rva in the bound module, or null when it is not loaded. | `module_base(module) + rva` |
| `resolve_slot(sites, api, class, slot)` | `Result<SlotRedirect>`: slot `slot` of `class`'s primary vtable, with the slot's rva, the stock method's rva, the module's base and the eight stock bytes. | `primary_vtable`, `vtable_method`, `module_base` |
| `SlotRedirect::is_stock()`, `entry()`, `redirect(api, detour)` | Whether the slot still holds the stock pointer; the slot's `DefiancePatchContractEntryV1` for the contract (its bytes live in the `SlotRedirect`); and the write of `detour`, returning `patch_bytes`'s code. | A read of the slot, a contract entry, `patch_bytes` |
| `first_modified(slots, count)` | The index of the first slot that no longer holds its stock pointer, or `count` when none has changed. Check it before redirecting several slots, so a changed one leaves the rest unwritten. | A read of each slot |
| `SitesV2::acquire(module)` | Core's sites v2 bound to one module, with every `Sites` call above plus the three below. Core 0.9.0 dev builds may serve only v1, so fall back to `Sites::acquire` when it tests false. | `query_service("defiance.core", "sites", 2, sizeof(DefianceSitesV2))` |
| `function_of(rva)` | `Result<Function>` (`begin`, `end`, `entry`): the function containing `rva`, from the module's unwind data. | `DefianceSitesV2.function_of` |
| `calls(target, out)`, `calls(target, out, function)`, `calls_in(target, out, begin, end)`, `calls(target, out, capacity, begin, end)` | `Result<size_t>`: the rvas of direct calls to `target`, written into `out` up to its capacity. The count is the true total, so a larger count than the buffer means it was cut short. With no range it searches every executable section. `out` is a `size_t` array in the first three; the last takes a pointer (or `nullptr` with capacity 0, to count) or an array no shorter than `capacity`, and a pointer may leave out `end` or both bounds. An array followed by one or two bare numbers does not compile, since they could be a capacity or a range: name the range with `calls_in`. | `calls` |
| `first_call(pattern, begin, end)`, `first_call(function, pattern)` | `Result<Call>` (`rva`, `target`): the first direct call in the range whose bytes start with `pattern`. | `first_call` |
| `SitesV3::acquire(module)` | Core's sites v3 bound to one module, with every `SitesV2` call above plus `find_export`. Core 0.9.0 dev builds may serve only v1 or v2, so fall back when it tests false. | `query_service("defiance.core", "sites", 3, sizeof(DefianceSitesV3))` |
| `find_export(name)` | `Result<size_t>`: the rva the module exports `name` as. | `DefianceSitesV3.find_export` |
| `SitesV4::acquire(module)` | Core's sites v4 bound to one module, with every `SitesV3` call above plus the type checks below. Core 0.9.0 dev builds may serve only v1 to v3, so fall back when it tests false. | `query_service("defiance.core", "sites", 4, sizeof(DefianceSitesV4))` |
| `type_descriptor(class)`, `cast<T>(object, class)`, `is_a(object, class)` | `Result<size_t>`: the rva of `class`'s type descriptor in the bound module; `Result<T *>`: the `class` subobject of a live object, which needs no module; and whether that cast succeeds. | `DefianceSitesV4.type_descriptor`, `cast` |
| `msvc::String`, `msvc::SharedPtr<T>`, `msvc::RefCount` | The game's `std::string`, `std::shared_ptr` and `std::weak_ptr` layouts; `String::data()` reads a string in place and `assign_inline` fills one of at most 15 bytes. | *Sugar*: no host call, the MSVC STL layout. |
| `msvc::retain`, `release`, `release_weak`, `lock`, `is_alive` | The STL's `shared_ptr` copy and destructor, `weak_ptr` destructor and `weak_ptr::lock`, on the game's control block. | *Sugar*: no host call, the MSVC STL layout. |

Every `Sites`, `SitesV2`, `SitesV3` and `SitesV4` call returns `Status::Misuse` when its table is null, so a
plugin can acquire once and check each result. As with the C table, refuse a
site on anything but `Status::Ok`.

```cpp
#include "defiance.hpp"

DEFIANCE_SERVICE_HANDSHAKE()

int32_t init(const DefianceApi *api) {
    if (!defiance::compatible(api)) {
        return 1;
    }
    const auto sites = defiance::Sites::acquire("logic.dll");
    const auto site = sites.find("48895c2410574883ec20");
    if (!site) {
        defiance::log(api, DEFIANCE_LOG_ERROR, defiance::describe(site.status));
        return 1;
    }
    void *target = sites.address(api, site.value);
    // hook target through api->hook_exact ...
}
```

## Loader service: crash ranges v1

Provider: `defiance.loader` (`LOADER_PROVIDER`, C `DEFIANCE_LOADER_PROVIDER`).
Name: `crash-ranges`. Exact service version: `1`. Table: Rust `CrashRangesV1`,
C `DefianceCrashRangesV1`. The loader provides it, so any plugin may query it
during init without a manifest dependency; no plugin may register under
`defiance.loader`.

Use it for code the loader cannot see, such as a block a plugin allocates for
assembly: a fault in a mapped range is named `label+offset` in the crash
report's details, and faults there are captured first-chance
([crash-reporting.md](crash-reporting.md)). Hooks and plugin DLLs are mapped
already.

- `map(start, end, label) -> i32` maps `[start, end)`. The label is UTF-8,
  1–128 bytes, with no control characters, and is copied. A range with the same
  start replaces the earlier one. Returns 0, or 1 for an empty range or an
  invalid label.
- `unmap(start) -> i32` stops attributing faults to the range that starts at
  `start`. Returns 0, or 1 for a zero start.

Both may be called from any thread once the table is resolved. A mapping is
attribution, not proof of who caused a fault. Log text never maps a range.

## Loader service: near memory v1

Provider: `defiance.loader`. Name: `near-memory`. Exact service version: `1`.
Table: Rust `NearMemoryV1`, C `DefianceNearMemoryV1`. No manifest dependency
is needed.

Code that a module reaches with a rel32 must sit within 2GB of it. When the
game's DLLs are relocated low, the game's own allocations can fill that range
before a plugin asks. The loader therefore reserves 64K slots near
`logic.dll` and `game.dll` as each one loads. The startup log shows how many
it holds next to each module's base.

- `take(hint, size) -> usize` commits `size` bytes (1–0x10000) of executable,
  writable memory in the held slot nearest `hint` that a rel32 from `hint` can
  reach. It returns the slot's address, or 0 when `size` is out of range or no
  held slot reaches `hint`. On 0, search for free pages as before.
  `VirtualFree(address, 0, MEM_RELEASE)` releases the memory.

Callable from any thread. Each call uses up a whole slot, so allocate one block
and divide it up rather than calling once per small stub.

## Loader service: multiplayer v1

Provider: `defiance.loader`. Name: `multiplayer`. Exact service version: `1`.
Table: Rust `MultiplayerV1`, C `DefianceMultiplayerV1`. No manifest dependency
is needed.

The gameplay plugins change local simulation and send nothing over the network,
so an online game with one active would desync. Every active plugin whose
manifest does not declare `"multiplayer_safe": true` (legacy plugins included)
blocks multiplayer; Core refuses the game's online connection while any does.

The loader fails closed: a plugin that is not multiplayer-safe initializes after
Core, and only once Core has reported the guard installed. Without Core, or on a
build where Core cannot find the game's lobby connection or its result is not
the layout Core writes, such plugins are blocked (`the multiplayer guard is not
installed`). The loader's own shipped gameplay plugins cannot declare
themselves safe; a manifest that tries is rejected.

- `blockers(buffer, capacity) -> usize` copies the blocking plugins' IDs,
  comma-separated and NUL-terminated, when `capacity` exceeds their length, and
  returns that length: 0 when nothing blocks. Before startup has finished it
  reports a placeholder, never 0.
- `guard_installed()` is Core's report that the guard is in place. Other
  plugins must not call it.

This is accident prevention for honest players, not anticheat: everything runs
on the player's machine, and a modified install can remove any check.

Callable from any thread. The startup log states the outcome
(`multiplayer: allowed` or `multiplayer: blocked while active: ...`).

## Loader service: session v1

Provider: `defiance.loader`. Name: `session`. Table: Rust `SessionV1`, C
`DefianceSessionV1`. For Core: `tracking()` once it reports missions,
`mission(delta)` once a mission state's constructor (1) or destructor (-1) has
returned, and `before_mission()` just before one is constructed, when the
loader applies pending hot reloads; from then until `mission(1)` the state
counts as being built, so no reload runs during it. Other plugins have no use
for it.

## Loader service: mission events v1

Provider: `defiance.loader`. Name: `mission-events`. Table: Rust
`MissionEventsV1`, C `DefianceMissionEventsV1`. Plugins subscribe here instead
of hooking mission code themselves, since the loader allows one hook per
address.

`subscribe(mask, callback, context)` works only inside
`defiance_plugin_init`. It returns a nonzero ID, or 0 outside init or for an
empty mask. The mask combines:

- `MISSION_LOADED` (1): a mission was loaded (no mission was loaded before).
  Game thread.
- `MISSION_ENDED` (2): the last loaded mission's state was destroyed. Game
  thread.
- `MISSION_FRAME` (4): a mission frame is about to run. Render thread, before
  world2.dll's `SceneViewImpl` slot 3. Only while a mission is loaded.

The callback receives `(context, event, frame)`. For frames, `frame` points to
`MissionFrameV1 { scene, dt }`, which is valid only during the call; for other
events it is null. Subscriptions last until the plugin unloads, withdraws or
fails init. The loader drops them only after every callback in flight has
returned.

`frames()` returns 1 once Core feeds frame events and 0 otherwise. Without
Core's feed, frame subscriptions are never called. Core feeds frames through
`mission-feed` v1 (`MissionFeedV1`), which other plugins have no use for.

## Core service: squad-panel-refresh v1

Provider `defiance.core`, name `squad-panel-refresh`, exact version `1`;
Rust `SquadPanelRefreshV1`, C `DefianceSquadPanelRefreshV1`. Declare a direct
Core dependency with minimum version `0.8.0` and query during init with
`services::squad_panel_refresh()`. Core needs loader `0.10.0` for this service.
A missing table means the loader is too old or Core could not validate and
install the native panel hook. Refuse a feature that requires the callbacks
before installing its other hooks; an optional decorator may leave the native
UI untouched and log that it is unavailable. Base ABI 5 is unchanged.

Core owns one entry hook on the infantry squad info refresh.
Every call runs its original exactly once and preserves its return value,
then notifies observers on the calling UI thread. The callback receives
`(panel, context)`, for an infantry squad info panel.
The panel is borrowed only for the callback. An observer may decorate the
refreshed UI, but cannot suppress the original, change its arguments or
result, retain the panel pointer, or unwind across the C boundary.

`subscribe(callback, context)` works only during init. It returns a nonzero
token or 0 for a null callback, invalid ownership or unavailable provider.
The loader activates registrations after successful init and patch publication.
Callbacks run in
plugin plan order, then registration order within a plugin; reloading a
consumer preserves its place. A nested refresh still calls its original,
but observer delivery is suppressed while an observer dispatch is already
on that thread's stack. No registry lock is held while calling plugin code.

`unsubscribe(token)` retires a registration immediately. It returns 0 when
no callback remains in flight, 1 for an unknown token, or 2 while retirement
is still in flight. Retry after 2 before releasing callback state. A callback
may unsubscribe itself without deadlocking. Keep `context` valid until
quiescence; a null context is allowed.

The loader also retires contributions on failed init, patch-plan refusal,
withdrawal and unload. Retirement prevents a saved dispatch snapshot from
entering plugin code. The loader checks quiescence before stop/free, including
provider removal; a busy callback delays retirement rather than permitting
calls into an unloaded DLL. Removing one consumer leaves the others active.
Core's hook remains installed for its process lifetime, even with no observers.
This service adds no interceptor or arbitrary detour chaining.

```rust
unsafe extern "C" fn refreshed(panel: *mut core::ffi::c_void,
                              _context: *mut core::ffi::c_void) {
    // Decorate the borrowed, freshly updated infantry panel here.
    let _ = panel;
}
// Inside init, after declaring the Core dependency in the manifest:
let service = unsafe { defiance_plugin::services::squad_panel_refresh() }
    .ok_or("Core squad-panel-refresh v1 unavailable")?;
let token = unsafe { (service.subscribe)(Some(refreshed), core::ptr::null_mut()) };
if token == 0 { return Err("squad panel observer registration refused"); }
```

The vehicle refresh remains exclusive to squad management scrolling.
Core alone queries the loader's `squad-panel-feed` and `squad-panel-observers`
tables. The former publishes readiness and dispatches notifications; the
latter is forwarded as Core's public table so normal dependency tracking
orders provider and consumer retirement.

## Loader service: trace v1

Provider: `defiance.loader`. Name: `trace`. Exact service version: `1`. Table:
Rust `TraceV1`, C `DefianceTraceV1`. No manifest dependency is needed.

A diagnostic for development: it finds who calls an address in the running
game. Each hit at a traced address is logged to `defiance-loader.log` with the
argument registers and the call stack (see "Tracing callers in game" in
[development.md](development.md)), and execution resumes unchanged. It uses
hardware breakpoints, so it changes no code and works on addresses other
patches own. There are four, shared with `[trace] sites`.

- `trace(address, hits, label) -> i32` logs the next `hits` (1–1000) hits at
  `address`, which must be executable code, under `label` (the crash-ranges
  label rules). The site is then released. Returns 0; 1 for an invalid
  argument; 2 when all four sites are in use; 3 when the address is already
  traced; 4 when tracing could not start.
- `stop(address) -> i32` releases the site early. Returns 0, or 1 when the
  address is not traced.

Both may be called from any thread once the table is resolved. Tracing slows
every hit; keep it out of builds meant for play.

## Loader service: trace-capture v1

Provider: `defiance.loader`. Name: `trace-capture`. Exact service version: `1`.
Rust table: `TraceCaptureV1`; C table: `DefianceTraceCaptureV1`. The SDK
resolves it with `services::trace_capture()`.

This service captures register values, typed memory fields, and optional stack
frames at an execution breakpoint. The loader copies the plan and owns the
bounded event queue; the exception handler calls no plugin code. Stack frames
are not unwound: the event starts with the captured instruction pointer, then
the loader scans a bounded 512-byte window from the stack pointer for return
addresses inside loaded modules that follow a call instruction. These candidate
frames are marked in `scanned_frames`; the diagnostics plugin prints them with
a `?` prefix because they may be stale. The frame limit includes the instruction
pointer when present. Capture and queue capacity are bounded, and the four
hardware sites are shared with `trace` v1 and `[trace] sites`. A site keeps its
slot after reaching its hit limit until its handle is stopped or its session is
closed.

Call `open()` during plugin initialization to get a nonzero session capability.
Use `start(session, request, &handle)` on any thread to copy a plan into the
loader and create a generation handle. A request must have the exact current
`TraceRequestV1` size, zero reserved fields, an executable address, 1–1,000,000
hits, `every >= 1`, no more than 16 fields, and no more than 16 stack frames.
Hits count every encounter, including ones excluded by a filter or sampling.
The optional filter compares `(field & filter_mask)` to
`(filter_value & filter_mask)`; the field must be readable. Field types are
`u8`, `u16`, `u32`, `u64`, `f32`, and `f64`; floating-point values are returned
as raw bits. Registers use the order `rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi,
r8..r15, rip`. A field path has at most four signed offsets: intermediate
steps read pointers, and the last step reads the requested type. With no path,
the field contains the low bits selected by its type. Failed field reads clear
that field's bit in `valid_fields`.

`poll(handle, events, capacity, &stats)` copies up to `capacity` queued events
and returns the count. A zero capacity permits a null event pointer; the stats
pointer is optional. Stats report total encountered hits, captured events,
dropped events, and whether the hit limit is still active. Each site's queue
holds 128 events; check `dropped` when interpreting a capture. `stop(handle)`
discards remaining queued events and frees the handle's site. `close(session)`
stops all handles in that session. The loader also closes plugin sessions after
failed init or unload.

`start` returns 0 on success, 1 for an invalid request, 2 when all shared sites
are occupied, 3 for a duplicate address, 4 when tracing is unavailable, and 5
for a closed or unknown session. `poll` returns a negative value for an invalid
or closed handle. `stop` and `close` return 0 on success or 1 for an unknown or
closed handle/session. A completed handle does not identify or stop a later
capture that reuses its address.

## Loader service: original v1

Provider: `defiance.loader`. Name: `original`. Exact service version: `1`.
Table: Rust `OriginalV1`, C `DefianceOriginalV1`. No manifest dependency is
needed.

Memory as it was before any plugin hooked or patched it through the loader.
Check code you only call or read here, so your plugin works whether or not
another plugin starting before it has hooked that code. Check the live bytes
where you write: ownership refuses a write over another plugin's anyway.
`find_pattern` and `find_pattern_at` search the same view.

- `read(address, out, length) -> i32` copies `length` bytes at `address` into
  `out`, with the loader-owned writes they overlap undone. The range must lie
  in one readable region (one section of a module). Returns 0; 1 for a null
  argument or zero length; 2 when the range is not readable.

Callable from any thread. Writes a plugin makes without the loader are not
undone.

## Loader service: patch-owners v1

Provider: `defiance.loader`. Name: `patch-owners`. Exact service version: `1`.
Table: Rust `PatchOwnersV1`, C `DefiancePatchOwnersV1`. No manifest dependency
is needed.

Which plugin owns the hooks and byte patches over a range. Ask during `init`
before requesting an entry, to take a call-site hook or another fallback when
the entry is taken (see [Hook ownership and
coexistence](#hook-ownership-and-coexistence)), or after a refusal, to name the
owner in your own log.

- `owner_of(address, length, out, name, name_capacity) -> i32` finds the first
  loader-owned write overlapping `[address, address + length)`, published
  writes before staged ones. It fills `out` (`DefiancePatchOwnerV1`: `start`,
  `length`, `kind` as a `DEFIANCE_PATCH_KIND_*` value, `published` 1 for a live
  write and 0 for one staged in the startup plan, and `name_len`, the owner
  name's full length) and copies the owner's name into `name`, truncated to
  `name_capacity - 1` bytes and zero-terminated. `name` may be null when
  `name_capacity` is 0. Returns 0 when found; 1 when nothing overlaps; 2 for
  zero length, null `out`, or null `name` with a nonzero capacity.

Callable from any thread. The answer is a snapshot: the range may change hands
when a plugin unloads or a later plugin stages. The startup plan resolves
overlaps between staged plugins after every `init`, so an empty answer during
`init` does not promise the range; a plugin staged later that loses still
learns of it through `stop()`. Writes a plugin makes without the loader are
not reported.

Rust: `services::patch_owners()` resolves the table and
`services::patch_owner(address, length)` returns a `PatchOwner` with the name
as a `String`, or `None` when nothing overlaps.

## Game service: selection v1

Provider: `defiance.selection`. Name: `selection`. Exact service version: `1`.
Table: Rust `SelectionV1`, C `DefianceSelectionV1`.

`is_selected(selectable) -> u8` returns 0 or 1 using the supported build's
selectable facet virtual getter. Null returns 0. Otherwise the caller must
provide a **live selectable facet**, not an entity or squad pointer. Call only
on the game's owning thread; do not retain facets across destruction or level
transitions. The callback does not retain the pointer or change selection.

Selection registers the service only after its verified patches install.
Regroup is the production consumer: it resolves the table during init and uses
it during game input handling. Older selection DLLs may have the same package
version but no service; regroup explicitly refuses init if the table is absent.
Upgrade loader, selection, and regroup together.

## Game service: move preview v1

Provider: `defiance.cover-markers`. Name: `move-preview`. Exact service
version: `1`. Tables: Rust `MovePreviewV1` and `MovePreviewHandlerV1`, C
`DefianceMovePreviewV1` and `DefianceMovePreviewHandlerV1`.

One plugin can take over the move cursor's preview and order.
`set_handler(handler)` is init-only and copies the handler; it returns 0, 1 for
null, 2 when another plugin already set one. Both handler
calls run on the game thread with the infantry members the cursor would move
(soldier entities) and the cursor's ground point (`x, y, z`):

- `preview(context, cursor, members, count, points, capacity, assigned)`
  returns -1 to keep the stock formation preview. Otherwise it writes up to
  `capacity` points and returns the count: the first `*assigned` are the
  members' destinations, drawn as arrows; the rest are candidates, drawn as
  smaller markers. It runs while a move is dragged, with the drag's point,
  and while the move cursor hovers, with the mouse's ground point and the
  selection's infantry members; there it draws nothing on -1.
- `confirm(context, cursor, members, count)` runs when the cursor issues its
  order. Nonzero means the handler gave the orders and the stock move is
  skipped.

A plugin can, for example, arm its handler from a hotkey to preview and send
the selection to cover points.

## Game service: Core game access v1

Provider `defiance.core`, name `game-access`, exact version `1`; table
`GameAccessV1` / `DefianceGameAccessV1`. Core publishes it only after supported
build preparation. All calls require live objects on the owning game thread.
Null objects return an empty/error result; this is not arbitrary-pointer validation.

| Callback | Contract |
|---|---|
| `entity_from_facet(facet)` | Follows a facet's entity-holder link, returning the entity or null. Use only a facet type with this documented holder layout. |
| `selectable(entity)` | Returns the entity's selectable facet or null. |
| `copy_members(squad, out, capacity)` | Returns roster count, or `SIZE_MAX` if unavailable/malformed. Capacity zero queries the count. No writes if capacity is too small. A sufficient buffer receives borrowed entity pointers; it must not overlap game storage. Call again and verify the count when using a two-pass allocation. |
| `read_member(entity, expected_squad, out)` | For a soldier with a `SquadUnitSelectableFacet`, copies `MemberStateV1`, including selectable and parent pointers, selected/enabled bytes, and validated firing/posture pins. Returns 0 on success, 1 if unavailable or wrong parent. A null expected parent disables filtering. Disabled members are reported, not silently omitted. Output is cleared on failure when non-null. |
| `set_firing_pin(selectable, value, has_pin)` | Requires a soldier's `SquadUnitSelectableFacet`. With nonzero has_pin, stores value+1 using byte wrapping; first use initializes the firing/behaviour marker and clears uninitialized shared pin bytes. With zero has_pin, clears only an already-valid firing pin. Returns 0 on success, 1 for null. |
| `squad_firing(ai)` | Requires `SquadAiFacet`; reads its raw firing-mode byte, or 0 for null. Does not calculate the selected-soldier UI aggregate. |
| `set_squad_firing(ai, value)` | Requires `SquadAiFacet`; writes that squad byte. 0 success, 1 null. Does not clear soldier overrides. |

Snapshots copy values but do not extend object lifetimes. Embedded pointers can
become stale after a game operation or level transition. These helpers do not
use RTTI to validate the types above: a live pointer to a different kind of object
is not a valid argument. No callback retains objects or
transfers allocation ownership. `selected` is normalized to 0/1; `enabled` is
the raw byte; `raw_mark` is the underlying own-mark byte before enabled/parent
selection filtering. `pin_flags` bit 0 identifies a valid firing marker and bit 1 a
valid posture marker, including when the associated pin byte is zero. A firing pin encodes value+1;
posture pins use 1 standing / 3 prone. Preserve other values when inspecting
data, rather than assuming every byte is boolean. Reserved fields are zero.

Firing is the first consumer of this service. Its setter/query take snapshots,
so virtual getters must remain read-only and stable for the duration of a call.
Public mutations must be coordinated by consumers; the registry does not resolve
conflicting gameplay policies.

## Game service: Core relation v1

Provider `defiance.core`, name `relation`, exact version `1`; table
`RelationV1` / `DefianceRelationV1`. Core publishes it only when the loaded
`logic.dll`'s `LogicUtilsImpl` holds the five native relation queries it
reproduces, each once and in consecutive slots; otherwise Core logs a warning
and the other Core services stay up. Calls require a live entity on the owning
game thread; a null entity, or one without a control or owner, answers no.

| Callback | Contract |
|---|---|
| `owned(entity)` | 1 when the entity's owner is the player, else 0. |
| `relation(entity)` | The owner's relation to the player: `RELATION_ALLY` (1), `RELATION_ENEMY` (2), `RELATION_NEUTRAL` (3) or `RELATION_ABANDONED` (4), asked in that order as the game's unit label asks them, the first true answer winning; `RELATION_NONE` (0) when none holds or the owner is missing. It does not answer for the player's own units: ask `owned` first. |

Unit inspection is the first consumer.

## Game service: Core facets v1

Provider `defiance.core`, name `facets`, exact version `1`; table `FacetsV1` /
`DefianceFacetsV1`. Each query returns one typed facet of an entity, or null
when the entity is null, the facet is missing or the live facet is of another
type, so consumers neither read the facet record's offsets nor compare
vtables themselves. Core publishes it only when the loaded `logic.dll` holds
the native accessor each query reproduces; otherwise Core logs a warning and
the other Core services stay up. Calls require a live entity on the owning
game thread.

| Callback | Contract |
|---|---|
| `squad_ai(entity)` | The entity's `SquadAiFacet`, as the game's own squad-AI accessor answers it: the AI facet when its type is `SquadAiFacet`, else null (a vehicle's plain AI facet, a soldier). |

Regroup is the first consumer.

### Version 2

Name `facets`, exact version `2`; table `FacetsV2` / `DefianceFacetsV2`:
version 1's `squad_ai`, then `human_ai`. Core publishes it next to version 1
when the loaded `logic.dll` also holds the human-AI accessor; when only that
accessor is missing, Core logs a warning and still publishes version 1.

| Callback | Contract |
|---|---|
| `squad_ai(entity)` | As in version 1. |
| `human_ai(entity)` | The entity's `HumanAiFacet`, as the game's own human-AI accessor answers it: the AI facet when its type is `HumanAiFacet` or derives from it, else null (a squad, a vehicle). |

Regroup uses version 2.

## Game service: Core selection snapshot v1

Provider `defiance.core`, name `selection-snapshot`, exact version `1`; table
`SelectionSnapshotV1` / `DefianceSelectionSnapshotV1`. It copies the player's
selection as the game's own selection gatherer walks it, so consumers neither
look up the selection manager nor read its vector. Core publishes it only when
the loaded `logic.dll` holds that gatherer with the gates below; otherwise Core
logs a warning and the other Core services stay up. Calls require a null or
live player context (the object whose vtable +0x40 answers the player's team,
such as a command menu's context) on the owning game thread.

| Callback | Contract |
|---|---|
| `copy_selected(player, out, capacity)` | The entities whose selectable facet reports them selected, in the game's selection order. |
| `copy_command_targets(player, out, capacity)` | Of those, the ones the game would order: the facet record's control facet allows it, or, without one, the entity answers its command flag. This is exactly the native gatherer's list. |

Both return the count, or `SIZE_MAX` when unavailable: a null player, team or
manager, or a malformed entity vector. Capacity zero queries the count. No
writes if capacity is too small. A sufficient buffer receives borrowed entity
pointers; it must not overlap game storage. Each call copies the vector once
before filtering, so one result is consistent; call again and verify the count
when using a two-pass allocation. Soldiers and squads both appear as the game
holds them: collapsing soldiers into their squad, and any per-feature filter,
stay with the consumer.

The expanded ammo menu is the first consumer.

## Game service: Core game symbols v1

Provider `defiance.core`, name `game-symbols`, exact version `1`; table
`GameSymbolsV1` / `DefianceGameSymbolsV1`. Requires Core 0.6.0. It resolves a
game function by catalog name, so plugins share one signature per function
and a Core update fixes every consumer. Core resolves each name against the
module's original image at init, so another feature's hook on the entry does
not hide it, and logs a warning for each name it cannot resolve. A name the
module exports is found by its export first and by signature only in a build
that does not export it.

The service only answers addresses. It installs nothing and owns nothing: a
plugin that hooks or patches a symbol still goes through the loader's exclusive
hooks and declares the write in its expected-write contract, so conflicts,
refusals and ownership work as for any other site. `Api::rtti_method` is
unchanged.

`resolve(name, abi, use_, out)` is thread-safe. It fills `GameSymbolV1` and
returns `SYMBOL_OK`, or returns a status and leaves `out` untouched:

| Status | Meaning |
|---|---|
| `SYMBOL_UNKNOWN_NAME` | The catalog has no such name. |
| `SYMBOL_UNAVAILABLE` | Neither the export nor the signature is in this build, or the expected bytes are not where they point. |
| `SYMBOL_AMBIGUOUS` | The signature matches more than one place. |
| `SYMBOL_ABI_MISMATCH` | `abi` is not the version the catalog publishes for the name. |
| `SYMBOL_MISUSE` | The name does not allow `use_`, such as an entry hook of a function only meant to be called. |
| `SYMBOL_INVALID` | A null or non-UTF-8 name, a null `out`, or an unknown use. |

Uses: `SYMBOL_USE_ADDRESS` (read the address and bytes; always allowed),
`SYMBOL_USE_CALL`, `SYMBOL_USE_ENTRY_HOOK` (hook the entry over `span`, a
prefix of `expected`) and `SYMBOL_USE_CALL_SITE` (no current name allows it).

`flags` carries `SYMBOL_KNOWN_BUILD` only when the module is a build Core
knows. Under `allow_unknown_build` Core still answers a name whose signature
and bytes match, with the flag clear and `build` null: a signature match on an
unknown build is not proof of the ABI, so a consumer that calls or hooks the
symbol decides for itself whether to proceed.

[Game symbols](game-symbols.md) lists the supported names, generated from
Core's catalog: each name's module, ABI, uses, span, prototype and stability
tier. Stable names keep their ABI across Core releases; experimental ones may
change, so check the status and degrade.

The expanded ammo menu, vehicle special fire and ability groups are the
first consumers.

## Game service: Core sites v1 to v4

Provider `defiance.core`, name `sites`, versions `1` to `4`; tables
`SitesV1` / `DefianceSitesV1`, `SitesV2` / `DefianceSitesV2`, `SitesV3` /
`DefianceSitesV3` and `SitesV4` / `DefianceSitesV4`, declared in
`include/defiance_sites.h`. Requires Core 0.9.0; Core 0.9.0 dev builds may
serve only the earlier versions, so a plugin that needs version 2, 3 or 4
queries it and refuses or falls back when it is absent. It is the resolver
Rust plugins get from the `defiance-sites` crate, for any language: find a
site by byte signature, follow a call, branch or RIP-relative operand, check
expected bytes, look up a class's primary vtable by RTTI name, and check the
class of a live object. Use it for sites the [game symbols](#game-service-core-game-symbols-v1)
catalog does not name.

Every function takes a loaded module's name (`"game.dll"`,
case-insensitive) and works in rvas; add `Api::module_base` for an address.
It reads the module's stock code, so another feature's hook does not hide a
signature, and it is thread-safe. Query it during init; the table stays valid
for the process.

| Function | Answers |
|---|---|
| `find(module, alternatives, count, out_rva, out_index)` | The one rva the signature alternatives find (`pattern` hex with `??` wildcards, plus the site's `offset` into a match), and which alternative found it. |
| `call_target(module, rva, out)` | The target of the `e8 rel32` call at `rva`. |
| `branch_target(module, rva, out)` | The target of the `e8` or `e9 rel32` at `rva`. |
| `rip_target(module, field, next, out)` | What a RIP-relative operand points at, given its displacement's rva and the next instruction's rva. |
| `expect(module, rva, bytes, len)` | Whether the code at `rva` starts with `bytes`. |
| `primary_vtable(module, class, out_rva, out_count)` | The first method pointer's rva and the method count of the class's primary vtable; `class` is mangled, as `.?AVWidget@@`. |
| `vtable_method(module, class, slot, out)` | The method rva in a slot of that vtable. |
| `read(module, rva, out, len)` | `len` stock bytes at `rva`. |

Version 2 holds version 1's eight functions, in the same order with the same
meaning, and adds three. A range is `[begin, end)` in rvas; `0, 0` means every
executable section, and `begin > end` or `end` past the module is
`SYMBOL_INVALID`.

| Function (v2) | Answers |
|---|---|
| `function_of(module, rva, out_begin, out_end, out_entry)` | The function around `rva`, from the unwind table (`.pdata`): the entry covering `rva` as `[begin, end)`, and the function's entry point. A function the compiler split has chained entries; `entry` follows the chain back to the part whose prologue runs first, so hook `entry` and walk `[begin, end)`. `out_entry` may be null. `SYMBOL_UNAVAILABLE` when no entry covers `rva` (a leaf function, or not code). |
| `calls(module, target, begin, end, out_rvas, capacity, out_count)` | Every direct `e8` call to `target` starting in the range, ascending. It writes the first `capacity` rvas and always the true count, which may exceed `capacity`: call with `capacity` 0 (and a null `out_rvas`) for the count, then again with a buffer that size. `SYMBOL_OK` with a count of 0 when there are none. |
| `first_call(module, begin, end, pattern, out_call, out_target)` | The first direct call in the range whose target's code starts with `pattern`: the call's rva and its target's. |

`calls` and `first_call` scan bytes rather than disassemble, so an `e8` inside
another instruction can match; check a hit (with `expect`, or by its
function) before writing there.

Version 3 holds version 2's eleven functions, in the same order with the
same meaning, and adds one.

| Function (v3) | Answers |
|---|---|
| `find_export(module, name, out_rva)` | The rva the module exports `name` as, from its export table: the exact name `GetProcAddress` takes, decorated for a C++ symbol (`??0Class@@QEAA@XZ`). An export survives any game build that keeps it, so it needs no signature. `SYMBOL_UNAVAILABLE` when the module does not export `name` or forwards it to another module. |

Version 4 holds version 3's twelve functions, in the same order with the
same meaning, and adds two type checks.

| Function (v4) | Answers |
|---|---|
| `type_descriptor(module, class, out_rva)` | The rva of the type descriptor (the `type_info`) the module's RTTI names exactly `class` by, mangled as `.?AVWidget@@`. `SYMBOL_AMBIGUOUS` when the module holds more than one. |
| `cast(object, class, out_object)` | The address of the `class` subobject of the live object at `object`, as `dynamic_cast` finds it: from the complete object locator before the object's vtable, through the class hierarchy's base list, following virtual bases. It names no module and works in addresses, not rvas. `SYMBOL_UNAVAILABLE` when the object is not a `class` or has no readable RTTI, `SYMBOL_AMBIGUOUS` when `class` is more than one of its bases, `SYMBOL_INVALID` for a null argument. |

`cast` is Core's own walk of the MSVC x64 RTTI rather than a call to
vcruntime's `__RTDynamicCast`, for four reasons. It checks every read is
readable memory first, so a dangling or non-polymorphic pointer returns a
status where `__RTDynamicCast` faults. It compares classes by mangled name,
so a plugin names the class as text and needs no `type_info` from the
game's module, and a class two modules both define matches in either. It
reports an ambiguous base as `SYMBOL_AMBIGUOUS` rather than a null that
reads like "not a". And it needs no C runtime, so a plugin in any language
can call it. It does no access check, so a private base still matches. A
check is not a lock: an object freed after `cast` returns still faults when
it is read, so cast only objects the game keeps alive for the call.

Each returns `SYMBOL_OK` and fills its outputs, or a status and leaves them
untouched: `SYMBOL_UNKNOWN_NAME` when the module is not loaded,
`SYMBOL_UNAVAILABLE` when nothing matches, `SYMBOL_AMBIGUOUS` when more than
one place does, `SYMBOL_INVALID` for a null pointer, a pattern that does not
parse or an rva outside the module. A plugin refuses the site on anything but
`SYMBOL_OK`.

Like game symbols, the service only answers addresses: hook and patch through
the loader and declare the writes in the expected-write contract.

## Core services: patch v1 and build v1, v2

Provider `defiance.core`; names `patch` (version `1`) and `build` (versions
`1` and `2`); tables `PatchV1` / `DefiancePatchV1`, `BuildV1` /
`DefianceBuildV1` and `BuildV2` / `DefianceBuildV2`. Declare a
dependency on Core and query both during init. They install *patch units*:
assembly assembled with `tools/units.py`, one unit per module a plugin patches,
resolved per game build by `tools/variant.py` into
`tools/variants/<build>/units/<plugin>-<module>.{bin,json}`.

- `build.name()` names the build whose units apply: `reference` (the build the
  units are written for, or one Core finds them in by signature) or a layout
  variant. Pick the units resolved for that build. It is null when Core
  installs no build-specific units: `allow_unknown_build` is on (the default) and no
  supported build's sites all match the game. `prepare` then refuses every
  plugin's units and logs which; Core's other services stay available, so
  a plugin should treat a refused `prepare` as its patched features being
  off, not as Core being absent.
- `build.unit_build(unit)` (v2) names the build whose units apply to the
  plugin owning the unit named `unit`: Core's build, except on a pair
  `allow_unknown_build` let through where a plugin's sites do not all match
  Core's build but do match another supported build's, and that build's units
  for the plugin are the same code (same blobs, descriptors alike but for
  where their sites are). Pass the name of any one of the plugin's units. It
  is null exactly when `name()` is; `name` in v2 is v1's. Prefer v2 and fall
  back to v1's `name()` when Core predates it.
- `patch.prepare(api, units, count)` checks the units against this build
  (finding their sites by signature where the build calls for it) and links
  each near its module. It writes nothing to the game and returns a handle for
  the process's life, or null (the reason is logged). A unit already linked
  from the same content is reused, so a reloaded plugin gets the same copy.
- `patch.cell(prepared, name)` is the address of a unit's named cell, for the
  plugin to fill before its hooks read it; 0 when no unit has one.
- `patch.install(api, prepared, replacements, count, call_detour)` checks every
  site, then stages them under the calling plugin's ownership: 0 when accepted,
  or nonzero. A managed plugin must propagate failure from `init` so the loader
  discards requests already staged by that plugin.
  `replacements` replace functions the units list as `natives` outright in
  Rust; a non-null `call_detour` takes the units' one call write.
- `patch.contract(api, prepared)` returns the writes accepted by `install`,
  using Core's relocated sites and original bytes. The Feature SDK uses this
  when the loader checks a managed plugin's declared patch contract after init.

Call `prepare`, `cell` and `install` during your own init: the host charges the
writes to the plugin initializing. The Feature SDK calls `contract` after
successful init. Managed writes stay invisible until their group commits; the
host restores them when the plugin is unloaded. The linked code is never freed,
since game code may still be returning through it.
In Rust, `defiance_feature_sdk::units::install` does all of this for units
embedded with `defiance_build_support::embed_units`.

## Internal interfaces

`defiance_feature_sdk` is the built-in plugins' helper crate, not a stable
author API. Patch unit addresses and private Core state are not public
contracts. Loader `test_host` helpers are test infrastructure,
not exports on which a game plugin should depend.

There is currently no public global-variable store, game-thread scheduler,
general event bus (only the documented typed callbacks), hotkey manager, hot reload, or
automatic game-object lifetime tracking.

Crash and panic reporting is documented in [crash-reporting.md](crash-reporting.md).

## Core ammo-menu service v1

Provider defiance.core; name ammo-menu; version 1. Declare a direct dependency
on Core and query during init with services::ammo_menu() (Rust) or
DefianceAmmoMenuV1 (C). A missing table means the installed Core is too old;
consumers must refuse before installing hooks. This adds a service, not a change
to the ABI 5 base Api layout.

The immutable table contains two C callbacks:

- uint32_t capacity(void): thread-safe installed slot count. Initially 9.
  Consumers should call at operation time, after startup, rather than snapshotting
  in init; the optional layout provider may initialize later.
- int32_t publish(uint32_t slots): exclusively for the menu-layout provider.
  Accepts multiples of three from 9 through 126. Returns 0 once, 1 for invalid
  counts, 2 for a second publication (including a second publication of 9).

Core owns the atomic state; linking the SDK into multiple DLLs does not duplicate
it. The writer must validate and install every layout patch before publication.
Publication must be the last fallible operation in init, and successful
publication MUST be followed by successful init. Failed publication must roll
back owned patches. There is deliberately no reset or hot unload: menu object
layouts and the published capacity remain valid for the process lifetime.
This is a trusted native plugin contract, not an authorization boundary.

The expanded-menu plugin implements the writer contract; regroup is a reader.
Neither reads the other's config file. Disabled/missing/failed expansion leaves
the stock capacity. Configuring columns alone does not publish a capability.
