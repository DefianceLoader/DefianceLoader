# Supply radius

Experimental plugin that gives each supply vehicle its own ammo, fuel and
spare parts radius. Stock, every ammo and fuel supplier shares one global
radius and every spares supplier uses a fixed 20.

A row of `scripts/species/cars.xml`, `tanks.xml` or `helicopters.xml` may add
any of these columns:

| Column | Radius of |
|---|---|
| `supply_radius_ammo` | the ammo resupply area |
| `supply_radius_fuel` | the refuel area |
| `supply_radius_spares` | the spare parts area |

Each vehicle's radius comes from, in order:

1. its row's column, when the cell holds a number above 0;
2. the matching `settings.ini` default, when it is above 0;
3. the stock radius.

An empty cell, or 0, falls through to the next source. A cell that is not a
finite number of at least 0 is ignored with a warning.

The plugin is disabled by default. In `DefianceLoader/config/settings.ini`,
set:

```ini
[defiance.supply-radius]
enabled = true
; 0 keeps the stock radius
default_ammo = 0
default_fuel = 0
default_spares = 0
```

Restart the game. The startup log should contain
`supply radius installed (logic+<rva>): species columns, no defaults`, and the
first supply check for each species and supply logs where its radius came
from, for example
`supply radius: species 0x… fuel radius 35 from its species column`.

The feature is single-player only: the multiplayer guard refuses to go online
while it is enabled.

Build with:

```powershell
mise exec "--" cargo build --release --manifest-path plugins/supply-radius/Cargo.toml
```

The plugin finds the species row reader, the cell lookup and the five supply
facet entries by whole-function signatures and hooks them only when all of
them match; on any other code it logs a warning and installs nothing. `cargo
test` checks that the sites resolve in every 2026 build in `bin/` and runs the
column reader and radius choice over fabricated rows and facets.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| logic.dll | ammo_recharger_facet_rebuild_candidate_vector (ammo query) | function entry | 0x120470 |
| logic.dll | ammo_recharger_facet_rebuild_associated_object (ammo visual) | function entry | 0x120610 |
| logic.dll | refueller refresh | function entry | 0x362710 |
| logic.dll | refueller_facet_rebuild_associated_object (fuel visual) | function entry | 0x362a30 |
| logic.dll | species row reader | function entry | 0x3ba140 |
| logic.dll | spares query | function entry, byte patch | 0x43d610, 0x43d6b7 |

The spares query's byte patch makes its radius load read the per-species radius (`movss xmm2, [rdi+0x5c]`).
