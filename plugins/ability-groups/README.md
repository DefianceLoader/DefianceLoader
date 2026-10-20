# Ability groups

Keeps an ability button when the selected squads have more than one ability
for it.

The four ability buttons above the order panel (F1–F4) each hold several
abilities: F2 holds mines and C4, for example. The game shows one ability per
button, and when a selection has two abilities of the same button it shows
neither, and the key does nothing until the selection changes. Engineers
selected with guerillas lose F2 this way.

With this plugin the button shows one of them, and pressing it (its key or a
click) opens a row of all of them over the order panel, the way the mine
button opens its mine types. Pick one with the order key shown above it (Q, R,
F or G with the default keys, following your key settings) or with the mouse.
The button then shows the ability you picked last. Press the ability key
again, press another ability's key, click another button, right-click or
press Escape to close the row without picking; changing the selection closes
it too.

Settings, under `[defiance.ability-groups]` in
`DefianceLoader/config/settings.ini`:

- `enabled` (on).

Experimental; checked in game with engineers and C4 rangers. Single-player: like the other plugins
that ship with the loader, it blocks online multiplayer while active.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| game.dll | ability_bar_destructor | function entry | 0x1ae10 |
| game.dll | ability_bar_reset | function entry | 0x1cf30 |
| game.dll | ability_bar_update | function entry | 0x1d000 |
| game.dll | ability group key handler (`Func_impl` lambda `vfunc_2`) | function entry | 0x1fe80 |
| game.dll | order_button_key_handler | function entry | 0x24abc0 |
| game.dll | gui_button_click_handler | function entry | 0x2bf740 |
