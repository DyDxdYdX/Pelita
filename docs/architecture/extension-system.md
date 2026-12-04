# Declarative extensions

Phase 3 adds local pack management. Phase 4 adds registry discovery and updates. Songbooks are the first supported type. Bible translations, constrained theme tokens and media collections are future types. A pack contains data only. Scripts, executable plugins, Rust dynamic libraries, arbitrary HTML and remote media references are excluded.

## v1 songbook format

A .pelita-pack is a ZIP archive with a UTF-8 manifest at the root. Registry metadata is external to the archive.

```text
manifest.json
content/songbook.json
assets/001.mp3
licenses/content.txt
```

```json
{
  "schemaVersion": 1,
  "id": "org.example.rehearsal",
  "version": "1.0.0",
  "appCompatibility": ">=1.0.0 <2.0.0",
  "type": "songbook",
  "title": "Example rehearsal songs",
  "publisher": "Example",
  "entry": "content/songbook.json",
  "licenseFile": "licenses/content.txt",
  "files": [
    {"path": "content/songbook.json", "sha256": "<64 lowercase hex characters>"},
    {"path": "assets/001.png", "sha256": "<64 lowercase hex characters>", "origin": "Prepared rehearsal deck", "attribution": "Example"},
    {"path": "assets/002.png", "sha256": "<64 lowercase hex characters>", "origin": "Prepared rehearsal deck", "attribution": "Example"},
    {"path": "assets/001.mp3", "sha256": "<64 lowercase hex characters>", "origin": "Generated recording", "attribution": "Example"},
    {"path": "licenses/content.txt", "sha256": "<64 lowercase hex characters>"}
  ]
}
```

This example uses illustrative version bounds and digest placeholders. The manifest must have schema version 1, type `songbook`, a reverse-domain ID, a SemVer version, title, publisher and a compatibility range. Comparators in the range can use commas or whitespace. Prerelease Pelita builds require a matching prerelease comparator such as `>=0.1.0-alpha.5 <0.2.0`. The `entry` is JSON under `content/`. The `licenseFile` is nonempty UTF-8 plain text under `licenses/`. The inventory lists every file other than the manifest exactly once with its lowercase SHA-256 hex digest. Every media record includes a plain-text `origin` and `attribution`. The license and provenance are publisher assertions.

The songbook entry looks like this.

```json
{
  "songs": [
    {
      "key": "morning-light",
      "number": "007-A",
      "title": "Café in the Morning",
      "language": "ms-MY",
      "lyrics": ["Morning light across the valley", "We welcome a new day"],
      "variants": [
        {"key": "text", "name": "Lyrics", "kind": "lyrics"},
        {"key": "slides", "name": "Slides with accompaniment", "kind": "deck",
         "slides": ["assets/001.png", "assets/002.png"], "audio": "assets/001.mp3"}
      ]
    }
  ]
}
```

- Keep song keys stable within the pack and variant keys stable within their song. Keys contain up to 64 lowercase ASCII letters, digits, or hyphens, start with a letter and end with a letter or digit. Preserve the printed number as a string, including leading zeroes, Unicode and edition suffixes. Language uses a hyphen-separated tag, for example `ms-MY`, `zh-Hant` or `und`.
- Preserve song lyrics in display order. Each lyric block is one slide of up to 360 characters. Lyrics are searchable even when a song has only a deck variant. A lyrics variant requires at least one lyric block. A deck variant has 1–100 ordered static PNG slides and an optional MPEG Layer III MP3. Decks are prepared locally before packaging. A song can have up to 16 variants, including zero for metadata-only entries. The first variant is the default.
- Media references must exactly match listed paths under `assets/` and use the expected media type. Every media entry must be referenced. An archive may contain 1–5,000 songs. v1 media is limited to prepared PNG and MP3. The manual library continues to support its existing media types.

## Validation and lifecycle

1. Read a private staged copy. Require regular UTF-8 ZIP entries with Store or Deflate compression and an ordinary single-disk ZIP directory. Reject encrypted entries, links, directory entries, special files, traversal, absolute paths, device names, duplicate entries and Unicode or case-normalized collisions. Archive names are never used as filesystem destinations.
2. Bound the archive to 250 MiB, expanded files to 500 MiB total and 100 MiB per file, 5,000 entries, an 8 MiB central directory, 240 bytes per path and eight path components. Bound manifest, songbook and license sizes to 4 MiB, 16 MiB and 64 KiB respectively. Decode static PNGs with a 4096×4096 per-image limit and up to 1.5 billion total pixels. Validate MP3 frame structure and use the existing playback path to check actual decoding. Check digests and references before activation.
3. Review the pack's metadata, compatibility and license before confirming. Preserve the archive SHA-256 for each seen version. Changing the contents or repackaging a published version requires a new version number. A compatible archive can be selected again for recovery.
4. Publish the validated media as an immutable asset group, then commit the pack and its catalog and FTS rows in one SQLite transaction. Startup discards abandoned pack staging and unreferenced asset groups under the profile lock. Published groups stay in place through the current process so a live slide or accompaniment remains available. Saved snapshots also pin their media across restarts.
5. Disable removes search availability and enable restores it. Uninstall removes the installed catalog. Both disable and uninstall show affected services for confirmation. Saved services retain the original item and pack links. Preflight can direct the operator to enable or reinstall the pack, choose a replacement variant, or skip the affected item. Replacement versions keep the IDs of retained keys. Saved snapshots continue to use their original payload until the operator refreshes the variant.

Phase 4 registry entries carry ID, version, title, type, publisher, app range, archive size, HTTPS URL, archive SHA-256 and license summary. Ship an allowlisted registry origin, preserve the last known valid index when refresh fails and verify downloads before installation. Hashes detect corruption relative to trusted metadata. Before public registry release decide how metadata is authenticated, who controls publishing, how keys or trusted origins are rotated, and how withdrawn packs are labeled. A registry outage or withdrawal must leave installed packs usable offline. See [local data](database-design.md) and [permissions](../legal/content-permissions.md).
