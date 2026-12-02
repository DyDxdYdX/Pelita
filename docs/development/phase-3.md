# Phase 3 · Local songbook packs

## Design and acceptance criteria

The Song Library gains a local Songbook packs dialog. The operator selects a file, sees its title, publisher, version, license and app compatibility, then confirms activation. The review reads from a validated staging copy. Search, private preview, variant preference and adding a service item reuse the existing catalog and prepared item flows. Pack metadata and media are publisher-owned and read-only in the catalog. Operators can still edit individual service items.

Use the [v1 manifest](../architecture/extension-system.md) with a UTF-8 JSON entry containing a `songs` array. Each song has a stable lowercase ASCII `key`, a printed `number` string, a Unicode `title`, a `language` tag, optional ordered `lyrics` strings and an ordered `variants` array. Text variants play the song's ordered lyrics. Deck variants use prepared PNG slides with optional MP3 accompaniment. Phase 3 keeps PowerPoint conversion in local preparation, then installs and plays prepared slides offline. The manifest records every file's digest. Its assets also carry origin and attribution. The license file is displayed for review as a publisher assertion.

Use the existing profile lock and SQLite transaction for migration, catalog activation, FTS changes and lifecycle operations. Stable song and variant IDs derive from pack ID and keys. A service item records its pack source and retains its own prepared snapshot. Disable or uninstall after previewing the affected services. Preflight reports unavailable pack links, with paths to restore the pack, use a replacement library variant, or skip. Take checks availability before preparing a candidate and before committing it. Live snapshots and their media stay pinned independent of pack availability.

Validate a bounded ZIP in Rust before introducing any catalog references. Only app-generated staging and media paths receive writes. Publish an immutable asset group before the DB transaction. Retain the prior active version on failure and remove abandoned staging and unreferenced pack asset groups on startup under the profile lock. Keep referenced groups for saved services and retain published groups for the current process so that pack changes cannot disrupt live output. Store previously seen version digests to reject rewritten releases. Marketplace and rollback UI are planned for Phase 4.

| Requirement | Acceptance criteria |
| --- | --- |
| EXT-01 | Review and install a synthetic songbook from disk with networking disconnected. Search duplicate printed numbers across packs and Unicode titles and lyrics. Preview an alternate variant, add it to a service, restart, preflight and Take. |
| EXT-01 lifecycle | Confirm and cancel disable and uninstall with an affected-service list. Search updates transactionally. Services retain IDs, labels, order and links. The already-live slide and MP3 continue. Verify enable, reinstall, replacement and Skip. |
| NFR-11 | Reject malformed or incompatible manifests, invalid digests, unlisted files, unsafe paths, links, collisions and broken references. Interrupt before and after file publication and confirm the previous pack remains usable and abandoned files are cleaned. |
| LPM-01 | Exercise printed numbers, Unicode, language, ordered lyrics and a prepared PowerPoint deck with MP3 through the generic schema using invented or cleared content. Document the private local preparation workflow. |
| Migration | Upgrade a Phase 2 database under the profile lock. Preserve existing service data, manual songs, collections, variants, preferences and managed files. Recover from a stopped-profile backup. |

## Assemble a private local pack from legacy decks and MP3s

1. Extract the selected files from `LPMI.zip` into a private folder outside the repository. Use only material you are permitted to project. Open trusted legacy `.ppt` files in PowerPoint or LibreOffice Impress and save each as `.pptx` locally.
2. In a scratch Pelita profile, create a service called **Pack preparation**. Use **Import PowerPoint** to convert the chosen PPTX files together. Open each item, verify slide order, and give it a unique title. Use **Attach MP3** on each deck that has accompaniment. If names are ambiguous, compare the printed number, the title on the actual slides, and the recording. Test the MP3 in Pelita and confirm the pairing before continuing. Leave a deck without accompaniment when the pairing is uncertain.
3. With the scratch app closed, create a local UTF-8 `draft.json` with one entry per chosen song. For each deck variant, set `item` to the exact reviewed service item title. Keep the publisher's license or the applicable local terms in a separate UTF-8 `license.txt`. This invented two-song draft shows one prepared deck and one text-only song.

```json
{
  "id": "org.example.private-rehearsal",
  "title": "Private rehearsal",
  "publisher": "Example church team",
  "version": "1.0.0",
  "appCompatibility": ">=0.1.0-alpha.5 <0.2.0",
  "service": "Pack preparation",
  "songs": [
    {
      "key": "morning",
      "number": "007-A",
      "title": "Café in the Morning",
      "language": "en",
      "lyrics": ["Morning light across the valley", "We welcome a new day"],
      "variants": [
        {"key": "text", "name": "Lyrics", "kind": "lyrics"},
        {
          "key": "slides",
          "name": "Slides with accompaniment",
          "kind": "deck",
          "item": "Rehearsal deck",
          "slidesRights": {"origin": "Locally authored deck", "attribution": "Example church team"},
          "audioRights": {"origin": "Locally recorded accompaniment", "attribution": "Example church team"}
        }
      ]
    },
    {
      "key": "evening",
      "number": "014",
      "title": "Evening Light",
      "language": "en",
      "lyrics": ["Evening light on the water"],
      "variants": [{"key": "text", "name": "Lyrics", "kind": "lyrics"}]
    }
  ]
}
```

4. From the repository root, run the local builder. Omit `audioRights` for a deck with no MP3. For a text-only pack, omit `--profile` and the `service` field.

```sh
python3 scripts/build_songbook_pack.py \
  /absolute/private/draft.json /absolute/private/license.txt \
  /absolute/private/rehearsal.pelita-pack --profile /absolute/private/preparation-profile
```

5. In the destination Pelita profile, open **Song library → Songbook packs → Choose pack file**. Review the title, publisher, version, license and compatibility, then install. Search in the Song Library, select a variant, preview it privately, add it to the service, run preflight and Take. Retain the original archive for reinstalling the same version. Increment the pack version when rebuilding a changed archive and keep established song and variant keys. Make separate volumes with distinct IDs if a songbook exceeds the pack limits.

Keep the ZIP, extraction, preparation profile and private pack local. Use invented or cleared content for examples, fixtures and screenshots. [Content permissions](../legal/content-permissions.md)

## Profile migration and recovery

Back up the complete Phase 2 profile with Pelita closed. Phase 3 also saves `library.phase-2.sqlite3` before migrating the database. It leaves preference files and managed `media/` and `presentations/` in place. For recovery in a separate stopped-profile copy, restore a complete pre-upgrade backup or place `library.phase-2.sqlite3` at `library.sqlite3` without any newer SQLite journal or WAL files. Keep the inherited media and preferences alongside it. Phase 3 retries the migration on the next launch. The Phase 2 backup represents the profile before pack installs and subsequent service edits.

## Validation record

| Check | Result |
| --- | --- |
| EXT-01 and generic LPM-01 | Installed two invented packs in the native macOS webview with networking denied. The two packs shared a printed number. Search matched exact numbers, composed and decomposed Unicode titles, and lyrics. Private preview preserved lyric order and opened the alternate prepared deck. The deck with MP3 was added to the migrated service. |
| Lifecycle | Tested cancel and confirm for disable and uninstall, affected service labels, number and lyric search updates, stable saved IDs and order, and fresh Take blocking while the source was unavailable. Enable and reinstall cleared the preflight issue. Skip selected the next available item, and choosing a replacement cleared preflight while preserving the item ID, label and position. During the lifecycle test the same live token survived disable and uninstall, Next advanced the slide, and the muted webview MP3 clock advanced from 0.35 s to 1.13 s. |
| Offline reopen | The saved service opened in the original order and passed preflight with networking denied. A new Take presented the three-slide deck on the extended output and played its stored MP3. The fresh session started with live output cleared. |
| NFR-11 | Rust tests cover malformed and incompatible manifests, duplicate song and variant keys, digests, missing references, invalid MP3 and license content, unlisted files, unsafe and reserved paths, links and normalized collisions. A child process exited without destructors before and after media publication with an uncommitted SQLite transaction. Both restarts kept the original pack searchable and playable and cleaned abandoned staging and media. |
| Migration | The native app opened an invented Phase 2 profile, found its manual song and changed services using the service dropdown. Rust tests verify a forced migration failure rolls back, then check the backup, retry, manual variants and preference, managed media and service data. |
| Local preparation | The native app imported a cleared PPTX through the existing LibreOffice path and attached a generated MP3. The local builder produced the same archive twice from the same inputs. The installed pack reused the three prepared slides for offline Take. |
| Build | Rust formatting and Clippy with warnings denied, 23 Rust tests, the separately run LibreOffice 26.2.5.2 smoke test, four frontend tests, TypeScript and Vite passed. The macOS debug bundle was rebuilt and its ad-hoc signature verified. |

The native harness ran an instrumented debug build on Apple Silicon macOS 27.0.1 (26A434), with Tauri 2.12.5 and WKWebView. It supplied fixture paths to the picker handlers, exercised the operator UI, and used one extended display. The preparation run used invented or cleared material. The lifecycle and reopen runs denied network access at the process level.

A volunteer rehearsal should use the actual native pickers and confirm their own legacy deck and recording pairings. Audible continuity, projection recovery and the two-hour hardware rehearsal remain in the [Phase 1 projector pilot](phase-1.md#projector-pilot-status). Windows and Linux package rehearsal is pending.

## Try the local debug app

Run from the repository root to start with an empty scratch profile.

```sh
scratch="$(mktemp -d /tmp/pelita-phase3.XXXXXX)"
PELITA_DEV_PROFILE="$scratch" "$PWD/app/src-tauri/target/debug/bundle/macos/Pelita.app/Contents/MacOS/pelita"
```

Install a test pack through **Song library → Songbook packs**. To verify offline reopen, quit Pelita and repeat the second command with the same `scratch` value.
