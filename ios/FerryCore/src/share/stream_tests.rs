use super::*;

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn dcs(json: &str) -> Vec<u8> {
    format!("\x1bP$d{}\x1b\\", hex(json)).into_bytes()
}

#[test]
fn passes_ordinary_output_and_reads_dcs_hooks() {
    let mut splitter = Splitter::default();
    let mut input = b"a\x1b[31mb".to_vec();
    input.extend(dcs(r#"{"hook":"Precmd","value":{"pwd":"/tmp"}}"#));
    input.extend_from_slice(b"c\x1b]0;title\x07");
    let pieces = splitter.feed(&input);
    assert_eq!(pieces.len(), 3);
    assert_eq!(pieces[0], Piece::Plain(b"a\x1b[31mb".to_vec()));
    let Piece::Hook(hook) = &pieces[1] else {
        panic!("expected a hook");
    };
    assert_eq!(hook.name, "Precmd");
    assert_eq!(hook.field("pwd").as_deref(), Some("/tmp"));
    assert_eq!(pieces[2], Piece::Plain(b"c\x1b]0;title\x07".to_vec()));
}

#[test]
fn joins_sequences_split_across_chunks() {
    let mut splitter = Splitter::default();
    let whole = dcs(r#"{"hook":"CommandFinished","value":{"exit_code":2,"next_block_id":"b-2"}}"#);
    let (first, second) = whole.split_at(7);
    let mut out = splitter.feed(&[b"x".as_slice(), first].concat());
    assert_eq!(out, vec![Piece::Plain(b"x".to_vec())]);
    out = splitter.feed(&[second, b"y"].concat());
    let Piece::Hook(hook) = &out[0] else {
        panic!("expected a hook");
    };
    assert_eq!(hook.field("exit_code").as_deref(), Some("2"));
    assert_eq!(hook.field("next_block_id").as_deref(), Some("b-2"));
    assert_eq!(out[1], Piece::Plain(b"y".to_vec()));
}

#[test]
fn reads_key_value_hooks_and_drops_private_oscs() {
    let mut splitter = Splitter::default();
    let input = b"\x1b]9278;k;A;Preexec\x07\x1b]9278;k;B;command;ls\x07\x1b]9278;k;C\x07\x1b]6973;up\x07\x1b]9277;A\x07out";
    let pieces = splitter.feed(input);
    assert_eq!(pieces.len(), 2);
    let Piece::Hook(hook) = &pieces[0] else {
        panic!("expected a hook");
    };
    assert_eq!(hook.name, "Preexec");
    assert_eq!(hook.field("command").as_deref(), Some("ls"));
    assert_eq!(pieces[1], Piece::Plain(b"out".to_vec()));
}

#[test]
fn keeps_an_escape_at_the_end_for_the_next_chunk() {
    let mut splitter = Splitter::default();
    assert_eq!(splitter.feed(b"ab\x1b"), vec![Piece::Plain(b"ab".to_vec())]);
    assert_eq!(
        splitter.feed(b"[0mc"),
        vec![Piece::Plain(b"\x1b[0mc".to_vec())]
    );
}
