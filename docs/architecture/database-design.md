# Local data design

The [Phase 2 library](../development/phase-2.md) uses Rust-owned SQLite for local collections, songs, variants, and the service store. The first migration copies the validated Phase 1 service document into a singleton row, retaining its typed payload and stable IDs. Media and existing display and converter preferences keep their profile paths. Phase 3 adds pack lifecycle and provenance tables in schema version 2. An existing Phase 2 database is backed up with a consistent SQLite snapshot before its transactional migration.

| Entity | Fields and invariants |
| --- | --- |
| Settings | Schema-backed preferences, preferred display descriptor and output volume. |
| Asset | ID, origin, media kind, managed relative path or user-linked path, size, digest when available. Paths resolve in Rust and missing sources remain repairable. |
| Deck / deck frame | Immutable prepared deck revision, optional source asset, renderer/options, ordered page references or text. Frame order unique within a deck. |
| Playlist / playlist item | Stable IDs, title, timestamps, unique order per playlist, display label, typed content reference and optional audio. Library items pin a variant ID. Use an explicit missing state when the source becomes unavailable. |
| Collection / song / stanza | Collection identity, source ownership, song number as text, title, language, ordered optional lyric blocks. Index normalized number per collection without losing the printed form. |
| Song variant / preference | Stable song reference and typed text, deck-with-optional-audio, or video payload. Preference references a variant of the same song. |
| Pack / pack version | Pack-owned collection, publisher-qualified ID, enabled state, manifest, reviewed license, immutable media group and archive digest history. Stable song and variant UUIDs derive from the pack ID and source keys. |

Use transactional reorder and duplication. Assign a new ID to each duplicated item. Snapshot the prepared item for a Take and pin its media until transport releases it. Prevent deletions from cascading into playlists. Disabled or removed pack items become unresolved with their original IDs and labels. Offer relink, replacement or skip.

Use bundled FTS5 for title, number, and lyrics with a separate exact-number index. Bind queries, quote or tokenize literal input, rank exact numbers first, weight title above number and lyrics in remaining FTS matches, and use stable sorting for ties. Update searchable rows transactionally with metadata and variant edits. Phase 2 indexes local collections. Phase 3 removes disabled pack entries from FTS and filters the exact-number and browse paths by collection availability. Add Unicode and punctuation fixtures. [SQLite FTS5](https://www.sqlite.org/fts5.html)

Use one serialized writer, enable foreign key checks on every connection, and apply forward migrations transactionally. Back up the DB and referenced managed assets before incompatible migration using a consistent snapshot. Stage asset writes on the same volume before publishing DB references, clean up interrupted staging on startup, and retain published managed copies while services, live items or backups can reference them. A linked file stays at its original location and may need relinking after restore. Managed copies are the proposed default for pilot reliability. Restore to a clean data directory, validate references, and test recovery before removing the prior backup. Persist only committed edits. A restarted application opens with projection cleared.
