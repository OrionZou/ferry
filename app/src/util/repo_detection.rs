//! Helpers for constructing repo detection calls from view contexts.
//!
//! The core detection logic lives on
//! [`DetectedRepositories::detect_possible_git_repo`]. This module provides
//! a thin convenience layer on top of it.

use std::future::Future;

use futures::future::ready;
#[cfg(not(target_family = "wasm"))]
use repo_metadata::repositories::DetectedRepositories;
use repo_metadata::repositories::RepoDetectionSource;
use warp_util::local_or_remote_path::LocalOrRemotePath;
#[cfg(not(target_family = "wasm"))]
use warpui::SingletonEntity;
use warpui::{View, ViewContext};

/// Describes whether the active session is local or remote.
pub enum RepoDetectionSessionType {
    /// A local terminal session — repo detection runs on the local filesystem.
    Local,
    /// A remote SSH session, whose repositories are not detected.
    Remote,
}

/// Detects the git repository root for the given working directory.
///
/// Delegates to [`DetectedRepositories::detect_possible_git_repo`] for local
/// sessions; remote sessions resolve to `None`.
#[cfg(not(target_family = "wasm"))]
pub fn detect_possible_git_repo<V: View>(
    session_type: RepoDetectionSessionType,
    active_directory: &str,
    source: RepoDetectionSource,
    ctx: &mut ViewContext<V>,
) -> impl Future<Output = Option<LocalOrRemotePath>> {
    // For remote sessions, pass a future that resolves to None immediately —
    // this avoids falling through to local detection, which would misclassify
    // a remote CWD as a local repo if the same absolute path happens to exist
    // locally.
    let remote_detect = match session_type {
        RepoDetectionSessionType::Local => None,
        RepoDetectionSessionType::Remote => Some(ready(None)),
    };

    DetectedRepositories::handle(ctx).update(ctx, |repos, ctx| {
        repos.detect_possible_git_repo(active_directory, source, remote_detect, ctx)
    })
}

/// Repository detection is not available in WASM builds because
/// `DetectedRepositories` is not registered there.
#[cfg(target_family = "wasm")]
pub fn detect_possible_git_repo<V: View>(
    _session_type: RepoDetectionSessionType,
    _active_directory: &str,
    _source: RepoDetectionSource,
    _ctx: &mut ViewContext<V>,
) -> impl Future<Output = Option<LocalOrRemotePath>> {
    ready(None)
}
