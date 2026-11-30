//! The output a session keeps for clients that reconnect or attach later.

use std::collections::VecDeque;

/// The most recent output of a session, addressed by its offset from the session's start.
pub struct OutputLog {
    /// The offset of the first byte still kept.
    start: u64,
    data: VecDeque<u8>,
    capacity: usize,
}

impl OutputLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            start: 0,
            data: VecDeque::new(),
            capacity,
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
            self.data.drain(..excess);
            self.start += excess as u64;
        }
    }

    /// The kept output from `offset` on. Returns the offset it actually starts at, which is
    /// later than `offset` when that part is no longer kept, and the bytes.
    pub fn read_from(&self, offset: u64) -> (u64, Vec<u8>) {
        let from = offset.clamp(self.start, self.end());
        let skip = (from - self.start) as usize;
        (from, self.data.iter().skip(skip).copied().collect())
    }
}

#[cfg(test)]
#[path = "output_log_tests.rs"]
mod tests;
