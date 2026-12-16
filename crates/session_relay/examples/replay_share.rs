//! Shares a session that replays recorded terminal output, for trying out viewers (such as the
//! share page's browser viewer) against the real Supabase project without the app.
//!
//! Needs one signed-in account: `RELAY_URL`, `RELAY_KEY`, `RELAY_TOKEN`, `RELAY_USER`. The
//! first argument is a file of raw pty output (for example recorded from a shell started with
//! Ferry's integration); it is replayed in small pieces, then a line is printed every few
//! seconds until the program is stopped. The link is open to readers, and the share page's
//! address is printed.

use std::env;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use futures::{FutureExt as _, SinkExt as _, StreamExt as _};
use serde_json::json;
use session_relay::backend::Backend;
use session_relay::host::Profile;
use session_relay::transport::{share, Identity};
use session_sharing_protocol::common::{
    ActivePrompt, BlockId, InputReplicaId, OrderedTerminalEvent, OrderedTerminalEventType, Role,
    Scrollback, ScrollbackBlock, Selection, SessionId, UserID, WindowSize,
};
use session_sharing_protocol::sharer;
use websocket::{Message, WebsocketMessage as _};

const SHARE_PAGE: &str = "https://ferry-share-hhr.pages.dev/shared_session";

fn var(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("{name} must be set"))
}

/// A block of the scrollback as the app serializes it (`SerializedBlock`).
fn block(id: &str, pwd: &str, command: &str, output: &str, exit_code: i32) -> ScrollbackBlock {
    let block = json!({
        "id": id,
        "stylized_command": command.as_bytes(),
        "stylized_output": output.as_bytes(),
        "pwd": pwd,
        "git_head": "main",
        "git_branch_name": "main",
        "virtual_env": null,
        "conda_env": null,
        "node_version": null,
        "exit_code": exit_code,
        "did_execute": true,
        "completed_ts": null,
        "start_ts": null,
        "ps1": null,
        "rprompt": null,
        "honor_ps1": false,
        "is_background": false,
        "session_id": null,
        "shell_host": null,
        "prompt_snapshot": null,
    });
    ScrollbackBlock {
        raw: serde_json::to_vec(&block).unwrap(),
    }
}

#[tokio::main]
async fn main() {
    let capture = std::fs::read(
        env::args()
            .nth(1)
            .expect("usage: replay_share CAPTURE_FILE"),
    )
    .expect("could not read the capture");
    let token = var("RELAY_TOKEN");
    let backend = Backend {
        client: Arc::new(http_client::Client::new()),
        project_url: var("RELAY_URL"),
        api_key: var("RELAY_KEY"),
        access_token: Arc::new(move || -> BoxFuture<'static, anyhow::Result<String>> {
            let token = token.clone();
            async move { Ok(token) }.boxed()
        }),
    };
    let (transport, _files) = share(
        backend,
        Identity {
            user_id: var("RELAY_USER"),
            profile: Profile {
                display_name: "Replay".to_owned(),
                photo_url: None,
                email: None,
                is_anonymous: false,
            },
        },
    );
    tokio::spawn(transport.driver);
    let mut sink = transport.sink;
    let mut stream = transport.stream;

    let scrollback = Scrollback {
        blocks: vec![
            block(
                "block-a",
                "/home/me/ferry",
                "git log --oneline -3",
                "\x1b[33md5d2a0fcd\x1b[m Rename ferry-ssh-worker to ferry-remote\n\x1b[33m54676ee92\x1b[m Keep a remote session's connection bar shown\n\x1b[33m1b0f7d5ba\x1b[m Merge branch 'slim/remove-ssh-extension'\n",
                0,
            ),
            block("block-b", "/home/me/ferry", "cat missing.txt", "cat: missing.txt: No such file or directory\n", 1),
        ],
        is_alt_screen_active: false,
    };
    send(
        &mut sink,
        sharer::UpstreamMessage::Initialize(sharer::InitPayload {
            scrollback,
            active_prompt: ActivePrompt::PS1,
            window_size: WindowSize {
                num_rows: 30,
                num_cols: 100,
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
        }),
    )
    .await;

    let session_id: SessionId = loop {
        let text = next(&mut stream).await;
        match sharer::DownstreamMessage::from_json(&text).expect("sharer message") {
            sharer::DownstreamMessage::SessionInitialized { session_id, .. } => break session_id,
            sharer::DownstreamMessage::FailedToInitializeSession { reason } => {
                panic!("failed to initialize: {reason:?}")
            }
            _ => {}
        }
    };
    send(
        &mut sink,
        sharer::UpstreamMessage::UpdateLinkAccessLevel {
            role: Some(Role::Reader),
        },
    )
    .await;
    println!("{SHARE_PAGE}/{session_id}");

    // Drains what the transport sends back (acks, participant lists), printing joins.
    tokio::spawn(async move {
        while let Some(Ok(message)) = stream.next().await {
            if let Some(text) = message.text() {
                if let Ok(sharer::DownstreamMessage::ParticipantListUpdated(list)) =
                    sharer::DownstreamMessage::from_json(text)
                {
                    println!("viewers present: {}", list.present_viewers.len());
                }
            }
        }
    });

    let mut event_no = 0;
    for piece in capture.chunks(97) {
        send(&mut sink, pty(event_no, piece.to_vec())).await;
        event_no += 1;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let mut tick = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        tick += 1;
        let line = format!("\x1b[32mtick\x1b[0m {tick} 你好\r\n");
        send(&mut sink, pty(event_no, line.into_bytes())).await;
        event_no += 1;
        if tick % 10 == 0 {
            // Resizes now and then, as when the sharer's window changes.
            let cols = if tick % 20 == 0 { 100 } else { 80 };
            send(
                &mut sink,
                sharer::UpstreamMessage::OrderedTerminalEvent(OrderedTerminalEvent {
                    event_no,
                    event_type: OrderedTerminalEventType::Resize {
                        window_size: WindowSize {
                            num_rows: 30,
                            num_cols: cols,
                        },
                    },
                }),
            )
            .await;
            event_no += 1;
        }
    }
}

/// A piece of pty output, LZ4-compressed as the app's sharer sends it.
fn pty(event_no: usize, bytes: Vec<u8>) -> sharer::UpstreamMessage {
    sharer::UpstreamMessage::OrderedTerminalEvent(OrderedTerminalEvent {
        event_no,
        event_type: OrderedTerminalEventType::PtyBytesRead {
            bytes: lz4_flex::block::compress_prepend_size(&bytes),
        },
    })
}

async fn send(sink: &mut impl websocket::Sink, message: sharer::UpstreamMessage) {
    sink.send(Message::new(message.to_json().unwrap()))
        .await
        .expect("send failed");
}

async fn next(stream: &mut impl websocket::Stream) -> String {
    let message = stream
        .next()
        .await
        .expect("the session's transport ended")
        .expect("stream error");
    message.text().expect("text frame").to_owned()
}
