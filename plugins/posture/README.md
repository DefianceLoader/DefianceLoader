# Posture

Gives selected soldiers their own standing, crouching or prone posture instead of changing the whole squad. Requires selection. Core's patch service installs this feature's logic.dll unit for the running build.

## Patched places

Every place this plugin writes in game code, so a player or another author can find overlaps between plugins; [docs/hooked-sites.md](../../docs/hooked-sites.md) lists every plugin's places together. RVAs are image-relative on GOG 2026-10-07; the plugin finds each place at startup on every build it supports. A *function entry* means the plugin owns the function's entry, so another plugin hooking the same function chains through it; a *call site* means it owns one call instruction, not the callee; a *byte patch* rewrites instructions in place; a *vtable slot* replaces one method pointer.

| Module | Place | Kind | RVA (GOG 2026-10-07) |
| --- | --- | --- | --- |
| logic.dll | ai_human_move_state_construct | byte patch | 0xd8326 |
| logic.dll | ai_human_move_state_handle_empty_pending_list | byte patch | 0xd9db9 |
| logic.dll | `AiUtilsImpl::vfunc_14` | byte patch | 0x1174e3 |
| logic.dll | `AiUtilsImpl::vfunc_15` | byte patch | 0x1174f3 |
| logic.dll | `AiUtilsImpl::vfunc_90` | byte patch at entry | 0x118cd0 |
| logic.dll | lie-down gate | byte patch at entry | 0x2bebe0 |
| logic.dll | stand-up gate | byte patch at entry | 0x2bec40 |
| logic.dll | posture command (`Func_impl` lambda `vfunc_2`) | byte patch | 0x330349, 0x330350 |
| logic.dll | FUN_180454a50 | byte patch | 0x454ac5, 0x454af1 |
