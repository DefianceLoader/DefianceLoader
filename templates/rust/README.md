# {{name}}

A [DefianceLoader](https://github.com/DefianceLoader/DefianceLoader) plugin in
Rust, built against the `defiance-plugin` SDK {{sdk_version}} (plugin ABI
{{abi}}).

## Build

Install Rust with the `x86_64-pc-windows-msvc` toolchain and the Visual Studio
C++ Build Tools, then:

```bat
cargo build --release
```

`target\release\` then holds `{{crate}}.dll` and its manifest,
`{{crate}}.plugin.json`.

## Check it without starting the game

The SDK's offline checker loads the plugin against your installed game's DLLs
and reports every site it resolves and every write it asks for:

```bat
<sdk>\bin\defiance-plugin-host.exe target\release\{{crate}}.dll
```

## Install

Close the game and copy both files into `<game>\DefianceLoader\plugins\`, or
run `package.ps1` and extract `dist\{{name}}-<version>.zip` into the game
folder. The loader writes the plugin's settings to
`DefianceLoader\config\{{name}}.ini` on the next start, and logs its state in
`DefianceLoader\logs\defiance-loader.log`.

## Release

`.github/workflows/build.yml` builds the plugin on every push, checks the
manifest against `schema/plugin.schema.json`, and uploads the release zip as
an artifact. Push a tag `v<version>` matching the manifest's `version` to
publish that zip as a GitHub release. Keep the `version` in `Cargo.toml` and
the manifest in step; `src/lib.rs` reads it from Cargo.

## Next

- `id` in the manifest and `ID` in `src/lib.rs` must match; namespace it by
  author (`yourname.feature`) before you publish.
- `src/lib.rs` shows the shape every plugin here follows. `defiance-plugin`
  re-exports `defiance-api` and `defiance-sites`. Each feature has its own
  setting (`example_feature`) and refuses alone when its site is missing,
  and `startup::Features` logs one line naming what is active.
  Core's sites service (`services::sites`) finds patch sites by signature
  and RTTI in the running game; the template resolves one RTTI vtable. It
  needs `defiance.core` in the manifest's `depends` and
  `service_handshake!`, which the template has. Replace that lookup with
  your plugin's sites. The SDK's `examples/vehicle-braking` has a
  complete hook with a patch contract.
- [Writing a Defiance plugin](https://github.com/DefianceLoader/DefianceLoader/blob/main/docs/plugin-authoring.md)
  covers the manifest, settings, dependencies and failure rules;
  [the plugin API](https://github.com/DefianceLoader/DefianceLoader/blob/main/docs/plugin-api.md)
  every function in the `Api` table.
