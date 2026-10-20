"""Build the plugin SDK zip: what an author needs to build a plugin outside
this repository.

    python tools/package_sdk.py [--out out/release/defiance-plugin-sdk-<ver>.zip]
                                [--host-exe target/release/defiance-plugin-host.exe]
                                [--sig-exe target/release/defiance-sig.exe]

The zip holds one folder, defiance-plugin-sdk-<ver>/, with

    README.md                       where to start
    CHANGELOG.md                    crates/api/CHANGELOG.md
    include/defiance.h              the C/C++ ABI header
    include/defiance_sites.h        Core's sites service for C/C++
    include/defiance.hpp            header-only C++17 helpers over both
    schema/plugin.schema.json       the sidecar manifest's JSON Schema
    docs/                           the author guide, API reference, compatibility policy
    examples/vehicle-braking/       the paired Rust and C++ examples
    examples/services/              DLLs sharing a service (Rust)
    bin/defiance-plugin-host.exe    the offline plugin checker and project scaffolder
                                    (tools/plugin-host)
    bin/defiance-sig.exe            the signature tool (tools/sig)

The SDK version is `defiance-api`'s version (docs/compatibility.md). The
examples are rewritten to stand alone: the Rust examples depend on
`defiance-plugin` from crates.io at that version, and the C++ example includes
the zip's `include/`. A relative Markdown link to a file the zip does not hold
becomes a link to that file on the public repository, so every link in the
zip resolves. Files git ignores (build output) are never packaged, except the
two tools in bin/, which `cargo build --release` must have built first.
"""
import argparse
import io
import pathlib
import re
import subprocess
import sys
import tomllib
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
PUBLIC_BLOB = "https://github.com/DefianceLoader/DefianceLoader/blob/main/"
# The offline checker and scaffolder docs/plugin-authoring.md documents, as
# the workspace release build writes it, and its path in the SDK.
HOST_EXE = ROOT / "target/release/defiance-plugin-host.exe"
HOST_EXE_SDK = "bin/defiance-plugin-host.exe"
# The signature tool authors use to write and check `sites` signatures.
SIG_EXE = ROOT / "target/release/defiance-sig.exe"
SIG_EXE_SDK = "bin/defiance-sig.exe"

# (source in the repository, path in the SDK). A directory takes every
# committed file below it except EXAMPLE_SKIP.
CONTENTS = [
    ("crates/api/CHANGELOG.md", "CHANGELOG.md"),
    ("crates/api/include/defiance.h", "include/defiance.h"),
    ("crates/api/include/defiance_sites.h", "include/defiance_sites.h"),
    ("crates/api/include/defiance.hpp", "include/defiance.hpp"),
    ("schema/plugin.schema.json", "schema/plugin.schema.json"),
    ("docs/plugin-authoring.md", "docs/plugin-authoring.md"),
    ("docs/plugin-api.md", "docs/plugin-api.md"),
    ("docs/game-symbols.md", "docs/game-symbols.md"),
    ("docs/hooked-sites.md", "docs/hooked-sites.md"),
    ("docs/compatibility.md", "docs/compatibility.md"),
    ("examples/vehicle-braking", "examples/vehicle-braking"),
    ("examples/services", "examples/services"),
]
# The lockfile pins the path dependency; Cargo writes a fresh one.
EXAMPLE_SKIP = {"Cargo.lock"}
# A Rust example's path dependency on the plugin SDK, made a crates.io one.
PLUGIN_FROM_CRATES_IO = (r'defiance-plugin = \{ path = "[^"]*" \}', 'defiance-plugin = "{version}"')
# Text rewrites per SDK path, applied in order: (pattern, replacement).
REWRITES = {
    "examples/vehicle-braking/cpp/build.cmd": [
        (r"\.\.\\\.\.\\\.\.\\crates\\api\\include", r"..\\..\\..\\include"),
    ],
    "examples/vehicle-braking/cpp/CMakeLists.txt": [
        (r"\$\{CMAKE_CURRENT_SOURCE_DIR\}/\.\./\.\./\.\./crates/api/include",
         "${CMAKE_CURRENT_SOURCE_DIR}/../../../include"),
    ],
    "examples/vehicle-braking/rust/Cargo.toml": [PLUGIN_FROM_CRATES_IO],
    "examples/services/provider/Cargo.toml": [PLUGIN_FROM_CRATES_IO],
    "examples/services/consumer/Cargo.toml": [PLUGIN_FROM_CRATES_IO],
    "examples/services/watch/Cargo.toml": [PLUGIN_FROM_CRATES_IO],
}
# Where a repository file the SDK also holds lives in it, for link rewriting.
MOVED = {source: target for source, target in CONTENTS}

README = """# Defiance plugin SDK {version}

Everything needed to build a DefianceLoader plugin in Rust or C++ without
cloning the loader's repository. SDK {version} targets plugin ABI {abi}.

- Start a project with `bin\\defiance-plugin-host.exe new my-plugin --lang rust`
  (or `--lang cpp`): it writes a plugin that builds, packages and releases as
  written. Then read [the author guide](docs/plugin-authoring.md) and the paired
  [Rust and C++ vehicle braking examples](examples/vehicle-braking/README.md).
  [DLLs sharing a service](examples/services/README.md) shows one plugin
  offering a versioned function table to others.
- C and C++: include [`include/defiance.h`](include/defiance.h), and
  [`include/defiance_sites.h`](include/defiance_sites.h) to find patch sites
  by signature and RTTI. C++ can include
  [`include/defiance.hpp`](include/defiance.hpp) instead: header-only C++17
  helpers (ABI check, service handshake, typed sites calls) over both.
  `bin\\defiance-sig.exe` writes and checks those signatures against your
  game DLLs.
- Rust: depend on `defiance-api = "{version}"`, and on
  `defiance-plugin = "{version}"` for the Rust SDK (typed config, service
  lookups, panic reporting; each a convenience over a C call). The crates
  are not on crates.io yet: take them from the public repository with a
  `[patch.crates-io]` entry (see "Rust crates" in
  [the author guide](docs/plugin-authoring.md#rust-crates)).
- Check a built plugin against your own game DLLs without starting the game:
  `bin\\defiance-plugin-host.exe PLUGIN.dll` (see "Test offline" in
  [the author guide](docs/plugin-authoring.md#test-offline)).
- Manifests: point `"$schema"` at
  [`schema/plugin.schema.json`](schema/plugin.schema.json) (or its public URL,
  {schema_url}) for editor completion and validation.
- What stays stable across loader and game updates:
  [compatibility](docs/compatibility.md). Changes: [CHANGELOG](CHANGELOG.md).
"""


def sdk_version():
    """`defiance-api`'s version, which is the SDK's."""
    with open(ROOT / "crates/api/Cargo.toml", "rb") as manifest:
        return tomllib.load(manifest)["package"]["version"]


def abi_version():
    """The ABI `defiance.h` declares."""
    header = (ROOT / "crates/api/include/defiance.h").read_text(encoding="utf-8")
    return re.search(r"#define DEFIANCE_ABI_VERSION (\d+)", header).group(1)


def schema_url():
    schema = (ROOT / "schema/plugin.schema.json").read_text(encoding="utf-8")
    return re.search(r'"\$id": "([^"]+)"', schema).group(1)


def committed(path):
    """The files git tracks or would track at or below `path`, relative to the
    root, sorted."""
    listed = subprocess.run(["git", "ls-files", "-z", "--cached", "--others",
                             "--exclude-standard", "--", path], cwd=ROOT,
                            check=True, capture_output=True).stdout
    return sorted(name for name in listed.decode("utf-8").split("\0") if name)


def sdk_files():
    """(repository path, SDK path) for every packaged file."""
    files = []
    for source, target in CONTENTS:
        names = committed(source)
        if not names:
            raise SystemExit(f"package_sdk: {source} is not committed")
        for name in names:
            if pathlib.PurePosixPath(name).name in EXAMPLE_SKIP:
                continue
            files.append((name, target + name[len(source):]))
    return files


def sdk_path_of(repo_path):
    """Where the repository file `repo_path` lives in the SDK, or None."""
    for source, target in MOVED.items():
        if repo_path == source or repo_path.startswith(source + "/"):
            return target + repo_path[len(source):]
    return None


LINK = re.compile(r"\]\(([^)\s#]+)(#[^)\s]*)?\)")


def rewrite_links(text, repo_path, sdk_path):
    """Point each relative link in the Markdown file at its SDK copy, or at the
    public repository when the SDK does not hold it."""
    repo_dir = pathlib.PurePosixPath(repo_path).parent
    sdk_dir = pathlib.PurePosixPath(sdk_path).parent

    def relink(match):
        target, anchor = match.group(1), match.group(2) or ""
        if re.match(r"[a-z]+:", target) or target.startswith("/"):
            return match.group(0)
        resolved = normalise(repo_dir / target)
        inside = sdk_path_of(resolved)
        if inside is None:
            return f"]({PUBLIC_BLOB}{resolved}{anchor})"
        return f"]({relative(sdk_dir, inside)}{anchor})"

    return LINK.sub(relink, text)


def normalise(path):
    parts = []
    for part in path.parts:
        if part == "..":
            parts.pop()
        elif part != ".":
            parts.append(part)
    return "/".join(parts)


def relative(start, target):
    start_parts = [p for p in start.parts if p != "."]
    target_parts = target.split("/")
    common = 0
    while (common < min(len(start_parts), len(target_parts))
           and start_parts[common] == target_parts[common]):
        common += 1
    return "/".join([".."] * (len(start_parts) - common) + target_parts[common:])


def build(out, host_exe=HOST_EXE, sig_exe=SIG_EXE):
    version = sdk_version()
    for exe in (host_exe, sig_exe):
        if not exe.is_file():
            raise SystemExit(f"package_sdk: {exe} is missing; run `cargo build --release` first")
    folder = f"defiance-plugin-sdk-{version}/"
    out.parent.mkdir(parents=True, exist_ok=True)
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", zipfile.ZIP_DEFLATED) as package:
        readme = README.format(version=version, abi=abi_version(), schema_url=schema_url())
        package.writestr(folder + "README.md", readme)
        for repo_path, sdk_path in sdk_files():
            data = (ROOT / repo_path).read_bytes()
            if sdk_path.endswith(".md"):
                data = rewrite_links(data.decode("utf-8"), repo_path, sdk_path).encode("utf-8")
            for pattern, replacement in REWRITES.get(sdk_path, []):
                text, count = re.subn(pattern, replacement.replace("{version}", version),
                                      data.decode("utf-8"))
                if count == 0:
                    raise SystemExit(f"package_sdk: {repo_path} no longer matches {pattern}")
                data = text.encode("utf-8")
            package.writestr(folder + sdk_path, data)
        package.write(host_exe, folder + HOST_EXE_SDK)
        package.write(sig_exe, folder + SIG_EXE_SDK)
    out.write_bytes(buffer.getvalue())
    return out


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--out", type=pathlib.Path, default=None)
    parser.add_argument("--host-exe", type=pathlib.Path, default=HOST_EXE)
    parser.add_argument("--sig-exe", type=pathlib.Path, default=SIG_EXE)
    args = parser.parse_args(argv)
    out = args.out or ROOT / "out/release" / f"defiance-plugin-sdk-{sdk_version()}.zip"
    print(f"sdk {build(out, args.host_exe, args.sig_exe)}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
