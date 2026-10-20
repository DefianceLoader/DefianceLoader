"""Shipped plugins build on the public SDK crates, not on Core's internals.

A plugin under `plugins/` may list `defiance-core` as a build or runtime
dependency only when it is on `ALLOWED` below, with the reason it needs Core;
an entry whose plugin no longer lists Core fails too, so the list stays
minimal. Dev-dependencies are exempt: the site tests read the per-build
reference DLLs in `bin/` through `defiance_core::sites::reference`, which is a
repository fixture, not something a plugin ships with.

`defiance-feature-sdk` pulls Core in as well, and exists for the internal
patch units, so a plugin that lists it must use `units` or
`export_unit_patch_contract!`; everything else it offers is in
`defiance-plugin`.

Reads only `Cargo.toml` and source files, so it needs no stamp.
"""
import pathlib
import sys
import tempfile
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent

# Plugins that depend on defiance-core, each with the reason.
ALLOWED = {
    "core": "it is Core: the unit engine, installer and per-build tables themselves",
    "diagnostics": "its probes parse JSON config and hash modules with Core's json and sha256",
}

UNIT_USES = ("defiance_feature_sdk::units", "export_unit_patch_contract!")


def runtime_dependencies(manifest):
    """Names in the manifest's normal and build dependency tables, including
    target-specific ones; dev-dependencies are left out."""
    tables = [manifest.get("dependencies", {}), manifest.get("build-dependencies", {})]
    for target in manifest.get("target", {}).values():
        tables += [target.get("dependencies", {}), target.get("build-dependencies", {})]
    return {name for table in tables for name in table}


def problems(plugins, allowed):
    found = []
    seen = set()
    for path in sorted(plugins.glob("*/Cargo.toml")):
        name = path.parent.name
        seen.add(name)
        deps = runtime_dependencies(tomllib.loads(path.read_text(encoding="utf-8")))
        if "defiance-core" in deps and name not in allowed:
            found.append(f"{name} depends on defiance-core; use defiance-sites/defiance-plugin, "
                         "or add it to ALLOWED with the reason")
        if "defiance-core" not in deps and name in allowed:
            found.append(f"{name} no longer depends on defiance-core; remove it from ALLOWED")
        if "defiance-feature-sdk" in deps:
            source = "".join(p.read_text(encoding="utf-8") for p in path.parent.glob("src/**/*.rs"))
            if not any(use in source for use in UNIT_USES):
                found.append(f"{name} depends on defiance-feature-sdk without using its units; "
                             "use defiance-plugin")
    found += [f"{name} is in ALLOWED but has no plugins/{name}/Cargo.toml"
              for name in sorted(set(allowed) - seen)]
    return found


failures = 0


def check(label, ok):
    global failures
    print(f"{'PASS' if ok else 'FAIL'}  {label}")
    failures += not ok


# The checks themselves, against a scratch plugins folder.
with tempfile.TemporaryDirectory(prefix="defiance-plugin-deps-") as temp:
    plugins = pathlib.Path(temp).resolve()

    def plugin(name, cargo, source=""):
        (plugins / name / "src").mkdir(parents=True, exist_ok=True)
        (plugins / name / "Cargo.toml").write_text(cargo, encoding="utf-8")
        (plugins / name / "src" / "lib.rs").write_text(source, encoding="utf-8")

    core = '[dependencies]\ndefiance-core = { path = "x" }\n'
    plugin("listed", core)
    plugin("tests-only", '[dev-dependencies]\ndefiance-core = { path = "x" }\n')
    check("an allowlisted and a dev-only Core dependency pass", problems(plugins, {"listed": ""}) == [])
    plugin("unlisted", core)
    check("an unlisted Core dependency fails", len(problems(plugins, {"listed": ""})) == 1)
    plugin("unlisted", '[build-dependencies]\ndefiance-core = { path = "x" }\n')
    check("a Core build dependency counts", len(problems(plugins, {"listed": ""})) == 1)
    plugin("unlisted", '[dependencies]\ndefiance-sites = { path = "x" }\n')
    check("a stale allowlist entry fails", len(problems(plugins, {"listed": "", "unlisted": ""})) == 1)
    check("an allowlist entry with no plugin fails", len(problems(plugins, {"listed": "", "gone": ""})) == 1)
    sdk = '[dependencies]\ndefiance-feature-sdk = { path = "x" }\n'
    plugin("units", sdk, "defiance_feature_sdk::export_unit_patch_contract!(UNITS);")
    check("feature-sdk for its units passes", problems(plugins, {"listed": ""}) == [])
    plugin("services", sdk, "defiance_feature_sdk::service_handshake!();")
    check("feature-sdk without units fails", len(problems(plugins, {"listed": ""})) == 1)

# The repository's own plugins.
found = problems(ROOT / "plugins", ALLOWED)
for line in found:
    print(f"      {line}")
check("shipped plugins depend on Core only where ALLOWED says why", found == [])

sys.exit(1 if failures else 0)
