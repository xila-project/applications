#!/usr/bin/env python3
"""Validate each editable version 3 package manifest against its Rust application.

With --sync, first copy each application's Cargo.toml version into its
packaging/<app>.json (used on release-plz version pull requests).
"""
import json
import re
from pathlib import Path
import sys
import tomllib
import unicodedata

ROOT = Path(__file__).resolve().parent.parent
APPS = ("calculator", "clock", "weather", "pixel_painter", "tile_merge", "serpent", "text_editor", "synth", "digits", "story_writer", "dashboard", "home_assistant", "shortcuts", "hardware_lab")
# Packages with services and without a shortcut. Continuous integration builds
# and checks them, but no release publishes them yet.
SERVICES = ("modbus_mqtt", "sensor_node")
# The same, with a native program for one target. The others have a WebAssembly
# module, which runs on each device.
NATIVE_SERVICES = ("web_server",)
PACKAGES = APPS + SERVICES + NATIVE_SERVICES
SCHEMA = "https://raw.githubusercontent.com/xila-project/package_manager/main/schemas/developer-manifest.schema.json"
SOURCE_PREFIX = "https://github.com/xila-project/applications/tree/main/executables/"
SHORTCUT_SCHEMA = "https://raw.githubusercontent.com/xila-project/applications/main/schemas/shell-shortcut.schema.json"
# The reviewed capabilities. A network right of a service needs one.
CAPABILITIES = {"modbus_mqtt": ["network.connect"], "sensor_node": ["network.connect"], "web_server": ["network.listen"]}
ALLOWED_MANIFEST_KEYS = {
    "$schema",
    "format_version",
    "name",
    "version",
    "target",
    "xila_version",
    "capabilities",
    "metadata",
    "presentation",
}
# Limits of the package presentation document (package_manager decision record 0027).
MAX_README_BYTES = 32 * 1024
# Largest image that a README may link. Catalogs download each image they show.
MAX_README_IMAGE_BYTES = 64 * 1024
README_IMAGE_SUFFIXES = {".png", ".jpg", ".jpeg", ".webp"}
# A README image has exactly this form: `![text](relative/path.png)`. The text
# has no brackets, backslashes, backticks or angle brackets (a code span or an
# autolink could hide the end of the image). The target uses only ASCII
# letters, digits, `_`, `-`, `.` and `/`, so it has no escape, entity,
# percent-encoding or title. Every other `![` is refused, which
# also refuses reference-style images: their link reference definitions can
# be anywhere in the document, so a pattern cannot resolve them safely.
README_IMAGE_START = "!["
README_IMAGE = re.compile(r"!\[[^\[\]\\`<]*\]\(([A-Za-z0-9_./-]+)\)")
# Raw HTML that shows an image. Catalogs render no raw HTML, but a README must
# not depend on that.
README_HTML_IMAGE = re.compile(r"<\s*(img|image|picture|source|svg|video|object|embed|iframe)\b", re.IGNORECASE)


def program(application: str) -> str:
    """Return the filename of the program of a package."""
    return application if application in NATIVE_SERVICES else f"{application}.wasm"


def is_valid_xila_version(value: object) -> bool:
    """Return whether value is a major.minor string with 0..=65535 components and no leading zeros."""
    if not isinstance(value, str) or value.count(".") != 1:
        return False
    major, minor = value.split(".", 1)
    for component in (major, minor):
        if not 1 <= len(component) <= 5 or not component.isascii() or not component.isdigit():
            return False
        if len(component) > 1 and component.startswith("0"):
            return False
        if int(component) > 65535:
            return False
    return True


def is_control(character: str) -> bool:
    """Return whether `character` is a Unicode control character, like Rust `char::is_control`."""
    return unicodedata.category(character) == "Cc"


def crate_license(root: Path, cargo: dict, application: str) -> str:
    """Return the license declared by the crate of an application, resolving workspace inheritance."""
    license_field = cargo["package"].get("license")
    if isinstance(license_field, dict):
        if license_field.get("workspace") is not True:
            raise SystemExit(f"unsupported license inheritance in the crate of {application}")
        workspace = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
        license_field = workspace.get("workspace", {}).get("package", {}).get("license")
        if not isinstance(license_field, str) or not license_field:
            raise SystemExit(
                f"the crate of {application} inherits the license, but [workspace.package] of the root Cargo.toml declares none"
            )
    if not isinstance(license_field, str) or not license_field:
        raise SystemExit(f"the crate of {application} declares no license")
    return license_field


def validate_catalog_metadata(application: str, metadata: object, expected_license: str) -> None:
    """Require the catalog metadata that the registry entry of a release copies.

    Every published application needs a summary, the licence of its crate
    and the source URL of its own directory. The homepage is optional.
    """
    if not isinstance(metadata, dict) or not {"summary", "license", "source"} <= metadata.keys():
        raise SystemExit(f"missing catalog metadata (summary, license, source) for {application}")
    if not metadata.keys() <= {"summary", "license", "source", "homepage"}:
        raise SystemExit(f"unexpected catalog metadata field for {application}")
    summary = metadata["summary"]
    # Apply the rules of xila-package (Metadata::validate): at most 256 UTF-8
    # bytes and no Unicode control character (general category Cc).
    if (
        not isinstance(summary, str)
        or not summary.strip()
        or len(summary.encode("utf-8")) > 256
        or any(is_control(character) for character in summary)
    ):
        raise SystemExit(f"invalid catalog summary (one line, 1 to 256 UTF-8 bytes) for {application}")
    if metadata["license"] != expected_license:
        raise SystemExit(
            f"catalog license {metadata['license']} does not match the license {expected_license} of the {application} crate"
        )
    if metadata["source"] != f"{SOURCE_PREFIX}{application}":
        raise SystemExit(f"catalog source must be {SOURCE_PREFIX}{application}")
    homepage = metadata.get("homepage")
    if homepage is not None and (
        not isinstance(homepage, str)
        or len(homepage.encode("utf-8")) > 256
        or not homepage.startswith("https://")
        or homepage == "https://"
        or any(character.isspace() or is_control(character) for character in homepage)
    ):
        raise SystemExit(f"invalid catalog homepage for {application}")


def validate_application(root: Path, application: str, sync: bool = False) -> list[Path]:
    """Validate one application's packaging manifest, graphical Shell shortcuts and services."""
    cargo = tomllib.loads((root / "executables" / application / "Cargo.toml").read_text(encoding="utf-8"))
    manifest_file = root / "packaging" / f"{application}.json"
    metadata = json.loads(manifest_file.read_text(encoding="utf-8"))
    if not isinstance(metadata, dict):
        raise SystemExit(f"developer manifest must be a JSON object for {application}")
    if sync and metadata.get("version") != cargo["package"]["version"]:
        metadata["version"] = cargo["package"]["version"]
        manifest_file.write_text(json.dumps(metadata, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    if "files" in metadata or "sha256" in metadata:
        raise SystemExit(f"generated file inventory belongs in the built runtime manifest: {application}")
    if not metadata.keys() <= ALLOWED_MANIFEST_KEYS:
        raise SystemExit(f"unexpected field in developer manifest for {application}")
    format_version = metadata.get("format_version")
    if type(format_version) is not int or format_version != 3 or metadata.get("$schema") != SCHEMA:
        raise SystemExit(f"unexpected developer manifest version/schema for {application}")
    # The native example of Platforms loads native programs. No board does by default.
    target = "x86_64-unknown-linux-gnu" if application in NATIVE_SERVICES else "wasm32-wasip1"
    expected = (f"dev.xila.{application.replace('_', '-')}", cargo["package"]["version"], target)
    actual = tuple(metadata.get(key) for key in ("name", "version", "target"))
    if actual != expected:
        raise SystemExit(f"invalid package identity/version/target for {application}")
    validate_catalog_metadata(application, metadata.get("metadata"), crate_license(root, cargo, application))
    if not is_valid_xila_version(metadata.get("xila_version")):
        raise SystemExit(f"invalid xila_version for {application}")
    if metadata.get("capabilities") != CAPABILITIES.get(application, []):
        raise SystemExit(f"review package capability request for {application}")
    directory = root / "executables" / application / "shortcuts"
    shortcuts = sorted(directory.iterdir()) if directory.exists() else []
    names = set()
    for path in shortcuts:
        if (
            directory.is_symlink()
            or path.is_symlink()
            or not path.is_file()
            or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,83}\.json", path.name)
        ):
            raise SystemExit(f"invalid shortcut filename for {application}: {path.name}")
        if path.name.lower() in names:
            raise SystemExit(f"duplicate shortcut filename for {application}: {path.name}")
        names.add(path.name.lower())
        validate_shortcut(path, application)
    validate_presentation(root, application, metadata.get("presentation"), shortcuts)
    return shortcuts + validate_services(root, application)


def validate_services(root: Path, application: str) -> list[Path]:
    """Require that each service of a package runs the program of this package.

    xila-package checks the format of the files when it builds the package.
    """
    directory = root / "executables" / application / "services"
    services = sorted(directory.iterdir()) if directory.exists() else []
    if bool(services) != (application in SERVICES + NATIVE_SERVICES):
        raise SystemExit(f"only the packages in SERVICES have services: {application}")
    for path in services:
        # The installer refuses a name with a period (decision record 0064).
        if directory.is_symlink() or path.is_symlink() or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}\.json", path.name):
            raise SystemExit(f"invalid service filename for {application}: {path.name}")
        service = json.loads(path.read_text(encoding="utf-8"))
        entrypoint = f"@bundle/executables/{program(application)}"
        command = [service.get("executable"), *service.get("arguments", [])]
        expected = [entrypoint] if application in NATIVE_SERVICES else ["/applications/executables/wasm", entrypoint]
        if command[: len(expected)] != expected:
            raise SystemExit(f"service must run its own bundle entrypoint for {application}")
        # The installer refuses a right that the manifest does not declare, and
        # Core refuses a device without the right.
        if [f"network.{right}" for right in service.get("network", [])] != CAPABILITIES.get(application, []):
            raise SystemExit(f"the network rights of the service differ from the reviewed capabilities for {application}")
    return services


def validate_presentation(root: Path, application: str, presentation: object, shortcuts: list[Path]) -> None:
    """Validate the host-only presentation section of a developer manifest.

    xila-package builds the presentation document of a release from this
    section: the README and the shortcut that gives the desk icon. Catalogs
    resolve relative images against the README at the released commit, so
    every image must be a relative link to a file of the application
    directory. An absolute image URL could change after the release.
    """
    directory = root / "executables" / application
    # A package without a shortcut has no icon.
    expected = {"readme"} if application in SERVICES + NATIVE_SERVICES else {"readme", "icon"}
    if not isinstance(presentation, dict) or presentation.keys() != expected:
        raise SystemExit(f"presentation must name the {' and the '.join(sorted(expected, reverse=True))} for {application}")
    if presentation["readme"] != "README.md":
        raise SystemExit(f"presentation readme must be README.md for {application}")
    readme = directory / "README.md"
    if readme.is_symlink() or not readme.is_file():
        raise SystemExit(f"missing README.md for {application}")
    data = readme.read_bytes()
    if not 1 <= len(data) <= MAX_README_BYTES:
        raise SystemExit(f"README.md must have 1 to {MAX_README_BYTES} bytes for {application}")
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        raise SystemExit(f"README.md must be UTF-8 for {application}") from None
    icon = presentation.get("icon")
    if "icon" in expected and (
        not isinstance(icon, str) or not icon.startswith("shortcuts/") or directory / icon not in shortcuts
    ):
        raise SystemExit(f"presentation icon must name a shortcut of {application}")
    if README_HTML_IMAGE.search(text):
        raise SystemExit(f"README image must use Markdown, not HTML, for {application}")
    targets = []
    position = text.find(README_IMAGE_START)
    while position != -1:
        image = README_IMAGE.match(text, position)
        if image is None:
            line = text.count("\n", 0, position) + 1
            raise SystemExit(
                f"README image must have the form ![text](relative/path.png) for {application}: line {line}"
            )
        targets.append(image.group(1))
        position = text.find(README_IMAGE_START, image.end())
    for target in targets:
        segments = target.split("/")
        if any(segment in ("", ".", "..") for segment in segments) or Path(target).suffix.lower() not in README_IMAGE_SUFFIXES:
            raise SystemExit(f"README image must be a relative link to an image of {application}: {target}")
        # A symbolic link in the path would make the file on disk differ from
        # the file that a catalog resolves from the URL.
        component = directory
        for segment in segments:
            component = component / segment
            if component.is_symlink():
                raise SystemExit(f"README image must not use a symbolic link for {application}: {target}")
        path = directory / target
        if not path.is_file():
            raise SystemExit(f"missing README image for {application}: {target}")
        if path.stat().st_size > MAX_README_IMAGE_BYTES:
            raise SystemExit(f"README image exceeds {MAX_README_IMAGE_BYTES} bytes for {application}: {target}")


def validate_shortcut(shortcut_file: Path, application: str) -> None:
    shortcut = json.loads(shortcut_file.read_text(encoding="utf-8"))
    required = {"$schema", "name", "command", "arguments", "terminal", "icon_string", "icon_color"}
    if not isinstance(shortcut, dict) or not required <= set(shortcut) <= required | {"file_extensions"}:
        raise SystemExit(f"invalid shortcut fields for {application}")
    if shortcut.get("$schema") != SHORTCUT_SCHEMA:
        raise SystemExit(f"invalid graphical Shell shortcut schema for {application}")
    name = shortcut.get("name")
    if not isinstance(name, str) or not name.strip() or len(name) > 128:
        raise SystemExit(f"invalid shortcut name for {application}")
    if shortcut.get("command") != "/applications/executables/wasm":
        raise SystemExit(f"shortcut must invoke Xila's Wasm runtime for {application}")
    arguments = shortcut.get("arguments")
    if (
        not isinstance(arguments, list)
        or arguments[:1] != [f"@bundle/executables/{application}.wasm"]
        or len(arguments) > 24
        or any(not isinstance(argument, str) or len(argument) > 256 for argument in arguments)
    ):
        raise SystemExit(f"shortcut must refer to its own bundle entrypoint for {application}")
    if type(shortcut.get("terminal")) is not bool:
        raise SystemExit(f"invalid terminal shortcut flag for {application}")
    icon = shortcut.get("icon_string")
    color = shortcut.get("icon_color")
    if not isinstance(icon, str) or not icon or len(icon) > 8:
        raise SystemExit(f"invalid shortcut icon for {application}")
    if not isinstance(color, list) or len(color) != 3 or any(
        type(component) is not int or component < 0 or component > 255 for component in color
    ):
        raise SystemExit(f"invalid shortcut RGB color for {application}")
    extensions = shortcut.get("file_extensions", [])
    if (
        not isinstance(extensions, list)
        or len(extensions) > 16
        or any(not isinstance(value, str) or not re.fullmatch(r"[a-z0-9]{1,16}", value) for value in extensions)
        or len(set(extensions)) != len(extensions)
    ):
        raise SystemExit(f"invalid shortcut file extensions for {application}")
    if shortcut_file.stat().st_size > 2048:
        raise SystemExit(f"shortcut exceeds graphical Shell read limit for {application}")


def validate_all(root: Path = ROOT, sync: bool = False) -> None:
    """Validate the manifest, the shortcuts and the services of every official package."""
    for application in PACKAGES:
        validate_application(root, application, sync=sync)


def main(arguments: list[str] | None = None) -> None:
    arguments = sys.argv[1:] if arguments is None else arguments
    sync = arguments == ["--sync"]
    if arguments and not sync:
        raise SystemExit("usage: validate_manifests.py [--sync]")
    validate_all(ROOT, sync=sync)
    print(
        f"All {len(PACKAGES)} version 3 package manifests, graphical Shell shortcuts and services "
        "match Cargo identities, versions, Xila version declarations and entrypoints."
    )


if __name__ == "__main__":
    main()
