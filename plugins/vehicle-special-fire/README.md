# Vehicle special fire

Prefers special weapons for passenger firing mounts. Mounted weapons acquire targets independently; select the vehicle and use Attack to order its passengers against an enemy. Special weapons move to useful firing mounts as targets change.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| game.dll | `GameMenu::vfunc_7` | mid-function hook | 0x24ddbf |
| logic.dll | ai_move_state_acquire_target | function entry | 0xe82a0 |
| logic.dll | ai_entity_find_target_candidate | function entry | 0x111010 |
| logic.dll | ai_entity_has_gunner_capable_of_target | function entry | 0x112600 |
| logic.dll | `GunnerClient::vfunc_47` | byte patch | 0x1cd550 |
| logic.dll | `Gun::vfunc_5` | function entry | 0x298dd0 |
| logic.dll | `Gun::vfunc_56` | mid-function hook | 0x299d14 |
| logic.dll | `Gun::vfunc_10` | mid-function hook | 0x29a307, 0x29a3a9 |
| logic.dll | gun_tick_targeted_fire_state_and_submit_mount_directions | mid-function hook | 0x29a5c1, 0x29a89a |
| logic.dll | `Gun::vfunc_36` | mid-function hook | 0x29adc8 |
| logic.dll | `Gunner::vfunc_7` | function entry | 0x2a63b0 |
| logic.dll | gunner_refresh_shared_target | function entry | 0x2a6890 |
| logic.dll | `Gunner::vfunc_13` | function entry | 0x2a6f20 |
| logic.dll | `Gunner::vfunc_40` | function entry | 0x2a7610 |
| logic.dll | `Gunner::vfunc_5` | function entry, byte patch | 0x2a8630, 0x2a8852, 0x2a8975 |
| logic.dll | `TransportHelper::vfunc_21` | byte patch | 0x47ea2b, 0x47ed3b |
| logic.dll | `TransportHelper::vfunc_23` | byte patch | 0x47f410, 0x47f74b |
