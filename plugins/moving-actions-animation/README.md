# Moving-action animation sampler (experimental)

This plugin keeps a lower-body locomotion pose during standing grenade throws
and weapon changes. It finds its hooked samplers, the animation update, the
quaternion helper and the two facet vtables by signature and RTTI in the loaded
`logic.dll` ([`src/sites.rs`](src/sites.rs)), and checks each entry and the
HumanAnimationFacet layout before hooking. Its sites test resolves every site
uniquely on the six 2026 snapshots in `bin/` and proves they equal
the addresses the plugin used before. The December 2025 builds have an older
facet layout, so they are refused. A site that does not resolve, or a changed
entry or layout, logs a warning ("not a supported build") and hooks nothing;
if the loader refuses any hook, the plugin removes the hooks it installed
before it. It depends on
`defiance.moving-actions`; both are off by default (set `enabled = true` in
each one's section of `DefianceLoader/config/settings.ini`) and a full game
restart is required.

The native update and key samplers always run. During the update scope, the
plugin checks action, posture, chassis ownership, movement state, animation
geometry, and stock clip shape. It overlays only thigh, calf, foot, and toe
position/rotation tracks for throw (`0x17`, `0x2b`) and weapon change (`0x18`).
Action timing, root/upper-body tracks, events, timers, and navigation remain
native. The run gait is baked, so cadence does not adapt to speed; start/end
transitions and non-standing actions remain visual limitations.

Stage/package builds derive five private runtime resources from the installed
game's `basis.pak` and `patch_*.pak` files and place them under
`<game>/mods/defiance_moving_actions/assets/`. The companion mod also includes
`sources.json` with source archive/member hashes and output hashes. Its assets
are custom plugin data; the builder never overrides the game's stock action
clips. The plugin reads and validates these files at initialization. The PAK
password is supplied through `DEFIANCE_PAK_PASSWORD` when the installed
archives are encrypted. A manual build can be made with:

```powershell
mise exec -- python tools/package_moving_actions_animation.py --game "C:\Games\Defiance"
```

For fixture/native harnesses, `MOVING_ACTIONS_ANIMATION_ASSET_DIR` can point at
the generated companion `assets` directory.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| logic.dll | human_animation_update (`HumanAnimationFacet` update) | function entry | 0x2c4240 |
| logic.dll | position key sampler | function entry | 0x43a2f0 |
| logic.dll | rotation key sampler | function entry | 0x43a4f0 |
