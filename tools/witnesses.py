"""Layout witnesses: stock instructions that state each layout fact.

A unit's sites are signatures with the class offsets and vtable slots kept,
but a signature vouches only for its own window: the payload also embeds the
facts of a build's layout (`tools/layouts/*.json`) at places no site covers.
A witness is a stock instruction that reads one such fact, found by a
signature with every class displacement in its window wildcarded, so the same
pattern matches the reference, every variant and an unknown build alike and
the fact can be read off the matched bytes. Core reads them on an unknown pair
and turns down a candidate build whose facts the pair's code contradicts
(`plugins/core/src/layout_facts.rs`).

A fact gets a witness only where one signature matches once in every
supported build and reads that build's value there: the reference's
displacement in the release copies, the profile's in each variant.

    python tools/witnesses.py          write plugins/core/src/witnesses.rs
    python tools/witnesses.py check    fail when that file is stale

`check` ignores further arguments: `mise run test` names the generated file
after it so `tools/stamp.py` counts it among the check's inputs.
"""
import json
import pathlib
import sys

import builds
import offsetmap
import sigs

ROOT = pathlib.Path(__file__).resolve().parents[1]
OUT = ROOT / "plugins" / "core" / "src" / "witnesses.rs"
MODULES = (("logic", "logic.dll"), ("game", "game.dll"))
# The facts Core's tests read by name, as (module, symbol in `tools/build.py`'s
# symbol tables, reference value): each is the witness of a layout key with
# that reference displacement whose value in every build is the symbol's.
NAMED = (("logic", "squad_roster", 0x3b8),)


# How many of a key's stock occurrences are tried: a fact the first few do not
# pin down is left unwitnessed rather than searched for at length.
TRIES = 4


class Witnessing(sigs.Module):
    """A module whose signatures wildcard every class displacement as well,
    and stay short."""

    limit = 96

    def masked(self, ins):
        pattern, mask = super().masked(ins)
        if ins.disp_size and offsetmap.non_rip(ins):
            mask = bytearray(mask)
            mask[ins.disp_offset:ins.disp_offset + width(ins)] = bytes(width(ins))
            mask = bytes(mask)
        return pattern, mask


def width(ins):
    """`ins`'s displacement width. Capstone reports 2 for some SSE forms
    (`movd`), but x64 has no 16-bit displacement: those are 4."""
    return 4 if ins.disp_size == 2 else ins.disp_size


def disp(key):
    return int(key.split("|")[2], 16)


def profiles():
    """Each variant build with its layout profile, in build order."""
    out = []
    for b in builds.supported():
        if b.layout is not None and b.name not in builds.RELEASE_COPIES:
            out.append((b, json.loads(b.layout.read_text(encoding="utf-8"))))
    return out


def value(build, profile, which, key):
    """`key`'s value in `build`: the profile's, or the reference's own."""
    if profile is None:
        return disp(key)
    return profile[f"{which}_layout"].get(key, disp(key))


def witnesses(which):
    """(key, encoded pattern, displacement offset, size, {build: value}) for
    each layout key of `which` that has a witness, and the keys that have
    none."""
    variants = profiles()
    keys = sorted({k for _, p in variants for k in p[f"{which}_layout"]
                   if k.split("|")[1] not in ("rsp", "rbp")})
    ref = Witnessing(getattr(builds.reference(), which))
    others = [(b, None) for b in builds.supported()
              if b.name in builds.RELEASE_COPIES and b.name != builds.REFERENCE]
    others += variants
    modules = {b.name: sigs.Module(getattr(b, which)) for b, _ in others}
    occurrences = {}
    for b, _ in variants:
        for key, occ in offsetmap.analyze(which, str(getattr(b, which)))["occurrences"].items():
            occurrences.setdefault(key, []).extend(o[2] for o in occ)
    found, missing = [], []
    for key in keys:
        for at in list(dict.fromkeys(occurrences.get(key, ())))[:TRIES]:
            try:
                start, pattern, mask = ref.signature(at, [])
            except SystemExit:
                continue
            ins = next(ref.md.disasm(ref.image[at:at + 16], at))
            if not ins.disp_size or disp(key) != ins.disp:
                continue
            offset, size = at - start + ins.disp_offset, width(ins)
            values = {builds.REFERENCE: disp(key)}
            for b, profile in others:
                m = modules[b.name]
                hits = m.matches(pattern, mask)
                want = value(b, profile, which, key)
                if len(hits) != 1:
                    break
                got = int.from_bytes(m.image[hits[0] + offset:hits[0] + offset + size],
                                     "little", signed=True)
                if got != want:
                    break
                values[b.name] = got
            else:
                found.append((key, sigs.encode(pattern, mask), offset, size, values))
                break
        else:
            missing.append(key)
    return found, missing


def render(tables, named, missing):
    builds_in = [builds.REFERENCE] + [b.name for b, _ in profiles()]
    core = {builds.REFERENCE: "reference"}
    lines = [
        "// Generated by tools/witnesses.py from tools/layouts/*.json and the DLLs in",
        "// bin/: do not hand edit. Run `python tools/witnesses.py` to refresh it.",
        "",
        "/// Every witnessed layout fact, logic.dll's first.",
        "pub(crate) static WITNESSES: &[Witness] = &[",
    ]
    for module, rows in tables:
        for key, pattern, offset, size, _ in rows:
            lines.append(f"    Witness {{ module: {module!r}, key: {key!r},".replace("'", '"'))
            lines.append(f'        pattern: "{pattern}",')
            lines.append(f"        disp: {offset}, size: {size} }},")
    lines += ["];", "",
              "/// Each candidate build's value for every witness, in `WITNESSES` order.",
              "pub(crate) static VALUES: &[(&str, &[i32])] = &["]
    for name in builds_in:
        values = [rows_values[name] for _, rows in tables for *_, rows_values in rows]
        lines.append(f'    ("{core.get(name, name)}", &[')
        for i in range(0, len(values), 12):
            lines.append("        " + ", ".join(str(v) for v in values[i:i + 12]) + ",")
        lines.append("    ]),")
    lines += ["];", ""]
    for symbol, index in named:
        lines.append(f"/// The witness of `{symbol}`, an index into [`WITNESSES`].")
        lines.append("#[cfg(test)]")
        lines.append(f"pub(crate) const {symbol.upper()}: usize = {index};")
        lines.append("")
    lines.append(f"/// Layout keys no witness covers: {len(missing)}.")
    lines.append("pub(crate) static UNWITNESSED: &[&str] = &[")
    for key in missing:
        lines.append(f'    "{key}",')
    lines += ["];", ""]
    return "\n".join(lines)


def generate():
    tables, missing, named = [], [], []
    for which, module in MODULES:
        found, lost = witnesses(which)
        tables.append((module, found))
        missing += [f"{module} {k}" for k in lost]
    flat = [(module, row) for module, rows in tables for row in rows]
    variants = profiles()
    for which, symbol, reference in NAMED:
        module = dict(MODULES)[which]
        for index, (m, (key, *_, values)) in enumerate(flat):
            if m != module or disp(key) != reference:
                continue
            if all(values[b.name] == p[f"{which}_symbols"].get(symbol, reference)
                   for b, p in variants):
                named.append((symbol, index))
                break
        else:
            raise SystemExit(f"{symbol}: no {module} witness reads it")
    return render(tables, named, missing)


def main():
    text = generate()
    if sys.argv[1:2] == ["check"]:
        if not OUT.is_file() or OUT.read_text(encoding="utf-8") != text:
            raise SystemExit(f"{builds.relative(OUT)} is stale: run python tools/witnesses.py")
        print("layout witnesses current")
        return
    OUT.write_text(text, encoding="utf-8", newline="\n")
    print(f"wrote {builds.relative(OUT)}")


if __name__ == "__main__":
    main()
