"""Compare config/lvgl/lv_conf.h with the header of the locked Core revision.

Cargo configuration cannot name a file inside a git dependency, so this
repository keeps a copy of the Core header (xila-project/applications#386).

Usage: check_lvgl_header.py [--update]
With --update, replace the copy with the header of the locked Core revision.
"""
from pathlib import Path
import json
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
COPY = ROOT / 'config/lvgl/lv_conf.h'
CORE_SOURCE = 'git+https://github.com/xila-project/core?branch=main#'
NEEDS_LOCKED_CORE = ('This check needs the locked Core revision. If a local override replaces Core, '
                     'remove the override and restore Cargo.lock.')


def core_header(metadata):
    """Path of the Core header, from the output of `cargo metadata`."""
    manifests = [Path(package['manifest_path']) for package in metadata['packages']
                 if package['name'] == 'xila-graphics'
                 and (package['source'] or '').startswith(CORE_SOURCE)]
    if len(manifests) != 1:
        raise SystemExit(f'expected one locked xila-graphics package, found {len(manifests)}. '
                         f'{NEEDS_LOCKED_CORE}')
    return manifests[0].parent / 'include/lv_conf.h'


def main(arguments):
    if arguments not in ([], ['--update']):
        raise SystemExit(__doc__)
    try:
        output = subprocess.run(
            ['cargo', 'metadata', '--locked', '--format-version', '1'],
            cwd=ROOT, check=True, stdout=subprocess.PIPE).stdout
    except subprocess.CalledProcessError:
        # Cargo has already printed its own error.
        raise SystemExit(f'cargo metadata --locked failed. {NEEDS_LOCKED_CORE}') from None
    expected = core_header(json.loads(output)).read_bytes()
    if arguments:
        COPY.write_bytes(expected)
    elif COPY.read_bytes() != expected:
        raise SystemExit(
            f'{COPY.relative_to(ROOT)} differs from the header of the locked Core revision. '
            'Run: mise -E ci run ci:lvgl-header --update')


if __name__ == '__main__':
    main(sys.argv[1:])
