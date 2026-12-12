"""Check the tagged public key derived by the package builder."""
import base64
import json
from pathlib import Path
import sys

SUITES = {
    1: "ed25519",
    3: "slh-dsa-sha2-128s",
    5: "ed25519+slh-dsa-sha2-128s",
}


def check_signing_key(manifest, pins, public_key):
    identifier = json.loads(manifest.read_text())["name"]
    expected = json.loads(pins.read_text()).get(identifier)
    if not expected:
        raise SystemExit(f"No public key configured for {identifier} in {pins}")

    tagged = public_key.read_bytes()
    suite = SUITES.get(tagged[0]) if tagged else None
    if suite is None:
        raise SystemExit(f"Invalid tagged public key for {identifier}")
    payload = base64.b64encode(tagged[1:]).decode("ascii")
    if f"{suite}:{payload}" != expected:
        raise SystemExit(f"Signing seed does not match the pinned public key for {identifier}")


if __name__ == "__main__":
    check_signing_key(*(Path(argument) for argument in sys.argv[1:]))
