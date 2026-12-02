use crate::{
    describe, operator, packs,
    store::{preflight_items, valid_label, Content, Item, Missing, Slide, Store},
    Outcome,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use tauri::{State, WebviewWindow};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

pub const SCHEMA: &str = "
    CREATE TABLE service_store (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        document TEXT NOT NULL
    );
    CREATE TABLE collections (
        id TEXT PRIMARY KEY NOT NULL,
        name TEXT NOT NULL,
        name_key TEXT NOT NULL UNIQUE
    );
    CREATE TABLE songs (
        rowid INTEGER PRIMARY KEY,
        id TEXT NOT NULL UNIQUE,
        collection TEXT NOT NULL REFERENCES collections(id),
        title TEXT NOT NULL,
        number TEXT NOT NULL,
        number_key TEXT NOT NULL,
        preferred TEXT,
        FOREIGN KEY (id, preferred) REFERENCES variants(song, id)
    );
    CREATE INDEX songs_number ON songs(number_key, collection);
    CREATE INDEX songs_collection ON songs(collection);
    CREATE TABLE variants (
        id TEXT PRIMARY KEY NOT NULL,
        song TEXT NOT NULL REFERENCES songs(id),
        name TEXT NOT NULL,
        content TEXT NOT NULL,
        UNIQUE (song, id)
    );
    CREATE VIRTUAL TABLE song_search USING fts5(
        title, lyrics, number, tokenize = 'unicode61 remove_diacritics 2 categories ''L* N* Co M*'''
    );
";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub struct SongLink {
    pub song: Uuid,
    pub variant: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub struct Collection {
    id: String,
    name: String,
    pack: bool,
}

#[derive(Deserialize, Serialize)]
pub struct Song {
    id: String,
    collection: String,
    title: String,
    number: String,
}

#[derive(Deserialize, Serialize)]
pub struct Variant {
    id: Uuid,
    name: String,
    content: Content,
}

#[derive(Serialize)]
pub struct SongDetail {
    song: Song,
    preferred: Option<String>,
    variants: Vec<Variant>,
    pack: Option<String>,
}

pub fn normalized(value: &str) -> String {
    value
        .nfkc()
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn insert_collection(database: &Connection, id: Uuid, name: &str) -> Outcome<()> {
    let name = name.trim();
    if !valid_label(name, 100) {
        return Err("Enter a collection name of up to 100 characters.".into());
    }
    let inserted = database
        .execute(
            "INSERT INTO collections VALUES (?1, ?2, ?3) ON CONFLICT(name_key) DO NOTHING",
            params![id.to_string(), name, normalized(name)],
        )
        .map_err(describe)?;
    if inserted == 0 {
        return Err("A collection already has this name.".into());
    }
    Ok(())
}

pub fn contains_variant(database: &Connection, link: &SongLink) -> Outcome<bool> {
    database
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM variants WHERE song = ?1 AND id = ?2)",
            params![link.song.to_string(), link.variant.to_string()],
            |row| row.get(0),
        )
        .map_err(describe)
}

fn song_row(row: &Row<'_>) -> rusqlite::Result<Song> {
    Ok(Song {
        id: row.get(0)?,
        collection: row.get(1)?,
        title: row.get(2)?,
        number: row.get(3)?,
    })
}

pub(crate) fn search(
    database: &Connection,
    collection: Option<Uuid>,
    query: &str,
) -> Outcome<Vec<Song>> {
    if query.chars().count() > 160 {
        return Err("Enter up to 160 search characters.".into());
    }
    let collection = collection.map(|id| id.to_string());
    let number = normalized(query);
    if number.is_empty() {
        let mut statement = database
            .prepare_cached(
                "SELECT id, collection, title, number FROM songs
             WHERE (?1 IS NULL OR collection = ?1)
               AND collection IN (SELECT id FROM active_song_collections)
             ORDER BY title COLLATE NOCASE, collection, number_key, id LIMIT 101",
            )
            .map_err(describe)?;
        let rows = statement
            .query_map([collection], song_row)
            .map_err(describe)?;
        return rows.collect::<Result<_, _>>().map_err(describe);
    }
    let terms = number
        .split_whitespace()
        .filter(|term| term.chars().any(char::is_alphanumeric))
        .map(|term| format!("\"{}\"*", term.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut statement = database
        .prepare_cached(
            "SELECT id, collection, title, number FROM (
             SELECT id, collection, title, number, number_key, 0 AS tier, 0.0 AS score
             FROM songs WHERE number_key = ?2 AND (?1 IS NULL OR collection = ?1)
               AND collection IN (SELECT id FROM active_song_collections)
             UNION ALL
             SELECT s.id, s.collection, s.title, s.number, s.number_key, 1, rank
             FROM song_search JOIN songs s ON s.rowid = song_search.rowid
             WHERE song_search MATCH ?3 AND rank MATCH 'bm25(12, 1, 4)'
               AND s.number_key <> ?2 AND (?1 IS NULL OR s.collection = ?1)
         ) ORDER BY tier, score, title COLLATE NOCASE, collection, number_key, id LIMIT 101",
        )
        .map_err(describe)?;
    let literal = if terms.is_empty() { None } else { Some(terms) };
    // An empty token stream still permits an exact match on a printed symbol.
    let rows = statement
        .query_map(
            params![collection, number, literal.as_deref().unwrap_or("\"\"")],
            song_row,
        )
        .map_err(describe)?;
    rows.collect::<Result<_, _>>().map_err(describe)
}

fn variant_row(row: &Row<'_>) -> rusqlite::Result<(String, String, String)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

fn variants(database: &Connection, song: &str) -> Outcome<Vec<Variant>> {
    let mut statement = database
        .prepare("SELECT id, name, content FROM variants WHERE song = ?1 ORDER BY rowid")
        .map_err(describe)?;
    let rows = statement.query_map([song], variant_row).map_err(describe)?;
    rows.map(|row| {
        let (id, name, content) = row.map_err(describe)?;
        Ok(Variant {
            id: id.parse().map_err(describe)?,
            name,
            content: serde_json::from_str(&content).map_err(describe)?,
        })
    })
    .collect()
}

pub(crate) fn detail(database: &Connection, id: &str) -> Outcome<SongDetail> {
    let (song, preferred) = database
        .query_row(
            "SELECT id, collection, title, number, preferred FROM songs
             WHERE id = ?1 AND collection IN (SELECT id FROM active_song_collections)",
            [id],
            |row| Ok((song_row(row)?, row.get(4)?)),
        )
        .optional()
        .map_err(describe)?
        .ok_or("The song no longer exists.")?;
    Ok(SongDetail {
        pack: packs::owner(database, &song.collection)?,
        song,
        preferred,
        variants: variants(database, id)?,
    })
}

fn index_song(database: &Connection, id: &str) -> Outcome<()> {
    let (rowid, title, number): (i64, String, String) = database
        .query_row(
            "SELECT rowid, title, number FROM songs WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(describe)?;
    let mut lyrics = String::new();
    for variant in variants(database, id)? {
        if let Content::Slides { slides, .. } = variant.content {
            for slide in slides {
                if let Slide::Text { text } = slide {
                    lyrics.push_str(&text);
                    lyrics.push('\n');
                }
            }
        }
    }
    database
        .execute("DELETE FROM song_search WHERE rowid = ?1", [rowid])
        .map_err(describe)?;
    insert_search(database, rowid, &title, &number, &lyrics)
}

pub fn insert_search(
    database: &Connection,
    rowid: i64,
    title: &str,
    number: &str,
    lyrics: &str,
) -> Outcome<()> {
    database
        .execute(
            "INSERT INTO song_search (rowid, title, lyrics, number) VALUES (?1, ?2, ?3, ?4)",
            params![
                rowid,
                title.nfkc().collect::<String>(),
                lyrics.nfkc().collect::<String>(),
                normalized(number)
            ],
        )
        .map_err(describe)?;
    Ok(())
}

fn write_song(database: &mut Connection, song: Song) -> Outcome<SongDetail> {
    let id = song.id.parse::<Uuid>().map_err(describe)?.to_string();
    let collection = song
        .collection
        .parse::<Uuid>()
        .map_err(describe)?
        .to_string();
    let title = song.title.trim();
    let number = song.number.trim();
    if !valid_label(title, 160) || number.chars().count() > 80 {
        return Err("Enter a title up to 160 characters and a number up to 80 characters.".into());
    }
    let transaction = database.transaction().map_err(describe)?;
    if packs::owner(&transaction, &collection)?.is_some()
        || packs::song_owner(&transaction, &id)?.is_some()
    {
        return Err("Songbook pack songs are read-only.".into());
    }
    transaction.execute(
        "INSERT INTO songs (id, collection, title, number, number_key) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET collection = excluded.collection, title = excluded.title,
         number = excluded.number, number_key = excluded.number_key",
        params![id, collection, title, number, normalized(number)],
    ).map_err(describe)?;
    index_song(&transaction, &id)?;
    let saved = detail(&transaction, &id)?;
    transaction.commit().map_err(describe)?;
    Ok(saved)
}

pub fn variant_item(database: &Connection, link: &SongLink) -> Outcome<Item> {
    let (name, content): (String, String) = database
        .query_row(
            "SELECT v.name, v.content FROM variants v JOIN songs s ON s.id = v.song
             WHERE v.song = ?1 AND v.id = ?2
             AND s.collection IN (SELECT id FROM active_song_collections)",
            params![link.song.to_string(), link.variant.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(describe)?
        .ok_or("The song variant no longer exists.")?;
    Ok(Item {
        id: link.variant,
        title: name,
        content: serde_json::from_str(&content).map_err(describe)?,
        song: None,
    })
}

fn write_variant(store: &Store, song: Uuid, variant: Variant) -> Outcome<SongDetail> {
    let proposed = Item {
        id: variant.id,
        title: variant.name.trim().into(),
        content: variant.content,
        song: None,
    };
    if !proposed.valid() || matches!(proposed.content, Content::Audio { .. }) {
        return Err("Enter a variant name and valid text slides, deck, or MP4.".into());
    }
    let link = SongLink {
        song,
        variant: variant.id,
        pack: None,
    };
    let mut database = store.database.lock().map_err(describe)?;
    let transaction = database.transaction().map_err(describe)?;
    if packs::song_owner(&transaction, &song.to_string())?.is_some() {
        return Err("Songbook pack variants are read-only.".into());
    }
    let existing = if contains_variant(&transaction, &link)? {
        Some(variant_item(&transaction, &link)?)
    } else {
        None
    };
    let old_assets = existing.as_ref().map(Item::assets).unwrap_or_default();
    for asset in proposed.assets() {
        if !old_assets.contains(&asset) {
            store
                .asset(asset)
                .map_err(|_| format!("{} is unavailable.", asset.name))?;
        }
    }
    let song = song.to_string();
    let id = variant.id.to_string();
    let saved = transaction
        .execute(
            "INSERT INTO variants (id, song, name, content) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, content = excluded.content
         WHERE song = excluded.song",
            params![
                id,
                song,
                proposed.title,
                serde_json::to_string(&proposed.content).map_err(describe)?
            ],
        )
        .map_err(describe)?;
    if saved == 0 {
        return Err("That variant belongs to another song.".into());
    }
    transaction
        .execute(
            "UPDATE songs SET preferred = ?2 WHERE id = ?1 AND preferred IS NULL",
            params![song, id],
        )
        .map_err(describe)?;
    index_song(&transaction, &song)?;
    let saved = detail(&transaction, &song)?;
    transaction.commit().map_err(describe)?;
    Ok(saved)
}

fn set_preference(database: &mut Connection, link: &SongLink) -> Outcome<SongDetail> {
    let transaction = database.transaction().map_err(describe)?;
    if !contains_variant(&transaction, link)? {
        return Err("The variant does not belong to this song.".into());
    }
    let id = link.song.to_string();
    transaction
        .execute(
            "UPDATE songs SET preferred = ?2 WHERE id = ?1",
            params![id, link.variant.to_string()],
        )
        .map_err(describe)?;
    let saved = detail(&transaction, &id)?;
    transaction.commit().map_err(describe)?;
    Ok(saved)
}

#[tauri::command]
pub async fn song_collections(
    window: WebviewWindow,
    store: State<'_, Store>,
) -> Outcome<Vec<Collection>> {
    operator(&window)?;
    let database = store.database.lock().map_err(describe)?;
    let mut statement = database
        .prepare(
            "SELECT c.id, c.name, p.id IS NOT NULL FROM active_song_collections c
                  LEFT JOIN song_packs p ON p.collection = c.id
                  ORDER BY CASE WHEN p.id IS NULL THEN c.name_key ELSE lower(c.name) END, c.id",
        )
        .map_err(describe)?;
    let rows = statement
        .query_map([], |row| {
            Ok(Collection {
                id: row.get(0)?,
                name: row.get(1)?,
                pack: row.get(2)?,
            })
        })
        .map_err(describe)?;
    rows.collect::<Result<_, _>>().map_err(describe)
}

#[tauri::command]
pub async fn create_song_collection(
    window: WebviewWindow,
    store: State<'_, Store>,
    name: String,
) -> Outcome<Collection> {
    operator(&window)?;
    let _write = store.allow_write()?;
    let id = Uuid::new_v4();
    let database = store.database.lock().map_err(describe)?;
    insert_collection(&database, id, &name)?;
    Ok(Collection {
        id: id.to_string(),
        name: name.trim().into(),
        pack: false,
    })
}

#[tauri::command]
pub async fn search_songs(
    window: WebviewWindow,
    store: State<'_, Store>,
    collection: Option<Uuid>,
    query: String,
) -> Outcome<Vec<Song>> {
    operator(&window)?;
    let database = store.database.lock().map_err(describe)?;
    search(&database, collection, &query)
}

#[tauri::command]
pub async fn song_detail(
    window: WebviewWindow,
    store: State<'_, Store>,
    id: Uuid,
) -> Outcome<SongDetail> {
    operator(&window)?;
    let database = store.database.lock().map_err(describe)?;
    detail(&database, &id.to_string())
}

#[tauri::command]
pub async fn save_song(
    window: WebviewWindow,
    store: State<'_, Store>,
    song: Song,
) -> Outcome<SongDetail> {
    operator(&window)?;
    let _write = store.allow_write()?;
    let mut database = store.database.lock().map_err(describe)?;
    write_song(&mut database, song)
}

#[tauri::command]
pub async fn save_song_variant(
    window: WebviewWindow,
    store: State<'_, Store>,
    song: Uuid,
    variant: Variant,
) -> Outcome<SongDetail> {
    operator(&window)?;
    let _write = store.allow_write()?;
    write_variant(&store, song, variant)
}

#[tauri::command]
pub async fn prefer_song_variant(
    window: WebviewWindow,
    store: State<'_, Store>,
    link: SongLink,
) -> Outcome<SongDetail> {
    operator(&window)?;
    let _write = store.allow_write()?;
    let mut database = store.database.lock().map_err(describe)?;
    set_preference(&mut database, &link)
}

#[tauri::command]
pub async fn check_song_variant(
    window: WebviewWindow,
    store: State<'_, Store>,
    link: SongLink,
) -> Outcome<Vec<Missing>> {
    operator(&window)?;
    let item = {
        let database = store.database.lock().map_err(describe)?;
        variant_item(&database, &link)?
    };
    let root = store.root.clone();
    tauri::async_runtime::spawn_blocking(move || preflight_items(&root, &[item]))
        .await
        .map_err(describe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Asset, Kind};
    use std::fs;

    fn song(store: &Store, book: Uuid, title: &str, number: &str) -> Uuid {
        let id = Uuid::new_v4();
        write_song(
            &mut store.database.lock().unwrap(),
            Song {
                id: id.to_string(),
                collection: book.to_string(),
                title: title.into(),
                number: number.into(),
            },
        )
        .unwrap();
        id
    }

    fn collections(store: &Store) -> [Uuid; 2] {
        let database = store.database.lock().unwrap();
        let books = [Uuid::new_v4(), Uuid::new_v4()];
        insert_collection(&database, books[0], "Evening & Dawn").unwrap();
        insert_collection(&database, books[1], "Songs for Home").unwrap();
        books
    }

    #[test]
    fn literal_search_ranks_exact_numbers_and_indexes_unicode_lyrics_transactionally() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().to_path_buf()).unwrap();
        let [first, second] = collections(&store);
        let original = song(&store, first, "Café d’espérance", "007-A");
        let other = song(&store, second, "Quiet morning", "００７－Ａ");
        song(&store, first, "007-A processional", "8");
        song(&store, first, "Print mark", "§");
        let variant = Uuid::new_v4();
        let save_lyric = |text: &str| {
            write_variant(
                &store,
                original,
                Variant {
                    id: variant,
                    name: "Verses".into(),
                    content: Content::Slides {
                        slides: vec![Slide::Text { text: text.into() }],
                        audio: None,
                        presentation: None,
                    },
                },
            )
            .unwrap()
        };
        assert_eq!(
            save_lyric("Di tepi sa\u{301}wah 天光").preferred,
            Some(variant.to_string())
        );
        {
            let database = store.database.lock().unwrap();
            let exact = search(&database, Some(first), "００７－Ａ").unwrap();
            assert_eq!(exact[0].id, original.to_string());
            assert_eq!(exact[0].number, "007-A");
            assert_eq!(exact.len(), 2);
            let all = search(&database, None, "007-A").unwrap();
            assert_eq!(all.len(), 3);
            assert!(all[..2]
                .iter()
                .any(|found| found.id == other.to_string() && found.number == "００７－Ａ"));
            for query in ["cafe\u{301} d'esp", "Café &", "sáw", "天"] {
                assert_eq!(
                    search(&database, None, query).unwrap()[0].id,
                    original.to_string(),
                    "{query}"
                );
            }
            assert_eq!(search(&database, None, "§").unwrap().len(), 1);
            assert!(search(&database, None, "\"***").unwrap().is_empty());
            assert!(search(&database, None, "NEAR(AND OR)").unwrap().is_empty());
        }
        save_lyric("A light across the valley");
        let database = store.database.lock().unwrap();
        assert!(search(&database, None, "sawah").unwrap().is_empty());
        assert_eq!(
            search(&database, None, "valley").unwrap()[0].id,
            original.to_string()
        );
    }

    #[test]
    fn missing_media_keeps_its_song_and_can_be_relinked_without_changing_preference() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().to_path_buf()).unwrap();
        let [first, second] = collections(&store);
        let id = song(&store, first, "Light on water", "12");
        let other = song(&store, second, "Another light", "12");
        let managed_video = || {
            let video = Asset {
                id: Uuid::new_v4(),
                group: Uuid::new_v4(),
                name: "invented.mp4".into(),
                kind: Kind::Mp4,
                size: 12,
            };
            let folder = store.root.join("media").join(video.group.to_string());
            fs::create_dir(&folder).unwrap();
            let path = folder.join(format!("{}.mp4", video.id));
            fs::write(&path, b"\0\0\0\x0cftypisom").unwrap();
            (video, path)
        };
        let make_video = |id, video| Variant {
            id,
            name: "Clip".into(),
            content: Content::Video { video },
        };
        let (video, path) = managed_video();
        let clip = Uuid::new_v4();
        write_variant(&store, id, make_video(clip, video)).unwrap();
        let text = Uuid::new_v4();
        write_variant(
            &store,
            id,
            Variant {
                id: text,
                name: "Lyrics".into(),
                content: Content::Slides {
                    slides: vec![Slide::Text {
                        text: "The morning comes".into(),
                    }],
                    audio: None,
                    presentation: None,
                },
            },
        )
        .unwrap();
        fs::remove_file(path).unwrap();
        let link = SongLink {
            song: id,
            variant: clip,
            pack: None,
        };
        {
            let mut database = store.database.lock().unwrap();
            assert_eq!(
                preflight_items(&store.root, &[variant_item(&database, &link).unwrap()]).len(),
                1
            );
            assert_eq!(
                search(&database, Some(first), "light").unwrap()[0].id,
                id.to_string()
            );
            assert!(set_preference(
                &mut database,
                &SongLink {
                    song: other,
                    variant: clip,
                    pack: None,
                }
            )
            .is_err());
            set_preference(
                &mut database,
                &SongLink {
                    song: id,
                    variant: text,
                    pack: None,
                },
            )
            .unwrap();
        }
        let (video, _) = managed_video();
        assert!(write_variant(&store, other, make_video(clip, video.clone())).is_err());
        let saved = write_variant(&store, id, make_video(clip, video)).unwrap();
        assert_eq!(saved.preferred, Some(text.to_string()));
        let database = store.database.lock().unwrap();
        assert!(
            preflight_items(&store.root, &[variant_item(&database, &link).unwrap()]).is_empty()
        );
    }
}
