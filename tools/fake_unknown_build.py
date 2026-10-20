"""Make an installed game look like an unknown build, and undo it.

Core identifies a build by the SHA-256 of `logic.dll` and `game.dll` on disk
(`plugins/core/src/lib.rs`, `init`). `patch` changes one bit of each file's PE
header TimeDateStamp, which no code reads, so the hashes match no supported
build while every code byte, and so every site signature, stays the same.
That exercises the `allow_unknown_build` path where the probe matches a
supported build and Core relocates its units by signature.

`patch` copies each original to `<name>.unknown-build-original` first and
refuses if such a copy exists. `restore` puts the originals back after
checking their hashes against the ones `patch` recorded. `status` prints the
current and recorded hashes.

    python tools/fake_unknown_build.py patch|restore|status [--game-dir DIR]

The game directory defaults to `DEFIANCE_GAME_DIR`; the DLLs are in its `bin/`.
Close the game before running it.
"""

import argparse
import hashlib
import json
import os
import shutil
import struct
import sys
from pathlib import Path

MODULES = ("logic.dll", "game.dll")
SUFFIX = ".unknown-build-original"
RECORD = "unknown-build-original.json"


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def timestamp_offset(data: bytes) -> int:
    """The file offset of the COFF header's TimeDateStamp."""
    if data[:2] != b"MZ":
        raise ValueError("not a PE file (no MZ header)")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError("not a PE file (no PE signature)")
    # Signature (4), Machine (2), NumberOfSections (2), then TimeDateStamp.
    return pe + 8


def patch(bin_dir: Path) -> None:
    record_path = bin_dir / RECORD
    for name in MODULES:
        if (bin_dir / (name + SUFFIX)).exists():
            sys.exit(f"{name + SUFFIX} already exists; run restore first")
    record = {}
    for name in MODULES:
        path = bin_dir / name
        data = bytearray(path.read_bytes())
        offset = timestamp_offset(data)
        shutil.copy2(path, bin_dir / (name + SUFFIX))
        record[name] = sha256(path)
        data[offset] ^= 1
        path.write_bytes(data)
        print(f"{name}: {record[name][:16]} -> {sha256(path)[:16]} (byte {offset:#x})")
    record_path.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    print(f"originals saved beside them as *{SUFFIX}; restore with: restore")


def restore(bin_dir: Path) -> None:
    record_path = bin_dir / RECORD
    if not record_path.exists():
        sys.exit(f"no {RECORD} in {bin_dir}; nothing to restore")
    record = json.loads(record_path.read_text(encoding="utf-8"))
    for name in MODULES:
        backup = bin_dir / (name + SUFFIX)
        if sha256(backup) != record[name]:
            sys.exit(f"{backup.name} does not match the recorded hash; leaving files alone")
    for name in MODULES:
        os.replace(bin_dir / (name + SUFFIX), bin_dir / name)
        print(f"{name}: restored {record[name][:16]}")
    record_path.unlink()


def status(bin_dir: Path) -> None:
    record_path = bin_dir / RECORD
    record = json.loads(record_path.read_text(encoding="utf-8")) if record_path.exists() else {}
    for name in MODULES:
        current = sha256(bin_dir / name)
        original = record.get(name)
        state = "patched" if original and original != current else "as installed"
        print(f"{name}: {current} ({state})")
    if not record:
        print("not patched by this tool")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=("patch", "restore", "status"))
    parser.add_argument("--game-dir", default=os.environ.get("DEFIANCE_GAME_DIR"))
    args = parser.parse_args()
    if not args.game_dir:
        sys.exit("pass --game-dir or set DEFIANCE_GAME_DIR")
    bin_dir = Path(args.game_dir) / "bin"
    if not all((bin_dir / name).is_file() for name in MODULES):
        sys.exit(f"{bin_dir} does not hold {' and '.join(MODULES)}")
    {"patch": patch, "restore": restore, "status": status}[args.action](bin_dir)


if __name__ == "__main__":
    main()
