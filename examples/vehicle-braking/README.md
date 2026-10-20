# Vehicle braking examples

These Rust and C++ examples implement the same Defiance mod. Choose either
language to follow configuration, native function discovery, a managed hook,
and the evidence behind the fields it changes.

This mod makes standard wheeled and tracked vehicles request more speed near
their final destination. It affects every owner in single-player, including
the AI. The setting controls how much of the original slowdown distance to use:

| `braking_window_percent` | Result |
| ---: | --- |
| `50` (default) | Use half of the original slowdown distance. |
| `75` | Use three quarters of the original slowdown distance. |
| `100` | Keep the game's original behavior; install no hook. |

Any whole number from 50 to 100 is accepted. The percentage describes the
slowdown **distance**, not the vehicle's maximum speed. Physical stopping also
depends on the rest of the game's movement system; see [testing](#test-your-change).

These examples are based on Vehicle Arrival. They are source projects for
manual installation, excluded from the normal mod bundle. Both are version
`0.1.0` and need Defiance Loader with Core enabled. Core supplies the guard that
prevents these gameplay changes from running in multiplayer.

To start your own plugin, let the SDK's `bin\defiance-plugin-host.exe new`
write a project (see [the author guide](../../docs/plugin-authoring.md#create-and-build)).
These examples use that project's layout, so what you read here applies to
your scaffolded plugin: a complete worked mod to read beside it, with the
evidence behind each value it changes.

## 1. Build one example

Run these commands from the repository root, or from the SDK folder with the
`examples\vehicle-braking\` paths unchanged.

### C++

Install Visual Studio Build Tools with the **Desktop development with C++**
workload and a Windows SDK. Then run:

```powershell
.\examples\vehicle-braking\cpp\build.cmd
```

The script finds the compiler, selects x64 to match the game, and builds C++17.
It includes the C++ runtime in the DLL with `/MT`. This path needs no Rust or
CMake installation. With CMake, `cmake -S . -B build -A x64` and
`cmake --build build --config Release` in `cpp\` build the same DLL.

Look in `examples/vehicle-braking/cpp/build/Release/` for the two files to
install:

```text
defiance_example_vehicle_braking_cpp.dll
defiance_example_vehicle_braking_cpp.plugin.json
```

The source is [cpp/src/plugin.cpp](cpp/src/plugin.cpp). It includes
[defiance.hpp](../../crates/api/include/defiance.hpp): the ABI check, logging,
the feature summary, and typed calls into Core's sites service
(`defiance::Sites`) over [defiance.h](../../crates/api/include/defiance.h) and
[defiance_sites.h](../../crates/api/include/defiance_sites.h). The manifest
depends on `defiance.core`, which provides that service.

### Rust

Install the Windows MSVC Rust toolchain and the Visual Studio C++ build tools
and Windows SDK that provide its linker. If you use the repository's mise
tool setup, run:

```powershell
mise exec -- cargo build --release --manifest-path examples/vehicle-braking/rust/Cargo.toml --target x86_64-pc-windows-msvc
```

Without mise, run the same command starting at `cargo`.

Look in `examples/vehicle-braking/rust/target/x86_64-pc-windows-msvc/release/`:

```text
defiance_example_vehicle_braking_rust.dll
defiance_example_vehicle_braking_rust.plugin.json
```

Start at [rust/src/lib.rs](rust/src/lib.rs) (setup and exports), then
[sites.rs](rust/src/sites.rs) (finding the callback) and
[detour.rs](rust/src/detour.rs) (the hook). It builds as a `cdylib` on the
`defiance-plugin` crate, which re-exports `defiance-api` and `defiance-sites`
and adds typed settings and the feature summary. Like the C++ example, it
finds the callback through Core's sites service (`services::sites`), so its
manifest also depends on `defiance.core`.
[build.rs](rust/build.rs) copies the manifest next to the DLL automatically.

Both build scripts place the manifest beside the DLL in ignored output
directories. To build both languages, use `mise run examples-build`.

### Check your build offline

Before starting the game, check the built DLL against your own `game.dll` and
`logic.dll` with the plugin SDK's `bin\defiance-plugin-host.exe` (in a
repository checkout, `target\release\defiance-plugin-host.exe` after
`cargo build --release`). Keep the sidecar beside the DLL:

```bat
defiance-plugin-host.exe examples\vehicle-braking\rust\target\x86_64-pc-windows-msvc\release\defiance_example_vehicle_braking_rust.dll
defiance-plugin-host.exe examples\vehicle-braking\cpp\build\Release\defiance_example_vehicle_braking_cpp.dll
```

It finds the GOG or Steam install itself (`--game-dir DIR` to choose one) and
reports the signature as resolved, refused or ambiguous, the hook's writes and
the patch contract. Exit code 0 means every plugin passed. See "Test offline"
in the [author guide](../../docs/plugin-authoring.md#test-offline).

## 2. Install and try it

1. Close the game.
2. Copy your chosen DLL **and** its matching `.plugin.json` into
   `<game>/DefianceLoader/plugins/`. Install only one example at a time.
3. If the production Vehicle Arrival plugin is installed, disable it as shown
   below. It and both examples change the same function, so their manifests
   declare conflicts.
4. Start the game and check the loader log before judging the effect.

To disable production Vehicle Arrival, put this in
`DefianceLoader/config/settings.ini`:

```ini
[defiance.vehicle-arrival]
enabled = false
```

The examples start enabled with a value of 50. To change the Rust example,
create or edit `DefianceLoader/config/settings.ini`:

```ini
[example.vehicle-braking.rust]
enabled = true
braking_window_percent = 50
```

For C++, use this section instead:

```ini
[example.vehicle-braking.cpp]
enabled = true
braking_window_percent = 50
```

The section ID must match the source and manifest. The manifest's
`"group": "examples"` identifies the legacy config group; current settings
are stored in `settings.ini`.
The loader supplies the manifest's defaults if there is no user override;
`config_get` lets the plugin read the resulting value.

Settings and DLL updates require a restart (`hot_reload` is false). Disable the
example with `enabled = false`, or close the game and remove its DLL and
manifest from the plugins folder. Its config section can remain.

Open `DefianceLoader/logs/defiance-loader.log`. At 50, expect:

```text
vehicle braking: installed (50% braking window)
```

At 100, expect:

```text
vehicle braking: stock braking; no hook installed
```

On a game build whose callback the plugin does not recognize, expect a warning
instead; the plugin stays loaded and changes nothing:

```text
vehicle braking: not a supported build (<the check that refused>); no writes made
```

Also check the loader's startup summary: the plugin prints its success message
before the loader makes the final code change. An invalid setting or a refused
hook logs an error and fails initialization. If none of these messages appears,
check that both files are installed, Core is enabled, and no conflicting
plugin is active.

## 3. Follow the code from startup to a vehicle update

Both projects use public ABI 5 through Rust's `defiance-plugin` or C++'s
`defiance.hpp`.

Read either project in this order:

1. **`defiance_plugin` returns the descriptor.** Its ID, version, and `init`
   pointer remain valid for the DLL's lifetime because the loader retains them.
2. **`init` prepares the change.** It validates the incoming API table, reads
   the setting, and resolves the vehicle callback. At 100, setup succeeds
   without resolving or hooking anything. On an unrecognized build it logs a
   warning, stages nothing and still returns success.
3. **`hook_exact` stages the entry hook.** The request covers exactly ten bytes
   at the original function's entry. The loader prepares the trampoline and
   code change, but does not activate the hook during `init`.
4. **`defiance_patch_contract_v1` declares the expected change.** It supplies
   the module, RVA, and expected entry bytes. The loader checks that declaration
   against the staged hook before committing it. At 100, the contract is empty.
   `init` records the contract and the export only returns it: searching again
   in the export would read game code that the loader may already have staged
   changes for, and would repeat work `init` has done.
5. **The game calls our detour.** It receives the current chassis and movement
   record. It calls the original function once, then adjusts the outputs the
   original has just calculated.

The call order while playing is:

```text
game -> our detour -> original update -> our adjustment -> return to game
```

Call the loader's trampoline to run the original function without re-entering
the hook. The original does more than calculate speed; calling it once before
our adjustment preserves its other work and gives us freshly computed outputs.

The loader can publish the trampoline pointer after `init` returns, so
`ORIGINAL` in Rust and `original_update` in C++ need permanent storage. The
loader owns installation, rollback, and removal; the example supplies the
detour and contract, and leaves jump construction to the loader.

| Operation | Rust | C++ |
| --- | --- | --- |
| Read the setting | `percent` | `read_percent` |
| Find the game function | `resolve`, `sites::update` | `resolve` |
| Ask the loader for a hook | `install` | `install` |
| Call the original and change its outputs | `detour::arrival_update` | `vehicle_arrival_update`, `tighten` |
| Describe the expected hook | `defiance_patch_contract_v1` | `defiance_patch_contract_v1` |

## 4. Where the offsets come from

Without the game's original struct definitions, we identify fields through the
instructions that read and write them. The constant names describe those
observed roles; the native tests check the interpretation.

### Find the function first

The Vehicle Arrival investigation combined decompilation with the underlying
instructions. RTTI provides the class names `BaseTechChassisFacet`,
`CarChassisFacet`, and `TankChassisFacet`. Their primary vtables share the
callback at slot 48 (`+0x180` on x64), establishing that one hook covers both
standard cars and tanks.

In **Steam 2026-09-25 `logic.dll`**, that callback is at RVA `0x12fdc0`.
The examples resolve it at startup rather than embedding that build's RVA.

The [`method` function in the native test](../../tools/test_vehicle_arrival.py)
repeats the RTTI/vtable lookup and checks that cars and tanks share the target.
The [production resolver](../../plugins/vehicle-arrival/src/sites.rs) checks
that relationship too, and so do the examples at startup: they read slot 48
from each chassis class's vtable through RTTI, then confirm the body with the
byte pattern described below.

### Follow the function's inputs and calculations

The callback receives the chassis in `RCX` and the movement record in `RDX`.
Tracking their copies into `RDI` and `RBX` establishes which object each later
field access belongs to:

```asm
mov rdi, rcx                     ; keep the chassis pointer
mov rbx, rdx                     ; keep the movement-record pointer
mov ecx, dword ptr [rcx + 0x320]  ; read a 32-bit integer from the chassis
sub ecx, 1
je ...                          ; take the ordinary-movement path for mode 1
```

These excerpts describe **Steam 2026-09-25 `logic.dll`, callback RVA
`0x12fdc0`**. The branch target is omitted for readability. Following the mode-1
branch shows why the field at chassis offset `0x320` is the movement mode and
why the example requires it to equal 1.

Further into the same callback, the code measures the horizontal distance to
the final path point and divides by the arrival radius. It uses 1 instead if
the distance exceeds that radius. In readable pseudocode, the usual case is:

```text
ratio = min(distance_to_final_point / arrival_radius, 1)
requested_speed = maximum_speed * ratio
requested_velocity = direction * requested_speed
```

Following the result of that calculation leads to these instructions:

```asm
movss dword ptr [rbx + 0x1d4], xmm2 ; store the calculated ratio
mulss xmm2, dword ptr [rbx + 0x1d0] ; multiply it by the saved maximum speed
movss dword ptr [rbx + 0x1d0], xmm2 ; store the requested speed
```

The calculation that produces the value, together with its later uses, tells
us what the field means. A single memory-write instruction would only tell us
where a value is stored.

The callback also points at `record + 0x200` and scales the three adjacent
floating-point values at offsets 0, 4, and 8 from there. That identifies the
three velocity fields at `0x200`, `0x204`, and `0x208`.

| Object | Offset | Type | Meaning confirmed by the callback |
| --- | ---: | --- | --- |
| Chassis | `0x320` | `u32` / `uint32_t` | Movement mode; 1 takes the ordinary path branch. |
| Movement record | `0x1d0` | `f32` / `float` | Requested speed after the slowdown calculation. |
| Movement record | `0x1d4` | `f32` / `float` | Slowdown ratio: 0 means stopped, 1 means full requested speed. |
| Movement record | `0x200` | `f32` / `float` | Requested velocity, x component. |
| Movement record | `0x204` | `f32` / `float` | Requested velocity, y component. |
| Movement record | `0x208` | `f32` / `float` | Requested velocity, z component. |

Rust uses `read_unaligned`/`write_unaligned`; C++ uses `memcpy` to access the
verified fields without imposing a complete struct layout or alignment
assumptions on the game's objects. The pointers are valid only during the
callback and must not be retained.

### Check the interpretation before using it

The [native fixture](../../tools/test_vehicle_arrival.py) executes a copy of the
actual callback with a known direction and maximum speed, then varies distance
and movement mode. It checks that the fields behave as a ratio, speed, and
velocity, and that unrelated object fields stay unchanged.

The example tests resolve the signature on every available supported build,
and run behavior checks on the reference build plus the newest build per store.
This checks more than finding the same short sequence of bytes once.

### Turn that evidence into startup checks

The signature (`ARRIVAL_PATTERN` in both languages) covers
the complete 330-byte callback. It has four four-byte
wildcard ranges: two relative helper-call destinations, one conditional-branch
destination, and one reference to the floating-point constant 1.0. The branch
displacement is the same in the eight checked builds; the existing signature still masks it.
The instructions using our object offsets remain fixed in the pattern.

Each check refuses on its own, in order: the `BaseTechChassisFacet` vtable
slot, the car and tank classes sharing that slot, exactly one signature match
in the loaded `logic.dll` at that same address, then the entry bytes. Any
refusal leaves the game untouched and names the check in the warning. This is
the loader's rule for game updates: refuse per site at runtime, rather than
trusting a table of addresses per build.

`ENTRY_BEFORE` separately checks the first ten bytes. They contain three whole
instructions, of lengths 5, 1, and 4 bytes. The hook length ends between
instructions, which is why it is 10 rather than an arbitrary byte count. The
patch contract declares that same entry and its original bytes.

For a different mod, repeat the investigation for its target function. Changing
an offset until the game appears to work does not establish what that field
means. Keep the function evidence, named offsets, signature, entry bytes, and
tests in agreement.

## 5. Apply the braking adjustment

The original callback runs first. Suppose a vehicle's maximum requested speed
is 20 and the original ratio is `0.25`. The game therefore requests speed 5.
With `braking_window_percent = 50`:

```text
multiplier = 100 / 50 = 2
new_ratio = min(0.25 * 2, 1) = 0.5
scale = 0.5 / 0.25 = 2
new_speed = 5 * 2 = 10
```

The example multiplies all three velocity components by that same scale,
preserving the direction. The cap of 1 prevents requesting more than the
original unbraked speed. For example, an original ratio of `0.75` becomes 1,
rather than 1.5.

The guards in the code matter: other movement modes, a stopped ratio of 0,
and a cruising ratio of 1 keep their original outputs. Negative speed and
non-finite outputs also leave them alone.
The plugin calculates and checks every new value before writing any field.

This changes the movement controller's **requested** speed. The stored arrival
radius stays unchanged because other code also uses it to advance waypoints.
Actual stopping still depends on physical braking, collisions, and when the
controller considers the move complete.

## Test your change

With the repository's mise tool setup, run:

```powershell
mise run examples-test
```

This builds both real DLLs and loads them into a mock host. It checks
configuration, exports, contracts, failed searches, refused hooks, original-call
counts, and matching Rust/C++ results. It needs no game files.

For the native tests, arrange your own local game DLLs as described in
[development](../../docs/development.md), then run:

```powershell
mise run examples-native-test
```

The tests check the identified function and its requested outputs. For an
in-game check, try each example separately at 50 and 100 with both wheeled and
tracked vehicles. Compare short and long moves, queued waypoints, reverse
movement, blocked destinations, and overshoot or repeated corrections at the
destination. Include the loader startup summary and relevant lines from
`DefianceLoader/logs/defiance-loader.log` when reporting results. These physical
stopping comparisons still need in-game confirmation.

## Make it your own mod

- Choose a unique ID, such as `yourname.feature`, and use it in the source,
  manifest, and config section.
- Rename the Rust package/Cargo library or C++ output DLL. Update the manifest's
  `dll` value and filename, plus its copy step in `build.rs`, `build.cmd` or
  `CMakeLists.txt`.
- Keep the version in the source and manifest in agreement; also update Rust's
  `Cargo.toml`. The examples begin at `0.1.0`.
- Review the settings and conflicts for your feature. Keep conflicts with any
  plugin that changes the same code. Set the config group to the file you want
  users to edit.
- Review the `multiplayer_safe` and `hot_reload` flags. These examples set both
  to false: their gameplay change is single-player only and takes effect at
  startup. `"patch_contract": true` tells the loader to require the contract.
- Keep the export names `defiance_plugin` and `defiance_patch_contract_v1`.
  The loader looks for those exact names even after you rename the mod.
- Keep returned descriptions and callback state alive while the loader can use
  them. Keep game-object pointers only during the callback that provides them.
  Never let a Rust panic or C++ exception unwind through the loader/game boundary.

The copies in the plugin SDK zip already build on their own: the Rust project
depends on `defiance-plugin` as a crates.io dependency (until the crates are
published there, add the `[patch.crates-io]` entry in
[Rust crates](../../docs/plugin-authoring.md#rust-crates)), and `build.cmd` and
`CMakeLists.txt` include the SDK's `include` directory. If you move the
project, keep Rust's `defiance-plugin` dependency at the same version, and
point C++'s include directory at the SDK's `include` (a scaffolded project
carries its own copy). Rust keeps its own `[workspace]` so it builds
independently of any surrounding Cargo workspace. For a new mod, starting from
`defiance-plugin-host.exe new` is quicker than renaming an example: it also
writes the packaging script and the release workflow.

For the next steps, see the [authoring guide](../../docs/plugin-authoring.md)
and [API reference](../../docs/plugin-api.md). The
[service examples](../services/README.md) demonstrate plugins sharing data and
depending on one another.
