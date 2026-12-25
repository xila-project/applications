"""Tests for the component inventory of the application bundles."""

import json
from pathlib import Path
import re
import tempfile
import tomllib
import unittest

import inventory

ROOT = Path(__file__).resolve().parents[2]
COMMIT = "f6fb655c9d" + "0" * 30
CORE_COMMIT = "febc64cf" + "0" * 32
CORE = "https://github.com/xila-project/core?branch=main#febc64cf"
TREE = f"""0xila-clock v0.5.2 (/build/executables/clock)|default
1xila-wasm v0.1.0 (/build/executables/wasm)|guest
2xila-device v0.1.0 ({CORE})|default
3log v0.4.34|

0xila-story-writer v0.1.1 (/build/executables/story_writer)|
1itoa v1.0.18|
1xila-wasm v0.1.0 (/build/executables/wasm)|guest (*)
"""
LIBRARY_TREE = """0panic_abort v0.0.0 (/library/panic_abort)|
1core v0.0.0 (/library/core)|optimize_for_size

0std v0.0.0 (/library/std)|optimize_for_size
1core v0.0.0 (/library/core)|optimize_for_size
1hashbrown v0.17.1|alloc,rustc-dep-of-std
2foldhash v0.2.0|
2core v0.0.0 (/library/core)|optimize_for_size
"""
CLOCK = ("xila-clock", "0.5.2", "")
STORY_WRITER = ("xila-story-writer", "0.1.1", "")
WASM = ("xila-wasm", "0.1.0", "")
DEVICE = ("xila-device", "0.1.0", "febc64cf")
LOG = ("log", "0.4.34", "")
ITOA = ("itoa", "1.0.18", "")


def described(key, purl=None):
    return {"name": key[0], "version": key[1], "purl": purl or f"pkg:cargo/{key[0]}@{key[1]}"}


def library(directory):
    """The standard library of `LIBRARY_TREE`, with its sources in `directory`."""
    for name in ("hashbrown-0.17.1", "foldhash-0.2.0"):
        package = directory / name
        package.mkdir(parents=True)
        (package / "Cargo.toml").write_text('[package]\nlicense = "MIT/Apache-2.0"\n')
        (package / ".cargo-checksum.json").write_text(json.dumps({"package": "0" * 64}))
    return inventory.standard_library(
        "release: 1.100.0\ncommit-hash: 0ef1bc38\n", LIBRARY_TREE, directory,
    )


class Packages(unittest.TestCase):
    def test_each_module_has_its_own_packages(self):
        roots, sources, edges = inventory.parse_tree(TREE)
        self.assertEqual(roots, {"xila-clock": CLOCK, "xila-story-writer": STORY_WRITER})
        self.assertEqual(sources[DEVICE], CORE)
        # Cargo prints the dependencies of `xila-wasm` only below the first root.
        self.assertEqual(
            inventory.reachable(STORY_WRITER, edges), {STORY_WRITER, ITOA, WASM, DEVICE, LOG},
        )
        self.assertEqual(inventory.reachable(CLOCK, edges), {CLOCK, WASM, DEVICE, LOG})

    def test_rejects_an_unknown_line(self):
        with self.assertRaisesRegex(ValueError, "unexpected line"):
            inventory.parse_tree("[build-dependencies]\n")

    def test_takes_only_the_packages_of_the_build_from_the_descriptions(self):
        purl = f"pkg:cargo/xila-device@0.1.0?vcs_url=git%2Bhttps://github.com/x/y%40{CORE_COMMIT}"
        documents = [{
            "metadata": {"component": described(CLOCK)},
            "components": [described(DEVICE, purl), described(("wasmi", "2.0.6", ""))],
        }]
        selected = inventory.select_components({CLOCK, DEVICE}, documents)
        self.assertEqual(set(selected), {CLOCK, DEVICE})
        self.assertEqual(selected[DEVICE]["purl"], purl)
        with self.assertRaisesRegex(ValueError, "itoa"):
            inventory.select_components({CLOCK, ITOA}, documents)

    def test_stops_on_the_native_code_of_another_project(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            (directory / "library.c").write_text("")
            with self.assertRaisesRegex(ValueError, "itoa 1.0.18 has native code"):
                inventory.check_native_code({ITOA: None}, {ITOA: directory})
            inventory.check_native_code({DEVICE: CORE}, {DEVICE: directory})

    def test_selects_the_applications_of_the_build(self):
        tasks = tomllib.loads((ROOT / "mise.toml").read_text())["tasks"]
        built = re.findall(r"-p (\S+)", tasks["build:applications"]["run"])
        manifests = inventory.validate_manifests
        self.assertEqual(
            built, [inventory.package_name(name) for name in manifests.APPS + manifests.SERVICES],
        )
        self.assertIn(
            f"-Zbuild-std={','.join(inventory.LIBRARY_PACKAGES)} "
            f"-Zbuild-std-features={inventory.LIBRARY_FEATURES} ",
            tasks["build:applications"]["run"],
        )

    def test_names_the_packages_of_the_standard_library(self):
        with tempfile.TemporaryDirectory() as directory:
            components, dependencies = library(Path(directory))
        self.assertEqual(
            [(item["name"], item["version"]) for item in components],
            [("rust-standard-library", "1.100.0"), ("foldhash", "0.2.0"), ("hashbrown", "0.17.1")],
        )
        self.assertEqual(components[2]["licenses"], [{"expression": "MIT OR Apache-2.0"}])
        foldhash, hashbrown = (item["bom-ref"] for item in components[1:])
        self.assertEqual(dependencies, [
            {"ref": "rust-standard-library", "dependsOn": [foldhash, hashbrown]},
            {"ref": foldhash, "dependsOn": []},
            {"ref": hashbrown, "dependsOn": [foldhash]},
        ])


class Document(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.module = self.directory / "story_writer.wasm"
        self.module.write_bytes(b"\0asm")
        self.archive = self.directory / "dev.xila.story-writer-0.1.1-wasm32-wasip1.xpk"
        self.archive.write_bytes(b"archive")
        data = self.directory / "executables/story_writer/data"
        data.mkdir(parents=True)
        (data / "model.tflite").write_bytes(b"model")
        _, _, edges = inventory.parse_tree(TREE)
        components = {key: described(key) for key in inventory.reachable(STORY_WRITER, edges)}
        components[WASM] = described(
            WASM, "pkg:cargo/xila-wasm@0.1.0?download_url=file:///build/executables/wasm",
        )
        components[STORY_WRITER]["components"] = [
            described(STORY_WRITER, "pkg:cargo/x?download_url=file:///build"),
        ]
        components[LOG]["authors"] = [{"name": "A", "email": "a@example.org"}, {"email": "b@b.org"}]
        self.document = inventory.compose(
            "story_writer", COMMIT, "2026-12-25T00:00:00+00:00", [], STORY_WRITER, components,
            edges, library(self.directory / "vendor"),
            inventory.bundle_files(self.directory, "story_writer", self.module),
        )

    def test_lists_the_packages_the_library_and_the_files(self):
        self.assertEqual(
            [item["name"] for item in self.document["components"]],
            ["itoa", "log", "xila-device", "xila-story-writer", "xila-wasm",
             "rust-standard-library", "foldhash", "hashbrown"],
        )
        self.assertEqual(
            [item["name"] for item in self.document["metadata"]["component"]["components"]],
            ["executables/story_writer.wasm", "data/model.tflite"],
        )

    def test_each_reference_has_a_component(self):
        listed = {item["bom-ref"] for item in self.document["components"]}
        subject = self.document["metadata"]["component"]["bom-ref"]
        for item in self.document["dependencies"]:
            self.assertIn(item["ref"], listed | {subject})
            self.assertLessEqual(set(item["dependsOn"]), listed)

    def test_names_the_commit_in_place_of_a_local_path(self):
        self.assertNotIn("/build", json.dumps(self.document))
        self.assertIn(
            f"pkg:cargo/xila-wasm@0.1.0?vcs_url=git%2B{inventory.REPOSITORY}%40{COMMIT}",
            [item["purl"] for item in self.document["components"]],
        )

    def test_has_no_email_address(self):
        self.assertNotIn("email", json.dumps(self.document))
        self.assertIn([{"name": "A"}], [item.get("authors") for item in self.document["components"]])

    def release(self):
        return inventory.for_release(self.document, self.directory, self.module, self.archive)

    def test_a_release_adds_the_digest_of_the_archive(self):
        document = self.release()
        self.assertEqual(
            document["metadata"]["component"]["hashes"], inventory.sha256(self.archive),
        )

    def test_a_release_refuses_another_module_or_archive(self):
        archive = self.archive
        self.archive = archive.with_name("dev.xila.story-writer-0.1.2-wasm32-wasip1.xpk")
        with self.assertRaisesRegex(ValueError, "another archive"):
            self.release()
        self.archive = archive
        self.module.write_bytes(b"\0asm changed")
        with self.assertRaisesRegex(ValueError, "other files"):
            self.release()

    def test_a_release_refuses_a_wrong_digest_of_a_data_file(self):
        files = self.document["metadata"]["component"]["components"]
        files[1]["hashes"][0]["content"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "other files"):
            self.release()

    def test_a_release_refuses_a_document_without_its_packages(self):
        complete = json.dumps(self.document)
        del self.document["components"][1:]
        self.document["dependencies"] = []
        with self.assertRaisesRegex(ValueError, "does not name its package"):
            self.release()
        # The package of the application, a dependency of it, and the
        # dependencies of a component.
        for part, name in (
            ("components", "cargo:xila-story-writer@0.1.1"), ("components", "cargo:itoa@1.0.18"),
            ("dependencies", "cargo:itoa@1.0.18"),
        ):
            self.document = json.loads(complete)
            self.document[part] = [
                item for item in self.document[part]
                if name not in (item.get("bom-ref"), item.get("ref"))
            ]
            with self.assertRaisesRegex(ValueError, f"not complete: .*{name}"):
                self.release()


if __name__ == "__main__":
    unittest.main()
