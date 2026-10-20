# Unit inspection

Shows the full unit info panel in missions for squads you do not own. Click an
allied, neutral or enemy squad and the panel shows its commander, soldier
count, rank and experience, and the ammo menu lists its weapons and ammunition
with their counts, as for your own squads. The game's reduced panel shows only
the squad's name, its relation and a weapon-type icon.

Settings, under `[defiance.unit-inspection]` in `DefianceLoader/config/settings.ini`:

- `show_allied`, `show_neutral`, `show_enemy` (all on): whose details show.
  Abandoned squads count as neutral.
- `ally_weapon_toggles` (off): let the ammo menu's weapon toggles work on
  allied squads, to tell an ally which weapons to use; the ally's AI keeps
  them. Enemy and neutral squads' toggles never act.
- `own_colour` (`teal`), `allied_colour` (`yellow`), `neutral_colour`
  (`grey-blue`), `enemy_colour` (`red`): the reload bar colours on the ammo
  cards. Each is `teal` (the game's), `green`, `yellow`, `grey-blue`, `red`,
  or `#RRGGBB`.

With a squad's details shown, the relation label (ENEMY, NEUTRAL, ALLIED) is
hidden, since the commander's name takes its place; vehicles and platforms
keep it.

The ammo cards' reload bars take the shown squad's colour: yours teal as
before, allied yellow, neutral grey-blue, enemy red. This needs the companion
mod "Defiance unit inspection colours" (`mods/defiance_unit_inspection`,
installed with the loader package) enabled in the game's MODS menu: it makes
the bars greyscale so they can take a colour. Without it the bars keep the
game's teal; with the mod but not the plugin they stay grey.

Vehicles and platforms work the same way: the ammo menu lists their weapons,
and allies' toggles follow `ally_weapon_toggles`. Supported on
the 2026 game updates (GOG and Steam). It finds its code by signature; on
older builds, or an update whose code it does not recognise, it logs a warning
and changes nothing. It blocks online multiplayer while active,
like the other gameplay plugins.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| game.dll | ammunition_menu_fill_slot | function entry | 0x3f480 |
| game.dll | `AmmunitionMenu::vfunc_15` | call site | 0x3fbea |
| game.dll | `AmmunitionMenu::vfunc_7` | mid-function hook | 0x40022 |
| game.dll | `UnitInfoMenuSquad::vfunc_1` | mid-function hook | 0x351918 |
| game.dll | gui_unit_info_menu_update_relation_label | function entry | 0x375130 |
