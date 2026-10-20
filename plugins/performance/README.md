# Performance

Performance tuning for the engine's render and main-thread hot spots. Each module replaces one engine routine with one that computes the same result for less work, or relaxes one engine choice; none changes what the simulation computes. Settings live in `[defiance.performance]` and are read at startup.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| world2.dll | matrix4_inverse | function entry | 0xdaeb0 |
| world2.dll | `GrassRenderer::vfunc_5` | call site | 0x112ff2 |
| world2.dll | `SceneViewImpl::vfunc_3` | call site | 0x191e91 |
| world2.dll | scene_view_collect_and_submit_render_items | call site | 0x19421b, 0x1947f2 |
| world2.dll | build_shadow_caster_cascade_projections | mid-function hook | 0x195eca, 0x1960f9 |
| world2.dll | render_shadow_map_pass | mid-function hook | 0x196f1d |
| world2.dll | fit_shadow_cascade_projection_to_casters | byte patch | 0x199342 |
| world2.dll | fit_shadow_cascade_projection_to_casters (only with `shadow_stable = stable`) | function entry | 0x199140 |
| world2.dll | build_shadow_caster_cascade_projections (only when `shadow_small_casters` is not `engine`) | mid-function hook | 0x196184 |
| logic.dll | `TreeMgrFacet::vfunc_10` (only when `tree_sway` is not `engine`) | function entry | 0x4843e0 |
| logic.dll | `LivingTreeAnimation::vfunc_2` (only when `tree_sway` is not `engine`) | function entry | 0x481d00 |
| logic.dll | `TreeAnimationFacet::vfunc_10` (only when `tree_sway` is not `engine`) | function entry | 0x482b20 |
| galileo.dll | main-thread `SetThreadAffinityMask` call, replaced with a 6-byte no-op (only when `main_thread_cpus` is not `engine`) | byte patch | 0x1d880 on GOG 2026-09-14 |

The first seven rows apply with default settings; the rest only with the setting named.
