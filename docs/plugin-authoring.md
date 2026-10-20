# Writing a Defiance plugin

You do not need the loader's repository to write a plugin. Each release ships
`defiance-plugin-sdk-<version>.zip` beside the player downloads. It holds the
C/C++ headers (`include/defiance.h`, `include/defiance_sites.h` for finding
patch sites, and `include/defiance.hpp`, header-only C++17 helpers over both;
see [C++ helpers](plugin-api.md#c-helpers)), the manifest JSON Schema, these docs
and the paired [Rust and C++ vehicle braking examples](../examples/vehicle-braking/README.md),
set up to build on their own. Rust plugins depend on `defiance-plugin` at the
SDK's version; the crates are not on crates.io yet, so see
[Rust crates](#rust-crates) first. Both languages target Windows x64.

## Rust crates

`defiance-api`, `defiance-sites` and `defiance-plugin` are not yet published
to crates.io. Rust projects, the generated one included, name them as
crates.io dependencies so they need no change once they are; until then, add
a `.cargo/config.toml` beside the project's `Cargo.toml` that takes them from
the public repository instead:

```toml
[patch.crates-io]
defiance-api = { git = "https://github.com/DefianceLoader/DefianceLoader", tag = "v1.9.0" }
defiance-sites = { git = "https://github.com/DefianceLoader/DefianceLoader", tag = "v1.9.0" }
defiance-plugin = { git = "https://github.com/DefianceLoader/DefianceLoader", tag = "v1.9.0" }
```

Use the tag of the release whose SDK zip you unpacked. With a clone of the
repository, `path = "<clone>/crates/api"` (and `crates/sites`,
`crates/plugin`) works the same way. C and C++ plugins need none of this.

Start with `bin\defiance-plugin-host.exe new` ([Create and build](#create-and-build)):
it writes a project that builds, checks, packages and releases as written.
Then read the vehicle braking examples beside it. They use the same layout
and show a complete mod: configuration, finding a game function by RTTI and
signature with per-site refusal, a managed hook, and how the field offsets
were identified and validated.

This guide covers the wider plugin rules. The
[service examples](../examples/services/README.md) are further reading for
plugins that share data or depend on one another; they build inside the
loader's repository. The [minimal ABI reference](../plugins/example/README.md)
shows just the entry point.

The [public API reference](plugin-api.md) lists supported functions and their
constraints, and [compatibility](compatibility.md) says what stays stable
across loader releases and game updates. Rust definitions live in
`defiance-api`; C/C++ definitions are in `defiance.h`.

Rust plugins can also depend on `defiance-plugin`, the Rust SDK, at the same
version. It re-exports `defiance-api` and `defiance-sites` and adds typed
configuration, patch-contract building, panic reporting and typed service
lookups. Each of those is a convenience over a C call, listed with its C
equivalent in [Rust SDK functions](plugin-api.md#rust-sdk-functions); a plugin
that uses only `defiance-api` reaches the same host. The steps below use the
SDK's macros; without it, write the same exports by hand as the C header
declares them.

## Create and build

1. Unpack the SDK and let its checker write a project:

   ```bat
   bin\defiance-plugin-host.exe new my-plugin --lang rust --id yourname.my-plugin
   ```

   `--lang cpp` writes a C++ project instead (CMake, with a `build.cmd`
   fallback; both link the static runtime). The name is lowercase kebab case;
   the DLL is `my_plugin.dll` and the config group is `my-plugin`. The project
   builds, packages (`package.ps1` writes a zip players extract into the game
   folder) and releases (a GitHub workflow) as written; its `README.md` lists
   the commands. Choose an ID namespaced by author before you publish. The
   Rust project pins `defiance-plugin` to the SDK version; the C++ project
   carries that SDK's headers in `include/`. Keep `crate-type = ["cdylib"]`
   and the independent `[workspace]` if you restructure a Rust project.
   Shared contract crates contain types, not shared storage.
2. Export `defiance_plugin()` returning a permanent `Plugin`. Keep the exported
   ID, version, DLL filename, and manifest in agreement. Validate the incoming
   API version and `reserved == 0` before using it. Return zero from `init` only
   when all required setup succeeded.
3. Include a sidecar named exactly like the DLL with `.dll` replaced by
   `.plugin.json`. Follow the example manifests, and keep their `"$schema"`
   line so an editor completes and checks the fields. Declare settings,
   dependencies, and conflicts there; `int` and `number` settings take
   optional `min` and `max` bounds. `group` selects a config file, not a dependency.
   Add `"multiplayer_safe": true` only if the plugin changes nothing another
   player's game would need to match (display only). Without it, an active
   plugin blocks multiplayer: the loader's `multiplayer` service lists it, and
   the game refuses to connect online while it is active. Such a plugin also
   starts only after Core has installed that guard, so it cannot run in an
   install without Core.
   Add `"hot_reload": false` if the plugin can only be loaded at startup.
   Otherwise the development hot reload may unload it while the game runs: its
   `stop` must end its own threads, and it must leave no pointer to its code
   outside the hooks and services the loader tracks. Its service functions
   must keep working after `stop`: a consumer that can only load at startup
   keeps calling the old copy, which stays loaded for it. State it left in game
   objects stays for the next copy.
4. Build: `cargo build --release` for Rust, or the CMake commands in the C++
   project's README (or its `build.cmd`). Compile DLLs for x64. Check the
   result against your game without starting it ([Test offline](#test-offline)).
   The vehicle braking walkthrough is a complete plugin in both languages
   that patches real game code; `bin\defiance-sig.exe` writes and checks
   the byte signatures such a plugin resolves its sites with.

`init` runs on the loader's startup thread after game modules are present. It
is appropriate for resolving addresses, reading configuration, registering
services, and requesting hooks and byte patches. A plugin with a manifest has
its requests staged: they go live together with the other plugins' when the
startup group commits (or, for a hot add or reload, right after its own
`init`). Inside `init`, a function it hooked still runs the original code and
bytes it patched still read as before. Declare the writes `init` should make
in an [expected-write contract](plugin-api.md#optional-expected-write-contract-v1)
so a missing or extra request refuses the plugin. `init` is **not** a
game-thread callback. Game-object operations must run in a verified game-thread
hook with live object pointers.

## Add to an installation

Close the game. Copy the DLL **and its sidecar manifest** to
`<game>/DefianceLoader/plugins`, beside the other plugins, not into `bin/plugins`.
The proxy stays at `<game>/bin/dxgi.dll` beside `trm.exe`.

On startup, managed settings are materialized in
`DefianceLoader/config/settings.ini`, under the plugin's ID. Existing user values
are preserved. Read them through `config_get` or the typed SDK functions; do
not add another INI parser. Configuration changes take effect at the next
restart, or sooner with `live_toggle` ([features](features.md)), which loads the
plugin again with the new values; a plugin with `"hot_reload": false` always
waits for a restart.

Check the loader log for your plugin's active/blocked/failed state. Missing,
disabled, incompatible, or failed dependencies block consumers; they are never
silently enabled. `defiance-config --game <game>/bin --report` prints every
resolved setting and where it came from; `--game` takes the directory holding
`trm.exe` (the game folder above it also works). `defiance-config --help` lists
the other options. Do not overwrite users' INI files in an upgrade.

## Dev loop

While you work on a plugin, let the loader read it straight from your build
output and reload it when you rebuild, instead of copying it into the game.

1. **Check it offline first.** Before launching the game, run
   [`defiance-plugin-host`](#test-offline) on the fresh build:

   ```text
   defiance-plugin-host --game-dir <game> target/release/my_plugin.dll
   ```

   It reports every pattern site and patch write against your own game files
   in seconds. Fix anything refused or ambiguous before you start the game.

2. **Put the sidecar beside the DLL.** The loader pairs a DLL with the
   `<dll name>.plugin.json` in the same folder, so copy the manifest into the
   build output once (or from a build script). Without it the DLL is loaded as
   an unmanaged legacy plugin.

3. **Point the loader at the build output.** With the game closed, edit
   `<game>/DefianceLoader/config/settings.ini`:

   ```ini
   [loader]
   hot_reload = true
   extra_plugin_dirs = D:/dev/my-plugin/target/release
   ```

   `extra_plugin_dirs` takes absolute folders, separated by `|`. Write the
   path unquoted (forward or back slashes both work); in a quoted value a
   backslash escapes the next character. A `#` or `;` in an unquoted value
   starts a comment. The folders are scanned after the plugins folder, in the
   order listed, with the same manifest and ABI checks. If a plugin ID is
   found in two folders, the first copy loads and the log names both; remove
   the copy in `DefianceLoader/plugins` while you develop. Changing the list
   needs a restart.

4. **Check what the loader sees.** `defiance-config --game <game>/bin --report`
   prints the folders (`plugins+` lines for the extra ones) and every resolved
   setting, including your plugin's. After launching, the loader log at
   `<game>/DefianceLoader/logs/defiance-loader.log` lists the folders on its
   `plugins from` line, then your plugin's active, blocked or failed state.
   A refused folder entry or duplicate ID is a warning there.

5. **Rebuild while the game runs.** A reloadable plugin is loaded from a copy
   in `DefianceLoader/cache/plugins`, so the build can overwrite its DLL. The
   log says `hot reload: <id> ...`, then `hot reload: <id> loaded again` at
   the main menu, or as a mission starts or a save loads. A plugin that sets
   `"hot_reload": false`, or whose settings schema changed, needs a restart.

Set `hot_reload` back to `false` and empty `extra_plugin_dirs` before playing
normally.

## Share functionality with another plugin

1. Define an immutable `#[repr(C)]` function table in a small contract crate,
   with a matching C declaration. Document a provider ID, service name, exact
   service version, parameter types, ownership, threading, and lifetime rules.
2. Export the optional handshake with
   `defiance_plugin::service_handshake!();`. The loader supplies the
   process-lifetime service API before `init`; the original ABI-5 `Api` is unchanged.
3. During provider `init`, use `services::register(c"name", 1, &STATIC_TABLE)`.
   The loader assigns the current plugin's identity; providers cannot publish
   under a different plugin ID. Registration becomes visible only after init
   returns success. Failure discards every registration from that attempt.
4. The consumer declares the provider in `depends`, then calls
   `services::query::<Table>(c"provider.id", c"name", 1)` during its own init.
   Fail initialization if a required service is missing. Cache the returned table
   for later calls on the threads allowed by that service.

Lookup requires both an active provider and a declared dependency. It does not
initialize a provider, add dependencies, or choose a different version. An
optional service still needs a declared dependency in this initial design;
optional dependency discovery is not implemented.

Plugin version ranges and service versions have different jobs: manifest
versions order/check packages; the service version identifies a table's ABI.
Bump the service version for incompatible layouts or semantics. Multiple
versions may coexist. A minimum table size check catches truncation, not a
wrong type or incompatible semantics.

Store shared state in the provider DLL. For example, the tutorial counter uses
an atomic global internally and exposes get/increment operations. Putting a
global in a Rust crate linked separately into two DLLs creates separate state.
Do not expose a writable global map or pass Rust `String`, `Vec`, references
with undocumented lifetimes, or allocator ownership across the DLL boundary.

## Failure, stopping, and compatibility

Development hot reload and live removal are described in
[development.md](development.md#hot-reload). A cached table can outlive its
provider's `stop`; the loader retains old provider copies for consumers that
cannot reload. Keep those callbacks and their storage usable. Consumers stop
before providers; stop and join your own workers before provider state becomes unusable.
Removing a registration prevents new discovery; it cannot revoke cached pointers.
Registration and lookup are allowed only on the thread executing `init`.
Callback threading is a separate part of each service's contract.

If init fails, the loader calls `stop` when supplied and discards the plugin's
staged requests (a plugin without a manifest has its installed hooks rolled
back). Be prepared for `stop` after partial initialization, and also after a
successful `init`: when the plugin's writes overlap an earlier plugin's, or a
provider it depends on is refused, the loader stops it before anything of its
own was written. Each address has one owner and hooks do not chain, so check
[Hooked sites](hooked-sites.md) before hooking a game function and read
[Hook ownership and coexistence](plugin-api.md#hook-ownership-and-coexistence)
for what to do when it is taken; the `patch-owners` loader service names the
owner at run time. Registration rollback does
not undo side effects from arbitrary service calls: providers must document
whether operations are reversible. No foreign-language exception or Rust panic
may cross a callback boundary.

Older ABI-5 plugins continue to work without the service handshake. Older
loaders do not deliver it: a service-requiring plugin must fail cleanly when the
SDK reports no service API. Upgrade loader and provider together when introducing
a new required service. Services are cooperation between trusted native DLLs,
not a security sandbox or validation of arbitrary game pointers.

## Design for players and other plugins

- **List every patched place in the README:** each function you hook, vtable
  slot you redirect, and call site you rewrite, by module and name or RTTI
  class. When two plugins collide, that list is how a player or another author
  finds the overlap without a debugger.
- **Let the game run without your plugin:** design mod data your plugin reads
  so that the stock game skips it cleanly, as an unknown node name or an
  ignored record, rather than failing to load. Players uninstall plugins and
  keep their mods and saves.
- **One config key per feature, plus a `log` key:** a player can turn off the
  one feature that misbehaves and keep the rest. A feature whose site does not
  resolve refuses alone instead of failing the whole plugin.
- **One startup log line naming the active features:** a bug report then says
  what was running without a second round trip.

## Read game memory safely

A pointer your plugin got from the game can be stale, or can point at another
class from the one you expect. Pick the approach by how often a bad read is
expected:

1. **Check the type first.** Before reading fields a class implies, compare the
   object's vtable pointer with that class's primary vtable, resolved once at
   init through Core's `sites` service (`primary_vtable`). This rejects the
   wrong class. It does not reject freed memory.
2. **Use `ReadProcessMemory` for reads that can fail in normal play.** Call it
   on `GetCurrentProcess()`. An unreadable address makes it return false
   instead of raising an exception, so the loader records nothing. It works
   from C, C++ and Rust (first-party plugins such as `plugins/cover-markers`
   use it). Each call enters the kernel, so keep it to a few reads per frame.
3. **Use `__try` only as a backstop for reads that should never fault.** It is
   C and C++ on MSVC only. Use it for hot or many-field reads that you have
   already validated.

A `__try` guard and crash capture coexist. The loader's
[crash capture](crash-reporting.md) watches for exceptions with a vectored
handler and returns `EXCEPTION_CONTINUE_SEARCH`, so your `__except` still
catches the fault and the game keeps running. Your DLL is mapped for crash
attribution, though, so a fault inside it is recorded as a **first-chance**
report. That costs three things:

- the faulting thread stalls while the helper writes a dump, for up to ten
  seconds;
- the report uses the process's one capture, so a real crash later in that
  session gets no dump;
- the player sees a crash report from a game that did not crash.

A guard that fires in normal play is therefore the wrong tool. Use
`ReadProcessMemory` there. When a guard does fire, treat it as a bug: turn the
feature off for the session and log once.

The other two crash interfaces report problems; neither guards anything:

- **The crash-ranges service** (`defiance.loader` / `crash-ranges`,
  [plugin-api.md](plugin-api.md#loader-service-crash-ranges-v1)) names memory
  the loader cannot see, such as a block of generated code you allocate. A
  fault there is then reported as `label+offset`. A mapped range is captured
  first-chance like your DLL, so do not map code that faults by design.
- **The `defiance_plugin_crash_v1` export**
  ([crash-reporting.md](crash-reporting.md#plugin-authors)) is for fatal
  conditions your own code detects. Calling its callback from an `__except`
  block adds your message to the report the fault already started. It does not
  write a second dump.

```cpp
#include <windows.h>
#include <cstdint>
#include "defiance.hpp"

// Fails cleanly on an unreadable address: no exception, no crash report.
template <typename T> bool read_game(uintptr_t address, T &out) {
    SIZE_T read = 0;
    return ReadProcessMemory(GetCurrentProcess(), reinterpret_cast<const void *>(address),
                             &out, sizeof out, &read) &&
           read == sizeof out;
}

static uintptr_t unit_vtable;     // the class's primary vtable, resolved at init
static bool health_enabled = true;
static DefianceCrashReportFnV1 crash_report;

extern "C" __declspec(dllexport) void defiance_plugin_crash_v1(DefianceCrashReportFnV1 report) {
    crash_report = report;
}

// A backstop for a read that should never fault. MSVC refuses __try in a
// function holding C++ objects with destructors (C2712), so keep it small.
static bool read_health_guarded(uintptr_t unit, float *out) {
    __try {
        *out = *reinterpret_cast<const float *>(unit + 0x1d0);
        return true;
    } __except (GetExceptionCode() == EXCEPTION_ACCESS_VIOLATION ? EXCEPTION_EXECUTE_HANDLER
                                                                 : EXCEPTION_CONTINUE_SEARCH) {
        return false;
    }
}

static void on_unit_update(uintptr_t unit) {
    uintptr_t vtable = 0;
    if (!health_enabled || !read_game(unit, vtable) || vtable != unit_vtable) {
        return; // freed, or not the class this code reads
    }
    float health = 0;
    if (!read_health_guarded(unit, &health)) {
        health_enabled = false; // a bug: stop for this session, report once
        static const char message[] = "my plugin: unit health read faulted; feature off";
        if (crash_report) {
            crash_report(reinterpret_cast<const uint8_t *>(message), sizeof message - 1);
        }
        return;
    }
    // ... use health ...
}

// In init, after copying generated code into `block` (`size` bytes):
static bool map_block(uintptr_t block, size_t size) {
    const DefianceCrashRangesV1 *ranges = defiance::services::query<DefianceCrashRangesV1>(
        DEFIANCE_LOADER_PROVIDER, "crash-ranges", 1);
    return ranges != nullptr && ranges->map(block, block + size, "my plugin: thunks") == 0;
}
```

The offset and names above are placeholders. Rust has no `__try`: validate the
type, then read through `ReadProcessMemory`, and use
`defiance_plugin::crash_handshake!()` for the export.

### Game strings and shared pointers

The game builds with MSVC against the dynamic CRT, so a `std::string`,
`std::shared_ptr` or `std::weak_ptr` in a game object has the MSVC STL's x64
layout. Use the SDK's types rather than declaring your own:
`defiance_plugin::msvc` in Rust and `defiance::msvc` in `defiance.hpp`.

- **Reading a string.** `MsvcString::as_bytes` (C++ `String::data()` and
  `size`) reads it in place; the bytes are inside the object while the
  capacity is 15 or less, and on the heap otherwise.
- **Giving the game a string it keeps.** A string of at most 15 bytes built
  with `MsvcString::inline` (`String::assign_inline`) owns no memory, so the
  game may copy or destroy it. For a longer one, fill one of the game's own
  strings through the `string assign` game symbol, so the game's allocator owns
  the buffer: a buffer your plugin allocated breaks when the game frees it.
- **Holding a shared pointer.** Call `retain` for every copy you keep and
  `release` when you drop it; `lock` turns a `weak_ptr` into a strong
  reference, or an empty one once the object is gone. A game function that
  takes a `shared_ptr` by value releases its argument, so `retain` before
  passing one you keep.
- **The game's own count.** The `strong reference copy` and
  `strong reference release` game symbols count references inside the object
  (at object+8); the release leaves the holder pointing at the object, so
  clear it yourself. That is not a `shared_ptr`; use those entries for it, not
  `msvc`.

## Test and distribute

Test pure decisions without a game, then exercise the compiled DLL through a
host fixture. Cover disabled/missing dependencies, wrong versions, failed init,
duplicate registration, cleanup, and configuration errors. For game hooks, add
build-specific verification and an in-game smoke test; synthetic objects alone
cannot establish live object lifetimes or correct reverse-engineered offsets.

### Test offline

`defiance-plugin-host.exe`, in the plugin SDK zip's `bin` folder, runs a
plugin's `init` against your own stock
`game.dll` and `logic.dll` (and `world2.dll`, `galileo.dll` and
`platform.dll` when your install has them) without starting the game, then
reports each
pattern site as resolved, refused or ambiguous, each patch write, the patch
contract, and manifest errors:

```text
defiance-plugin-host [--game-dir DIR] [--json] [--set KEY=VALUE] PLUGIN.dll...
```

Without `--game-dir` it looks for the GOG or Steam install. The sidecar
manifest must sit beside each DLL. `--json` prints a machine-readable report
for CI, and the exit code is nonzero when any plugin fails. Dependencies are
not loaded. The checker serves Core's `sites` v1 to v4 itself, against the
stock game files, and reports each lookup as a site; a plugin that requires
any other service is reported without it.

A refused or ambiguous site fails the check, except an optional lookup your
plugin refused cleanly, which is a warning. Clean means `init` returned 0,
you logged a warning right after the lookup failed, before any write for that
part, and your startup feature line (`defiance::Features` or
`defiance_plugin::startup::Features`) lists the part under `refused:`.
Find modules through the API's `module_base`: the checker maps the DLLs
itself, so `GetModuleHandle` finds none of them.

Publish a ZIP with the DLL, matching sidecar, brief installation/removal notes,
supported game builds, required provider versions, and documented service
contracts. Config defaults belong in the manifest. The tutorial DLLs are built
in a separate workspace and are not added to the normal game release package.
