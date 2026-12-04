# Phase 2 · Offline song library

## Shipped design

- Add operator-only song library commands backed by the profile's Rust-owned SQLite database and bundled FTS5. Named local collections and song metadata exist independently of variants. Store the printed number as text and index its normalized form per collection. Search all books or one book using bound literal queries, Unicode normalization, the FTS5 Unicode tokenizer, prefix matches, and weighted title, number and lyric matches. Exact normalized numbers come first, with stable ordering and collection names visible for ties. Searchable lyrics come from a song's text variants.
- Reuse the prepared item payload for text slides, image/PDF and PowerPoint decks with optional MP3, and MP4 video. Manage each variant independently. The first variant becomes preferred. Operators can preview any available variant privately, replace missing media, explicitly choose a different preference, and select a variant for one service item. Adding or updating a service item pins the chosen variant ID and a copy of its prepared payload. Existing item-level edit, preflight, relink, and Take still use the saved payload. Reapplying a library variant refreshes it for that item. Searches and catalog or service edits leave the live snapshot and audio transport intact.
- Reuse the existing PowerPoint picker and validated PPTX conversion. The local LPMI archive contains legacy PowerPoint files and separate recordings. An operator extracts the required files locally, saves a trusted legacy deck as PPTX in their office application, imports that PPTX, and explicitly attaches the corresponding MP3. Review the title, slides, and audio when a filename is ambiguous. Validate this path locally and use cleared fixtures for durable QA evidence. ZIP and pack import enter in Phase 3.
- Migrate the Phase 1 service document exactly once, under the existing profile lock. Store its validated serialized payload in SQLite in the schema transaction. Keep the original JSON untouched as a recovery snapshot and keep managed file locations, presentation preferences, display settings, and webview volume storage. On failure, retry from the intact source or restore a complete stopped-profile backup. New service writes retain the existing revision check. A fresh application session starts with projection cleared.

## Acceptance

| Requirement | Evidence to collect |
| --- | --- |
| LIB-01 | Search an invented catalog with duplicate printed numbers across books, punctuation, composed and decomposed Unicode, title and lyric prefixes, and exact-number precedence. |
| LIB-02 | Create and edit a song without media. Move a managed file in a scratch profile, find the song again, repair the variant and preflight a queued item. |
| LIB-03 | Add text, PowerPoint with MP3, and MP4 variants. Set a preference, override a single service item, preview privately, and verify the previous live snapshot survives browsing and edits. Take the deck and advance with the MP3 clock continuing. |
| SVC-01–02 | Migrate a Phase 1 profile and compare IDs, selection, revision, ordering, media, and settings. Reopen the saved service and Take it offline. Check that a failed migration can be retried. |
| NFR-04 | Measure at least 100 representative searches against 10,000 songs from input to displayed results, including debounce. Record the hardware, runtime, and p95 against the 150 ms target. |

## Validation results

| Check | Result |
| --- | --- |
| LIB-01 | Rust tests cover exact-number precedence, duplicate printed numbers across collections, retained leading zeros and fullwidth characters, composed and decomposed Unicode, punctuation, literal FTS tokens, and lyric reindexing. The native operator UI found the invented test song by title, number, and lyrics. |
| LIB-02 | The native UI created and edited metadata before adding media. After a managed MP3 was moved in a scratch profile, the song remained searchable and flagged the missing file. Relinking repaired the library variant. Reapplying it repaired the existing service item and passed preflight. |
| LIB-03 | The native UI previewed text and muted MP4, converted and previewed prepared slides, and saved the preferred deck. A separate queued item switched from lyrics to MP4 without changing the preference or the live deck. Taking the MP4 stopped the deck's MP3. In a local-only check, the normalized PowerPoint and manually paired MP3 reached Take on an extended display. Next advanced to slide 2, and the same audio source advanced from 0.45 to 0.94 seconds through Next, Black and Restore. The test muted the audio element and measured its clock. |
| SVC-01–02 | Rust tests cover failed migration and retry, original document preservation, selected service, IDs, order, media references and preference files. The native app migrated two invented Phase 1 services, preflighted and took the legacy welcome item, then restarted with network access denied by a process sandbox. The four saved items reopened in order, passed preflight, and the saved deck and MP3 presented without a new conversion. |
| NFR-04 | **117 ms p95**, against the 150 ms target. The median was 100 ms and the maximum was 134 ms. |
| Build checks | Rust formatting, Clippy with warnings denied, 19 standard Rust tests, the LibreOffice smoke test, frontend type checking, four frontend tests, and the Vite build. |

The native check used a local instrumented debug build and scratch profiles. The driver supplied selected paths and files to the existing import handlers, exercised the operator UI and Take, and checked the native playback clock and output state. It used a MacBook Pro with Apple M5 and 16 GB RAM, macOS 27.0.1 (26A434), Tauri 2.12.5, WKWebView framework 22625.1.29.11.28, and LibreOffice 26.2.5.2. The audience display was extended at 1920×1200 and scale 1. The extracted archive media stayed local. Repository tests and synthetic inputs use invented or cleared material.

For NFR-04, the same machine ran the app in the foreground with network access denied and the database on local storage. The catalog contained 10,000 invented songs in five collections, with overlapping numbers and searchable lyric slides. There were 140 inputs, alternating a collection with all collections. Each of the seven groups had 20 searches for exact numbers, titles, lyrics, punctuation, Unicode, broad prefixes, or no matches. Timing started immediately before dispatching the input event and ended after the results state committed and WebKit had a frame to paint it. It included the 60 ms debounce, Tauri IPC, bundled FTS5 query, React rendering, and a paint opportunity. The UI shows the first 100 results and asks the operator to refine larger result sets.

## Recovery and rehearsal

- Back up the entire profile with Pelita closed. If the Phase 1 source fails validation, restore a known-good `services.json` and its media from the stopped-profile backup, then reopen to retry. Phase 2 edits live in `library.sqlite3`. Keep that database and the managed media and presentation directories together when recovering a Phase 2 profile.
- The [Phase 1 projector pilot](phase-1.md#projector-pilot-status) remains open. Rehearse with a volunteer using the actual file pickers, check keyboard and display recovery, measure audible continuity, and run the two-hour offline service. Repeat on Windows and Linux before claiming support there. Phase 2's Mac run covered a short functional check on one extended-display setup.
