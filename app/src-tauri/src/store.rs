use crate::{catalog, describe, operator, packs, presentation, Outcome};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{ipc::Request, State, WebviewWindow};
use uuid::Uuid;

pub(crate) const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_IMPORT: u64 = 512 * 1024 * 1024;
const MAX_CHUNK: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Png,
    Webp,
    Jpeg,
    Mp3,
    Mp4,
}

impl Kind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Webp => "webp",
            Self::Jpeg => "jpeg",
            Self::Mp3 => "mp3",
            Self::Mp4 => "mp4",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Webp => "image/webp",
            Self::Jpeg => "image/jpeg",
            Self::Mp3 => "audio/mpeg",
            Self::Mp4 => "video/mp4",
        }
    }

    pub fn from_extension(value: &str) -> Option<Self> {
        [Self::Png, Self::Webp, Self::Jpeg, Self::Mp3, Self::Mp4]
            .into_iter()
            .find(|kind| kind.extension() == value)
    }

    fn matches_header(self, bytes: &[u8]) -> bool {
        match self {
            Self::Png => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            Self::Webp => bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP",
            Self::Jpeg => bytes.starts_with(b"\xff\xd8\xff"),
            Self::Mp3 => bytes.starts_with(b"ID3") || (bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0),
            Self::Mp4 => &bytes[4..8] == b"ftyp",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct Asset {
    pub group: Uuid,
    pub id: Uuid,
    pub kind: Kind,
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Slide {
    Text {
        text: String,
    },
    Image {
        asset: Asset,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thumbnail: Option<Asset>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Content {
    Slides {
        slides: Vec<Slide>,
        audio: Option<Asset>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        presentation: Option<presentation::Reference>,
    },
    Video {
        video: Asset,
    },
    Audio {
        audio: Asset,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Item {
    pub id: Uuid,
    pub title: String,
    pub content: Content,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub song: Option<catalog::SongLink>,
}

impl Item {
    pub fn presentation(&self) -> Option<&presentation::Reference> {
        match &self.content {
            Content::Slides { presentation, .. } => presentation.as_ref(),
            _ => None,
        }
    }

    pub fn assets(&self) -> Vec<&Asset> {
        match &self.content {
            Content::Slides { slides, audio, .. } => slides
                .iter()
                .filter_map(|slide| match slide {
                    Slide::Image { asset, .. } => Some(asset),
                    Slide::Text { .. } => None,
                })
                .chain(audio)
                .collect(),
            Content::Video { video } => vec![video],
            Content::Audio { audio } => vec![audio],
        }
    }

    pub fn valid(&self) -> bool {
        let content_valid = match &self.content {
            Content::Slides {
                slides,
                audio,
                presentation,
            } => {
                (1..=100).contains(&slides.len())
                    && slides.iter().all(|slide| match slide {
                        Slide::Text { text } => {
                            presentation.is_none()
                                && !text.trim().is_empty()
                                && text.chars().count() <= 360
                        }
                        Slide::Image { asset, thumbnail } => {
                            matches!(asset.kind, Kind::Png | Kind::Jpeg)
                                && presentation.as_ref().is_none_or(|source| {
                                    source.id == asset.group
                                        && asset.kind == Kind::Png
                                        && thumbnail.is_some()
                                })
                                && thumbnail.as_ref().is_none_or(|thumb| {
                                    thumb.kind == Kind::Webp
                                        && thumb.group == asset.group
                                        && (12..=1024 * 1024).contains(&thumb.size)
                                })
                        }
                    })
                    && audio.as_ref().is_none_or(|asset| asset.kind == Kind::Mp3)
            }
            Content::Video { video } => video.kind == Kind::Mp4,
            Content::Audio { audio } => audio.kind == Kind::Mp3,
        };
        valid_label(&self.title, 160)
            && content_valid
            && self
                .assets()
                .into_iter()
                .all(|asset| valid_label(&asset.name, 300) && (12..=MAX_FILE).contains(&asset.size))
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Playlist {
    id: Uuid,
    title: String,
    pub items: Vec<Item>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Library {
    schema: u32,
    pub revision: u64,
    playlists: Vec<Playlist>,
    selected: Uuid,
}

pub fn valid_label(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.chars().count() <= max
}

impl Library {
    fn empty() -> Self {
        let id = Uuid::new_v4();
        Self {
            schema: 1,
            revision: 0,
            playlists: vec![Playlist {
                id,
                title: "Sabbath Service".into(),
                items: vec![],
            }],
            selected: id,
        }
    }

    fn validate(&self) -> Outcome<()> {
        let mut playlist_ids = HashSet::new();
        let mut item_ids = HashSet::new();
        if self.schema != 1
            || self.playlists.len() > 100
            || !self
                .playlists
                .iter()
                .any(|playlist| playlist.id == self.selected)
            || !self.playlists.iter().all(|playlist| {
                playlist_ids.insert(playlist.id)
                    && valid_label(&playlist.title, 160)
                    && playlist.items.len() <= 500
                    && playlist
                        .items
                        .iter()
                        .all(|item| item_ids.insert(item.id) && item.valid())
            })
        {
            return Err("Invalid service data or service size limit exceeded.".into());
        }
        Ok(())
    }

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.playlists.iter().flat_map(|playlist| &playlist.items)
    }

    pub fn pack_impact(&self, id: &str) -> Vec<packs::Impact> {
        self.playlists
            .iter()
            .filter_map(|service| {
                let items: Vec<_> = service
                    .items
                    .iter()
                    .filter(|item| {
                        item.song.as_ref().and_then(|link| link.pack.as_deref()) == Some(id)
                    })
                    .map(|item| item.title.clone())
                    .collect();
                (!items.is_empty()).then(|| packs::Impact {
                    service: service.id,
                    title: service.title.clone(),
                    items,
                })
            })
            .collect()
    }

    pub fn item(&self, id: Uuid) -> Outcome<Item> {
        self.items()
            .find(|item| item.id == id)
            .cloned()
            .ok_or_else(|| "The playlist item no longer exists.".into())
    }
}

pub struct Store {
    pub root: PathBuf,
    pub library: Mutex<Library>,
    pub database: Mutex<Connection>,
    upload: Mutex<Option<Upload>>,
    profile_lock: File,
    writes: tokio::sync::RwLock<()>,
}

impl Store {
    pub fn open(root: PathBuf) -> Outcome<Self> {
        fs::create_dir_all(&root).map_err(describe)?;
        let root = root.canonicalize().map_err(describe)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("profile.lock"))
            .map_err(describe)?;
        lock.try_lock().map_err(|error| format!("Could not lock the Pelita profile. Close the other instance or check the data directory. {error}"))?;
        let (database, library) = open_database(&root)?;
        packs::cleanup(&root, &database, &library)?;
        let staging = root.join("staging");
        // A cancelled Office call may still hold an old staged copy open on Windows.
        if staging.exists() {
            let _ = fs::remove_dir_all(&staging);
        }
        fs::create_dir_all(&staging).map_err(describe)?;
        fs::create_dir_all(root.join("media")).map_err(describe)?;
        fs::create_dir_all(root.join("presentations")).map_err(describe)?;
        Ok(Self {
            root,
            library: Mutex::new(library),
            database: Mutex::new(database),
            upload: Mutex::new(None),
            profile_lock: lock,
            writes: Default::default(),
        })
    }

    pub fn allow_write(&self) -> Outcome<tokio::sync::RwLockReadGuard<'_, ()>> {
        self.writes
            .try_read()
            .map_err(|_| "Pelita is installing an update.".into())
    }

    pub fn lock_for_update(&self) -> Outcome<tokio::sync::RwLockWriteGuard<'_, ()>> {
        let guard = self
            .writes
            .try_write()
            .map_err(|_| "Finish saving or importing your work before installing the update.")?;
        if self.upload.lock().map_err(describe)?.is_some() {
            return Err("Finish or cancel the media import before installing the update.".into());
        }
        Ok(guard)
    }

    pub fn unlock_for_restart(&self) -> Outcome<()> {
        self.profile_lock.unlock().map_err(describe)
    }

    pub fn installing_update(&self) -> bool {
        self.writes.try_read().is_err()
    }

    pub(crate) fn save(&self, mut next: Library) -> Outcome<Library> {
        next.validate()?;
        let mut current = self.library.lock().map_err(describe)?;
        if next.revision != current.revision {
            return Err("Service data changed. Reopen the service and try again.".into());
        }
        let existing: HashSet<_> = current.items().flat_map(Item::assets).collect();
        let existing_links: HashSet<_> = current
            .items()
            .filter_map(|item| item.song.as_ref())
            .collect();
        let mut links = HashSet::new();
        for item in next.items() {
            links.extend(item.song.as_ref());
            for asset in item.assets() {
                if !existing.contains(asset) {
                    self.asset(asset)
                        .map_err(|_| format!("{} is unavailable.", asset.name))?;
                }
            }
        }
        let database = self.database.lock().map_err(describe)?;
        for link in links {
            if !existing_links.contains(link)
                && (!catalog::contains_variant(&database, link)?
                    || packs::song_owner(&database, &link.song.to_string())? != link.pack
                    || packs::link_problem(&database, link)?.is_some())
            {
                return Err(
                    "The song variant is unavailable. Choose another variant or restore its pack."
                        .into(),
                );
            }
        }
        next.revision += 1;
        database
            .execute(
                "UPDATE service_store SET document = ?1 WHERE id = 1",
                [serde_json::to_string(&next).map_err(describe)?],
            )
            .map_err(describe)?;
        *current = next.clone();
        Ok(next)
    }

    pub fn asset(&self, asset: &Asset) -> Outcome<PathBuf> {
        checked_asset(&self.root, asset)
    }
}

fn backup_phase_two(root: &Path, database: &Connection) -> Outcome<()> {
    let backup = root.join("library.phase-2.sqlite3");
    if !backup.exists() {
        let stage = tempfile::tempdir_in(root).map_err(describe)?;
        let file = stage.path().join("library.sqlite3");
        database
            .execute(
                "VACUUM INTO ?1",
                [file.to_str().ok_or("Invalid backup path.")?],
            )
            .map_err(describe)?;
        // Flushing a file on Windows requires write access.
        File::options()
            .write(true)
            .open(&file)
            .and_then(|file| file.sync_all())
            .map_err(describe)?;
        fs::rename(file, backup).map_err(describe)?;
        #[cfg(unix)]
        File::open(root)
            .and_then(|directory| directory.sync_all())
            .map_err(describe)?;
    }
    Ok(())
}

fn open_database(root: &Path) -> Outcome<(Connection, Library)> {
    let mut database = Connection::open(root.join("library.sqlite3")).map_err(describe)?;
    database
        .execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL;")
        .map_err(describe)?;
    let version: u32 = database
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(describe)?;
    if version == 0 {
        let library: Library = match fs::read(root.join("services.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(describe)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Library::empty(),
            Err(error) => return Err(describe(error)),
        };
        library.validate()?;
        let transaction = database.transaction().map_err(describe)?;
        transaction
            .execute_batch(catalog::SCHEMA)
            .map_err(describe)?;
        transaction
            .execute(
                "INSERT INTO service_store (id, document) VALUES (1, ?1)",
                [serde_json::to_string(&library).map_err(describe)?],
            )
            .map_err(describe)?;
        catalog::insert_collection(&transaction, Uuid::new_v4(), "My songs")?;
        transaction.execute_batch(packs::SCHEMA).map_err(describe)?;
        transaction
            .pragma_update(None, "user_version", 2)
            .map_err(describe)?;
        transaction.commit().map_err(describe)?;
    } else if version > 2 {
        return Err("This library database requires a different version of Pelita.".into());
    }
    let document: String = database
        .query_row(
            "SELECT document FROM service_store WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .map_err(describe)?;
    let library: Library = serde_json::from_str(&document).map_err(describe)?;
    library.validate()?;
    if version == 1 {
        backup_phase_two(root, &database)?;
        let transaction = database.transaction().map_err(describe)?;
        transaction.execute_batch(packs::SCHEMA).map_err(describe)?;
        transaction
            .pragma_update(None, "user_version", 2)
            .map_err(describe)?;
        transaction.commit().map_err(describe)?;
    }
    Ok((database, library))
}

fn checked_asset(root: &Path, asset: &Asset) -> Outcome<PathBuf> {
    let path = media_path(root, asset.group, asset.id, asset.kind)?;
    use std::io::Read;
    let mut file = File::open(&path).map_err(describe)?;
    let mut header = [0; 12];
    if file.metadata().map_err(describe)?.len() != asset.size
        || file.read_exact(&mut header).is_err()
        || !asset.kind.matches_header(&header)
    {
        return Err(format!(
            "{} has changed. Relink or regenerate this asset.",
            asset.name
        ));
    }
    Ok(path)
}

pub fn media_path(root: &Path, group: Uuid, id: Uuid, kind: Kind) -> Outcome<PathBuf> {
    let media = root
        .join("media")
        .join(group.to_string())
        .join(filename(id, kind));
    let pack = root
        .join("pack-media")
        .join(group.to_string())
        .join(filename(id, kind));
    [
        Some(media),
        presentation::asset_path(root, group, id, kind),
        Some(pack),
    ]
    .into_iter()
    .flatten()
    .find(|path| {
        path.canonicalize()
            .is_ok_and(|canonical| canonical == *path && canonical.is_file())
    })
    .ok_or_else(|| "Media file unavailable.".into())
}

pub(crate) fn filename(id: Uuid, kind: Kind) -> String {
    format!("{id}.{}", kind.extension())
}

#[tauri::command]
pub fn library(window: WebviewWindow, store: State<'_, Store>) -> Outcome<Library> {
    operator(&window)?;
    Ok(store.library.lock().map_err(describe)?.clone())
}

#[tauri::command]
pub async fn save_library(
    window: WebviewWindow,
    store: State<'_, Store>,
    next: Library,
) -> Outcome<Library> {
    operator(&window)?;
    let _write = store.allow_write()?;
    store.save(next)
}

#[derive(Serialize)]
pub struct Missing {
    item: Uuid,
    asset: Asset,
}

#[derive(Serialize)]
pub struct Preflight {
    missing: Vec<Missing>,
    packs: Vec<packs::PackIssue>,
}

#[tauri::command]
pub async fn preflight(
    window: WebviewWindow,
    store: State<'_, Store>,
    playlist: Uuid,
) -> Outcome<Preflight> {
    operator(&window)?;
    let playlist = store
        .library
        .lock()
        .map_err(describe)?
        .playlists
        .iter()
        .find(|candidate| candidate.id == playlist)
        .cloned()
        .ok_or("Service no longer exists.")?;
    let packs = packs::issues(&*store.database.lock().map_err(describe)?, &playlist.items)?;
    let root = store.root.clone();
    let missing =
        tauri::async_runtime::spawn_blocking(move || preflight_items(&root, &playlist.items))
            .await
            .map_err(describe)?;
    Ok(Preflight { missing, packs })
}

pub fn preflight_items(root: &Path, items: &[Item]) -> Vec<Missing> {
    let mut damage = HashMap::new();
    let mut missing = Vec::new();
    for item in items {
        let damaged = item.presentation().map(|reference| {
            damage
                .entry(reference.id)
                .or_insert_with(|| presentation::damaged_slides(root, reference))
        });
        for asset in item.assets() {
            if damaged
                .as_ref()
                .is_some_and(|slides| slides.contains(&asset.id))
                || checked_asset(root, asset).is_err()
            {
                missing.push(Missing {
                    item: item.id,
                    asset: asset.clone(),
                });
            }
        }
    }
    missing
}

#[derive(Deserialize)]
pub struct Source {
    kind: Kind,
    name: String,
    size: u64,
}

struct Upload {
    group: Uuid,
    files: Vec<Asset>,
    index: usize,
    written: u64,
}

#[derive(Serialize)]
pub struct UploadPlan {
    group: Uuid,
    files: Vec<Asset>,
}

#[tauri::command]
pub async fn begin_import(
    window: WebviewWindow,
    store: State<'_, Store>,
    sources: Vec<Source>,
) -> Outcome<UploadPlan> {
    operator(&window)?;
    let _write = store.allow_write()?;
    if !(1..=100).contains(&sources.len())
        || sources.iter().any(|source| {
            source.kind == Kind::Webp
                || !(12..=MAX_FILE).contains(&source.size)
                || !valid_label(&source.name, 300)
        })
        || sources.iter().map(|source| source.size).sum::<u64>() > MAX_IMPORT
    {
        return Err("Import exceeds the supported file count or size.".into());
    }
    let mut upload = store.upload.lock().map_err(describe)?;
    if upload.is_some() {
        return Err("Another import is in progress.".into());
    }
    let group = Uuid::new_v4();
    let files: Vec<_> = sources
        .into_iter()
        .map(|source| Asset {
            group,
            id: Uuid::new_v4(),
            kind: source.kind,
            name: source.name,
            size: source.size,
        })
        .collect();
    fs::create_dir(store.root.join("staging").join(group.to_string())).map_err(describe)?;
    *upload = Some(Upload {
        group,
        files: files.clone(),
        index: 0,
        written: 0,
    });
    Ok(UploadPlan { group, files })
}

#[tauri::command]
pub async fn write_import(
    window: WebviewWindow,
    store: State<'_, Store>,
    request: Request<'_>,
) -> Outcome<()> {
    operator(&window)?;
    let _write = store.allow_write()?;
    let group = request
        .headers()
        .get("pelita-import")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or("Invalid import group.")?;
    let fallback;
    let bytes = match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => bytes.as_slice(),
        tauri::ipc::InvokeBody::Json(value) => {
            let values = value
                .as_array()
                .filter(|values| values.len() <= MAX_CHUNK)
                .ok_or("Expected binary import data.")?;
            fallback = values
                .iter()
                .map(|value| {
                    value
                        .as_u64()
                        .and_then(|number| u8::try_from(number).ok())
                        .ok_or("Invalid import byte.")
                })
                .collect::<Result<Vec<_>, _>>()?;
            &fallback
        }
    };
    let mut pending = store.upload.lock().map_err(describe)?;
    let upload = pending
        .as_mut()
        .filter(|upload| upload.group == group)
        .ok_or("Import expired.")?;
    let file = upload
        .files
        .get(upload.index)
        .ok_or("Import is already complete.")?;
    if bytes.is_empty()
        || bytes.len() > MAX_CHUNK
        || upload.written + bytes.len() as u64 > file.size
    {
        return Err("Invalid import chunk size.".into());
    }
    let path = store
        .root
        .join("staging")
        .join(group.to_string())
        .join(filename(file.id, file.kind));
    let mut output = if upload.written == 0 {
        if bytes.len() < 12 || !file.kind.matches_header(bytes) {
            return Err(format!(
                "{} is not a valid {} file.",
                file.name,
                file.kind.extension()
            ));
        }
        File::create_new(path).map_err(describe)?
    } else {
        OpenOptions::new()
            .append(true)
            .open(path)
            .map_err(describe)?
    };
    output.write_all(bytes).map_err(describe)?;
    upload.written += bytes.len() as u64;
    if upload.written == file.size {
        output.sync_all().map_err(describe)?;
        upload.index += 1;
        upload.written = 0;
    }
    Ok(())
}

#[tauri::command]
pub async fn finish_import(
    window: WebviewWindow,
    store: State<'_, Store>,
    group: Uuid,
    commit: bool,
) -> Outcome<()> {
    operator(&window)?;
    let _write = store.allow_write()?;
    let mut pending = store.upload.lock().map_err(describe)?;
    let upload = pending
        .as_ref()
        .filter(|upload| upload.group == group)
        .ok_or("Import expired.")?;
    let stage = store.root.join("staging").join(group.to_string());
    if commit {
        if upload.index != upload.files.len() {
            return Err("Import is incomplete.".into());
        }
        let media = store.root.join("media");
        #[cfg(unix)]
        File::open(&stage)
            .and_then(|directory| directory.sync_all())
            .map_err(describe)?;
        fs::rename(&stage, media.join(group.to_string())).map_err(describe)?;
        #[cfg(unix)]
        if let Ok(directory) = File::open(media) {
            let _ = directory.sync_all();
        }
    } else {
        fs::remove_dir_all(stage).map_err(describe)?;
    }
    *pending = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_guard_excludes_writes_and_pending_media_imports() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path().to_path_buf()).unwrap();
        let writing = store.allow_write().unwrap();
        assert!(store.lock_for_update().is_err());
        drop(writing);

        *store.upload.lock().unwrap() = Some(Upload {
            group: Uuid::new_v4(),
            files: vec![],
            index: 0,
            written: 0,
        });
        assert!(store.lock_for_update().is_err());
        *store.upload.lock().unwrap() = None;

        let installing = store.lock_for_update().unwrap();
        assert!(store.allow_write().is_err());
        assert!(store.lock_for_update().is_err());
        drop(installing);
        assert!(store.allow_write().is_ok());
    }

    #[test]
    fn saved_service_reopens_and_stale_or_invalid_writes_preserve_it() {
        let path = std::env::temp_dir().join(format!("pelita-store-test-{}", Uuid::new_v4()));
        let store = Store::open(path.clone()).unwrap();
        assert!(Store::open(path.clone()).is_err());

        let initial = store.library.lock().unwrap().clone();
        let mut draft = initial.clone();
        let id = Uuid::new_v4();
        draft.playlists[0].items.push(Item {
            song: None,
            id,
            title: "Opening hymn".into(),
            content: Content::Slides {
                slides: vec![Slide::Text {
                    text: "Selamat Sabat".into(),
                }],
                audio: None,
                presentation: None,
            },
        });
        let saved = store.save(draft).unwrap();
        assert_eq!(saved.revision, 1);
        assert!(store.save(initial).is_err());

        let mut invalid = saved.clone();
        let duplicate = invalid.playlists[0].items[0].clone();
        invalid.playlists[0].items.push(duplicate);
        assert!(store.save(invalid).is_err());
        drop(store);

        let reopened = Store::open(path.clone()).unwrap();
        let current = reopened.library.lock().unwrap();
        assert_eq!(current.revision, 1);
        assert_eq!(current.item(id).unwrap().title, "Opening hymn");
        assert_eq!(current.playlists[0].items.len(), 1);
        drop(current);
        drop(reopened);
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn legacy_service_migration_retries_and_keeps_its_source_and_settings() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let legacy = root.join("services.json");
        fs::write(&legacy, "incomplete").unwrap();
        assert!(Store::open(root.to_owned()).is_err());
        let playlist = Uuid::new_v4();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let media = Uuid::new_v4();
        let group = Uuid::new_v4();
        let document = serde_json::json!({
            "schema": 1, "revision": 17, "selected": playlist,
            "playlists": [
                { "id": Uuid::new_v4(), "title": "Earlier service", "items": [] },
                { "id": playlist, "title": "Morning service", "items": [
                    { "id": first, "title": "Welcome", "content": {
                        "kind": "slides", "slides": [{ "kind": "text", "text": "Welcome friends" }], "audio": null
                    }},
                    { "id": second, "title": "Morning song", "content": { "kind": "audio", "audio": {
                        "id": media, "group": group, "kind": "mp3", "name": "invented.mp3", "size": 12
                    }}}
                ]}
            ]
        });
        let original = serde_json::to_vec_pretty(&document).unwrap();
        fs::write(&legacy, &original).unwrap();
        let display = root.join("preferred-display.json");
        let converter = root.join("presentation-settings.json");
        fs::write(&display, br#"{"name":"Audience"}"#).unwrap();
        fs::write(&converter, br#"{"provider":"libreoffice"}"#).unwrap();

        let store = Store::open(root.to_owned()).unwrap();
        let library = store.library.lock().unwrap().clone();
        assert_eq!(serde_json::to_value(&library).unwrap(), document);
        let saved = store.save(library).unwrap();
        assert_eq!(saved.revision, 18);
        drop(store);

        let reopened = Store::open(root.to_owned()).unwrap();
        let saved = reopened.library.lock().unwrap();
        assert_eq!(saved.revision, 18);
        assert_eq!(saved.playlists[1].items[0].id, first);
        assert_eq!(saved.playlists[1].items[1].assets()[0].id, media);
        assert_eq!(fs::read(legacy).unwrap(), original);
        assert_eq!(fs::read(&display).unwrap(), br#"{"name":"Audience"}"#);
        assert_eq!(
            fs::read(&converter).unwrap(),
            br#"{"provider":"libreoffice"}"#
        );
    }

    #[test]
    fn phase_two_upgrade_rolls_back_on_failure_and_keeps_catalog_services_and_backup() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let path = root.join("library.sqlite3");
        let database = Connection::open(&path).unwrap();
        database.execute_batch(catalog::SCHEMA).unwrap();
        database.pragma_update(None, "user_version", 1).unwrap();
        let book = Uuid::new_v4();
        let song = Uuid::new_v4();
        let variant = Uuid::new_v4();
        let asset = Asset {
            group: Uuid::new_v4(),
            id: Uuid::new_v4(),
            size: 12,
            kind: Kind::Mp3,
            name: "Invented accompaniment".into(),
        };
        let directory = root.join("media").join(asset.group.to_string());
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join(filename(asset.id, asset.kind)),
            b"ID3\x00\x00\x00\x00\x00\x00\x00\x00\x00",
        )
        .unwrap();
        let content = Content::Slides {
            slides: vec![Slide::Text {
                text: "An invented refrain".into(),
            }],
            audio: Some(asset.clone()),
            presentation: None,
        };
        catalog::insert_collection(&database, book, "Manual book").unwrap();
        database
            .execute(
                "INSERT INTO songs VALUES (1, ?1, ?2, 'Manual choir', '009', '009', NULL)",
                rusqlite::params![song.to_string(), book.to_string()],
            )
            .unwrap();
        database
            .execute(
                "INSERT INTO variants VALUES (?1, ?2, 'Refrain', ?3)",
                rusqlite::params![
                    variant.to_string(),
                    song.to_string(),
                    serde_json::to_string(&content).unwrap()
                ],
            )
            .unwrap();
        database
            .execute(
                "UPDATE songs SET preferred = ?1 WHERE rowid = 1",
                [variant.to_string()],
            )
            .unwrap();
        catalog::insert_search(&database, 1, "Manual choir", "009", "An invented refrain").unwrap();
        let id = Uuid::new_v4();
        let mut library = Library::empty();
        library.revision = 14;
        library.playlists[0].items.push(Item {
            id,
            title: "Existing welcome song".into(),
            content,
            song: Some(catalog::SongLink {
                song,
                variant,
                pack: None,
            }),
        });
        let document = serde_json::to_string(&library).unwrap();
        database
            .execute("INSERT INTO service_store VALUES (1, ?1)", [&document])
            .unwrap();
        database
            .execute("CREATE TABLE pack_digests (conflict)", [])
            .unwrap();
        let settings = root.join("presentation-settings.json");
        fs::write(&settings, br#"{"provider":"libreoffice"}"#).unwrap();
        drop(database);

        let error = Store::open(root.to_owned())
            .err()
            .expect("the conflicting table should block the upgrade");
        assert!(
            error.contains("table pack_digests already exists"),
            "{error}"
        );
        let database = Connection::open(&path).unwrap();
        assert_eq!(
            database
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            database
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_schema WHERE name = 'song_packs'",
                    [],
                    |row| row.get::<_, u32>(0)
                )
                .unwrap(),
            0
        );
        database.execute("DROP TABLE pack_digests", []).unwrap();
        drop(database);
        fs::remove_file(root.join("library.phase-2.sqlite3")).unwrap();
        let store = Store::open(root.to_owned()).unwrap();
        let backup = Connection::open(root.join("library.phase-2.sqlite3")).unwrap();
        assert_eq!(
            backup
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            backup
                .query_row("SELECT document FROM service_store", [], |row| row
                    .get::<_, String>(0))
                .unwrap(),
            document
        );
        assert_eq!(
            serde_json::to_string(&*store.library.lock().unwrap()).unwrap(),
            document
        );
        let database = store.database.lock().unwrap();
        assert_eq!(
            database
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            2
        );
        let results = catalog::search(&database, Some(book), "invented").unwrap();
        assert_eq!(results.len(), 1);
        let detail =
            serde_json::to_value(catalog::detail(&database, &song.to_string()).unwrap()).unwrap();
        assert_eq!(detail["preferred"], variant.to_string());
        assert_eq!(detail["variants"][0]["name"], "Refrain");
        assert!(store.asset(&asset).is_ok());
        assert_eq!(
            fs::read(settings).unwrap(),
            br#"{"provider":"libreoffice"}"#
        );
    }

    #[test]
    fn a_missing_asset_blocks_new_references_and_remains_repairable() {
        let path = std::env::temp_dir().join(format!("pelita-assets-test-{}", Uuid::new_v4()));
        let store = Store::open(path.clone()).unwrap();
        let mut draft = store.library.lock().unwrap().clone();
        let asset = Asset {
            group: Uuid::new_v4(),
            id: Uuid::new_v4(),
            kind: Kind::Mp3,
            name: "accompaniment.mp3".into(),
            size: 12,
        };
        draft.playlists[0].items.push(Item {
            song: None,
            id: Uuid::new_v4(),
            title: "Special music".into(),
            content: Content::Audio {
                audio: asset.clone(),
            },
        });
        assert!(store.save(draft.clone()).is_err());
        let directory = store.root.join("media").join(asset.group.to_string());
        fs::create_dir(&directory).unwrap();
        let media = directory.join(filename(asset.id, asset.kind));
        fs::write(&media, b"ID3\x00\x00\x00\x00\x00\x00\x00\x00\x00").unwrap();
        let mut saved = store.save(draft).unwrap();
        fs::remove_file(media).unwrap();
        assert!(store.asset(&asset).is_err());
        saved.playlists[0].title = "Retitled service".into();
        assert!(store.save(saved).is_ok());
        drop(store);
        fs::remove_dir_all(path).unwrap();
    }
}
