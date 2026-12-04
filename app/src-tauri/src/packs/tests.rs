use super::*;
use crate::store::{preflight_items, Content, Kind, Slide};
use image::{ImageFormat, Rgb, RgbImage};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Cursor, Write},
    path::PathBuf,
    process::Command,
};
use zip::{write::SimpleFileOptions, ZipWriter};

const ID: &str = "org.example.rehearsal";
const ENTRY: &str = "content/songbook.json";
const LICENSE: &str = "licenses/content.txt";
const DECK: &str = "assets/slide.png";
const AUDIO: &str = "assets/music.mp3";

fn songs() -> Value {
    json!({"songs": [{
        "key": "morning", "title": "Café 天光", "number": "００７-A", "language": "ms-MY",
        "lyrics": ["Sa\u{301}wah in the morning", "A light in the valley"],
        "variants": [
            {"kind": "lyrics", "key": "text", "name": "Lyrics"},
            {"kind": "deck", "key": "deck", "name": "Deck and music", "slides": [DECK], "audio": AUDIO}
        ]
    }]})
}

fn fixture(
    path: &Path,
    id: &str,
    version: &str,
    book: Value,
    edit: impl FnOnce(&mut Value, &mut Vec<(&str, Vec<u8>)>),
) -> PathBuf {
    let mut png = Cursor::new(Vec::new());
    RgbImage::from_pixel(16, 9, Rgb([77, 22, 91]))
        .write_to(&mut png, ImageFormat::Png)
        .unwrap();
    let mut audio = vec![0; 417 * 4];
    for frame in audio.chunks_mut(417) {
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0xc0]);
    }
    let mut files = vec![
        (ENTRY, serde_json::to_vec(&book).unwrap()),
        (
            LICENSE,
            b"Invented material, permitted for rehearsal.".to_vec(),
        ),
        (DECK, png.into_inner()),
        (AUDIO, audio),
    ];
    let inventory: Vec<_> = files
        .iter()
        .map(|(path, bytes)| {
            json!({
                "path": path, "sha256": format!("{:x}", Sha256::digest(bytes)),
                "origin": "Generated in the test", "attribution": "Pelita"
            })
        })
        .collect();
    let mut manifest = json!({
        "schemaVersion": 1, "id": id, "version": version,
        "appCompatibility": format!(">={} <1.0.0", env!("CARGO_PKG_VERSION")),
        "type": "songbook", "title": "Songs for rehearsal", "publisher": "Example",
        "entry": ENTRY, "licenseFile": LICENSE, "files": inventory,
    });
    edit(&mut manifest, &mut files);
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    let options = SimpleFileOptions::default();
    for (name, bytes) in files {
        if name == "assets/link" {
            zip.add_symlink(name, "../../escape", options).unwrap();
        } else {
            zip.start_file(name, options).unwrap();
            zip.write_all(&bytes).unwrap();
        }
    }
    zip.start_file("manifest.json", options).unwrap();
    zip.write_all(&serde_json::to_vec(&manifest).unwrap())
        .unwrap();
    zip.finish().unwrap();
    path.to_owned()
}

fn valid(root: &Path, id: &str, version: &str) -> PathBuf {
    fixture(
        &root.join(format!("{id}-{version}.pelita-pack")),
        id,
        version,
        songs(),
        |_, _| {},
    )
}

fn stage(root: &Path, file: &Path) -> Staged {
    format::stage(root, file).unwrap()
}

#[test]
fn rejects_invalid_archives_and_bounds_compatibility_review() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path().to_owned()).unwrap();
    let file = directory.path().join("invalid.pelita-pack");
    let assert_rejected = |message: &str| {
        let error = format::stage(&store.root, &file)
            .err()
            .expect("archive accepted");
        assert!(
            error.contains(message),
            "Expected {message:?}, got {error:?}"
        );
        assert_eq!(
            fs::read_dir(store.root.join("pack-staging"))
                .unwrap()
                .count(),
            0
        );
    };
    fixture(&file, ID, "1.0.0", songs(), |manifest, _| {
        manifest["version"] = json!(12);
    });
    assert_rejected("Invalid manifest");
    fixture(&file, "example", "1.0.0", songs(), |_, _| {});
    assert_rejected("Unsupported or incomplete");
    fixture(&file, ID, "1.0.0", songs(), |manifest, _| {
        manifest["appCompatibility"] = json!(">=9.0.0");
    });
    let incompatible = stage(&store.root, &file);
    assert!(!incompatible.review.compatible);
    assert!(activate(&store, incompatible).is_err());

    fixture(&file, ID, "1.0.0", songs(), |_, entries| {
        entries[1].1.push(b'!');
    });
    assert_rejected("SHA-256 digest");
    fixture(&file, ID, "1.0.0", songs(), |manifest, entries| {
        entries[3].1 = b"ID3junk data that has no valid MPEG frames".to_vec();
        manifest["files"][3]["sha256"] = json!(format!("{:x}", Sha256::digest(&entries[3].1)));
    });
    assert_rejected("Invalid media");
    fixture(&file, ID, "1.0.0", songs(), |manifest, entries| {
        entries[1].1 = b"  ".to_vec();
        manifest["files"][1]["sha256"] = json!(format!("{:x}", Sha256::digest(&entries[1].1)));
    });
    assert_rejected("readable UTF-8 text");
    for (path, reason) in [
        ("../escape", "Unsafe pack path"),
        ("/absolute", "Unsafe pack path"),
        ("assets/COM¹.png", "Unsafe pack path"),
        ("assets/folder\\escape", "Unsafe pack path"),
        ("assets/SLIDE.PNG", "colliding"),
        ("ASSETS/else.png", "colliding"),
        ("assets/link", "regular UTF-8 files"),
        ("extra.txt", "Unlisted archive file"),
    ] {
        fixture(&file, ID, "1.0.0", songs(), |manifest, entries| {
            entries.push((path, vec![]));
            if path != "extra.txt" {
                manifest["files"].as_array_mut().unwrap().push(json!({
                    "path": path, "sha256": format!("{:x}", Sha256::digest([]))
                }));
            } else {
                manifest["files"].as_array_mut().unwrap().push(json!({
                    "path": "assets/else.mp3", "sha256": format!("{:x}", Sha256::digest([]))
                }));
            }
        });
        assert_rejected(reason);
    }
    assert!(!directory.path().join("escape").exists());
    let mut missing = songs();
    missing["songs"][0]["variants"][1]["slides"][0] = json!("assets/missing.png");
    fixture(&file, ID, "1.0.0", missing, |_, _| {});
    assert_rejected("Invalid png reference");
    let mut duplicate = songs();
    duplicate["songs"][0]["variants"][1]["key"] = json!("text");
    fixture(&file, ID, "1.0.0", duplicate, |_, _| {});
    assert_rejected("duplicate variant");
    let mut duplicate = songs();
    let first = duplicate["songs"][0].clone();
    duplicate["songs"].as_array_mut().unwrap().push(first);
    fixture(&file, ID, "1.0.0", duplicate, |_, _| {});
    assert_rejected("duplicate song");
}

#[test]
fn installed_catalog_service_snapshots_and_recovery_survive_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let store = Store::open(root.to_owned()).unwrap();
    let first = valid(root, ID, "1.0.0");
    let staged = stage(&store.root, &first);
    let group = staged.review.token;
    let song = staged.songs[0].id;
    let lyrics = staged.songs[0].variants[0].1.id;
    let variant = staged.songs[0].variants[1].1.id;
    activate(&store, staged).unwrap();
    activate(
        &store,
        stage(&store.root, &valid(root, "org.example.other", "1.0.0")),
    )
    .unwrap();

    let link = SongLink {
        song,
        variant,
        pack: Some(ID.into()),
    };
    let mut item = {
        let database = store.database.lock().unwrap();
        let matches =
            serde_json::to_value(catalog::search(&database, None, "007-a").unwrap()).unwrap();
        assert_eq!(matches.as_array().unwrap().len(), 2);
        assert!(matches
            .as_array()
            .unwrap()
            .iter()
            .all(|song| song["number"] == "００７-A"));
        for query in ["cafe\u{301}", "天", "sáw", "valley"] {
            assert_eq!(
                catalog::search(&database, None, query).unwrap().len(),
                2,
                "{query}"
            );
        }
        let metadata: (String, String) = database
            .query_row(
                "SELECT source_key, language FROM pack_songs WHERE song = ?1",
                [song.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(metadata, ("morning".into(), "ms-MY".into()));
        let text = catalog::variant_item(
            &database,
            &SongLink {
                variant: lyrics,
                ..link.clone()
            },
        )
        .unwrap();
        assert!(matches!(text.content, Content::Slides { slides, .. } if
            matches!(&slides[0], Slide::Text { text } if text == "Sa\u{301}wah in the morning") &&
            matches!(&slides[1], Slide::Text { text } if text == "A light in the valley")));
        catalog::variant_item(&database, &link).unwrap()
    };
    item.id = Uuid::new_v4();
    item.song = Some(link.clone());
    item.title = "Opening song".into();
    let initial = store.library.lock().unwrap().clone();
    let mut document = serde_json::to_value(initial).unwrap();
    document["playlists"][0]["items"] = json!([item]);
    let saved = store
        .save(serde_json::from_value(document).unwrap())
        .unwrap();
    let document = serde_json::to_value(&saved).unwrap();
    assert_eq!(saved.pack_impact(ID)[0].items, ["Opening song"]);
    assert!(change(&store, ID, group, Change::Disable, Some(0)).is_err());
    change(&store, ID, group, Change::Disable, Some(saved.revision)).unwrap();
    {
        let database = store.database.lock().unwrap();
        assert_eq!(catalog::search(&database, None, "007-A").unwrap().len(), 1);
        assert!(catalog::search(&database, Some(stable_id(&[ID])), "")
            .unwrap()
            .is_empty());
        assert!(catalog::detail(&database, &song.to_string()).is_err());
        assert_eq!(
            issues(&database, std::slice::from_ref(&item)).unwrap()[0].reason,
            "Pack is disabled"
        );
        assert!(check_take(&database, &item).is_err());
    }
    assert!(preflight_items(&store.root, std::slice::from_ref(&item)).is_empty());
    change(&store, ID, group, Change::Enable, None).unwrap();
    assert_eq!(
        catalog::search(&store.database.lock().unwrap(), None, "valley")
            .unwrap()
            .len(),
        2
    );
    change(&store, ID, group, Change::Uninstall, Some(saved.revision)).unwrap();
    assert_eq!(
        serde_json::to_value(&*store.library.lock().unwrap()).unwrap(),
        document
    );
    assert!(store.asset(item.assets()[0]).is_ok());
    drop(store);

    let store = Store::open(root.to_owned()).unwrap();
    let saved_item = store.library.lock().unwrap().item(item.id).unwrap();
    assert_eq!(
        serde_json::to_value(&saved_item).unwrap(),
        serde_json::to_value(&item).unwrap()
    );
    assert!(preflight_items(&store.root, std::slice::from_ref(&saved_item)).is_empty());
    assert_eq!(
        issues(
            &store.database.lock().unwrap(),
            std::slice::from_ref(&saved_item)
        )
        .unwrap()[0]
            .reason,
        "Pack is uninstalled"
    );
    assert!(store.save(saved).is_ok());
    activate(&store, stage(&store.root, &first)).unwrap();
    assert!(check_take(&store.database.lock().unwrap(), &saved_item).is_ok());
    assert!(matches!(saved_item.assets()[1].kind, Kind::Mp3));
    let changed = fixture(
        &root.join("rewritten.pelita-pack"),
        ID,
        "1.0.0",
        songs(),
        |manifest, _| {
            manifest["title"] = json!("Changed contents");
        },
    );
    assert!(activate(&store, stage(&store.root, &changed))
        .unwrap_err()
        .contains("different SHA-256"));

    let mut updated = songs();
    updated["songs"][0]["variants"][1]["key"] = json!("new-deck");
    let update = fixture(
        &root.join("update.pelita-pack"),
        ID,
        "2.0.0",
        updated,
        |_, _| {},
    );
    activate(&store, stage(&store.root, &update)).unwrap();
    let database = store.database.lock().unwrap();
    assert_eq!(
        link_problem(&database, &link).unwrap(),
        Some("Variant is absent from this pack version")
    );
    assert!(catalog::contains_variant(
        &database,
        &SongLink {
            variant: lyrics,
            ..link.clone()
        }
    )
    .unwrap());
    let replacement = SongLink {
        variant: stable_id(&[ID, "morning", "new-deck"]),
        ..link
    };
    let mut replacement_item = saved_item;
    replacement_item.content = catalog::variant_item(&database, &replacement)
        .unwrap()
        .content;
    replacement_item.song = Some(replacement);
    assert!(check_take(&database, &replacement_item).is_ok());
}

#[test]
fn process_interruption_keeps_previous_pack_and_removes_uncommitted_files() {
    const CHILD: &str = "PELITA_PACK_INTERRUPTION_TEST";
    if let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) {
        let store = Store::open(root.to_owned()).unwrap();
        let staged = stage(&store.root, &valid(&root, ID, "2.0.0"));
        let mut database = store.database.lock().unwrap();
        let transaction = database.transaction().unwrap();
        remove_songs(&transaction, &stable_id(&[ID]).to_string()).unwrap();
        if std::env::var_os("PELITA_TEST_PUBLISH").is_some() {
            publish(&store.root, &staged).unwrap();
        }
        std::process::exit(72);
    }
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let store = Store::open(root.to_owned()).unwrap();
    let original = stage(&store.root, &valid(root, ID, "1.0.0"));
    let group = original.review.token;
    activate(&store, original).unwrap();
    drop(store);

    for published in [false, true] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args([
            "--exact",
            "packs::tests::process_interruption_keeps_previous_pack_and_removes_uncommitted_files",
            "--nocapture",
        ]).env(CHILD, root).env_remove("PELITA_TEST_PUBLISH");
        if published {
            child.env("PELITA_TEST_PUBLISH", "1");
        }
        let run = child.output().unwrap();
        assert_eq!(
            run.status.code(),
            Some(72),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(fs::read_dir(root.join("pack-staging")).unwrap().count(), 1);
        assert_eq!(
            fs::read_dir(root.join("pack-media")).unwrap().count(),
            1 + usize::from(published)
        );

        let _store = Store::open(root.to_owned()).unwrap();
        assert_eq!(fs::read_dir(root.join("pack-staging")).unwrap().count(), 0);
        assert_eq!(fs::read_dir(root.join("pack-media")).unwrap().count(), 1);
        assert!(root.join("pack-media").join(group.to_string()).is_dir());
    }

    let store = Store::open(root.to_owned()).unwrap();
    let database = store.database.lock().unwrap();
    assert_eq!(catalog::search(&database, None, "valley").unwrap().len(), 1);
    let link = SongLink {
        song: stable_id(&[ID, "morning"]),
        variant: stable_id(&[ID, "morning", "deck"]),
        pack: Some(ID.into()),
    };
    let item = catalog::variant_item(&database, &link).unwrap();
    assert!(preflight_items(&store.root, &[item]).is_empty());
}
