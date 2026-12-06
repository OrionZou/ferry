# Auto-update — Product spec

Chinese version: [product.zh.md](product.zh.md)

> Retroactive spec (the feature has already shipped); it describes current behaviour.

## Overview

Ferry updates itself from the GitHub releases of the public repository `OrionZou/ferry`: the release GitHub considers “latest” (not a draft, not a prerelease)
is the stable version. Ferry checks periodically; when there is a newer version it downloads it in the background and then prompts for a restart; if the user does not restart, platforms that can install on quit install it on quit.
The Ferry package bundles the ferry-remote worker for every platform; after the client upgrades, the worker on remote hosts is upgraded too at the next check or connection.

Users: people who have installed an official Ferry package on macOS (Apple silicon), Windows x64, or Linux x86_64 / aarch64, and the remote hosts they connect to.
The publisher is the project maintainer, who uses `script/ferry_release` to build packages and create a draft release, and publishes it after confirming.

## Goals / non-goals

- Goals: official packages get new versions without user action; only upgrade, never downgrade; on a poor network, don't bother the user and try again next time;
  a release is invisible to every installation until the packages for all platforms have been uploaded; the remote worker follows the client version.
- Non-goals: multiple update channels (there is no beta/preview channel; prereleases are only for manual testing); incremental/delta updates; resumable downloads;
  distribution through system package manager repositories (apt repos, rpm repos); packages for Intel Mac and Windows ARM; forced updates or minimum versions;
  client-side verification of the release's `SHA256SUMS` (currently we rely only on HTTPS and, on macOS, code signing).

## Behaviour invariants

### Checking

1. Only official packages with a version number baked in are updated. Builds without a version number (e.g. local `cargo run`) run normally but never download and never prompt for updates.
2. One check runs immediately after the app starts (for new users, after onboarding is completed), then one every 10 minutes. When the app comes from the background to the foreground,
   an extra check runs if there has not yet been a successful check that day.
3. The user can check manually at any time (the command palette's “Check for updates”, the check button on the settings page).
4. At most one check or download runs at a time; check requests that arrive while one is in progress are queued and run after the previous one finishes — never concurrently, and never dropped.
5. The only version source is GitHub's `releases/latest`: drafts and prereleases are never picked up by any installation. The repository must be public; the client carries no token.
6. Each check makes at most 3 requests to GitHub, each with a 60-second timeout, waiting 5 seconds after a failure before retrying; if all 3 fail it gives up silently
   and waits for the next scheduled check — no error popup, no banner.
7. All update-related network requests honour the `HTTPS_PROXY` / `HTTP_PROXY` / `NO_PROXY` environment variables; on machines that need a proxy to reach GitHub,
   setting these variables for the Ferry process is enough.

### Version comparison

8. Versions look like `0.1.0+<commit count>.g<8-character commit sha>`, and the release tag is `v<version>`. A latest release whose tag is not in this format (the semantic version and commit count cannot be read)
   is treated as a failed check, and no update happens.
9. The semantic version (`0.1.0`) is compared first; if equal, the commit count is compared; the sha does not take part in the comparison. Only a strictly newer version is downloaded; the same or an older version is left alone —
   even if the newest release is withdrawn so that an older release becomes latest again, users who already installed the newer version are not downgraded.
10. Extra suffixes on the current version (such as `.dirty` from a local package build) are ignored and the comparison uses the commit count: a dirty package whose commit count is lower than the latest release is upgraded over,
    one with the same or a higher commit count is not.
11. When the current version is in neither the Ferry format nor the upstream Warp format, which one is newer cannot be determined; the current behaviour is to treat it as needing an update (see “Open questions”).

### Download and prompt

12. When a new version is found it is downloaded in the background without interrupting the user; during the download the settings page shows “正在下载更新” (“downloading update”).
13. No popup after the download completes: the settings page shows “有可用更新” (“Update available”) and a “重启 Ferry” (“Restart Ferry”) button, the tab bar menu shows “更新并重启 Ferry” (“Update and restart Ferry”),
    and the command palette shows “安装更新并重启” (“Install update and restart”).
14. The same version is downloaded only once: when it has been downloaded but not yet restarted, later checks go straight to “update ready”. When an even newer version appears, the new one is downloaded,
    and the previously downloaded one stays usable until the new download succeeds.
15. Download failures (no network, timeout, file not found, disk write failure) are handled silently: the state returns to “no update”, and the next check downloads again.
16. Package downloads have an overall time limit of 600 seconds (including transfer); exceeding it is a failure (handled per invariant 15). Below roughly 0.1 MB/s, a 60 MB-class package will fail every time;
    such machines need a proxy configured per invariant 7.
17. System-initiated quits (log out, shutdown, restart for a system update) do not install the update on quit; it is re-detected after the next launch (and may be downloaded again).

### Installation per platform

18. **macOS** (only Apple silicon packages are published): download `Ferry-<version>-arm64.dmg`, mount it and copy out `Ferry.app`, and verify that the code signatures of the app and the executable are complete and valid
    (ad hoc or self-signed certificates are both accepted; Warp's developer team is not required); if signature verification fails, this download is discarded.
    When the user chooses to restart, the `.app` is replaced and then relaunched; when the user just quits, it is replaced before quitting and the next launch is the new version. After the replacement is done but before the restart, no further checks for new versions run.
19. **macOS permissions**: when `Ferry.app` or its containing directory is not writable by the current user, nothing is downloaded and “有新版本但无法自动更新” (“a new version is available but cannot be updated automatically”) is shown (invariant 23).
20. **Windows x64**: download `Ferry-<version>-x64-Setup.exe`. When the user chooses to restart, the installer runs silently after the app quits (showing a progress bar, not cancellable),
    and Ferry is relaunched after installation; when the user just quits, it is also installed silently, but Ferry is **not** launched afterwards.
21. **Linux AppImage** (running from an AppImage, i.e. the process has the `APPIMAGE` environment variable): download
    `ferry-<version>-x86_64.AppImage` or `ferry-<version>-aarch64.AppImage` according to the machine's architecture, and replace the original file in place **immediately** after the download completes (keeping the original file's permissions);
    the running process is not affected, and a restart (or the next launch) is the new version, so nothing more needs to happen on quit.
22. **Linux deb** (x86_64, `dpkg` shows the `ferry` package installed): download `ferry_<version>_amd64.deb` into the cache directory (only the newest one is kept).
    When the user chooses to update, a new “Install Update” tab opens with `sudo apt install -y '<deb path>'` and a completion hook prefilled in the input,
    and the user presses Enter and types their password; after a successful install Ferry relaunches automatically. When the user just quits, nothing is installed, and the prompt appears again after the next launch (the already downloaded deb is reused).
23. **Other installation methods** (on Linux neither an AppImage nor a dpkg install, a deb on aarch64, rpm/pacman etc., or macOS not writable):
    no automatic install; a dismissible banner says “有新版本但 Ferry 无法完成更新” (“a new version is available but Ferry cannot complete the update”), and the settings page and menu have “手动更新 Ferry” (“Update Ferry manually”).
    On macOS that button opens the download URL of the new version's dmg. (There is no package for non-x64 Windows; every download fails immediately and is handled silently per invariant 15.)

### Releasing

24. Asset file names are the contract between the client and the release: the client downloads only the exact file names in invariants 18, 20, 21 and 22, and the file names must not change.
25. When one platform's package is missing from the latest release, only installations on that platform fail to download at each check (retried silently per invariant 15); once it is uploaded, the next check updates them;
    other platforms are unaffected.
26. A new release is first created as a draft and all packages plus `SHA256SUMS-<version>` are uploaded; “publish” is run as a separate step after confirmation. Before it is published no installation can see it (invariant 5),
    so users can never get a “只传了一半” (half-uploaded) release.
27. The release script only creates and updates drafts: it refuses outright when the tag is already a published version; adding files to a published version can only be done manually.

### Worker on remote hosts

28. Every Ferry package bundles the ferry-remote worker of the same version for all platforms (Linux x86_64/aarch64, macOS arm64/x86_64, Windows x64).
    After the client updates, the next time a remote host is checked (when the setting “auto-install/upgrade worker” is on, which is the default) or connected to,
    if the remote worker's version is older than the bundled one, it is replaced with the bundled one; the same version is left alone, and a remote that is newer than the bundled one is not downgraded.
29. The worker's version is the version in `crates/ferry_remote/Cargo.toml`; when the worker code changes but the version is not bumped, the remote is not replaced.

### Release page

30. The release page (GitHub Pages) is redeployed when a stable release is published (including a prerelease being changed to a full release), when `site/` changes, once a day, and when triggered manually;
    on deploy it writes `releases/latest` as `latest.json`; the page first uses it to show download links, then overrides them with a live request to the GitHub API, and when both fail it points to the Releases page.
    It uses the same source as the client, so drafts and prereleases do not appear on the release page either.

## Open questions

- Invariant 11: when the version cannot be understood, is “don't update” safer (consistent with invariant 1), or should the current behaviour stay? Currently all official Ferry packages are in the Ferry format, so this is not hit in practice.
- Invariant 23: the “手动更新 Ferry” (“Update Ferry manually”) button currently does nothing on Linux and Windows, and the banner's “了解更多” (“Learn more”) still points to Warp's documentation;
  both should consistently open Ferry's Releases page or the release page.
- Should the client verify `SHA256SUMS-<version>` (and should macOS pin the signature to the self-signed certificate used for releases) to prevent malicious packages being pushed if the GitHub account is compromised?
- Slow networks: 600-second overall timeout + no resumable downloads; should this change to a timeout based on “time without progress” and support resuming?
- deb installs require the user to press Enter and type a password in a new tab; nothing is installed on quit. Should we offer graphical privilege escalation such as pkexec, or push AppImage instead?
- A bad version can only be “rolled back” by publishing a new version with a higher commit count (invariant 9); is an explicit rollback marker needed?
