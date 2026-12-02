# CI and releases

Pelita's desktop application is in `app/`. `app/package.json` is the authoritative application version. `python3 scripts/release.py prepare --version <version>` sets it and synchronizes the Tauri configuration, Cargo metadata and both lockfiles. Run the same command without `--version` to repair drift using the version already in `app/package.json`. CI verifies these agree, and the release workflow also verifies the `v<version>` tag. The About dialog reads the installed version from Tauri. Use `MAJOR.MINOR.PATCH` with optional SemVer prerelease labels such as `-alpha.5`, `-beta.1` and `-rc.1`. Release tags omit SemVer build metadata.

### In-app updater design and acceptance

Pelita checks the public GitHub Releases API for published releases with a complete set of updater assets. It selects the highest eligible version by SemVer and gives the official Tauri 2 updater the release's tag-specific `latest.json` URL. Stable builds select stable releases. Prerelease builds can advance to a newer prerelease or stable release. A stable update moves that installation onto the stable channel. A GitHub draft keeps every asset private until the release is complete. Discovery requires no credentials and uses the same repository as manual downloads.

Tauri downloads and verifies a package against the configured public key and signed version. The operator explicitly confirms installation after download. At that point Rust rechecks that the projection output is closed and that native writes and imports are idle, then excludes new projection or write operations through restart. The modal also requires the operator to finish or discard any unsaved editor changes before proceeding. Background checks never open a modal. The updater leaves the application identifier and profile data directories intact.

Before enabling the updater for users, test an update from an older signed build on Windows x64, macOS Apple Silicon and Intel, and Linux x64 AppImage. Confirm successful relaunch, profile preservation, rejection of a corrupted or incorrectly signed package, deferral while output is active, and offline operation. Debian packages continue to use manual installation.

| Platform | Manual installer | In-app update |
| --- | --- | --- |
| Windows x64 | NSIS `.exe` with offline WebView2 | Signed `.exe` launches NSIS, which closes Pelita and relaunches it after installation. |
| macOS Apple Silicon and Intel | Separate `.dmg` for each architecture | Signed `.app.tar.gz` replaces the app and Pelita relaunches. Install the app in a writable location such as Applications before updating. |
| Linux x64 | `.AppImage` and `.deb` | The signed AppImage replaces the running AppImage if its file and location permit it. Update `.deb` packages using the system package installer. |

CI checks version synchronization, release tooling, frontend tests, the TypeScript and Vite build, Rust formatting, Clippy with warnings denied, and Rust tests. Release builds use a pinned Tauri action, Tauri CLI 2.12.4 and the checked-in npm and Cargo locks. Keep the Tauri application identifier `org.pelita.desktop` stable across updates. The profile contains `services.json`, managed `media/` and `presentations/`, and separate projection and conversion preferences. Installation changes the app bundle or executable. This feature adds no profile schema migration. Back up the entire profile with Pelita closed before testing a downgrade because newer releases may change the profile format.

## Local checks and bundles

Install the platform prerequisites in [development setup](development-setup.md), Rust 1.94.0, Node 24, npm, and Python 3.11 or newer for the release checker. The workflow uses Python 3.12. From the repository root:

```sh
cd app
npm ci
npm run check
npm run build
cargo fmt --check --manifest-path src-tauri/Cargo.toml
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path src-tauri/Cargo.toml
npx --yes @tauri-apps/cli@2.12.4 build --bundles dmg # macOS example
```

On Windows use `--bundles nsis`; on Linux use `--bundles appimage,deb`. The CI build installs the same CLI version. Native installer and hardware validation still require each target OS.

## Set up updater signing

1. In an interactive terminal, generate the long-lived key outside the repository. Enter a strong, nonempty password when prompted.

   ```sh
   umask 077
   mkdir -p "$HOME/.tauri"
   npx --yes @tauri-apps/cli@2.12.4 signer generate -w "$HOME/.tauri/pelita-updater.key"
   ```

2. Copy the text from `pelita-updater.key.pub` into `plugins.updater.pubkey` in `app/src-tauri/tauri.updater.conf.json`. Commit the public-key configuration. Keep the public key empty in the base `tauri.conf.json`, so ordinary builds use manual updates. Run `python3 scripts/release.py check-signing` to check the release configuration.
3. In the Pelita repository, open **Settings → Secrets and variables → Actions**. Add `TAURI_SIGNING_PRIVATE_KEY` with the contents of `pelita-updater.key` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` with the password used during generation. Store an encrypted offline backup of the private key and keep the password in a password manager. Limit access to maintainer accounts and protect `main` and release tags.
4. Keep the verification key consistent across releases. If the key is lost or compromised, rotate it and direct users to install the first release with the new key manually. Installed copies still trust the key bundled into their release.

Tauri updater signatures verify the downloaded bytes and bind them to the announced version. Windows Authenticode and macOS Developer ID signing and notarization are separate. The Windows installer remains unsigned for OS-level trust, and macOS builds retain their ad-hoc signatures. The normal system prompts may still appear. For signing background, see the [Tauri updater guide](https://v2.tauri.app/plugin/updater/).

## Publish a version

1. Run `python3 scripts/release.py prepare --version 0.1.0-alpha.5` with the planned version. Review the synchronized metadata, merge into `main`, and wait for CI.
2. In GitHub **Actions → Release → Run workflow**, select `main`, enter the version without `v`, and enable **Publish release**. A build-only run produces manual installer artifacts without signing credentials. You can also push the matching `v<version>` tag on the reviewed commit to trigger publication. The workflow checks the version and tag and refuses manual publication if `main` moved during the run.
3. The build matrix stages the five manual installers, macOS updater archives, and the Windows, macOS and AppImage signatures. A single publish job assembles `latest.json` from that exact asset set and the GitHub release notes. It verifies package signatures with Minisign, checks the signed version, and compares the names, sizes and SHA-256 digests of GitHub's uploads with the staged files. Only then does it publish the draft. The manifest uses URLs pinned to that release's tag.

The read-only build jobs use the standard GitHub token for repository access. The publish job has `contents: write` to create the annotated tag and draft, upload assets, and publish. Concurrent workflows for the same version are serialized. Each release has its own manifest and stable and prerelease discovery share the same public API. A closed or offline Pelita session needs no update service.

## Limits and troubleshooting

Unsigned development builds, older releases and Debian packages use manual installation. A read-only AppImage location or launching macOS Pelita from the disk image can prevent replacement. Downloads are held in memory until installation or app close. They restart from the beginning after a failed download or restart. Public GitHub release discovery is subject to API availability and anonymous rate limits.

For failed CI, read the first error in the failing job. Missing keys, unexpected asset names, wrong signing keys, incomplete uploads or digest mismatches keep the release private. On macOS, the workflow retries DMG bundling after transient `hdiutil` errors. Rerun a failed release against its original tag and commit to resume a draft. Remove any obsolete asset from the draft if it blocks verification. For a defective public release, publish a fixed higher version. If repository settings permit withdrawing a broken manifest or release, that stops future discovery, while users who already downloaded the package may still have it available in their open session.

## Signed update rehearsal

Run this checklist with a scratch OS account or a backed-up profile on Windows x64, macOS Apple Silicon, macOS Intel, and Linux x64 AppImage. For isolated testing, point the `REPOSITORY` constants in `app/src-tauri/src/updater.rs` and `scripts/release.py` at a public QA repository. Build both versions with the same QA verification key and use separate QA secrets. Record the versions, platform, device and result.

1. Install the older updater-enabled package. Set a display preference, save a service with a manual song or text slides, add MP3 and imported PowerPoint media, and change a conversion preference.
2. Stage the newer release as a draft and check that the installed app does not offer it. After publication, check from **About → Check for Updates**. Verify the available version, notes, publication date, size and progress. Test `alpha.9` to `alpha.10` or another numeric prerelease sequence. On a stable build, verify a newer prerelease is excluded.
3. Use **Skip This Version**, reopen Pelita and verify the indicator stays hidden. Manually check and verify the skipped version can still be installed. When projection is confirmed, including a Black screen, verify the update dialog stays closed and installation is unavailable. Repeat while saving or importing. Close output and finish pending changes, then retry.
4. Download, verify, confirm installation and check that Pelita launches the newer version. Open the same service and verify that the media, original presentation, queue, and settings are present. Confirm that `.deb` directs users to manual installation.
5. In a controlled test feed, try a truncated, invalidly signed or wrong-version package. Verify installation never becomes available. Disconnect from the network during both a check and download, then verify projection and saved services still work. Reconnect and verify retry. Record anything that requires a manual launch or reinstall.

Local verification covered an Apple Silicon DMG and its separate signed updater archive, synthetic artifact verification, and the operator workflow with a mocked native bridge. Publishing a signed release and rehearsing installation, relaunch, and profile preservation on each native target remain maintainer acceptance steps.
