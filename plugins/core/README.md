# Core

Build identity, patch units and shared services for the built-in feature plugins. Core recognises the logic.dll and game.dll pair the game loaded, installs each feature plugin's patch units under that plugin's ownership (those places are listed in each feature's README, not here) and publishes the services other plugins use.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| galileo.dll | string-table lookup (refusal message) | function entry | 0x22320 |
| game.dll | lobby connection (guards online play) | function entry | 0x1c03b0 |
| game.dll | squad_panel_refresh (`squad-panel-refresh` service) | function entry | 0x2af2b0 |
| game.dll | `TacticalMapGameState` constructor and destructor (session) | function entry | 0x357ff0, 0x3583c0 |
| world2.dll | `SceneViewImpl::vfunc_3` (mission frame) | function entry | 0x191c50 |

Diagnostic builds add an inspection probe; release builds do not.
