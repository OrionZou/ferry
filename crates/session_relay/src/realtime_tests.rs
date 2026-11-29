use serde_json::json;

use super::*;

#[test]
fn parses_a_refused_join() {
    let text = json!({
        "topic": "realtime:session:abc",
        "event": "phx_reply",
        "ref": "3",
        "payload": { "status": "error", "response": { "reason": "Unauthorized" } },
    })
    .to_string();
    assert_eq!(
        parse(&text),
        Some(Incoming::Reply {
            topic: "session:abc".to_owned(),
            reference: "3".to_owned(),
            ok: false,
            reason: "Unauthorized".to_owned(),
        })
    );
}

#[test]
fn parses_a_broadcast() {
    let text = json!({
        "topic": "realtime:session:abc",
        "event": "broadcast",
        "ref": null,
        "payload": { "type": "broadcast", "event": "down", "payload": { "id": 1 } },
    })
    .to_string();
    assert_eq!(
        parse(&text),
        Some(Incoming::Broadcast {
            topic: "session:abc".to_owned(),
            event: "down".to_owned(),
            payload: json!({ "id": 1 }),
        })
    );
}

#[test]
fn parses_presence_changes() {
    let diff = json!({
        "topic": "realtime:session:abc",
        "event": "presence_diff",
        "payload": {
            "joins": { "conn-1": { "metas": [{ "phx_ref": "x", "user": "u1" }] } },
            "leaves": { "conn-2": { "metas": [{ "phx_ref": "y", "user": "u2" }] } },
        },
    })
    .to_string();
    let Some(Incoming::Presence { joined, left, .. }) = parse(&diff) else {
        panic!("expected a presence change");
    };
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].0, "conn-1");
    assert_eq!(joined[0].1["user"], "u1");
    assert_eq!(left[0].0, "conn-2");

    let state = json!({
        "topic": "realtime:session:abc",
        "event": "presence_state",
        "payload": { "conn-3": { "metas": [{ "user": "u3" }] } },
    })
    .to_string();
    let Some(Incoming::Presence { joined, left, .. }) = parse(&state) else {
        panic!("expected a presence state");
    };
    assert_eq!(joined[0].0, "conn-3");
    assert!(left.is_empty());
}

#[test]
fn ignores_heartbeat_replies_and_garbage() {
    let heartbeat = json!({
        "topic": "phoenix",
        "event": "phx_reply",
        "ref": "9",
        "payload": { "status": "ok", "response": {} },
    })
    .to_string();
    assert_eq!(parse(&heartbeat), None);
    assert_eq!(parse("not json"), None);
}

/// Records what is sent instead of sending it.
struct RecordingSink(std::sync::Arc<std::sync::Mutex<Vec<Value>>>);

impl futures::Sink<Message> for RecordingSink {
    type Error = websocket::Error;

    fn poll_ready(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn start_send(self: std::pin::Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        let frame =
            serde_json::from_str(item.text().expect("frames are text")).expect("frames are JSON");
        self.0.lock().expect("lock").push(frame);
        Ok(())
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_close(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[test]
fn a_renewed_access_token_is_pushed_to_a_joined_channel() {
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut realtime = Realtime {
        sink: Box::new(RecordingSink(sent.clone())),
        next_reference: 1,
    };

    futures::executor::block_on(async {
        realtime
            .join("session:abc", "first-token", "sharer")
            .await
            .unwrap();
        realtime
            .set_access_token("session:abc", "second-token")
            .await
            .unwrap();
    });

    let sent = sent.lock().unwrap();
    assert_eq!(sent[0]["event"], "phx_join");
    assert_eq!(sent[0]["payload"]["access_token"], "first-token");
    // Realtime keeps a channel open past the expiry of the token it was joined with only
    // if it is given the next token this way.
    assert_eq!(
        sent[1],
        json!({
            "topic": "realtime:session:abc",
            "event": "access_token",
            "payload": { "access_token": "second-token" },
            "ref": "2",
        })
    );
}
