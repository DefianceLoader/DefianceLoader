"""Stage the loader and its plugins into the game directory, or take them out.

The loader is a proxy DLL: it is placed beside `trm.exe` under the name of a
system DLL the game imports (`dxgi.dll` by default). Plugin discovery follows
the same rules as the runtime: `root/plugins`, where `root` comes from the
bootstrap `root` key (default `../DefianceLoader`, resolved against bin), or the
legacy unsectioned `plugins` key when present, resolved against bin exactly as
before. Relative paths are resolved against bin, not the working directory.

It also stages the standalone plugins from their own workspaces,
and, when the game directory holds the PAKs, derives and writes the companion
mods (`COMPANION_MODS`: squad scrolling, unit inspection and moving-action
animation data). Uninstall removes them, again only when they
are recognised as ours.

It never writes, moves or deletes configuration or logs.

It never touches a file it did not write: the proxy is recognised by a string
the loader carries, and an existing foreign DLL of the same name is moved aside
to `<name>.defiance-backup` first, and put back on uninstall.

The injector EXE (`defiance-pickup-inject.exe`) and the host DLL it loads
(`defiance_loader.dll`) are staged into bin too, so either startup method can
be tried without restaging. The injector writes its own INI on first run, and
reports the running host instead of loading a second one when the proxy has
already started it.

    python tools/stage.py --game "C:\\Games\\...\\bin"
    python tools/stage.py --game "..." --dry-run
    python tools/stage.py --game "..." --uninstall
    python tools/stage.py --plugins-only --extra plugins/some-plugin:some_plugin_dll_stem
    python tools/stage.py --build --only expanded-ammo-menu core

`--only` stages just the named plugins (and their manifests), without the
proxy, the companions or any other plugin; with `--build` it builds only
their workspaces first. A plugin whose manifest does not set `hot_reload` is
loaded in place, so its DLL cannot be replaced while the game runs; the
copy then stops with that reason.

`--game` may be left out if DEFIANCE_GAME_DIR is set; it may be repeated to
stage into several installs. Without `--game`, every directory in
DEFIANCE_EXTRA_GAME_DIRS (separated by `os.pathsep`) is staged after
DEFIANCE_GAME_DIR, so one run keeps a GOG and a Steam install in step. Other
tools read only DEFIANCE_GAME_DIR.
"""
import argparse
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import package_squad_scroll  # noqa: E402  (the companion UI overlay builder)
import package_unit_inspection  # noqa: E402  (the reload bar mod builder)
import package_moving_actions_animation  # noqa: E402  (derived animation data)

ROOT = pathlib.Path(__file__).resolve().parent.parent
GENERATED = ROOT / "crates" / "loader" / "src" / "proxy_generated.rs"
DEFAULT_SOURCE = ROOT / "target" / "release"
PROXY_LIB = "defiance_loader.dll"
CRASH_HELPER = "defiance-crash-helper.exe"
INJECTOR = "defiance-pickup-inject.exe"
# Built files copied into bin under their own names: the crash helper, and the
# injector with the host DLL it loads.
COMPANIONS = (CRASH_HELPER, INJECTOR, PROXY_LIB)
PLUGIN_GLOB = "defiance_plugin_*.dll"
BACKUP_SUFFIX = ".defiance-backup"
# Strings every file this project builds carries; they tell a file of ours from
# a foreign one of the same name. The proxy carries the config/log prefix, a
# plugin its own `defiance.<name>` string.
MARKERS = (b"defiance-loader", b"defiance.")
# The companion mods the plugins need: (directory under the game's `mods`, the
# name its mod.json carries, builder). The name is checked before a tree is
# overwritten or removed.
MOD_DIR = "defiance_squad_scroll"
MOD_NAME = "Defiance squad inventory scrolling"
COMPANION_MODS = [
    (MOD_DIR, MOD_NAME, package_squad_scroll.mod_entries),
    (package_unit_inspection.MOD_DIR, package_unit_inspection.MOD_NAME,
     package_unit_inspection.mod_entries),
    (package_moving_actions_animation.MOD_DIR, package_moving_actions_animation.MOD_NAME,
     package_moving_actions_animation.mod_entries),
]
MOVING_ACTIONS = [
    ("plugins/moving-actions", "defiance_plugin_moving_actions"),
    ("plugins/moving-actions-animation", "defiance_plugin_moving_actions_animation"),
    ("plugins/moving-actions-sync", "defiance_plugin_moving_actions_sync"),
    ("plugins/moving-actions-render-sync", "defiance_plugin_moving_actions_render_sync"),
    ("plugins/moving-grenades", "defiance_plugin_moving_grenades"),
]
# Standalone plugins built from their own workspaces, staged beside the loader
# plugins so staging matches the loader package.
STANDALONE = [
    ("plugins/regroup", "defiance_plugin_regroup"),
    ("plugins/expanded-ammo-menu", "defiance_plugin_expanded_ammo_menu"),
    ("plugins/squad-management-scroll", "defiance_plugin_squad_management_scroll"),
    ("plugins/unit-inspection", "defiance_plugin_unit_inspection"),
    ("plugins/ability-groups", "defiance_plugin_ability_groups"),
    ("plugins/legion-vehicle-hacking", "defiance_plugin_legion_vehicle_hacking"),
    ("plugins/vehicle-arrival", "defiance_plugin_vehicle_arrival"),
    ("plugins/experience-levels", "defiance_plugin_experience_levels"),
    ("plugins/deployed-repair", "defiance_plugin_deployed_repair"),
    ("plugins/supply-radius", "defiance_plugin_supply_radius"),
    ("plugins/table-merge", "defiance_plugin_table_merge"),
    ("plugins/cover-markers", "defiance_plugin_cover_markers"),
    ("plugins/weapon-drops", "defiance_plugin_weapon_drops"),
    *MOVING_ACTIONS,
]
# Private plugins, built and staged like `STANDALONE` for testing in game but
# not packaged or released until they are verified there.
PRIVATE_STANDALONE = []


def game_root(path):
    """Accept the game's bin or its root; return the directory holding the paks."""
    path = pathlib.Path(path)
    if (path / "basis.pak").is_file():
        return path
    if (path.parent / "basis.pak").is_file():
        return path.parent
    return None


def bin_directory(path):
    """The game's `bin`, accepting either it or the game root.

    The bootstrap INI and the `../DefianceLoader` default are resolved against
    bin, so staging must operate there: given the root (it holds `basis.pak` and
    a `bin`), return that `bin`, or the add-on tree and proxy land one level up.
    """
    path = pathlib.Path(path)
    if (path / "basis.pak").is_file() and (path / "bin").is_dir():
        return path / "bin"
    return path


def is_our_mod(mod_dir, name=MOD_NAME):
    """Whether a companion mod tree is the one this project wrote."""
    try:
        data = json.loads((mod_dir / "mod.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    return data.get("name") == name


def standalone_pairs():
    """The built standalone plugin (DLL, committed manifest) pairs, when present."""
    pairs = []
    for workspace, stem in STANDALONE + PRIVATE_STANDALONE:
        dll = ROOT / workspace / "target/release" / (stem + ".dll")
        manifest = ROOT / workspace / (stem + ".plugin.json")
        if dll.is_file() and manifest.is_file():
            pairs.append((dll, manifest))
    return pairs


def extra_pairs(specs):
    """The (DLL, manifest) pairs for `--extra WORKSPACE:STEM` plugins.

    These are plugins outside `STANDALONE` and `PRIVATE_STANDALONE`, such as
    private test plugins. The workspace is relative to the repository root.
    Both the built DLL and the manifest beside the workspace must exist.
    """
    pairs = []
    for spec in specs:
        workspace, _, stem = spec.rpartition(":")
        if not workspace or not stem:
            raise SystemExit(f"--extra {spec!r}: expected WORKSPACE:STEM")
        dll = ROOT / workspace / "target/release" / (stem + ".dll")
        manifest = ROOT / workspace / (stem + ".plugin.json")
        for path in (dll, manifest):
            if not path.is_file():
                raise SystemExit(f"--extra {spec!r}: {path} is missing; build it first")
        pairs.append((dll, manifest))
    return pairs


def plugin_stem(name):
    """`regroup`, `defiance-plugin-regroup` and `defiance_plugin_regroup` all
    name `defiance_plugin_regroup`."""
    stem = name.strip().lower().replace("-", "_")
    if stem.endswith(".dll"):
        stem = stem[: -len(".dll")]
    return stem if stem.startswith("defiance_plugin_") else "defiance_plugin_" + stem


def select(names, source):
    """The plugins `--only` names: a list of (DLL, manifest, cargo build
    arguments) triples, the DLL possibly not built yet.

    A standalone plugin is built from its own workspace; one of the main
    workspace (`defiance_plugin_core`) is built with the whole workspace, as
    `mise run loader` builds it, so its dependencies keep the same features.
    """
    workspaces = {stem: workspace for workspace, stem in STANDALONE + PRIVATE_STANDALONE}
    chosen = []
    for name in names:
        stem = plugin_stem(name)
        if any(stem == entry[0].stem for entry in chosen):
            continue
        if stem in workspaces:
            workspace = ROOT / workspaces[stem]
            chosen.append((workspace / "target/release" / (stem + ".dll"),
                           workspace / (stem + ".plugin.json"),
                           ["build", "--release", "--manifest-path",
                            str(workspace / "Cargo.toml")]))
        elif (ROOT / "plugins" / stem[len("defiance_plugin_"):].replace("_", "-")
              / "Cargo.toml").is_file() or (source / (stem + ".dll")).is_file():
            chosen.append((source / (stem + ".dll"), source / (stem + ".plugin.json"),
                           ["build", "--release"]))
        else:
            known = sorted(s[len("defiance_plugin_"):] for s in workspaces)
            raise SystemExit(f"--only {name!r}: no plugin {stem}; standalone plugins are "
                             + ", ".join(known))
    return chosen


def cargo_build(chosen):
    """Run each distinct cargo build the chosen plugins need, in order."""
    done = []
    for _, _, arguments in chosen:
        if arguments in done:
            continue
        done.append(arguments)
        print("$ cargo " + " ".join(arguments), flush=True)
        if subprocess.run(["cargo", *arguments], cwd=ROOT).returncode:
            raise SystemExit(f"cargo {' '.join(arguments)} failed")


def proxy_name():
    """The system DLL the loader stands in for, from the generated forwarders."""
    match = re.search(r'pub const REAL: &str\s*=\s*"([^"]+)"', GENERATED.read_text(encoding="utf-8"))
    if match is None:
        raise SystemExit(f"no REAL in {GENERATED}; run tools/proxy.py first")
    return match.group(1)


def digest(path):
    hasher = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            hasher.update(chunk)
    return hasher.hexdigest()


def looks_ours(path):
    """Whether a file was written by this project, by the marker strings in it."""
    try:
        with open(path, "rb") as handle:
            data = handle.read()
    except OSError:
        return False
    return any(marker in data for marker in MARKERS)


def bootstrap_value(game, wanted):
    """The last unsectioned value of `wanted` in bin/defiance-loader.ini, or None.

    Only the bootstrap keys are read; a sectioned key of the same name (for
    example a plugin's) is ignored, matching the runtime's rules.
    """
    config = game / "defiance-loader.ini"
    try:
        text = config.read_text(encoding="utf-8")
    except FileNotFoundError:
        return None
    section = ""
    value = None
    for raw in text.splitlines():
        line = re.split(r"[;#]", raw, maxsplit=1)[0].strip()
        if not line:
            continue
        if line.startswith("[") and line.endswith("]"):
            section = line[1:-1].strip().lower()
            continue
        if section or "=" not in line:
            continue
        key, candidate = line.split("=", 1)
        if key.strip().lower() == wanted:
            value = candidate.strip()
    return value


def resolve_against(base, value):
    """Resolve a bootstrap path against bin, never the working directory."""
    path = pathlib.Path(value)
    return path if path.is_absolute() else base / path


def loader_root(game):
    """The add-on tree, matching the runtime's `root` default."""
    return resolve_against(game, bootstrap_value(game, "root") or "../DefianceLoader")


def plugin_directory(game):
    """The plugin discovery directory: the legacy override, or root/plugins."""
    override = bootstrap_value(game, "plugins")
    if override is not None:
        return resolve_against(game, override)
    return loader_root(game) / "plugins"


class Staging:
    def __init__(self, game, source, force, dry, extra_plugins=(), companion=True,
                 expect_standalone=False, only=None):
        self.game = game
        self.source = source
        self.force = force
        self.dry = dry
        self.loader = source / PROXY_LIB
        staged = sorted(p for p in source.glob(PLUGIN_GLOB)
                        if p.name.lower() not in {"defiance_plugin_pickup.dll", "defiance_plugin_example.dll"})
        # The sidecar manifest beside each staged DLL, if the build produced one,
        # or the standalone plugin's committed manifest beside its workspace.
        manifests = {plugin: source / (plugin.stem + ".plugin.json") for plugin in staged}
        self.extra_plugins = list(extra_plugins)
        self.expect_standalone = expect_standalone
        for dll, manifest in self.extra_plugins:
            if dll.name.lower() not in {plugin.name.lower() for plugin in staged}:
                staged.append(dll)
                manifests[dll] = manifest
        # `only`: the DLL names to stage, leaving every other plugin alone.
        if only is not None:
            names = {name.lower() for name in only}
            staged = [plugin for plugin in staged if plugin.name.lower() in names]
        self.plugins = staged
        self.manifests = [manifests[plugin] for plugin in staged if manifests[plugin].is_file()]
        self.real = proxy_name()
        self.target = game / self.real
        self.backup = game / (self.real + BACKUP_SUFFIX)
        self.plugin_dir = plugin_directory(game)
        root = game_root(game)
        # One {dir, name, entries, reason} per companion mod.
        self.mods = []
        for directory, name, build in COMPANION_MODS:
            mod = dict(dir=(root or game.parent) / "mods" / directory, prefix=f"mods/{directory}/",
                       name=name, entries={}, reason="")
            if companion:
                if root is None:
                    mod["reason"] = "the game directory with basis.pak was not found beside bin"
                else:
                    try:
                        mod["entries"] = build(root)[0]
                    except ValueError as error:
                        mod["reason"] = str(error)
            self.mods.append(mod)

    def act(self, verb, path, extra=""):
        print(f"  {'(dry-run) ' if self.dry else ''}{verb} {path}{extra}")

    def copy(self, source, destination):
        self.act("copy", source, f" -> {destination}")
        if not self.dry:
            destination.parent.mkdir(parents=True, exist_ok=True)
            # Write beside it and swap in, so a hot-reload watcher never reads a
            # half-written DLL.
            partial = destination.with_name(destination.name + ".partial")
            shutil.copy2(source, partial)
            try:
                os.replace(partial, destination)
            except PermissionError:
                partial.unlink()
                # The game maps a plugin in place unless its manifest sets
                # hot_reload, and Windows refuses to replace a mapped file.
                raise SystemExit(f"{destination} is in use: the running game loaded it in "
                                 "place (its manifest does not set hot_reload). Close the "
                                 "game and stage again.")

    def install_plugins(self):
        """Copy only the plugin DLLs and their manifests: the hot-reload
        workflow while the game runs, when the proxy DLL itself is locked."""
        print(f"installing {len(self.plugins)} plugin(s) into {self.plugin_dir}")
        for plugin in self.plugins:
            self.copy(plugin, self.plugin_dir / plugin.name)
        for manifest in self.manifests:
            self.copy(manifest, self.plugin_dir / manifest.name)
        print("done. With [loader] hot_reload = true, a running game reloads the "
              "changed plugins at the menu or when a mission starts or a save loads.")

    def install(self):
        print(f"installing the loader as {self.real} and {len(self.plugins)} plugin(s) into {self.plugin_dir}")
        if not self.loader.is_file():
            raise SystemExit(f"{self.loader} is missing; build it first (cargo build --release)")
        companions = [(self.source / name, self.game / name) for name in COMPANIONS]
        for built, target in companions:
            if built.is_file() and target.exists() and not looks_ours(target) and not self.force:
                raise SystemExit(f"{target} is not ours; move it aside before installing")
        if self.target.exists() and not looks_ours(self.target):
            if self.backup.exists() and not self.force:
                raise SystemExit(
                    f"{self.target} is not ours and {self.backup} already exists; "
                    "move one aside by hand, or pass --force to overwrite"
                )
            self.act("back up", self.target, f" -> {self.backup}")
            if not self.dry:
                os.replace(self.target, self.backup)
        self.copy(self.loader, self.target)
        for built, target in companions:
            if built.is_file():
                self.copy(built, target)
            elif built.name == CRASH_HELPER:
                print("  warning: crash helper missing; native crash reports will be text only")
            else:
                print(f"  warning: {built.name} missing; the injector startup is not staged")
        if not self.plugins:
            print("  warning: no plugin DLLs were built; the loader will do nothing")
        if self.expect_standalone:
            present = {plugin.stem for plugin, _ in self.extra_plugins}
            missing = [stem for _, stem in STANDALONE + PRIVATE_STANDALONE if stem not in present]
            if missing:
                print(f"  warning: standalone plugin(s) not built: {', '.join(missing)}; run mise run loader")
        for plugin in self.plugins:
            self.copy(plugin, self.plugin_dir / plugin.name)
        for manifest in self.manifests:
            self.copy(manifest, self.plugin_dir / manifest.name)
        self.write_mod()
        print(f"done. Start the game; the log is {loader_root(self.game) / 'logs' / 'defiance-loader.log'}")

    def write_mod(self):
        """Write the companion mods whose sources are available."""
        for mod in self.mods:
            if not mod["entries"]:
                if mod["reason"]:
                    print(f"  warning: companion mod {mod['dir'].name} not installed: {mod['reason']}")
                continue
            if mod["dir"].exists() and not is_our_mod(mod["dir"], mod["name"]) and not self.force:
                raise SystemExit(f"{mod['dir']} is not ours; move it aside or pass --force")
        for mod in self.mods:
            prefix = mod["prefix"]
            for name, data in mod["entries"].items():
                relative = name[len(prefix):] if name.startswith(prefix) else pathlib.PurePosixPath(name).name
                self.act("write", mod["dir"] / relative)
                if not self.dry:
                    destination = mod["dir"] / relative
                    destination.parent.mkdir(parents=True, exist_ok=True)
                    destination.write_bytes(data)

    def remove_mod(self):
        """Remove the companion mod trees this project wrote."""
        for mod in self.mods:
            if not mod["dir"].exists() or not is_our_mod(mod["dir"], mod["name"]):
                continue
            self.act("remove", mod["dir"], " (companion mod)")
            if not self.dry:
                shutil.rmtree(mod["dir"])

    def uninstall(self):
        print(f"removing the loader and its plugins from {self.game}")
        for name in COMPANIONS:
            companion = self.game / name
            if companion.exists() and (looks_ours(companion) or self.force):
                self.act("remove", companion)
                if not self.dry:
                    companion.unlink()
        if self.target.exists():
            if looks_ours(self.target) or self.force:
                self.act("remove", self.target)
                if not self.dry:
                    self.target.unlink()
                if self.backup.exists():
                    self.act("restore", self.backup, f" -> {self.real}")
                    if not self.dry:
                        os.replace(self.backup, self.target)
            else:
                print(f"  kept {self.target}: it is not ours (use --force to remove anyway)")
        elif self.backup.exists():
            self.act("restore", self.backup, f" -> {self.real}")
            if not self.dry:
                os.replace(self.backup, self.target)
        # Extra plugins may be named outside PLUGIN_GLOB; they are ours by name.
        extra = {dll.name.lower() for dll, _ in self.extra_plugins}
        installed = set(self.plugin_dir.glob(PLUGIN_GLOB))
        installed |= {self.plugin_dir / dll.name for dll, _ in self.extra_plugins
                      if (self.plugin_dir / dll.name).is_file()}
        for plugin in sorted(installed):
            if plugin.name.lower() in extra or looks_ours(plugin) or self.force:
                self.act("remove", plugin)
                if not self.dry:
                    plugin.unlink()
        # Remove our manifests too, but leave an unrelated third-party one alone.
        staged = {plugin.name.lower() for plugin in self.plugins}
        for manifest in sorted(self.plugin_dir.glob("*.plugin.json")):
            stem = manifest.name[: -len(".plugin.json")]
            owns = (stem + ".dll").lower() in staged
            if owns or looks_ours(manifest) or self.force:
                self.act("remove", manifest)
                if not self.dry:
                    manifest.unlink()
        self.remove_mod()
        if self.plugin_dir.is_dir() and not any(self.plugin_dir.iterdir()):
            self.act("remove empty directory", self.plugin_dir)
            if not self.dry:
                self.plugin_dir.rmdir()
        print(f"done. {self.game / 'defiance-loader.log'} and the .ini are left in place")


def game_dirs_from_env():
    """DEFIANCE_GAME_DIR, then each entry of DEFIANCE_EXTRA_GAME_DIRS."""
    dirs = [os.environ.get("DEFIANCE_GAME_DIR", "")]
    dirs += os.environ.get("DEFIANCE_EXTRA_GAME_DIRS", "").split(os.pathsep)
    return [d for d in (d.strip() for d in dirs) if d]


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--game", action="append", default=[],
                        help="the game's bin directory (repeatable; or set DEFIANCE_GAME_DIR "
                             "and DEFIANCE_EXTRA_GAME_DIRS)")
    parser.add_argument("--source", default=str(DEFAULT_SOURCE),
                        help=f"where the built files are (default {DEFAULT_SOURCE})")
    parser.add_argument("--uninstall", action="store_true", help="remove instead of install")
    parser.add_argument("--force", action="store_true",
                        help="overwrite or remove a file that is not recognised as ours")
    parser.add_argument("--dry-run", action="store_true", help="print the plan and change nothing")
    parser.add_argument("--plugins-only", action="store_true",
                        help="copy only the plugin DLLs and manifests (while the game runs, for hot reload)")
    parser.add_argument("--extra", action="append", default=[], metavar="WORKSPACE:STEM",
                        help="also stage WORKSPACE/target/release/STEM.dll and WORKSPACE/STEM.plugin.json "
                             "(repeatable; for plugins outside the standalone list)")
    parser.add_argument("--only", action="extend", nargs="+", default=[], metavar="PLUGIN",
                        help="stage only these plugins and their manifests, nothing else "
                             "(implies --plugins-only; a name like expanded-ammo-menu, "
                             "core or defiance_plugin_regroup)")
    parser.add_argument("--build", action="store_true",
                        help="with --only, build those plugins first")
    args = parser.parse_args(argv)
    if args.build and not args.only:
        parser.error("--build needs --only")
    if args.only and args.uninstall:
        parser.error("--only stages; it does not uninstall")

    games = args.game or game_dirs_from_env()
    if not games:
        parser.error("give --game DIR or set DEFIANCE_GAME_DIR")
    for path in games:
        game = bin_directory(path)
        if not game.is_dir():
            parser.error(f"{game} is not a directory")
    chosen = select(args.only, pathlib.Path(args.source)) if args.only else []
    if args.build:
        cargo_build(chosen)
    for dll, manifest, _ in chosen:
        if not dll.is_file():
            raise SystemExit(f"{dll} is missing; build it first (or pass --build)")
    for path in games:
        game = bin_directory(path)
        if len(games) > 1:
            print(f"== {game}")
        staging = Staging(game, pathlib.Path(args.source), args.force, args.dry_run,
                          extra_plugins=standalone_pairs() + extra_pairs(args.extra),
                          expect_standalone=True,
                          companion=not (args.plugins_only or args.only),
                          only=[dll.name for dll, _, _ in chosen] if chosen else None)
        if args.uninstall:
            staging.uninstall()
        elif args.plugins_only or args.only:
            staging.install_plugins()
        else:
            staging.install()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
