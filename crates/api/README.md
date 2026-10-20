# defiance-api

The plugin ABI of [DefianceLoader](https://github.com/DefianceLoader/DefianceLoader),
the mod loader for Defiance: the `#[repr(C)]` `Plugin` descriptor a plugin
exports and the `Api` table its `init` receives. The crate's version is the
plugin SDK's version; each release names the plugin ABI it targets.

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
defiance-api = "0.1"
```

C and C++ plugins use `include/defiance.h`, which ships in this crate and in
the plugin SDK zip attached to every loader release, and mirrors these
definitions byte for byte.

- [Writing a plugin](https://github.com/DefianceLoader/DefianceLoader/blob/main/docs/plugin-authoring.md)
- [API reference](https://github.com/DefianceLoader/DefianceLoader/blob/main/docs/plugin-api.md)
- [Compatibility and versioning](https://github.com/DefianceLoader/DefianceLoader/blob/main/docs/compatibility.md)
- [Changelog](https://github.com/DefianceLoader/DefianceLoader/blob/main/crates/api/CHANGELOG.md)

Licensed under either of MIT or Apache-2.0, at your option.
