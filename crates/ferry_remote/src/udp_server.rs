//! The daemon's side of the UDP transport (see [`crate::datagram`] for the packets).
//!
//! The daemon listens on one UDP port, by default the first free one of 60001–61000, the
//! range mosh uses, so that firewalls opened for mosh let it through
//! (`FERRY_REMOTE_UDP_PORTS` picks others, or `off`). Each client attached over SSH that
//! asks for it gets a channel: an id and a key, and a thread that sends it the session's
//! output and types its input.
//!
//! Unlike TCP, a channel never waits longer than a second before sending again, and sends at
//! once when the client is heard from after a silence, so the session shows again as soon as
//! the network does. It answers the address the newest authentic packet came from, so a
//! client that changed networks is followed without reconnecting. It sends no faster than
//! the link delivers: the window grows while round trips stay short and shrinks back to what
//! fits the path when they grow, so little is waiting in queues when the user presses Ctrl-C.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use base64::Engine as _;

use crate::daemon::{self, Session, Subscriber, Wake, ECHO_DELAY};
use crate::datagram::{
    channel_of, now_ms, random_bytes, unknown_channel_reply, Body, ChannelKey, ClientPacket,
    Direction, EchoAck, RttEstimator, Segment, ServerPacket, Timing, KEY_LEN, MAX_SEGMENT_PAYLOAD,
};
use crate::protocol::UdpOffer;
use crate::skip;
use crate::terminal::AltScreenTracker;

/// The ports tried by default, as mosh does.
pub const DEFAULT_PORTS: (u16, u16) = crate::config::DEFAULT_UDP_PORTS;

/// The most channels the daemon keeps; the one heard from least recently goes first.
const MAX_CHANNELS: usize = 256;

/// A channel whose client never got through is dropped after this long.
const UNUSED_CHANNEL_EXPIRY: Duration = Duration::from_secs(120);

/// A channel whose client went quiet is dropped after this long. A client that comes back
/// later attaches again over SSH.
const CHANNEL_EXPIRY: Duration = Duration::from_secs(7 * 24 * 3600);

/// How long an acknowledgement may wait for output to travel with.
const ACK_DELAY: Duration = Duration::from_millis(20);

/// Congestion window bounds, in packets.
const INITIAL_CWND: f64 = 16.0;
const MIN_CWND: f64 = 4.0;
const MAX_CWND: f64 = 4096.0;

/// The most output one segment carries before deflating.
const MAX_RAW_SEGMENT: usize = 16 * MAX_SEGMENT_PAYLOAD;

/// After a silence this long, a client heard from again gets everything unacknowledged
/// again at once instead of after timeouts.
const SILENCE: Duration = Duration::from_millis(700);

/// While nothing is acknowledged, one packet is sent this often at most.
const MIN_PROBE_INTERVAL: Duration = Duration::from_millis(200);

/// While the client is silent and output waits, a packet with all of it that fits goes out
/// this often, for as long as [`PROBE_FOR`], so that a short outage ends with the client up
/// to date at once.
const PROBE_INTERVAL: Duration = Duration::from_millis(100);

/// How long into a silence the daemon keeps sending on its own.
const PROBE_FOR: Duration = Duration::from_secs(2);

/// Above this share of packets lost, the link counts as lossy.
const LOSSY: f64 = 0.01;

/// A link that lost a packet this recently still counts as lossy: at a loss rate of a few
/// percent the running estimate dips below [`LOSSY`] between losses, and a keystroke sent once
/// in such a dip waits a whole timeout when it is lost.
const LOSS_MEMORY: Duration = Duration::from_secs(60);

/// How long after a packet its repeat goes (see `Channel::repeat`): apart, so that a burst of
/// loss does not take both.
const REPEAT_AFTER: Duration = Duration::from_millis(15);

/// How long the channel keeps telling a client that the session ended.
const EXIT_LINGER: Duration = Duration::from_secs(30);

static SERVER: OnceLock<Option<Arc<UdpServer>>> = OnceLock::new();

/// The daemon's UDP server, started on first use. `None` when it is turned off or no port of
/// the range is free.
pub fn get() -> Option<Arc<UdpServer>> {
    SERVER
        .get_or_init(|| match UdpServer::start() {
            Ok(server) => Some(server),
            Err(error) => {
                daemon::log(&format!("no UDP transport: {error:#}"));
                None
            }
        })
        .clone()
}

/// The ports clients may use: the daemon's settings (see [`crate::config`]), which
/// `FERRY_REMOTE_UDP_PORTS` overrides.
fn port_range() -> Option<(u16, u16)> {
    crate::config::load().0.udp_port_range()
}

pub struct UdpServer {
    port: u16,
    sockets: Vec<UdpSocket>,
    channels: Mutex<HashMap<u64, Arc<Entry>>>,
}

/// What the receiving threads need to know of a channel.
struct Entry {
    key: ChannelKey,
    /// The highest sequence number received: only newer packets move the channel to the
    /// address they came from, so replayed old packets cannot.
    newest_seq: Mutex<Option<u64>>,
    last_heard_ms: Arc<AtomicU32>,
    events: Sender<Event>,
}

enum Event {
    Packet {
        packet: ClientPacket,
        from: SocketAddr,
        socket: usize,
        newest: bool,
    },
    Close,
    Wake(Wake),
}

impl UdpServer {
    fn start() -> Result<Arc<Self>> {
        let (low, high) = port_range().context("turned off")?;
        let mut bound = None;
        for port in low..=high {
            if let Ok(socket) = UdpSocket::bind(("0.0.0.0", port)) {
                bound = Some((port, socket));
                break;
            }
        }
        let Some((port, socket)) = bound else {
            bail!("no free UDP port in {low}-{high}");
        };
        let mut sockets = vec![socket];
        // IPv6 too where that is a socket of its own (on Linux the IPv4 one usually is the
        // only one allowed on the port).
        if let Ok(socket) = UdpSocket::bind(("::", port)) {
            sockets.push(socket);
        }
        let server = Arc::new(Self {
            port,
            sockets,
            channels: Mutex::new(HashMap::new()),
        });
        for index in 0..server.sockets.len() {
            let server = server.clone();
            thread::spawn(move || server.receive(index));
        }
        daemon::log(&format!("UDP transport on port {port}"));
        Ok(server)
    }

    /// Opens a channel for `client_id` attached to `session`.
    pub(crate) fn open_channel(
        self: &Arc<Self>,
        session: Arc<Session>,
        client_id: &str,
        receiving_device: Option<String>,
    ) -> Result<UdpOffer> {
        let inbox = receiving_device.is_some();
        let mut key_bytes = [0u8; KEY_LEN];
        random_bytes(&mut key_bytes)?;
        let key = ChannelKey::from_bytes(&key_bytes).expect("key length");
        let (events, receiver) = mpsc::channel();
        // Not heard from yet: neither attached nor holding the session back until it is.
        let last_heard_ms = Arc::new(AtomicU32::new(now_ms().wrapping_sub(3_600_000)));
        let acked = Arc::new(AtomicU64::new(u64::MAX));
        let id;
        {
            let mut channels = self.channels.lock().expect("channels lock");
            // Channel ids go in 32 bits of each packet's header.
            id = loop {
                let mut id_bytes = [0u8; 4];
                random_bytes(&mut id_bytes)?;
                let id = u64::from(u32::from_le_bytes(id_bytes));
                if !channels.contains_key(&id) {
                    break id;
                }
            };
            if channels.len() >= MAX_CHANNELS {
                let oldest = channels.iter().max_by_key(|(_, entry)| {
                    now_ms().wrapping_sub(entry.last_heard_ms.load(Ordering::Relaxed))
                });
                if let Some((&oldest, entry)) = oldest {
                    let _ = entry.events.send(Event::Close);
                    channels.remove(&oldest);
                }
            }
            channels.insert(
                id,
                Arc::new(Entry {
                    key: key.clone(),
                    newest_seq: Mutex::new(None),
                    last_heard_ms: last_heard_ms.clone(),
                    events: events.clone(),
                }),
            );
        }
        session.subscribe(
            id,
            Subscriber {
                notify: Box::new(move |wake| events.send(Event::Wake(wake)).is_ok()),
                last_heard_ms: Some(last_heard_ms.clone()),
                acked: Some(acked.clone()),
                receiver: receiving_device,
            },
        );
        let mut channel = Channel::new(
            self.clone(),
            session,
            client_id.to_owned(),
            id,
            key,
            last_heard_ms,
            acked,
        );
        channel.outbox = inbox.then_some(0);
        thread::spawn(move || channel.run(&receiver));
        Ok(UdpOffer {
            port: self.port,
            channel: id,
            key: base64::engine::general_purpose::STANDARD.encode(key_bytes),
        })
    }

    fn receive(&self, index: usize) {
        let socket = &self.sockets[index];
        let mut buffer = [0u8; 2048];
        loop {
            let (len, from) = match socket.recv_from(&mut buffer) {
                Ok(received) => received,
                // Windows reports an earlier packet's ICMP "port unreachable" here.
                Err(_) => {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }
            };
            let packet = &buffer[..len];
            let Some(id) = channel_of(packet) else {
                continue;
            };
            let entry = self
                .channels
                .lock()
                .expect("channels lock")
                .get(&id)
                .cloned();
            let Some(entry) = entry else {
                let _ = socket.send_to(&unknown_channel_reply(id), from);
                continue;
            };
            let Some((seq, body)) = entry.key.open(Direction::ToServer, packet) else {
                continue;
            };
            let newest = {
                let mut newest_seq = entry.newest_seq.lock().expect("seq lock");
                let is_newest = newest_seq.is_none_or(|newest| seq > newest);
                if is_newest {
                    *newest_seq = Some(seq);
                }
                is_newest
            };
            let event = match Body::decode(&body) {
                Some(Body::Client(packet)) => Event::Packet {
                    packet,
                    from,
                    socket: index,
                    newest,
                },
                Some(Body::Close) => Event::Close,
                Some(Body::Server(_)) | None => continue,
            };
            entry.last_heard_ms.store(now_ms(), Ordering::Relaxed);
            let _ = entry.events.send(event);
        }
    }

    fn remove(&self, id: u64) {
        self.channels.lock().expect("channels lock").remove(&id);
    }
}

/// A segment on its way, until the client has it.
struct Sent {
    segment: Segment,
    sent_at: Instant,
    /// When it was sent, counted in packets; segments sent three packets before one that
    /// arrived count as lost.
    order: u64,
    lost: bool,
}

/// One client's channel: its thread's state.
struct Channel {
    server: Arc<UdpServer>,
    session: Arc<Session>,
    client_id: String,
    id: u64,
    key: ChannelKey,
    last_heard_ms: Arc<AtomicU32>,
    /// `acked`, for holding the session back while the client is far behind.
    shared_acked: Arc<AtomicU64>,
    created: Instant,

    /// Where to send, and on which socket: where the newest packet came from.
    peer: Option<(SocketAddr, usize)>,
    seq: u64,
    rtt: RttEstimator,
    /// The client's last timestamp, and when it arrived.
    peer_ts: Option<(u32, Instant)>,
    last_heard: Option<Instant>,

    /// The client has the output before this.
    acked: u64,
    /// The offset of the next output byte not sent yet. Unset until the client says what it
    /// has.
    frontier: Option<u64>,
    /// Segments on the way, by the order they were sent in. Segments sent again may be
    /// packed differently, so they can overlap.
    in_flight: BTreeMap<u64, Sent>,
    /// Segments of a skip waiting to be sent.
    queued: VecDeque<Segment>,
    order: u64,
    /// There may be output to send.
    maybe_output: bool,
    alt_screen: AltScreenTracker,

    cwnd: f64,
    ssthresh: f64,
    last_decrease: Instant,
    /// Nothing was acknowledged for a timeout: one packet at a time until something is.
    probing: bool,
    next_send: Instant,
    next_probe: Instant,
    /// The share of packets lost lately.
    loss_rate: f64,
    /// When a packet to the client was last found lost.
    last_loss: Option<Instant>,
    /// A packet to send a second time, and when: on a lossy link, the last packet of a burst
    /// and skips go twice, so that one loss does not cost a timeout.
    repeat: Option<(Instant, Segment)>,

    input_received: u64,
    echo: EchoAck,
    /// The client's latest packet asked for echo acknowledgements as they come.
    client_wants_echo: bool,
    echoes: VecDeque<(Instant, u64)>,
    interrupted_at: Option<Instant>,
    /// When the client's input was last typed into the session.
    last_input_at: Option<Instant>,
    /// Ctrl-C just arrived: plan a skip at once, whatever the window.
    skip_now: bool,
    size: Option<(u16, u16)>,
    /// The highest focus count the client sent (see `ClientPacket::focus`).
    focus: u32,
    reply_due: Option<Instant>,

    exit: Option<(i32, u64, Instant)>,
    closed: bool,
    /// For a client that receives files: how often files waited for it (see
    /// [`ServerPacket::outbox`]).
    outbox: Option<u64>,
}

impl Channel {
    fn new(
        server: Arc<UdpServer>,
        session: Arc<Session>,
        client_id: String,
        id: u64,
        key: ChannelKey,
        last_heard_ms: Arc<AtomicU32>,
        shared_acked: Arc<AtomicU64>,
    ) -> Self {
        let now = Instant::now();
        let input_received = session.input_received(&client_id);
        Self {
            server,
            session,
            client_id,
            id,
            key,
            last_heard_ms,
            shared_acked,
            created: now,
            peer: None,
            seq: 0,
            rtt: RttEstimator::default(),
            peer_ts: None,
            last_heard: None,
            acked: 0,
            frontier: None,
            in_flight: BTreeMap::new(),
            queued: VecDeque::new(),
            order: 0,
            maybe_output: true,
            alt_screen: AltScreenTracker::default(),
            cwnd: INITIAL_CWND,
            ssthresh: f64::MAX,
            last_decrease: now,
            probing: false,
            next_send: now,
            next_probe: now,
            loss_rate: 0.0,
            last_loss: None,
            repeat: None,
            input_received,
            echo: EchoAck::default(),
            client_wants_echo: false,
            echoes: VecDeque::new(),
            interrupted_at: None,
            skip_now: false,
            last_input_at: None,
            size: None,
            focus: 0,
            reply_due: None,
            exit: None,
            closed: false,
            outbox: None,
        }
    }

    fn run(mut self, events: &Receiver<Event>) {
        loop {
            let now = Instant::now();
            let deadline = self.next_deadline(now);
            match events.recv_timeout(deadline.saturating_duration_since(now)) {
                Ok(event) => self.handle(event),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            while let Ok(event) = events.try_recv() {
                self.handle(event);
            }
            if self.closed || self.is_expired() {
                break;
            }
            let now = Instant::now();
            self.on_timers(now);
            self.send(now);
        }
        self.session.unsubscribe(self.id);
        self.server.remove(self.id);
    }

    fn is_expired(&self) -> bool {
        match (self.last_heard, self.exit) {
            (_, Some((_, _, at))) if at.elapsed() > EXIT_LINGER => true,
            (Some(heard), _) => heard.elapsed() > CHANNEL_EXPIRY,
            (None, _) => self.created.elapsed() > UNUSED_CHANNEL_EXPIRY,
        }
    }

    fn rto(&self) -> Duration {
        Duration::from_secs_f64(self.rtt.rto_ms(ACK_DELAY.as_secs_f64() * 1000.0) / 1000.0)
    }

    fn srtt(&self) -> Duration {
        Duration::from_secs_f64(self.rtt.srtt_ms() / 1000.0)
    }

    fn next_deadline(&self, now: Instant) -> Instant {
        let mut deadline = now + Duration::from_secs(5);
        let mut consider = |at: Option<Instant>| {
            if let Some(at) = at {
                deadline = deadline.min(at);
            }
        };
        consider(self.reply_due);
        consider(self.repeat.as_ref().map(|(due, _)| *due));
        consider(self.echoes.front().map(|(due, _)| *due));
        consider(
            self.interrupted_at
                .map(|at| at + skip::SKIP_WINDOW)
                .filter(|at| *at > now),
        );
        let rto = self.rto();
        consider(
            self.in_flight
                .values()
                .filter(|sent| !sent.lost)
                .map(|sent| sent.sent_at + rto)
                .min(),
        );
        if self.peer.is_some() && self.has_something_to_send() {
            consider(Some(if self.probing {
                self.next_probe
            } else {
                self.next_send
            }));
        }
        if let Some((_, end, _)) = self.exit {
            if self.acked >= end {
                consider(Some(now + rto.max(MIN_PROBE_INTERVAL)));
            }
        }
        deadline.max(now)
    }

    fn has_something_to_send(&self) -> bool {
        self.frontier.is_some()
            && (self.maybe_output
                || !self.queued.is_empty()
                || self.in_flight.values().any(|sent| sent.lost))
    }

    fn handle(&mut self, event: Event) {
        let now = Instant::now();
        match event {
            Event::Wake(Wake::Output) => self.maybe_output = true,
            Event::Wake(Wake::Outbox) => {
                if let Some(outbox) = &mut self.outbox {
                    *outbox += 1;
                    self.due_reply(now);
                }
            }
            Event::Wake(Wake::Exited(code)) => {
                let end = self.session.state().log.end();
                self.exit = Some((code, end, now));
                self.maybe_output = true;
            }
            Event::Close => self.closed = true,
            Event::Packet {
                packet,
                from,
                socket,
                newest,
            } => self.handle_packet(packet, from, socket, newest, now),
        }
    }

    fn handle_packet(
        &mut self,
        packet: ClientPacket,
        from: SocketAddr,
        socket: usize,
        newest: bool,
        now: Instant,
    ) {
        let was_silent = self
            .last_heard
            .is_none_or(|heard| now.duration_since(heard) > SILENCE.max(self.rto()));
        self.last_heard = Some(now);
        self.last_heard_ms.store(now_ms(), Ordering::Relaxed);
        // The client moved, as to another network: what went to the old address is lost.
        let moved = newest && self.peer.is_some_and(|(addr, _)| addr != from);
        if newest || self.peer.is_none() {
            self.peer = Some((from, socket));
        }
        if self.rtt.observe(&packet.timing, now_ms()).is_some() {
            self.on_rtt_sample(now);
        }
        self.peer_ts = Some((packet.timing.ts, now));
        if newest {
            self.client_wants_echo = packet.wants_echo;
        }

        // The user turned to this client: its size goes to the session even when unchanged.
        let focused = packet.focus.is_some_and(|focus| focus > self.focus);
        if let Some(focus) = packet.focus.filter(|_| focused) {
            self.focus = focus;
        }
        if packet.cols > 0 && (focused || self.size != Some((packet.cols, packet.rows))) {
            self.size = Some((packet.cols, packet.rows));
            self.session
                .resize(&self.client_id, packet.cols, packet.rows);
        }

        if !packet.input.is_empty() {
            match self
                .session
                .write_input(&self.client_id, packet.input_offset, &packet.input)
            {
                Ok((received, fresh)) => {
                    self.input_received = received;
                    if fresh.is_empty() {
                        // Sent again after a timeout: the acknowledgement was lost, so answer
                        // now. (A repeat of the same packet, sent on purpose, is not.)
                        if newest {
                            self.reply_due = Some(now);
                        }
                    } else {
                        self.echoes.push_back((now + ECHO_DELAY, received));
                        self.last_input_at = Some(now);
                        if skip::is_interrupt(fresh) {
                            self.interrupted_at = Some(now);
                            self.skip_now = true;
                        }
                        self.due_reply(now + ACK_DELAY);
                    }
                }
                Err(_) => self.due_reply(now),
            }
        }

        match self.frontier {
            None => {
                // The first packet says where the client's output stands.
                self.acked = packet.output_received;
                self.frontier = Some(packet.output_received);
                self.maybe_output = true;
            }
            Some(_) => self.on_ack(packet.output_received, &packet.sacks, now),
        }
        if self.shared_acked.swap(self.acked, Ordering::Relaxed) != self.acked {
            self.session.note_progress();
        }
        // Not again for a repeat of a packet already answered.
        if packet.want_reply && newest {
            self.reply_due = Some(now);
        }
        crate::trace!(
            "S rx out={} sacks={:?} in={}+{} want={} silent={was_silent} moved={moved}",
            packet.output_received,
            packet.sacks,
            packet.input_offset,
            packet.input.len(),
            packet.want_reply
        );
        if was_silent || moved {
            self.rewind(now);
        }
    }

    /// Sends whatever is unacknowledged again now, as after an outage or a move: from what
    /// the client has, packed anew.
    fn rewind(&mut self, now: Instant) {
        let repack = self.frontier.is_some()
            && self.queued.is_empty()
            && !self.in_flight.values().any(|sent| sent.segment.skip)
            && self.session.state().log.start() <= self.acked;
        if repack {
            self.in_flight.clear();
            self.frontier = Some(self.acked);
            self.maybe_output = true;
            let active = self.alt_screen.is_active();
            self.alt_screen.set_active(active);
        } else {
            for sent in self.in_flight.values_mut() {
                sent.lost = true;
            }
        }
        self.probing = false;
        self.next_send = now;
    }

    fn due_reply(&mut self, at: Instant) {
        self.reply_due = Some(self.reply_due.map_or(at, |due| due.min(at)));
    }

    fn on_ack(&mut self, received: u64, sacks: &[(u64, u64)], now: Instant) {
        self.acked = self.acked.max(received);
        let acked = self.acked;
        let mut delivered = 0;
        let mut newest_delivered = None;
        self.in_flight.retain(|_, sent| {
            let done = sent.segment.end <= acked
                || sacks
                    .iter()
                    .any(|(start, end)| *start <= sent.segment.start && sent.segment.end <= *end);
            if done {
                if !sent.lost {
                    delivered += 1;
                }
                newest_delivered = newest_delivered.max(Some(sent.order));
            }
            !done
        });
        self.note_deliveries(delivered);
        if delivered > 0 {
            self.probing = false;
            for _ in 0..delivered {
                if self.cwnd < self.ssthresh {
                    self.cwnd += 1.0;
                } else {
                    self.cwnd += 1.0 / self.cwnd;
                }
            }
            self.cwnd = self.cwnd.min(MAX_CWND);
        }
        // Segments sent well before one that arrived are lost.
        if let Some(newest) = newest_delivered {
            let reorder = self.srtt() / 8;
            let mut lost_any = 0;
            for sent in self.in_flight.values_mut() {
                if !sent.lost
                    && sent.order + 3 <= newest
                    && now.duration_since(sent.sent_at) > reorder
                {
                    sent.lost = true;
                    lost_any += 1;
                }
            }
            if lost_any > 0 {
                self.note_losses(lost_any);
                // Loss without a queue is the link's, not congestion: the window stays. With
                // some queueing, it shrinks a little.
                if self.rtt.queueing_ms() > self.rtt.queueing_threshold_ms() / 2.0 {
                    self.decrease(now, self.cwnd * 0.85);
                }
            }
        }
    }

    /// Round trips well above the path's least mean a queue is building: the window shrinks
    /// to what fits the path, with a little to spare.
    fn on_rtt_sample(&mut self, now: Instant) {
        let queueing = self.rtt.queueing_ms();
        if queueing > self.rtt.queueing_threshold_ms() {
            let min = self.rtt.min_ms();
            self.decrease(now, self.cwnd * min / (min + queueing) * 1.1);
        }
    }

    fn decrease(&mut self, now: Instant, cwnd: f64) {
        if now.duration_since(self.last_decrease) < self.srtt() {
            return;
        }
        self.cwnd = cwnd.clamp(MIN_CWND, MAX_CWND);
        self.ssthresh = self.cwnd;
        self.last_decrease = now;
        crate::trace!("S decrease cwnd={:.1}", self.cwnd);
    }

    fn on_timers(&mut self, now: Instant) {
        while let Some(&(due, input)) = self.echoes.front() {
            if due > now {
                break;
            }
            self.echoes.pop_front();
            self.echo = EchoAck {
                input,
                output: self.session.state().log.end(),
            };
            // It travels with the next packet, or on its own when the client is waiting for
            // it to judge its predictions.
            if self.client_wants_echo {
                self.due_reply(now);
            }
        }
        let rto = self.rto();
        let mut timed_out = 0;
        for sent in self.in_flight.values_mut() {
            if !sent.lost && now.duration_since(sent.sent_at) >= rto {
                sent.lost = true;
                timed_out += 1;
            }
        }
        if timed_out > 0 {
            let client_talks = self
                .last_heard
                .is_some_and(|heard| now.duration_since(heard) < rto);
            if client_talks {
                // The client is there: those packets were lost, not the link.
                self.note_losses(timed_out);
            } else if !self.probing {
                crate::trace!("S timeout: probing");
                self.probing = true;
                self.next_probe = now;
            }
        }
    }

    /// Output following input closely, as echoes do: worth sending twice on a lossy link,
    /// for the user is waiting for it.
    fn is_echo_like(&self) -> bool {
        self.last_input_at
            .is_some_and(|at| at.elapsed() < Duration::from_millis(200))
    }

    /// Keeps a running estimate of how many packets are lost.
    fn note_losses(&mut self, lost: u32) {
        if lost > 0 {
            self.last_loss = Some(Instant::now());
        }
        for _ in 0..lost {
            self.loss_rate += (1.0 - self.loss_rate) / 32.0;
        }
    }

    fn note_deliveries(&mut self, delivered: u32) {
        for _ in 0..delivered {
            self.loss_rate -= self.loss_rate / 32.0;
        }
    }

    fn send(&mut self, now: Instant) {
        let Some((addr, socket)) = self.peer else {
            return;
        };
        if self.skip_now && self.frontier.is_some() {
            self.skip_now = false;
            // The skip and the latest output go now, ahead of the window: they replace what
            // is on the way.
            if let Some(segment) = self.next_output_segment() {
                self.send_segment(segment, now, addr, socket);
                while let Some(segment) = self.queued.pop_front() {
                    self.send_segment(segment, now, addr, socket);
                }
                if let Some(segment) = self.next_output_segment() {
                    self.send_segment(segment, now, addr, socket);
                }
                self.pace(now);
            }
        }
        if self.frontier.is_some() && self.probing {
            let silence = self
                .last_heard
                .map_or(Duration::ZERO, |heard| now.duration_since(heard));
            if silence > PROBE_FOR {
                // A long silence: the client's own probes bring it back, and the daemon answers
                // at once. Sending into the outage meanwhile would only make the first answer
                // after it wait for the network to find the client's address again (ARP).
                self.next_probe = now + Duration::from_secs(1);
            } else if now >= self.next_probe {
                // Early in a silence, a few packets: enough for a typical backlog to arrive
                // whole with the first round that gets through.
                let burst = 4;
                let mut from = self.acked;
                for _ in 0..burst {
                    let Some(segment) = self.probe_segment(from) else {
                        break;
                    };
                    from = segment.end;
                    self.send_segment(segment, now, addr, socket);
                }
                self.next_probe = now + PROBE_INTERVAL;
            }
        } else if self.frontier.is_some() {
            loop {
                if now < self.next_send {
                    break;
                }
                let on_the_way = self.in_flight.values().filter(|sent| !sent.lost).count();
                if on_the_way >= self.cwnd as usize {
                    break;
                }
                let Some(segment) = self.next_segment_to_send() else {
                    break;
                };
                self.send_segment(segment, now, addr, socket);
                self.pace(now);
            }
        }
        if let Some((due, segment)) = self.repeat.take() {
            if due <= now {
                if self
                    .in_flight
                    .values()
                    .any(|sent| sent.segment.start == segment.start)
                {
                    let bytes = self.packet(Some(segment), now);
                    self.transmit(&bytes, addr, socket);
                }
            } else {
                self.repeat = Some((due, segment));
            }
        }
        let exit_due = self.exit.is_some_and(|(_, end, _)| {
            self.acked >= end && self.in_flight.is_empty() && self.reply_due.is_none()
        });
        if exit_due {
            self.due_reply(now + self.rto().max(MIN_PROBE_INTERVAL));
        }
        if self.reply_due.is_some_and(|due| due <= now) {
            let bytes = self.packet(None, now);
            self.transmit(&bytes, addr, socket);
        }
    }

    fn send_segment(&mut self, segment: Segment, now: Instant, addr: SocketAddr, socket: usize) {
        // On a lossy link, a skip, or a small packet that may well be the last for a while,
        // goes again shortly after.
        let lossy = self.loss_rate > LOSSY
            || self
                .last_loss
                .is_some_and(|at| now.duration_since(at) < LOSS_MEMORY);
        let catching_up = self
            .interrupted_at
            .is_some_and(|at| at.elapsed() < skip::SKIP_WINDOW);
        let small = segment.payload.len() < 512;
        if segment.skip || (lossy && small && (catching_up || self.is_echo_like())) {
            self.repeat = Some((now + REPEAT_AFTER, segment.clone()));
        }
        self.order += 1;
        crate::trace!(
            "S tx #{} [{}, {}) skip={} len={} cwnd={:.1} srtt={:.0} min={:.0} probing={} acked={}",
            self.order,
            segment.start,
            segment.end,
            segment.skip,
            segment.payload.len(),
            self.cwnd,
            self.rtt.srtt_ms(),
            self.rtt.min_ms(),
            self.probing,
            self.acked
        );
        let bytes = self.packet(Some(segment.clone()), now);
        self.in_flight.insert(
            self.order,
            Sent {
                segment,
                sent_at: now,
                order: self.order,
                lost: false,
            },
        );
        self.transmit(&bytes, addr, socket);
    }

    /// What to send while the client does not answer: everything it lacks that fits in one
    /// packet, so that one packet getting through is enough. A skip on the way is sent again
    /// as it was.
    fn probe_segment(&mut self, from: u64) -> Option<Segment> {
        let frontier = self.frontier?;
        let has_skip =
            !self.queued.is_empty() || self.in_flight.values().any(|sent| sent.segment.skip);
        let (start, data) = {
            let state = self.session.state();
            if has_skip || state.log.start() > self.acked {
                drop(state);
                if from > self.acked {
                    return None;
                }
                let (&order, oldest) = self
                    .in_flight
                    .iter()
                    .min_by_key(|(_, sent)| sent.segment.start)?;
                let segment = oldest.segment.clone();
                self.in_flight.remove(&order);
                return Some(segment);
            }
            state.log.read_range(from, MAX_RAW_SEGMENT)
        };
        if data.is_empty() {
            return None;
        }
        let segment = Segment::fit(start, &data, MAX_SEGMENT_PAYLOAD);
        if segment.end > frontier {
            let seen = (frontier - start) as usize;
            self.alt_screen
                .observe(&data[seen..(segment.end - start) as usize]);
            self.frontier = Some(segment.end);
        }
        self.in_flight.retain(|_, sent| {
            !(sent.segment.start >= segment.start && sent.segment.end <= segment.end)
        });
        Some(segment)
    }

    /// Spaces packets out over the round trip, so that a window's worth does not arrive at a
    /// slow link's queue all at once.
    fn pace(&mut self, now: Instant) {
        let interval = self.srtt().div_f64(self.cwnd.max(1.0) * 1.25);
        // A little credit for idle time, so short bursts go out together.
        let earliest = now.checked_sub(interval * 2).unwrap_or(now);
        self.next_send = self.next_send.max(earliest) + interval;
    }

    /// The next segment: a lost one again, a queued skip, or new output.
    fn next_segment_to_send(&mut self) -> Option<Segment> {
        let oldest_lost = self
            .in_flight
            .iter()
            .filter(|(_, sent)| sent.lost)
            .min_by_key(|(_, sent)| sent.segment.start)
            .map(|(&order, _)| order);
        if let Some(order) = oldest_lost {
            return self.in_flight.remove(&order).map(|sent| sent.segment);
        }
        if let Some(segment) = self.queued.pop_front() {
            return Some(segment);
        }
        let segment = self.next_output_segment();
        if segment.is_none() {
            self.maybe_output = false;
        }
        segment
    }

    fn next_output_segment(&mut self) -> Option<Segment> {
        let frontier = self.frontier?;
        let skipping = self
            .interrupted_at
            .is_some_and(|at| at.elapsed() < skip::SKIP_WINDOW);
        // After Ctrl-C, the skip starts at what the client has: what is on the way, and the
        // holes in it that losses left, are skipped too instead of waited for.
        let from = if skipping && !self.in_flight.values().any(|sent| sent.segment.skip) {
            self.acked
        } else {
            frontier
        };
        if let Some(plan) = daemon::plan_skip(&self.session, from, &self.alt_screen, skipping) {
            if from < frontier {
                self.in_flight.clear();
            }
            self.alt_screen.set_active(plan.alt_screen);
            self.queued.extend(skip_segments(from, &plan));
            self.frontier = Some(plan.to);
            if plan.alt_screen {
                self.session.redraw();
            }
            return self.queued.pop_front();
        }
        let (start, data) = {
            let state = self.session.state();
            if frontier >= state.log.end() {
                return None;
            }
            state.log.read_range(frontier, MAX_RAW_SEGMENT)
        };
        let segment = Segment::fit(start, &data, MAX_SEGMENT_PAYLOAD);
        self.alt_screen
            .observe(&data[..(segment.end - start) as usize]);
        self.frontier = Some(segment.end);
        Some(segment)
    }

    fn packet(&mut self, segment: Option<Segment>, now: Instant) -> Vec<u8> {
        let timing = Timing {
            ts: now_ms(),
            echo_ts: self.peer_ts.map(|(ts, _)| ts),
            echo_delay_ms: self
                .peer_ts
                .map(|(_, at)| now.duration_since(at).as_millis().min(u128::from(u16::MAX)) as u16)
                .unwrap_or(0),
        };
        let body = Body::Server(ServerPacket {
            timing,
            input_received: self.input_received,
            echo: self.echo,
            exit: self.exit.map(|(code, end, _)| (code, end)),
            outbox: self.outbox,
            segment,
        });
        self.seq += 1;
        self.reply_due = None;
        self.key
            .seal(self.id, self.seq, Direction::ToClient, &body.encode())
    }

    fn transmit(&self, bytes: &[u8], addr: SocketAddr, socket: usize) {
        let _ = self.server.sockets[socket].send_to(bytes, addr);
    }
}

/// The segments of a skip: its replacement split to fit datagrams, each piece standing for
/// part of the skipped output.
fn skip_segments(from: u64, plan: &skip::Plan) -> Vec<Segment> {
    let whole = Segment::skip(from, plan.to, &plan.replacement);
    let pieces: Vec<&[u8]> = plan.replacement.chunks(MAX_SEGMENT_PAYLOAD).collect();
    let count = pieces.len() as u64;
    // Each piece stands for at least one byte of output; a skip that short goes whole.
    if whole.payload.len() <= MAX_SEGMENT_PAYLOAD || count > plan.to - from {
        return vec![whole];
    }
    pieces
        .into_iter()
        .enumerate()
        .map(|(index, piece)| {
            let start = from + index as u64;
            let end = if index as u64 + 1 == count {
                plan.to
            } else {
                start + 1
            };
            Segment::skip(start, end, piece)
        })
        .collect()
}

#[cfg(test)]
#[path = "udp_server_tests.rs"]
mod tests;
