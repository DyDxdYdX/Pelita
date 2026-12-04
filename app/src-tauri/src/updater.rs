use crate::{describe, operator, projection::Session, store::Store, Outcome};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{ipc::Channel, utils::config::BundleType, AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

const REPOSITORY: &str = "DyDxdYdX/Pelita";
const MANIFEST: &str = "latest.json";
const PLATFORMS: [(&str, &str, &str); 4] = [
    ("windows-x86_64", "windows-x86_64", ".exe"),
    ("darwin-aarch64", "macos-aarch64", ".app.tar.gz"),
    ("darwin-x86_64", "macos-x86_64", ".app.tar.gz"),
    ("linux-x86_64", "linux-x86_64-appimage", ".AppImage"),
];
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
const BUSY: &str = "Another update operation is in progress.";

#[derive(Default)]
pub struct Updates(tokio::sync::Mutex<Option<Candidate>>);

struct Candidate {
    offer: Offer,
    update: Update,
    bytes: Option<Vec<u8>>,
}

#[derive(Serialize)]
pub struct Info {
    version: String,
    channel: &'static str,
    unavailable: Option<&'static str>,
}

#[derive(Clone, Serialize)]
pub struct Offer {
    version: String,
    notes: Option<String>,
    published: String,
    size: u64,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    published_at: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
}

impl Release {
    fn eligible_version(&self, installed: &Version) -> Option<Version> {
        let version: Version = self.tag_name.strip_prefix('v')?.parse().ok()?;
        let is_prerelease = !version.pre.is_empty();
        (self.published_at.is_some()
            && !self.draft
            && version.build.is_empty()
            && self.prerelease == is_prerelease
            && accepts(installed, &version)
            && self.asset(MANIFEST).is_some())
        .then_some(version)
    }

    fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets
            .iter()
            .find(|asset| asset.name == name && asset.state == "uploaded" && asset.size > 0)
    }

    fn complete(&self) -> bool {
        PLATFORMS.iter().all(|(_, platform, extension)| {
            let name = self.asset_name(platform, extension);
            self.asset(&name).is_some() && self.asset(&format!("{name}.sig")).is_some()
        }) && [
            ("macos-aarch64", ".dmg"),
            ("macos-x86_64", ".dmg"),
            ("linux-x86_64-deb", ".deb"),
        ]
        .iter()
        .all(|(platform, extension)| self.asset(&self.asset_name(platform, extension)).is_some())
    }

    fn asset_name(&self, platform: &str, extension: &str) -> String {
        format!("Pelita_{}-{platform}{extension}", self.tag_name)
    }

    fn asset_url(&self, name: &str) -> String {
        format!(
            "https://github.com/{REPOSITORY}/releases/download/{}/{name}",
            self.tag_name
        )
    }
}

fn accepts(installed: &Version, available: &Version) -> bool {
    available.cmp_precedence(installed).is_gt()
        && (!installed.pre.is_empty() || available.pre.is_empty())
}

fn platform(app: &AppHandle) -> Result<(&'static str, &'static str, &'static str), &'static str> {
    if cfg!(debug_assertions)
        || app
            .config()
            .plugins
            .0
            .get("updater")
            .and_then(|config| config["pubkey"].as_str())
            .is_none_or(|key| key.trim().is_empty())
    {
        return Err(
            "In-app updates are unavailable in this build. You can get an installer from GitHub.",
        );
    }
    let kind = tauri::utils::platform::bundle_type();
    match (kind, std::env::consts::ARCH) {
        (Some(BundleType::Nsis), "x86_64") => Ok(PLATFORMS[0]),
        (Some(BundleType::App), "aarch64") => Ok(PLATFORMS[1]),
        (Some(BundleType::App), "x86_64") => Ok(PLATFORMS[2]),
        #[cfg(target_os = "linux")]
        (Some(BundleType::AppImage), "x86_64") if app.env().appimage.is_some() => Ok(PLATFORMS[3]),
        _ => Err(
            "In-app updates are unavailable for this package. Install a newer package from GitHub.",
        ),
    }
}

#[tauri::command]
pub fn update_info(window: WebviewWindow, app: AppHandle) -> Outcome<Info> {
    operator(&window)?;
    let version = &app.package_info().version;
    Ok(Info {
        version: version.to_string(),
        channel: if version.pre.is_empty() {
            "Stable"
        } else {
            "Prerelease"
        },
        unavailable: platform(&app).err(),
    })
}

fn discovery_error(error: reqwest::Error) -> &'static str {
    let status = error.status().map(|status| status.as_u16());
    eprintln!("GitHub update discovery: {}", error.without_url());
    match status {
        Some(403 | 429) => "GitHub is limiting update requests. Try again later.",
        _ => "Could not reach GitHub Releases. Check your connection and try again later.",
    }
}

async fn discover(installed: &Version) -> Outcome<Option<Release>> {
    // The updater shares reqwest and normally selects this provider on its first request.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .https_only(true)
        .user_agent("Pelita-Updater")
        .build()
        .map_err(discovery_error)?;
    let mut best: Option<(Version, Release)> = None;
    let mut advertised_incomplete = false;
    for page in 1.. {
        let response = client
            .get(format!(
                "https://api.github.com/repos/{REPOSITORY}/releases?per_page=100&page={page}"
            ))
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(discovery_error)?;
        let next = response
            .headers()
            .get("link")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|link| link.contains("rel=\"next\""));
        for release in response
            .json::<Vec<Release>>()
            .await
            .map_err(discovery_error)?
        {
            let Some(version) = release.eligible_version(installed) else {
                continue;
            };
            if !release.complete() {
                advertised_incomplete = true;
            } else if best
                .as_ref()
                .is_none_or(|(other, _)| version.cmp_precedence(other).is_gt())
            {
                best = Some((version, release));
            }
        }
        if !next {
            break;
        }
    }
    if best.is_none() && advertised_incomplete {
        return Err("A newer release is missing required files. Try again later.".into());
    }
    Ok(best.map(|(_, release)| release))
}

#[tauri::command]
pub async fn check_update(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, Updates>,
) -> Outcome<Option<Offer>> {
    operator(&window)?;
    let (target, bundle, extension) = platform(&app)?;
    let mut pending = state.0.try_lock().map_err(|_| BUSY)?;
    *pending = None;
    let Some(release) = tokio::time::timeout(CHECK_TIMEOUT, discover(&app.package_info().version))
        .await
        .map_err(|_| "The update check timed out. Try again when the connection is available.")??
    else {
        return Ok(None);
    };

    let published = release
        .published_at
        .clone()
        .ok_or("The release does not have a publication date.")?;
    let name = release.asset_name(bundle, extension);
    let size = release
        .asset(&name)
        .ok_or("The update file for this platform is missing.")?
        .size;
    let artifact_url = release.asset_url(&name);
    let selected = release.tag_name[1..].to_owned();
    let updater = app
        .updater_builder()
        .target(target)
        .endpoints(vec![release
            .asset_url(MANIFEST)
            .parse()
            .map_err(describe)?])
        .map_err(describe)?
        .version_comparator(move |installed, remote| {
            accepts(&installed, &remote.version) && remote.version.to_string() == selected
        })
        .timeout(CHECK_TIMEOUT)
        .configure_client(|client| {
            client
                .https_only(true)
                .connect_timeout(CHECK_TIMEOUT)
                .read_timeout(Duration::from_secs(30))
        })
        .build()
        .map_err(describe)?;
    let mut update = updater
        .check()
        .await
        .map_err(|error| {
            eprintln!("Tauri manifest check: {error}");
            "Could not read the update information. Try again or view the release on GitHub."
        })?
        .filter(|update| {
            update.download_url.as_str() == artifact_url && !update.signature.trim().is_empty()
        })
        .ok_or("The update information does not match the published release.")?;
    update.timeout = Some(Duration::from_secs(900));
    let offer = Offer {
        version: update.version.clone(),
        notes: update.body.clone(),
        published,
        size,
    };
    *pending = Some(Candidate {
        offer: offer.clone(),
        update,
        bytes: None,
    });
    Ok(Some(offer))
}

#[derive(Serialize)]
pub struct Progress {
    downloaded: u64,
    total: Option<u64>,
}

#[tauri::command]
pub async fn download_update(
    window: WebviewWindow,
    state: State<'_, Updates>,
    version: String,
    progress: Channel<Progress>,
) -> Outcome<()> {
    operator(&window)?;
    let mut pending = state.0.try_lock().map_err(|_| BUSY)?;
    let candidate = pending
        .as_mut()
        .filter(|candidate| candidate.offer.version == version)
        .ok_or("Check for updates again before downloading.")?;
    if candidate.bytes.is_some() {
        return Ok(());
    }
    let mut downloaded = 0;
    let mut last_report = None;
    let bytes = candidate
        .update
        .download(
            |chunk, total| {
                downloaded += chunk as u64;
                if last_report
                    .is_none_or(|time: Instant| time.elapsed() >= Duration::from_millis(100))
                {
                    let total = total
                        .filter(|total| *total == candidate.offer.size && *total >= downloaded);
                    let _ = progress.send(Progress { downloaded, total });
                    last_report = Some(Instant::now());
                }
            },
            || {},
        )
        .await
        .map_err(download_error)?;
    if bytes.len() as u64 != candidate.offer.size {
        return Err("The download is incomplete. Try downloading the update again.".into());
    }
    let _ = progress.send(Progress {
        downloaded,
        total: Some(downloaded),
    });
    candidate.bytes = Some(bytes);
    Ok(())
}

fn download_error(error: Error) -> String {
    match error {
        Error::Reqwest(error) => {
            let timed_out = error.is_timeout();
            eprintln!("Tauri update download: {}", error.without_url());
            if timed_out { "The download timed out. Check your connection and retry." }
            else { "The download did not finish. Check your connection and retry." }
        }
        Error::Network(_) => "The update could not be downloaded from GitHub. Try again later.",
        error => {
            eprintln!("Tauri update verification: {error}");
            "Pelita could not verify the downloaded update. Retry or download the release from GitHub."
        }
    }.into()
}

#[tauri::command]
pub async fn install_update(window: WebviewWindow, app: AppHandle, version: String) -> Outcome<()> {
    operator(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<Updates>();
        let pending = state.0.try_lock().map_err(|_| BUSY)?;
        let candidate = pending.as_ref().filter(|candidate| candidate.offer.version == version)
            .ok_or("Check for and download the update again.")?;
        let bytes = candidate.bytes.as_ref().ok_or("Download the update first.")?;

        let store = app.state::<Store>();
        let _exclusive = store.lock_for_update()?;
        app.state::<Mutex<Session>>().lock().map_err(describe)?.allow_update()?;
        if app.get_webview_window("main").is_none() {
            return Err("Reopen Pelita to finish updating.".into());
        }
        candidate.update.install(bytes).map_err(|error| {
            eprintln!("Tauri update installation: {error}");
            "Could not install the update. Check available disk space and your permissions, then retry or use the GitHub installer."
        })?;

        // The Tauri relaunch can start Pelita before the old process has exited.
        if let Err(error) = store.unlock_for_restart() {
            eprintln!("Could not release the profile lock before relaunch: {error}");
        }
        app.restart();
    }).await.map_err(describe)?
}

#[tauri::command]
pub fn open_update_release(window: WebviewWindow, state: State<'_, Updates>) -> Outcome<()> {
    operator(&window)?;
    let pending = state.0.try_lock().map_err(|_| BUSY)?;
    let suffix = pending
        .as_ref()
        .map(|candidate| format!("/tag/v{}", candidate.offer.version))
        .unwrap_or_default();
    tauri_plugin_opener::open_url(
        format!("https://github.com/{REPOSITORY}/releases{suffix}"),
        None::<&str>,
    )
    .map_err(|_| "Could not open GitHub in your browser.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_semver_precedence_and_the_installed_channel() {
        let allows = |installed: &str, available: &str| {
            accepts(&installed.parse().unwrap(), &available.parse().unwrap())
        };
        assert!(allows("0.1.0-alpha.9", "0.1.0-alpha.10"));
        assert!(allows("0.1.0-alpha.10", "0.1.0-beta.1"));
        assert!(allows("0.1.0-beta.1", "0.1.0-rc.1"));
        assert!(allows("0.1.0-rc.1", "0.1.0"));
        assert!(allows("0.1.9", "0.1.10"));
        assert!(!allows("0.1.0", "0.2.0-alpha.1"));
        assert!(!allows("0.1.0-alpha.10", "0.1.0-alpha.9"));
        assert!(!allows("1.0.0", "1.0.0+rebuild"));
    }

    #[test]
    fn filters_draft_and_incomplete_releases() {
        let mut release: Release = serde_json::from_value(serde_json::json!({
            "tag_name": "v0.2.0-beta.1",
            "prerelease": true,
            "draft": true,
            "published_at": "2026-12-02T00:00:00Z",
            "assets": [{"name": "latest.json", "state": "uploaded", "size": 100}]
        }))
        .unwrap();
        let installed = "0.2.0-alpha.4".parse().unwrap();
        assert!(release.eligible_version(&installed).is_none());
        release.draft = false;
        assert!(release.eligible_version(&installed).is_some());
        assert!(!release.complete());
        for (_, platform, extension) in PLATFORMS {
            let name = release.asset_name(platform, extension);
            for name in [format!("{name}.sig"), name] {
                release.assets.push(Asset {
                    name,
                    state: "uploaded".into(),
                    size: 150,
                });
            }
        }
        for name in [
            "Pelita_v0.2.0-beta.1-macos-aarch64.dmg",
            "Pelita_v0.2.0-beta.1-macos-x86_64.dmg",
            "Pelita_v0.2.0-beta.1-linux-x86_64-deb.deb",
        ] {
            release.assets.push(Asset {
                name: name.into(),
                state: "uploaded".into(),
                size: 150,
            });
        }
        assert!(release.complete());
        release.assets[1].state = "starter".into();
        assert!(!release.complete());
        release.prerelease = false;
        assert!(release.eligible_version(&installed).is_none());
    }
}
