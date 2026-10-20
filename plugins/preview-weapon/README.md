# Preview weapon

Shows the first matching weapon instead of the last in squad previews, in mission unit info and out-of-mission squad management. Core's patch service installs this feature's game.dll unit for the running build.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| game.dll | FUN_180224ff0 (squad preview) | byte patch | 0x22523c, 0x225288 |
| game.dll | FUN_1802ab240 (squad management preview) | byte patch | 0x2ab720 |
