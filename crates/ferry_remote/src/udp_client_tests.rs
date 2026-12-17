use super::*;

fn link() -> UdpLink {
    let key = ChannelKey::from_bytes(&[1u8; 32]).unwrap();
    let deliver: Deliver = Arc::new(|_| true);
    UdpLink::new(9, key, vec!["127.0.0.1:9".parse().unwrap()], 1, deliver).unwrap()
}

fn data(start: u64, bytes: &[u8]) -> Segment {
    Segment::output(start, bytes)
}

#[test]
fn puts_segments_back_in_order() {
    let mut link = link();
    let now = Instant::now();
    assert!(link.accept_segment(data(5, b"fgh"), 0, now).is_empty());
    assert_eq!(link.sacks(), vec![(5, 8)]);
    let ready = link.accept_segment(data(0, b"abcde"), 0, now);
    let starts: Vec<u64> = ready.iter().map(|segment| segment.start).collect();
    assert_eq!(starts, vec![0, 5]);
    assert!(link.sacks().is_empty());
}

#[test]
fn drops_what_it_already_has() {
    let mut link = link();
    let now = Instant::now();
    assert!(link.accept_segment(data(0, b"abc"), 3, now).is_empty());
    // Overlapping the start: passed on, the client leaves out what it has.
    let ready = link.accept_segment(data(2, b"cde"), 3, now);
    assert_eq!(ready.len(), 1);
}

#[test]
fn skips_count_as_one_piece() {
    let mut link = link();
    let now = Instant::now();
    let ready = link.accept_segment(Segment::skip(0, 1000, b"\x1b[?1049h"), 0, now);
    assert_eq!(ready.len(), 1);
    assert!(ready[0].skip);
    // A skip the client is partway into still moves it to the skip's end.
    let ready = link.accept_segment(Segment::skip(500, 2000, b""), 1000, now);
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0].end, 2000);
}

#[test]
fn a_repeat_just_after_the_ack_is_not_acknowledged_again() {
    let mut link = link();
    let now = Instant::now();
    link.ack_due = None;
    // The client acknowledged up to 3 just now: the daemon's repeat of [0, 3) needs no answer.
    link.last_ack = Some((3, now));
    assert!(link.accept_segment(data(0, b"abc"), 3, now).is_empty());
    assert_eq!(link.ack_due, None);
    // Long after the acknowledgement, the same segment means it was lost.
    let later = now + Duration::from_secs(5);
    assert!(link.accept_segment(data(0, b"abc"), 3, later).is_empty());
    assert_eq!(link.ack_due, Some(later));
}

/// What the client tells the link while nobody types.
fn idle() -> ClientState<'static> {
    ClientState {
        next_output: 0,
        input_offset: 0,
        unacked_input: &[],
        cols: 80,
        rows: 24,
        wants_echo: false,
        focus: None,
    }
}

fn daemon() -> SocketAddr {
    "127.0.0.1:9".parse().unwrap()
}

/// A packet from the daemon as it arrives, numbered `seq`. Its timing shows a round trip of
/// about a millisecond, so an answer is due within the least time the link allows (40 ms).
fn from_daemon(seq: u64, segment: Option<Segment>) -> Vec<u8> {
    let key = ChannelKey::from_bytes(&[1u8; 32]).unwrap();
    let body = Body::Server(ServerPacket {
        timing: Timing {
            ts: seq as u32,
            echo_ts: Some(now_ms().saturating_sub(1)),
            echo_delay_ms: 0,
        },
        segment,
        ..ServerPacket::default()
    });
    key.seal(9, seq, Direction::ToClient, &body.encode())
}

/// After this much silence the client says that the connection is lost.
const NOTICE: Duration = Duration::from_millis(1500);

/// A link the daemon has answered on, at `start` + 10 ms; `at(ms)` is `start` + ms.
fn answered_link() -> (UdpLink, impl Fn(u64) -> Instant) {
    let mut link = link();
    let start = Instant::now();
    let at = move |ms: u64| start + Duration::from_millis(ms);
    link.poll(at(0), &idle());
    assert!(link
        .receive(daemon(), &from_daemon(1, None), at(10))
        .is_some());
    (link, at)
}

#[test]
fn a_heartbeat_answered_a_little_late_is_not_silence() {
    let (mut link, at) = answered_link();
    // The loop that polls is not exact: the heartbeat goes 80 ms after it was due, ...
    link.poll(at(3_090), &idle());
    assert_eq!(link.silence(at(3_090)), Duration::ZERO);
    // ... and its answer takes 60 ms, longer than answers usually do.
    link.poll(at(3_140), &idle());
    assert!(link.silence(at(3_140)) < NOTICE);
    assert!(link
        .receive(daemon(), &from_daemon(2, None), at(3_150))
        .is_some());
    link.poll(at(3_160), &idle());
    assert_eq!(link.silence(at(3_160)), Duration::ZERO);
}

#[test]
fn silence_counts_from_the_question_that_got_no_answer() {
    let (mut link, at) = answered_link();
    link.poll(at(3_010), &idle());
    assert_eq!(link.silence(at(3_010)), Duration::ZERO);
    // Within the time an answer takes.
    link.poll(at(3_030), &idle());
    assert_eq!(link.silence(at(3_030)), Duration::ZERO);
    // Overdue: silent since the link asked, not since it last heard anything.
    link.poll(at(3_110), &idle());
    assert_eq!(link.silence(at(3_110)), Duration::from_millis(100));
    link.poll(at(4_400), &idle());
    assert!(link.silence(at(4_400)) < NOTICE);
    link.poll(at(4_600), &idle());
    assert!(link.silence(at(4_600)) >= NOTICE);
    // Anything from the daemon ends it.
    assert!(link
        .receive(daemon(), &from_daemon(2, None), at(4_700))
        .is_some());
    link.poll(at(4_710), &idle());
    assert_eq!(link.silence(at(4_710)), Duration::ZERO);
}

#[test]
fn a_keystroke_confirmed_a_little_late_is_not_silence() {
    let (mut link, at) = answered_link();
    let typed = ClientState {
        unacked_input: b"x",
        ..idle()
    };
    // Typed after a pause of a few seconds; the confirmation takes 70 ms.
    link.poll(at(2_500), &typed);
    link.poll(at(2_560), &typed);
    assert!(link.silence(at(2_560)) < NOTICE);
    assert!(link
        .receive(daemon(), &from_daemon(2, None), at(2_570))
        .is_some());
    link.poll(at(2_580), &typed);
    assert_eq!(link.silence(at(2_580)), Duration::ZERO);
}

#[test]
fn silence_lasts_until_something_arrives() {
    let (mut link, at) = answered_link();
    let typed = ClientState {
        unacked_input: b"x",
        ..idle()
    };
    link.poll(at(2_500), &typed);
    // The keystroke is sent again and again; none of that makes the daemon less silent.
    let mut last = Duration::ZERO;
    for ms in (2_600..6_000).step_by(50) {
        link.poll(at(ms), &typed);
        let silence = link.silence(at(ms));
        assert!(silence > last, "at {ms}: {silence:?} after {last:?}");
        last = silence;
    }
    assert_eq!(last, Duration::from_millis(3_450));
}

#[test]
fn output_that_stops_short_is_silence_from_its_last_packet() {
    let mut link = link();
    let start = Instant::now();
    let at = move |ms: u64| start + Duration::from_millis(ms);
    link.poll(at(0), &idle());
    // Output arrives every 50 ms for half a second, then nothing.
    let mut next = 0;
    for (seq, ms) in (0..=500).step_by(50).enumerate() {
        let segment = data(next, b"line\n");
        let packet = from_daemon(seq as u64 + 1, Some(segment.clone()));
        assert!(link.receive(daemon(), &packet, at(ms)).is_some());
        for segment in link.accept_segment(segment, next, at(ms)) {
            next = segment.end;
        }
    }
    let state = ClientState {
        next_output: next,
        ..idle()
    };
    link.poll(at(600), &state);
    assert_eq!(link.silence(at(600)), Duration::ZERO);
    link.poll(at(750), &state);
    assert_eq!(link.silence(at(750)), Duration::from_millis(250));
    // It does not end by itself two seconds after the output stopped.
    link.poll(at(2_600), &state);
    assert_eq!(link.silence(at(2_600)), Duration::from_millis(2_100));
}

#[test]
fn output_that_just_ended_is_not_silence_once_the_daemon_answers() {
    let mut link = link();
    let start = Instant::now();
    let at = move |ms: u64| start + Duration::from_millis(ms);
    link.poll(at(0), &idle());
    let mut next = 0;
    for (seq, ms) in (0..=500).step_by(50).enumerate() {
        let segment = data(next, b"line\n");
        let packet = from_daemon(seq as u64 + 1, Some(segment.clone()));
        assert!(link.receive(daemon(), &packet, at(ms)).is_some());
        for segment in link.accept_segment(segment, next, at(ms)) {
            next = segment.end;
        }
    }
    let state = ClientState {
        next_output: next,
        ..idle()
    };
    // The program stopped printing: the link asks, and the daemon says it is there.
    link.poll(at(750), &state);
    assert!(link.silence(at(750)) > Duration::ZERO);
    assert!(link
        .receive(daemon(), &from_daemon(100, None), at(760))
        .is_some());
    link.poll(at(800), &state);
    assert_eq!(link.silence(at(800)), Duration::ZERO);
}
