# defiance-sites

Find the native code a plugin hooks by what it looks like, not by where one
build of the game put it.

A site is named by a byte signature (hex, `??` for a wildcarded byte) or by an
MSVC RTTI class name. Each must resolve to exactly one place, so on a build
where a site moved or changed shape the lookup returns an error instead of a
wrong address, and the plugin can refuse that one feature rather than write
into the wrong code.

The same `Image` reads a running module and a DLL mapped from disk, so site
resolution can be tested offline against every build a plugin supports.

```rust
use defiance_sites::{sig, Image, Signature};

const UPDATE: Signature = sig(
    "Unit::update",
    // One alternative per shape the code takes across builds.
    &[("48895c2408 57 4883ec20 488bd9", 0), ("4053 4883ec20 488bd9", 0)],
);

fn resolve(image: &Image) -> Result<usize, String> {
    image.find(&UPDATE) // the site's rva, or why it could not be placed
}
```

What it provides:

- `Signature`, `sig` and `Image::find` / `Image::call`: unique signature
  lookup with per-build alternatives.
- `Image::branch_target`, `Image::rip_target`, `Image::expect`: following
  rel32 branches and RIP-relative operands, and checking a prologue before an
  entry hook copies it.
- `Image::vtable`, `Image::primary_vtable`, `Image::method`: vtables and
  their methods by RTTI class name.
- `Image::function_of`, `Image::calls_to`, `Image::first_call_matching`:
  function bounds from the unwind table, and the direct calls in a range.
- `Image::export`: an exported name's rva, from the export table.
- `pe::map`: a DLL on disk laid out as the OS would map it.
- `decode`: x64 instruction lengths, for relocating the instructions a hook
  displaces.

The crate has no dependencies and holds no knowledge of any game build.

## License

Licensed under either of

- Apache License, Version 2.0
- MIT license

at your option.
