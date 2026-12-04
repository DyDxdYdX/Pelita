mod format;

use crate::{
    catalog::{self, SongLink},
    describe, operator,
    store::{Item, Library, Store},
    Outcome,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, path::Path};
use tauri::{Manager, State, WebviewWindow};
use tempfile::TempDir;
use tokio::sync::Mutex;
use uuid::Uuid;

pub const SCHEMA: &str = "
    CREATE TABLE song_packs (
        id TEXT PRIMARY KEY NOT NULL,
        collection TEXT UNIQUE NOT NULL REFERENCES collections(id),
        group_id TEXT UNIQUE NOT NULL,
        enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
        manifest TEXT NOT NULL,
        review TEXT NOT NULL
    );
    CREATE TABLE pack_digests (
        pack TEXT NOT NULL,
        version TEXT NOT NULL,
        digest TEXT NOT NULL,
        PRIMARY KEY (pack, version)
    );
    CREATE TABLE pack_songs (
        song TEXT PRIMARY KEY NOT NULL REFERENCES songs(id) ON DELETE CASCADE,
        source_key TEXT NOT NULL,
        language TEXT NOT NULL,
        lyrics TEXT NOT NULL
    );
    CREATE TABLE pack_variants (
        variant TEXT PRIMARY KEY NOT NULL REFERENCES variants(id) ON DELETE CASCADE,
        source_key TEXT NOT NULL
    );
    CREATE VIEW active_song_collections AS
        SELECT c.id, c.name, c.name_key FROM collections c
        LEFT JOIN song_packs p ON p.collection = c.id
        WHERE p.enabled IS NULL OR p.enabled = 1;
";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    token: Uuid,
    id: String,
    title: String,
    publisher: String,
    version: String,
    app_compatibility: String,
    app_version: String,
    compatible: bool,
    license: String,
    songs: usize,
}

struct Staged {
    review: Review,
    digest: String,
    manifest_json: String,
    stage: TempDir,
    songs: Vec<format::PreparedSong>,
}

#[derive(Default)]
pub struct Import(Mutex<Option<Staged>>);

#[derive(Serialize)]
pub struct Installed {
    #[serde(flatten)]
    review: Review,
    enabled: bool,
}

#[derive(Serialize)]
pub struct Inspection {
    #[serde(flatten)]
    review: Review,
    replacing: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackIssue {
    pub item: Uuid,
    pub pack: String,
    pub reason: &'static str,
}

#[derive(Serialize)]
pub struct Impact {
    pub service: Uuid,
    pub title: String,
    pub items: Vec<String>,
}

#[derive(Serialize)]
pub struct Confirmation {
    revision: u64,
    services: Vec<Impact>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Enable,
    Disable,
    Uninstall,
}

fn stable_id(parts: &[&str]) -> Uuid {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part.as_bytes());
        hash.update([0]);
    }
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash.finalize()[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

pub fn owner(database: &Connection, collection: &str) -> Outcome<Option<String>> {
    database
        .query_row(
            "SELECT id FROM song_packs WHERE collection = ?1",
            [collection],
            |row| row.get(0),
        )
        .optional()
        .map_err(describe)
}

pub fn song_owner(database: &Connection, song: &str) -> Outcome<Option<String>> {
    database.query_row(
        "SELECT p.id FROM songs s JOIN song_packs p ON p.collection = s.collection WHERE s.id = ?1",
        [song], |row| row.get(0),
    ).optional().map_err(describe)
}

pub fn link_problem(database: &Connection, link: &SongLink) -> Outcome<Option<&'static str>> {
    let Some(pack) = &link.pack else {
        return Ok(None);
    };
    let state = database
        .query_row(
            "SELECT p.enabled, EXISTS(
            SELECT 1 FROM songs s JOIN variants v ON v.song = s.id
            WHERE s.collection = p.collection AND s.id = ?2 AND v.id = ?3
        ) FROM song_packs p WHERE p.id = ?1",
            params![pack, link.song.to_string(), link.variant.to_string()],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()
        .map_err(describe)?;
    Ok(match state {
        None => Some("Pack is uninstalled"),
        Some((false, _)) => Some("Pack is disabled"),
        Some((true, false)) => Some("Variant is absent from this pack version"),
        Some((true, true)) => None,
    })
}

pub fn check_take(database: &Connection, item: &Item) -> Outcome<()> {
    if let Some(link) = &item.song {
        if let Some(reason) = link_problem(database, link)? {
            return Err(format!(
                "{reason}. Run preflight to restore the pack, choose a replacement, or skip."
            ));
        }
    }
    Ok(())
}

pub fn issues(database: &Connection, items: &[Item]) -> Outcome<Vec<PackIssue>> {
    let mut issues = Vec::new();
    for item in items {
        if let Some(link) = &item.song {
            if let Some(reason) = link_problem(database, link)? {
                issues.push(PackIssue {
                    item: item.id,
                    pack: link.pack.clone().unwrap_or_default(),
                    reason,
                });
            }
        }
    }
    Ok(issues)
}

pub fn cleanup(root: &Path, database: &Connection, library: &Library) -> Outcome<()> {
    let staging = root.join("pack-staging");
    match fs::remove_dir_all(&staging) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(describe(error)),
    }
    fs::create_dir(&staging).map_err(describe)?;
    let directory = root.join("pack-media");
    fs::create_dir_all(&directory).map_err(describe)?;
    if directory.canonicalize().map_err(describe)? != directory {
        return Err("The managed pack media directory is unavailable.".into());
    }
    let mut groups = library
        .items()
        .flat_map(Item::assets)
        .map(|asset| asset.group.to_string())
        .collect::<HashSet<_>>();
    let mut statement = database
        .prepare("SELECT group_id FROM song_packs")
        .map_err(describe)?;
    for group in statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(describe)?
    {
        groups.insert(group.map_err(describe)?);
    }
    for entry in fs::read_dir(directory).map_err(describe)? {
        let entry = entry.map_err(describe)?;
        let name = entry.file_name();
        if let Some(name) = name.to_str() {
            if Uuid::parse_str(name).is_ok()
                && !groups.contains(name)
                && entry.file_type().map_err(describe)?.is_dir()
            {
                fs::remove_dir_all(entry.path()).map_err(describe)?;
            }
        }
    }
    Ok(())
}

fn remove_index(database: &Connection, collection: &str) -> Outcome<()> {
    database.execute(
        "DELETE FROM song_search WHERE rowid IN (SELECT rowid FROM songs WHERE collection = ?1)",
        [collection],
    ).map_err(describe)?;
    Ok(())
}

fn remove_songs(database: &Connection, collection: &str) -> Outcome<()> {
    remove_index(database, collection)?;
    for query in [
        "UPDATE songs SET preferred = NULL WHERE collection = ?1",
        "DELETE FROM variants WHERE song IN (SELECT id FROM songs WHERE collection = ?1)",
        "DELETE FROM songs WHERE collection = ?1",
    ] {
        database.execute(query, [collection]).map_err(describe)?;
    }
    Ok(())
}

fn rebuild_index(database: &Connection, collection: &str) -> Outcome<()> {
    let mut statement = database.prepare(
        "SELECT s.rowid, s.title, s.number, p.lyrics FROM songs s JOIN pack_songs p ON p.song = s.id
         WHERE s.collection = ?1",
    ).map_err(describe)?;
    let rows = statement
        .query_map([collection], |row| {
            Ok((
                row.get(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(describe)?;
    for row in rows {
        let (id, title, number, lyrics) = row.map_err(describe)?;
        let blocks: Vec<String> = serde_json::from_str(&lyrics).map_err(describe)?;
        catalog::insert_search(database, id, &title, &number, &blocks.join("\n"))?;
    }
    Ok(())
}

fn check_release(database: &Connection, staged: &Staged) -> Outcome<()> {
    let digest = database
        .query_row(
            "SELECT digest FROM pack_digests WHERE pack = ?1 AND version = ?2",
            params![staged.review.id, staged.review.version],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(describe)?;
    if digest.is_some_and(|digest| digest != staged.digest) {
        return Err("This pack version was already seen with a different SHA-256 digest. Use the original file or a new version.".into());
    }
    Ok(())
}

fn activate(store: &Store, staged: Staged) -> Outcome<()> {
    if !staged.review.compatible {
        return Err("This pack version is incompatible with the running app.".into());
    }
    let review = &staged.review;
    let collection = stable_id(&[&review.id]).to_string();
    let mut database = store.database.lock().map_err(describe)?;
    let transaction = database.transaction().map_err(describe)?;
    check_release(&transaction, &staged)?;
    let known = owner(&transaction, &collection)?;
    let mut preferences = std::collections::HashMap::new();
    if known.as_deref() == Some(review.id.as_str()) {
        let mut statement = transaction
            .prepare(
                "SELECT id, preferred FROM songs WHERE collection = ?1 AND preferred IS NOT NULL",
            )
            .map_err(describe)?;
        for row in statement
            .query_map([&collection], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(describe)?
        {
            let (song, variant) = row.map_err(describe)?;
            preferences.insert(song, variant);
        }
        remove_songs(&transaction, &collection)?;
    }
    let name = format!("{} ({})", review.title, review.id);
    // Pack collection identity is distinct from manual collection names.
    transaction
        .execute(
            "INSERT INTO collections VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET
         name = excluded.name, name_key = excluded.name_key WHERE name_key = excluded.name_key",
            params![collection, name, format!("\0{}", review.id)],
        )
        .map_err(describe)
        .and_then(|n| {
            if n == 1 {
                Ok(())
            } else {
                Err("Conflicting pack collection identity.".into())
            }
        })?;
    transaction
        .execute(
            "INSERT INTO song_packs VALUES (?1, ?2, ?3, 1, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET group_id = excluded.group_id, enabled = 1,
         manifest = excluded.manifest, review = excluded.review",
            params![
                review.id,
                collection,
                review.token.to_string(),
                staged.manifest_json,
                serde_json::to_string(review).map_err(describe)?
            ],
        )
        .map_err(describe)?;
    transaction
        .execute(
            "INSERT INTO pack_digests VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING",
            params![review.id, review.version, staged.digest],
        )
        .map_err(describe)?;
    for song in &staged.songs {
        let id = song.id.to_string();
        transaction.execute(
            "INSERT INTO songs (id, collection, title, number, number_key) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, collection, song.title, song.number, catalog::normalized(&song.number)],
        ).map_err(describe)?;
        let rowid = transaction.last_insert_rowid();
        transaction
            .execute(
                "INSERT INTO pack_songs VALUES (?1, ?2, ?3, ?4)",
                params![
                    id,
                    song.key,
                    song.language,
                    serde_json::to_string(&song.lyrics).map_err(describe)?
                ],
            )
            .map_err(describe)?;
        let mut preferred = None;
        for (key, variant) in &song.variants {
            let variant_id = variant.id.to_string();
            transaction
                .execute(
                    "INSERT INTO variants VALUES (?1, ?2, ?3, ?4)",
                    params![
                        variant_id,
                        id,
                        variant.title,
                        serde_json::to_string(&variant.content).map_err(describe)?
                    ],
                )
                .map_err(describe)?;
            transaction
                .execute(
                    "INSERT INTO pack_variants VALUES (?1, ?2)",
                    params![variant_id, key],
                )
                .map_err(describe)?;
            if preferred.is_none() || preferences.get(&id) == Some(&variant_id) {
                preferred = Some(variant_id);
            }
        }
        transaction
            .execute(
                "UPDATE songs SET preferred = ?2 WHERE id = ?1",
                params![id, preferred],
            )
            .map_err(describe)?;
        catalog::insert_search(
            &transaction,
            rowid,
            &song.title,
            &song.number,
            &song.lyrics.join("\n"),
        )?;
    }
    publish(&store.root, &staged)?;
    transaction.commit().map_err(describe)
}

fn publish(root: &Path, staged: &Staged) -> Outcome<()> {
    let media = staged.stage.path().join("media");
    let parent = root.join("pack-media");
    if parent.canonicalize().map_err(describe)? != parent {
        return Err("The managed pack media directory is unavailable.".into());
    }
    #[cfg(unix)]
    fs::File::open(&media)
        .and_then(|file| file.sync_all())
        .map_err(describe)?;
    fs::rename(media, parent.join(staged.review.token.to_string())).map_err(describe)?;
    #[cfg(unix)]
    fs::File::open(&parent)
        .and_then(|file| file.sync_all())
        .map_err(describe)?;
    Ok(())
}

fn change(
    store: &Store,
    id: &str,
    token: Uuid,
    action: Change,
    revision: Option<u64>,
) -> Outcome<()> {
    let library = store.library.lock().map_err(describe)?;
    if !matches!(action, Change::Enable) && revision != Some(library.revision) {
        return Err("Services changed. Review the affected services again.".into());
    }
    let mut database = store.database.lock().map_err(describe)?;
    let transaction = database.transaction().map_err(describe)?;
    let (collection, enabled): (String, bool) = transaction
        .query_row(
            "SELECT collection, enabled FROM song_packs WHERE id = ?1 AND group_id = ?2",
            params![id, token.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(describe)?
        .ok_or("The installed pack changed. Refresh the pack list.")?;
    match action {
        Change::Enable if !enabled => {
            rebuild_index(&transaction, &collection)?;
            transaction
                .execute("UPDATE song_packs SET enabled = 1 WHERE id = ?1", [id])
                .map_err(describe)?;
        }
        Change::Disable if enabled => {
            remove_index(&transaction, &collection)?;
            transaction
                .execute("UPDATE song_packs SET enabled = 0 WHERE id = ?1", [id])
                .map_err(describe)?;
        }
        Change::Uninstall => {
            remove_songs(&transaction, &collection)?;
            transaction
                .execute("DELETE FROM song_packs WHERE id = ?1", [id])
                .map_err(describe)?;
            transaction
                .execute("DELETE FROM collections WHERE id = ?1", [collection])
                .map_err(describe)?;
        }
        _ => {}
    }
    transaction.commit().map_err(describe)
}

#[tauri::command]
pub async fn installed_packs(
    window: WebviewWindow,
    store: State<'_, Store>,
) -> Outcome<Vec<Installed>> {
    operator(&window)?;
    let database = store.database.lock().map_err(describe)?;
    let mut statement = database
        .prepare("SELECT review, enabled FROM song_packs ORDER BY id")
        .map_err(describe)?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))
        .map_err(describe)?;
    rows.map(|row| {
        let (review, enabled) = row.map_err(describe)?;
        let mut review: Review = serde_json::from_str(&review).map_err(describe)?;
        review.app_version = env!("CARGO_PKG_VERSION").into();
        review.compatible = format::compatible(&review.app_compatibility, &review.app_version)?;
        Ok(Installed { review, enabled })
    })
    .collect()
}

#[tauri::command]
pub async fn review_pack(
    window: WebviewWindow,
    store: State<'_, Store>,
    import: State<'_, Import>,
) -> Outcome<Option<Inspection>> {
    operator(&window)?;
    let file = rfd::AsyncFileDialog::new()
        .set_parent(&window)
        .add_filter("Pelita songbook packs", &["pelita-pack"])
        .pick_file()
        .await;
    let Some(file) = file else { return Ok(None) };
    let _write = store.allow_write()?;
    let mut pending = import
        .0
        .try_lock()
        .map_err(|_| "Another pack import is in progress.")?;
    pending.take();
    let root = store.root.clone();
    let staged = tauri::async_runtime::spawn_blocking(move || format::stage(&root, file.path()))
        .await
        .map_err(describe)??;
    let installed = {
        let database = store.database.lock().map_err(describe)?;
        check_release(&database, &staged)?;
        owner(&database, &stable_id(&[&staged.review.id]).to_string())?.is_some()
    };
    let inspection = Inspection {
        review: staged.review.clone(),
        replacing: installed,
    };
    *pending = Some(staged);
    Ok(Some(inspection))
}

#[tauri::command]
pub async fn finish_pack(
    window: WebviewWindow,
    store: State<'_, Store>,
    import: State<'_, Import>,
    token: Uuid,
    install: bool,
) -> Outcome<()> {
    operator(&window)?;
    let _write = store.allow_write()?;
    let mut pending = import
        .0
        .try_lock()
        .map_err(|_| "Another pack import is in progress.")?;
    if pending
        .as_ref()
        .is_none_or(|staged| staged.review.token != token)
    {
        return Err("Pack review expired. Choose the archive again.".into());
    }
    let staged = pending.take().unwrap();
    if install {
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn_blocking(move || activate(&app.state::<Store>(), staged))
            .await
            .map_err(describe)??;
    }
    Ok(())
}

#[tauri::command]
pub async fn pack_impact(
    window: WebviewWindow,
    store: State<'_, Store>,
    id: String,
) -> Outcome<Confirmation> {
    operator(&window)?;
    let library = store.library.lock().map_err(describe)?;
    Ok(Confirmation {
        revision: library.revision,
        services: library.pack_impact(&id),
    })
}

#[tauri::command]
pub async fn change_pack(
    window: WebviewWindow,
    store: State<'_, Store>,
    id: String,
    token: Uuid,
    action: Change,
    revision: Option<u64>,
) -> Outcome<()> {
    operator(&window)?;
    let _write = store.allow_write()?;
    change(&store, &id, token, action, revision)
}

#[cfg(test)]
mod tests;
