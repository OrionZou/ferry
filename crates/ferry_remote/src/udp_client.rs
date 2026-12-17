//! The client's side of the UDP transport (see [`crate::datagram`] and
//! [`crate::udp_server`]).
//!
//! A [`UdpLink`] talks to one channel. It puts the daemon's segments back in order, says what
//! it has (including what arrived out of order), and sends input until the daemon confirms
//! it. When it stops hearing from the daemon while it expects to, it asks several times a
//! second, so that the session shows again within a fraction of a second of the network
//! coming back. It watches which local address reaches the daemon, and when that changes (a
//! new Wi-Fi network, a phone's hotspot) it moves to a new socket and says so at once.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::datagram::{
    is_unknown_channel_reply, now_ms, Body, ChannelKey, ClientPacket, Direction, RttEstimator,
    Segment, ServerPacket, Timing, MAX_INPUT_PAYLOAD, MAX_SACKS,
};

/// How often an idle client says it is still there.
const HEARTBEAT: Duration = Duration::from_secs(3);

/// While the daemon does not answer, how often the client asks: often at first, then less
/// the longer the silence lasts.
fn probe_interval(silence: Duration) -> Duration {
    match silence.as_secs() {
        0..600 => Duration::from_millis(100),
        _ => Duration::from_secs(1),
    }
}

/// How often a client that has not heard from the daemon yet asks.
const SETUP_INTERVAL: Duration = Duration::from_millis(200);

/// How often the client checks which local address reaches the daemon.
const ADDRESS_CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// While the daemon does not answer, the client moves to a new socket this often, in case a
/// NAT forgot the old one.
const REBIND_INTERVAL: Duration = Duration::from_secs(10);

/// How long an acknowledgement waits for a second segment to acknowledge with it.
const ACK_DELAY: Duration = Duration::from_millis(10);

/// The most input packets sent at once.
const MAX_INPUT_PACKETS: usize = 16;

/// Above this share of packets lost, the link counts as lossy.
const LOSSY: f64 = 0.01;

/// A link that lost a packet this recently still counts as lossy: at a loss rate of a few
/// percent the running estimate dips below [`LOSSY`] between losses, and a keystroke sent once
/// in such a dip waits a whole timeout when it is lost.
const LOSS_MEMORY: Duration = Duration::from_secs(60);

/// How long after an input packet its repeat goes, on a lossy link (see `UdpLink::repeat`).
const REPEAT_AFTER: Duration = Duration::from_millis(15);

/// Where the link's receiving thread passes what arrives; returns false once nobody listens.
pub type Deliver = Arc<dyn Fn(LinkEvent) -> bool + Send + Sync>;

/// What the link's receiving thread reports.
pub enum LinkEvent {
    /// A datagram arrived on the socket of `generation`.
    Datagram {
        generation: u64,
        from: SocketAddr,
        bytes: Vec<u8>,
    },
}

/// What the client tells the link about itself when it sends.
pub struct ClientState<'a> {
    /// The offset of the next output byte the client needs.
    pub next_output: u64,
    /// Input the daemon has not confirmed, starting at `input_offset`.
    pub input_offset: u64,
    pub unacked_input: &'a [u8],
    pub cols: u16,
    pub rows: u16,
    /// The client shows predicted echoes not confirmed yet.
    pub wants_echo: bool,
    /// How many times the user turned to this client, when the daemon agreed to
    /// [`crate::protocol::feature::FOCUS`].
    pub focus: Option<u32>,
}

/// What a datagram from the daemon brought.
pub enum Received {
    Packet(ServerPacket),
    /// The daemon does not know the channel (it was restarted, or forgot it).
    UnknownChannel,
}

pub struct UdpLink {
    pub channel: u64,
    key: ChannelKey,
    socket: Arc<UdpSocket>,
    generation: u64,
    deliver: Deliver,
    /// Addresses the daemon may be reached at, until one answers.
    candidates: Vec<SocketAddr>,
    server: Option<SocketAddr>,
    seq: u64,
    pub rtt: RttEstimator,
    peer_ts: Option<(u32, Instant)>,
    created: Instant,
    /// When an authentic packet last arrived.
    pub last_heard: Option<Instant>,
    /// When the link first asked the daemon for an answer (a heartbeat, a probe, input to
    /// confirm) that it has heard nothing since.
    asked_at: Option<Instant>,
    /// Since when the daemon has been silent although it should have said something (see
    /// [`Self::silence`]).
    silent_since: Option<Instant>,
    /// When output last arrived, and about how often it has been arriving.
    last_output: Option<Instant>,
    output_interval: Option<Duration>,
    last_sent: Option<Instant>,
    /// The output the last packet sent acknowledged, and when it went.
    last_ack: Option<(u64, Instant)>,
    /// Segments that arrived before the output they follow, by start.
    pending: BTreeMap<u64, Segment>,
    ack_due: Option<Instant>,
    unacked_segments: u32,
    /// Input sent up to here, and when input was last sent.
    input_sent_to: u64,
    input_sent_at: Option<Instant>,
    /// The most input the daemon has confirmed.
    pub input_received: u64,
    local_ip: Option<IpAddr>,
    last_address_check: Instant,
    last_rebind: Instant,
    /// The newest packet number from the daemon, for counting the ones lost on the way.
    newest_seq: u64,
    /// The share of the daemon's packets lost lately.
    loss_rate: f64,
    /// When a packet from the daemon was last found lost.
    last_loss: Option<Instant>,
    /// Input packets to send a second time, and when: on a lossy link a keystroke should not
    /// wait for a timeout because one packet was lost. Ctrl-C always goes twice.
    repeat: Vec<(Instant, Vec<u8>)>,
}

impl UdpLink {
    pub fn new(
        channel: u64,
        key: ChannelKey,
        candidates: Vec<SocketAddr>,
        generation: u64,
        deliver: Deliver,
    ) -> std::io::Result<Self> {
        let family_v6 = candidates.first().is_some_and(SocketAddr::is_ipv6);
        let socket = bind(family_v6, generation, &deliver)?;
        let now = Instant::now();
        let local_ip = candidates.first().and_then(|addr| local_ip_towards(*addr));
        Ok(Self {
            channel,
            key,
            socket,
            generation,
            deliver,
            candidates,
            server: None,
            seq: 0,
            rtt: RttEstimator::default(),
            peer_ts: None,
            created: now,
            last_heard: None,
            asked_at: None,
            silent_since: None,
            last_output: None,
            output_interval: None,
            last_sent: None,
            last_ack: None,
            pending: BTreeMap::new(),
            ack_due: Some(now),
            unacked_segments: 0,
            input_sent_to: 0,
            input_sent_at: None,
            input_received: 0,
            local_ip,
            last_address_check: now,
            last_rebind: now,
            newest_seq: 0,
            loss_rate: 0.0,
            last_loss: None,
            repeat: Vec::new(),
        })
    }

    /// Asks for a packet at the next poll, as after the terminal changed size.
    pub fn nudge(&mut self, now: Instant) {
        self.ack_due = Some(now);
    }

    /// How long ago the link was set up.
    pub fn age(&self) -> Duration {
        self.created.elapsed()
    }

    /// The daemon has answered on this link.
    pub fn is_established(&self) -> bool {
        self.last_heard.is_some()
    }

    /// How long the daemon has been silent although it should have said something, as
    /// [`Self::poll`] last found, or zero when nothing is overdue. The silence starts when the
    /// link asked and got no answer in the time one takes, or with the last packet of output
    /// that was arriving steadily and stopped short. It lasts until anything arrives.
    ///
    /// It does not start with the last packet heard on an idle link: the link only asks every
    /// few seconds, so that would count the wait until it next asked as silence, and call a
    /// connection lost the moment an answer came a little late.
    pub fn silence(&self, now: Instant) -> Duration {
        self.silent_since
            .map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
    }

    fn srtt(&self) -> Duration {
        Duration::from_secs_f64(self.rtt.srtt_ms() / 1000.0)
    }

    fn rto(&self) -> Duration {
        Duration::from_secs_f64(self.rtt.rto_ms(20.0) / 1000.0)
    }

    /// Notices that the daemon should have said something by now.
    fn note_silence(&mut self, now: Instant) {
        if self.silent_since.is_some() {
            return;
        }
        // Asked, and no answer in the time one takes.
        let rto = self.rto();
        if let Some(asked) = self
            .asked_at
            .filter(|asked| now.saturating_duration_since(*asked) > rto)
        {
            self.silent_since = Some(asked);
            return;
        }
        // Output was arriving steadily and stopped short: a gap of several of its intervals.
        if let (Some(heard), Some(last), Some(interval)) =
            (self.last_heard, self.last_output, self.output_interval)
        {
            let steady = interval < Duration::from_millis(500);
            let gap = (interval * 3).max(self.srtt() * 2 + Duration::from_millis(100));
            if steady
                && now.saturating_duration_since(last) < Duration::from_secs(2)
                && now.saturating_duration_since(heard) > gap
            {
                self.silent_since = Some(heard);
            }
        }
    }

    /// Takes a datagram from the receiving thread.
    pub fn receive(&mut self, from: SocketAddr, bytes: &[u8], now: Instant) -> Option<Received> {
        if is_unknown_channel_reply(bytes, self.channel) {
            return Some(Received::UnknownChannel);
        }
        let (seq, body) = self.key.open(Direction::ToClient, bytes)?;
        if seq > self.newest_seq {
            let missed = seq - self.newest_seq - 1;
            if self.newest_seq > 0 && missed > 0 {
                self.last_loss = Some(Instant::now());
                for _ in 0..missed.min(64) {
                    self.loss_rate += (1.0 - self.loss_rate) / 32.0;
                }
            }
            self.loss_rate -= self.loss_rate / 32.0;
            self.newest_seq = seq;
        }
        let Some(Body::Server(packet)) = Body::decode(&body) else {
            return None;
        };
        self.server = Some(from);
        self.last_heard = Some(now);
        self.asked_at = None;
        self.silent_since = None;
        self.rtt.observe(&packet.timing, now_ms());
        self.peer_ts = Some((packet.timing.ts, now));
        self.input_received = self.input_received.max(packet.input_received);
        Some(Received::Packet(packet))
    }

    /// Takes a segment of output. Returns the segments that now follow `next_output` in
    /// order, for the client to show.
    pub fn accept_segment(
        &mut self,
        segment: Segment,
        next_output: u64,
        now: Instant,
    ) -> Vec<Segment> {
        if let Some(last) = self.last_output {
            let gap = now.duration_since(last).min(Duration::from_secs(2));
            self.output_interval = Some(match self.output_interval {
                Some(interval) => (interval * 3 + gap) / 4,
                None => gap,
            });
        }
        self.last_output = Some(now);
        let mut ready = Vec::new();
        if segment.end <= next_output && segment.start < next_output {
            // Already had it. Within a round trip of acknowledging it, it is the daemon's
            // repeat of the packet, sent on purpose; later, the acknowledgement was lost.
            let just_acked = self.last_ack.is_some_and(|(acked, at)| {
                acked >= segment.end
                    && now.duration_since(at).as_secs_f64() * 1000.0 < self.rtt.srtt_ms()
            });
            if !just_acked {
                self.ack_due = Some(now);
            }
            return ready;
        }
        let in_order = segment.start <= next_output;
        self.pending.insert(segment.start, segment);
        let mut next = next_output;
        while let Some(entry) = self.pending.first_entry() {
            if *entry.key() > next {
                break;
            }
            let segment = entry.remove();
            if segment.end <= next {
                continue;
            }
            // A skip that starts before what the client has still moves it to its end: the
            // daemon sends nothing for what it skipped.
            next = segment.end;
            ready.push(segment);
        }
        self.unacked_segments += 1;
        if !in_order || !self.pending.is_empty() || self.unacked_segments >= 2 {
            self.ack_due = Some(now);
        } else if self.ack_due.is_none() {
            self.ack_due = Some(now + ACK_DELAY);
        }
        ready
    }

    /// Ranges of output past what the client has in order that already arrived.
    fn sacks(&self) -> Vec<(u64, u64)> {
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        for segment in self.pending.values() {
            match ranges.last_mut() {
                Some(last) if segment.start <= last.1 => last.1 = last.1.max(segment.end),
                _ => ranges.push((segment.start, segment.end)),
            }
            if ranges.len() > MAX_SACKS {
                break;
            }
        }
        ranges.truncate(MAX_SACKS);
        ranges
    }

    /// When the link next needs [`Self::poll`].
    pub fn next_deadline(&self, now: Instant) -> Instant {
        let mut deadline = (self.last_address_check + ADDRESS_CHECK_INTERVAL).max(now);
        if let Some(due) = self.ack_due {
            deadline = deadline.min(due);
        }
        for (due, _) in &self.repeat {
            deadline = deadline.min(*due);
        }
        deadline
    }

    /// Sends what is due: input, acknowledgements, heartbeats and probes.
    pub fn poll(&mut self, now: Instant, state: &ClientState) {
        self.check_address(now, state);
        if !self.repeat.is_empty() {
            let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.repeat)
                .into_iter()
                .partition(|(at, _)| *at <= now);
            self.repeat = later;
            for (_, bytes) in due {
                self.transmit(&bytes);
            }
        }
        let mut want_reply = false;
        self.note_silence(now);
        let silence = self.silence(now);
        let probing = silence > Duration::ZERO;
        if probing {
            let interval = probe_interval(silence);
            if self
                .last_sent
                .is_none_or(|sent| now.duration_since(sent) >= interval)
            {
                want_reply = true;
            }
            if silence > REBIND_INTERVAL && now.duration_since(self.last_rebind) > REBIND_INTERVAL {
                self.rebind(now);
                want_reply = true;
            }
        } else if self.asked_at.is_none()
            && now.saturating_duration_since(self.last_heard.unwrap_or(self.created)) >= HEARTBEAT
        {
            // Nothing heard for a while and nothing asked: the heartbeat. It goes by what was
            // heard, not by what was sent, so that packets that need no answer (a change of
            // size) cannot put the question off.
            want_reply = true;
        }
        if !self.is_established()
            && self
                .last_sent
                .is_none_or(|sent| now.duration_since(sent) >= SETUP_INTERVAL)
        {
            want_reply = true;
        }

        // Input: new input now; unconfirmed input again after a timeout or with a probe.
        let input_end = state.input_offset + state.unacked_input.len() as u64;
        let resend = self.input_sent_to > state.input_offset
            && (want_reply
                || self
                    .input_sent_at
                    .is_some_and(|at| now.duration_since(at) >= self.rto()));
        let from = if resend {
            state.input_offset
        } else {
            self.input_sent_to.max(state.input_offset)
        };
        let mut sent_any = false;
        if from < input_end {
            let mut offset = from;
            for _ in 0..MAX_INPUT_PACKETS {
                if offset >= input_end {
                    break;
                }
                let start = (offset - state.input_offset) as usize;
                let end = (start + MAX_INPUT_PAYLOAD).min(state.unacked_input.len());
                self.send(
                    state,
                    offset,
                    &state.unacked_input[start..end],
                    want_reply || resend,
                    now,
                );
                sent_any = true;
                offset = state.input_offset + end as u64;
            }
            self.input_sent_to = offset;
            self.input_sent_at = Some(now);
        }
        if sent_any {
            return;
        }
        if want_reply || self.ack_due.is_some_and(|due| due <= now) {
            self.send(state, input_end, &[], want_reply, now);
        }
    }

    /// Tells the daemon the client is going away.
    pub fn close(&mut self) {
        for _ in 0..3 {
            let bytes = self.seal(&Body::Close);
            self.transmit(&bytes);
        }
    }

    fn send(
        &mut self,
        state: &ClientState,
        input_offset: u64,
        input: &[u8],
        want_reply: bool,
        now: Instant,
    ) {
        let timing = Timing {
            ts: now_ms(),
            echo_ts: self.peer_ts.map(|(ts, _)| ts),
            echo_delay_ms: self
                .peer_ts
                .map(|(_, at)| now.duration_since(at).as_millis().min(u128::from(u16::MAX)) as u16)
                .unwrap_or(0),
        };
        let body = Body::Client(ClientPacket {
            timing,
            output_received: state.next_output,
            sacks: self.sacks(),
            cols: state.cols,
            rows: state.rows,
            input_offset,
            input: input.to_vec(),
            want_reply,
            wants_echo: state.wants_echo,
            focus: state.focus,
        });
        crate::trace!(
            "C tx out={} sacks={:?} in={}+{} want={want_reply} rtt={:.0}",
            state.next_output,
            self.sacks(),
            input_offset,
            input.len(),
            self.rtt.srtt_ms()
        );
        let bytes = self.seal(&body);
        self.transmit(&bytes);
        // On a link that loses packets, a lost keystroke would cost a timeout of several
        // round trips: it goes twice.
        let lossy = self.loss_rate > LOSSY
            || self
                .last_loss
                .is_some_and(|at| now.duration_since(at) < LOSS_MEMORY);
        if !input.is_empty() && (lossy || crate::skip::is_interrupt(input)) {
            self.repeat.push((now + REPEAT_AFTER, bytes));
        }
        self.last_sent = Some(now);
        // The daemon answers what asks for a reply at once, and input within its delay for
        // acknowledgements.
        if (want_reply || !input.is_empty()) && self.asked_at.is_none() {
            self.asked_at = Some(now);
        }
        self.last_ack = Some((state.next_output, now));
        self.ack_due = None;
        self.unacked_segments = 0;
    }

    fn seal(&mut self, body: &Body) -> Vec<u8> {
        self.seq += 1;
        self.key
            .seal(self.channel, self.seq, Direction::ToServer, &body.encode())
    }

    fn transmit(&self, bytes: &[u8]) {
        match self.server {
            Some(server) => {
                let _ = self.socket.send_to(bytes, server);
            }
            None => {
                for candidate in &self.candidates {
                    let _ = self.socket.send_to(bytes, candidate);
                }
            }
        }
    }

    /// Notices when a different local address reaches the daemon, as after changing
    /// networks, and moves to a new socket at once.
    fn check_address(&mut self, now: Instant, state: &ClientState) {
        if now.duration_since(self.last_address_check) < ADDRESS_CHECK_INTERVAL {
            return;
        }
        self.last_address_check = now;
        let Some(server) = self.server.or_else(|| self.candidates.first().copied()) else {
            return;
        };
        let local = local_ip_towards(server);
        if local != self.local_ip {
            self.local_ip = local;
            if local.is_some() {
                self.rebind(now);
                let input_end = state.input_offset + state.unacked_input.len() as u64;
                self.send(state, input_end, &[], true, now);
            }
        }
    }

    fn rebind(&mut self, now: Instant) {
        crate::trace!("C rebind");
        self.last_rebind = now;
        let v6 = self
            .server
            .or_else(|| self.candidates.first().copied())
            .is_some_and(|addr| addr.is_ipv6());
        if let Ok(socket) = bind(v6, self.generation + 1, &self.deliver) {
            self.generation += 1;
            self.socket = socket;
        }
    }
}

/// A new socket, and a thread that passes on what arrives on it until the link moves on.
fn bind(v6: bool, generation: u64, deliver: &Deliver) -> std::io::Result<Arc<UdpSocket>> {
    let socket = if v6 {
        UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))?
    } else {
        UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?
    };
    // A timeout lets the thread notice when the link has moved to another socket.
    socket.set_read_timeout(Some(Duration::from_secs(1)))?;
    let socket = Arc::new(socket);
    let reader = socket.clone();
    let deliver = deliver.clone();
    thread::spawn(move || {
        let mut buffer = [0u8; 2048];
        loop {
            match reader.recv_from(&mut buffer) {
                Ok((len, from)) => {
                    let event = LinkEvent::Datagram {
                        generation,
                        from,
                        bytes: buffer[..len].to_vec(),
                    };
                    if !deliver(event) {
                        return;
                    }
                }
                Err(_) => {
                    // Once the link has a newer socket, only this thread holds this one.
                    if Arc::strong_count(&reader) == 1 {
                        return;
                    }
                }
            }
        }
    });
    Ok(socket)
}

/// The local address the system would send from to reach `server`, if any. Connecting a UDP
/// socket only picks a route; nothing is sent.
fn local_ip_towards(server: SocketAddr) -> Option<IpAddr> {
    let any: SocketAddr = if server.is_ipv6() {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    };
    let socket = UdpSocket::bind(any).ok()?;
    socket.connect(server).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

#[cfg(test)]
#[path = "udp_client_tests.rs"]
mod tests;
