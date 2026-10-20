"""Run defiance-plugin-host.exe, the offline plugin checker, against the
vehicle-braking examples, a test plugin that hooks world2.dll, two that resolve
their sites through Core's sites service (tools/sites-plugin in Rust,
tools/sites-plugin-cpp through defiance.hpp), and a game folder whose sites
cannot resolve.

The exe comes from `cargo build --release` (the loader task); the examples,
tools/world2-plugin and both sites plugins from the examples-build task. Run
through tools/stamp.py so it reruns only when the exe, the example DLLs or the
reference build change."""
import argparse
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

import builds

ROOT = pathlib.Path(__file__).resolve().parent.parent
EXE = RUST_DLL = CPP_DLL = WORLD2_DLL = SITES_DLL = SITES_CPP_DLL = None


def run(*args):
    result = subprocess.run([str(EXE), "--json", *map(str, args)], capture_output=True, text=True, timeout=120)
    try:
        report = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        raise AssertionError(f"no JSON report (exit {result.returncode}): {result.stdout}{result.stderr}") from error
    return result.returncode, report


class PluginHostCliTests(unittest.TestCase):
    def setUp(self):
        for path in (EXE, RUST_DLL, CPP_DLL, WORLD2_DLL, SITES_DLL, SITES_CPP_DLL):
            self.assertIsNotNone(
                path, "pass --exe, --rust-dll, --cpp-dll, --world2-dll, --sites-dll and --sites-cpp-dll")
            self.assertTrue(path.is_file(), f"missing explicit test input: {path}")

    def test_examples_resolve_on_the_reference_build(self):
        code, report = run("--game-dir", builds.reference().require().folder, RUST_DLL, CPP_DLL)
        self.assertEqual(code, 0, json.dumps(report, indent=2))
        self.assertTrue(report["ok"])
        self.assertEqual([m["name"] for m in report["game"]["modules"]], ["logic.dll", "game.dll"])
        # The reference release predates world2.dll; the optional modules are absent, not fatal.
        self.assertEqual(report["game"]["absent"], ["world2.dll", "galileo.dll", "platform.dll"])
        self.assertEqual([p["id"] for p in report["plugins"]],
                         ["example.vehicle-braking.rust", "example.vehicle-braking.cpp"])
        for plugin in report["plugins"]:
            with self.subTest(plugin=plugin["id"]):
                self.assertTrue(plugin["ok"], plugin["errors"])
                self.assertTrue(plugin["sites"])
                self.assertTrue(all(site["status"] == "resolved" for site in plugin["sites"]), plugin["sites"])
                self.assertTrue(plugin["writes"])
                self.assertTrue(all(write["accepted"] for write in plugin["writes"]), plugin["writes"])
                self.assertIn("matched", plugin["contract"])

    def test_examples_honour_non_stock_settings(self):
        # The contract export must describe the plan init recorded for the
        # setting the host passed, not re-derive it; 100 is the hookless stock path.
        folder = builds.reference().require().folder
        for percent, contract, hooked in (("60", "1 entry matched", True), ("100", "0 entries matched", False)):
            code, report = run("--game-dir", folder, "--set", f"braking_window_percent={percent}",
                               RUST_DLL, CPP_DLL)
            self.assertEqual(code, 0, json.dumps(report, indent=2))
            for plugin in report["plugins"]:
                with self.subTest(plugin=plugin["id"], percent=percent):
                    self.assertTrue(plugin["ok"], plugin["errors"])
                    self.assertEqual(plugin["contract"], contract)
                    self.assertEqual(bool(plugin["writes"]), hooked, plugin["writes"])
                    self.assertTrue(all(write["accepted"] for write in plugin["writes"]), plugin["writes"])
                    logs = [log["text"] for log in plugin["logs"]]
                    want = (f"vehicle braking: installed ({percent}% braking window)" if hooked
                            else "vehicle braking: stock braking; no hook installed")
                    self.assertIn(want, logs)

    def test_world2_site_resolves_beside_the_reference_build(self):
        # bin/gog/2025-12-23/ has no world2.dll, so pair its logic.dll and
        # game.dll with the earliest world2.dll in bin/, the first that
        # defiance_core::sites::reference_world2 maps.
        world2 = next((b.folder / "world2.dll" for b in builds.on_disk() if (b.folder / "world2.dll").is_file()), None)
        if world2 is None:
            self.skipTest("no world2.dll under bin/")
        reference = builds.reference().require()
        with tempfile.TemporaryDirectory(prefix="defiance-plugin-host-cli-") as temporary:
            folder = pathlib.Path(temporary)
            for dll in (reference.logic, reference.game, world2):
                shutil.copyfile(dll, folder / dll.name)
            code, report = run("--game-dir", folder, WORLD2_DLL)
        self.assertEqual(code, 0, json.dumps(report, indent=2))
        self.assertEqual([m["name"] for m in report["game"]["modules"]], ["logic.dll", "game.dll", "world2.dll"])
        (plugin,) = report["plugins"]
        self.assertTrue(plugin["ok"], plugin["errors"])
        self.assertEqual([(s["module"], s["status"]) for s in plugin["sites"]], [("world2.dll", "resolved")])
        self.assertEqual([(w["module"], w["accepted"]) for w in plugin["writes"]], [("world2.dll", True)])
        self.assertIn("matched", plugin["contract"])

    def test_missing_world2_refuses_the_site(self):
        code, report = run("--game-dir", builds.reference().require().folder, WORLD2_DLL)
        self.assertEqual(code, 1, json.dumps(report, indent=2))
        (plugin,) = report["plugins"]
        self.assertFalse(plugin["ok"])
        self.assertEqual([(s["call"], s["module"], s["status"]) for s in plugin["sites"]],
                         [("module_base", "world2.dll", "refused")])

    def test_sites_service_resolves_on_the_reference_build(self):
        folder = builds.reference().require().folder
        for dll in (SITES_DLL, SITES_CPP_DLL):
            with self.subTest(dll=dll.name):
                code, report = run("--game-dir", folder, dll)
                self.assertEqual(code, 0, json.dumps(report, indent=2))
                (plugin,) = report["plugins"]
                self.assertTrue(plugin["ok"], plugin["errors"])
                self.assertEqual(plugin["warnings"], [])
                # find and expect are v1 calls, function_of is v2 and
                # find_export v3; the vtable slot helper's primary_vtable and
                # vtable_method are v1; type_descriptor and cast are v4, with
                # an AiFacet cast to itself, to an unknown class and from a
                # non-object; the two that answer no are "not a", not errors.
                # Each is recorded, and so is the slot redirect's write.
                self.assertEqual([(s["call"], s["module"], s["status"]) for s in plugin["sites"]],
                                 [("sites.find", "logic.dll", "resolved"),
                                  ("sites.expect", "logic.dll", "resolved"),
                                  ("sites.function_of", "logic.dll", "resolved"),
                                  ("sites.find_export", "logic.dll", "resolved"),
                                  ("sites.primary_vtable", "logic.dll", "resolved"),
                                  ("sites.vtable_method", "logic.dll", "resolved"),
                                  ("sites.type_descriptor", "logic.dll", "resolved"),
                                  ("sites.cast", "live object", "resolved"),
                                  ("sites.cast", "live object", "not a"),
                                  ("sites.cast", "live object", "not a")])
                self.assertEqual(len({s["rva"] for s in plugin["sites"][:3]}), 1, plugin["sites"])
                self.assertEqual(plugin["sites"][3]["detail"], "export CreateComponent")
                self.assertEqual(plugin["sites"][7]["detail"], ".?AVAiFacet@Leonardo@@ at +0x0")
                self.assertEqual([(w["module"], w["accepted"]) for w in plugin["writes"]],
                                 [("logic.dll", True)])

    def test_refused_optional_part_passes_only_when_refused_cleanly(self):
        # Each mode adds a refused find_export to the reference run. Clean
        # warns before any write and names the part refused; late warns after
        # the slot redirect; unreported names no refused part.
        folder = builds.reference().require().folder
        expected = {
            "clean": None,
            "late": "the plugin wrote before warning",
            "unreported": "no feature line names a refused part",
        }
        for mode, why in expected.items():
            with self.subTest(mode=mode):
                code, report = run("--game-dir", folder, "--set", f"optional={mode}", SITES_CPP_DLL)
                (plugin,) = report["plugins"]
                self.assertEqual(plugin["sites"][-1]["status"], "refused")
                line = "sites.find_export in logic.dll: refused (export NoSuchExport)"
                if why is None:
                    self.assertEqual(code, 0, json.dumps(report, indent=2))
                    self.assertTrue(plugin["ok"], plugin["errors"])
                    self.assertEqual(plugin["warnings"], [f"{line}; the plugin refused that part"])
                else:
                    self.assertEqual(code, 1, json.dumps(report, indent=2))
                    self.assertFalse(plugin["ok"])
                    self.assertEqual(plugin["errors"], [f"{line}; {why}"])

    def test_sites_service_refuses_an_unmatched_pattern(self):
        with tempfile.TemporaryDirectory(prefix="defiance-plugin-host-cli-") as temporary:
            folder = pathlib.Path(temporary)
            game = builds.reference().require().game
            shutil.copyfile(game, folder / "game.dll")
            shutil.copyfile(game, folder / "logic.dll")
            for dll in (SITES_DLL, SITES_CPP_DLL):
                with self.subTest(dll=dll.name):
                    code, report = run("--game-dir", folder, dll)
                    self.assertEqual(code, 1, json.dumps(report, indent=2))
                    (plugin,) = report["plugins"]
                    self.assertFalse(plugin["ok"])
                    self.assertEqual([(s["call"], s["module"], s["status"]) for s in plugin["sites"]],
                                     [("sites.find", "logic.dll", "refused")])

    def test_unresolved_site_is_refused_cleanly(self):
        # game.dll standing in for logic.dll has no braking callback to find.
        # Both examples look it up through Core's sites service, so the host
        # records the refused lookup; each then warns, names the refused
        # feature and writes nothing, which the host accepts as a clean
        # refusal: an unsupported build leaves the game stock, not broken.
        with tempfile.TemporaryDirectory(prefix="defiance-plugin-host-cli-") as temporary:
            folder = pathlib.Path(temporary)
            game = builds.reference().require().game
            shutil.copyfile(game, folder / "game.dll")
            shutil.copyfile(game, folder / "logic.dll")
            code, report = run("--game-dir", folder, RUST_DLL, CPP_DLL)
        self.assertEqual(code, 0, json.dumps(report, indent=2))
        for plugin in report["plugins"]:
            with self.subTest(plugin=plugin["id"]):
                self.assertTrue(plugin["ok"], plugin["errors"])
                self.assertEqual(plugin["sites"][-1]["status"], "refused", plugin["sites"])
                self.assertTrue(plugin["sites"][-1]["call"].startswith("sites."), plugin["sites"])
                self.assertEqual(plugin["writes"], [])
                self.assertEqual(plugin["contract"], "0 entries matched")
                self.assertEqual(len(plugin["warnings"]), 1, plugin["warnings"])
                self.assertTrue(plugin["warnings"][0].endswith("the plugin refused that part"), plugin["warnings"])

    def test_missing_manifest_fails(self):
        with tempfile.TemporaryDirectory(prefix="defiance-plugin-host-cli-") as temporary:
            dll = pathlib.Path(temporary) / RUST_DLL.name
            shutil.copyfile(RUST_DLL, dll)
            code, report = run("--game-dir", builds.reference().require().folder, dll)
        self.assertEqual(code, 1, json.dumps(report, indent=2))
        (plugin,) = report["plugins"]
        self.assertFalse(plugin["ok"])
        self.assertTrue(plugin["errors"])


def main():
    global EXE, RUST_DLL, CPP_DLL, WORLD2_DLL, SITES_DLL, SITES_CPP_DLL
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=pathlib.Path, required=True)
    parser.add_argument("--rust-dll", type=pathlib.Path, required=True)
    parser.add_argument("--cpp-dll", type=pathlib.Path, required=True)
    parser.add_argument("--world2-dll", type=pathlib.Path, required=True)
    parser.add_argument("--sites-dll", type=pathlib.Path, required=True)
    parser.add_argument("--sites-cpp-dll", type=pathlib.Path, required=True)
    args, rest = parser.parse_known_args()
    EXE, RUST_DLL, CPP_DLL, WORLD2_DLL, SITES_DLL, SITES_CPP_DLL = (
        ROOT / p for p in (args.exe, args.rust_dll, args.cpp_dll, args.world2_dll, args.sites_dll,
                           args.sites_cpp_dll))
    unittest.main(argv=[sys.argv[0], *rest])


if __name__ == "__main__":
    main()
