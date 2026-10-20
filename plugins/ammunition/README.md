# Ammunition

Use the in-mission ammo panel to enable or disable weapons and ammo for the selected soldiers, with per-soldier steps on Ctrl and the mouse wheel. Requires selection. Core's patch service installs this feature's logic.dll and game.dll units for the running build.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| game.dll | ammo_menu_redraw (panel counts) | byte patch | 0x3f31b |
| game.dll | `GameMenu::vfunc_7` (attack button) | byte patch | 0x24dd61 |
| game.dll | `TriggerIconMenu::vfunc_1` (step right, step left, wheel) | byte patch | 0x2d389d, 0x2d38bb, 0x2d38c9 |
| game.dll | `AsixHelper::vfunc_1` (wheel axis) | byte patch | 0x2ed1fd |
| game.dll | `SmartCursorCmdAttack::vfunc_15` (attack recipients) | byte patch | 0x3380b3 |
| logic.dll | `AmmoRechargerFacet::vfunc_10` | byte patch | 0x120cea, 0x120e90, 0x120ec9 |
| logic.dll | `BaseAiFacet::vfunc_127`, `vfunc_128` | byte patch at entry | 0x129570, 0x129850 |
| logic.dll | `Factory<SquadUnitSelectableFacet>::vfunc_1`, `vfunc_2` | byte patch | 0x26afe1, 0x26b12b |
| logic.dll | `Gun::vfunc_16`, `vfunc_17`, `vfunc_18`, `vfunc_26` | byte patch at entry | 0x295f00, 0x295f30, 0x295f50, 0x295f60 |
| logic.dll | gun_refresh_ammunition_and_mount_configuration | byte patch | 0x2990aa |
| logic.dll | gun_load_ammunition_if_empty | byte patch | 0x29920d |
| logic.dll | `Gun::vfunc_20` | byte patch | 0x2994cc |
| logic.dll | `Gun::vfunc_21` | byte patch | 0x299607, 0x299666 |
| logic.dll | gun_select_ammo_for_target_mask | byte patch | 0x299a33 |
| logic.dll | `Gun::vfunc_24` | byte patch | 0x29a05d |
| logic.dll | `Gun::vfunc_27` | byte patch | 0x29b37d |
| logic.dll | `Gun::vfunc_9` | byte patch | 0x29d2c5 |
