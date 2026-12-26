"""Regression tests for tools/validate_manifests.py."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

import validate_manifests  # noqa: E402


def write_fixture(
    root: Path,
    application: str = "clock",
    version: str = "0.2.0",
    crate_license: str = 'license = "Apache-2.0"',
) -> tuple[Path, Path]:
    """Write a minimal valid root and crate Cargo.toml, packaging manifest, and shortcut under root."""
    package_name = f"xila-{application.replace('_', '-')}"
    root.mkdir(parents=True, exist_ok=True)
    (root / "Cargo.toml").write_text('[workspace.package]\nlicense = "Apache-2.0"\n', encoding="utf-8")
    crate_directory = root / "executables" / application
    crate_directory.mkdir(parents=True, exist_ok=True)
    (crate_directory / "Cargo.toml").write_text(
        f'[package]\nname = "{package_name}"\nversion = "{version}"\n{crate_license}\n',
        encoding="utf-8",
    )
    shortcut = crate_directory / "shortcuts/main.json"
    shortcut.parent.mkdir()
    shortcut.write_text(
        json.dumps(
            {
                "$schema": validate_manifests.SHORTCUT_SCHEMA,
                "name": "Clock",
                "command": "/applications/executables/wasm",
                "arguments": [f"@bundle/executables/{application}.wasm"],
                "terminal": False,
                "icon_string": "C",
                "icon_color": [1, 2, 3],
            }
        ),
        encoding="utf-8",
    )
    (crate_directory / "README.md").write_text("# Clock\n\nShows the time.\n", encoding="utf-8")
    packaging_directory = root / "packaging"
    packaging_directory.mkdir(parents=True, exist_ok=True)
    manifest_path = packaging_directory / f"{application}.json"
    manifest_path.write_text(
        json.dumps(
            {
                "format_version": 3,
                "name": f"dev.xila.{application.replace('_', '-')}",
                "version": version,
                "target": "wasm32-wasip1",
                "xila_version": "0.1",
                "capabilities": [],
                "metadata": {
                    "summary": "Shows the time.",
                    "license": "Apache-2.0",
                    "source": f"{validate_manifests.SOURCE_PREFIX}{application}",
                },
                "presentation": {"readme": "README.md", "icon": "shortcuts/main.json"},
                "$schema": validate_manifests.SCHEMA,
            }
        ),
        encoding="utf-8",
    )
    return manifest_path, shortcut


def write_service_fixture(root: Path) -> tuple[Path, Path]:
    """Write a minimal valid package with a service and without a shortcut under root."""
    application = "modbus_mqtt"
    manifest_path, shortcut = write_fixture(root, application)
    service = root / "executables" / application / "services/main.json"
    shortcut.parent.rename(service.parent)
    service.write_text(
        json.dumps(
            {
                "executable": "/applications/executables/wasm",
                "arguments": [f"@bundle/executables/{application}.wasm"],
                "network": ["connect"],
            }
        ),
        encoding="utf-8",
    )
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    manifest["capabilities"] = ["network.connect"]
    del manifest["presentation"]["icon"]
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    return manifest_path, service


class ValidateManifestsTests(unittest.TestCase):
    def test_service_needs_its_own_entrypoint_and_a_name_without_a_period(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            _, service = write_service_fixture(root)
            self.assertEqual(validate_manifests.validate_application(root, "modbus_mqtt"), [service])
            text = service.read_text()
            service.write_text(text.replace("modbus_mqtt.wasm", "clock.wasm"))
            with self.assertRaisesRegex(SystemExit, "own bundle entrypoint"):
                validate_manifests.validate_application(root, "modbus_mqtt")
            service.write_text(text)
            service.rename(service.with_name("main.old.json"))
            with self.assertRaisesRegex(SystemExit, "invalid service filename"):
                validate_manifests.validate_application(root, "modbus_mqtt")

    def test_the_network_rights_match_the_reviewed_capabilities(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            manifest_path, service = write_service_fixture(root)
            text = service.read_text()
            for rights in ("[]", '["connect", "listen"]'):
                service.write_text(text.replace('["connect"]', rights))
                with self.assertRaisesRegex(SystemExit, "network rights"):
                    validate_manifests.validate_application(root, "modbus_mqtt")
            service.write_text(text)
            manifest_path.write_text(manifest_path.read_text().replace('["network.connect"]', "[]"))
            with self.assertRaisesRegex(SystemExit, "capability request"):
                validate_manifests.validate_application(root, "modbus_mqtt")

    def test_only_a_listed_package_has_services(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            _, shortcut = write_fixture(root)
            (shortcut.parent.parent / "services").mkdir()
            validate_manifests.validate_application(root, "clock")
            (shortcut.parent.parent / "services/main.json").write_text("{}")
            with self.assertRaisesRegex(SystemExit, "only the packages in SERVICES"):
                validate_manifests.validate_application(root, "clock")

    def test_shortcut_file_extensions(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            _, shortcut = write_fixture(root)
            content = json.loads(shortcut.read_text(encoding="utf-8"))
            content["file_extensions"] = ["txt", "md"]
            shortcut.write_text(json.dumps(content), encoding="utf-8")
            validate_manifests.validate_application(root, "clock")
            for invalid in ("txt", [".txt"], ["TXT"], [""], [7], ["a", "a"], ["a" * 17]):
                content["file_extensions"] = invalid
                shortcut.write_text(json.dumps(content), encoding="utf-8")
                with self.assertRaisesRegex(SystemExit, "file extensions"):
                    validate_manifests.validate_application(root, "clock")

    def test_repository_manifests_pass_validation(self):
        validate_manifests.validate_all(ROOT)

    def test_rejects_two_component_package_identifier(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            manifest_path, _ = write_fixture(root)
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            manifest["name"] = "xila.clock"
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaisesRegex(SystemExit, "invalid package identity"):
                validate_manifests.validate_application(root, "clock")

    def test_accepts_valid_xila_versions(self):
        for valid in ("0.0", "0.1", "1.0", "1.12", "65535.65535"):
            with self.subTest(xila_version=valid):
                with tempfile.TemporaryDirectory() as temporary_directory:
                    root = Path(temporary_directory)
                    manifest_path, _ = write_fixture(root)
                    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
                    manifest["xila_version"] = valid
                    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
                    validate_manifests.validate_application(root, "clock")

    def test_rejects_legacy_format_or_invalid_xila_version(self):
        invalid_changes = [
            {"format_version": 1},
            {"format_version": 2},
            {"format_version": 3.0},
            {"xila_version": 1},
            {"xila_version": "0.1.0"},
            {"xila_version": "01.2"},
            {"xila_version": "1.02"},
            {"xila_version": "+1.2"},
            {"xila_version": "1.2\n"},
            {"xila_version": "65536.0"},
            {"xila_version": "0.65536"},
            {"xila_version": "9" * 5000 + ".1"},
            {"xila_version": "1."},
            {"xila_version": ".2"},
            {"xila_version": ""},
            {"unexpected": True},
        ]
        for changes in invalid_changes:
            with self.subTest(changes=changes):
                with tempfile.TemporaryDirectory() as temporary_directory:
                    root = Path(temporary_directory)
                    manifest_path, _ = write_fixture(root)
                    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
                    manifest.update(changes)
                    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
                    with self.assertRaises(SystemExit):
                        validate_manifests.validate_application(root, "clock")

    def test_rejects_missing_xila_version(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            manifest_path, _ = write_fixture(root)
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            del manifest["xila_version"]
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaises(SystemExit):
                validate_manifests.validate_application(root, "clock")

    def test_requires_catalog_metadata(self):
        source = f"{validate_manifests.SOURCE_PREFIX}clock"
        complete = {"summary": "Shows the time.", "license": "Apache-2.0", "source": source}
        invalid_metadata = [
            None,
            {},
            {key: value for key, value in complete.items() if key != "source"},
            {**complete, "summary": " "},
            {**complete, "summary": "Two\nlines."},
            {**complete, "summary": "Next\u0085line."},
            {**complete, "summary": "é" * 129},
            {**complete, "license": "MIT"},
            {**complete, "source": "https://github.com/xila-project/applications"},
            {**complete, "homepage": "http://xila.dev"},
            {**complete, "icon": "clock"},
        ]
        for value in invalid_metadata:
            with self.subTest(metadata=value):
                with tempfile.TemporaryDirectory() as temporary_directory:
                    root = Path(temporary_directory)
                    manifest_path, _ = write_fixture(root)
                    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
                    manifest["metadata"] = value
                    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
                    with self.assertRaises(SystemExit):
                        validate_manifests.validate_application(root, "clock")

    def test_rejects_absent_catalog_metadata(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            manifest_path, _ = write_fixture(root)
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            del manifest["metadata"]
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaises(SystemExit):
                validate_manifests.validate_application(root, "clock")

    def test_accepts_optional_homepage(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            manifest_path, _ = write_fixture(root)
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            manifest["metadata"]["homepage"] = "https://xila.dev"
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            validate_manifests.validate_application(root, "clock")

    def test_sync_updates_package_version_only(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            manifest_path, _ = write_fixture(root, version="0.1.0")
            cargo_path = root / "executables" / "clock" / "Cargo.toml"
            cargo_path.write_text(
                '[package]\nname = "xila-clock"\nversion = "0.2.0"\nlicense = "Apache-2.0"\n', encoding="utf-8"
            )
            with self.assertRaises(SystemExit):
                validate_manifests.validate_application(root, "clock", sync=False)
            validate_manifests.validate_application(root, "clock", sync=True)
            updated = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertEqual(updated["version"], "0.2.0")
            self.assertEqual(updated["format_version"], 3)
            self.assertEqual(updated["xila_version"], "0.1")
            self.assertEqual(updated["metadata"]["license"], "Apache-2.0")

    def test_accepts_catalog_license_matching_the_crate_license(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            write_fixture(root)
            validate_manifests.validate_application(root, "clock")

    def test_accepts_workspace_inherited_crate_license(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            write_fixture(root, crate_license="license.workspace = true")
            validate_manifests.validate_application(root, "clock")

    def test_rejects_catalog_license_mismatching_the_crate_license(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            manifest_path, _ = write_fixture(root)
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            manifest["metadata"]["license"] = "MIT"
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            with self.assertRaises(SystemExit) as raised:
                validate_manifests.validate_application(root, "clock")
            message = str(raised.exception)
            self.assertIn("clock", message)
            self.assertIn("MIT", message)
            self.assertIn("Apache-2.0", message)

    def test_rejects_crate_without_license(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            write_fixture(root, crate_license="")
            with self.assertRaises(SystemExit) as raised:
                validate_manifests.validate_application(root, "clock")
            self.assertIn("clock", str(raised.exception))

    def test_rejects_inherited_license_without_workspace_license(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            write_fixture(root, crate_license="license.workspace = true")
            (root / "Cargo.toml").write_text("[workspace.package]\n", encoding="utf-8")
            with self.assertRaises(SystemExit) as raised:
                validate_manifests.validate_application(root, "clock")
            self.assertIn("root Cargo.toml", str(raised.exception))

    def test_rejects_disabled_license_inheritance(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            write_fixture(root, crate_license="license = { workspace = false }")
            with self.assertRaises(SystemExit):
                validate_manifests.validate_application(root, "clock")

    def test_accepts_relative_readme_images(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            write_fixture(root)
            directory = root / "executables/clock"
            (directory / "screenshots").mkdir()
            (directory / "screenshots/main.png").write_bytes(b"\x89PNG")
            (directory / "README.md").write_text(
                "# Clock\n\n![Clock (24-hour)](screenshots/main.png)\n", encoding="utf-8"
            )
            validate_manifests.validate_application(root, "clock")

    def test_rejects_missing_or_invalid_presentation(self):
        cases = (
            None,
            {"readme": "README.md"},
            {"readme": "../README.md", "icon": "shortcuts/main.json"},
            {"readme": "README.md", "icon": "shortcuts/other.json"},
            {"readme": "README.md", "icon": "../clock/shortcuts/main.json"},
            {"readme": "README.md", "icon": "shortcuts/main.json", "screenshots": []},
        )
        for presentation in cases:
            with self.subTest(presentation=presentation), tempfile.TemporaryDirectory() as temporary_directory:
                root = Path(temporary_directory)
                manifest_path, _ = write_fixture(root)
                manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
                if presentation is None:
                    del manifest["presentation"]
                else:
                    manifest["presentation"] = presentation
                manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
                with self.assertRaisesRegex(SystemExit, "presentation"):
                    validate_manifests.validate_application(root, "clock")

    def test_rejects_invalid_readme(self):
        cases = (
            (b"", "1 to"),
            (b"#" * (validate_manifests.MAX_README_BYTES + 1), "1 to"),
            (b"\xff", "UTF-8"),
            (b"![Remote](https://example.com/clock.png)", "the form"),
            (b"![Root](/clock.png)", "relative link"),
            (b"![Parent](../other/clock.png)", "relative link"),
            (b"![Text](notes.txt)", "relative link"),
            (b"![Missing](screenshots/main.png)", "missing README image"),
            (b'<img src="https://example.com/clock.png">', "not HTML"),
            (b'<svg><image href="https://example.com/clock.png"/></svg>', "not HTML"),
            (b'<video poster="https://example.com/clock.png"></video>', "not HTML"),
            (b"![Remote][clock]\n\n[clock]: https://example.com/clock.png", "the form"),
            (b"![clock]\n\n[Clock]: <https://example.com/clock.png>", "the form"),
            (b"![a][x]\n\n[x]: https://example.com/a.png\n[x]: limit.png", "the form"),
            (b"![a][x]\n\n> [x]: https://example.com/a.png", "the form"),
            (b"![a\\]](https://example.com/a.png)", "the form"),
            (b"![Screenshot [main]](https://example.com/a.png)", "the form"),
            ("![a][\u017f]\n\n[s]: https://example.com/a.png".encode(), "the form"),
            (b"![a](https&#58;//example.com/a.png)", "the form"),
            (b"![a](<my file.png>)", "the form"),
            (b'![a](main.png "Title")', "the form"),
            (b"![a`](screenshots/main.png) and `](https://example.com/a.png)", "the form"),
            (b"![a<](screenshots/main.png) and >](https://example.com/a.png)", "the form"),
            (b"![a](%2e%2e/icon.png)", "the form"),
            (b"![a](./screenshots/main.png)", "relative link"),
            (b"![a](screenshots//main.png)", "relative link"),
        )
        for content, message in cases:
            with self.subTest(content=content[:40]), tempfile.TemporaryDirectory() as temporary_directory:
                root = Path(temporary_directory)
                write_fixture(root)
                (root / "executables/clock/README.md").write_bytes(content)
                with self.assertRaisesRegex(SystemExit, message):
                    validate_manifests.validate_application(root, "clock")

    def test_accepts_readme_limits(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            write_fixture(root)
            directory = root / "executables/clock"
            (directory / "limit.png").write_bytes(b"\0" * validate_manifests.MAX_README_IMAGE_BYTES)
            content = b"![Limit](limit.png)\n"
            (directory / "README.md").write_bytes(content + b"#" * (validate_manifests.MAX_README_BYTES - len(content)))
            validate_manifests.validate_application(root, "clock")

    def test_rejects_symbolic_link_in_readme_image(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            write_fixture(root)
            directory = root / "executables/clock"
            (directory / "sub/deep").mkdir(parents=True)
            (directory / "sub/deep/main.png").write_bytes(b"\0")
            (directory / "link").symlink_to("sub/deep")
            (directory / "README.md").write_text("![Link](link/main.png)\n", encoding="utf-8")
            with self.assertRaisesRegex(SystemExit, "symbolic link"):
                validate_manifests.validate_application(root, "clock")

    def test_rejects_large_readme_image(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            write_fixture(root)
            directory = root / "executables/clock"
            (directory / "large.png").write_bytes(b"\0" * (validate_manifests.MAX_README_IMAGE_BYTES + 1))
            (directory / "README.md").write_text("![Large](large.png)\n", encoding="utf-8")
            with self.assertRaisesRegex(SystemExit, "exceeds"):
                validate_manifests.validate_application(root, "clock")


if __name__ == "__main__":
    unittest.main()
