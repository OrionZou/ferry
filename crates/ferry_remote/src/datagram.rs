//! Packets of the UDP transport (see [`crate::udp_client`] and [`crate::udp_server`]).
//!
//! The SSH connection hands the client a channel id and a random key. After that, client and
//! daemon exchange datagrams directly:
//!
//! ```text
//! channel id (u32 LE) | sequence number (48 bits LE) | ChaCha20-Poly1305(body), 16-byte tag
//! ```
//!
//! The first 10 bytes are authenticated too. (Typing sends many small packets, so the header
//! is kept short.) The nonce is the direction and the sequence
//! number, so each side numbers its own packets and never reuses a nonce. A packet proves it
//! comes from the holder of the key wherever it comes from, which is what lets a client move
//! between networks: the daemon answers the address of the newest authentic packet.
//!
//! Bodies mirror the SSH protocol's offsets. The client reports how much output it has and
//! carries input from an offset; the daemon reports how much input it has and carries a
//! segment of output, `[start, end)` of the session's output. A skip segment stands for a
//! stretch of output the client chose not to wait for (see [`crate::skip`]): its payload
//! replaces those bytes.

use std::io;

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

pub const KEY_LEN: usize = 32;
const HEADER_LEN: usize = 10;
const CHANNEL_LEN: usize = 4;
const SEQ_LEN: usize = 6;

/// Sequence numbers stay below this: they are sent in 48 bits.
pub const MAX_SEQ: u64 = (1 << 48) - 1;
const TAG_LEN: usize = 16;

/// The largest datagram either side sends. Below the IPv6 minimum MTU with room for headers.
pub const MAX_DATAGRAM: usize = 1200;

/// The most payload bytes a segment carries, leaving room for the rest of the packet.
pub const MAX_SEGMENT_PAYLOAD: usize = 1080;

/// The most input bytes a client packet carries.
pub const MAX_INPUT_PAYLOAD: usize = 1000;

/// The sequence number of the daemon's plain answer to a packet for a channel it does not
/// know, so that the client can attach again over SSH without waiting.
const UNKNOWN_CHANNEL_SEQ: u64 = MAX_SEQ;

/// Which way a packet goes; part of the nonce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    ToServer,
    ToClient,
}

impl Direction {
    fn nonce(self, seq: u64) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(
            &match self {
                Direction::ToServer => 0u32,
                Direction::ToClient => 1u32,
            }
            .to_le_bytes(),
        );
        nonce[4..].copy_from_slice(&seq.to_le_bytes());
        nonce
    }
}

/// A channel's key, shared over SSH.
#[derive(Clone)]
pub struct ChannelKey(ChaCha20Poly1305);

impl ChannelKey {
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        (bytes.len() == KEY_LEN).then(|| Self(ChaCha20Poly1305::new(Key::from_slice(bytes))))
    }

    /// Seals `body` as packet `seq` of `channel` going `direction`.
    pub fn seal(&self, channel: u64, seq: u64, direction: Direction, body: &[u8]) -> Vec<u8> {
        let mut packet = Vec::with_capacity(HEADER_LEN + body.len() + TAG_LEN);
        write_header(&mut packet, channel, seq);
        let sealed = self
            .0
            .encrypt(
                Nonce::from_slice(&direction.nonce(seq)),
                Payload {
                    msg: body,
                    aad: &packet[..HEADER_LEN],
                },
            )
            .expect("sealing does not fail");
        packet.extend_from_slice(&sealed);
        packet
    }

    /// Opens a packet going `direction`. Returns its sequence number and body, or `None` when
    /// it is not authentic.
    pub fn open(&self, direction: Direction, packet: &[u8]) -> Option<(u64, Vec<u8>)> {
        if packet.len() < HEADER_LEN + TAG_LEN {
            return None;
        }
        let seq = read_seq(packet);
        let body = self
            .0
            .decrypt(
                Nonce::from_slice(&direction.nonce(seq)),
                Payload {
                    msg: &packet[HEADER_LEN..],
                    aad: &packet[..HEADER_LEN],
                },
            )
            .ok()?;
        Some((seq, body))
    }
}

/// Fills `buffer` from the system's random source.
pub fn random_bytes(buffer: &mut [u8]) -> io::Result<()> {
    getrandom::getrandom(buffer).map_err(|error| io::Error::other(error.to_string()))
}

fn write_header(packet: &mut Vec<u8>, channel: u64, seq: u64) {
    debug_assert!(channel <= u64::from(u32::MAX) && seq <= MAX_SEQ);
    packet.extend_from_slice(&channel.to_le_bytes()[..CHANNEL_LEN]);
    packet.extend_from_slice(&seq.to_le_bytes()[..SEQ_LEN]);
}

fn read_seq(packet: &[u8]) -> u64 {
    let mut bytes = [0u8; 8];
    bytes[..SEQ_LEN].copy_from_slice(&packet[CHANNEL_LEN..HEADER_LEN]);
    u64::from_le_bytes(bytes)
}

/// The channel a packet is for, read from its unauthenticated header.
pub fn channel_of(packet: &[u8]) -> Option<u64> {
    (packet.len() >= HEADER_LEN).then(|| {
        u64::from(u32::from_le_bytes(
            packet[..CHANNEL_LEN].try_into().unwrap(),
        ))
    })
}

/// The daemon's answer to a packet for `channel`, which it does not know.
pub fn unknown_channel_reply(channel: u64) -> Vec<u8> {
    let mut packet = Vec::with_capacity(HEADER_LEN);
    write_header(&mut packet, channel, UNKNOWN_CHANNEL_SEQ);
    packet
}

/// Whether `packet` says that the daemon does not know `channel`. Anyone could send it, so
/// it only ever makes the client attach again over SSH, which it may do anyway.
pub fn is_unknown_channel_reply(packet: &[u8], channel: u64) -> bool {
    packet.len() == HEADER_LEN && packet == unknown_channel_reply(channel)
}

/// Timestamps for measuring the round trip: the sender's clock in milliseconds, and the last
/// timestamp it received with how long ago that was.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub ts: u32,
    pub echo_ts: Option<u32>,
    pub echo_delay_ms: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClientPacket {
    pub timing: Timing,
    /// The offset of the first output byte the client does not have.
    pub output_received: u64,
    /// Ranges `[start, end)` of output past `output_received` the client already has.
    pub sacks: Vec<(u64, u64)>,
    pub cols: u16,
    pub rows: u16,
    pub input_offset: u64,
    pub input: Vec<u8>,
    /// The client wants an answer at once: it is checking that the link works.
    pub want_reply: bool,
    /// The client shows predicted echoes it cannot confirm from the output alone, so it wants
    /// each new [`EchoAck`] even when no output comes with it.
    pub wants_echo: bool,
    /// How many times the user turned to this client, when the daemon agreed to
    /// [`crate::protocol::feature::FOCUS`]: a higher count than before makes the session take
    /// this client's size.
    pub focus: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// The output this segment covers.
    pub start: u64,
    pub end: u64,
    /// The payload replaces the output `[start, end)` instead of being it.
    pub skip: bool,
    /// The payload is deflated.
    pub deflated: bool,
    pub payload: Vec<u8>,
}

impl Segment {
    /// A segment of `data`, the output from `start` on, deflated when that makes it smaller.
    pub fn output(start: u64, data: &[u8]) -> Self {
        let mut segment = Self {
            start,
            end: start + data.len() as u64,
            skip: false,
            deflated: false,
            payload: data.to_vec(),
        };
        segment.deflate_if_smaller();
        segment
    }

    /// A segment of as much of `data` (the output from `start` on) as fits in
    /// `max_payload` bytes, deflated or not.
    pub fn fit(start: u64, data: &[u8], max_payload: usize) -> Self {
        let raw = |len: usize| Self {
            start,
            end: start + len as u64,
            skip: false,
            deflated: false,
            payload: data[..len].to_vec(),
        };
        if data.len() <= 64 {
            return raw(data.len());
        }
        let mut len = data.len();
        for _ in 0..3 {
            let deflated = miniz_oxide::deflate::compress_to_vec(&data[..len], 1);
            if deflated.len() <= max_payload && deflated.len() < len {
                return Self {
                    start,
                    end: start + len as u64,
                    skip: false,
                    deflated: true,
                    payload: deflated,
                };
            }
            if deflated.len() >= len || len <= max_payload {
                // Does not compress: as much as fits as it is.
                break;
            }
            // Aim a little below the limit, judging by how well this part compressed.
            len = ((len as f64 * max_payload as f64 * 0.9 / deflated.len() as f64) as usize)
                .clamp(max_payload.min(data.len()), len - 1);
        }
        raw(max_payload.min(data.len()))
    }

    pub fn skip(start: u64, end: u64, replacement: &[u8]) -> Self {
        let mut segment = Self {
            start,
            end,
            skip: true,
            deflated: false,
            payload: replacement.to_vec(),
        };
        segment.deflate_if_smaller();
        segment
    }

    fn deflate_if_smaller(&mut self) {
        if self.payload.len() < 64 {
            return;
        }
        let deflated = miniz_oxide::deflate::compress_to_vec(&self.payload, 1);
        if deflated.len() < self.payload.len() {
            self.payload = deflated;
            self.deflated = true;
        }
    }

    /// The bytes the segment carries, inflated.
    pub fn data(&self) -> Option<Vec<u8>> {
        if !self.deflated {
            return Some(self.payload.clone());
        }
        let limit = if self.skip {
            1 << 20
        } else {
            usize::try_from(self.end - self.start).ok()?
        };
        miniz_oxide::inflate::decompress_to_vec_with_limit(&self.payload, limit).ok()
    }
}

/// How the output a client has relates to the input it sent: output up to `output` was
/// produced at least a moment after the session received input up to `input`. A client that
/// predicts echoes checks its predictions for that input once it has that output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EchoAck {
    pub input: u64,
    pub output: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerPacket {
    pub timing: Timing,
    /// How many input bytes of this client the session has received.
    pub input_received: u64,
    pub echo: EchoAck,
    /// The session ended with this code, after this much output.
    pub exit: Option<(i32, u64)>,
    /// For clients that receive files ([`crate::protocol::feature::INBOX`]): grows each time
    /// files wait in the outbox for the client. Carried by every packet, so that no loss can
    /// hide it.
    pub outbox: Option<u64>,
    pub segment: Option<Segment>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Client(ClientPacket),
    Server(ServerPacket),
    /// The client detached.
    Close,
}

mod kind {
    pub const CLIENT: u8 = 1;
    pub const SERVER: u8 = 2;
    pub const CLOSE: u8 = 3;
}

const HAS_ECHO_TS: u8 = 1;
const HAS_EXIT: u8 = 1 << 1;
const HAS_SEGMENT: u8 = 1 << 2;
const SEGMENT_SKIP: u8 = 1 << 3;
const SEGMENT_DEFLATED: u8 = 1 << 4;
/// A server packet carries the outbox count (only to clients that agreed to it).
const HAS_OUTBOX: u8 = 1 << 5;
const WANT_REPLY: u8 = 1 << 5;
const WANTS_ECHO: u8 = 1 << 6;
/// A client packet carries a focus count (only to daemons that agreed to it).
const HAS_FOCUS: u8 = 1 << 7;

/// The most acknowledged ranges a client packet carries.
pub const MAX_SACKS: usize = 16;

impl Body {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(MAX_DATAGRAM);
        match self {
            Body::Client(packet) => {
                out.push(kind::CLIENT);
                let mut flags = 0;
                if packet.timing.echo_ts.is_some() {
                    flags |= HAS_ECHO_TS;
                }
                if packet.want_reply {
                    flags |= WANT_REPLY;
                }
                if packet.wants_echo {
                    flags |= WANTS_ECHO;
                }
                if packet.focus.is_some() {
                    flags |= HAS_FOCUS;
                }
                out.push(flags);
                put_timing(&mut out, &packet.timing);
                put_varint(&mut out, packet.output_received);
                let sacks = &packet.sacks[..packet.sacks.len().min(MAX_SACKS)];
                out.push(sacks.len() as u8);
                for (start, end) in sacks {
                    // Relative to what the client has, and to each range's start.
                    put_varint(&mut out, start.saturating_sub(packet.output_received));
                    put_varint(&mut out, end.saturating_sub(*start));
                }
                put_varint(&mut out, u64::from(packet.cols));
                put_varint(&mut out, u64::from(packet.rows));
                if let Some(focus) = packet.focus {
                    put_varint(&mut out, u64::from(focus));
                }
                put_varint(&mut out, packet.input_offset);
                out.extend_from_slice(&packet.input);
            }
            Body::Server(packet) => {
                out.push(kind::SERVER);
                let mut flags = 0;
                if packet.timing.echo_ts.is_some() {
                    flags |= HAS_ECHO_TS;
                }
                if packet.exit.is_some() {
                    flags |= HAS_EXIT;
                }
                if packet.outbox.is_some() {
                    flags |= HAS_OUTBOX;
                }
                if let Some(segment) = &packet.segment {
                    flags |= HAS_SEGMENT;
                    if segment.skip {
                        flags |= SEGMENT_SKIP;
                    }
                    if segment.deflated {
                        flags |= SEGMENT_DEFLATED;
                    }
                }
                out.push(flags);
                put_timing(&mut out, &packet.timing);
                put_varint(&mut out, packet.input_received);
                put_varint(&mut out, packet.echo.input);
                put_varint(&mut out, packet.echo.output);
                if let Some((code, end)) = packet.exit {
                    out.extend_from_slice(&code.to_le_bytes());
                    put_varint(&mut out, end);
                }
                if let Some(outbox) = packet.outbox {
                    put_varint(&mut out, outbox);
                }
                if let Some(segment) = &packet.segment {
                    put_varint(&mut out, segment.start);
                    put_varint(&mut out, segment.end - segment.start);
                    out.extend_from_slice(&segment.payload);
                }
            }
            Body::Close => out.push(kind::CLOSE),
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader(bytes);
        match reader.u8()? {
            kind::CLIENT => {
                let flags = reader.u8()?;
                let timing = reader.timing(flags)?;
                let output_received = reader.varint()?;
                let count = reader.u8()? as usize;
                if count > MAX_SACKS {
                    return None;
                }
                let mut sacks = Vec::with_capacity(count);
                for _ in 0..count {
                    let start = output_received.checked_add(reader.varint()?)?;
                    let len = reader.varint()?;
                    sacks.push((start, start.checked_add(len)?));
                }
                let cols = u16::try_from(reader.varint()?).ok()?;
                let rows = u16::try_from(reader.varint()?).ok()?;
                let focus = if flags & HAS_FOCUS != 0 {
                    Some(u32::try_from(reader.varint()?).ok()?)
                } else {
                    None
                };
                Some(Body::Client(ClientPacket {
                    timing,
                    output_received,
                    sacks,
                    cols,
                    rows,
                    focus,
                    input_offset: reader.varint()?,
                    input: reader.rest(),
                    want_reply: flags & WANT_REPLY != 0,
                    wants_echo: flags & WANTS_ECHO != 0,
                }))
            }
            kind::SERVER => {
                let flags = reader.u8()?;
                let timing = reader.timing(flags)?;
                let input_received = reader.varint()?;
                let echo = EchoAck {
                    input: reader.varint()?,
                    output: reader.varint()?,
                };
                let exit = if flags & HAS_EXIT != 0 {
                    Some((reader.i32()?, reader.varint()?))
                } else {
                    None
                };
                let outbox = if flags & HAS_OUTBOX != 0 {
                    Some(reader.varint()?)
                } else {
                    None
                };
                let segment = if flags & HAS_SEGMENT != 0 {
                    let start = reader.varint()?;
                    let end = start.checked_add(reader.varint()?)?;
                    Some(Segment {
                        start,
                        end,
                        skip: flags & SEGMENT_SKIP != 0,
                        deflated: flags & SEGMENT_DEFLATED != 0,
                        payload: reader.rest(),
                    })
                } else {
                    None
                };
                Some(Body::Server(ServerPacket {
                    timing,
                    input_received,
                    echo,
                    exit,
                    outbox,
                    segment,
                }))
            }
            kind::CLOSE => Some(Body::Close),
            _ => None,
        }
    }
}

/// LEB128: seven bits a byte, low bits first.
fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn put_timing(out: &mut Vec<u8>, timing: &Timing) {
    out.extend_from_slice(&timing.ts.to_le_bytes());
    if let Some(echo) = timing.echo_ts {
        out.extend_from_slice(&echo.to_le_bytes());
        out.extend_from_slice(&timing.echo_delay_ms.to_le_bytes());
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        if self.0.len() < N {
            return None;
        }
        let (head, rest) = self.0.split_at(N);
        self.0 = rest;
        head.try_into().ok()
    }

    fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    fn varint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7f).checked_shl(shift)?;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }

    fn i32(&mut self) -> Option<i32> {
        self.take().map(i32::from_le_bytes)
    }

    fn timing(&mut self, flags: u8) -> Option<Timing> {
        let ts = self.u32()?;
        if flags & HAS_ECHO_TS != 0 {
            Some(Timing {
                ts,
                echo_ts: Some(self.u32()?),
                echo_delay_ms: self.u16()?,
            })
        } else {
            Some(Timing {
                ts,
                echo_ts: None,
                echo_delay_ms: 0,
            })
        }
    }

    fn rest(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0).to_vec()
    }
}

/// Round-trip time estimate, as TCP keeps it (RFC 6298), from timestamp echoes, with the
/// least round trip of the last ten to twenty seconds for telling queueing from distance.
#[derive(Clone, Copy, Debug)]
pub struct RttEstimator {
    srtt_ms: f64,
    rttvar_ms: f64,
    /// The least sample of the current and the previous ten-second window.
    window_min_ms: f64,
    previous_min_ms: f64,
    window_started_ms: u32,
    has_sample: bool,
    /// The latest samples, for the least of the last few: jitter does not raise it, a queue
    /// does.
    recent: [f64; RECENT_SAMPLES],
    recent_next: usize,
}

const RECENT_SAMPLES: usize = 8;

impl Default for RttEstimator {
    fn default() -> Self {
        Self {
            srtt_ms: 300.0,
            rttvar_ms: 150.0,
            window_min_ms: f64::MAX,
            previous_min_ms: f64::MAX,
            window_started_ms: 0,
            has_sample: false,
            recent: [f64::MAX; RECENT_SAMPLES],
            recent_next: 0,
        }
    }
}

impl RttEstimator {
    /// Takes a timing received at `now_ms` (our clock) and returns the round trip it shows.
    pub fn observe(&mut self, timing: &Timing, now_ms: u32) -> Option<f64> {
        let echo = timing.echo_ts?;
        let elapsed = now_ms.wrapping_sub(echo);
        // A wrapped or absurd value is not a sample.
        if elapsed > 60_000 {
            return None;
        }
        let sample = f64::from(elapsed.saturating_sub(u32::from(timing.echo_delay_ms))).max(0.1);
        self.add_sample(sample, now_ms);
        Some(sample)
    }

    pub fn add_sample(&mut self, sample: f64, now_ms: u32) {
        if self.has_sample {
            self.rttvar_ms = 0.75 * self.rttvar_ms + 0.25 * (self.srtt_ms - sample).abs();
            self.srtt_ms = 0.875 * self.srtt_ms + 0.125 * sample;
        } else {
            self.srtt_ms = sample;
            self.rttvar_ms = sample / 2.0;
            self.has_sample = true;
            self.window_started_ms = now_ms;
        }
        if now_ms.wrapping_sub(self.window_started_ms) > 10_000 {
            self.previous_min_ms = self.window_min_ms;
            self.window_min_ms = f64::MAX;
            self.window_started_ms = now_ms;
        }
        self.window_min_ms = self.window_min_ms.min(sample);
        self.recent[self.recent_next] = sample;
        self.recent_next = (self.recent_next + 1) % RECENT_SAMPLES;
    }

    /// How much longer round trips are now than the path's least: the least of the last few
    /// samples over the least of the last ten to twenty seconds. Unlike the smoothed round
    /// trip, jitter hardly moves it; a queue does.
    pub fn queueing_ms(&self) -> f64 {
        let recent = self.recent.iter().copied().fold(f64::MAX, f64::min);
        if !self.has_sample || recent == f64::MAX {
            return 0.0;
        }
        (recent - self.min_ms()).max(0.0)
    }

    /// How much queueing counts as a queue building up rather than noise.
    pub fn queueing_threshold_ms(&self) -> f64 {
        (0.3 * self.min_ms()).max(2.0 * self.rttvar_ms).max(25.0)
    }

    pub fn has_sample(&self) -> bool {
        self.has_sample
    }

    pub fn srtt_ms(&self) -> f64 {
        self.srtt_ms
    }

    pub fn rttvar_ms(&self) -> f64 {
        self.rttvar_ms
    }

    pub fn min_ms(&self) -> f64 {
        if self.has_sample {
            self.window_min_ms.min(self.previous_min_ms)
        } else {
            self.srtt_ms
        }
    }

    /// How long to wait for an answer before sending again: never more than a second, so
    /// that a link that comes back is noticed quickly, unlike TCP's doubling timeouts.
    pub fn rto_ms(&self, extra_ms: f64) -> f64 {
        (self.srtt_ms + 4.0 * self.rttvar_ms + extra_ms).clamp(40.0, 1000.0)
    }
}

/// A millisecond clock for timestamps, from when the process first asked.
pub fn now_ms() -> u32 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u32
}

#[cfg(test)]
#[path = "datagram_tests.rs"]
mod tests;
