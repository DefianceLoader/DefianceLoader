# Garrison

Sends selected soldiers into buildings without their unselected squadmates, supports exit orders for soldiers in a building, lets a squad fill a vehicle's free seats when it does not fit whole, and unloads only a vehicle's passengers. Requires selection. Core's patch service installs this feature's logic.dll unit for the running build.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| logic.dll | `LoadGroupToTransportGroupAction::vfunc_5` | byte patch | 0x47f63 |
| logic.dll | active_building_has_places_for_units | byte patch | 0x653d5 |
| logic.dll | FUN_180065490 | byte patch | 0x657b6 |
| logic.dll | `AiBuildingState::vfunc_6` | byte patch | 0xaeead |
| logic.dll | ai_building_state_update_move_order | byte patch | 0xb3093 |
| logic.dll | `AiFacet::vfunc_81` | byte patch | 0xce58a |
| logic.dll | FUN_180105150 | byte patch | 0x1052a3 |
| logic.dll | FUN_180105890 | byte patch | 0x1059e3 |
| logic.dll | FUN_180105b00 | byte patch | 0x105d09 |
| logic.dll | ai_dispatch_drop_off_orders_for_related_units | byte patch | 0x10e147, 0x10e296 |
| logic.dll | FUN_18010e5d0 | byte patch | 0x10e7c0 |
| logic.dll | ai_try_issue_enter_building_orders_for_related_candidates | byte patch | 0x111d6f |
| logic.dll | ai_entity_related_units_pass_building_capacity_gate | byte patch | 0x111f3b |
| logic.dll | `AiUtilsImpl::vfunc_17` | byte patch | 0x1175d6 |
| logic.dll | `AiUtilsImpl::vfunc_114` | byte patch | 0x1196b8 |
| logic.dll | FUN_18032a9a0 | byte patch | 0x32ada4 |
| logic.dll | FUN_180451580 | byte patch | 0x4517c8 |
| logic.dll | squad_ai_facet_dispatch_order | byte patch | 0x453a5d |
