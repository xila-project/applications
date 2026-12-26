"""Regression tests for tools/ci/stage_package.py."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools" / "ci"))

import stage_package  # noqa: E402
from test_validate_manifests import write_fixture, write_service_fixture  # noqa: E402


class StagePackageTest(unittest.TestCase):
    def test_stages_manifest_wasm_and_all_shortcuts(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            wasm_directory = Path(temporary) / "wasm"
            wasm_directory.mkdir()
            (wasm_directory / "clock.wasm").write_bytes(b"\0asm")
            manifest_path, shortcut = write_fixture(root)
            alternate = shortcut.with_name("alternate.json")
            alternate.write_text(shortcut.read_text().replace("Clock", "Alternate clock"))
            output = Path(temporary) / "staged"
            stage_package.stage(root, "clock", wasm_directory, output)
            self.assertEqual((output / "xila-package.json").read_bytes(), manifest_path.read_bytes())
            self.assertEqual((output / "executables" / "clock.wasm").read_bytes(), b"\0asm")
            self.assertEqual(json.loads((output / "shortcuts/main.json").read_text())["name"], "Clock")
            self.assertEqual((output / "shortcuts/alternate.json").read_bytes(), alternate.read_bytes())

    def test_stages_services_without_a_shortcut(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            wasm_directory = Path(temporary) / "wasm"
            wasm_directory.mkdir()
            (wasm_directory / "modbus_mqtt.wasm").write_bytes(b"\0asm")
            _, service = write_service_fixture(root)
            output = Path(temporary) / "staged"
            stage_package.stage(root, "modbus_mqtt", wasm_directory, output)
            self.assertEqual((output / "services/main.json").read_bytes(), service.read_bytes())
            self.assertFalse((output / "shortcuts").exists())

    def test_stages_a_native_program(self):
        with tempfile.TemporaryDirectory() as temporary:
            programs = Path(temporary)
            (programs / "web_server").write_bytes(b"\x7fELF")
            output = stage_package.stage(ROOT, "web_server", programs, programs / "staged")
            self.assertEqual((output / "executables/web_server").read_bytes(), b"\x7fELF")
            self.assertTrue((output / "services/main.json").is_file())

    def test_stages_data_files(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            wasm_directory = Path(temporary) / "wasm"
            wasm_directory.mkdir()
            (wasm_directory / "clock.wasm").write_bytes(b"\0asm")
            write_fixture(root)
            data = root / "executables" / "clock" / "data"
            data.mkdir()
            (data / "model.tflite").write_bytes(b"model")
            output = Path(temporary) / "staged"
            stage_package.stage(root, "clock", wasm_directory, output)
            self.assertEqual((output / "data" / "model.tflite").read_bytes(), b"model")

    def test_rejects_data_directories(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            wasm_directory = Path(temporary) / "wasm"
            wasm_directory.mkdir()
            (wasm_directory / "clock.wasm").write_bytes(b"\0asm")
            write_fixture(root)
            (root / "executables" / "clock" / "data" / "nested").mkdir(parents=True)
            with self.assertRaises(SystemExit):
                stage_package.stage(root, "clock", wasm_directory, Path(temporary) / "staged")

    def test_rejects_data_symlink(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            wasm_directory = Path(temporary) / "wasm"
            wasm_directory.mkdir()
            (wasm_directory / "clock.wasm").write_bytes(b"\0asm")
            write_fixture(root)
            real = Path(temporary) / "real-data"
            real.mkdir()
            (real / "model.tflite").write_bytes(b"model")
            (root / "executables" / "clock" / "data").symlink_to(real)
            with self.assertRaises(SystemExit):
                stage_package.stage(root, "clock", wasm_directory, Path(temporary) / "staged")

    def test_rejects_data_regular_file(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            wasm_directory = Path(temporary) / "wasm"
            wasm_directory.mkdir()
            (wasm_directory / "clock.wasm").write_bytes(b"\0asm")
            write_fixture(root)
            (root / "executables" / "clock" / "data").write_bytes(b"not a directory")
            with self.assertRaises(SystemExit):
                stage_package.stage(root, "clock", wasm_directory, Path(temporary) / "staged")

    def test_rejects_hidden_data_file(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            wasm_directory = Path(temporary) / "wasm"
            wasm_directory.mkdir()
            (wasm_directory / "clock.wasm").write_bytes(b"\0asm")
            write_fixture(root)
            data = root / "executables" / "clock" / "data"
            data.mkdir()
            (data / "model.tflite").write_bytes(b"model")
            (data / ".DS_Store").write_bytes(b"junk")
            with self.assertRaises(SystemExit):
                stage_package.stage(root, "clock", wasm_directory, Path(temporary) / "staged")

    def test_rejects_data_file_symlink(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            wasm_directory = Path(temporary) / "wasm"
            wasm_directory.mkdir()
            (wasm_directory / "clock.wasm").write_bytes(b"\0asm")
            write_fixture(root)
            data = root / "executables" / "clock" / "data"
            data.mkdir()
            target = Path(temporary) / "model.tflite"
            target.write_bytes(b"model")
            (data / "model.tflite").symlink_to(target)
            with self.assertRaises(SystemExit):
                stage_package.stage(root, "clock", wasm_directory, Path(temporary) / "staged")

    def test_rejects_invalid_shortcut(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            wasm_directory = Path(temporary) / "wasm"
            wasm_directory.mkdir()
            (wasm_directory / "clock.wasm").write_bytes(b"\0asm")
            _, shortcut_file = write_fixture(root)
            shortcut = json.loads(shortcut_file.read_text())
            shortcut["command"] = "/bin/sh"
            shortcut_file.write_text(json.dumps(shortcut))
            with self.assertRaises(SystemExit):
                stage_package.stage(root, "clock", wasm_directory, Path(temporary) / "staged")

    def test_requires_built_wasm(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "source"
            write_fixture(root)
            with self.assertRaises(SystemExit):
                stage_package.stage(root, "clock", Path(temporary), Path(temporary) / "staged")


if __name__ == "__main__":
    unittest.main()
