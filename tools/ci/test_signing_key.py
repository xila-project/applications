"""Tests for the release signing key check."""
import base64
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]

# Ed25519 test vectors 1 and 2 from RFC 8032, section 7.1.
CALCULATOR_SEED = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"
CALCULATOR_KEY = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
CLOCK_SEED = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb"
CLOCK_KEY = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"


def encode(hexadecimal):
    return base64.b64encode(bytes.fromhex(hexadecimal)).decode("ascii")


class SigningKeyTest(unittest.TestCase):
    def run_check(self, seed, pins):
        with tempfile.TemporaryDirectory() as temporary:
            pins_path = Path(temporary) / "public-keys.json"
            pins_path.write_text(json.dumps(pins))
            return subprocess.run(
                [
                    sys.executable,
                    ROOT / "tools/ci/check_signing_key.py",
                    ROOT / "packaging/calculator.json",
                    pins_path,
                ],
                env={**os.environ, "PACKAGE_SIGNING_KEY": seed},
                capture_output=True,
                text=True,
            )

    def test_accepts_the_calculator_seed(self):
        result = self.run_check(encode(CALCULATOR_SEED), {"dev.xila.calculator": encode(CALCULATOR_KEY)})
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_rejects_the_clock_seed_for_calculator(self):
        seed = encode(CLOCK_SEED)
        result = self.run_check(
            seed,
            {"dev.xila.calculator": encode(CALCULATOR_KEY), "dev.xila.clock": encode(CLOCK_KEY)},
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not match the pinned public key for dev.xila.calculator", result.stderr)
        self.assertNotIn(seed, result.stdout + result.stderr)

    def test_rejects_missing_or_unset_pin(self):
        for pins in ({}, {"dev.xila.calculator": None}):
            with self.subTest(pins=pins):
                result = self.run_check(encode(CALCULATOR_SEED), pins)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("No public key configured for dev.xila.calculator", result.stderr)

    def test_rejects_missing_or_invalid_seed(self):
        for seed in ("", "invalid", "A" * 44):
            with self.subTest(seed=seed):
                result = self.run_check(seed, {"dev.xila.calculator": encode(CALCULATOR_KEY)})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Expected a base64-encoded 32-byte signing seed", result.stderr)
