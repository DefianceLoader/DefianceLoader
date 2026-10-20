"""Check that defiance-sig.exe (`tools/sig`) answers as `tools/site_signatures.py`
does, on the reference build and the newest build of each store.

The corpus is every signature the `sites.rs` files carry
(`crates/core/src/sites.rs`, `plugins/*/src/sites.rs`): `check` must count and
place each one as the Python scan does in both DLLs of each build; `make` must
write the same signature for a sample of the sites they find, and `merge` the
same alternatives across the three builds. `--all` checks every site instead of
the sample (minutes; run it after changing either tool's search).

The exe comes from `cargo build --release` (the loader task). Run through
tools/stamp.py so it reruns only when the exe, the DLLs in bin/ or the Python
tools change: the corpus only supplies sites, so editing a `sites.rs` does not
change what is checked."""
import argparse
import concurrent.futures
import pathlib
import re
import subprocess
import sys
import tempfile
import unittest

import builds
import site_signatures

ROOT = pathlib.Path(__file__).resolve().parent.parent
EXE = None
ALL = False
DLLS = ("logic", "game")
# Sites per build whose `make` output is compared, and sites shared by all three
# builds whose `merge` output is, unless --all.
MAKE_SAMPLE = 16
MERGE_SAMPLE = 6
WORKERS = 6
SIGNATURE = re.compile(r'"([0-9a-f?]{32,})"(?:\s*,\s*(0x[0-9a-f]+|\d+))?')


def test_builds():
    """The reference build and the newest build of each store."""
    present = [b for b in builds.on_disk() if b.present]
    newest = {b.store: b for b in present}
    names = dict.fromkeys([builds.REFERENCE, *(b.name for b in newest.values())])
    return [builds.build(n).require() for n in names]


def corpus():
    """[(text, offset of the site)] from every sites.rs, in file order."""
    files = [ROOT / "crates/core/src/sites.rs", *sorted(ROOT.glob("plugins/*/src/sites.rs"))]
    found = {}
    for path in files:
        for m in SIGNATURE.finditer(path.read_text(encoding="utf-8")):
            if len(m.group(1)) % 2 == 0:
                found.setdefault((m.group(1), int(m.group(2) or "0", 0)), None)
    return list(found)


def dll_path(build, dll):
    return str(getattr(builds.build(build), dll))


def check_line(sig, path, hits):
    line = f"{sig}  {path}: {len(hits)}"
    if 0 < len(hits) <= 16:
        line += " at " + ", ".join(f"{h:#x}" for h in hits)
    return line


def python_hits(build, dll, texts):
    return [site_signatures.hits(build, dll, t) for t in texts]


def python_make(build, dll, rva):
    try:
        found = site_signatures.group(dll, {build: rva})
    except SystemExit as error:
        return f"error: {error}"
    return "error" if found is None else f"{found[0]}  at {found[1]:#x}"


def python_merge(dll, sites):
    try:
        return [f"{t}  at {at:#x}" for t, at in site_signatures.find(dll, sites)]
    except SystemExit as error:
        return [f"error: {error}"]


def rust(*args):
    result = subprocess.run([str(EXE), *map(str, args)], capture_output=True, text=True, timeout=300)
    return result.returncode, result.stdout, result.stderr


def rust_lines(*args):
    code, out, err = rust(*args)
    return out.splitlines() if code in (0, 1) and out else [f"error: {err.strip()}"]


def sample(items, n):
    """`n` items spread evenly over `items`, or all of them with --all."""
    if ALL or len(items) <= n:
        return items
    step = len(items) / n
    return [items[int(i * step)] for i in range(n)]


class DefianceSigTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        assert EXE is not None and EXE.is_file(), f"missing explicit test input: {EXE}"
        cls.builds = [b.name for b in test_builds()]
        cls.corpus = corpus()
        texts = list(dict.fromkeys(t for t, _ in cls.corpus))
        cls.texts = texts
        cls.pool = concurrent.futures.ProcessPoolExecutor(WORKERS)
        jobs = {(b, d): cls.pool.submit(python_hits, b, d, texts) for b in cls.builds for d in DLLS}
        cls.hits = {key: dict(zip(texts, job.result())) for key, job in jobs.items()}

    @classmethod
    def tearDownClass(cls):
        cls.pool.shutdown()

    def sites(self, build):
        """{(dll, text, offset): rva} for the corpus signatures unique in `build`."""
        out = {}
        for dll in DLLS:
            for text, at in self.corpus:
                hits = self.hits[(build, dll)][text]
                if len(hits) == 1:
                    out[(dll, text, at)] = hits[0] + at
        return out

    def test_check_counts_as_the_python_scan(self):
        with tempfile.TemporaryDirectory(prefix="defiance-sig-") as temporary:
            listing = pathlib.Path(temporary) / "sigs.txt"
            listing.write_text("".join(f"{t}\n" for t in self.texts), encoding="utf-8")
            keys = [(b, d) for b in self.builds for d in DLLS]
            with concurrent.futures.ThreadPoolExecutor(len(keys)) as threads:
                got = threads.map(lambda k: rust_lines("check", dll_path(*k), "--file", listing), keys)
            for (build, dll), lines in zip(keys, got):
                path = dll_path(build, dll)
                expected = [check_line(t, path, self.hits[(build, dll)][t]) for t in self.texts]
                self.assertEqual(lines, expected, f"{build} {dll}")

    def test_check_exit_code(self):
        build = self.builds[0]
        path = dll_path(build, "logic")
        unique = next(t for t in self.texts if len(self.hits[(build, "logic")][t]) == 1)
        self.assertEqual(rust("check", path, unique)[0], 0)
        self.assertEqual(rust("check", path, "cc" * 4)[0], 1)
        self.assertEqual(rust("check", path, "zz")[0], 2)

    def test_make_writes_the_python_signature(self):
        cases = [(build, dll, rva) for build in self.builds
                 for (dll, _, _), rva in sample(sorted(self.sites(build).items()), MAKE_SAMPLE)]
        python = [self.pool.submit(python_make, *case) for case in cases]
        with concurrent.futures.ThreadPoolExecutor(WORKERS) as threads:
            made = list(threads.map(lambda c: rust_lines("make", dll_path(c[0], c[1]), hex(c[2])), cases))
        for case, expected, got in zip(cases, python, made):
            expected = expected.result()
            label = f"{case[0]} {case[1]} {case[2]:#x}"
            if expected.startswith("error"):
                self.assertTrue(got[0].startswith("error"), f"{label}: Rust wrote {got}, Python {expected}")
            else:
                self.assertEqual(got, [expected], label)

    def test_merge_writes_the_python_alternatives(self):
        per_build = [self.sites(b) for b in self.builds]
        shared = sorted(set(per_build[0]).intersection(*per_build[1:]))
        cases = [(key[0], {b: s[key] for b, s in zip(self.builds, per_build)})
                 for key in sample(shared, MERGE_SAMPLE)]
        python = [self.pool.submit(python_merge, dll, sites) for dll, sites in cases]
        for (dll, sites), expected in zip(cases, python):
            expected = expected.result()
            got = rust_lines("merge", *(f"{dll_path(b, dll)}={rva:#x}" for b, rva in sites.items()))
            if expected[0].startswith("error"):
                self.assertTrue(got[0].startswith("error"), f"{dll} {sites}: Rust wrote {got}")
            else:
                self.assertEqual(got, expected, f"{dll} {sites}")

    def test_rust_form(self):
        build = self.builds[0]
        (dll, _, _), rva = sorted(self.sites(build).items())[0]
        got = rust_lines("make", dll_path(build, dll), hex(rva), "--rust", "site")
        text, at = site_signatures.group(dll, {build: rva})
        self.assertEqual(got, [site_signatures.rust("site", [(text, at)])])


def main():
    global EXE, ALL
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=pathlib.Path, required=True)
    parser.add_argument("--all", action="store_true", help="compare every site, not a sample")
    args, rest = parser.parse_known_args()
    EXE, ALL = ROOT / args.exe, args.all
    unittest.main(argv=[sys.argv[0], *rest])


if __name__ == "__main__":
    main()
