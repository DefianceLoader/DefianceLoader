"""Host-level ABI tests for the paired vehicle braking example DLLs.

The DLLs are inputs: this test never builds either example. Pass both release
DLLs explicitly so the caller can stamp the check against those artifacts.

Each plugin finds the arrival callback through RTTI and a whole-body signature,
both through Core's sites service, which [`FakeSites`] stands in for. Both read a synthetic
logic.dll ([`synthetic_image`]) with just enough PE header and RTTI for that
walk, or a real one mapped by the native test.
"""
import ctypes as C
import json
import pathlib
import re
import struct
import sys
import unittest

RUST_DLL = CPP_DLL = RUST_SOURCE = CPP_SOURCE = RUST_MANIFEST = CPP_MANIFEST = None

LOG_INFO, LOG_WARN, LOG_ERROR = 0, 1, 2
OK, UNAVAILABLE, AMBIGUOUS, INVALID = 0, 2, 3, 6

CHASSIS = ".?AVBaseTechChassisFacet@Leonardo@@"
SHARING = (".?AVCarChassisFacet@Leonardo@@", ".?AVTankChassisFacet@Leonardo@@")
SLOT = 48
OUTPUTS = (0x1d4, 0x1d0, 0x200, 0x204, 0x208)

# The synthetic image's layout: one code section from CODE to DATA, the
# callback body at BODY, a ret stub every other slot points at, and each
# class's type descriptor, locator and vtable in the data after it.
IMAGE_SIZE, CODE, BODY, STUB, DUPLICATE, DATA = 0x4000, 0x1000, 0x1000, 0x1800, 0x1c00, 0x2000
DEFAULT = object()  # The harness's own Api; None passes a null pointer.
FAULTS = ("missing", "duplicate", "unshared", "no vtable")


class Api(C.Structure):
    _fields_ = [("abi_version", C.c_uint32), ("reserved", C.c_uint32)] + [
        (name, C.c_void_p) for name in (
            "log", "module_base", "module_size", "find_pattern", "find_pattern_at",
            "hook", "hook_exact", "hook_call", "unhook", "rtti_method",
            "vtable_slot", "config_get", "patch_bytes")]


class Plugin(C.Structure):
    _fields_ = [("abi_version", C.c_uint32), ("name", C.c_char_p),
                ("version", C.c_char_p), ("init", C.c_void_p), ("stop", C.c_void_p)]


class ContractEntry(C.Structure):
    _fields_ = [("module", C.c_char_p), ("rva", C.c_size_t), ("kind", C.c_uint32),
                ("before", C.POINTER(C.c_uint8)), ("before_len", C.c_size_t),
                ("after", C.POINTER(C.c_uint8)), ("after_len", C.c_size_t)]


class Contract(C.Structure):
    _fields_ = [("version", C.c_uint32), ("size", C.c_uint32),
                ("entries", C.POINTER(ContractEntry)), ("count", C.c_size_t)]


class ServiceApi(C.Structure):
    _fields_ = [("version", C.c_uint32), ("size", C.c_uint32),
                ("register_service", C.c_void_p), ("query_service", C.c_void_p)]


class SiteAlternative(C.Structure):
    _fields_ = [("pattern", C.c_char_p), ("offset", C.c_size_t)]


SITES_FUNCS = (
    ("find", (C.c_char_p, C.POINTER(SiteAlternative), C.c_size_t,
              C.POINTER(C.c_size_t), C.POINTER(C.c_size_t))),
    ("call_target", (C.c_char_p, C.c_size_t, C.POINTER(C.c_size_t))),
    ("branch_target", (C.c_char_p, C.c_size_t, C.POINTER(C.c_size_t))),
    ("rip_target", (C.c_char_p, C.c_size_t, C.c_size_t, C.POINTER(C.c_size_t))),
    ("expect", (C.c_char_p, C.c_size_t, C.POINTER(C.c_uint8), C.c_size_t)),
    ("primary_vtable", (C.c_char_p, C.c_char_p, C.POINTER(C.c_size_t), C.POINTER(C.c_size_t))),
    ("vtable_method", (C.c_char_p, C.c_char_p, C.c_size_t, C.POINTER(C.c_size_t))),
    ("read", (C.c_char_p, C.c_size_t, C.POINTER(C.c_uint8), C.c_size_t)),
)


class SitesV1(C.Structure):
    _fields_ = [(name, C.c_void_p) for name, _ in SITES_FUNCS]


def source_pattern(source):
    """The arrival signature the plugin's source declares, as compact hex."""
    text = source.read_text(encoding="utf-8")
    # The declaration: `ARRIVAL_PATTERN[] =` in C++, `ARRIVAL_PATTERN: &CStr =` in Rust.
    declaration = re.search(r"ARRIVAL_PATTERN\s*(\[\]|:)", text)
    chunks = []
    if declaration:
        start = declaration.start()
        chunks = re.findall(r'"([0-9a-fA-F?]+)"', text[start:text.find(";", start) + 1])
    if not chunks:
        raise ValueError(f"no arrival signature in {source}")
    return "".join(chunks)


def pattern_bytes(pattern, fill=0x90):
    return bytes(fill if pattern[i:i + 2] == "??" else int(pattern[i:i + 2], 16)
                 for i in range(0, len(pattern), 2))


def pattern_regex(pattern):
    pattern = pattern.replace(" ", "")
    body = b"".join(b"." if pattern[i:i + 2] == "??"
                    else re.escape(bytes((int(pattern[i:i + 2], 16),)))
                    for i in range(0, len(pattern), 2))
    return re.compile(b"(?=" + body + b")", re.DOTALL)


def code_ranges(data):
    pe = struct.unpack_from("<I", data, 0x3c)[0]
    if data[pe:pe + 4] != b"PE\0\0":
        return []
    sections, optional = struct.unpack_from("<H", data, pe + 6)[0], struct.unpack_from("<H", data, pe + 20)[0]
    out = []
    for i in range(sections):
        s = pe + 24 + optional + i * 40
        size, va = struct.unpack_from("<II", data, s + 8)
        if struct.unpack_from("<I", data, s + 36)[0] & 0x20000000:
            out.append((va, va + size))
    return out


def primary_vtable(data, base, name):
    """(status, rva of the first method, method count) of `name`'s primary
    vtable, walked as the sites service walks it."""
    code = code_ranges(data)
    found = []
    for hit in re.finditer(re.escape(name.encode() + b"\0"), data):
        td = hit.start() - 16
        if td < 0:
            continue
        for ref in re.finditer(re.escape(struct.pack("<I", td)), data):
            locator = ref.start() - 12
            if locator < 0 or locator % 4:
                continue
            signature, offset = struct.unpack_from("<II", data, locator)
            if signature > 1 or offset != 0:
                continue
            for meta in re.finditer(re.escape(struct.pack("<Q", base + locator)), data):
                if meta.start() % 8 == 0:
                    found.append(meta.start() + 8)
    if len(found) != 1:
        return (AMBIGUOUS if found else UNAVAILABLE), 0, 0
    count = 0
    while found[0] + 8 * count + 8 <= len(data):
        value = struct.unpack_from("<Q", data, found[0] + 8 * count)[0]
        rva = value - base
        if value < base or rva >= len(data) or not any(a <= rva < b for a, b in code):
            break
        count += 1
    return OK, found[0], count


class FakeSites:
    """Core's sites service, version 1, over the harness's logic.dll."""
    def __init__(self, view):
        self.view = view
        self.calls = []
        self.callbacks = [C.CFUNCTYPE(C.c_uint32, *args)(getattr(self, name))
                          for name, args in SITES_FUNCS]
        self.table = SitesV1(*(C.cast(cb, C.c_void_p).value for cb in self.callbacks))

    def _module(self, module, call):
        self.calls.append(call)
        return module is not None and module.lower() == b"logic.dll"

    def find(self, module, alternatives, count, out_rva, out_index):
        if not self._module(module, "find") or not alternatives:
            return INVALID
        data, _ = self.view()
        hits = {}
        for i in range(count):
            alternative = alternatives[i]
            for match in pattern_regex(alternative.pattern.decode()).finditer(data):
                hits.setdefault(match.start() + alternative.offset, i)
        if len(hits) != 1:
            return AMBIGUOUS if hits else UNAVAILABLE
        (rva, index), = hits.items()
        out_rva[0] = rva
        if out_index:
            out_index[0] = index
        return OK

    def call_target(self, *_):
        return INVALID

    def branch_target(self, *_):
        return INVALID

    def rip_target(self, *_):
        return INVALID

    def expect(self, module, rva, data, length):
        if not self._module(module, "expect") or not data:
            return INVALID
        image, _ = self.view()
        if rva + length > len(image):
            return INVALID
        return OK if image[rva:rva + length] == C.string_at(data, length) else UNAVAILABLE

    def primary_vtable(self, module, name, out_rva, out_count):
        if not self._module(module, "primary_vtable") or name is None:
            return INVALID
        status, rva, count = primary_vtable(*self.view(), name.decode())
        if status == OK:
            out_rva[0] = rva
            if out_count:
                out_count[0] = count
        return status

    def vtable_method(self, module, name, slot, out_rva):
        if not self._module(module, "vtable_method") or name is None:
            return INVALID
        data, base = self.view()
        status, rva, count = primary_vtable(data, base, name.decode())
        if status != OK:
            return status
        if slot >= count:
            return UNAVAILABLE
        out_rva[0] = struct.unpack_from("<Q", data, rva + 8 * slot)[0] - base
        return OK

    def read(self, module, rva, out, length):
        if not self._module(module, "read"):
            return INVALID
        data, _ = self.view()
        if rva + length > len(data):
            return INVALID
        C.memmove(out, data[rva:rva + length], length)
        return OK


def synthetic_image(pattern, fault=None):
    """A logic.dll with one code section holding the callback body, and the
    three chassis classes' RTTI with slot 48 pointing at it. `fault` breaks
    one thing the plugins check."""
    image = C.create_string_buffer(IMAGE_SIZE)
    base = C.addressof(image)

    def put(offset, data):
        C.memmove(base + offset, data, len(data))

    put(0, b"MZ")
    put(0x3c, struct.pack("<I", 0x40))
    put(0x40, b"PE\0\0" + struct.pack("<HH", 0x8664, 1))
    put(0x54, struct.pack("<H", 0xf0))
    put(0x58, struct.pack("<H", 0x20b))
    put(0x58 + 56, struct.pack("<I", IMAGE_SIZE))
    section = 0x58 + 0xf0
    put(section, b".text\0\0\0" + struct.pack("<IIII", DATA - CODE, CODE, DATA - CODE, CODE))
    put(section + 36, struct.pack("<I", 0x60000020))
    body = pattern_bytes(pattern)
    if STUB - BODY < len(body) or DATA - DUPLICATE < len(body):
        raise ValueError("the arrival body no longer fits the synthetic image")
    put(BODY, body)
    put(STUB, b"\xc3")
    if fault == "missing":
        changed = next(i for i in range(20, len(body)) if pattern[2 * i:2 * i + 2] != "??")
        put(BODY + changed, bytes((body[changed] ^ 0xff,)))
    if fault == "duplicate":
        put(DUPLICATE, body)
    for i, name in enumerate((CHASSIS, *SHARING)):
        td, locator, vtable = DATA + i * 0x100, DATA + 0x80 + i * 0x100, DATA + 0x800 + i * 0x200
        mangled = name.replace("Car", "Cxr") if fault == "no vtable" else name
        put(td + 16, mangled.encode() + b"\0")
        put(locator, struct.pack("<IIIIII", 1, 0, 0, td, 0, locator))
        target = STUB if fault == "unshared" and name == SHARING[1] else BODY
        slots = [STUB] * SLOT + [target]
        put(vtable, struct.pack("<Q", base + locator)
            + b"".join(struct.pack("<Q", base + slot) for slot in slots) + b"\0" * 8)
    if fault is None:
        data = C.string_at(base, IMAGE_SIZE)
        for name in (CHASSIS, *SHARING):
            status, first, count = primary_vtable(data, base, name)
            assert status == OK and count == SLOT + 1, (name, status, count)
            assert struct.unpack_from("<Q", data, first + 8 * SLOT)[0] == base + BODY
    return image


class Harness:
    """Invoke only the documented exports, with loader-like callbacks.

    `image` is None for a fresh synthetic logic.dll (with `fault`), or the
    (address, size) of one mapped by the caller. C++ keeps the service table
    from its handshake in a DLL global, shared by every Harness on that DLL,
    so `init` and `contract` hand this Harness's table over first.
    """
    def __init__(self, path, ident, source, image=None, fault=None):
        self.dll = C.CDLL(str(path))
        self.entry = self.dll.defiance_plugin
        self.entry.argtypes, self.entry.restype = [], C.POINTER(Plugin)
        self.contract_fn = self.dll.defiance_patch_contract_v1
        self.contract_fn.argtypes, self.contract_fn.restype = [C.POINTER(Api)], C.POINTER(Contract)
        self.services = getattr(self.dll, "defiance_plugin_services", None)
        if self.services is not None:
            self.services.argtypes, self.services.restype = [C.POINTER(ServiceApi)], C.c_int32
        self.ident = ident.encode()
        self.pattern = source_pattern(source)
        if image is None:
            self._image = synthetic_image(self.pattern, fault)
            self.base, self.size = C.addressof(self._image), IMAGE_SIZE
        else:
            self.base, self.size = image
        self.setting = None
        self.sites_available = True
        self.logs = []
        self.hooks = []
        self.fail_hook = False
        self.delay_trampoline = False
        self.original_slots = []
        self.original_calls = 0
        self.stock_values = (0.25, 2.5, 1.5, 0.0, 2.0)
        self.original = C.CFUNCTYPE(None, C.c_void_p, C.c_void_p)(self._original)
        self.callbacks = []
        self.sites = FakeSites(lambda: (C.string_at(self.base, self.size), self.base))
        self.api = self._api()
        self.service_api = self._service_api()

    def messages(self, level=None):
        return [message for lvl, message in self.logs if level is None or lvl == level]

    def _keep(self, typ, fn):
        cb = typ(fn)
        self.callbacks.append(cb)
        return C.cast(cb, C.c_void_p).value

    def _original(self, chassis, record):
        self.original_calls += 1
        for offset, value in zip(OUTPUTS, self.stock_values):
            C.c_float.from_address(record + offset).value = value

    def invoke_detour(self, mode=1, values=(0.25, 2.5, 1.5, 0.0, 2.0)):
        chassis, record = C.create_string_buffer(0x480), C.create_string_buffer(0x2f0)
        C.c_uint32.from_buffer(chassis, 0x320).value = mode
        C.memset(record, 0x5a, C.sizeof(record))
        self.stock_values = values
        before = self.original_calls
        detour = C.CFUNCTYPE(None, C.c_void_p, C.c_void_p)(self.hooks[-1][1])
        detour(C.addressof(chassis), C.addressof(record))
        self.assert_original_once(before)
        outputs = tuple(C.c_float.from_buffer(record, offset).value for offset in OUTPUTS)
        return outputs, bytes(record), bytes(chassis)

    def assert_original_once(self, before):
        if self.original_calls != before + 1:
            raise AssertionError(f"original callback ran {self.original_calls - before} times")

    def original_snapshot(self, mode, values):
        chassis, record = C.create_string_buffer(0x480), C.create_string_buffer(0x2f0)
        C.c_uint32.from_buffer(chassis, 0x320).value = mode
        C.memset(record, 0x5a, C.sizeof(record))
        self.stock_values = values
        before = self.original_calls
        self.original(C.addressof(chassis), C.addressof(record))
        self.assert_original_once(before)
        return bytes(record), bytes(chassis)

    def _api(self):
        def log(level, message): self.logs.append((level, message.decode()))
        def module_base(name):
            return self.base if name is not None and name.lower() == b"logic.dll" else None
        def module_size(base): return self.size if base == self.base else 0
        def hook(target, detour, count, out):
            self.hooks.append((target, detour, count))
            if self.fail_hook: return -1
            if self.delay_trampoline:
                self.original_slots.append(out)
            else:
                C.cast(out, C.POINTER(C.c_void_p))[0] = C.cast(self.original, C.c_void_p).value
            return 0
        def config(ident, key):
            if ident != self.ident or key != b"braking_window_percent" or self.setting is None:
                return None
            self._setting_buffer = C.create_string_buffer(str(self.setting).encode() + b"\0")
            return C.addressof(self._setting_buffer)
        funcs = [
            (C.CFUNCTYPE(None, C.c_uint32, C.c_char_p), log),
            (C.CFUNCTYPE(C.c_void_p, C.c_char_p), module_base),
            (C.CFUNCTYPE(C.c_size_t, C.c_void_p), module_size),
            (C.CFUNCTYPE(C.c_void_p, C.c_void_p, C.c_size_t, C.c_char_p), lambda *_: None),
            (C.CFUNCTYPE(C.c_void_p, C.c_void_p, C.c_size_t, C.c_char_p, C.c_size_t), lambda *_: None),
            (C.CFUNCTYPE(C.c_int, C.c_void_p, C.c_void_p, C.POINTER(C.c_void_p)), lambda *_: -1),
            (C.CFUNCTYPE(C.c_int, C.c_void_p, C.c_void_p, C.c_size_t, C.POINTER(C.c_void_p)), hook),
            (C.CFUNCTYPE(C.c_int, C.c_void_p, C.c_void_p, C.POINTER(C.c_void_p)), lambda *_: -1),
            (C.CFUNCTYPE(C.c_int, C.c_void_p), lambda *_: 0),
            (C.CFUNCTYPE(C.c_void_p, C.c_char_p, C.c_char_p), lambda *_: None),
            (C.CFUNCTYPE(C.c_void_p, C.c_char_p, C.c_size_t), lambda *_: None),
            (C.CFUNCTYPE(C.c_void_p, C.c_char_p, C.c_char_p), config),
            (C.CFUNCTYPE(C.c_int, C.c_void_p, C.c_void_p, C.c_void_p, C.c_size_t), lambda *_: -1),
        ]
        return Api(5, 0, *(self._keep(t, f) for t, f in funcs))

    def _service_api(self):
        def register(*_): return 1
        def query(provider, name, version, min_size):
            if (self.sites_available and provider == b"defiance.core" and name == b"sites"
                    and version == 1 and min_size <= C.sizeof(SitesV1)):
                return C.addressof(self.sites.table)
            return None
        return ServiceApi(1, C.sizeof(ServiceApi),
                          self._keep(C.CFUNCTYPE(C.c_int32, C.c_char_p, C.c_uint32, C.c_void_p,
                                                 C.c_size_t), register),
                          self._keep(C.CFUNCTYPE(C.c_void_p, C.c_char_p, C.c_char_p, C.c_uint32,
                                                 C.c_size_t), query))

    def _handshake(self):
        if self.services is not None and self.services(C.byref(self.service_api)) != 0:
            raise AssertionError("the service handshake was refused")

    def descriptor(self):
        return self.entry().contents

    def init(self, api=DEFAULT):
        self._handshake()
        init = C.CFUNCTYPE(C.c_int, C.POINTER(Api))(self.descriptor().init)
        return init(C.byref(self.api) if api is DEFAULT else api)

    def contract(self, api=DEFAULT):
        self._handshake()
        return self.contract_fn(C.byref(self.api) if api is DEFAULT else api)


EXAMPLES = (("example.vehicle-braking.rust", "RUST"), ("example.vehicle-braking.cpp", "CPP"))


def example(lang):
    return {"RUST": (RUST_DLL, RUST_SOURCE), "CPP": (CPP_DLL, CPP_SOURCE)}[lang]


def harness(ident, lang, **kwargs):
    path, source = example(lang)
    return Harness(path, ident, source, **kwargs)


class BrakingExamples(unittest.TestCase):
    def setUp(self):
        for path in (RUST_DLL, CPP_DLL, RUST_SOURCE, CPP_SOURCE, RUST_MANIFEST, CPP_MANIFEST):
            self.assertIsNotNone(path, "pass the six explicit DLL/source/manifest paths")
            self.assertTrue(path.is_file(), f"missing explicit test input: {path}")

    def assert_only_outputs_changed(self, host, mode, values, result):
        _, record, chassis = result
        baseline_record, baseline_chassis = host.original_snapshot(mode, values)
        changed = {i for offset in OUTPUTS for i in range(offset, offset + 4)}
        self.assertEqual(bytes(v for i, v in enumerate(record) if i not in changed),
                         bytes(v for i, v in enumerate(baseline_record) if i not in changed))
        self.assertEqual(chassis, baseline_chassis)

    def test_manifests(self):
        expected_ids = [ident for ident, _ in EXAMPLES]
        for index, (manifest_path, dll) in enumerate(((RUST_MANIFEST, RUST_DLL), (CPP_MANIFEST, CPP_DLL))):
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            adjacent = dll.with_suffix(".plugin.json")
            self.assertTrue(adjacent.is_file(), f"missing DLL-adjacent manifest: {adjacent}")
            self.assertEqual(json.loads(adjacent.read_text(encoding="utf-8")), manifest,
                             f"built manifest differs from {manifest_path}")
            self.assertEqual(manifest["id"], expected_ids[index])
            self.assertEqual(manifest["dll"], dll.name)
            self.assertEqual((manifest["version"], manifest["abi"]), ("0.1.0", 5))
            self.assertEqual(manifest["group"], "examples")
            self.assertFalse(manifest["hot_reload"])
            self.assertFalse(manifest["multiplayer_safe"])
            self.assertTrue(manifest["patch_contract"])
            # Both reach Core's sites service.
            self.assertEqual(manifest["depends"], [{"id": "defiance.core"}])
            peer = expected_ids[1 - index]
            self.assertEqual(set(manifest["conflicts"]), {peer, "defiance.vehicle-arrival"})
            settings = {setting["key"]: setting for setting in manifest["settings"]}
            self.assertEqual((settings["enabled"]["type"], settings["enabled"]["default"]),
                             ("bool", "true"))
            self.assertEqual(settings["braking_window_percent"]["type"], "int")
            self.assertEqual(settings["braking_window_percent"]["default"], "50")
            self.assertIn("restart", settings["braking_window_percent"]["description"].lower())

    def test_same_signature(self):
        self.assertEqual(source_pattern(RUST_SOURCE), source_pattern(CPP_SOURCE))

    def test_stock_setting(self):
        for ident, lang in EXAMPLES:
            h = harness(ident, lang)
            p = h.descriptor()
            self.assertEqual((p.abi_version, p.name, p.version), (5, h.ident, b"0.1.0"))
            h.setting = "100"
            self.assertEqual(h.init(), 0)
            self.assertEqual(h.hooks, [])
            self.assertEqual(h.sites.calls, [])
            self.assertIn("vehicle braking: stock braking; no hook installed", h.messages(LOG_INFO))
            c = h.contract().contents
            self.assertEqual((c.version, c.size, c.count), (1, C.sizeof(Contract), 0))

    def test_active(self):
        # Each plugin resolves the callback in the synthetic image the way it
        # would in the game: RTTI slot, shared by both chassis, whole body.
        active_contracts, paired_outputs = [], []
        for ident, lang in EXAMPLES:
            for percent in ("50", "75"):
                h = harness(ident, lang)
                h.delay_trampoline = True
                h.setting = percent
                self.assertEqual(h.init(), 0, h.logs)
                self.assertIn(f"vehicle braking: installed ({percent}% braking window)",
                              h.messages(LOG_INFO))
                self.assertEqual(h.hooks[-1][0], h.base + BODY)
                self.assertEqual(h.hooks[-1][2], 10)
                self.assertIn("vtable_method", h.sites.calls)
                self.assertIn("find", h.sites.calls)
                # The plugin must keep the output slot alive after init returns;
                # the loader publishes the trampoline later.
                C.cast(h.original_slots[-1], C.POINTER(C.c_void_p))[0] = \
                    C.cast(h.original, C.c_void_p).value
                contract = h.contract().contents
                self.assertEqual((contract.version, contract.size, contract.count),
                                 (1, C.sizeof(Contract), 1))
                entry = contract.entries[0]
                self.assertEqual(entry.module.lower(), b"logic.dll")
                self.assertEqual((entry.rva, entry.kind, entry.before_len, entry.after_len),
                                 (BODY, 1, 10, 0))
                self.assertFalse(bool(entry.after))
                self.assertEqual(bytes(entry.before[:10]), pattern_bytes(h.pattern)[:10])
                active_contracts.append(bytes(entry.before[:10]))
                # The detour calls the published trampoline once, tightens only
                # a fractional destination ratio, and keeps every other byte.
                values = (0.25, 2.5, 1.5, 0.0, 2.0)
                detoured = h.invoke_detour(values=values)
                ratio = min(0.25 * 100 / int(percent), 1.0)
                for got, want in zip(detoured[0], (ratio, 10 * ratio, 6 * ratio, 0.0, 8 * ratio)):
                    self.assertAlmostEqual(got, want, places=6)
                self.assert_only_outputs_changed(h, 1, values, detoured)
                paired_outputs.append(detoured)
                near_cap = (0.95, 9.5, 5.7, 0.0, 7.6)
                capped = h.invoke_detour(values=near_cap)
                for got, want in zip(capped[0], (1.0, 10.0, 6.0, 0.0, 8.0)):
                    self.assertAlmostEqual(got, want, places=5)
                self.assert_only_outputs_changed(h, 1, near_cap, capped)
                for mode in (0, 2, 3):
                    unchanged = h.invoke_detour(mode=mode, values=values)
                    self.assertEqual(unchanged[0], values)
                    self.assert_only_outputs_changed(h, mode, values, unchanged)
                for ratio in (0.0, 1.0, -0.2, float("nan"), float("inf")):
                    invalid_ratio = (ratio, 2.5, 1.5, 0.0, 2.0)
                    result = h.invoke_detour(values=invalid_ratio)
                    actual = b"".join(result[1][offset:offset + 4] for offset in OUTPUTS)
                    self.assertEqual(actual, b"".join(struct.pack("<f", v) for v in invalid_ratio))
                    self.assert_only_outputs_changed(h, 1, invalid_ratio, result)
                for bad_values in (
                    (0.25, -1.0, 1.5, 0.0, 2.0),
                    (0.25, 2.5, float("nan"), 0.0, 2.0),
                    (0.25, 2.5, 1.5, float("inf"), 2.0),
                    (0.25, float("inf"), 1.5, 0.0, 2.0),
                    (0.5, 3.4e38, 1.5, 0.0, 2.0),
                    (0.5, 5.0, 3.4e38, 0.0, 2.0),
                    (0.5, 5.0, 1.5, 0.0, 3.4e38),
                ):
                    unchanged = h.invoke_detour(values=bad_values)
                    self.assert_only_outputs_changed(h, 1, bad_values, unchanged)
                    for want, offset in zip(bad_values, OUTPUTS):
                        self.assertEqual(unchanged[1][offset:offset + 4], struct.pack("<f", want))
        for rust_index, cpp_index in ((0, 2), (1, 3)):
            self.assertEqual(paired_outputs[rust_index], paired_outputs[cpp_index])
            self.assertEqual(active_contracts[rust_index], active_contracts[cpp_index])

    def test_unsupported_build(self):
        # A build whose callback the plugin does not recognize is not an
        # error: it warns, stays loaded, declares nothing and hooks nothing.
        for ident, lang in EXAMPLES:
            for fault in FAULTS:
                with self.subTest(lang=lang, fault=fault):
                    h = harness(ident, lang, fault=fault)
                    h.setting = "75"
                    self.assertEqual(h.init(), 0, h.logs)
                    self.assertEqual(h.hooks, [])
                    warnings = h.messages(LOG_WARN)
                    self.assertTrue(any(m.startswith("vehicle braking: not a supported build (")
                                        and m.endswith("); no writes made") for m in warnings),
                                    h.logs)
                    contract = h.contract()
                    self.assertTrue(bool(contract))
                    self.assertEqual(contract.contents.count, 0)

    def test_sites_service_unavailable(self):
        for ident, lang in EXAMPLES:
            with self.subTest(lang=lang):
                h = harness(ident, lang)
                h.setting = "75"
                h.sites_available = False
                self.assertNotEqual(h.init(), 0)
                self.assertEqual(h.hooks, [])
                self.assertTrue(any("sites service is unavailable" in m for m in h.messages(LOG_ERROR)),
                                h.logs)
                self.assertFalse(bool(h.contract()))

    def test_host_rejected(self):
        # Null API, ABI mismatch and nonzero reserved are rejected before any
        # callback is called.
        for ident, lang in EXAMPLES:
            h = harness(ident, lang)
            h.setting = "75"
            self.assertNotEqual(h.init(None), 0)
            self.assertFalse(bool(h.contract(None)))
            for field, value in (("abi_version", 4), ("reserved", 1)):
                bad = Api.from_buffer_copy(h.api)
                setattr(bad, field, value)
                self.assertNotEqual(h.init(C.byref(bad)), 0)
                self.assertFalse(bool(h.contract(C.byref(bad))))
            self.assertEqual((h.logs, h.hooks), ([], []))

    def test_bad_setting(self):
        for ident, lang in EXAMPLES:
            for setting in (None, "", "49", "101", "50.0", "abc"):
                with self.subTest(lang=lang, setting=setting):
                    h = harness(ident, lang)
                    h.setting = setting
                    self.assertNotEqual(h.init(), 0)
                    self.assertFalse(bool(h.contract()))
                    self.assertEqual(h.hooks, [])
                    self.assertTrue(any("braking_window_percent" in m
                                        for m in h.messages(LOG_ERROR)), h.logs)

    def test_hook_refused(self):
        for ident, lang in EXAMPLES:
            h = harness(ident, lang)
            h.setting = "75"
            h.fail_hook = True
            self.assertNotEqual(h.init(), 0)
            self.assertEqual(h.hooks[0][2], 10)
            self.assertTrue(any("hook refused" in m for m in h.messages(LOG_ERROR)), h.logs)
            self.assertEqual(h.contract().contents.count, 1)


def parse_paths():
    import argparse
    parser = argparse.ArgumentParser()
    for name in ("rust-dll", "cpp-dll", "rust-source", "cpp-source", "rust-manifest", "cpp-manifest"):
        parser.add_argument(f"--{name}", type=pathlib.Path, required=True)
    args, remaining = parser.parse_known_args()
    paths = tuple(p.resolve() for p in (args.rust_dll, args.cpp_dll, args.rust_source,
                                        args.cpp_source, args.rust_manifest, args.cpp_manifest))
    return paths, remaining


if __name__ == "__main__":
    (RUST_DLL, CPP_DLL, RUST_SOURCE, CPP_SOURCE, RUST_MANIFEST, CPP_MANIFEST), remaining = parse_paths()
    unittest.main(argv=[sys.argv[0], *remaining])
