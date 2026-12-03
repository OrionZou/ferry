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
