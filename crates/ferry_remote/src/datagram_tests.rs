use super::*;

fn key() -> ChannelKey {
    ChannelKey::from_bytes(&[7u8; KEY_LEN]).unwrap()
}

#[test]
fn sealed_packets_open_only_with_the_key_and_direction() {
    let packet = key().seal(42, 9, Direction::ToServer, b"hello");
    assert_eq!(channel_of(&packet), Some(42));
    assert_eq!(
        key().open(Direction::ToServer, &packet),
        Some((9, b"hello".to_vec()))
    );
    assert_eq!(key().open(Direction::ToClient, &packet), None);
    let other = ChannelKey::from_bytes(&[8u8; KEY_LEN]).unwrap();
    assert_eq!(other.open(Direction::ToServer, &packet), None);

    let mut tampered = packet.clone();
    tampered[3] ^= 1;
    assert_eq!(key().open(Direction::ToServer, &tampered), None);
}

#[test]
fn unknown_channel_replies_are_recognised() {
    let reply = unknown_channel_reply(5);
    assert!(is_unknown_channel_reply(&reply, 5));
    assert!(!is_unknown_channel_reply(&reply, 6));
    assert_eq!(key().open(Direction::ToClient, &reply), None);
}

#[test]
fn bodies_round_trip() {
    let client = Body::Client(ClientPacket {
        timing: Timing {
            ts: 1,
            echo_ts: Some(2),
            echo_delay_ms: 3,
        },
        output_received: 100,
        sacks: vec![(200, 300), (400, 410)],
        cols: 80,
        rows: 24,
        input_offset: 7,
        input: b"ls\r".to_vec(),
        want_reply: true,
        wants_echo: true,
        focus: None,
    });
    assert_eq!(Body::decode(&client.encode()), Some(client));
    let client = Body::Client(ClientPacket {
        cols: 50,
        rows: 20,
        focus: Some(3),
        input_offset: 9,
        input: b"q".to_vec(),
        ..ClientPacket::default()
    });
    assert_eq!(Body::decode(&client.encode()), Some(client));

    let server = Body::Server(ServerPacket {
        timing: Timing {
            ts: 5,
            echo_ts: None,
            echo_delay_ms: 0,
        },
        input_received: 10,
        echo: EchoAck {
            input: 9,
            output: 1000,
        },
        exit: Some((3, 2000)),
        outbox: Some(7),
        segment: Some(Segment::output(100, &[b'a'; 500])),
    });
    let decoded = Body::decode(&server.encode()).unwrap();
    assert_eq!(decoded, server);
    let Body::Server(ServerPacket {
        segment: Some(segment),
        ..
    }) = decoded
    else {
        panic!("not a server packet");
    };
    assert!(segment.deflated);
    assert_eq!(segment.data().unwrap(), vec![b'a'; 500]);
    assert_eq!(segment.end, 600);

    assert_eq!(Body::decode(&Body::Close.encode()), Some(Body::Close));
    assert_eq!(Body::decode(&[]), None);
    assert_eq!(Body::decode(&[kind::SERVER, 0, 1]), None);
}

#[test]
fn rtt_estimate_follows_echoes() {
    let mut rtt = RttEstimator::default();
    let timing = Timing {
        ts: 0,
        echo_ts: Some(1000),
        echo_delay_ms: 20,
    };
    assert_eq!(rtt.observe(&timing, 1120), Some(100.0));
    assert_eq!(rtt.srtt_ms(), 100.0);
    assert_eq!(rtt.min_ms(), 100.0);
    assert!(rtt.rto_ms(0.0) <= 1000.0);
    assert_eq!(
        rtt.observe(
            &Timing {
                ts: 0,
                echo_ts: None,
                echo_delay_ms: 0
            },
            2000
        ),
        None
    );
}

#[test]
fn segments_fit_in_a_datagram() {
    // Repetitive output: much more than a datagram's worth fits, deflated.
    let mut text = Vec::new();
    for i in 0..400 {
        text.extend_from_slice(format!("\x1b[3;1HTICK abcd {i:07} 12345678\x1b[K").as_bytes());
    }
    let segment = Segment::fit(10, &text, MAX_SEGMENT_PAYLOAD);
    assert!(segment.deflated);
    assert!(segment.payload.len() <= MAX_SEGMENT_PAYLOAD);
    assert!(segment.end - segment.start > 4 * MAX_SEGMENT_PAYLOAD as u64);
    let len = (segment.end - segment.start) as usize;
    assert_eq!(segment.data().unwrap(), text[..len]);

    // Random bytes do not compress: a datagram's worth as it is.
    let mut noise = vec![0u8; 5000];
    random_bytes(&mut noise).unwrap();
    let segment = Segment::fit(0, &noise, MAX_SEGMENT_PAYLOAD);
    assert!(!segment.deflated);
    assert_eq!(segment.payload, noise[..MAX_SEGMENT_PAYLOAD]);

    let segment = Segment::fit(0, b"short", MAX_SEGMENT_PAYLOAD);
    assert_eq!((segment.end, segment.deflated), (5, false));
}

#[test]
fn the_outbox_count_is_only_sent_when_there_is_one() {
    let without = ServerPacket {
        input_received: 1,
        ..ServerPacket::default()
    };
    let with = ServerPacket {
        outbox: Some(300),
        ..without.clone()
    };
    let without_bytes = Body::Server(without.clone()).encode();
    let with_bytes = Body::Server(with.clone()).encode();
    assert!(with_bytes.len() > without_bytes.len());
    assert_eq!(Body::decode(&without_bytes), Some(Body::Server(without)));
    assert_eq!(Body::decode(&with_bytes), Some(Body::Server(with)));
}
