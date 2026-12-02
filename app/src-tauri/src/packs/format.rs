use super::{stable_id, Review, Staged};
use crate::{
    archive::bounded_directory,
    describe,
    store::{valid_label, Asset, Content, Item, Kind, Slide},
    Outcome,
};
use image::{codecs::png::PngDecoder, DynamicImage, ImageDecoder, Limits};
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::TempDir;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive};

const MIB: u64 = 1024 * 1024;
const MAX_ARCHIVE: u64 = 250 * MIB;
const MAX_EXPANDED: u64 = 500 * MIB;
const MAX_FILE: u64 = 100 * MIB;
const MAX_ENTRIES: usize = 5000;
const MAX_MANIFEST: u64 = 4 * MIB;
const MAX_SONGBOOK: u64 = 16 * MIB;
const MAX_LICENSE: u64 = 64 * 1024;
const MAX_PIXELS: u64 = 1_500_000_000;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    id: String,
    version: String,
    app_compatibility: String,
    #[serde(rename = "type")]
    kind: String,
    title: String,
    publisher: String,
    entry: String,
    license_file: String,
    files: Vec<Inventory>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    path: String,
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribution: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Songbook {
    songs: Vec<Song>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Song {
    key: String,
    number: String,
    title: String,
    language: String,
    #[serde(default)]
    lyrics: Vec<String>,
    variants: Vec<Variant>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Variant {
    Lyrics {
        key: String,
        name: String,
    },
    Deck {
        key: String,
        name: String,
        slides: Vec<String>,
        audio: Option<String>,
    },
}

pub(super) struct PreparedSong {
    pub id: Uuid,
    pub key: String,
    pub title: String,
    pub number: String,
    pub language: String,
    pub lyrics: Vec<String>,
    pub variants: Vec<(String, Item)>,
}

fn label(value: &str, max: usize) -> bool {
    valid_label(value, max) && !value.chars().any(char::is_control)
}

fn text(value: &str, max: usize) -> bool {
    valid_label(value, max)
        && !value
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\r' | '\n' | '\t'))
}

fn key(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !value.ends_with('-')
}

fn language(value: &str) -> bool {
    if value.len() > 63 {
        return false;
    }
    let mut parts = value.split('-');
    parts.next().is_some_and(|first| {
        (2..=8).contains(&first.len()) && first.bytes().all(|byte| byte.is_ascii_alphabetic())
    }) && parts.all(|part| {
        (1..=8).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

fn safe_segment(value: &str) -> bool {
    let device = value
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_lowercase();
    !value.is_empty()
        && !value.ends_with(['.', ' '])
        && !value.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
        && !value.chars().any(char::is_control)
        && !matches!(
            device.as_str(),
            "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
        )
        && !((device.starts_with("com") || device.starts_with("lpt"))
            && device.len() == 4
            && device.as_bytes()[3].is_ascii_digit())
}

fn check_path<'a>(path: &'a str, seen: &mut HashMap<String, (&'a str, bool)>) -> Outcome<()> {
    if path.len() > 240 || path.split('/').count() > 8 {
        return Err("A pack path exceeds the length or nesting limit.".into());
    }
    let mut normalized = String::new();
    let mut end = 0;
    for segment in path.split('/') {
        let folded: String = segment
            .nfkc()
            .flat_map(char::to_uppercase)
            .flat_map(char::to_lowercase)
            .nfkc()
            .collect();
        if !safe_segment(segment) || !safe_segment(&folded) {
            return Err(format!("Unsafe pack path: {path:?}."));
        }
        end += segment.len();
        normalized.push_str(&folded);
        let file = end == path.len();
        if let Some(previous) = seen.get(&normalized) {
            if file || *previous != (&path[..end], false) {
                return Err(format!("Duplicate or colliding pack path: {path:?}."));
            }
        } else {
            seen.insert(normalized.clone(), (&path[..end], file));
        }
        normalized.push('/');
        end += 1;
    }
    Ok(())
}

fn copy_digest(mut input: impl Read, output: &mut File, limit: u64) -> Outcome<(u64, String)> {
    let mut hash = Sha256::new();
    let mut bytes = [0; 64 * 1024];
    let mut size = 0;
    loop {
        let count = input.read(&mut bytes).map_err(describe)?;
        if count == 0 {
            return Ok((size, format!("{:x}", hash.finalize())));
        }
        size += count as u64;
        if size > limit {
            return Err("Pack size limit exceeded.".into());
        }
        output.write_all(&bytes[..count]).map_err(describe)?;
        hash.update(&bytes[..count]);
    }
}

fn json<T: serde::de::DeserializeOwned>(path: &Path) -> Outcome<T> {
    let bytes = fs::read(path).map_err(describe)?;
    let input = std::str::from_utf8(&bytes).map_err(describe)?;
    serde_json::from_str(input).map_err(describe)
}

fn png(path: &Path, pixels_left: &mut u64) -> Outcome<()> {
    let file = BufReader::new(File::open(path).map_err(describe)?);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(128 * MIB);
    let mut decoder = PngDecoder::with_limits(file, limits.clone()).map_err(describe)?;
    decoder.set_limits(limits).map_err(describe)?;
    if decoder.is_apng().map_err(describe)? {
        return Err("Pack slides must be static PNG images.".into());
    }
    let (width, height) = decoder.dimensions();
    *pixels_left = pixels_left
        .checked_sub(u64::from(width) * u64::from(height))
        .ok_or("Pack exceeds the decoded slide size limit.")?;
    DynamicImage::from_decoder(decoder).map_err(describe)?;
    Ok(())
}

fn mp3(path: &Path, size: u64) -> Outcome<()> {
    const INVALID: &str = "Expected MPEG Layer III audio with complete frames.";
    const BITRATES: [[u64; 16]; 2] = [
        [
            0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
        ],
        [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
        ],
    ];
    let mut file = BufReader::new(File::open(path).map_err(describe)?);
    let mut tag = [0; 10];
    file.read_exact(&mut tag).map_err(describe)?;
    let mut position = 0;
    if tag.starts_with(b"ID3") {
        if !(2..=4).contains(&tag[3]) || tag[6..].iter().any(|byte| byte & 0x80 != 0) {
            return Err(INVALID.into());
        }
        position = 10
            + tag[6..]
                .iter()
                .fold(0, |n, byte| (n << 7) | u64::from(*byte));
        if tag[3] == 4 && tag[5] & 0x10 != 0 {
            position += 10;
        }
    }
    file.seek(SeekFrom::Start(position)).map_err(describe)?;
    let mut frames = 0;
    while position < size {
        let mut header = [0; 4];
        file.read_exact(&mut header).map_err(describe)?;
        if size - position == 128 && header.starts_with(b"TAG") && frames > 0 {
            return Ok(());
        }
        let version = (header[1] >> 3) & 3;
        let rate = ((header[2] >> 2) & 3) as usize;
        if header[0] != 0xff || header[1] & 0xe6 != 0xe2 || version == 1 || rate == 3 {
            return Err(INVALID.into());
        }
        let bitrate = BITRATES[usize::from(version == 3)][(header[2] >> 4) as usize];
        let sample_rate = [44100, 48000, 32000][rate] >> if version == 0 { 2 } else { 3 - version };
        let factor = if version == 3 { 144000 } else { 72000 };
        let frame = factor * bitrate / sample_rate + u64::from((header[2] >> 1) & 1);
        if frame < 24 || frame > size - position {
            return Err(INVALID.into());
        }
        file.seek_relative((frame - 4) as i64).map_err(describe)?;
        position += frame;
        frames += 1;
    }
    if frames == 0 {
        return Err(INVALID.into());
    }
    Ok(())
}

fn prepare_songs(
    book: Songbook,
    pack: &str,
    assets: &HashMap<String, Asset>,
) -> Outcome<Vec<PreparedSong>> {
    if !(1..=MAX_ENTRIES).contains(&book.songs.len()) {
        return Err("A pack must contain 1–5,000 songs.".into());
    }
    let mut keys = HashSet::new();
    let mut used = HashSet::new();
    let mut prepared = Vec::new();
    for song in book.songs {
        if !key(&song.key)
            || !keys.insert(song.key.clone())
            || !label(&song.title, 160)
            || song.number.chars().count() > 80
            || song.number.chars().any(char::is_control)
            || !language(&song.language)
            || song.lyrics.len() > 100
            || !song.lyrics.iter().all(|block| text(block, 360))
            || song.variants.len() > 16
        {
            return Err(format!("Invalid or duplicate song record: {:?}.", song.key));
        }
        let id = stable_id(&[pack, &song.key]);
        let mut variant_keys = HashSet::new();
        let mut variants = Vec::new();
        for variant in song.variants {
            let (variant_key, name, deck) = match variant {
                Variant::Lyrics { key, name } => (key, name, None),
                Variant::Deck {
                    key,
                    name,
                    slides,
                    audio,
                } => (key, name, Some((slides, audio))),
            };
            if !key(&variant_key) || !variant_keys.insert(variant_key.clone()) || !label(&name, 160)
            {
                return Err(format!(
                    "Invalid or duplicate variant key for {}.",
                    song.key
                ));
            }
            let mut asset = |path: String, kind| -> Outcome<Asset> {
                let asset = assets
                    .get(&path)
                    .filter(|asset| asset.kind == kind)
                    .ok_or_else(|| format!("Invalid {} reference: {path:?}.", kind.extension()))?;
                used.insert(path);
                Ok(asset.clone())
            };
            let (slides, audio) = match deck {
                None => (
                    song.lyrics
                        .iter()
                        .map(|text| Slide::Text { text: text.clone() })
                        .collect(),
                    None,
                ),
                Some((slides, audio)) => {
                    if !(1..=100).contains(&slides.len()) {
                        return Err("A deck variant must contain 1–100 slides.".into());
                    }
                    let slides = slides
                        .into_iter()
                        .map(|path| {
                            Ok(Slide::Image {
                                asset: asset(path, Kind::Png)?,
                                thumbnail: None,
                            })
                        })
                        .collect::<Outcome<_>>()?;
                    (
                        slides,
                        audio.map(|path| asset(path, Kind::Mp3)).transpose()?,
                    )
                }
            };
            let item = Item {
                id: stable_id(&[pack, &song.key, &variant_key]),
                title: name,
                song: None,
                content: Content::Slides {
                    slides,
                    audio,
                    presentation: None,
                },
            };
            if !item.valid() {
                return Err(format!("Invalid variant {} for {}.", variant_key, song.key));
            }
            variants.push((variant_key, item));
        }
        prepared.push(PreparedSong {
            id,
            key: song.key,
            title: song.title,
            number: song.number,
            language: song.language,
            lyrics: song.lyrics,
            variants,
        });
    }
    if used.len() != assets.len() {
        return Err("The pack contains media unused by any variant.".into());
    }
    Ok(prepared)
}

pub(super) fn compatible(range: &str, app_version: &str) -> Outcome<bool> {
    let requirements = VersionReq::parse(range)
        .or_else(|error| {
            if range.contains(',') {
                Err(error)
            } else {
                VersionReq::parse(&range.split_whitespace().collect::<Vec<_>>().join(","))
            }
        })
        .map_err(|error| format!("Invalid app compatibility range. {error}"))?;
    Ok(requirements.matches(&Version::parse(app_version).map_err(describe)?))
}

pub(super) fn stage(root: &Path, path: &Path) -> Outcome<Staged> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pelita-pack"))
    {
        return Err("Choose a .pelita-pack file.".into());
    }
    if !fs::metadata(path).map_err(describe)?.is_file() {
        return Err("Choose a regular pack file.".into());
    }
    let stage = TempDir::new_in(root.join("pack-staging")).map_err(describe)?;
    let source = stage.path().join("source.zip");
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let input = options.open(path).map_err(describe)?;
    let metadata = input.metadata().map_err(describe)?;
    if !metadata.is_file() || !(22..=MAX_ARCHIVE).contains(&metadata.len()) {
        return Err("Choose a regular .pelita-pack file up to 250 MiB.".into());
    }
    let (size, digest) = copy_digest(
        input,
        &mut File::create(&source).map_err(describe)?,
        MAX_ARCHIVE,
    )?;
    if size != metadata.len() {
        return Err("The selected archive changed while it was being read.".into());
    }
    let mut file = BufReader::new(File::open(source).map_err(describe)?);
    let entries = bounded_directory(&mut file, MAX_ENTRIES, (8 * MIB) as u32)?;
    let mut archive = ZipArchive::new(file).map_err(describe)?;
    if archive.len() != entries || archive.offset() != 0 {
        return Err("Unexpected ZIP layout or duplicate filenames.".into());
    }
    archive.validate_header_consistency().map_err(describe)?;
    let mut paths = Vec::with_capacity(entries);
    for index in 0..entries {
        let file = archive.by_index(index).map_err(describe)?;
        let path = std::str::from_utf8(file.name_raw()).map_err(describe)?;
        if file.name().map_err(describe)? != path
            || !file.is_file()
            || file
                .unix_mode()
                .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000))
            || !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
        {
            return Err(
                "Pack entries must be regular UTF-8 files with supported compression.".into(),
            );
        }
        paths.push(path.to_owned());
    }
    let mut normalized = HashMap::new();
    for path in &paths {
        check_path(path, &mut normalized)?;
    }
    let manifest_index = paths
        .iter()
        .position(|path| path == "manifest.json")
        .ok_or("Missing manifest.json.")?;
    let manifest_path = stage.path().join("manifest.json");
    let member = archive.by_index(manifest_index).map_err(describe)?;
    let manifest_size = member.size();
    let (expanded, _) = copy_digest(
        member,
        &mut File::create(&manifest_path).map_err(describe)?,
        manifest_size.min(MAX_MANIFEST),
    )?;
    if expanded != manifest_size {
        return Err("Incorrect manifest size.".into());
    }
    let manifest: Manifest =
        json(&manifest_path).map_err(|error| format!("Invalid manifest.json. {error}"))?;
    let parts: Vec<_> = manifest.id.split('.').collect();
    if manifest.schema_version != 1
        || manifest.kind != "songbook"
        || !(2..=8).contains(&parts.len())
        || manifest.id.len() > 160
        || !parts.iter().all(|part| key(part))
        || !label(&manifest.title, 100)
        || !label(&manifest.publisher, 160)
        || !label(&manifest.version, 80)
        || !label(&manifest.app_compatibility, 120)
        || !manifest.entry.starts_with("content/")
        || !manifest.entry.ends_with(".json")
        || !manifest.license_file.starts_with("licenses/")
        || !manifest.license_file.ends_with(".txt")
        || manifest.files.len() != entries - 1
    {
        return Err("Unsupported or incomplete songbook manifest.".into());
    }
    Version::parse(&manifest.version).map_err(|error| format!("Invalid pack version. {error}"))?;
    let app_version = env!("CARGO_PKG_VERSION");
    let compatible = compatible(&manifest.app_compatibility, app_version)?;
    let files: HashMap<_, _> = manifest
        .files
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    if files.len() != manifest.files.len()
        || files.contains_key("manifest.json")
        || !files.contains_key(manifest.entry.as_str())
        || !files.contains_key(manifest.license_file.as_str())
        || !files.values().all(|entry| {
            entry.sha256.len() == 64
                && entry
                    .sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    {
        return Err("Invalid pack inventory or SHA-256 digest.".into());
    }
    let group = Uuid::new_v4();
    let media = stage.path().join("media");
    fs::create_dir(&media).map_err(describe)?;
    let entry_path = stage.path().join("songbook.json");
    let license_path = stage.path().join("license.txt");
    let mut assets = HashMap::new();
    let mut expanded = expanded;
    let mut pixels_left = MAX_PIXELS;
    for (index, path) in paths
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != manifest_index)
    {
        let file = files
            .get(path.as_str())
            .ok_or_else(|| format!("Unlisted archive file: {path:?}."))?;
        let member = archive.by_index(index).map_err(describe)?;
        let size = member.size();
        let mut asset = None;
        let (output, limit) = if *path == manifest.entry {
            (entry_path.clone(), MAX_SONGBOOK)
        } else if *path == manifest.license_file {
            (license_path.clone(), MAX_LICENSE)
        } else {
            let kind = match Path::new(path).extension().and_then(|value| value.to_str()) {
                Some("png") => Kind::Png,
                Some("mp3") => Kind::Mp3,
                _ => return Err(format!("Unsupported pack file: {path:?}.")),
            };
            if !path.starts_with("assets/")
                || size < 12
                || !file
                    .attribution
                    .as_deref()
                    .is_some_and(|value| label(value, 512))
                || !file
                    .origin
                    .as_deref()
                    .is_some_and(|value| label(value, 512))
            {
                return Err(format!(
                    "Invalid media or missing attribution and origin: {path:?}."
                ));
            }
            let id = Uuid::new_v4();
            asset = Some(Asset {
                group,
                id,
                kind,
                name: path.rsplit('/').next().unwrap().into(),
                size,
            });
            (media.join(crate::store::filename(id, kind)), MAX_FILE)
        };
        if size > limit || size > MAX_EXPANDED - expanded {
            return Err("Pack expanded size limit exceeded.".into());
        }
        let mut out = File::create_new(&output).map_err(describe)?;
        let (written, hash) = copy_digest(member, &mut out, size)?;
        if written != size || hash != file.sha256 {
            return Err(format!("Incorrect size or SHA-256 digest: {path:?}."));
        }
        expanded += written;
        if let Some(asset) = asset {
            out.sync_all().map_err(describe)?;
            drop(out);
            let result = if asset.kind == Kind::Png {
                png(&output, &mut pixels_left)
            } else {
                mp3(&output, size)
            };
            result.map_err(|error| format!("Invalid media {path:?}. {error}"))?;
            assets.insert(path.clone(), asset);
        }
    }
    let license = fs::read_to_string(license_path).map_err(describe)?;
    if !text(&license, MAX_LICENSE as usize) {
        return Err("The pack license must contain readable UTF-8 text.".into());
    }
    let songs = prepare_songs(
        json(&entry_path).map_err(|error| format!("Invalid songbook JSON. {error}"))?,
        &manifest.id,
        &assets,
    )?;
    let manifest_json = serde_json::to_string(&manifest).map_err(describe)?;
    Ok(Staged {
        review: Review {
            token: group,
            id: manifest.id,
            title: manifest.title,
            publisher: manifest.publisher,
            version: manifest.version,
            app_compatibility: manifest.app_compatibility,
            app_version: app_version.into(),
            compatible,
            license,
            songs: songs.len(),
        },
        digest,
        manifest_json,
        stage,
        songs,
    })
}
