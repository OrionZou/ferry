//! What travels over a session's Realtime channels.
//!
//! The session-sharing protocol's own messages are JSON and can be large: the scrollback a
//! viewer receives when joining runs to megabytes, and bytes are encoded as arrays of
//! numbers. Realtime limits the size of a broadcast, so every message is compressed and
//! split into chunks that are put back together on the other side.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};

use anyhow::{bail, Context as _};
use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use session_sharing_protocol::common::OrderedTerminalEvent;
use session_sharing_protocol::viewer::{DownstreamMessage, UpstreamMessage};

use crate::session_files::{HandedFile, Outcome};

/// The broadcast event that carries frames from the sharer to viewers.
pub const DOWN_EVENT: &str = "down";

/// The broadcast event that carries frames from a viewer to the sharer.
pub const UP_EVENT: &str = "up";

/// Largest number of base64 characters in one chunk. Realtime rejects broadcasts above
/// 256 KB on the free plan; this leaves ample room for the envelope around the chunk.
const MAX_CHUNK_LEN: usize = 96 * 1024;

/// A message is refused if it inflates to more than this, so that a peer cannot make the
/// app allocate without bound.
const MAX_MESSAGE_LEN: u64 = 256 * 1024 * 1024;

/// A message is refused if it claims more chunks than this.
const MAX_CHUNKS: u32 = 8192;

/// How many partly received messages are kept per sender before the oldest is dropped.
const MAX_PARTIAL_MESSAGES: usize = 8;

/// The name of a session's main channel, on which the sharer broadcasts to every viewer.
pub fn main_topic(session_id: &str) -> String {
    format!("session:{session_id}")
}

/// The name of the private line between the sharer and the viewer with `user_id`.
pub fn line_topic(session_id: &str, user_id: &str) -> String {
    format!("session:{session_id}:u:{user_id}")
}

/// What the sharer sends to viewers.
#[derive(Serialize, Deserialize)]
pub enum HostFrame {
    /// A protocol message other than a terminal event.
    Message {
        /// Position of this frame among everything the sharer has sent.
        seq: u64,
        message: Box<DownstreamMessage>,
    },
    /// Terminal events, in order and without gaps between them.
    Events {
        seq: u64,
        events: Vec<OrderedTerminalEvent>,
    },
    /// Sent regularly while the session is live, so that a viewer notices when it has missed
    /// the most recent events.
    Heartbeat {
        seq: u64,
        latest_event_no: Option<usize>,
    },
    /// What became of the files this viewer handed over ([`ViewerFrame::Files`]).
    FilesPasted { seq: u64, outcome: Outcome },
}

/// What a viewer sends to the sharer.
#[derive(Serialize, Deserialize)]
pub enum ViewerFrame {
    /// A protocol message.
    Message(Box<UpstreamMessage>),
    /// Asks the sharer to send the terminal events from `from` onwards again.
    Resend { from: usize },
    /// The viewer is leaving the session.
    Leave,
    /// The viewer put these files into the session's folder of the `session-files` bucket
    /// for the sharer to paste into the session (see [`crate::session_files`]).
    Files { files: Vec<HandedFile> },
}

/// One piece of a compressed frame.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Chunk {
    /// Identifies the frame among those from the same sender.
    pub id: u64,
    /// Index of this chunk within the frame.
    pub i: u32,
    /// Number of chunks in the frame.
    pub n: u32,
    /// The chunk's share of the base64-encoded, deflated JSON of the frame.
    pub z: String,
}

/// A chunk on a private line, where one user may have several windows connected.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LineChunk {
    /// The connection that sent the chunk or that it is meant for. `None` addresses every
    /// connection of the line's user.
    pub conn: Option<String>,
    #[serde(flatten)]
    pub chunk: Chunk,
}

/// Compresses `frame` and splits it into chunks.
pub fn encode<T: Serialize>(id: u64, frame: &T) -> anyhow::Result<Vec<Chunk>> {
    let json = serde_json::to_vec(frame).context("failed to serialize a session frame")?;
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(&json)?;
    let encoded = STANDARD_NO_PAD.encode(encoder.finish()?);

    let pieces: Vec<&str> = if encoded.is_empty() {
        vec![""]
    } else {
        // Base64 is ASCII, so any byte offset is a character boundary.
        (0..encoded.len())
            .step_by(MAX_CHUNK_LEN)
            .map(|start| &encoded[start..(start + MAX_CHUNK_LEN).min(encoded.len())])
            .collect()
    };
    let n = u32::try_from(pieces.len()).context("session frame is too large")?;
    Ok(pieces
        .into_iter()
        .zip(0u32..)
        .map(|(piece, i)| Chunk {
            id,
            i,
            n,
            z: piece.to_owned(),
        })
        .collect())
}

struct PartialMessage {
    id: u64,
    pieces: Vec<Option<String>>,
    missing: usize,
}

/// Puts the chunks from any number of senders back together into frames.
#[derive(Default)]
pub struct Reassembler {
    partial: HashMap<String, Vec<PartialMessage>>,
}

impl Reassembler {
    /// Adds a chunk from `sender`. Returns the frame once its last chunk has arrived.
    pub fn push<T: DeserializeOwned>(
        &mut self,
        sender: &str,
        chunk: Chunk,
    ) -> anyhow::Result<Option<T>> {
        if chunk.n == 0 || chunk.n > MAX_CHUNKS || chunk.i >= chunk.n {
            bail!("received a malformed session chunk");
        }
        if chunk.n == 1 {
            return decode(&chunk.z).map(Some);
        }

        let messages = self.partial.entry(sender.to_owned()).or_default();
        let position = match messages.iter().position(|message| message.id == chunk.id) {
            Some(position) => position,
            None => {
                if messages.len() >= MAX_PARTIAL_MESSAGES {
                    messages.remove(0);
                }
                messages.push(PartialMessage {
                    id: chunk.id,
                    pieces: vec![None; chunk.n as usize],
                    missing: chunk.n as usize,
                });
                messages.len() - 1
            }
        };
        let message = &mut messages[position];
        let Some(slot) = message.pieces.get_mut(chunk.i as usize) else {
            bail!("received a session chunk that does not fit its frame");
        };
        if slot.is_none() {
            message.missing -= 1;
        }
        *slot = Some(chunk.z);
        if message.missing > 0 {
            return Ok(None);
        }

        let message = messages.remove(position);
        let encoded: String = message.pieces.into_iter().flatten().collect();
        decode(&encoded).map(Some)
    }

    /// Forgets the partly received frames of `sender`.
    pub fn forget(&mut self, sender: &str) {
        self.partial.remove(sender);
    }
}

fn decode<T: DeserializeOwned>(encoded: &str) -> anyhow::Result<T> {
    let compressed = STANDARD_NO_PAD
        .decode(encoded)
        .context("session frame is not valid base64")?;
    let mut json = Vec::new();
    DeflateDecoder::new(compressed.as_slice())
        .take(MAX_MESSAGE_LEN + 1)
        .read_to_end(&mut json)
        .context("session frame could not be decompressed")?;
    if json.len() as u64 > MAX_MESSAGE_LEN {
        bail!("session frame is too large");
    }
    serde_json::from_slice(&json).context("session frame has an unexpected shape")
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
