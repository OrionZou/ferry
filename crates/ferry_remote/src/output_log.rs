//! The output a session keeps for clients that reconnect or attach later.

use std::collections::VecDeque;

use crate::skip::Scanner;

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
}

impl OutputLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            start: 0,
            data: VecDeque::new(),
            capacity,
            evicted: Scanner::new(0, false),
        }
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
