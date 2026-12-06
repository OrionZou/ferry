# Auto-update — Tech spec

Chinese version: [tech.zh.md](tech.zh.md)

> Retroactive spec, corresponding to commits `0c8759da` (switch to updating from GitHub releases), `2fee346f` (retry checks 3 times), `6b1143b4` (install on quit on Windows)
> and `script/ferry_release`. Invariant numbers refer to [product.md](product.md).

## Current state

Ferry keeps upstream Warp's update state machine (`app/src/autoupdate/mod.rs`) and replaces only three things — “where the version comes from, what the packages are called, how versions are compared” —
all conditioned on `Channel::Oss` (Ferry's channel); the logic for upstream's other channels is left untouched.

| File | Role |
|---|---|
| `app/src/autoupdate/ferry_releases.rs` | `REPOSITORY`, `fetch_latest_stable` (including retries), `version_key` / `is_newer`, `assets_url` |
| `app/src/autoupdate/mod.rs` | `AutoupdateState` (polling, queueing, state machine), `fetch_version`, `download_update`, `apply_update`, `apply_pending_update`, `spawn_child_if_necessary`, `release_assets_directory_url` |
| `app/src/autoupdate/mac.rs` | `dmg_name`, `download_and_extract_binary`, `verify_code_signature`, `apply_update` (swaps the `.app`), `relaunch` |
| `app/src/autoupdate/windows.rs` | `installer_file_name`, `download_update_and_cleanup`, `run_installer` (`relaunch` / `install_on_quit`) |
| `app/src/autoupdate/linux.rs` | `UpdateMethod::detect`, `appimage::download_update_and_cleanup`, `deb::download` / `deb::install_command`, `PackageManager::update_command` |
| `app/src/bin/oss.rs` | Ferry's `ChannelConfig`: `releases_base_url` of `autoupdate_config` and `show_autoupdate_menu_items: true` |
| `crates/warp_features/src/lib.rs` | `RELEASE_FLAGS` contains `FeatureFlag::Autoupdate`: updates are on for every `release_bundle` build |
| `crates/warp_core/src/channel/state.rs` | `ChannelState::app_version()` = compile-time `option_env!("GIT_RELEASE_TAG")` |
| `app/src/lib.rs` | Quit hooks: `on_should_terminate_app` calls `apply_pending_update`, and termination calls `spawn_child_if_necessary` |
| `app/src/root_view.rs` | `start_autoupdate_polling`: calls `AutoupdateState::start_polling` only after onboarding finishes |

Note: `app/Cargo.toml` still has an upstream `autoupdate` cargo feature (from the Sparkle era) that Ferry does not use;
what `script/macos/bundle` and `script/linux/bundle` forbid/do not enable for the OSS channel is this cargo feature, not the runtime `FeatureFlag::Autoupdate`.

## Design

### Check flow

```mermaid
flowchart TD
  A[start_polling: after onboarding] --> B[poll_for_update enqueues Poll every 10 minutes]
  W[window becomes active] --> D[enqueue DailyCheck]
  M[manual check] --> E[enqueue ManualCheck]
  B & D & E --> Q[request_queue: only one runs at a time]
  Q --> F[fetch_version: Channel::Oss -> ferry_releases::fetch_latest_stable]
  F -->|all 3 attempts fail| N[NoUpdateAvailable, silent]
  F --> S[should_update]
  S -->|app_version is None / same / no update| N
  S -->|same version already downloaded| R[UpdateReady]
  S -->|CanDownload| G[download_update: per platform]
  G -->|Yes| R
  G -->|NeedsAuthorization| U[UnableToUpdateToNewVersion banner]
  G -->|Err| N
```

- **Polling**: `AUTOUPDATE_POLL = 10 min` (`mod.rs`). `DailyCheck` runs only when there has not yet been a successful “daily check” that day; for Ferry,
  the daily check and a normal check request the same endpoint, and the only difference is whether it runs (invariant 2).
- **Queueing**: `should_start_update_check` does not start a new check while in `CheckingForUpdate` / `DownloadingUpdate` / `UpdatedPendingRestart`;
  the request stays in the queue, and `on_check_complete` calls `try_execute_request` at the end (invariant 4).
- **Fetching the version**: `fetch_latest_stable` requests `https://api.github.com/repos/OrionZou/ferry/releases/latest`,
  `User-Agent: Ferry`, no token, per-request timeout `FETCH_CHANNEL_VERSIONS_TIMEOUT` (60 seconds); `ATTEMPTS = 3`, `RETRY_DELAY = 5 s`.
  It re-checks `!draft && !prerelease`, strips the `v` from the tag, and returns an error if `version_key` cannot parse it (invariants 5, 6, 8).
  The HTTP client is `server_api.http_client()` (reqwest; the production configuration does not call `no_proxy`, so it reads the proxy environment variables, invariant 7).
- **Comparison**: `is_current_version_ahead_of_latest_version` uses `ferry_releases::is_newer` first; when both sides are in the Ferry format it
  compares `(major, minor, patch, commits)`, where the part after `+` up to the first `.` is the commit count and the rest (`g<sha>`, `.dirty`) is ignored (invariants 9, 10).
  When either side is not in the Ferry format it falls back to upstream's `ParsedVersion`; if that cannot parse it either, the result is `Err`, and `should_update` refuses only on `Ok(true)`,
  so it proceeds with the update (invariant 11). When the strings are exactly equal it is judged “already up to date” directly.
- **Download**: `download_update` first checks `app_version()`, then dispatches per platform; on success it records `downloaded_update`, and the same version is not downloaded again (invariant 14).

### Per platform

**macOS** (`mac.rs`)
1. `needs_authorization`: proceeds only if the `.app` and its parent directory are writable and `fchown` works; otherwise `NeedsAuthorization` (invariant 19).
2. `dmg_name` always returns `Ferry-<version>-arm64.dmg` for `Oss` (regardless of CPU); the URL is built by `release_assets_directory_url` →
   `ferry_releases::assets_url`: `https://github.com/OrionZou/ferry/releases/download/v<version, with + escaped as %2B>/<file name>`.
3. `download_dmg` streams to `cache_dir/autoupdate/<update_id>/` with timeout `DMG_TIMEOUT_S = 600`; it mounts with `hdiutil attach -readonly -autofsck`,
   copies out `Ferry(<version>).app`, and unmounts.
4. `verify_code_signature`: `codesign -v`; the Warp team ID requirement is appended only for non-`Oss` channels, so ad hoc or self-signed signatures both pass (invariant 18).
5. Installation is deferred to restart or quit: `finalize_update` → `apply_update_async` → `apply_update` uses `renamex_np(RENAME_SWAP)` to atomically swap
   the new and old `.app`, the old executable is moved to the state directory (deleted by `remove_old_executable` on the next launch), and the state becomes `UpdatedPendingRestart`.
   `relaunch` uses an `sh` that waits for the current process to exit and then runs `open -n` on the new bundle.
6. The “manual update” button: `manually_download_version` opens the dmg's download URL (implemented only on macOS).

**Windows** (`windows.rs`)
1. `installer_file_name`: for `Oss` on x86_64 it is `Ferry-<version>-x64-Setup.exe`; other architectures return an error (download fails, silently).
2. Downloaded to the system temp directory with a fixed file name (`rand_bytes(0)`, suffix includes the version); if it already exists and is non-empty it is reused, not re-downloaded; timeout 600 seconds.
3. `run_installer`: `/SP- /SILENT /NOCANCEL /NORESTART /LOG=<log directory>/warp_update.log /update=1 /NOCLOSEAPPLICATIONS /DIR=<install directory>`;
   installing on quit (`install_on_quit`) additionally adds `/norelaunch=1`. `ShouldLaunchAfterInstall` in the installer script `script/windows/windows-installer.iss`
   reads this parameter; with `/update=1` the installer itself polls the single-instance mutex to wait for Ferry to exit (invariant 20).
4. Timing: user chooses “update and restart” → `RelaunchModel::request_relaunch` → on termination `spawn_child_if_necessary` calls `relaunch`;
   user just quits → `apply_pending_update` sets the state to `Updating` → `spawn_child_if_necessary` sees `Updating` and calls `install_on_quit`.
5. On the next launch `check_and_report_update_errors` reads the install log (Ferry ships no telemetry or Sentry, so in practice it only renames the log file).

**Linux** (`linux.rs`)
- `UpdateMethod::detect`: `APPIMAGE` environment variable present → `AppImage(path)`; otherwise detect the `ferry` package with `dpkg-query` etc. →
  `PackageManager`; neither → `Unknown` (`NeedsAuthorization`).
- AppImage: `ferry-<version>-<std::env::consts::ARCH>.AppImage`; the whole response is read into memory and written to a temp file, the original file's permissions are copied, and `mv` overwrites the original path,
  all during the download phase (invariant 21). `apply_update` returns `ReadyForRelaunch::Yes`, and `relaunch` executes the new AppImage directly.
- deb: handles only `Apt` with `target_arch = "x86_64"`, otherwise `NeedsAuthorization`. File `ferry_<version>_amd64.deb`,
  downloaded to `cache_dir/updates/` (written to `.part` first then renamed; an existing complete file is reused; other files in the directory are deleted), with the path stored in `deb::DOWNLOADED`.
  `apply_update` opens a new tab (`Workspace::add_tab_for_assisted_autoupdate`), and after the shell starts it fills
  `sudo apt install -y '<path>' && warp_finish_update <update_id>` into the input; the shell integration's `warp_finish_update` sends back a
  `FinishUpdate` event, and `app/src/terminal/view.rs` checks the update_id and then calls `initiate_relaunch_for_update` (invariant 22).
- On quit: `apply_pending_update` installs nothing on Linux (the AppImage has already been replaced; the deb needs user action).

### Asset naming contract

| Platform | Asset file name | Built by | Location in the client |
|---|---|---|---|
| macOS arm64 | `Ferry-<version>-arm64.dmg` | macOS build machine: `script/macos/bundle --channel oss --arch aarch64 --local-identity <certificate> --release-tag <version>`, output `Ferry.dmg`, renamed in the collect stage | `mac.rs` `dmg_name` |
| Windows x64 | `Ferry-<version>-x64-Setup.exe` | Windows build machine: `script/windows/bundle.ps1 -CHANNEL oss -RELEASE_TAG <version>`, output `FerrySetup.exe`, renamed in the collect stage | `windows.rs` `installer_file_name` |
| Linux x86_64 AppImage | `ferry-<version>-x86_64.AppImage` | The Linux x86_64 host running the release script: `script/linux/build_slim_packages` | `linux.rs` `appimage::download_update_and_cleanup` |
| Linux aarch64 AppImage | `ferry-<version>-aarch64.AppImage` | aarch64 Linux build machine: `build_slim_packages --appimage-only` | Same as above |
| Linux x86_64 deb | `ferry_<version>_amd64.deb` | Linux x86_64 host: `build_slim_packages` (file name comes from `dpkg-deb`) | `linux.rs` `deb::download` |
| Checksums | `SHA256SUMS-<version>` | `ferry_release` collect stage | Not read by the client; listed on the release page |

The release page `site/main.js` matches by suffix (`-arm64.dmg`, `-x64-Setup.exe`, `_amd64.deb`, `.AppImage`, `SHA256SUMS`); when renaming, change both sides together.

### Writing the version

- Runtime version = compile-time environment variable `GIT_RELEASE_TAG` (`ChannelState::app_version`); without it the version is `None` and there are no updates (invariant 1).
- `script/ferry_release` computes `VERSION=0.1.0+$(git rev-list --count SHA).g$(git rev-parse --short=8 SHA)`, without `v`,
  and passes it as: Linux `PACKAGE_VERSION` and `GIT_RELEASE_TAG`; aarch64 `PACKAGE_VERSION` (`build_slim_packages` exports
  `GIT_RELEASE_TAG` from it); macOS `--release-tag`; Windows `-RELEASE_TAG` (`bundle.ps1` sets `$env:GIT_RELEASE_TAG`,
  which also serves as Inno Setup's `MyAppVersion`; `embed_resource_file` in `app/build.rs` regenerates the exe version resource via `rerun-if-env-changed`).
- When `build_slim_packages` is run on its own it computes the version itself and appends `.dirty` if the working tree has changes; `script/linux/bundle`, for the oss channel, also
  exports `PACKAGE_VERSION` as `GIT_RELEASE_TAG` when the latter is not set.
- The worker version is independent: `version` in `crates/ferry_remote/Cargo.toml`; the workers stage of `ferry_release` checks that all five workers report this version.

### Release flow (`script/ferry_release`)

Runs on a Linux x86_64 host and drives the macOS, Windows and aarch64 Linux build machines over SSH; configuration lives in `$FERRY_RELEASE_CONFIG` (not in the repository).
Stages can be resumed with `--from` / `--to`:

1. `check`: the commit is already on GitHub's `main`; every build machine's working tree is clean; with `--release`, refuses if `v<version>` is already published (not a draft) (invariant 27).
2. `sync`: pushes the commit to each build machine's `main` (`receive.denyCurrentBranch=updateInstead`) and verifies HEAD.
3. `workers`: `script/build_ferry_remote_binaries` on macOS (the Linux and macOS workers), the worker built with a static CRT on Windows;
   verifies that all five files contain `ferry-remote <worker version>`.
4. `package`: sends all workers to every machine (`FERRY_REMOTE_EXTRA_BINARIES`), packages the four platforms in parallel, and every package bundles all workers (invariant 28).
5. `collect`: collects into `target/ferry-release/<version>/assets/` under the names in the table above, treats anything smaller than 20 MB as a failure, and generates `SHA256SUMS-<version>`.
6. `release` (requires `--release --notes`): if it does not exist, `gh release create --draft`; if it exists (as a draft), updates the notes and uploads with `--clobber`.
   Finally prints the publish command `gh release edit v<version> --draft=false --latest`, which a human runs after confirming.

**Why a draft first**: the client only looks at `releases/latest`, and drafts are invisible. If the release were made public while uploading, platforms uploaded later would fail to download once every 10 minutes during that window
(invariant 25), and once public it is picked up by every installation, so there is no way to “先看看” (take a look first). The draft lets the artifacts from all four machines, the notes and the checksums all arrive and be checked by a human before taking effect all at once (invariant 26).
After publishing, `release: released` triggers `.github/workflows/ferry-site.yml`, which generates `latest.json` with `gh api releases/latest` and redeploys the release page (invariant 30).

### Remote worker upgrade

`crates/ferry_remote/src/remote.rs`: the probe script reads the remote worker's version, `worker_outdated = protocol::is_older_version(remote, CARGO_PKG_VERSION of the local ferry-remote)`;
`can_install` checks whether the local `ferry-remote-binaries/<platform>/` has a worker for that platform. `ensure_worker` uploads and replaces it when it is missing or outdated and installable
(on POSIX it writes a temp file and then `mv`s; on Windows it first renames the old exe to `.old`). Trigger points: the host check `ferry-remote --list --install`
(`probe` in `app/src/remote_hosts/mod.rs`, controlled by the setting `remote_sessions.auto_install_worker`) and `prepare_worker` at connection time.
The first SSH connection's `bootstrap_command` goes straight into proxy only when the remote version is **exactly the same** as the local one; otherwise it goes through check + install (invariants 28, 29).

## Testing and validation

| Invariant | How it is validated |
|---|---|
| 1 | `autoupdate::tests::test_should_update` (`UpdateReady::No` without a version); manual: a `cargo run` build shows no update menu |
| 2 | `autoupdate::tests::test_polling_triggered_daily_check`, `test_user_usage_triggered_daily_check`, `test_manually_triggered_daily_check`; manual: one “Checking for update on channel oss” log line every 10 minutes |
| 3 | `autoupdate::tests::test_manually_triggered_daily_check`; manual: click “检查更新” (“Check for updates”) on the settings page |
| 4 | `autoupdate::tests::test_queueing_behavior`, `test_queue_behavior_sdk_mode`, `test_cli_sdk_mode_prevents_autoupdate_polling` |
| 5, 8 | Manual: create a prerelease or draft and confirm the installed Ferry's log still shows the old latest (no unit test, see follow-ups) |
| 6, 7 | Manual: disconnect the network or set an unreachable `HTTPS_PROXY`; the log shows “trying again” twice and then gives up, with no prompt in the UI; after setting a working proxy, the next check succeeds |
| 9, 10 | `autoupdate::ferry_releases::tests::orders_by_the_semantic_version_then_the_commit_count` |
| 11 | No test (see open questions) |
| 12, 13 | Manual: install an old version, wait or check manually, and look at the settings page state and the tab bar menu |
| 14, 15 | `autoupdate::tests::test_download_failure_allows_retry`, `test_successful_download_prevents_redownload`, `test_failed_download_preserves_previous_successful_download`, `test_successful_download_after_failure_replaces_preserved_download` |
| 16 | Manual: throttle to 50 KB/s and confirm it fails after 600 seconds and starts over at the next check |
| 17 | Manual (macOS/Windows): log out with an update pending, confirm it was not installed and is detected again after logging back in |
| 18, 19 | Manual (macOS): install an old dmg, upgrade and restart; make `Ferry.app` read-only and confirm “无法自动更新” (“cannot update automatically”) appears |
| 20 | Manual (Windows): go through both “update and restart” and “just quit”, and confirm the latter does not launch after installing |
| 21 | Manual (once each on Linux x86_64 / aarch64): run an old version from an AppImage; after the download completes the file has been replaced, and a restart is the new version |
| 22 | Manual (Ubuntu x86_64): install an old deb, confirm the new tab has the command prefilled, and that it relaunches automatically after running it |
| 23 | Manual: run a versioned build directly as an extracted binary (no `APPIMAGE`, not installed with dpkg) and confirm the banner |
| 24 | `autoupdate::ferry_releases::tests::escapes_the_plus_in_asset_urls`; the file names themselves have no unit test (see follow-ups) |
| 25 | Manual: in a local build temporarily change `REPOSITORY` to a test repository, publish there a release missing one platform's asset, confirm that platform's log shows a 404 download at each check while other platforms update normally, and that the next check after uploading succeeds |
| 26, 27 | Manual: after `script/ferry_release --release`, neither the release page nor the client sees the new version; running the check stage again for an already published version should error |
| 28 | `protocol::tests::versions` in `ferry_remote`; end to end: install an old worker on a Docker remote host first, then connect with the new client (see the ferry-remote e2e notes) |
| 29 | The version check in the `ferry_release` workers stage; manual: a new worker with the same version number is not replaced |
| 30 | Manual: after publishing, look at the “Ferry site” run in Actions; the tag in `latest.json` is the new version |

## Risks and follow-ups

- **No integrity verification**: the client does not verify `SHA256SUMS`; macOS only requires a valid signature (any ad hoc signature will do), and Linux/Windows have no signature verification.
  Security relies entirely on the GitHub account and HTTPS. Follow-up: download `SHA256SUMS-<version>` and check it, or sign with a release key.
- **Windows reuses the temp file**: an existing non-empty installer is reused directly without checking its size or hash; an interrupted write leaves a truncated file, and every install after that fails using it.
- **Overall timeout**: the 600-second limit applies to the whole download, and the AppImage, deb and Windows installer are all read entirely into memory; on slow networks it fails forever. Follow-up: stream to disk + no-progress timeout + resume.
- **macOS does not check the HTTP status**: `download_dmg` has no `error_for_status`; on a 404 it writes the error page as the dmg and relies on the mount failing to report an error; the log is not obvious.
- **Intel Mac**: `dmg_name` always picks the arm64 package for Ferry; if someone runs a versioned build on an Intel Mac, it will install an arm64 package that cannot run.
- **Unrecognized versions get updated** (invariant 11), **“manual update” does nothing on Linux/Windows and the help link points to Warp's docs** (invariant 23): see the open questions in product.md.
- **Same commit count, different commits**: the comparison ignores the sha, so two builds on different branches with the same commit count are treated as the same version; releases are only cut from `main`, so this is not a big problem.
- **Test gaps**: the retries and draft/prerelease rejection in `fetch_latest_stable`, and the per-platform asset file names (`dmg_name`, `installer_file_name`,
  AppImage/deb names) have no unit tests; `test_should_update` only uses upstream-format versions. Follow-up: extract the file name construction into pure functions and add cases with Ferry versions.
- **Releasing depends on four machines being online**: if any build machine is unavailable, a complete release cannot be cut; `--platforms` can produce a draft for some platforms first, but it should not be made public while platforms are missing.
