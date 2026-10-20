# {{name}}

A [DefianceLoader](https://github.com/DefianceLoader/DefianceLoader) plugin in
C++, built against SDK {{sdk_version}} (plugin ABI {{abi}}). `include/` holds
that SDK's headers.

## Build

Install the Visual Studio C++ Build Tools (the Desktop development with C++
workload), then with CMake:

```bat
cmake -S . -B build -A x64
cmake --build build --config Release
```

or without it, `build.cmd`. Either way `build\Release\` then holds
`{{crate}}.dll` and its manifest, `{{crate}}.plugin.json`. Both link the static
runtime (`/MT`), so players need no Visual C++ redistributable.

## Check it without starting the game

The SDK's offline checker loads the plugin against your installed game's DLLs
and reports every site it resolves and every write it asks for:

```bat
<sdk>\bin\defiance-plugin-host.exe build\Release\{{crate}}.dll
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
publish that zip as a GitHub release. Keep `PLUGIN_VERSION` in
`src/plugin.cpp` and the manifest in step.

## Next

- `id` in the manifest and `PLUGIN_ID` in `src/plugin.cpp` must match;
  namespace it by author (`yourname.feature`) before you publish.
- `include/defiance.hpp` holds header-only C++17 helpers over the C headers:
  `defiance::compatible`, `defiance::log`, the service handshake, and
  `defiance::Sites`, which finds patch sites by signature and RTTI through
  Core's `sites` service (`include/defiance_sites.h`), and
  `defiance::Features`, which logs one startup line naming what is active.
  `src/plugin.cpp` uses them all. Each feature has its own setting
  (`example_feature`) and refuses alone when its site is missing: a warning,
  no writes, and `init` still returns 0, so the game runs on. The template
  resolves one RTTI vtable. Replace that lookup with your plugin's sites. The SDK's `examples/vehicle-braking` has a complete hook. `Sites` needs
  `"defiance.core"` 0.9.0 or later in the manifest's `depends` and
  `DEFIANCE_SERVICE_HANDSHAKE()` in one source file; the template has both.
- [Writing a Defiance plugin](https://github.com/DefianceLoader/DefianceLoader/blob/main/docs/plugin-authoring.md)
  covers the manifest, settings, dependencies and failure rules;
  [the plugin API](https://github.com/DefianceLoader/DefianceLoader/blob/main/docs/plugin-api.md)
  every function in the `DefianceApi` table.
