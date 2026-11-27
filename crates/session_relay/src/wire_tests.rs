use session_sharing_protocol::common::OrderedTerminalEventType;

use super::*;

fn events_frame(len: usize) -> HostFrame {
    // Bytes that do not compress well, so that the frame needs several chunks.
    let bytes = (0..len)
        .map(|i| (i.wrapping_mul(2654435761) >> 7) as u8)
        .collect();
    HostFrame::Events {
        seq: 7,
        events: vec![OrderedTerminalEvent {
            event_no: 3,
            event_type: OrderedTerminalEventType::PtyBytesRead { bytes },
        }],
    }
}

fn pty_bytes(frame: HostFrame) -> Vec<u8> {
    let HostFrame::Events { events, .. } = frame else {
        panic!("expected an events frame");
    };
    let OrderedTerminalEventType::PtyBytesRead { bytes } = events[0].event_type.clone() else {
        panic!("expected pty bytes");
    };
    bytes
}

#[test]
fn a_small_frame_is_one_chunk() {
    let chunks = encode(1, &ViewerFrame::Resend { from: 42 }).unwrap();
    assert_eq!(chunks.len(), 1);
    let frame: ViewerFrame = Reassembler::default()
        .push("viewer", chunks[0].clone())
        .unwrap()
        .expect("frame should be complete");
    assert!(matches!(frame, ViewerFrame::Resend { from: 42 }));
}

#[test]
fn a_large_frame_survives_chunks_arriving_out_of_order() {
    let original = pty_bytes(events_frame(400_000));
    let mut chunks = encode(9, &events_frame(400_000)).unwrap();
    assert!(chunks.len() > 2);
    assert!(chunks.iter().all(|chunk| chunk.z.len() <= MAX_CHUNK_LEN));
    chunks.reverse();

    let mut reassembler = Reassembler::default();
    let last = chunks.pop().unwrap();
    for chunk in chunks {
        let frame: Option<HostFrame> = reassembler.push("sharer", chunk).unwrap();
        assert!(frame.is_none());
    }
    let frame: HostFrame = reassembler.push("sharer", last).unwrap().unwrap();
    assert_eq!(pty_bytes(frame), original);
}

#[test]
fn frames_from_different_senders_do_not_mix() {
    let a = encode(1, &events_frame(300_000)).unwrap();
    let b = encode(1, &events_frame(200_000)).unwrap();
    let mut reassembler = Reassembler::default();
    let mut done = Vec::new();
    for (chunk_a, chunk_b) in a.iter().zip(b.iter().chain(std::iter::repeat(&b[0]))) {
        if let Some(frame) = reassembler.push::<HostFrame>("a", chunk_a.clone()).unwrap() {
            done.push(pty_bytes(frame).len());
        }
        if let Some(frame) = reassembler.push::<HostFrame>("b", chunk_b.clone()).unwrap() {
            done.push(pty_bytes(frame).len());
        }
    }
    done.sort_unstable();
    assert_eq!(done, vec![200_000, 300_000]);
}

#[test]
fn malformed_chunks_are_rejected() {
    let mut reassembler = Reassembler::default();
    let chunk = |i, n, z: &str| Chunk {
        id: 1,
        i,
        n,
        z: z.to_owned(),
    };
    assert!(reassembler
        .push::<ViewerFrame>("v", chunk(0, 0, ""))
        .is_err());
    assert!(reassembler
        .push::<ViewerFrame>("v", chunk(2, 2, ""))
        .is_err());
    assert!(reassembler
        .push::<ViewerFrame>("v", chunk(0, 1, "not base64!"))
        .is_err());
    assert!(reassembler
        .push::<ViewerFrame>("v", chunk(0, MAX_CHUNKS + 1, ""))
        .is_err());
}

#[test]
fn line_chunks_keep_the_chunk_fields_flat() {
    let line = LineChunk {
        conn: Some("c1".to_owned()),
        chunk: Chunk {
            id: 2,
            i: 0,
            n: 1,
            z: "abc".to_owned(),
        },
    };
    let json = serde_json::to_value(&line).unwrap();
    assert_eq!(
        json,
        serde_json::json!({ "conn": "c1", "id": 2, "i": 0, "n": 1, "z": "abc" })
    );
}
