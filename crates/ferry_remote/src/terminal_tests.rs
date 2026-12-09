use super::*;

#[test]
fn tracks_the_alternate_screen_across_chunks() {
    let mut tracker = AltScreenTracker::default();
    tracker.observe(b"hello \x1b[?104");
    assert!(!tracker.is_active());
    tracker.observe(b"9h vim");
    assert!(tracker.is_active());
    tracker.observe(b"\x1b[?1049l$ ");
    assert!(!tracker.is_active());
    tracker.observe(b"\x1b[?47h");
    assert!(tracker.is_active());
}

#[test]
fn link_state_sequences_are_private_oscs() {
    assert_eq!(
        link_state_sequence(LinkState::Up, "main"),
        "\x1b]6973;link=up;session=main\x07"
    );
    assert_eq!(
        link_state_sequence(LinkState::Down, "main"),
        "\x1b]6973;link=down;session=main\x07"
    );
    assert_eq!(
        link_state_sequence(LinkState::Off, "main"),
        "\x1b]6973;link=off\x07"
    );
}

/// Writes `pieces` through [`WholeChars`], returning what reached the terminal after each.
fn whole_chars(pieces: &[&[u8]]) -> Vec<Vec<u8>> {
    let mut out = WholeChars::new(Vec::new());
    let mut seen = 0;
    let mut written = Vec::new();
    for piece in pieces {
        out.write_all(piece).unwrap();
        written.push(out.inner[seen..].to_vec());
        seen = out.inner.len();
    }
    written
}

#[test]
fn finds_characters_cut_off_at_the_end() {
    let zhong = "中".as_bytes();
    let emoji = "😀".as_bytes();
    assert_eq!(unfinished_char_len(b""), 0);
    assert_eq!(unfinished_char_len(b"abc"), 0);
    assert_eq!(unfinished_char_len(zhong), 0);
    assert_eq!(unfinished_char_len(&zhong[..1]), 1);
    assert_eq!(unfinished_char_len(&zhong[..2]), 2);
    assert_eq!(unfinished_char_len(&[b"ab", &emoji[..3]].concat()), 3);
    assert_eq!(unfinished_char_len(emoji), 0);
    assert_eq!(unfinished_char_len("é".as_bytes()), 0);
    // Not UTF-8: written as it is.
    assert_eq!(unfinished_char_len(&[0x80, 0x80, 0x80]), 0);
    assert_eq!(unfinished_char_len(&[0xFF]), 0);
}

#[test]
fn holds_a_cut_off_character_until_the_rest_comes() {
    let zhong = "中".as_bytes();
    let written = whole_chars(&[b"ab", &[b"c", &zhong[..2]].concat(), &zhong[2..], b"d"]);
    assert_eq!(
        written,
        vec![b"ab".to_vec(), b"c".to_vec(), zhong.to_vec(), b"d".to_vec()]
    );
    let emoji = "😀".as_bytes();
    let written = whole_chars(&[&emoji[..1], &emoji[1..2], &emoji[2..]]);
    assert_eq!(written, vec![vec![], vec![], emoji.to_vec()]);
}

#[test]
fn writes_its_own_sequences_between_whole_characters() {
    // A reconnection: output cut off inside a character, then the link state, then the rest.
    let zhong = "中".as_bytes();
    let link = link_state_sequence(LinkState::Up, "main");
    let written = whole_chars(&[&zhong[..2], link.as_bytes(), &zhong[2..]]);
    assert_eq!(
        written,
        vec![vec![], link.as_bytes().to_vec(), zhong.to_vec()]
    );
}

#[test]
fn drops_a_character_that_never_goes_on() {
    let zhong = "中".as_bytes();
    let written = whole_chars(&[&zhong[..2], b"x", &zhong[..1], &zhong[1..]]);
    // The first, broken one waits behind `x`, then gives way to the next cut-off character.
    assert_eq!(written, vec![vec![], b"x".to_vec(), vec![], zhong.to_vec()]);
}
