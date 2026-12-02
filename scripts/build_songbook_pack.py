#!/usr/bin/env python3
"""Build a private songbook pack from a draft and a prepared local Pelita service."""

import argparse
import hashlib
import json
from pathlib import Path
import sqlite3
from uuid import UUID
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


def json_bytes(value):
    return json.dumps(value, ensure_ascii=False, indent=2).encode("utf-8")


def service_items(profile, title):
    database = (profile / "library.sqlite3").resolve().as_uri() + "?mode=ro"
    with sqlite3.connect(database, uri=True) as connection:
        document, = connection.execute("SELECT document FROM service_store WHERE id = 1").fetchone()
    services = [entry for entry in json.loads(document)["playlists"] if entry["title"] == title]
    if len(services) != 1:
        raise ValueError("Use the exact title of one preparation service.")
    return services[0]["items"]


def write_asset(archive, profile, asset, path, rights, presentation=None):
    group, asset_id = UUID(asset["group"]), UUID(asset["id"])
    kind = Path(path).suffix[1:]
    if asset["kind"] != kind:
        raise ValueError(f"Expected {kind} media for {asset['name']}.")
    folder = profile / "media" / str(group)
    if presentation and UUID(presentation["id"]) == group:
        folder = profile / "presentations" / str(group) / "slides"
    source = folder / f"{asset_id}.{kind}"
    if source.stat().st_size != asset["size"] or asset["size"] > 100 * 1024 * 1024:
        raise ValueError(f"Managed file changed or exceeds the pack size limit: {asset['name']}")
    if not all(isinstance(rights.get(key), str) and rights[key].strip() for key in ("origin", "attribution")):
        raise ValueError(f"Enter an origin and attribution for {asset['name']}.")
    digest = hashlib.sha256()
    with source.open("rb") as input_file, archive.open(ZipInfo(path), "w") as output:
        for chunk in iter(lambda: input_file.read(65536), b""):
            digest.update(chunk)
            output.write(chunk)
    return {"path": path, "sha256": digest.hexdigest(),
            "origin": rights["origin"], "attribution": rights["attribution"]}


def build(archive, draft, license_text, profile):
    manifest = {key: draft[key] for key in ("id", "title", "publisher", "version", "appCompatibility")}
    manifest.update(schemaVersion=1, type="songbook", entry="content/songbook.json",
                    licenseFile="licenses/content.txt", files=[])
    items = service_items(profile, draft["service"]) if profile else []
    for song_index, song in enumerate(draft["songs"], 1):
        for variant_index, variant in enumerate(song["variants"], 1):
            if variant["kind"] != "deck":
                continue
            label = variant.pop("item")
            matching = [item for item in items if item["title"] == label]
            if len(matching) != 1 or matching[0]["content"]["kind"] != "slides":
                raise ValueError(f"Choose one prepared deck with the exact item label {label!r}.")
            content = matching[0]["content"]
            folder = f"assets/{song_index}/{variant_index}"
            variant["slides"] = []
            slides_rights = variant.pop("slidesRights")
            audio_rights = variant.pop("audioRights", {})
            for index, slide in enumerate(content["slides"], 1):
                path = f"{folder}/{index:03}.png"
                if slide["kind"] != "image":
                    raise ValueError(f"Expected prepared PNG slides in {label!r}.")
                manifest["files"].append(write_asset(
                    archive, profile, slide["asset"], path, slides_rights, content.get("presentation"),
                ))
                variant["slides"].append(path)
            if content.get("audio"):
                path = f"{folder}/accompaniment.mp3"
                manifest["files"].append(write_asset(archive, profile, content["audio"], path, audio_rights))
                variant["audio"] = path
            elif audio_rights:
                raise ValueError(f"Attach the confirmed MP3 in Pelita for {label!r}.")
    for path, data in ((manifest["entry"], json_bytes({"songs": draft["songs"]})),
                       (manifest["licenseFile"], license_text)):
        archive.writestr(ZipInfo(path), data, compress_type=ZIP_DEFLATED)
        manifest["files"].append({"path": path, "sha256": hashlib.sha256(data).hexdigest()})
    archive.writestr(ZipInfo("manifest.json"), json_bytes(manifest), compress_type=ZIP_DEFLATED)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("draft", type=Path)
    parser.add_argument("license", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--profile", type=Path, help="Stopped Pelita profile containing the preparation service")
    args = parser.parse_args()
    try:
        if args.output.suffix != ".pelita-pack":
            raise ValueError("Use a .pelita-pack output filename.")
        draft = json.loads(args.draft.read_text(encoding="utf-8"))
        license_text = args.license.read_text(encoding="utf-8").encode("utf-8")
        output = args.output.open("xb")
        try:
            with output, ZipFile(output, "w", allowZip64=False) as archive:
                build(archive, draft, license_text, args.profile)
        except Exception:
            args.output.unlink()
            raise
    except (KeyError, OSError, TypeError, ValueError, sqlite3.Error) as error:
        parser.exit(1, f"Could not assemble pack: {error}\n")
    print(args.output)


if __name__ == "__main__":
    main()
