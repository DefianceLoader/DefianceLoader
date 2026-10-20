"""Skip work whose inputs have not changed since it last succeeded.

A stamp in out/stamps/ records a digest of a job's inputs and of the outputs it
produced. A job reruns when any input changed, any output is missing or was
changed since, or DEFIANCE_NO_STAMP is set. Leaving the outputs untouched when
nothing changed matters beyond the time saved: cargo rebuilds everything that
embeds out/payload* whenever those files are rewritten, even byte-identical.

    python tools/stamp.py assemble      reference payloads and available layouts
    python tools/stamp.py test tools/test_orders.py [args...]
                                        a test, skipped if it passed on these inputs

After assembling, the reference build's payloads (out/payload[-game].{bin,json})
are copied into the tracked tools/variants/reference/, which is what Core, the
injector and the test host embed: a checkout builds without the game's DLLs,
and a patch change shows up as a change to those files. Without the reference
DLLs (`builds.reference()`, bin/gog/2025-12-23/) assembling is skipped and the
committed payloads are used as they are. Available layout variants are refreshed
in base order as part of assembling, with their own input/output stamps.

A test's inputs ([`test_inputs`]) are the script and the tools/ modules it
imports (followed through their imports), the arguments that name files or
folders, its declared extra files, source trees and environment selectors,
everything the native tests load that the build or the game provides
(`TEST_ARTIFACTS`: the assembled and committed payloads, the release DLLs,
executables and manifests, the recorded fixtures, the game DLLs under bin/),
the Python and test packages' versions, DEFIANCE_GAME_DIR and the plugins
installed there. A test that reads something outside those must not be
run through here: it would pass from the cache after that input changed. Only
passes are recorded, and a skipped test says so. The input digest names files
by their path in the checkout and hashes their contents, so a pass holds in any
worktree with the same inputs: passes are kept in the cache every worktree
shares (tools/shared_cache.py), and a new worktree skips what another passed.

`digest` and the stamp helpers are also used by tools/test_variant.py.
"""
import builds
import concurrent.futures
import hashlib
import json
import os
import pathlib
import re
import shared_cache
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
STAMPS = ROOT / "out" / "stamps"
PASSES = shared_cache.directory() / "test-passes"
# Everything the assembly tooling reads: its own modules (the three scripts
# and what they import, including variant.py for tools/test_variant.py), the
# patch sources, the per-build layouts and the reference DLLs. Keep the module
# list in step with their imports; a tool outside it can change freely.
ASSEMBLY_INPUTS = ["tools/build.py", "tools/payload.py", "tools/icon.py", "tools/units.py", "tools/pe.py",
                   "tools/sigs.py", "tools/variant.py", "tools/stamp.py", "tools/builds.py",
                   "patch/**/*.asm", "tools/layouts/*.json",
                   builds.relative(builds.reference().logic), builds.relative(builds.reference().game)]
JOBS = {
    "assemble": {
        "inputs": ASSEMBLY_INPUTS,
        "outputs": ["out/logic.dll", "out/manifest.json", "out/payload.bin", "out/payload.json",
                    "out/payload-game.bin", "out/payload-game.json", "out/units/*"],
        "commands": [["python", "tools/build.py"], ["python", "tools/payload.py"],
                     ["python", "tools/icon.py"], ["python", "tools/units.py"]],
    },
}


# What the cached tests load besides their own code: the assembled and
# committed payloads, the workspace's and the standalone plugins' release
# builds and their manifests, the patch sources and layouts, the recorded
# fixtures, and every game DLL in bin/.
TEST_ARTIFACTS = ["out/logic.dll", "out/manifest.json", "out/payload*.bin", "out/payload*.json",
                  "tools/variants/**/*.bin", "tools/variants/**/*.json",
                  "target/release/*.dll", "target/release/*.exe", "target/release/*.plugin.json",
                  "plugins/*/target/release/*.dll", "plugins/*/*.plugin.json", "out/pickup-rust/**/*.dll",
                  "examples/vehicle-braking/rust/target/*/release/*.plugin.json",
                  "examples/vehicle-braking/cpp/build/Release/*.plugin.json",
                  "patch/**/*.asm", "tools/layouts/*.json", "tools/fixtures/**/*", "bin/**/*.dll"]
# Inputs that only a few native harnesses read directly. Keep these per test so
# a generated binding or manifest change does not invalidate unrelated checks.
TEST_INPUTS = {
    "tools/test_services.py": [
        "examples/services/target/release/defiance_example_counter.dll",
        "examples/services/target/release/defiance_example_counter_user.dll",
        "examples/services/target/release/defiance_example_counter_watch.dll",
        "examples/services/provider/defiance_example_counter.plugin.json",
        "examples/services/consumer/defiance_example_counter_user.plugin.json",
        "examples/services/watch/defiance_example_counter_watch.plugin.json",
    ],
    "tools/test_moving_actions.py": ["out/moving-actions-sites.json", "plugins/moving-actions/Cargo.toml"],
    "tools/test_moving_actions_sync.py": ["out/moving-actions-sync-sites.json"],
    "tools/test_moving_grenades.py": ["out/moving-grenades-sites.json", "plugins/moving-grenades/Cargo.toml"],
}
# SDK smoke builds from these source trees; Git's file list matches the package
# contract and excludes ignored target/ and build/ outputs under the examples.
TEST_SOURCE_TREES = {
    "tools/test_sdk_smoke.py": (
        "crates/api", "crates/sites", "crates/plugin", "examples/vehicle-braking",
        "examples/services", "templates", "schema", "docs",
    ),
}
TEST_ENV = {
    "tools/test_moving_grenades.py": ("MOVING_GRENADES_BUILD",),
}
# Python packages the tests use; a new version reruns them.
TEST_PACKAGES = ["keystone-engine", "capstone", "pefile"]

# File digests by (size, modification time), so the large DLLs are hashed once
# until they change, not once per test.
FILE_CACHE = STAMPS / "files.json"
_file_cache = None


def file_digest(path):
    global _file_cache
    if _file_cache is None:
        try:
            _file_cache = json.loads(FILE_CACHE.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            _file_cache = {}
    stat = path.stat()
    key = path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else path.as_posix()
    mark = f"{stat.st_size}:{stat.st_mtime_ns}"
    entry = _file_cache.get(key)
    if entry and entry[0] == mark:
        return entry[1]
    value = hashlib.sha256(path.read_bytes()).hexdigest()
    _file_cache[key] = [mark, value]
    return value


def save_file_cache():
    if _file_cache is not None:
        # whole-file writes: test-quick runs several stamped tests at once
        shared_cache.write_text(FILE_CACHE, json.dumps(_file_cache, sort_keys=True) + "\n")


def files(patterns):
    found = set()
    for pattern in patterns:
        found.update(p for p in ROOT.glob(pattern) if p.is_file() and "__pycache__" not in p.parts)
    return sorted(found)


def source_tree_files(roots):
    """Git-tracked and non-ignored files under source roots, relative to ROOT."""
    if not roots:
        return []
    result = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--", *roots],
        cwd=ROOT, check=True, capture_output=True,
    )
    paths = (pathlib.PurePosixPath(path.decode("utf-8")).as_posix()
             for path in result.stdout.split(b"\0") if path)
    return sorted(paths)


def digest(patterns, extra=()):
    """One hash over the paths and contents of every matching file (plus any
    extra strings), so an added, removed or edited input changes it."""
    hasher = hashlib.sha256()
    for path in files(patterns):
        hasher.update(path.relative_to(ROOT).as_posix().encode() + b"\0")
        hasher.update(bytes.fromhex(file_digest(path)))
    for text in extra:
        hasher.update(text.encode() + b"\0")
    return hasher.hexdigest()


def fresh(name, key):
    """Whether the stamp `name` holds `key` and its recorded outputs are intact."""
    if os.environ.get("DEFIANCE_NO_STAMP"):
        return False
    path = STAMPS / f"{name}.json"
    try:
        stamp = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    if stamp.get("key") != key:
        return False
    return all((ROOT / out).is_file() and hashlib.sha256((ROOT / out).read_bytes()).hexdigest() == sha
               for out, sha in stamp.get("outputs", {}).items())


def record(name, key, outputs=()):
    STAMPS.mkdir(parents=True, exist_ok=True)
    stamp = {"key": key, "outputs": {path.relative_to(ROOT).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
                                     for path in files(outputs)}}
    (STAMPS / f"{name}.json").write_text(json.dumps(stamp, indent=2) + "\n", encoding="utf-8")


# The reference payloads as assembled, and their tracked copies.
REFERENCE = ROOT / "tools" / "variants" / "reference"
REFERENCE_COPIES = {"out/payload.bin": "logic.bin", "out/payload.json": "logic.json",
                    "out/payload-game.bin": "game.bin", "out/payload-game.json": "game.json"}
REFERENCE_DLLS = [builds.relative(builds.reference().logic), builds.relative(builds.reference().game)]


def sync_reference():
    """Copy the assembled reference payloads and units into
    tools/variants/reference, rewriting only what changed, so cargo does not
    rebuild for identical bytes; a unit no longer assembled is removed."""
    REFERENCE.mkdir(parents=True, exist_ok=True)
    copies = {ROOT / source: REFERENCE / name for source, name in REFERENCE_COPIES.items()}
    units = REFERENCE / "units"
    units.mkdir(exist_ok=True)
    assembled = sorted((ROOT / "out" / "units").glob("*"))
    copies.update({path: units / path.name for path in assembled})
    for stale in set(units.glob("*")) - set(copies.values()):
        stale.unlink()
        print(f"removed {stale.relative_to(ROOT).as_posix()}")
    for source, target in copies.items():
        data = source.read_bytes()
        if not target.is_file() or target.read_bytes() != data:
            target.write_bytes(data)
            print(f"updated {target.relative_to(ROOT).as_posix()}")


def variant_inputs(build):
    """What assembling `build`'s variant reads: the assembly tooling and
    sources, every DLL of its lineage and the units of every layout in it
    (its own included, so an edited or missing unit counts as a change)."""
    lineage = build.lineage()
    return (ASSEMBLY_INPUTS + [builds.relative(path) for base in lineage for path in (base.logic, base.game)]
            + [f"tools/variants/{base.name}/units/*" for base in lineage])


def variant_current(build):
    """Whether `build`'s tracked units are what assembling the current inputs
    produces: its `assemble-variant-<name>` stamp holds their digest."""
    return fresh(f"assemble-variant-{build.name}", digest(variant_inputs(build)))


def refresh_variant(build, require_all):
    """Refresh one layout's units; returns (exit status, output)."""
    lineage = build.lineage()
    missing = [path for base in lineage for path in (base.logic, base.game) if not path.is_file()]
    if missing:
        if require_all:
            raise SystemExit(f"variant {build.name}: {', '.join(builds.relative(p) for p in missing)} missing")
        return 0, f"variant {build.name}: DLL lineage incomplete; using committed units\n"
    if build.hashes_match_layout() is not True:
        return 1, f"variant {build.name}: DLL hashes differ from its layout; refusing\n"
    folder = f"tools/variants/{build.name}/units/*"
    name = f"assemble-variant-{build.name}"
    if fresh(name, digest(variant_inputs(build))):
        return 0, f"variant {build.name}: inputs and units unchanged; skipped\n"
    output = ""
    for command in [[tool, "--layout", build.name] for tool in ("tools/payload.py", "tools/icon.py", "tools/units.py")] \
            + [["tools/variant.py", str(build.layout), str(build.logic), str(build.game)]]:
        result = subprocess.run([sys.executable, *command], cwd=ROOT, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace")
        output += result.stdout
        if result.returncode:
            return result.returncode, output
    if not files([folder]):
        return 1, output + f"variant {build.name}: assembly produced no units; refusing to cache\n"
    # The resolved units are inputs too, so manual edits or missing units
    # cause a refresh rather than passing through a previous stamp.
    record(name, digest(variant_inputs(build)), [folder])
    return 0, output


def refresh_variants(require_all=False):
    """Refresh layouts whose DLL lineage is available; builds without game
    files keep committed units. Explicit `variants` requests require all DLLs.
    A changed output or source invalidates the per-layout cache. Layouts of one
    lineage depth read only shallower layouts' units and write only their own
    out/*-<name> files and units, so each depth runs at once."""
    depths = {}
    for build in builds.with_layouts():
        depths.setdefault(len(build.lineage()), []).append(build)
    for depth in sorted(depths):
        with concurrent.futures.ThreadPoolExecutor(max_workers=len(depths[depth])) as pool:
            results = list(pool.map(lambda build: refresh_variant(build, require_all), depths[depth]))
        for code, output in results:
            print(output, end="", flush=True)
        for code, _ in results:
            if code:
                return code
    return 0


FROM_IMPORT = re.compile(r"^[ \t]*from[ \t]+(\w+)[ \t]+import\b", re.M)
PLAIN_IMPORT = re.compile(r"^[ \t]*import[ \t]+([^\n#]+)", re.M)


def imported_names(source):
    """The top-level module names `source` imports (`import a, b as c`, `from d import e`)."""
    names = FROM_IMPORT.findall(source)
    for group in PLAIN_IMPORT.findall(source):
        names += [part.strip().split()[0].split(".")[0] for part in group.split(",") if part.strip()]
    return names


MENTIONED_TOOL = re.compile(r"tools[/\\\\](\w+)\.py")


def imported_tools(script):
    """`script` and every tools/ module it imports or names (a script it runs as
    `tools/x.py`), followed through theirs."""
    seen, todo = set(), [script]
    while todo:
        path = todo.pop()
        if path in seen or not path.is_file():
            continue
        seen.add(path)
        source = path.read_text(encoding="utf-8", errors="replace")
        for name in imported_names(source) + MENTIONED_TOOL.findall(source):
            module = ROOT / "tools" / f"{name}.py"
            if module.is_file():
                todo.append(module)
    return sorted(seen)


def installed_plugins():
    """The plugin DLLs and manifests installed in DEFIANCE_GAME_DIR, which
    tools/test_vehicle_targeting.py starts; none without a game directory."""
    game = os.environ.get("DEFIANCE_GAME_DIR")
    if not game:
        return []
    import stage
    try:
        directory = stage.plugin_directory(stage.bin_directory(game))
    except (OSError, SystemExit):
        return []
    if not directory.is_dir():
        return []
    return sorted(p for p in directory.iterdir() if p.is_file() and (p.suffix == ".dll" or p.name.endswith(".plugin.json")))


def test_inputs(script, args):
    """The patterns and strings whose digest decides whether a test reruns."""
    script = (ROOT / script).resolve().relative_to(ROOT.resolve()).as_posix()
    patterns = [p.relative_to(ROOT).as_posix() for p in imported_tools(ROOT / script)]
    patterns.extend(TEST_INPUTS.get(script, ()))
    patterns.extend(source_tree_files(TEST_SOURCE_TREES.get(script, ())))
    for arg in args:
        path = ROOT / arg
        if path.is_file():
            patterns.append(pathlib.Path(arg).as_posix())
        elif path.is_dir():
            patterns.append(pathlib.Path(arg).as_posix() + "/**/*")
    from importlib import metadata
    versions = []
    for package in TEST_PACKAGES:
        try:
            versions.append(f"{package}=={metadata.version(package)}")
        except metadata.PackageNotFoundError:
            versions.append(f"{package} absent")
    extra = [script, *args, sys.version, *versions,
             *(f"{var}={os.environ.get(var, '')}" for var in ("DEFIANCE_GAME_DIR", "CARGO_TARGET_DIR")),
             *(f"{var}={os.environ.get(var, '')}" for var in TEST_ENV.get(script, ())),
             *(f"installed {path.name} {file_digest(path)}" for path in installed_plugins())]
    return patterns + TEST_ARTIFACTS, extra


# A test remembers the inputs of its last few passes, so going back to an
# earlier state (another branch) finds it again.
TEST_KEYS_KEPT = 8


def passed_before(name, key):
    if os.environ.get("DEFIANCE_NO_STAMP"):
        return False
    try:
        return key in json.loads((PASSES / f"{name}.json").read_text(encoding="utf-8")).get("passes", [])
    except (OSError, ValueError):
        return False


def record_pass(name, key):
    path = PASSES / f"{name}.json"
    try:
        passes = json.loads(path.read_text(encoding="utf-8")).get("passes", [])
    except (OSError, ValueError):
        passes = []
    passes = [key] + [k for k in passes if k != key][:TEST_KEYS_KEPT - 1]
    shared_cache.write_text(path, json.dumps({"passes": passes}, indent=2) + "\n")


def run_test(script, args):
    patterns, extra = test_inputs(script, args)
    key = digest(patterns, extra)
    save_file_cache()
    name = "test-" + pathlib.Path(script).stem + ("-" + hashlib.sha256("\0".join(args).encode()).hexdigest()[:8] if args else "")
    if passed_before(name, key):
        print(f"{pathlib.Path(script).name}: passed on these inputs before; skipped (DEFIANCE_NO_STAMP=1 runs it)")
        return 0
    result = subprocess.run([sys.executable, script, *args], cwd=ROOT)
    if result.returncode == 0:
        record_pass(name, key)
    return result.returncode


def run(name):
    job = JOBS[name]
    if name == "assemble" and not all((ROOT / dll).is_file() for dll in REFERENCE_DLLS):
        missing = [dll for dll in REFERENCE_DLLS if not (ROOT / dll).is_file()]
        if all((REFERENCE / n).is_file() for n in REFERENCE_COPIES.values()):
            print(f"assemble: {', '.join(missing)} not present; using the committed payloads in "
                  "tools/variants/reference")
            return refresh_variants()
        print(f"assemble: {', '.join(missing)} not present and no committed payloads", file=sys.stderr)
        return 1
    key = digest(job["inputs"])
    if fresh(name, key):
        print(f"{name}: inputs unchanged since the last run; skipped (DEFIANCE_NO_STAMP=1 forces it)")
    else:
        for command in job["commands"]:
            result = subprocess.run([sys.executable if command[0] == "python" else command[0], *command[1:]], cwd=ROOT)
            if result.returncode:
                return result.returncode
        record(name, key, job["outputs"])
    if name == "assemble":
        sync_reference()
        return refresh_variants()
    return 0


if __name__ == "__main__":
    if len(sys.argv) >= 3 and sys.argv[1] == "test":
        sys.exit(run_test(sys.argv[2], sys.argv[3:]))
    if len(sys.argv) != 2 or sys.argv[1] not in JOBS:
        raise SystemExit(__doc__)
    code = run(sys.argv[1])
    save_file_cache()
    sys.exit(code)
