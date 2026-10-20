# Selection implementation

The soldier's `setSelected` and `isSelected` methods are Rust by default.
`native.rs` preserves the assembly rules: a stale/non-pointer parent uses the
soldier's own mark, marking into a deselected squad clears stale sibling marks,
and removing the last enabled sibling mark deselects the squad. An unavailable
roster conservatively keeps the squad selected when unmarking.

Core supplies roster copies and member snapshots through `game-access` v1.
Selection owns its feature-specific mark/parent operations and provides the
public `selection` v1 query used by regroup. Getter calls must remain read-only
and game objects must stay live during each operation.

The remaining manager, region-selection, world-input and order integration
patches remain assembly. Their register/stack-specific calling conventions are
not ordinary function replacements. The exact reference assembly is retained
in `patch/soldier-mark.asm` and the other patch files.

Run `mise run rust-controls-test`. It compares the compiled Rust setter/getter
and actual Core bindings with the full assembly functions on 12,000 randomized
fixtures, checking complete memory and parent-forwarding counts. Actual DLL
tests cover both absolute and near-relay entry branches plus failed-init rollback.
These new methods still need an in-game smoke test.

An assembly fallback can be built for this crate with `--no-default-features`.
Upgrade loader, Core, selection, and dependent plugins together and restart.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| game.dll | `PlayerUnitListSquadPanel::vfunc_19` (double click) | byte patch at entry | 0x202f90 |
| game.dll | squad panel single click | byte patch at entry | 0x203100 |
| game.dll | FUN_180224ff0 | byte patch | 0x225144 |
| game.dll | `SelectedUnitMenu::vfunc_7` | byte patch at entry | 0x32cb70 |
| game.dll | `SmartCursorCmdSelect::vfunc_15` | byte patch | 0x342fab, 0x342fdc |
| game.dll | `TacticalMapGameState::vfunc_1` | byte patch | 0x3597c4 |
| game.dll | `TacticalMapMainMenu::vfunc_21` | byte patch | 0x35cb06, 0x35cba6 |
| game.dll | `TacticalMapSmartCursorChooser::vfunc_3` | byte patch | 0x3638e6 |
| game.dll | FUN_180374eb0 | byte patch | 0x374f0c |
| game.dll | `GuiUnitInfoMenu::vfunc_22` | byte patch | 0x375607 |
| logic.dll | `SpawnDataFacet::vfunc_13` (building select) | byte patch at entry | 0x1e6730 |
| logic.dll | preview_unit_squad_configure | byte patch | 0x211bb9, 0x211f10, 0x211f50 |
| logic.dll | selectable_entity_intersects_selection_rect | byte patch | 0x42de28 |
| logic.dll | `SelectableMgrFacet::vfunc_12` | byte patch | 0x42e9da |
| logic.dll | `SelectableMgrFacet::vfunc_13` | byte patch | 0x42eb1f, 0x42eb90 |
| logic.dll | `SelectableMgrFacet::vfunc_15` | byte patch | 0x42ed97, 0x42ee30 |
| logic.dll | `SelectableMgrFacet::vfunc_16` | byte patch | 0x42f009 |
| logic.dll | `SelectableMgrFacet::vfunc_18` | byte patch | 0x42f0f0 |
| logic.dll | FUN_18042f960 | byte patch | 0x42f9a3 |
| logic.dll | `SquadUnitSelectableFacet::vfunc_10` (set selected) | byte patch at entry | 0x460080 |
| logic.dll | `SquadUnitSelectableFacet::vfunc_11` (is selected) | function entry, byte patch | 0x4600a0, 0x4600b0 |
