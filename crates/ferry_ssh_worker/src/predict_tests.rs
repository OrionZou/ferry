use super::*;

const RTT: Option<f64> = Some(300.0);

fn ready() -> (Predictor, Vec<u8>) {
    let mut predictor = Predictor::new(20, 5);
    predictor.blocks_terminal = false;
    let mut out = Vec::new();
    predictor.output(&mut out, b"\x1b[2J\x1b[2;1H$ ").unwrap();
    out.clear();
    (predictor, out)
}

#[test]
fn shows_predictions_once_one_was_right() {
    let (mut predictor, mut out) = ready();
    // The first key of a run is not shown.
    predictor.input(&mut out, b"a", 0, RTT).unwrap();
    assert!(out.is_empty());
    assert!(predictor.wants_echo());
    // Its echo confirms it.
    predictor.output(&mut out, b"a").unwrap();
    assert_eq!(out, b"a");
    assert!(!predictor.wants_echo());
    out.clear();
    // The next one shows at once, underlined, at the cursor.
    predictor.input(&mut out, b"b", 1, RTT).unwrap();
    let shown = String::from_utf8(out.clone()).unwrap();
    assert!(shown.contains("\x1b[0;4m\x1b[2;4Hb"), "{shown:?}");
    out.clear();
    // The echo takes it back before passing the output on, which writes the same.
    predictor.output(&mut out, b"b").unwrap();
    let written = String::from_utf8(out).unwrap();
    assert!(
        written.starts_with("\x1b[2;4H\x1b[0m \x1b[2;4H\x1b[0m"),
        "{written:?}"
    );
    assert!(written.ends_with('b'));
}

#[test]
fn takes_back_wrong_predictions() {
    let (mut predictor, mut out) = ready();
    predictor.input(&mut out, b"a", 0, RTT).unwrap();
    predictor.output(&mut out, b"a").unwrap();
    out.clear();
    // A key the program does not echo, as in a password prompt.
    predictor.input(&mut out, b"x", 1, RTT).unwrap();
    assert!(!out.is_empty());
    out.clear();
    predictor
        .echo_ack(
            &mut out,
            EchoAck {
                input: 2,
                output: 100,
            },
            50,
        )
        .unwrap();
    assert!(out.is_empty(), "the output has not caught up yet");
    predictor
        .echo_ack(
            &mut out,
            EchoAck {
                input: 2,
                output: 100,
            },
            100,
        )
        .unwrap();
    let written = String::from_utf8(out.clone()).unwrap();
    assert!(written.contains("\x1b[2;4H\x1b[0m "), "{written:?}");
    assert!(!predictor.wants_echo());
    out.clear();
    // The next run starts unshown again.
    predictor.input(&mut out, b"y", 2, RTT).unwrap();
    assert!(out.is_empty());
}

#[test]
fn does_not_predict_without_reason() {
    let (mut predictor, mut out) = ready();
    // Fast links.
    predictor.input(&mut out, b"a", 0, Some(5.0)).unwrap();
    assert!(!predictor.wants_echo());
    // Control keys.
    predictor.input(&mut out, b"\r", 1, RTT).unwrap();
    assert!(!predictor.wants_echo());
    // A screen the model is not sure of.
    let mut unsure = Predictor::new(20, 5);
    unsure.blocks_terminal = false;
    unsure.input(&mut out, b"a", 0, RTT).unwrap();
    assert!(!unsure.wants_echo());
    // Ferry's and Warp's main screen.
    let (mut blocks, _) = ready();
    blocks.blocks_terminal = true;
    blocks.input(&mut out, b"a", 0, RTT).unwrap();
    assert!(!blocks.wants_echo());
    blocks.output(&mut out, b"\x1b[?1049h").unwrap();
    blocks.input(&mut out, b"a", 0, RTT).unwrap();
    assert!(blocks.wants_echo());
}
