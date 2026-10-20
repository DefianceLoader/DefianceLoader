"""Executable scratch memory and field writers for the moving-actions host tests.

The fake chassis, weapon and grenade objects the tests build live in
read-write-execute pages, so a plugin's detour can run against them and a
Python callback can stand in for a trampoline. Every page stays in KEEP for
the life of the process.
"""
import ctypes as C
from ctypes import wintypes as W

K = C.WinDLL("kernel32", use_last_error=True)
K.LoadLibraryExW.argtypes = [W.LPCWSTR, C.c_void_p, W.DWORD]
K.LoadLibraryExW.restype = C.c_void_p
K.FreeLibrary.argtypes = [C.c_void_p]
K.VirtualAlloc.argtypes = [C.c_void_p, C.c_size_t, W.DWORD, W.DWORD]
K.VirtualAlloc.restype = C.c_void_p
KEEP = []


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def alloc(size):
    p = K.VirtualAlloc(None, max(size, 8), 0x3000, 0x40)
    if not p:
        raise OSError(C.get_last_error())
    KEEP.append(p)
    C.memset(p, 0, size)
    return p


def p64(address, offset, value):
    C.c_uint64.from_address(address + offset).value = value


def i32(address, offset, value):
    C.c_int32.from_address(address + offset).value = value


def f32(address, offset, value):
    C.c_float.from_address(address + offset).value = value


class GameSymbol(C.Structure):
    _fields_ = [("module", C.c_char_p), ("build", C.c_char_p), ("rva", C.c_size_t),
                ("address", C.c_size_t), ("expected", C.c_void_p), ("expected_len", C.c_size_t),
                ("span", C.c_uint32), ("flags", C.c_uint32)]


class Services(C.Structure):
    _fields_ = [("version", C.c_uint32), ("size", C.c_uint32), ("register", C.c_void_p),
                ("query", C.c_void_p)]


def serve_game_symbols(lib, base, symbols):
    """Hands `lib` a stand-in for Core's game-symbols v1 service.

    `symbols` maps (catalog name, use) to a logic.dll rva in the image mapped
    at `base`; any other name or use is refused with status 5, as Core
    refuses a name it does not publish."""
    expected = {rva: C.create_string_buffer(C.string_at(base + rva, 16), 16)
                for rva in symbols.values()}

    @C.CFUNCTYPE(C.c_uint32, C.c_char_p, C.c_uint32, C.c_uint32, C.POINTER(GameSymbol))
    def resolve(name, abi, use, out):
        rva = symbols.get((name, use)) if abi == 1 else None
        if rva is None:
            return 5
        out[0] = GameSymbol(b"logic.dll", b"test", rva, base + rva,
                            C.addressof(expected[rva]), 16, 0, 1)
        return 0
    table = (C.c_void_p * 1)(C.cast(resolve, C.c_void_p))

    @C.CFUNCTYPE(C.c_void_p, C.c_char_p, C.c_char_p, C.c_uint32, C.c_size_t)
    def query(provider, name, version, size):
        if (provider, name, version, size) == (b"defiance.core", b"game-symbols", 1, 8):
            return C.addressof(table)
        return None
    KEEP.extend((expected, resolve, table, query))
    services = Services(1, 24, 0, C.cast(query, C.c_void_p))
    KEEP.append(services)  # the plugin keeps the pointer for later queries
    lib.defiance_plugin_services.argtypes = [C.POINTER(Services)]
    check(lib.defiance_plugin_services(C.byref(services)) == 0, "services handshake refused")
