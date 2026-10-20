"""Check that the weapon-drop plugin resolves its sites on every local build.

Pass the plugin's parity-test DLL as the first argument and Core's as the
second. This test maps local PE images as the loader does and calls only the
plugin's resolve export, which takes the names Core's game-symbol catalog
holds from Core's parity export over the same image; it does not execute code
from a game image. The September 2026 builds must resolve and the
December 2025 builds, which the plugin does not support, must be refused.
"""
import ctypes as C
import pathlib
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import builds
from pe import Image


PLUGIN_PATH = pathlib.Path(sys.argv.pop(1)).resolve() if len(sys.argv) > 1 else None
CORE_PATH = pathlib.Path(sys.argv.pop(1)).resolve() if len(sys.argv) > 1 else None
CATALOG = C.CFUNCTYPE(C.c_size_t, C.c_char_p)


def supported(build):
    return build.date >= "2026-09"


def mapped_image(image):
    """Return the PE image with sections placed at their RVAs and zero-fill."""
    pe = image.pe
    size = pe.OPTIONAL_HEADER.SizeOfImage
    result = bytearray(size)
    header_size = min(pe.OPTIONAL_HEADER.SizeOfHeaders, len(image.data), size)
    result[:header_size] = image.data[:header_size]
    for section in pe.sections:
        start = section.VirtualAddress
        if start >= size or not section.SizeOfRawData:
            continue
        end = min(size, start + section.SizeOfRawData)
        raw_start = section.PointerToRawData
        raw_end = raw_start + (end - start)
        result[start:end] = image.data[raw_start:raw_end]
    return result


class Plugin:
    def __init__(self, path, core):
        self.dll = C.CDLL(str(path))
        self.resolve = self.dll.weapon_drops_test_resolve
        self.resolve.argtypes = [C.c_void_p, C.c_size_t, C.c_size_t, CATALOG]
        self.resolve.restype = C.c_int
        self.core = C.CDLL(str(core))
        self.symbol = self.core.defiance_test_game_symbol
        self.symbol.argtypes = [C.c_void_p, C.c_size_t, C.c_size_t, C.c_char_p]
        self.symbol.restype = C.c_size_t

    def catalog(self, image, base):
        """Core's catalog over the whole of `image`."""
        buffer = (C.c_ubyte * len(image)).from_buffer(image)
        return CATALOG(lambda name: self.symbol(C.addressof(buffer), len(image), base, name))

    def check(self, image, base, size=None):
        buffer = (C.c_ubyte * len(image)).from_buffer(image)
        size = len(image) if size is None else size
        return self.resolve(C.addressof(buffer), size, base, self.catalog(image, base))


class WeaponDropResolveTests(unittest.TestCase):
    def setUp(self):
        if PLUGIN_PATH is None:
            self.fail("pass the weapon-drops parity-test DLL path")
        if CORE_PATH is None:
            self.fail("pass Core's parity-test DLL path")
        for path in (PLUGIN_PATH, CORE_PATH):
            if not path.is_file():
                self.fail(f"parity-test DLL is missing: {path.name}")
        self.plugin = Plugin(PLUGIN_PATH, CORE_PATH)

    def local(self):
        """Yield (build, image base, mapped image) for each local logic.dll."""
        found = [build for build in builds.on_disk() if build.logic.is_file()]
        if not found:
            self.skipTest("no local logic.dll reference builds")
        for build in found:
            image = Image(build.logic)
            yield build, image.pe.OPTIONAL_HEADER.ImageBase, mapped_image(image)

    def test_supported_builds_resolve_and_others_are_refused(self):
        for build, base, image in self.local():
            with self.subTest(build=build.name):
                self.assertEqual(self.plugin.check(image, base) == 0, supported(build))

    def test_null_and_truncated_images_are_refused(self):
        for build, base, image in self.local():
            if not supported(build):
                continue
            catalog = self.plugin.catalog(image, base)
            self.assertNotEqual(self.plugin.resolve(None, len(image), base, catalog), 0)
            self.assertNotEqual(self.plugin.check(image, base, size=len(image) // 2), 0)
            self.assertNotEqual(self.plugin.check(image, base, size=0), 0)


if __name__ == "__main__":
    unittest.main()
