# Changelog: defiance-api and the plugin SDK

The plugin SDK's version is this crate's version. Each entry names the plugin
ABI it targets. [Compatibility](../../docs/compatibility.md) says what each
kind of version change promises.

## 0.2.0 (ABI 5)

- `defiance.hpp`: `SitesV2::calls` no longer binds an array followed by bare
  numbers to the pointer overload, where `calls(target, array, begin, end)`
  compiled as capacity `begin` and searched `[end, 0)`. That form and
  `calls(target, array, n)` now fail to compile, naming the fix; the new
  `calls_in(target, array, begin, end)` takes an array and a range.
  `calls(target, array, capacity, begin, end)` still compiles and returns
  `Status::Misuse` when `capacity` exceeds the array. Pointer and `nullptr`
  callers are unchanged; a `const size_t *` buffer, never valid, is still
  refused. Source-breaking only for array callers whose meaning was ambiguous.
- A startup feature line: `defiance_plugin::startup` (`Features`, `Feature`)
  and `defiance::Features<N>` in `defiance.hpp` log one
  "label: active: ...; off: ...; refused: ... (reason)" line from the
  outcomes a plugin records. Adds nothing to the ABI.
- `include/defiance.hpp`: header-only C++17 helpers over `defiance.h` and
  `defiance_sites.h`. `defiance::compatible` and `defiance::log`; the service
  handshake (`DEFIANCE_SERVICE_HANDSHAKE`, `defiance::services`) and a scoped
  `defiance::Service<T>` handle; `defiance::Sites`, typed calls over Core's
  `sites` v1 returning `defiance::Result<T>`, and `defiance::SitesV2`, which
  adds `function_of`, `calls` and `first_call` over v2, and `defiance::SitesV3`,
  which adds `find_export` over v3, and `defiance::SitesV4`, which adds
  `type_descriptor`, `cast<T>` and `is_a` over v4; `defiance::resolve_slot`,
  `defiance::SlotRedirect` and `defiance::first_modified` resolve a vtable
  slot by RTTI class and index, check its stock target, write a detour and
  give its contract entry. No exceptions or RTTI needed.
  The SDK zip and `defiance-plugin-host new --lang cpp` ship it, and the C++
  template and vehicle braking example use it. Adds nothing to the ABI.
- The loader's `patch-owners` service v1 (`PatchOwnersV1`, `PatchOwnerV1`;
  C `DefiancePatchOwnersV1`, `DefiancePatchOwnerV1`) names the plugin that owns
  a hook or byte patch over a range, live or staged, so a plugin can fall back
  or log the owner instead of reading the loader log. `defiance-plugin` adds
  `services::patch_owners()` and `services::patch_owner`. Needs a loader that
  serves it; older loaders return no table.
- The game's `std::string`, `std::shared_ptr` and `std::weak_ptr`:
  `defiance_plugin::msvc` (`MsvcString`, `SharedPtr`, `RefCount`, `retain`,
  `release`, `release_weak`, `lock`, `is_alive`) and `defiance::msvc` in
  `include/defiance.hpp` give their MSVC x64 layouts and the reference counting
  the STL does, so plugins no longer hand-roll them. They call nothing in the
  host and add nothing to the ABI.
- The Rust SDK is a crate of its own, `defiance-plugin`, at the SDK's
  version. It depends only on `defiance-api` and `defiance-sites`, re-exports
  both, and holds typed configuration, `contract`, `services` (including
  `sites()` to `sites_v4()`), `class` (checked casts of live objects over
  sites v4) and `crash`. Each function is listed beside its C equivalent in
  the API reference; the few without one are documented as sugar.
- The optional crash-report export is part of the ABI for every language:
  `CRASH_ENTRY` and `CrashReportFnV1` here, `DefianceCrashReportFnV1` and the
  `defiance_plugin_crash_v1` declaration in `defiance.h`.
- Core's `sites` service v1 (`SitesV1`, `SiteAlternativeV1`) finds sites by
  byte signature and RTTI for C, C++ and Rust alike: signature alternatives,
  call, branch and RIP-relative targets, expected bytes, primary vtables and
  stock reads. C and C++ declare it in the new `include/defiance_sites.h`.
  Requires Core 0.9.0.
- Core's `sites` service v2 (`SitesV2`, `DefianceSitesV2`) adds function and
  call lookups after v1's functions: `function_of` (a function's bounds and
  entry from the unwind table, following chained entries), `calls` (every
  direct call to a target, with the true count when the buffer is short) and
  `first_call` (the first call in a range whose target matches a signature).
  v1 is unchanged and still served. Requires Core 0.9.0.
- Core's `sites` service v3 (`SitesV3`, `DefianceSitesV3`) adds
  `find_export` after v2's functions: the rva a module exports a name as, by
  its exact (decorated) name, which needs no signature and survives any game
  build that keeps the export. v1 and v2 are unchanged and still served.
  `defiance-sites` gains `Image::export` for Rust. Requires Core 0.9.0.
- Core's `sites` service v4 (`SitesV4`, `DefianceSitesV4`) adds type checks
  on live objects after v3's functions: `type_descriptor` (the rva of a
  class's RTTI type descriptor in a module) and `cast` (a live object's
  subobject of a class named by its mangled name, as `dynamic_cast` finds
  it). `cast` is Core's own RTTI walk, not vcruntime's `__RTDynamicCast`: it
  checks each read, so a bad pointer returns a status instead of faulting,
  and it reports an ambiguous base. v1 to v3 are unchanged and still served.
  `defiance-sites` gains `Image::type_descriptors`, `rtti::type_descriptors`
  and `rtti::cast` for Rust. Requires Core 0.9.0.
- The plugin SDK ships as a release asset, `defiance-plugin-sdk-<version>.zip`:
  `include/defiance.h`, the manifest JSON Schema, the author docs and the
  vehicle braking examples, set up to build outside the loader's repository.
- Manifests have a JSON Schema, `schema/plugin.schema.json`. Point a
  manifest's `"$schema"` at it for editor completion and validation.
- `int` and `number` settings take optional `min` and `max` bounds. The loader
  refuses a manifest whose default lies outside them, and clamps nothing: a
  config value outside them is reported and the default is used.

## 0.1.1 (ABI 5)

The first versioned release of the crate and header.
