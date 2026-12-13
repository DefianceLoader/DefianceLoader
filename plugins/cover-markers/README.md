# Soldier move markers

Shows a small arrow for each selected soldier, including partial squad
selections, while aiming a right-click move order in either stock drag-placement
mode. Dragging to change facing rotates the preview. The larger stock squad
arrow is hidden for infantry;
vehicle arrows remain. After release, the soldier arrows show the individual
move destinations issued by the game, and the large vehicle arrows show vehicle
destinations. Each soldier arrow clears when its soldier settles near it or
stays at a cover position after moving; vehicle arrows clear as their vehicles
arrive. Soldier arrows use the
terrain height at each destination so they remain visible on uneven ground
and when the click hits an object above the ground.

Giving a new order to only part of a squad, or to one of several squads,
replaces the arrows for the newly ordered soldiers. Other soldiers' pending
arrows keep their original facing and stay visible during the new drag and
until they arrive. The game does
not give the destination callback a soldier identity, so a wide cover offset
can occasionally make the ownership estimate imperfect.

The preview uses the game's formation offsets. Cover selection can move a
soldier away from that formation point, so an arrow may differ from the final
cover position. An arrow without a usable soldier track can linger; an order
with no readable tracks times out after three minutes.
Garrisoning a building or boarding a vehicle can also leave the earlier move
arrow visible until another move order; these order paths are under study.

This plugin supports the GOG 2026-09-14, 2026-09-25, 2026-10-07 and 2026-12-10 builds
and the Steam 2026-09-22, 2026-09-25, 2026-10-07 and 2026-12-10 builds. It finds its code by signature, so it does
not depend on exact DLL hashes. It is on by default. To disable it, set
`enabled=false` under `[defiance.cover-markers]` in
`DefianceLoader/config/settings.ini`, then restart the game. On a build where
any of its code cannot be found, it logs a warning and installs nothing.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| game.dll | `SmartCursorCmdDetachTrailer::vfunc_2` | function entry | 0x335d10 |
| game.dll | `SmartCursorCmdMove::vfunc_0` | function entry | 0x341a30 |
| game.dll | `SmartCursorCmdMove::vfunc_15` | function entry | 0x341f20 |
| game.dll | smart_cursor_facet_update | function entry | 0x344fc0 |
| game.dll | `TacticalMapGameState::vfunc_2` | function entry | 0x358380 |
| logic.dll | ai_entity_issue_stop_order | call site | 0x10f17d |
| logic.dll | formation_dispatch_member_move_orders | call site | 0x450e6f |
| logic.dll | FUN_180451580 | call site | 0x451935 |
| logic.dll | squad_ai_facet_dispatch_order | function entry | 0x452310 |
| logic.dll | squad_ai_facet_dispatch_order | call site | 0x453b6a |
