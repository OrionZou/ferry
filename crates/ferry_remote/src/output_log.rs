//! The output a session keeps for clients that reconnect or attach later.

use std::collections::VecDeque;
use std::sync::Arc;

use secret_redact::Redactor;

use crate::skip::Scanner;

/// How far back output already kept is looked at again for secrets when more arrives, so
/// that one split between two reads is still found.
const REDACT_OVERLAP: usize = 4096;

/// The most recent output of a session, addressed by its offset from the session's start.
#[derive(Clone)]
pub struct OutputLog {
    /// The offset of the first byte still kept.
    start: u64,
    data: VecDeque<u8>,
    capacity: usize,
    /// What the output no longer kept did to the terminal's state, for clients that were so
    /// far behind that they skip it (see [`crate::skip`]).
    evicted: Scanner,
    /// Masks secrets in the output as it is kept, when the daemon's settings say to.
    redactor: Option<Arc<Redactor>>,
    /// The offset up to which the output has been looked at for secrets.
    scanned: u64,
}

impl OutputLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            start: 0,
            data: VecDeque::new(),
            capacity,
            evicted: Scanner::new(0, false),
            redactor: None,
            scanned: 0,
        }
    }

    /// Masks secrets in what is kept from now on (see [`secret_redact`]): history, the output
    /// sent to clients that attach or catch up later, and session previews show them masked.
    /// Masking keeps lengths, so offsets stay valid.
    pub fn with_redactor(mut self, redactor: Option<Arc<Redactor>>) -> Self {
        self.redactor = redactor;
        self
    }

    /// The offset of the first byte still kept.
    pub fn start(&self) -> u64 {
        self.start
    }

    /// The offset the next byte of output will have.
    pub fn end(&self) -> u64 {
        self.start + self.data.len() as u64
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.data.extend(bytes);
        self.redact_new_output();
        let excess = self.data.len().saturating_sub(self.capacity);
        if excess > 0 {
            let (front, back) = self.data.as_slices();
            let from_front = excess.min(front.len());
            self.evicted.feed_all(&front[..from_front]);
            self.evicted.feed_all(&back[..excess - from_front]);
            self.data.drain(..excess);
            self.start += excess as u64;
        }
    }

    /// Looks for secrets in the output added since the last time, and a little before it.
    fn redact_new_output(&mut self) {
        let end = self.end();
        if let Some(redactor) = &self.redactor {
            let from = self
                .scanned
                .saturating_sub(REDACT_OVERLAP as u64)
                .max(self.start);
            let skip = (from - self.start) as usize;
            let mut window: Vec<u8> = self.data.range(skip..).copied().collect();
            if redactor.redact_terminal(&mut window) > 0 {
                for (slot, byte) in self.data.range_mut(skip..).zip(window) {
                    *slot = byte;
                }
            }
        }
        self.scanned = end;
    }

    /// The kept output from `offset` on. Returns the offset it actually starts at, which is
    /// later than `offset` when that part is no longer kept, and the bytes.
    pub fn read_from(&self, offset: u64) -> (u64, Vec<u8>) {
        self.read_range(offset, usize::MAX)
    }

    /// The state changes of the output no longer kept.
    pub fn evicted(&self) -> &Scanner {
        &self.evicted
    }

    /// Like [`Self::read_from`], but at most `max_len` bytes.
    pub fn read_range(&self, offset: u64, max_len: usize) -> (u64, Vec<u8>) {
        let from = offset.clamp(self.start, self.end());
        let skip = (from - self.start) as usize;
        let len = (self.data.len() - skip).min(max_len);
        let (front, back) = self.data.as_slices();
        let mut bytes = Vec::with_capacity(len);
        let end = skip + len;
        if skip < front.len() {
            bytes.extend_from_slice(&front[skip..end.min(front.len())]);
        }
        if end > front.len() {
            bytes.extend_from_slice(&back[skip.saturating_sub(front.len())..end - front.len()]);
        }
        (from, bytes)
    }
}

#[cfg(test)]
#[path = "output_log_tests.rs"]
mod tests;
