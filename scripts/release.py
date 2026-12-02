"""Synchronize versions and validate Pelita installers and updater releases."""

import argparse
import base64
import binascii
import hashlib
import json
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPOSITORY = "DyDxdYdX/Pelita"
MANIFEST = "latest.json"
SEMVER = re.compile(
    r"(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)"
    r"(?:-(?:0|[1-9]\d*|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*)"
    r"(?:\.(?:0|[1-9]\d*|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*))*)?"
)
FORMATS = {
    "windows-x86_64": ("nsis", ".exe"),
    "macos-aarch64": ("dmg", ".dmg"),
    "macos-x86_64": ("dmg", ".dmg"),
    "linux-x86_64-appimage": ("appimage", ".AppImage"),
    "linux-x86_64-deb": ("deb", ".deb"),
}
UPDATERS = {
    "windows-x86_64": ("windows-x86_64", "nsis", ".exe"),
    "darwin-aarch64": ("macos-aarch64", "macos", ".app.tar.gz"),
    "darwin-x86_64": ("macos-x86_64", "macos", ".app.tar.gz"),
    "linux-x86_64": ("linux-x86_64-appimage", "appimage", ".AppImage"),
}


def fail(message):
    raise SystemExit(message)


def version():
    package = json.loads((ROOT / "app/package.json").read_text())
    package_lock = json.loads((ROOT / "app/package-lock.json").read_text())
    config = json.loads((ROOT / "app/src-tauri/tauri.conf.json").read_text())
    cargo = tomllib.loads((ROOT / "app/src-tauri/Cargo.toml").read_text())
    cargo_lock = tomllib.loads((ROOT / "app/src-tauri/Cargo.lock").read_text())
    locked_cargo = [p["version"] for p in cargo_lock["package"] if p["name"] == cargo["package"]["name"]]
    values = {
        "npm": package["version"],
        "npm lock": package_lock["version"],
        "npm lock root": package_lock["packages"][""]["version"],
        "Tauri": config["version"],
        "Cargo": cargo["package"]["version"],
        "Cargo lock": locked_cargo[0] if len(locked_cargo) == 1 else None,
    }
    if len(set(values.values())) != 1:
        fail(f"Application versions differ: {values}")
    found = package["version"]
    if not SEMVER.fullmatch(found):
        fail(f"Invalid release version: {found}")
    return found


def prepare(new_version):
    if not SEMVER.fullmatch(new_version):
        fail(f"Invalid release version: {new_version}")

    package_path = ROOT / "app/package.json"
    lock_path = ROOT / "app/package-lock.json"
    config_path = ROOT / "app/src-tauri/tauri.conf.json"
    cargo_path = ROOT / "app/src-tauri/Cargo.toml"
    cargo_lock_path = ROOT / "app/src-tauri/Cargo.lock"

    package = json.loads(package_path.read_text())
    package_lock = json.loads(lock_path.read_text())
    config = json.loads(config_path.read_text())
    package["version"] = new_version
    package_lock["version"] = new_version
    package_lock["packages"][""]["version"] = new_version
    config["version"] = new_version

    cargo = cargo_path.read_text()
    cargo_package = tomllib.loads(cargo)["package"]
    cargo, cargo_count = re.subn(
        rf'(?m)^(version = "){re.escape(cargo_package["version"])}(")$',
        rf'\g<1>{new_version}\g<2>',
        cargo,
    )
    lock_prefix = f'[[package]]\nname = "{cargo_package["name"]}"\nversion = "'
    cargo_lock, lock_count = re.subn(
        rf'(?m)^({re.escape(lock_prefix)})[^"\n]+(")$',
        rf'\g<1>{new_version}\g<2>',
        cargo_lock_path.read_text(),
    )
    if cargo_count != 1 or lock_count != 1:
        fail(f"Could not identify unique Cargo version entries (manifest={cargo_count}, lock={lock_count})")

    for path, content in (
        (package_path, json.dumps(package, indent=2) + "\n"),
        (lock_path, json.dumps(package_lock, indent=2) + "\n"),
        (config_path, json.dumps(config, indent=2) + "\n"),
        (cargo_path, cargo),
        (cargo_lock_path, cargo_lock),
    ):
        if path.read_text() != content:
            path.write_text(content)
    if version() != new_version:
        fail("Prepared versions did not validate")
    print(f"Prepared v{new_version} in npm, Cargo, and Tauri metadata")


def asset_name(tag, platform, extension):
    return f"Pelita_{tag}-{platform}{extension}"


def expected_names(tag, signed=False, manifest=False):
    names = {asset_name(tag, platform, extension) for platform, (_, extension) in FORMATS.items()}
    if signed:
        for platform, _, extension in UPDATERS.values():
            name = asset_name(tag, platform, extension)
            names.update((name, f"{name}.sig"))
    if manifest:
        names.add(MANIFEST)
    return names


def bundle_file(source, bundle, extension):
    matches = list(source.glob(f"{bundle}/*{extension}"))
    if len(matches) != 1 or not matches[0].is_file() or matches[0].stat().st_size == 0:
        fail(f"Expected one nonempty {extension} bundle in {source / bundle}; found {matches}")
    return matches[0]


def stage(tag, platform, source, output, signed=False):
    if platform == "linux-x86_64":
        keys = ("linux-x86_64-appimage", "linux-x86_64-deb")
    elif platform in FORMATS:
        keys = (platform,)
    else:
        fail(f"Unknown platform: {platform}")
    output.mkdir(parents=True, exist_ok=True)
    for key in keys:
        bundle, extension = FORMATS[key]
        shutil.copy2(bundle_file(source, bundle, extension), output / asset_name(tag, key, extension))
    if signed:
        key, bundle, extension = UPDATERS[platform.replace("macos-", "darwin-")]
        artifact = bundle_file(source, bundle, extension)
        signature = artifact.with_name(artifact.name + ".sig")
        if not signature.is_file() or signature.stat().st_size == 0:
            fail(f"Missing signature for {artifact}")
        name = asset_name(tag, key, extension)
        if key not in keys or FORMATS[key] != (bundle, extension):
            shutil.copy2(artifact, output / name)
        shutil.copy2(signature, output / f"{name}.sig")


def verify(tag, directory, signed=False, manifest=False):
    expected = expected_names(tag, signed, manifest)
    actual = {p.name for p in directory.iterdir()}
    if actual != expected:
        fail(f"Release assets differ: missing={sorted(expected - actual)}, extra={sorted(actual - expected)}")
    for path in directory.iterdir():
        if not path.is_file() or path.stat().st_size == 0:
            fail(f"Empty or invalid release asset: {path}")
    print(f"Verified {len(expected)} release assets for {tag}")


def decode_minisign(encoded, label):
    try:
        return base64.b64decode(encoded.strip(), validate=True).decode("ascii")
    except (binascii.Error, UnicodeError):
        fail(f"Invalid Tauri {label} encoding")


def public_key():
    overlay = json.loads((ROOT / "app/src-tauri/tauri.updater.conf.json").read_text())
    config = json.loads((ROOT / "app/src-tauri/tauri.conf.json").read_text())
    base = config["plugins"]["updater"]
    updater = base | overlay["plugins"]["updater"]
    key = decode_minisign(updater["pubkey"], "public key")
    if (not key.startswith("untrusted comment: minisign public key:")
            or overlay["bundle"]["createUpdaterArtifacts"] is not True
            or base["pubkey"] or updater["requireSignedVersion"] is not True
            or any(updater.get(setting) for setting in (
                "dangerousInsecureTransportProtocol", "dangerousAcceptInvalidCerts", "dangerousAcceptInvalidHostnames",
            ))):
        fail("Configure the Tauri updater public key and signed artifacts before publishing. See docs/development/releases.md.")
    return key


def manifest_platforms(tag, directory):
    platforms = {}
    for target, (platform, _, extension) in UPDATERS.items():
        name = asset_name(tag, platform, extension)
        platforms[target] = {
            "url": f"https://github.com/{REPOSITORY}/releases/download/{tag}/{name}",
            "signature": (directory / f"{name}.sig").read_text().strip(),
        }
    return platforms


def make_manifest(tag, directory, notes):
    verify(tag, directory, signed=True)
    platforms = manifest_platforms(tag, directory)
    with tempfile.TemporaryDirectory() as work:
        key_file = Path(work) / "public.key"
        sig_file = Path(work) / "artifact.minisig"
        key_file.write_text(public_key())
        for entry in platforms.values():
            name = entry["url"].rsplit("/", 1)[1]
            decoded = decode_minisign(entry["signature"], f"signature for {name}")
            comment = next((line for line in decoded.splitlines() if line.startswith("trusted comment: ")), "")
            fields = comment.removeprefix("trusted comment: ").split("\t")
            if [field for field in fields if field.startswith("version:")] != [f"version:{tag[1:]}"]:
                fail(f"Incorrect or missing signed version for {name}")
            sig_file.write_text(decoded)
            if subprocess.run([
                "minisign", "-V", "-q", "-p", str(key_file), "-x", str(sig_file),
                "-m", str(directory / name),
            ]).returncode:
                fail(f"Signature verification failed for {name}")
    manifest = {
        "version": tag[1:],
        "pub_date": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "notes": notes.rstrip(),
        "platforms": platforms,
    }
    (directory / MANIFEST).write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def verify_upload(tag, directory, assets):
    verify(tag, directory, signed=True, manifest=True)
    manifest = json.loads((directory / MANIFEST).read_text(encoding="utf-8"))
    if (manifest.get("version") != tag[1:] or manifest.get("platforms") != manifest_platforms(tag, directory)
            or not isinstance(manifest.get("notes"), str)
            or datetime.fromisoformat(manifest["pub_date"]).utcoffset() is None):
        fail("Malformed updater manifest or mismatched platforms")
    uploaded = {asset["name"]: asset for asset in assets}
    if uploaded.keys() != expected_names(tag, signed=True, manifest=True) or len(uploaded) != len(assets):
        fail("GitHub release assets do not match the staged release")
    for name, asset in uploaded.items():
        path = directory / name
        with path.open("rb") as file:
            digest = hashlib.file_digest(file, "sha256").hexdigest()
        if asset["state"] != "uploaded" or asset["size"] != path.stat().st_size or asset.get("digest") != f"sha256:{digest}":
            fail(f"GitHub upload verification failed for {name}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=("prepare", "check-version", "check-signing", "stage", "verify", "make-manifest", "verify-upload"))
    parser.add_argument("--version")
    parser.add_argument("--tag")
    parser.add_argument("--platform")
    parser.add_argument("--source", type=Path)
    parser.add_argument("--directory", type=Path)
    parser.add_argument("--signed", action="store_true")
    args = parser.parse_args()
    if args.command == "prepare":
        canonical = json.loads((ROOT / "app/package.json").read_text())["version"]
        prepare(args.version if args.version is not None else canonical)
        return
    current = version()
    tag = args.tag or f"v{current}"
    if tag != f"v{current}":
        fail(f"Tag {tag!r} must match application version v{current}")
    if args.command == "check-version":
        print(f"Validated {tag}")
    elif args.command == "check-signing":
        public_key()
    elif args.command == "stage":
        if not args.platform or not args.source or not args.directory:
            fail("stage requires --platform, --source and --directory")
        stage(tag, args.platform, args.source, args.directory, args.signed)
    elif args.command == "verify":
        verify(tag, args.directory or fail("verify requires --directory"), args.signed)
    elif args.command == "make-manifest":
        make_manifest(tag, args.directory or fail("make-manifest requires --directory"), sys.stdin.read())
    else:
        verify_upload(tag, args.directory or fail("verify-upload requires --directory"), json.load(sys.stdin))


if __name__ == "__main__":
    main()
