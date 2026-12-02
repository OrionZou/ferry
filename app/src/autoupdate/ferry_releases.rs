//! Ferry's releases: the stable versions are the GitHub releases of the Ferry repository that
//! are not marked as prereleases, and their assets are the update bundles.
//!
//! Ferry versions look like `0.1.0+1277.geb385556`: a semantic version, then the number of
//! commits it was built from and the commit. A later build has more commits, so versions are
//! ordered by the semantic version and then by the commit count.

use std::time::Duration;

use anyhow::{Context as _, Result};
use channel_versions::VersionInfo;
use serde::Deserialize;
use warpui::r#async::Timer;

use crate::server::server_api::FETCH_CHANNEL_VERSIONS_TIMEOUT;

/// The GitHub repository that publishes Ferry's releases.
pub const REPOSITORY: &str = "OrionZou/ferry";

/// Where the assets of the release of `version` are downloaded from.
pub fn assets_url(version: &str) -> String {
    // Tags are `v<version>`; `+` must be escaped in the URL path.
    format!(
        "https://github.com/{REPOSITORY}/releases/download/v{}",
        version.replace('+', "%2B")
    )
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// How many times to ask GitHub before giving up until the next check, and how long to wait
/// in between: a flaky network or proxy often fails one request and passes the next.
const ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_secs(5);

/// The latest stable release: GitHub's "latest" release, which is never a draft or a
/// prerelease.
pub async fn fetch_latest_stable(client: &http_client::Client) -> Result<VersionInfo> {
    let mut attempt = 1;
    loop {
        match fetch_latest_stable_once(client).await {
            Ok(version) => return Ok(version),
            Err(error) if attempt < ATTEMPTS => {
                log::info!(
                    "Asking GitHub for Ferry's latest release failed, trying again: {error:#}"
                );
                attempt += 1;
                Timer::after(RETRY_DELAY).await;
            }
            Err(error) => return Err(error),
        }
    }
}

async fn fetch_latest_stable_once(client: &http_client::Client) -> Result<VersionInfo> {
    let release: Release = client
        .get(format!(
            "https://api.github.com/repos/{REPOSITORY}/releases/latest"
        ))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "Ferry")
        .timeout(FETCH_CHANNEL_VERSIONS_TIMEOUT)
        .send()
        .await
        .context("Failed to ask GitHub for Ferry's latest release")?
        .error_for_status()
        .context("GitHub did not return Ferry's latest release")?
        .json()
        .await
        .context("Failed to read Ferry's latest release")?;
    anyhow::ensure!(
        !release.draft && !release.prerelease,
        "The latest release is not a stable one"
    );
    let version = release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&release.tag_name)
        .to_owned();
    anyhow::ensure!(
        version_key(&version).is_some(),
        "Unexpected release tag {}",
        release.tag_name
    );
    Ok(VersionInfo {
        version,
        version_for_new_users: None,
        update_by: None,
        soft_cutoff: None,
        last_prominent_update: None,
        is_rollback: None,
        cli_version: None,
    })
}

/// What versions are ordered by: the semantic version, then the commit count. `None` for a
/// string that is not a Ferry version.
pub fn version_key(version: &str) -> Option<(u64, u64, u64, u64)> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let (semantic, build) = version.split_once('+').unwrap_or((version, "0"));
    let mut parts = semantic.split('.').map(|part| part.parse::<u64>().ok());
    let major = parts.next()??;
    let minor = parts.next()??;
    let patch = parts.next()??;
    if parts.next().is_some() {
        return None;
    }
    let commits = build.split('.').next()?.parse().ok()?;
    Some((major, minor, patch, commits))
}

/// Whether `incoming` is a later version than `current`. `None` when either is not a Ferry
/// version.
pub fn is_newer(incoming: &str, current: &str) -> Option<bool> {
    Some(version_key(incoming)? > version_key(current)?)
}

#[cfg(test)]
#[path = "ferry_releases_tests.rs"]
mod tests;
