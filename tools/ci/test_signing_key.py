"""Tests for the release signing key check."""
import base64
import json
from pathlib import Path
import tempfile
import unittest

from check_signing_key import check_signing_key

ROOT = Path(__file__).resolve().parents[2]

# Public keys from RFC 8032, section 7.1.
CALCULATOR_KEY = bytes.fromhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
CLOCK_KEY = bytes.fromhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")


def encode(key):
    return "ed25519:" + base64.b64encode(key).decode("ascii")


class SigningKeyTest(unittest.TestCase):
    def run_check(self, key, pins):
        with tempfile.TemporaryDirectory() as temporary:
            pins_path = Path(temporary) / "public-keys.json"
            pins_path.write_text(json.dumps(pins))
            key_path = Path(temporary) / "package.pub"
            key_path.write_bytes(key)
            check_signing_key(ROOT / "packaging/calculator.json", pins_path, key_path)

    def test_accepts_the_calculator_key(self):
        self.run_check(b"\x01" + CALCULATOR_KEY, {"dev.xila.calculator": encode(CALCULATOR_KEY)})

    def test_rejects_the_clock_key_for_calculator(self):
        with self.assertRaisesRegex(SystemExit, "does not match the pinned public key for dev.xila.calculator"):
            self.run_check(
                b"\x01" + CLOCK_KEY,
                {"dev.xila.calculator": encode(CALCULATOR_KEY), "dev.xila.clock": encode(CLOCK_KEY)},
            )

    def test_rejects_missing_or_unset_pin(self):
        for pins in ({}, {"dev.xila.calculator": None}):
            with self.subTest(pins=pins):
                with self.assertRaisesRegex(SystemExit, "No public key configured for dev.xila.calculator"):
                    self.run_check(b"\x01" + CALCULATOR_KEY, pins)

    def test_rejects_empty_untagged_and_reserved_suite_keys(self):
        for key in (b"", CALCULATOR_KEY, b"\x02" + CALCULATOR_KEY):
            with self.subTest(key=key):
                with self.assertRaisesRegex(SystemExit, "Invalid tagged public key"):
                    self.run_check(key, {"dev.xila.calculator": encode(CALCULATOR_KEY)})
