# Moving grenades

Version 0.1.21 supports GOG 2026-09-14 / 2026-09-25 / 2026-10-07 / 2026-12-10 and Steam
2026-09-22 / 2026-09-25 / 2026-10-07 / 2026-12-10 logic.dll snapshots. It depends on defiance.moving-actions.
Fully restart the game after installation. Preserve previous DLL/manifest
pairs as inactive backups; keep all other plugins.

The user confirmed v0.1.18's smoke continuation worked without observed bugs.
This port preserves that behavior, combat grenade route retention, automatic
attack-move grenade selection, explicit Stop cancellation, and movement-facing
adjustments. The native code still controls grenade eligibility, aiming,
timers, projectile release, and target cleanup. Smoke movement resumes only
after the throw is committed; a brief native preparation pause remains.

When an attack interrupts movement, the plugin retains the exact route and
owned movement-order references. A confirmed throw queue resumes a still-valid
route. For positional abilities such as smoke, it forwards the native final
Stop, waits for Stop initialization and the enclosing AI update to finish,
then verifies target cleanup and route/owner identity. It submits a fresh
native ordinary Move or attack-move order using the retained destination or
target, so the finished interrupted order cannot suppress movement. New
commands, explicit Stop, expiry, or identity changes cancel continuation and
release owned references.

## Supported builds

The plugin finds its sixteen hook sites, helper functions, caller return
addresses and RTTI vtables by signature and RTTI in the loaded `logic.dll`
([`src/sites.rs`](src/sites.rs)), and checks each hook entry and the
navigation bounds before hooking. Its sites test resolves every site uniquely
on the six 2026 snapshots in `bin/` and proves they equal the
addresses the plugin used before. The December 2025 builds lack the point-turn
steering call the plugin relies on, so they are refused. A site that does not
resolve, or a changed entry, logs a warning ("not a supported build") and
patches nothing. If the loader refuses any hook, the plugin removes every hook
it installed before it and reports the refusal.

Build and test from the repository root:

```powershell
mise exec -- cargo test --manifest-path plugins/moving-grenades/Cargo.toml
mise exec -- python tools/moving_grenades_bindings.py
mise exec -- cargo clippy --manifest-path plugins/moving-grenades/Cargo.toml --all-targets -- -D warnings
mise exec -- cargo build --release --manifest-path plugins/moving-grenades/Cargo.toml
mise exec -- python tools/test_moving_grenades.py --build gog-2026-09-25
```

Use a Python environment with pefile and capstone. The native harness accepts
each supported build name and exercises sequencing, route and target guards,
fresh order identity, reference accounting, and the unsupported-build
warning. Add --reject-manager-trace or --reject-completion to check that a
refused hook removes every earlier hook.
The real-loader integration additionally installs the complete companion
suite and exercises native navigation bounds/cancellation and inactive order
submission. These checks use privately mapped images and callback fixtures;
they do not execute the entire live game controller. Live gameplay on the
other three binaries and EMP behavior remain to be confirmed.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| logic.dll | `AiAttackWithMoveState::vfunc_16` | function entry | 0x9e8d0 |
| logic.dll | `AiHumanMoveState::vfunc_16` | function entry | 0xd93e0 |
| logic.dll | `AiStopOrder::vfunc_6` | function entry | 0x1031c0 |
| logic.dll | `Gun::vfunc_56` (weapon eligible) | function entry | 0x299ae0 |
| logic.dll | `Gun::vfunc_62` (weapon requires idle) | function entry | 0x299e90 |
| logic.dll | `HumanAiFacet::vfunc_12` (order submit) | function entry | 0x2bb850 |
| logic.dll | human AI update | function entry | 0x2bccb0 |
| logic.dll | human_animation_request_state | function entry | 0x2c31a0 |
| logic.dll | `HumanChassisFacet::vfunc_22` | function entry | 0x2cb440 |
| logic.dll | `HumanChassisFacet::vfunc_29` (can move) | function entry | 0x2cd220 |
| logic.dll | `HumanChassisFacet::vfunc_31` | function entry | 0x2cd270 |
| logic.dll | `HumanChassisFacet::vfunc_30` (turn direction) | function entry | 0x2cd380 |
| logic.dll | chassis steering | function entry | 0x2cd470 |
| logic.dll | human_gunner_select_or_validate_target_entry | function entry | 0x2d8d00 |
| logic.dll | human_gunner_entry_passes_grenade_throw_gate | function entry | 0x2d9ff0 |
| logic.dll | `PathFindingMgrFacet2::vfunc_12` (cancel trace) | mid-function hook | 0x336489 |
