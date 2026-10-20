# Legion vehicle hacking

Allows hacking Legion vehicles while their drones are repairing them, without
an EMP first. The game still applies its other hacking target checks, and a
vehicle that is not repairing still needs an EMP. The plugin finds the code it
changes by its bytes, so it works on the 2025-12-23 and 2026 GOG and Steam
builds; on a build where that code differs it logs a warning and changes
nothing.

Off by default; set `enabled = true` under
`[defiance.legion-vehicle-hacking]` in
`DefianceLoader/config/settings.ini`. Restart required. Like the other
gameplay plugins shipped with the loader, it blocks online multiplayer while
active.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| game.dll | `SmartCursorHacking::vfunc_4` | mid-function hook, byte patch | 0x347dad, 0x347dc5 |
| logic.dll | `AiUnitHackingState::vfunc_15` | mid-function hook | 0x85717 |
