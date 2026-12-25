#!/usr/bin/env python3
"""Write the component inventory (CycloneDX) of each application bundle.

`modules` runs after `mise run build:applications`. Cargo resolves the packages
of that build, and cargo-cyclonedx describes them. The script writes
APPLICATION.cdx.json beside each module. `release` runs when an archive is
signed. It checks the files and the references of the document, and adds the
digest of the archive (documentation/decisions/0085).
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib
import uuid

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

import validate_manifests  # noqa: E402

REPOSITORY = "https://github.com/xila-project/applications"
TARGET = "wasm32-wasip1"
MODULES = Path("target") / TARGET / "release-wasm"
# The standard library of `mise run build:applications` (`-Zbuild-std`).
LIBRARY = "rust-standard-library"
LIBRARY_PACKAGES = ("std", "panic_abort")
LIBRARY_FEATURES = "optimize_for_size"
# Basename of the files that cargo-cyclonedx writes next to every workspace
# manifest.
TEMPORARY_NAME = ".xila-inventory"
NATIVE_SUFFIXES = {".a", ".c", ".cc", ".cpp", ".s", ".S"}
TREE_LINE = re.compile(
    r"(?P<depth>\d+)(?P<name>\S+) v(?P<version>\S+)(?: \((?P<source>[^)]*)\))?"
    r"\|(?P<features>\S*)(?: \(\*\))?"
)


def package_name(application):
    return "xila-" + application.replace("_", "-")


def bundle_name(application):
    return "dev.xila." + application.replace("_", "-")


def commit_of(source):
    """The short commit of a Git package source, or an empty string."""
    _, _, commit = (source or "").partition("#")
    return commit[:8]


def parse_tree(text):
    """Parse `cargo tree --prefix depth -f '{p}|{f}'` of several packages.

    Return the key (name, version, short commit) of each root package by its
    name, the source of each package and the direct dependencies of each key.
    Cargo prints the dependencies of a package one time for all roots.
    """
    roots, sources, edges, stack = {}, {}, {}, []
    for line in filter(None, text.splitlines()):
        match = TREE_LINE.fullmatch(line)
        if not match:
            raise ValueError(f"unexpected line of cargo tree: {line!r}")
        key = (match["name"], match["version"], commit_of(match["source"]))
        sources[key] = match["source"]
        del stack[int(match["depth"]):]
        edges.setdefault(key, set())
        if stack:
            edges[stack[-1]].add(key)
        else:
            roots[key[0]] = key
        stack.append(key)
    return roots, sources, edges


def reachable(root, edges):
    """The packages of the module of `root`, with `root` itself."""
    found, waiting = set(), [root]
    while waiting:
        key = waiting.pop()
        if key not in found:
            found.add(key)
            waiting += edges[key]
    return found


def component_key(component):
    commit = re.search(r"vcs_url=git[^&#]*%40([0-9a-f]{40})", component.get("purl", ""))
    return component["name"], component["version"], commit[1][:8] if commit else ""


def select_components(packages, documents):
    """The description of each package of the build, from cargo-cyclonedx."""
    described = {}
    for document in documents:
        for component in [document["metadata"]["component"], *document.get("components", [])]:
            described[component_key(component)] = component
    missing = sorted(packages - described.keys())
    if missing:
        raise ValueError(f"cargo-cyclonedx describes no component for {missing}")
    return {key: described[key] for key in packages}


def has_native_code(directory):
    for _, directories, files in os.walk(directory):
        directories[:] = [
            name for name in directories if name not in ("examples", "target", "tests")
        ]
        if any(Path(name).suffix in NATIVE_SUFFIXES for name in files):
            return True
    return False


def check_native_code(sources, directories):
    """Stop on native code that the inventory would not name.

    No module links a native library of a package today. A path or a Xila
    repository holds the code of the project.
    """
    for key, source in sources.items():
        first_party = source is not None and (
            source.startswith("/") or source.startswith("https://github.com/xila-project/")
        )
        if not first_party and has_native_code(directories[key]):
            raise ValueError(
                f"{key[0]} {key[1]} has native code: describe its library in tools/ci/inventory.py"
            )


def standard_library(version_output, tree, vendor):
    """The components of the Rust standard library and their dependencies.

    The first component is the library, from `rustc -vV`. The others are the
    packages of other projects in it: `tree` is the `cargo tree` of the library
    and `vendor` holds their sources. A module can also contain its own copy of
    such a package, so the references have a prefix.
    """
    _, sources, edges = parse_tree(tree)
    packages = {
        key: vendor / f"{key[0]}-{key[1]}" for key, source in sources.items() if source is None
    }
    check_native_code(dict.fromkeys(packages), packages)
    references = {key: f"{LIBRARY}/{package_reference(key)}" for key in sorted(packages)}
    components, dependencies = [library_component(version_output)], [
        {"ref": LIBRARY, "dependsOn": list(references.values())},
    ]
    for key, reference in references.items():
        name, version, _ = key
        package = tomllib.loads((packages[key] / "Cargo.toml").read_text())["package"]
        checksum = json.loads((packages[key] / ".cargo-checksum.json").read_text())["package"]
        components.append({
            "type": "library",
            "bom-ref": reference,
            "name": name,
            "version": version,
            "description": "Part of the Rust standard library",
            "hashes": [{"alg": "SHA-256", "content": checksum}],
            # Old manifests write `/` for `OR`.
            "licenses": [{"expression": package["license"].replace("/", " OR ")}],
            "purl": f"pkg:cargo/{name}@{version}",
        })
        dependencies.append({
            "ref": reference,
            "dependsOn": [references[other] for other in sorted(edges[key] & packages.keys())],
        })
    return components, dependencies


def library_component(version_output):
    fields = dict(line.split(": ", 1) for line in version_output.splitlines() if ": " in line)
    return {
        "type": "library",
        "bom-ref": LIBRARY,
        "name": LIBRARY,
        "version": fields["release"],
        "description": "std and panic_abort, built with the module, and the wasi-libc of the target",
        "purl": f"pkg:github/rust-lang/rust@{fields['commit-hash']}",
    }


def sha256(path):
    with path.open("rb") as stream:
        return [{"alg": "SHA-256", "content": hashlib.file_digest(stream, "sha256").hexdigest()}]


def bundle_files(root, application, module):
    """The module and the data files of a bundle, with the paths in the bundle."""
    data = root / "executables" / application / "data"
    files = {f"executables/{application}.wasm": module}
    if data.is_dir():
        files |= {f"data/{path.name}": path for path in sorted(data.iterdir())}
    return [
        {"type": "file", "bom-ref": f"file:{name}", "name": name, "hashes": sha256(path)}
        for name, path in files.items()
    ]


def package_reference(key):
    name, version, commit = key
    return f"cargo:{name}@{version}" + (f"#{commit}" if commit else "")


def compose(application, commit, timestamp, tools, root, components, edges, library, files):
    """The CycloneDX document of an application bundle.

    `components` holds the descriptions of the packages of the module by key,
    and `library` the result of `standard_library`.
    """
    name = bundle_name(application)
    listed, dependencies = [], []
    for key in sorted(components):
        component = {**components[key], "bom-ref": package_reference(key)}
        # A local path says nothing to a reader: name the commit of this repository.
        if "download_url=file:" in component.get("purl", ""):
            component["purl"] = (
                f"pkg:cargo/{key[0]}@{key[1]}?vcs_url=git%2B{REPOSITORY}%40{commit}"
            )
        component.pop("scope", None)
        # The build targets of a package, with local paths.
        component.pop("components", None)
        # A reader does not need the email addresses of the authors.
        if "authors" in component:
            component["authors"] = [
                {"name": author["name"]} for author in component["authors"] if "name" in author
            ]
        listed.append(component)
        dependencies.append({
            "ref": component["bom-ref"],
            "dependsOn": [package_reference(other) for other in sorted(edges[key])],
        })
    subject = f"bundle:{name}@{root[1]}"
    digests = "/".join(item["hashes"][0]["content"] for item in files)
    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.6",
        "serialNumber": uuid.uuid5(
            uuid.NAMESPACE_URL, f"{REPOSITORY}/{commit}/{name}/{digests}",
        ).urn,
        "version": 1,
        "metadata": {
            "timestamp": timestamp,
            "tools": tools,
            "component": {
                "type": "application",
                "bom-ref": subject,
                "name": name,
                "version": root[1],
                "purl": f"pkg:generic/{name}@{root[1]}",
                "components": files,
            },
        },
        "components": [*listed, *library[0]],
        "dependencies": [
            {"ref": subject, "dependsOn": [package_reference(root), LIBRARY]},
            *dependencies,
            *library[1],
        ],
    }


def check_references(document, application):
    """Refuse a document that lost a component or a dependency."""
    subject = document["metadata"]["component"]
    dependencies = {item["ref"]: item["dependsOn"] for item in document["dependencies"]}
    package = package_reference((package_name(application), subject["version"], ""))
    if dependencies.get(subject["bom-ref"]) != [package, LIBRARY]:
        raise ValueError(f"the inventory of {subject['name']} does not name its package")
    listed = {item["bom-ref"] for item in document["components"]}
    unknown = listed ^ (dependencies.keys() - {subject["bom-ref"]})
    unknown |= {name for names in dependencies.values() for name in names} - listed
    if unknown:
        raise ValueError(f"the inventory of {subject['name']} is not complete: {sorted(unknown)}")


def for_release(document, root, module, archive):
    """The inventory of a signed archive: the document with the archive digest.

    `root` has the data files of the applications.
    """
    application = module.stem
    subject = document["metadata"]["component"]
    if archive.name != f"{bundle_name(application)}-{subject['version']}-{TARGET}.xpk":
        raise ValueError(f"the inventory of {subject['name']} describes another archive")
    if subject["name"] != bundle_name(application) or (
        subject["components"] != bundle_files(root, application, module)
    ):
        raise ValueError(f"the inventory of {subject['name']} describes other files")
    check_references(document, application)
    subject["hashes"] = sha256(archive)
    return document


def run(command, environment=None):
    return subprocess.check_output(command, text=True, env=environment, cwd=ROOT)


def describe(members, environment):
    """The documents that cargo-cyclonedx writes, one for each workspace member."""
    written = [member / f"{TEMPORARY_NAME}.json" for member in members]
    try:
        subprocess.run(
            ["cargo-cyclonedx", "cyclonedx", "-qq", "--manifest-path", str(ROOT / "Cargo.toml"),
             "--target", TARGET, "--no-build-deps", "--format", "json",
             "--spec-version", "1.6", "--override-filename", TEMPORARY_NAME],
            check=True, env=environment,
        )
        return [json.loads(path.read_text()) for path in written]
    finally:
        for path in written:
            path.unlink(missing_ok=True)


def write_modules(directory):
    applications = validate_manifests.APPS + validate_manifests.SERVICES
    # Continuous integration forces colors, which would put escape sequences
    # into the output that this script reads.
    environment = os.environ | {"CARGO_TERM_COLOR": "never"}
    # One call for all packages, as in the build, so that Cargo unifies the
    # same features.
    selection = [word for name in applications for word in ("--package", package_name(name))]
    roots, sources, edges = parse_tree(run(
        ["cargo", "tree", "--locked", "--target", TARGET, "--edges", "normal,no-proc-macro",
         "--prefix", "depth", "--format", "{p}|{f}", *selection], environment,
    ))
    metadata = json.loads(run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET],
        environment,
    ))
    directories = {
        (item["name"], item["version"], commit_of(item["source"])):
            Path(item["manifest_path"]).parent
        for item in metadata["packages"]
    }
    check_native_code(sources, directories)
    members = set(metadata["workspace_members"])
    documents = describe(
        [Path(item["manifest_path"]).parent
         for item in metadata["packages"] if item["id"] in members], environment,
    )
    components = select_components(sources.keys(), documents)
    sources_of_library = Path(
        run(["rustc", "--print", "sysroot"]).strip(), "lib/rustlib/src/rust/library",
    )
    # The library has unstable features of Cargo, as `-Zbuild-std` has.
    library_tree = run(
        ["cargo", "tree", "--locked", "--manifest-path", str(sources_of_library / "Cargo.toml"),
         "--target", TARGET, "--edges", "normal,no-proc-macro", "--prefix", "depth",
         "--format", "{p}|{f}", "--no-default-features", "--features", LIBRARY_FEATURES,
         *(word for name in LIBRARY_PACKAGES for word in ("--package", name))],
        environment | {"RUSTC_BOOTSTRAP": "1"},
    )
    library = standard_library(
        run(["rustc", "-vV"]), library_tree, sources_of_library / "vendor",
    )
    commit = run(["git", "rev-parse", "HEAD"]).strip()
    timestamp = run(["git", "show", "-s", "--format=%cI", "HEAD"]).strip()
    for application in applications:
        root = roots[package_name(application)]
        document = compose(
            application, commit, timestamp, documents[0]["metadata"]["tools"], root,
            {key: components[key] for key in reachable(root, edges)}, edges, library,
            bundle_files(ROOT, application, directory / f"{application}.wasm"),
        )
        path = directory / f"{application}.cdx.json"
        path.write_text(json.dumps(document, indent=2) + "\n")
        print(f"{path}: {len(document['components'])} components")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    modules = commands.add_parser("modules", help="write the inventory of each built module")
    modules.add_argument("--directory", type=Path, default=ROOT / MODULES)
    release = commands.add_parser("release", help="write the inventory of a signed archive")
    release.add_argument("--inventory", type=Path, required=True)
    release.add_argument("--module", type=Path, required=True)
    release.add_argument("--archive", type=Path, required=True)
    arguments = parser.parse_args()
    try:
        if arguments.command == "modules":
            write_modules(arguments.directory)
        else:
            document = for_release(
                json.loads(arguments.inventory.read_text()), ROOT, arguments.module,
                arguments.archive,
            )
            output = arguments.archive.with_suffix(".cdx.json")
            output.write_text(json.dumps(document, indent=2) + "\n")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"{type(error).__name__}: {error}") from error


if __name__ == "__main__":
    main()
