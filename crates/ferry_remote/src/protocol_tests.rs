use std::io::Cursor;

use super::*;

#[test]
fn messages_round_trip() {
    let client = [
        ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::Attach(AttachRequest {
                session: "work".into(),
                client_id: "c1".into(),
                cols: 80,
                rows: 24,
                resume_output_offset: Some(42),
                history_bytes: 0,
                env: vec![("TERM".into(), "xterm-256color".into())],
                cwd: Some("~/repos".into()),
                features: vec![feature::FLOW.into(), feature::UDP.into()],
                client: Some(Box::new(ClientIdentity {
                    machine_hash: Some("0123456789abcdef0123456789abcdef".into()),
                    hostname: "mac".into(),
                    username: "me".into(),
                    app: "ferry".into(),
                    device_id: Some("d1".into()),
                    inbox: true,
                })),
            }),
        }),
        ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::List,
        }),
        ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::History {
                session: "work".into(),
                max_bytes: 1024,
                before_attach: true,
            },
        }),
        ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::Kill {
                session: "work".into(),
            },
        }),
        ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::Info,
        }),
        ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::Receivers {
                session: Some("work".into()),
            },
        }),
        ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::OutboxChanged {
                devices: vec!["d1".into(), "d2".into()],
            },
        }),
        ClientMessage::Input {
            offset: 7,
            data: b"ls\r".to_vec(),
        },
        ClientMessage::Resize {
            cols: 100,
            rows: 30,
        },
        ClientMessage::Ping,
        ClientMessage::OutputAck { received: 1 << 40 },
    ];
    let mut stream = Vec::new();
    for message in &client {
        stream.extend(message.encode());
    }
    let mut reader = Cursor::new(stream);
    for message in &client {
        assert_eq!(&ClientMessage::read_from(&mut reader).unwrap(), message);
    }

    let server = [
        ServerMessage::Attached(Attached {
            created: true,
            output_offset: 3,
            truncated: false,
            input_received: 0,
            shell: "/bin/zsh".into(),
            busy: false,
            features: vec![feature::SKIP.into()],
            udp: Some(UdpOffer {
                port: 60001,
                channel: 7,
                key: "a2V5".into(),
            }),
            integration: Some(IntegrationReplay {
                session_id: 42,
                replay: "aG9va3M=".into(),
                running: true,
            }),
        }),
        ServerMessage::Output {
            offset: 3,
            data: vec![0, 27, 255],
        },
        ServerMessage::InputAck { received: 9 },
        ServerMessage::Exited { code: -1 },
        ServerMessage::Pong,
        ServerMessage::Sessions(vec![SessionInfo {
            name: "work".into(),
            shell: "/bin/bash".into(),
            created_unix: 1,
            last_output_unix: 2,
            attached_clients: 1,
            busy: true,
            exited: false,
            exit_code: None,
            ended_unix: None,
            integrated: false,
            reclaim_at_unix: Some(3),
        }]),
        ServerMessage::History(b"earlier\r\n".to_vec()),
        ServerMessage::Info(DaemonInfo {
            version: "0.3.0".into(),
            running_sessions: 2,
            pid: 42,
            config: Some(Box::new(crate::config::Config::default())),
        }),
        ServerMessage::Error("nope".into()),
        ServerMessage::Skipped {
            from: 10,
            to: 5000,
            data: b"\x1b[?1049h".to_vec(),
        },
        ServerMessage::EchoAck {
            input: 4,
            output: 99,
        },
        ServerMessage::Receivers(vec!["d1".into()]),
        ServerMessage::OutboxChanged,
    ];
    let mut stream = Vec::new();
    for message in &server {
        stream.extend(message.encode());
    }
    let mut reader = Cursor::new(stream);
    for message in &server {
        assert_eq!(&ServerMessage::read_from(&mut reader).unwrap(), message);
    }
}

#[test]
fn versions() {
    assert!(is_older_version("0.2.0", "0.3.0"));
    assert!(is_older_version("0.9.9", "0.10.0"));
    assert!(!is_older_version("0.3.0", "0.3.0"));
    assert!(!is_older_version("1.0.0", "0.9.0"));
}

#[test]
fn rejects_bad_frames() {
    assert!(ServerMessage::read_from(&mut Cursor::new(vec![0, 0, 0, 0])).is_err());
    assert!(ServerMessage::read_from(&mut Cursor::new(vec![1, 0, 0, 0, 250])).is_err());
    let huge = ((MAX_FRAME_LEN + 1) as u32).to_le_bytes();
    assert!(ServerMessage::read_from(&mut Cursor::new(huge.to_vec())).is_err());
}

#[test]
fn attach_messages_from_older_peers_still_parse() {
    // An attach request and answer as protocol 3 clients and daemons wrote them.
    let request: AttachRequest = serde_json::from_str(
        r#"{"session":"s","client_id":"c","cols":80,"rows":24,"resume_output_offset":null,"history_bytes":0,"env":[]}"#,
    )
    .unwrap();
    assert!(request.features.is_empty());
    let attached: Attached = serde_json::from_str(
        r#"{"created":false,"output_offset":0,"truncated":false,"input_received":0,"shell":"sh","busy":false}"#,
    )
    .unwrap();
    assert!(!attached.has_feature(feature::FLOW));
    assert_eq!(attached.udp, None);
}
