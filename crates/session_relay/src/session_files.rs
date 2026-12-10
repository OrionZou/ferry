//! Files that viewers hand to the sharer of a session: a viewer who may type into the session
//! (in the browser) uploads files to the private `session-files` bucket and tells the sharer on
//! its private line ([`crate::wire::ViewerFrame::Files`]). The sharer's host checks that the
//! viewer may still type, and passes the files on to the sharer's app ([`Handover`]), which
//! downloads them, puts their paths into the session, removes them from the bucket and
//! answers the viewer ([`Reply`]).
//!
//! An object is `<session id>/<uploader's user id>/<key>`, where the key is an ASCII name the
//! viewer picked; the file's own name comes with the request. See the backend's migrations for
//! who may do what.

use anyhow::bail;
use serde::{Deserialize, Serialize};
use serde_json::json;
use session_sharing_protocol::common::ParticipantId;

use crate::backend::Backend;
use crate::clipboard::{encode, StorageRequest};

/// The storage bucket of the files.
const BUCKET: &str = "session-files";

/// The most files one request hands over, as the bucket holds at most this many per session.
pub const MAX_FILES: usize = 20;

/// A file a viewer put into the bucket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedFile {
    /// The object's last path segment.
    pub key: String,
    /// The file's name on the viewer's computer.
    pub name: String,
}

/// Files a viewer who may type into the session handed to the sharer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handover {
    /// The session the files were handed to, which names their folder in the bucket.
    pub session_id: String,
    /// The account that uploaded them, which owns their folder in the bucket.
    pub user_id: String,
    /// The connection to answer.
    pub conn: String,
    /// The viewer as the session's participants know it.
    pub participant_id: ParticipantId,
    pub files: Vec<HandedFile>,
}

/// What became of handed files, as the viewer is told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// The files arrived. Their paths, as typed into the session: when `typed`, the sharer
    /// has typed them into the program that runs; otherwise they go into the viewer's command.
    Pasted { paths: Vec<String>, typed: bool },
    /// Nothing arrived, with the reason in the sharer's words.
    Failed { error: String },
}

/// The sharer's answer to a [`Handover`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub user_id: String,
    pub conn: String,
    pub outcome: Outcome,
}

/// Whether `files` is a request worth passing on: some files, not too many, and keys that are
/// plain names.
pub fn check_files(files: &[HandedFile]) -> anyhow::Result<()> {
    if files.is_empty() || files.len() > MAX_FILES {
        bail!("a request hands over between 1 and {MAX_FILES} files");
    }
    for file in files {
        let key_ok = (1..=100).contains(&file.key.len())
            && file
                .key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
            && !file.key.starts_with('.');
        if !key_ok {
            bail!("{:?} is not a key of a handed file", file.key);
        }
    }
    Ok(())
}

fn object_path(session_id: &str, user_id: &str, key: &str) -> String {
    format!("{}/{}/{}", encode(session_id), encode(user_id), encode(key))
}

impl Backend {
    /// The contents of a file handed to the session `session_id` by `user_id`.
    pub async fn download_session_file(
        &self,
        session_id: &str,
        user_id: &str,
        key: &str,
    ) -> anyhow::Result<Vec<u8>> {
        self.storage(
            BUCKET,
            StorageRequest::Download {
                path: object_path(session_id, user_id, key),
            },
        )
        .await
    }

    /// Removes files handed to the session `session_id` by `user_id`.
    pub async fn remove_session_files(
        &self,
        session_id: &str,
        user_id: &str,
        keys: &[String],
    ) -> anyhow::Result<()> {
        // Object names as stored, not URL-encoded: they go in the body.
        let prefixes: Vec<String> = keys
            .iter()
            .map(|key| format!("{session_id}/{user_id}/{key}"))
            .collect();
        self.storage(
            BUCKET,
            StorageRequest::Delete(json!({ "prefixes": prefixes })),
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
#[path = "session_files_tests.rs"]
mod tests;
