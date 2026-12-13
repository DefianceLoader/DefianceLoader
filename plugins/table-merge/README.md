# Table merge

Lets several mods change the same game data table. Without it, a mod that
ships `scripts/species/cars.xml` replaces the whole table, and only one mod's
copy of each table survives. With it, a mod ships only the rows and columns it
changes, in a patch table of its own, and every enabled mod's patch is merged
into the stock table row by row as the game loads it.

Included with the loader, disabled by default. To install separately, copy
`defiance_plugin_table_merge.dll` and its matching `.plugin.json` into
`DefianceLoader/plugins/`. In `DefianceLoader/config/settings.ini`, set:

```ini
[defiance.table-merge]
enabled = true
```

Restart the game. Check the startup log for `table merge installed`; it lists
the enabled mods in the order their patches apply: last-listed in `mods.json`
first, so the first-listed applies last and wins. The plugin is single-player
only and requires a restart for configuration changes.

Supported builds: those that ship `galileo.dll` with both table provider
dispatchers (GOG 2026-09-25, GOG and Steam 2026-10-07 and 2026-12-10). On another build the
plugin logs `not a supported build` and changes nothing.

## Writing a patch

Put the patch beside the table it changes, in the mod's folder, named
`<table>.<mod folder>.patch.xml` (or `.txt`), with the mod folder's name in
lower case. For `scripts/species/cars.xml` in a mod in `mods/Long Supply/`,
that is `scripts/species/cars.long supply.patch.xml`. Folder names that are not
plain ASCII are skipped.

The patch is a table in the same format as the one it changes. It needs a
`sysname` column and only the columns it changes:

- a row whose `sysname` the table has updates that row; an empty cell leaves
  the stock value, and `$empty` clears it;
- a row the table lacks is added, empty in the columns the patch does not set;
- a column the table lacks is added, empty in every row the patch does not set;
- a `$delete` column with a non-empty cell removes that row.

Where two mods set the same cell, the one listed first in `mods.json` (the
top of the game's mod list) wins, as it does for a whole file both mods ship.
The log names each such cell and both mods.

## Mods that ship a whole table

By default a mod's full copy of a table replaces it as the game loads it: the
first-listed mod's copy is the base, and the patches merge into that.

With `full_file_diff = true` under `[defiance.table-merge]`, each mod's full
copy instead merges as its differences from the stock table: the cells it
changes and the rows and columns it adds. Rows its copy lacks are kept, so a
copy made from an older game version does not remove newer rows. These diffs
apply before the explicit patches, in the same mod order, so two mods that each
ship a whole table both keep their changes unless they set the same cell. A
mod's diff and its own patch never conflict with each other.

This reads the stock and each mod's copy through `zfs.dll`, so it needs the
same builds as the plugin. Where `zfs.dll` does not resolve, the log warns
`full copies are not diffed` and the explicit patches still apply.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| galileo.dll | ANSI table cache dispatcher | function entry | 0x29090 |
| galileo.dll | UTF-8 table cache dispatcher | function entry | 0x2a7e0 |
