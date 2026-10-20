"""Build plugins the way an author does: from the SDK zip alone.

`tools/package_sdk.py` packages the zip into a temporary folder outside the
repository, which is unpacked there. Every build then runs in that folder with
the repository's paths stripped from the environment:

- the zip's `bin/defiance-plugin-host.exe new` scaffolds the Rust and the C++
  template, and the C++ one builds twice, with CMake and with its `build.cmd`;
- the zip's Rust and C++ vehicle-braking examples build where they unpack,
  and so does its services example workspace, each DLL with its manifest;
- each template project is packaged with its `package.ps1`;
- the zip's plugin host checks every built plugin against the reference build
  and the newest build per store in `bin/` (each one present): every manifest
  validates and every site resolves, and both templates resolve their site
  through Core's sites service (`defiance::Sites`, `services::sites`), so each
  language's service handshake works from the zip;
- against a game folder whose logic.dll lacks the template's RTTI class, each
  template refuses its one feature cleanly: a warning, no writes, and `init`
  returns 0, which the host reports as a warning, not an error.

The Rust projects depend on crates.io releases at the SDK version, which may
not be published yet, so the temporary folder's `.cargo/config.toml` patches
`defiance-api`, `defiance-sites` and `defiance-plugin` onto this checkout's
crates/ and builds offline. That file is the one reference to the repository,
and it is outside the zip. The Rust projects share one target folder there, so
their dependencies build once.

The test also holds the template files to the exe that embeds them: every file
under templates/ is written with every token filled, and the scaffolder
refuses bad input.

Run through tools/stamp.py with the zip's sources and the template folder as
arguments: the exe, the game DLLs and the imported tools/package_sdk.py are
inputs already."""
import argparse
import concurrent.futures
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile

import builds
import package_sdk

ROOT = pathlib.Path(__file__).resolve().parent.parent
TEMPLATES = ROOT / "templates"
# The crates the Rust projects' crates.io dependencies resolve to.
PATCHED = {"defiance-api": ROOT / "crates/api", "defiance-sites": ROOT / "crates/sites",
           "defiance-plugin": ROOT / "crates/plugin"}
TOKEN = re.compile(r"(?<!\$)\{\{\s*(name|crate|id|sdk_version|abi|build_dir)\s*\}\}")
# What each language's project holds besides its templates.
VENDORED = {"rust": {"schema/plugin.schema.json"},
            "cpp": {"schema/plugin.schema.json", "include/defiance.h", "include/defiance_sites.h",
                    "include/defiance.hpp"}}
# Scaffolded projects: key -> (name, language).
PROJECTS = {"rust": ("demo-rust", "rust"), "cpp": ("demo-cpp", "cpp"), "cmd": ("demo-cmd", "cpp")}
EXAMPLES = ("example-rust", "example-cpp")
# The services example: member folder -> the DLL it builds. The plugin host
# loads one plugin at a time, so a consumer's provider is absent there; the
# loader's own scenarios (tools/test_services.py) run them together.
SERVICES = {"provider": "defiance_example_counter", "consumer": "defiance_example_counter_user",
            "watch": "defiance_example_counter_watch"}
TEMP = SDK = EXE = WORK = TARGET = None
ENV = {}
BUILT = {}


def outside_env():
    """This environment without any variable or PATH entry naming the
    repository, so a build cannot find it except through the cargo patch."""
    common = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"], cwd=ROOT,
                            capture_output=True, text=True, check=True).stdout.strip()
    roots = {str(ROOT).lower(), str(pathlib.Path(common).resolve().parent).lower()}
    env = {}
    for name, value in os.environ.items():
        if name.upper() == "PATH":
            value = os.pathsep.join(p for p in value.split(os.pathsep)
                                    if not any(p.lower().startswith(r) for r in roots))
        elif any(r in value.lower() for r in roots):
            continue
        env[name] = value
    env.pop("CARGO_TARGET_DIR", None)
    return env


def cmake():
    vswhere = pathlib.Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"),
                           "Microsoft Visual Studio/Installer/vswhere.exe")
    if vswhere.is_file():
        found = subprocess.run([str(vswhere), "-latest", "-products", "*", "-find",
                                r"Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe"],
                               capture_output=True, text=True).stdout.splitlines()
        if found:
            return found[0]
    return shutil.which("cmake")


def run(command, cwd, timeout=600):
    result = subprocess.run(command, cwd=cwd, env=ENV, capture_output=True, text=True, timeout=timeout)
    if result.returncode:
        raise AssertionError(f"{command} failed ({result.returncode}):\n{result.stdout}{result.stderr}")
    return result.stdout


def crate(key):
    return PROJECTS[key][0].replace("-", "_")


def build(key):
    """Builds one project; returns (project folder, built DLL), or for the
    services workspace (its folder, None)."""
    if key == "services":
        project = SDK / "examples/services"
        run(["cargo", "build", "--release", "--offline", "--quiet"], project)
        return project, None
    if key == "example-rust":
        project = SDK / "examples/vehicle-braking/rust"
        run(["cargo", "build", "--release", "--offline", "--quiet"], project)
        return project, TARGET / "release/defiance_example_vehicle_braking_rust.dll"
    if key == "example-cpp":
        project = SDK / "examples/vehicle-braking/cpp"
        run(["cmd", "/c", str(project / "build.cmd")], project)
        return project, project / "build/Release/defiance_example_vehicle_braking_cpp.dll"
    name, lang = PROJECTS[key]
    project = WORK / name
    run([str(EXE), "new", name, "--lang", lang, "--id", f"test.{name}", "--dir", str(project)], WORK)
    if key == "rust":
        run(["cargo", "build", "--release", "--offline", "--quiet"], project)
        return project, TARGET / f"release/{crate(key)}.dll"
    if key == "cpp":
        tool = cmake()
        if not tool:
            raise unittest.SkipTest("no CMake (install the Visual Studio C++ tools)")
        run([tool, "-S", ".", "-B", "build", "-A", "x64"], project)
        run([tool, "--build", "build", "--config", "Release"], project)
    else:
        run(["cmd", "/c", str(project / "build.cmd")], project)
    return project, project / f"build/Release/{crate(key)}.dll"


def setUpModule():
    global TEMP, SDK, EXE, WORK, TARGET, ENV
    # mkdtemp can return an 8.3 name (RUNNER~1 on CI runners); resolve() expands it.
    TEMP = pathlib.Path(tempfile.mkdtemp(prefix="sdk-smoke-")).resolve()
    archive = package_sdk.build(TEMP / "sdk.zip")
    with zipfile.ZipFile(archive) as package:
        package.extractall(TEMP)
    SDK = TEMP / f"defiance-plugin-sdk-{package_sdk.sdk_version()}"
    EXE = SDK / package_sdk.HOST_EXE_SDK
    WORK = TEMP / "work"
    WORK.mkdir()
    TARGET = TEMP / "target"
    patches = "".join(f"{name} = {{ path = '{path.as_posix()}' }}\n" for name, path in PATCHED.items())
    (TEMP / ".cargo").mkdir()
    (TEMP / ".cargo/config.toml").write_text(
        f"[build]\ntarget-dir = '{TARGET.as_posix()}'\n\n[patch.crates-io]\n{patches}", encoding="utf-8")
    ENV = outside_env()
    with concurrent.futures.ThreadPoolExecutor() as pool:
        futures = {key: pool.submit(build, key) for key in (*PROJECTS, *EXAMPLES, "services")}
        for key, future in futures.items():
            try:
                BUILT[key] = future.result()
            except (unittest.SkipTest, AssertionError, OSError, subprocess.TimeoutExpired) as error:
                BUILT[key] = error


def tearDownModule():
    if TEMP:
        shutil.rmtree(TEMP, ignore_errors=True)


def checked_builds():
    """The reference build and the newest build per store that bin/ holds."""
    chosen = {builds.reference().name: builds.reference()}
    present = [b for b in builds.on_disk() if b.present]
    for store in {b.store for b in present}:
        newest = max((b for b in present if b.store == store), key=lambda b: b.date)
        chosen[newest.name] = newest
    return [b for b in chosen.values() if b.present]


class SdkSmokeTests(unittest.TestCase):
    def built(self, key):
        result = BUILT[key]
        if isinstance(result, unittest.SkipTest):
            self.skipTest(str(result))
        if isinstance(result, BaseException):
            self.fail(str(result))
        return result

    def test_every_template_file_is_written_and_filled(self):
        abi = int(re.search(r"#define DEFIANCE_ABI_VERSION (\d+)",
                            (SDK / "include/defiance.h").read_text(encoding="utf-8")).group(1))
        for key in ("rust", "cpp"):
            lang = PROJECTS[key][1]
            with self.subTest(lang=lang):
                project, _ = self.built(key)
                expected = set(VENDORED[lang])
                for folder in ("common", lang):
                    for path in (TEMPLATES / folder).rglob("*"):
                        if path.is_file():
                            relative = path.relative_to(TEMPLATES / folder).as_posix()
                            expected.add(relative.replace("{{crate}}", crate(key)))
                written = {p.relative_to(project).as_posix() for p in project.rglob("*")
                           if p.is_file() and p.relative_to(project).parts[0] not in ("target", "build", "dist", "Cargo.lock")}
                self.assertEqual(written, expected)
                for name in written:
                    self.assertIsNone(TOKEN.search((project / name).read_text(encoding="utf-8")), name)
                manifest = json.loads((project / f"{crate(key)}.plugin.json").read_text(encoding="utf-8"))
                self.assertEqual(manifest["abi"], abi)
                self.assertEqual(manifest["id"], f"test.{PROJECTS[key][0]}")
                self.assertEqual(manifest["dll"], f"{crate(key)}.dll")
                self.assertEqual(manifest["group"], PROJECTS[key][0])
                self.assertTrue((project / manifest["$schema"]).is_file())

    def test_projects_build_with_their_manifests(self):
        for key in (*PROJECTS, *EXAMPLES):
            with self.subTest(project=key):
                _, dll = self.built(key)
                self.assertTrue(dll.is_file(), dll)
                manifest = dll.with_name(dll.stem + ".plugin.json")
                self.assertTrue(manifest.is_file(), manifest)

    def test_services_example_builds_with_its_manifests(self):
        project, _ = self.built("services")
        for folder, dll in SERVICES.items():
            with self.subTest(member=folder):
                self.assertTrue((TARGET / f"release/{dll}.dll").is_file(), dll)
                manifest = json.loads((project / folder / f"{dll}.plugin.json").read_text(encoding="utf-8"))
                self.assertEqual(manifest["dll"], f"{dll}.dll")
                self.assertTrue((project / folder / manifest["$schema"]).resolve().is_file(), manifest["$schema"])

    def test_templates_package(self):
        for key in ("rust", "cpp"):
            with self.subTest(project=key):
                project, dll = self.built(key)
                zip_path = pathlib.Path(run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass",
                                             "-File", str(project / "package.ps1"), "-BuildDir", str(dll.parent)],
                                            WORK).strip())
                self.assertEqual(zip_path.name, f"{PROJECTS[key][0]}-0.1.0.zip")
                with zipfile.ZipFile(zip_path) as archive:
                    self.assertEqual(sorted(archive.namelist()),
                                     sorted(f"DefianceLoader/plugins/{p.name}"
                                            for p in (dll, dll.with_name(dll.stem + ".plugin.json"))))

    def test_plugins_resolve_every_site(self):
        checked = checked_builds()
        if not checked:
            self.skipTest("no reference build DLLs in bin/")
        dlls = [self.built(key)[1] for key in (*PROJECTS, *EXAMPLES)
                if not isinstance(BUILT[key], unittest.SkipTest)]

        def check(build):
            result = subprocess.run([str(EXE), "--json", "--game-dir", str(build.folder), *map(str, dlls)],
                                    cwd=TEMP, env=ENV, capture_output=True, text=True, timeout=120)
            return build, result

        with concurrent.futures.ThreadPoolExecutor() as pool:
            for build, result in pool.map(check, checked):
                with self.subTest(build=build.name):
                    report = json.loads(result.stdout)
                    self.assertEqual(result.returncode, 0, json.dumps(report, indent=2))
                    self.assertEqual(len(report["plugins"]), len(dlls))
                    for plugin in report["plugins"]:
                        self.assertTrue(plugin["ok"], (plugin["id"], plugin["errors"]))
                        self.assertEqual(plugin["init"], 0, plugin["id"])
                        self.assertTrue(all(site["status"] == "resolved" for site in plugin["sites"]),
                                        (plugin["id"], plugin["sites"]))
                    examples = [p for p in report["plugins"] if p["id"].startswith("example.")]
                    self.assertEqual(len(examples), len(EXAMPLES) - sum(
                        isinstance(BUILT[key], unittest.SkipTest) for key in EXAMPLES))
                    # Each example stages its hook and declares it.
                    self.assertTrue(all(p["writes"] and p["contract"].endswith("matched") for p in examples),
                                    examples)
                    by_id = {p["id"]: p for p in report["plugins"]}
                    for key, (name, _) in PROJECTS.items():
                        if isinstance(BUILT[key], unittest.SkipTest):
                            continue
                        self.assertEqual([(s["call"], s["module"], s["status"])
                                          for s in by_id[f"test.{name}"]["sites"]],
                                         [("sites.primary_vtable", "logic.dll", "resolved")], name)

    def test_templates_refuse_a_missing_site(self):
        # game.dll standing in for logic.dll lacks the template's RTTI class: the
        # template refuses as authors should, a warning and no writes, and
        # init returns 0 so the game runs on.
        if not builds.reference().present:
            self.skipTest("no reference build DLLs in bin/")
        dlls = [self.built(key)[1] for key in PROJECTS if not isinstance(BUILT[key], unittest.SkipTest)]
        if not dlls:
            self.skipTest("no template built")
        folder = TEMP / "missing-site"
        folder.mkdir(exist_ok=True)
        for name in ("game.dll", "logic.dll"):
            shutil.copyfile(builds.reference().game, folder / name)
        result = subprocess.run([str(EXE), "--json", "--game-dir", str(folder), *map(str, dlls)],
                                cwd=TEMP, env=ENV, capture_output=True, text=True, timeout=120)
        report = json.loads(result.stdout)
        # The feature is refused cleanly, so the host passes the check and
        # reports the refused site as the plugin's one warning.
        self.assertEqual(result.returncode, 0, json.dumps(report, indent=2))
        self.assertEqual(len(report["plugins"]), len(dlls))
        for plugin in report["plugins"]:
            with self.subTest(plugin=plugin["id"]):
                self.assertEqual([(s["call"], s["module"], s["status"]) for s in plugin["sites"]],
                                 [("sites.primary_vtable", "logic.dll", "refused")])
                self.assertEqual(plugin["errors"], [])
                self.assertEqual(len(plugin["warnings"]), 1, plugin["warnings"])
                self.assertEqual(plugin["init"], 0)
                self.assertEqual(plugin["writes"], [])
                self.assertIn((1, f"{plugin['id'].removeprefix('test.')}: example feature refused"),
                              [(log["level"], log["text"]) for log in plugin["logs"]])

    def test_scaffolder_refuses_bad_input(self):
        existing = WORK / PROJECTS["rust"][0]
        for args, code in ((["Bad"], 2), (["ok", "--lang", "go"], 2), (["ok", "--id", "a b"], 2),
                           ([PROJECTS["rust"][0], "--dir", str(existing)], 1)):
            with self.subTest(args=args):
                result = subprocess.run([str(EXE), "new", *args], cwd=WORK, env=ENV, capture_output=True, text=True)
                self.assertEqual(result.returncode, code, result.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    # Named only so tools/stamp.py digests them; the zip is packaged from them.
    parser.add_argument("inputs", nargs="*", type=pathlib.Path)
    args, rest = parser.parse_known_args()
    unittest.main(argv=[sys.argv[0], *rest])


if __name__ == "__main__":
    main()
