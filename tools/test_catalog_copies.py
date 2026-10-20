"""Plugins resolve shared game functions through Core's catalog, not private copies.

A signature in Core's game-symbol catalog (`plugins/core/src/symbols.rs`) is
the one place a game update is fixed for every plugin. A plugin that keeps its
own copy of that signature misses the fix, so a plugin source file whose hex
signature literal starts with a catalog signature fails (`?` matches any
byte on either side, and a longer literal that extends the catalog's is still a
copy), unless the plugin and the catalog name are on `ALLOWED`. An `ALLOWED`
entry that no longer matches fails too, so the list only shrinks.

`ALLOWED` holds only copies a plugin needs whole: a body it hooks whose layout
the hook depends on, or one it checks as a layout pin. A plugin that calls a
catalog function, or reads a struct offset from its body, resolves it through
the catalog and checks the offset's bytes with `Image::expect` at the resolved
rva.

Plugins look a catalog name up with `defiance_plugin::services::game_symbol`.

Reads only source files, so it needs no stamp.
"""
import pathlib
import re
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
from game_symbols_doc import CATALOG, ENTRY  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parent.parent
SYMBOLS = ROOT / "plugins/core/src/symbols.rs"

NAME = re.compile(r'^\s*name: "([^"]+)",$', re.M)
SIGNATURE = re.compile(r'^\s*signature: "([0-9a-f?]*)",$', re.M)
LITERAL = re.compile(r'"([0-9a-fA-F?]{16,})"')

# Plugin directory -> {catalog name: why the plugin keeps the whole body}.
ALLOWED: dict[str, dict[str, str]] = {
    "experience-levels": {
        "experience level row reader": "entry-hooked; the whole body pins the six-column row loop the hook depends on",
    },
    "supply-radius": {
        "ammo supply query": "entry-hooked; the whole body pins the facet offsets the hook reads",
    },
    "vehicle-arrival": {
        "vehicle arrival callback": "found through the chassis vtables; the body confirms the slot still holds the hooked function",
    },
}


def matches(signature, literal):
    """Whether `literal` starts with `signature`, `?` matching any digit."""
    return len(literal) >= len(signature) and all(
        a == b or "?" in (a, b) for a, b in zip(signature, literal)
    )


def catalog():
    """Signature -> catalog name, and every catalog name, from `symbols.rs`.

    An export-only entry has an empty signature, so it has nothing to copy.
    """
    block = CATALOG.search(SYMBOLS.read_text(encoding="utf-8"))
    if not block:
        raise SystemExit(f"no CATALOG in {SYMBOLS}")
    signatures, names = {}, set()
    for entry in ENTRY.findall(block.group(1)):
        name, signature = NAME.search(entry), SIGNATURE.search(entry)
        if not name or not signature:
            raise SystemExit(f"catalog entry without a name or signature:\n{entry}")
        names.add(name.group(1))
        if signature.group(1):
            signatures[signature.group(1)] = name.group(1)
    return signatures, names


def copies(signatures):
    """Plugin directory -> {catalog name: first `file:line` that copies it}."""
    found = {}
    for path in sorted((ROOT / "plugins").glob("*/src/**/*.rs")):
        plugin = path.relative_to(ROOT / "plugins").parts[0]
        if plugin == "core":
            continue
        for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            for literal in LITERAL.findall(line):
                literal = literal.lower()
                for signature, name in signatures.items():
                    if matches(signature, literal):
                        where = f"{path.relative_to(ROOT).as_posix()}:{number}"
                        found.setdefault(plugin, {}).setdefault(name, where)
    return found


def main():
    signatures, catalog_names = catalog()
    found = copies(signatures)
    errors = []
    for plugin, names in sorted(found.items()):
        for name, where in sorted(names.items()):
            if name not in ALLOWED.get(plugin, {}):
                errors.append(
                    f"{where} copies catalog symbol {name!r}; resolve it with "
                    "defiance_plugin::services::game_symbol instead"
                )
    for plugin, names in sorted(ALLOWED.items()):
        for name in sorted(set(names) - set(found.get(plugin, {}))):
            if name not in catalog_names:
                errors.append(f"ALLOWED names {name!r} for {plugin}, which is not in the catalog")
            else:
                errors.append(f"{plugin} no longer copies {name!r}; remove it from ALLOWED")
    if errors:
        print("\n".join(errors))
        return 1
    total = sum(len(names) for names in found.values())
    print(f"catalog copies: {total} allowed in {len(found)} plugins, none new")
    return 0


if __name__ == "__main__":
    sys.exit(main())
