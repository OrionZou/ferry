use super::*;

#[test]
fn keeps_the_most_recent_bytes() {
    let mut log = OutputLog::new(5);
    log.push(b"abc");
    assert_eq!(log.read_from(0), (0, b"abc".to_vec()));
    log.push(b"defg");
    assert_eq!((log.start(), log.end()), (2, 7));
    assert_eq!(log.read_from(0), (2, b"cdefg".to_vec()));
    assert_eq!(log.read_from(4), (4, b"efg".to_vec()));
    assert_eq!(log.read_from(7), (7, Vec::new()));
    assert_eq!(log.read_from(99), (7, Vec::new()));
}

#[test]
fn reads_ranges() {
    let mut log = OutputLog::new(5);
    log.push(b"abcdefg");
    assert_eq!(log.read_range(3, 2), (3, b"de".to_vec()));
    assert_eq!(log.read_range(0, 2), (2, b"cd".to_vec()));
    assert_eq!(log.read_range(6, 10), (6, b"g".to_vec()));
}

#[test]
fn remembers_state_changes_of_dropped_output() {
    let mut log = OutputLog::new(8);
    log.push(b"\x1b[?1049hxxxxxxxx");
    assert_eq!(log.start(), 8);
    assert!(log.evicted().alt_screen());
}
