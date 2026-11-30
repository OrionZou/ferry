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
