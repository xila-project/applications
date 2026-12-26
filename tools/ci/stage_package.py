#!/usr/bin/env python3
"""Stage one application as the input directory of `xila-package bundle build`.

The directory holds the developer manifest as xila-package.json, the built
program in executables/, all application-owned shortcut descriptors and service
files, and the data files of the application (executables/<app>/data/, for example a model), which
the guest opens at the `@bundle/data/` paths that its shortcut passes.
The manifest, the shortcuts and the services are validated first with tools/validate_manifests.py,
so the checks that used to live in package_manager's package_wasm.py stay here.
"""
import argparse
from pathlib import Path
import re
import shutil
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

import validate_manifests  # noqa: E402


def stage(root: Path, application: str, wasm_directory: Path, output: Path) -> Path:
    """Validate and stage one application; return the staged directory."""
    if application not in validate_manifests.PACKAGES:
        raise SystemExit(f"unknown application: {application}")
    descriptors = validate_manifests.validate_application(root, application)
    program = wasm_directory / validate_manifests.program(application)
    if not program.is_file() or program.is_symlink():
        raise SystemExit(f"built program missing: {program}")
    manifest_file = root / "packaging" / f"{application}.json"
    if output.exists():
        raise SystemExit(f"staging directory already exists: {output}")
    destination = output / "executables" / program.name
    destination.parent.mkdir(parents=True)
    shutil.copyfile(manifest_file, output / "xila-package.json")
    shutil.copyfile(program, destination)
    for descriptor in descriptors:
        # `shortcuts/` or `services/`.
        directory = output / descriptor.parent.name
        directory.mkdir(exist_ok=True)
        shutil.copyfile(descriptor, directory / descriptor.name)
    data = root / "executables" / application / "data"
    if data.is_symlink():
        raise SystemExit(f"data must not be a symbolic link: {data}")
    if data.exists() and not data.is_dir():
        raise SystemExit(f"data must be a directory: {data}")
    if data.is_dir():
        files = sorted(data.iterdir())
        for path in files:
            if path.is_symlink() or not path.is_file():
                raise SystemExit(f"data must hold regular files only: {path}")
            if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", path.name):
                raise SystemExit(f"invalid data filename for {application}: {path.name}")
        (output / "data").mkdir()
        for path in files:
            shutil.copyfile(path, output / "data" / path.name)
    return output


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--application", required=True)
    parser.add_argument("--wasm-directory", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    arguments = parser.parse_args()
    staged = stage(ROOT, arguments.application, arguments.wasm_directory, arguments.output)
    print(f"Staged {arguments.application} in {staged}")


if __name__ == "__main__":
    main()
