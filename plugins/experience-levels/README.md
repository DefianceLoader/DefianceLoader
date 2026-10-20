# Experience levels

Experimental plugin that lets a squad have more than the stock six experience
levels (`level_0` to `level_5`). Each row of `scripts/species/exp_levels.txt`
may carry extra `level_6`, `level_7`, … columns; a row without them keeps its
six levels, so the count is per row and so per squad type.

The game reads every per-level field (experience thresholds, health, accuracy,
speeds and the rest) through six cell parsers. The plugin keeps each row's
stock six cells where the game checks for exactly six, records the extra cells
beside them, and has each parser append one value per extra level. A row ends
at its first missing or empty extra cell; stat lookups past its end use its
last value. Ammunition damage profiles past the stock levels use the last
stock level's profile.

For a modding example, row references, extra rank assets and current limits,
see [Experience levels in the feature guide](../../docs/features.md#experience-levels).

The plugin is disabled by default. In `DefianceLoader/config/settings.ini`,
set:

```ini
[defiance.experience-levels]
enabled = true
max_levels = 32
```

`max_levels` counts `level_0` and accepts 6 to 64. A row's levels stop at the
first missing or empty `level_N` column, or at `max_levels`. Restart the game.
The startup log should contain
`experience levels installed (logic+<rva>): up to 32 levels per row; meter laid out after Core squad refreshes`, and the
first row with extra levels read logs
`experience levels: first row with extra levels read`.

The squad info panel's experience meter gets one divider per level boundary,
made and spaced for each squad, so no UI script changes are needed. Core owns
the infantry refresh hook and invokes the original before notifying
subscribers; this plugin subscribes once and lays out the meter for infantry
panels only. The plugin requires Core 0.8.0 or later.

New levels need their own rank icons and rank names: `exp_level_6` and later
in the game's textures and in `strres.xml`. Without them the icon and name are
blank. The feature is single-player only.

Build with:

```powershell
mise exec "--" cargo build --release --manifest-path plugins/experience-levels/Cargo.toml
```

The plugin finds the row reader, the cell lookup and the six parsers by
whole-function signatures and hooks them only when all of them match; on any
other code it logs a warning and installs nothing. `cargo test` checks that the
sites resolve in every 2026 build in `bin/` and runs a parser stand-in over
fabricated rows.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| logic.dll | pair row adapter | function entry, call site | 0x384090, 0x384131 |
| logic.dll | triple row adapter | function entry, call site | 0x3845f0, 0x3846c5 |
| logic.dll | float row adapter | function entry, call site | 0x385620, 0x3856f1 |
| logic.dll | int row adapter | function entry, call site | 0x385820, 0x385860 |
| logic.dll | float row adapter, scaled by 10 | function entry, call site | 0x385970, 0x385a41 |
| logic.dll | int row adapter, scaled by 100 | function entry, call site | 0x385b80, 0x385c3e |
| logic.dll | row_reader_add_six_level_column_keys | function entry | 0x3a0830 |

Each row adapter is hooked at its entry and at one call it makes; the first RVA is the entry, the second the call site.
