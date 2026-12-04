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

fn redacting(capacity: usize) -> OutputLog {
    OutputLog::new(capacity).with_redactor(Some(Arc::new(Redactor::builtin())))
}

#[test]
fn masks_secrets_as_output_is_kept() {
    let mut log = redacting(1 << 20);
    log.push(b"$ export DB_PASSWORD=hunter2x\r\n");
    assert_eq!(
        log.read_from(0).1,
        b"$ export DB_PASSWORD=********\r\n".to_vec()
    );
}

#[test]
fn masks_secrets_split_between_reads() {
    let mut log = redacting(1 << 20);
    log.push(b"proxy http://user:S3cr");
    log.push(b"etPass@10.0.0.1:7891 ok");
    assert_eq!(
        log.read_from(0).1,
        b"proxy http://user:**********@10.0.0.1:7891 ok".to_vec()
    );
    assert_eq!(log.end(), 45);
}

#[test]
fn keeps_offsets_when_masking_after_eviction() {
    let mut log = redacting(32);
    log.push(b"0123456789012345678901234567890123456789");
    log.push(b" A_TOKEN=abc123 ");
    assert_eq!((log.start(), log.end()), (24, 56));
    assert_eq!(
        log.read_from(0).1,
        b"4567890123456789 A_TOKEN=****** ".to_vec()
    );
}

#[test]
fn keeps_secrets_without_a_redactor() {
    let mut log = OutputLog::new(1 << 20);
    log.push(b"DB_PASSWORD=hunter2x");
    assert_eq!(log.read_from(0).1, b"DB_PASSWORD=hunter2x".to_vec());
}
