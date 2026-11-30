"""Check that the release seed belongs to the package being built."""
import base64
import binascii
import json
import os
from pathlib import Path
import subprocess
import sys

# DER prefixes for Ed25519 PKCS #8 private keys and SubjectPublicKeyInfo.
PRIVATE_KEY_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
PUBLIC_KEY_PREFIX = bytes.fromhex("302a300506032b6570032100")


def decode_key(value):
    try:
        raw = base64.b64decode(value, validate=True)
    except (TypeError, ValueError, binascii.Error):
        return None
    if len(raw) != 32 or base64.b64encode(raw).decode("ascii") != value:
        return None
    return raw


def check_signing_key(manifest, pins):
    identifier = json.loads(manifest.read_text())["name"]
    expected = decode_key(json.loads(pins.read_text()).get(identifier))
    if expected is None:
        raise SystemExit(f"No public key configured for {identifier} in {pins}")

    seed = decode_key(os.environ.pop("PACKAGE_SIGNING_KEY", ""))
    if seed is None:
        raise SystemExit(f"Expected a base64-encoded 32-byte signing seed for {identifier}")

    # Pass the seed through standard input. Suppress the subprocess diagnostics.
    result = subprocess.run(
        ["openssl", "pkey", "-inform", "DER", "-pubout", "-outform", "DER"],
        input=PRIVATE_KEY_PREFIX + seed,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )
    if result.returncode != 0:
        raise SystemExit(f"Could not derive the Ed25519 public key for {identifier}")
    if result.stdout != PUBLIC_KEY_PREFIX + expected:
        raise SystemExit(f"Signing seed does not match the pinned public key for {identifier}")


if __name__ == "__main__":
    check_signing_key(Path(sys.argv[1]), Path(sys.argv[2]))
