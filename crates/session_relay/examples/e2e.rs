//! Shares a session and views it against a real Supabase project, without the app.
//!
//! Needs two signed-in accounts, passed through the environment:
//! `RELAY_URL`, `RELAY_KEY`, `RELAY_TOKEN_A`, `RELAY_USER_A`, `RELAY_TOKEN_B`, `RELAY_USER_B`.

use std::env;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use futures::{FutureExt as _, SinkExt as _, StreamExt as _};
use session_relay::backend::Backend;
use session_relay::host::Profile;
use session_relay::transport::{share, view, Identity};
use session_sharing_protocol::common::{
    ActivePrompt, BlockId, BufferId, InputReplicaId, OrderedTerminalEvent,
    OrderedTerminalEventType, ParticipantId, Role, RoleRequestResponse, Scrollback,
    ScrollbackBlock, Selection, SessionId, UserID, WindowSize, WriteToPtyRequestId,
    WriteToPtySeqNo,
};
use session_sharing_protocol::sharer::{self, SessionEndedReason};
use session_sharing_protocol::viewer;
use websocket::{Message, WebsocketMessage as _};

const WAIT: Duration = Duration::from_secs(40);

fn var(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("{name} must be set"))
}

fn backend(token: String) -> Backend {
    Backend {
        client: Arc::new(http_client::Client::new()),
        project_url: var("RELAY_URL"),
        api_key: var("RELAY_KEY"),
        access_token: Arc::new(move || -> BoxFuture<'static, anyhow::Result<String>> {
            let token = token.clone();
            async move { Ok(token) }.boxed()
        }),
    }
}

fn identity(user_id: String, name: &str) -> Identity {
    Identity {
        user_id,
        profile: Profile {
            display_name: name.to_owned(),
            photo_url: None,
            email: None,
            is_anonymous: false,
        },
    }
}

struct End<Si, St> {
    sink: Si,
    stream: St,
}

impl<Si: websocket::Sink, St: websocket::Stream> End<Si, St> {
    async fn send(&mut self, json: String) {
        self.sink
            .send(Message::new(json))
            .await
            .expect("send failed");
    }

    /// Reads messages until `pick` accepts one.
    async fn until<T, M>(
        &mut self,
        what: &str,
        parse: fn(&str) -> M,
        mut pick: impl FnMut(M) -> Option<T>,
    ) -> T {
        let found = tokio::time::timeout(WAIT, async {
            loop {
                let message = self
                    .stream
                    .next()
                    .await
                    .unwrap_or_else(|| panic!("stream ended while waiting for {what}"))
                    .expect("stream error");
                if let Some(found) = pick(parse(message.text().expect("text frame"))) {
                    return found;
                }
            }
        })
        .await;
        found.unwrap_or_else(|_| panic!("timed out waiting for {what}"))
    }
}

fn from_sharer_json(text: &str) -> sharer::DownstreamMessage {
    sharer::DownstreamMessage::from_json(text).expect("sharer message")
}

fn from_viewer_json(text: &str) -> viewer::DownstreamMessage {
    viewer::DownstreamMessage::from_json(text).expect("viewer message")
}

fn pty(event_no: usize, bytes: Vec<u8>) -> String {
    sharer::UpstreamMessage::OrderedTerminalEvent(OrderedTerminalEvent {
        event_no,
        event_type: OrderedTerminalEventType::PtyBytesRead { bytes },
    })
    .to_json()
    .unwrap()
}

fn viewer_init(viewer_id: Option<ParticipantId>, last: Option<usize>) -> String {
    viewer::UpstreamMessage::Initialize(viewer::InitPayload {
        viewer_id,
        user_id: UserID::default(),
        last_received_event_no: last,
        latest_block_id: None,
        telemetry_context: None,
        feature_support: Default::default(),
    })
    .to_json()
    .unwrap()
}

fn noise(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i.wrapping_mul(2654435761) >> 7) as u8)
        .collect()
}

/// Prints what the library logs, so that a failing run explains itself.
struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.target().starts_with("session_relay") && metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("[{}] {}", record.level(), record.args());
        }
    }

    fn flush(&self) {}
}

#[tokio::main]
async fn main() {
    log::set_logger(&StderrLogger).expect("logger");
    log::set_max_level(log::LevelFilter::Info);
    let user_b = var("RELAY_USER_B");

    // --- The sharer starts a session ---------------------------------------------------
    let (transport, _files) = share(
        backend(var("RELAY_TOKEN_A")),
        identity(var("RELAY_USER_A"), "Sharer"),
    );
    tokio::spawn(transport.driver);
    let mut a = End {
        sink: transport.sink,
        stream: transport.stream,
    };
    a.send(
        sharer::UpstreamMessage::Initialize(sharer::InitPayload {
            scrollback: Scrollback {
                blocks: vec![ScrollbackBlock {
                    raw: b"earlier output".to_vec(),
                }],
                is_alt_screen_active: false,
            },
            active_prompt: ActivePrompt::PS1,
            window_size: WindowSize {
                num_rows: 24,
                num_cols: 80,
            },
            user_id: UserID::default(),
            selection: Selection::None,
            init_block_id: BlockId::from("block-0".to_owned()),
            input_replica_id: InputReplicaId::from("sharer-replica".to_owned()),
            telemetry_context: None,
            lifetime: Default::default(),
            universal_developer_input_context: None,
            source_type: Default::default(),
            source_task_id: None,
            feature_support: Default::default(),
        })
        .to_json()
        .unwrap(),
    )
    .await;
    let session_id: SessionId = a
        .until(
            "SessionInitialized",
            from_sharer_json,
            |message| match message {
                sharer::DownstreamMessage::SessionInitialized { session_id, .. } => {
                    Some(session_id)
                }
                sharer::DownstreamMessage::FailedToInitializeSession { reason } => {
                    panic!("failed to initialize: {reason:?}")
                }
                _ => None,
            },
        )
        .await;
    println!("ok: session created");

    for event_no in 0..3 {
        a.send(pty(event_no, format!("line {event_no}\n").into_bytes()))
            .await;
    }
    a.until("ack of event 2", from_sharer_json, |message| {
        matches!(
            message,
            sharer::DownstreamMessage::EventsProcessedAck {
                latest_processed_event_no: 2
            }
        )
        .then_some(())
    })
    .await;

    // --- A stranger cannot get in while the link is closed ------------------------------
    let transport = view(
        backend(var("RELAY_TOKEN_B")),
        identity(user_b.clone(), "Viewer"),
        session_id,
    )
    .await
    .expect("the session's service should be reachable");
    tokio::spawn(transport.driver);
    let mut stranger = End {
        sink: transport.sink,
        stream: transport.stream,
    };
    stranger.send(viewer_init(None, None)).await;
    stranger
        .until("refusal", from_viewer_json, |message| {
            matches!(message, viewer::DownstreamMessage::FailedToJoin { .. }).then_some(())
        })
        .await;
    println!("ok: refused while the link is closed");

    a.send(
        sharer::UpstreamMessage::UpdateLinkAccessLevel {
            role: Some(Role::Reader),
        }
        .to_json()
        .unwrap(),
    )
    .await;
    a.until("link opened", from_sharer_json, |message| {
        matches!(
            message,
            sharer::DownstreamMessage::LinkAccessLevelUpdateResponse(
                session_sharing_protocol::common::LinkAccessLevelUpdateResponse::Ok { .. }
            )
        )
        .then_some(())
    })
    .await;
    println!("ok: link opened for readers");

    // --- A viewer joins and replays the history -----------------------------------------
    let transport = view(
        backend(var("RELAY_TOKEN_B")),
        identity(user_b.clone(), "Viewer"),
        session_id,
    )
    .await
    .expect("the session's service should be reachable");
    tokio::spawn(transport.driver);
    let mut b = End {
        sink: transport.sink,
        stream: transport.stream,
    };
    b.send(viewer_init(None, None)).await;
    let viewer_id = b
        .until(
            "JoinedSuccessfully",
            from_viewer_json,
            |message| match message {
                viewer::DownstreamMessage::JoinedSuccessfully {
                    scrollback,
                    latest_event_no,
                    viewer_id,
                    participant_list,
                    ..
                } => {
                    assert_eq!(scrollback.blocks[0].raw, b"earlier output");
                    assert_eq!(latest_event_no, Some(2));
                    assert_eq!(
                        participant_list.sharer.info.profile_data.display_name,
                        "Sharer"
                    );
                    Some(viewer_id)
                }
                viewer::DownstreamMessage::FailedToJoin { reason } => {
                    panic!("failed to join: {reason:?}")
                }
                _ => None,
            },
        )
        .await;
    let mut replayed = Vec::new();
    b.until("history", from_viewer_json, |message| {
        if let viewer::DownstreamMessage::OrderedTerminalEvent(event) = message {
            replayed.push(event.event_no);
        }
        (replayed.len() == 3).then_some(())
    })
    .await;
    assert_eq!(replayed, vec![0, 1, 2]);
    println!("ok: viewer joined and replayed the history");

    a.until(
        "participant list",
        from_sharer_json,
        |message| match message {
            sharer::DownstreamMessage::ParticipantListUpdated(list) => {
                (list.present_viewers.len() == 1).then_some(())
            }
            _ => None,
        },
    )
    .await;
    println!("ok: sharer sees the viewer");

    // --- Live output, including a burst far larger than one broadcast --------------------
    a.send(pty(3, b"live\n".to_vec())).await;
    a.send(pty(4, noise(1_500_000))).await;
    a.send(pty(5, b"after\n".to_vec())).await;
    let mut live = Vec::new();
    b.until("live output", from_viewer_json, |message| {
        if let viewer::DownstreamMessage::OrderedTerminalEvent(event) = message {
            if let OrderedTerminalEventType::PtyBytesRead { bytes } = &event.event_type {
                live.push((event.event_no, bytes.len()));
                if event.event_no == 4 {
                    assert_eq!(*bytes, noise(1_500_000));
                }
            }
        }
        (live.len() == 3).then_some(())
    })
    .await;
    assert_eq!(live, vec![(3, 5), (4, 1_500_000), (5, 6)]);
    println!("ok: live output arrives in order, large output intact");

    // --- A reader cannot run commands ----------------------------------------------------
    b.send(
        viewer::UpstreamMessage::ExecuteCommand {
            buffer_id: BufferId::from("block-0".to_owned()),
            command: "whoami".to_owned(),
        }
        .to_json()
        .unwrap(),
    )
    .await;
    b.until("command refusal", from_viewer_json, |message| {
        matches!(
            message,
            viewer::DownstreamMessage::CommandExecutionRequestFailed { .. }
        )
        .then_some(())
    })
    .await;
    println!("ok: reader cannot run commands");

    // --- The sharer grants the right to type ---------------------------------------------
    b.send(
        viewer::UpstreamMessage::RequestRole(Role::Executor)
            .to_json()
            .unwrap(),
    )
    .await;
    let request_id = a
        .until("role request", from_sharer_json, |message| match message {
            sharer::DownstreamMessage::RoleRequested { request_id, .. } => Some(request_id),
            _ => None,
        })
        .await;
    a.send(
        sharer::UpstreamMessage::RespondToRoleRequest {
            participant_id: viewer_id.clone(),
            request_id,
            response: RoleRequestResponse::Approved {
                new_role: Role::Executor,
            },
        }
        .to_json()
        .unwrap(),
    )
    .await;
    b.until("role change", from_viewer_json, |message| {
        matches!(
            message,
            viewer::DownstreamMessage::ParticipantRoleChanged {
                role: Role::Executor,
                ..
            }
        )
        .then_some(())
    })
    .await;
    b.send(
        viewer::UpstreamMessage::WriteToPty {
            request_id: WriteToPtyRequestId {
                participant_id: viewer_id.clone(),
                op_no: WriteToPtySeqNo::zero(),
            },
            bytes: b"y\n".to_vec(),
        }
        .to_json()
        .unwrap(),
    )
    .await;
    a.until("viewer input", from_sharer_json, |message| match message {
        sharer::DownstreamMessage::WriteToPtyRequested { bytes, .. } => {
            assert_eq!(bytes, b"y\n");
            Some(())
        }
        _ => None,
    })
    .await;
    println!("ok: after approval the viewer's input reaches the sharer");

    // --- The viewer drops out and comes back ---------------------------------------------
    drop(b);
    a.until("viewer absent", from_sharer_json, |message| match message {
        sharer::DownstreamMessage::ParticipantListUpdated(list) => {
            list.present_viewers.is_empty().then_some(())
        }
        _ => None,
    })
    .await;
    println!("ok: sharer sees the viewer leave");

    a.send(pty(6, b"missed\n".to_vec())).await;
    let transport = view(
        backend(var("RELAY_TOKEN_B")),
        identity(user_b, "Viewer"),
        session_id,
    )
    .await
    .expect("the session's service should be reachable");
    tokio::spawn(transport.driver);
    let mut b = End {
        sink: transport.sink,
        stream: transport.stream,
    };
    b.send(viewer_init(Some(viewer_id), Some(5))).await;
    b.until("RejoinedSuccessfully", from_viewer_json, |message| {
        matches!(
            message,
            viewer::DownstreamMessage::RejoinedSuccessfully { .. }
        )
        .then_some(())
    })
    .await;
    let missed = b
        .until("missed output", from_viewer_json, |message| match message {
            viewer::DownstreamMessage::OrderedTerminalEvent(event) => Some(event.event_no),
            _ => None,
        })
        .await;
    assert_eq!(missed, 6);
    println!("ok: returning viewer receives only what it missed");

    // --- The sharer ends the session -----------------------------------------------------
    a.send(
        sharer::UpstreamMessage::EndSession {
            reason: SessionEndedReason::EndedBySharer,
        }
        .to_json()
        .unwrap(),
    )
    .await;
    b.until("SessionEnded", from_viewer_json, |message| {
        matches!(message, viewer::DownstreamMessage::SessionEnded { .. }).then_some(())
    })
    .await;
    println!("ok: viewers are told when the session ends");
    // Give the sharer's driver a moment to record the end in the database.
    tokio::time::sleep(Duration::from_secs(4)).await;
    println!("ALL OK");
}
