"""End-to-end tests for the explicit configuration migration tool.

Build first (`mise run loader`). Needs no game DLLs and never touches a real
installation: every case uses a fresh temporary game directory.
"""
import os
import pathlib
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent


def tool():
    target = pathlib.Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    for candidate in (target / "release" / "defiance-config.exe",
                      target / "debug" / "defiance-config.exe"):
        if candidate.is_file():
            return candidate
    raise SystemExit("defiance-config.exe is missing; run mise run loader first")


class ConfigToolTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = pathlib.Path(self.temp.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        # A placeholder: the tool only checks that the executable is there.
        (self.bin / "trm.exe").write_bytes(b"")
        self.bootstrap = self.bin / "defiance-loader.ini"
        self.plugins = self.root / "DefianceLoader" / "plugins"
        self.plugins.mkdir(parents=True)
        (self.plugins / "defiance_plugin_core.dll").write_bytes(b"defiance.core plugin")

    def run_tool(self, *args, game=None):
        return subprocess.run([str(tool()), "--game", str(game or self.bin), *args],
                              capture_output=True, text=True)

    def test_the_game_root_is_resolved_to_bin(self):
        self.bootstrap.write_text("wait = 15\nallow_unknown_build = yes\n")
        result = self.run_tool(game=self.root)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"using {self.bin}", result.stdout)
        self.assertIn("wait = 15", result.stdout)
        self.assertNotIn("up to date", result.stdout)
        report = self.run_tool("--report", game=self.root)
        self.assertEqual(report.returncode, 0, report.stderr)
        self.assertIn(f"using {self.bin}", report.stdout)

    def test_help_names_the_game_directory(self):
        result = subprocess.run([str(tool()), "--help"], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("trm.exe", result.stdout)

    def test_a_directory_without_the_game_is_refused(self):
        self.bootstrap.write_text("wait = 15\n")
        (self.bin / "trm.exe").unlink()
        before = {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}
        for game in (self.root, self.bin, self.root / "DefianceLoader"):
            for args in ((), ("--apply",), ("--report",)):
                with self.subTest(game=game.name, args=args):
                    result = self.run_tool(*args, game=game)
                    self.assertNotEqual(result.returncode, 0, result.stdout)
                    self.assertIn("trm.exe", result.stderr)
                    self.assertNotIn("up to date", result.stdout)
        after = {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}
        self.assertEqual(after, before)

    def test_apply_removes_a_plugins_override_equal_to_the_default(self):
        self.bootstrap.write_bytes(
            b"; keep me\r\nwait = 15\r\nplugins = ../DefianceLoader/plugins\r\n")
        preview = self.run_tool()
        self.assertEqual(preview.returncode, 0, preview.stderr)
        self.assertIn("equals the default", preview.stdout)
        self.assertIn("  - plugins = ../DefianceLoader/plugins", preview.stdout)
        self.assertIn(b"plugins", self.bootstrap.read_bytes())
        applied = self.run_tool("--apply")
        self.assertEqual(applied.returncode, 0, applied.stderr)
        self.assertEqual(self.bootstrap.read_bytes(), b"; keep me\r\nwait = 15\r\n")
        self.assertTrue((self.bin / "defiance-loader.defiance-backup").is_file())
        again = self.run_tool("--apply")
        self.assertIn("up to date", again.stdout)

    def test_apply_keeps_a_plugins_override_that_is_not_the_default(self):
        override = self.root / "old" / "plugins"
        override.mkdir(parents=True)
        (override / "defiance_plugin_core.dll").write_bytes(b"defiance.core")
        self.bootstrap.write_text("plugins = ../old/plugins\n")
        applied = self.run_tool("--apply")
        self.assertEqual(applied.returncode, 0, applied.stderr)
        self.assertIn("settings.ini", applied.stdout)
        self.assertEqual(self.bootstrap.read_text(), "plugins = ../old/plugins\n")

    def test_preview_reports_the_mismatch_and_writes_nothing(self):
        self.bootstrap.write_text("wait = 15\nallow_unknown_build = yes\nplugins = ../old/plugins\n")
        result = self.run_tool()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("set `plugins =", result.stdout)
        self.assertIn("wait = 15", result.stdout)
        self.assertIn("preview only", result.stdout)
        self.assertFalse((self.root / "DefianceLoader" / "config" / "settings.ini").exists())

    def test_apply_consolidates_legacy_files_and_bootstrap_keys(self):
        self.bootstrap.write_text("wait = 15\nallow_unknown_build = yes\n")
        config = self.root / "DefianceLoader" / "config"
        config.mkdir(parents=True)
        core = config / "core.ini"
        infantry = config / "infantry.ini"
        core.write_text("[loader]\nwait = 5\n; keep me\n")
        infantry.write_text("[defiance.selection]\nenabled = false\n")
        applied = self.run_tool("--apply")
        self.assertEqual(applied.returncode, 0, applied.stderr)
        settings = config / "settings.ini"
        text = settings.read_text()
        self.assertIn("wait = 5", text)
        self.assertIn("; keep me", text)
        self.assertIn("allow_unknown_build = yes", text)
        self.assertIn("[defiance.selection]", text)
        self.assertIn("enabled = false", text)
        self.assertTrue((config / "defiance-config.ini").is_file())
        self.assertTrue(pathlib.Path(str(core) + ".defiance-backup").is_file())
        self.assertTrue(pathlib.Path(str(infantry) + ".defiance-backup").is_file())

        again = self.run_tool("--apply")
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertIn("up to date", again.stdout)
        self.assertEqual(settings.read_text(), text)

    def test_a_newer_schema_is_refused(self):
        meta = self.root / "DefianceLoader" / "config"
        meta.mkdir(parents=True)
        (meta / "defiance-config.ini").write_text("[config]\nschema_version = 99\n")
        result = self.run_tool()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("newer", result.stderr)

    def test_a_legacy_plugins_override_mismatch_is_reported(self):
        # The override points at a missing directory while plugins live at the
        # new default; the tool names the exact replacement, never guessing.
        self.bootstrap.write_text("plugins = ../old/plugins\n")
        result = self.run_tool()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("no DLLs", result.stdout)
        self.assertIn("set `plugins =", result.stdout)
        # With a DLL in the override directory there is nothing to report.
        override = self.root / "old" / "plugins"
        override.mkdir(parents=True)
        (override / "defiance_plugin_core.dll").write_bytes(b"defiance.core")
        quiet = self.run_tool()
        self.assertEqual(quiet.returncode, 0, quiet.stderr)
        self.assertNotIn("no DLLs", quiet.stdout)

    def test_report_names_paths_provenance_and_reasons_without_writing(self):
        config = self.root / "DefianceLoader" / "config"
        config.mkdir(parents=True)
        (config / "settings.ini").write_text(
            "[defiance.selection]\nenabled = false\n[loader]\nwait = 5\n")
        # A feature plugin declares its settings in the manifest packaged beside it.
        selection = "defiance_plugin_feature_selection"
        (self.plugins / f"{selection}.dll").write_bytes(b"defiance.selection plugin")
        (self.plugins / f"{selection}.plugin.json").write_bytes(
            (ROOT / "plugins" / "selection" / f"{selection}.plugin.json").read_bytes())
        self.bootstrap.write_text("root = ../DefianceLoader\n")
        result = self.run_tool("--report")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("defiance.selection.enabled = false", result.stdout)
        self.assertIn("settings.ini", result.stdout)
        self.assertIn("loader.wait = 5", result.stdout)
        # The report is read-only: it writes no defaults and no metadata.
        self.assertFalse((config / "core.ini").exists())
        self.assertFalse((config / "defiance-config.ini").exists())

    def test_packaged_defaults_are_written_once_and_never_overwritten(self):
        config = self.root / "DefianceLoader" / "config"
        first = subprocess.run([str(tool()), "--defaults", str(config)],
                               capture_output=True, text=True)
        self.assertEqual(first.returncode, 0, first.stderr)
        settings = config / "settings.ini"
        self.assertTrue(settings.is_file())
        settings.write_text("; mine\n[loader]\nwait = 3\n")
        second = subprocess.run([str(tool()), "--defaults", str(config)],
                                capture_output=True, text=True)
        self.assertEqual(second.returncode, 0, second.stderr)
        self.assertIn("kept", second.stdout)
        self.assertEqual(settings.read_text(), "; mine\n[loader]\nwait = 3\n")

    def test_defaults_consolidate_legacy_files_before_filling_missing_settings(self):
        config = self.root / "DefianceLoader" / "config"
        config.mkdir(parents=True)
        core = config / "core.ini"
        infantry = config / "infantry.ini"
        core.write_text("[loader]\nwait = 7\n")
        infantry.write_text("[defiance.selection]\nenabled = false\n")
        result = subprocess.run([str(tool()), "--defaults", str(config)],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        settings = config / "settings.ini"
        text = settings.read_text()
        self.assertIn("wait = 7", text)
        self.assertIn("[defiance.selection]", text)
        self.assertIn("enabled = false", text)
        self.assertTrue(pathlib.Path(str(core) + ".defiance-backup").is_file())
        self.assertTrue(pathlib.Path(str(infantry) + ".defiance-backup").is_file())

    def test_defaults_refuse_unsupported_metadata_without_migrating_sources(self):
        config = self.root / "DefianceLoader" / "config"
        config.mkdir(parents=True)
        (config / "core.ini").write_text("[loader]\nwait=7\n")
        for metadata in ("[config]\nschema_version=99\n", "not valid metadata"):
            (config / "defiance-config.ini").write_text(metadata)
            before = {p: p.read_bytes() for p in config.iterdir()}
            result = subprocess.run([str(tool()), "--defaults", str(config)],
                                    capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0, result.stdout)
            self.assertEqual({p: p.read_bytes() for p in config.iterdir()}, before)

    def test_migration_refuses_unreadable_or_malformed_inputs_without_writes(self):
        config = self.root / "DefianceLoader" / "config"
        config.mkdir(parents=True)
        core = config / "settings.ini"
        meta = config / "defiance-config.ini"
        for damaged in (self.bootstrap, core):
            for data in (b"\xff\xfe[\x00l\x00", b"[broken\nwait=7\n"):
                with self.subTest(path=damaged.name, data=data):
                    self.bootstrap.write_text("wait=7\n")
                    core.write_text("; preserve me\n[loader]\n")
                    damaged.write_bytes(data)
                    before = {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}
                    for args in ((), ("--apply",)):
                        result = self.run_tool(*args)
                        self.assertNotEqual(result.returncode, 0, result.stdout)
                        self.assertIn("no files changed", result.stderr)
                        after = {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}
                        self.assertEqual(after, before)
                    self.assertFalse(meta.exists())

    def test_migration_refuses_a_config_path_that_is_a_directory(self):
        self.bootstrap.write_text("wait=7\n")
        core = self.root / "DefianceLoader" / "config" / "settings.ini"
        core.mkdir(parents=True)
        (core / "keep.txt").write_text("keep")
        result = self.run_tool("--apply")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no files changed", result.stderr)
        self.assertEqual((core / "keep.txt").read_text(), "keep")
        self.assertFalse((core.parent / "defiance-config.ini").exists())


if __name__ == "__main__":
    unittest.main()
