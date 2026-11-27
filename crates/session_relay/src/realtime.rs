//! A small client for Supabase Realtime, which speaks the Phoenix channels protocol over a
//! websocket. Only what session sharing needs is implemented: private channels, broadcast
//! and presence.

use std::time::Duration;

use anyhow::{anyhow, Context as _};
use futures::{SinkExt as _, Stream};
use serde::Serialize;
use serde_json::{json, Value};
use websocket::{Message, Sink, WebSocket, WebsocketMessage as _};

/// Realtime closes a connection that has been silent for longer than a minute.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(25);

const TOPIC_PREFIX: &str = "realtime:";

/// Something Realtime sent us.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    /// The answer to a request, matched by the `reference` the request returned.
    Reply {
        topic: String,
        reference: String,
        ok: bool,
        /// Realtime's explanation when the request was refused.
        reason: String,
    },
    Broadcast {
        topic: String,
        event: String,
        payload: Value,
    },
    /// The presences that appeared on and disappeared from a channel, as
    /// `(presence key, tracked payload)` pairs.
    Presence {
        topic: String,
        joined: Vec<(String, Value)>,
        left: Vec<(String, Value)>,
    },
    /// The channel was closed by Realtime, for example because access was revoked.
    ChannelClosed { topic: String, reason: String },
    /// A notice from Realtime about the channel, such as a rate limit warning.
    System { topic: String, message: String },
}

/// The sending half of a Realtime connection.
pub struct Realtime {
    sink: Box<dyn Sink>,
    next_reference: u64,
}

impl Realtime {
    /// Connects to the Realtime service of the project at `project_url`.
    pub async fn connect(
        project_url: &str,
        api_key: &str,
    ) -> anyhow::Result<(
        Self,
        impl Stream<Item = Result<Message, websocket::Error>> + Send + Unpin,
    )> {
        let base = project_url.trim_end_matches('/');
        let base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            return Err(anyhow!(
                "the project URL must start with http:// or https://"
            ));
        };
        let url = format!("{base}/realtime/v1/websocket?apikey={api_key}&vsn=1.0.0");
        let socket = WebSocket::connect(url.as_str(), None)
            .await
            .context("failed to connect to the realtime service")?;
        let (sink, stream) = socket.split().await;
        Ok((
            Self {
                sink: Box::new(sink),
                next_reference: 1,
            },
            stream,
        ))
    }

    /// Asks to join the private channel `topic`. The outcome arrives as an
    /// [`Incoming::Reply`] with the returned reference.
    pub async fn join(
        &mut self,
        topic: &str,
        access_token: &str,
        presence_key: &str,
    ) -> anyhow::Result<String> {
        self.send(
            topic,
            "phx_join",
            json!({
                "config": {
                    "broadcast": { "ack": false, "self": false },
                    "presence": { "key": presence_key, "enabled": true },
                    "private": true,
                },
                "access_token": access_token,
            }),
        )
        .await
    }

    pub async fn leave(&mut self, topic: &str) -> anyhow::Result<()> {
        self.send(topic, "phx_leave", json!({})).await.map(|_| ())
    }

    /// Sends `payload` to everyone else on the channel.
    pub async fn broadcast<T: Serialize>(
        &mut self,
        topic: &str,
        event: &str,
        payload: &T,
    ) -> anyhow::Result<()> {
        self.send(
            topic,
            "broadcast",
            json!({ "type": "broadcast", "event": event, "payload": payload }),
        )
        .await
        .map(|_| ())
    }

    /// Announces this connection on the channel under the presence key it joined with.
    pub async fn track(&mut self, topic: &str, payload: Value) -> anyhow::Result<()> {
        self.send(
            topic,
            "presence",
            json!({ "type": "presence", "event": "track", "payload": payload }),
        )
        .await
        .map(|_| ())
    }

    /// Replaces the access token of a joined channel before the old one expires.
    pub async fn set_access_token(
        &mut self,
        topic: &str,
        access_token: &str,
    ) -> anyhow::Result<()> {
        self.send(
            topic,
            "access_token",
            json!({ "access_token": access_token }),
        )
        .await
        .map(|_| ())
    }

    pub async fn heartbeat(&mut self) -> anyhow::Result<()> {
        self.send_raw("phoenix", "heartbeat", json!({}))
            .await
            .map(|_| ())
    }

    pub async fn close(&mut self) {
        let _ = self.sink.close().await;
    }

    async fn send(&mut self, topic: &str, event: &str, payload: Value) -> anyhow::Result<String> {
        self.send_raw(&format!("{TOPIC_PREFIX}{topic}"), event, payload)
            .await
    }

    async fn send_raw(
        &mut self,
        topic: &str,
        event: &str,
        payload: Value,
    ) -> anyhow::Result<String> {
        let reference = self.next_reference.to_string();
        self.next_reference += 1;
        let text = json!({
            "topic": topic,
            "event": event,
            "payload": payload,
            "ref": reference,
        })
        .to_string();
        self.sink
            .send(Message::new(text))
            .await
            .map_err(|error| anyhow!(error).context("failed to send to the realtime service"))?;
        Ok(reference)
    }
}

/// Interprets a text frame from Realtime. Returns `None` for frames that carry nothing of
/// interest, such as heartbeat replies.
pub fn parse(text: &str) -> Option<Incoming> {
    let frame: Value = serde_json::from_str(text).ok()?;
    let topic = frame
        .get("topic")?
        .as_str()?
        .strip_prefix(TOPIC_PREFIX)?
        .to_owned();
    let event = frame.get("event")?.as_str()?;
    let payload = frame.get("payload").cloned().unwrap_or(Value::Null);
    match event {
        "phx_reply" => {
            let reference = frame.get("ref")?.as_str()?.to_owned();
            let ok = payload.get("status").and_then(Value::as_str) == Some("ok");
            let reason = payload
                .get("response")
                .and_then(|response| response.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            Some(Incoming::Reply {
                topic,
                reference,
                ok,
                reason,
            })
        }
        "broadcast" => Some(Incoming::Broadcast {
            topic,
            event: payload.get("event")?.as_str()?.to_owned(),
            payload: payload.get("payload").cloned().unwrap_or(Value::Null),
        }),
        "presence_state" => Some(Incoming::Presence {
            topic,
            joined: presences(&payload),
            left: Vec::new(),
        }),
        "presence_diff" => Some(Incoming::Presence {
            topic,
            joined: payload.get("joins").map(presences).unwrap_or_default(),
            left: payload.get("leaves").map(presences).unwrap_or_default(),
        }),
        "phx_error" | "phx_close" => Some(Incoming::ChannelClosed {
            topic,
            reason: payload.to_string(),
        }),
        "system" => Some(Incoming::System {
            topic,
            message: payload.to_string(),
        }),
        _ => None,
    }
}

/// Flattens Realtime's `{ key: { metas: [payload, ...] } }` into `(key, payload)` pairs.
fn presences(state: &Value) -> Vec<(String, Value)> {
    let Some(state) = state.as_object() else {
        return Vec::new();
    };
    state
        .iter()
        .flat_map(|(key, presence)| {
            presence
                .get("metas")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(move |meta| (key.clone(), meta.clone()))
        })
        .collect()
}

#[cfg(test)]
#[path = "realtime_tests.rs"]
mod tests;
