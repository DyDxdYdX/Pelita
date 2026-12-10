#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod archive;
mod catalog;
mod media;
mod packs;
mod presentation;
mod projection;
mod store;
mod updater;

use std::sync::Mutex;
use tauri::{Manager, WebviewWindow};

type Outcome<T> = Result<T, String>;

fn describe(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn operator(window: &WebviewWindow) -> Outcome<()> {
    if window.label() == "main" {
        Ok(())
    } else {
        Err("Operator only.".into())
    }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(Mutex::new(projection::Session::default()))
        .manage(presentation::Jobs::default())
        .manage(packs::Import::default())
        .manage(updater::Updates::default())
        .setup(|app| {
            let profile = app.path().app_data_dir()?;
            let profile = if cfg!(debug_assertions) {
                std::env::var_os("PELITA_DEV_PROFILE")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| profile.join("development"))
            } else {
                profile
            };
            app.manage(store::Store::open(profile).map_err(std::io::Error::other)?);
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol("pelita", media::serve)
        .invoke_handler(tauri::generate_handler![
            packs::installed_packs,
            packs::review_pack,
            packs::finish_pack,
            packs::pack_impact,
            packs::change_pack,
            catalog::song_collections,
            catalog::create_song_collection,
            catalog::search_songs,
            catalog::song_detail,
            catalog::save_song,
            catalog::save_song_variant,
            catalog::prefer_song_variant,
            catalog::check_song_variant,
            store::library,
            store::save_library,
            store::preflight,
            store::begin_import,
            store::write_import,
            store::finish_import,
            updater::update_info,
            updater::check_update,
            updater::download_update,
            updater::install_update,
            updater::open_update_release,
            presentation::pick_import_files,
            presentation::read_import_chunk,
            presentation::presentation_drops,
            presentation::cancel_presentation,
            presentation::presentation_settings,
            presentation::save_presentation_provider,
            presentation::choose_libreoffice,
            presentation::import_presentation,
            projection::displays,
            projection::confirm,
            projection::projector,
            projection::status,
            projection::prepare_take,
            projection::cancel_take,
            projection::take,
            projection::action
        ])
        .on_webview_event(|webview, event| {
            if webview.label() == "main" {
                if let tauri::WebviewEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) =
                    event
                {
                    webview.state::<presentation::Jobs>().drop_files(paths);
                }
            }
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.state::<store::Store>().installing_update() {
                    api.prevent_close();
                }
            }
            if matches!(event, tauri::WindowEvent::Destroyed) {
                let app = window.app_handle().clone();
                if app.state::<presentation::Jobs>().cancel_active() {
                    tauri::async_runtime::spawn_blocking(move || {
                        // Let the converter terminate its private subprocess before Pelita exits.
                        std::thread::sleep(std::time::Duration::from_millis(500));
                        app.exit(0);
                    });
                } else {
                    app.exit(0);
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("start Pelita")
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { code, api, .. } = event {
                if code != Some(tauri::RESTART_EXIT_CODE)
                    && app.state::<store::Store>().installing_update()
                {
                    api.prevent_exit();
                }
            }
        });
}
