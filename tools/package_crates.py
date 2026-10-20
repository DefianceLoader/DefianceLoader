"""Package and verify the public SDK crates, as `cargo publish --dry-run` would.

`cargo package` verifies `defiance-plugin` against the `defiance-api` and
`defiance-sites` it has just packaged, but it extracts them into the shared
`$CARGO_HOME/registry/src/<crates.io>/<name>-<version>` and reuses an
extraction already there. Until a version is bumped, every run has the same
name and version, so a run would verify against the sources of an earlier one.
Removing our crates' extractions first makes each run verify the current
sources. Nothing else in the registry is touched.

The verify builds reuse `out/api-package/debug`, where cargo fingerprints a
registry crate by name and version, not by its sources: an rlib built from an
earlier run's sources stays fresh. Removing that build output makes the verify
builds compile the current sources.
"""

import os
import pathlib
import shutil
import subprocess
import sys

CRATES = ("defiance-api", "defiance-sites", "defiance-plugin")
TARGET_DIR = pathlib.Path("out/api-package")


def cargo_home():
    home = os.environ.get("CARGO_HOME")
    return pathlib.Path(home) if home else pathlib.Path.home() / ".cargo"


def main():
    for registry in (cargo_home() / "registry" / "src").glob("*"):
        for crate in CRATES:
            for extracted in registry.glob(f"{crate}-[0-9]*"):
                shutil.rmtree(extracted)
    shutil.rmtree(TARGET_DIR / "debug", ignore_errors=True)
    command = ["cargo", "package"]
    for crate in CRATES:
        command += ["-p", crate]
    command += ["--allow-dirty", "--offline", "--target-dir", str(TARGET_DIR)]
    return subprocess.call(command)


if __name__ == "__main__":
    sys.exit(main())
