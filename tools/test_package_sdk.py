"""Check the plugin SDK zip `tools/package_sdk.py` builds stands alone: the
expected files are there, every relative Markdown link and manifest `$schema`
resolves inside it, no example still reaches into the repository, and
`bin/` holds the plugin host and signature tool `cargo build --release`
built."""
import json
import pathlib
import re
import sys
import tempfile
import tomllib
import zipfile

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import package_sdk  # noqa: E402

EXPECTED = [
    "README.md",
    "CHANGELOG.md",
    "include/defiance.h",
    "include/defiance_sites.h",
    "include/defiance.hpp",
    "schema/plugin.schema.json",
    "docs/plugin-authoring.md",
    "docs/plugin-api.md",
    "docs/game-symbols.md",
    "docs/hooked-sites.md",
    "docs/compatibility.md",
    "examples/vehicle-braking/README.md",
    "examples/vehicle-braking/rust/Cargo.toml",
    "examples/vehicle-braking/rust/src/lib.rs",
    "examples/vehicle-braking/rust/src/sites.rs",
    "examples/vehicle-braking/rust/src/detour.rs",
    "examples/vehicle-braking/cpp/build.cmd",
    "examples/vehicle-braking/cpp/CMakeLists.txt",
    "examples/vehicle-braking/cpp/src/plugin.cpp",
    "examples/services/README.md",
    "examples/services/Cargo.toml",
    "examples/services/contract/src/lib.rs",
    "examples/services/provider/src/lib.rs",
    "examples/services/consumer/src/lib.rs",
    "examples/services/watch/src/lib.rs",
    package_sdk.HOST_EXE_SDK,
    package_sdk.SIG_EXE_SDK,
]
# The Rust example plugins, each of which depends on defiance-plugin from crates.io.
RUST_PLUGINS = [
    "examples/vehicle-braking/rust/Cargo.toml",
    "examples/services/provider/Cargo.toml",
    "examples/services/consumer/Cargo.toml",
    "examples/services/watch/Cargo.toml",
]


def main():
    version = package_sdk.sdk_version()
    with tempfile.TemporaryDirectory() as temp:
        out = pathlib.Path(temp).resolve() / "sdk.zip"
        package_sdk.build(out)
        with zipfile.ZipFile(out) as package:
            names = package.namelist()
            folder = f"defiance-plugin-sdk-{version}/"
            assert all(name.startswith(folder) for name in names), names
            files = {name[len(folder):]: package.read(name) for name in names}

    problems = [f"missing {path}" for path in EXPECTED if path not in files]
    problems += [f"{path} should not ship" for path in files
                 if pathlib.PurePosixPath(path).name == "Cargo.lock"]
    for sdk_path, built in ((package_sdk.HOST_EXE_SDK, package_sdk.HOST_EXE),
                            (package_sdk.SIG_EXE_SDK, package_sdk.SIG_EXE)):
        shipped = files.get(sdk_path)
        if shipped is not None and shipped != built.read_bytes():
            problems.append(f"{sdk_path} differs from {built}")
    for path, data in files.items():
        if path.startswith("bin/"):
            continue
        text = data.decode("utf-8")
        here = pathlib.PurePosixPath(path).parent
        if re.search(r"crates[\\/]", text) and path.startswith("examples/"):
            problems.append(f"{path} still refers to the repository's crates/")
        if path.endswith(".md"):
            for target in package_sdk.LINK.findall(text):
                link = target[0]
                if re.match(r"[a-z]+:", link):
                    continue
                if package_sdk.normalise(here / link) not in files:
                    problems.append(f"{path}: link {link} leaves the SDK")
        if path.endswith(".plugin.json"):
            schema = json.loads(text).get("$schema")
            if schema is None:
                problems.append(f"{path} has no $schema")
            elif package_sdk.normalise(here / schema) not in files:
                problems.append(f"{path}: $schema {schema} leaves the SDK")

    for manifest in RUST_PLUGINS:
        dependency = tomllib.loads(files[manifest].decode("utf-8"))["dependencies"].get("defiance-plugin")
        if dependency != version:
            problems.append(f"{manifest} depends on {dependency!r}, not defiance-plugin {version} from crates.io")

    for problem in problems:
        print(f"sdk: {problem}")
    if problems:
        return 1
    print(f"sdk: {len(files)} files in defiance-plugin-sdk-{version}, all links resolve")
    return 0


if __name__ == "__main__":
    sys.exit(main())
