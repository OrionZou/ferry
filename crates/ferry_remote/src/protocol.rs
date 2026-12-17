//! Messages between the client and the remote daemon.
//!
//! Every message is a frame: a 4-byte little-endian length, then a kind byte and the payload.
//! Terminal input and output carry a little-endian `u64` byte offset followed by the raw
//! bytes; every other message carries JSON.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Changes whenever the messages change incompatibly. Client and daemon must agree on it.
pub const PROTOCOL_VERSION: u32 = 3;

/// Whether version `a` (`major.minor.patch`) is older than `b`. Unreadable parts count as 0.
pub fn is_older_version(a: &str, b: &str) -> bool {
    let parse = |version: &str| -> Vec<u64> {
        version
            .split('.')
            .map(|part| part.trim().parse().unwrap_or(0))
            .collect()
    };
    parse(a) < parse(b)
}

/// The largest frame either side accepts.
pub const MAX_FRAME_LEN: usize = 4 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub version: u32,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Attach(AttachRequest),
    List,
    /// The session's output, cleaned up for showing it again (see [`crate::history`]). With
    /// `before_attach`, only what came before the session was last attached afresh, which
    /// leaves out the setup of the terminal that attached.
    History {
        session: String,
        max_bytes: u64,
        #[serde(default)]
        before_attach: bool,
    },
    /// Ends a running session. Answered with the session list.
    Kill {
        session: String,
    },
    /// Asks which version the daemon runs and how many sessions are running. Daemons from
    /// before this request close the connection instead of answering.
    Info,
    /// Asks which devices that receive files ([`feature::INBOX`]) are attached to `session`,
    /// or to any session when `None`. Answered with [`ServerMessage::Receivers`]. Daemons
    /// before 0.6.0 close the connection instead of answering.
    Receivers {
        session: Option<String>,
    },
    /// Files wait for these devices in the outbox (see [`crate::outbox`]): the daemon tells
    /// those attached. Answered with [`ServerMessage::Receivers`], the devices told.
    OutboxChanged {
        devices: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonInfo {
    /// The daemon's `ferry-remote` version.
    pub version: String,
    pub running_sessions: usize,
    pub pid: u32,
    /// The settings the daemon started with; daemons before 0.5.8 do not say.
    #[serde(default)]
    pub config: Option<Box<crate::config::Config>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachRequest {
    pub session: String,
    /// Chosen once per client process, so that input resent after a reconnect is recognised.
    pub client_id: String,
    pub cols: u16,
    pub rows: u16,
    /// When resuming, the offset of the first output byte the client has not received yet.
    pub resume_output_offset: Option<u64>,
    /// When not resuming, how many bytes of earlier output to replay.
    pub history_bytes: u64,
    /// Environment for a newly created session's shell, such as `TERM` and `LANG`.
    pub env: Vec<(String, String)>,
    /// Where a newly started shell starts (`~` is the home directory). Unused when attaching to
    /// a running session.
    #[serde(default)]
    pub cwd: Option<String>,
    /// What the client can do beyond the basic protocol (see [`feature`]). Daemons ignore what
    /// they do not know and answer with what they agreed to in [`Attached::features`].
    #[serde(default)]
    pub features: Vec<String>,
    /// Who is attaching, which the host records for the account's device graph. Daemons
    /// before 0.5.9 ignore it.
    #[serde(default)]
    pub client: Option<Box<ClientIdentity>>,
}

/// The machine and account of a client (see [`crate::identity`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientIdentity {
    /// Hash of the client machine's id.
    #[serde(default)]
    pub machine_hash: Option<String>,
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub username: String,
    /// `ferry` when the client runs in Ferry, `cli` otherwise.
    #[serde(default)]
    pub app: String,
    /// The Ferry installation's id in its account's device list, when it runs in Ferry.
    #[serde(default)]
    pub device_id: Option<String>,
    /// The client receives files sent from the host into its inbox (see [`crate::outbox`]).
    #[serde(default)]
    pub inbox: bool,
}

/// Optional parts of the protocol, agreed on when attaching. Older daemons and clients know
/// none of them, so neither side uses one the other did not name.
pub mod feature {
    /// The client acknowledges output (`OutputAck`), and the daemon keeps at most a window of
    /// unacknowledged output on the way.
    pub const FLOW: &str = "flow";
    /// Output far behind when the user presses Ctrl-C is skipped (`Skipped`).
    pub const SKIP: &str = "skip";
    /// The daemon says which output follows which input (`EchoAck`), for predicted echoes.
    pub const ECHO: &str = "echo";
    /// The daemon offers a UDP channel for the session ([`super::UdpOffer`]).
    pub const UDP: &str = "udp";
    /// The client is Ferry: a session it starts runs its shell with Ferry's integration
    /// loaded, and attaching to such a session hands the integration over
    /// ([`super::Attached::integration`]; see [`crate::integration`]).
    pub const INTEGRATION: &str = "integration";
    /// The client says when the user turned to it (a window got focus, an app came to the
    /// front), so that the session takes its size even when that did not change and nothing
    /// was typed yet (see `ClientPacket::focus`; over SSH a `Resize` does it).
    pub const FOCUS: &str = "focus";
    /// The client receives files sent from the host (see [`crate::outbox`]): the daemon says
    /// when some wait for it (`OutboxChanged`; over UDP `ServerPacket::outbox`).
    pub const INBOX: &str = "inbox";
}

/// What a Ferry needs to adopt a session's integrated shell (see [`crate::integration`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrationReplay {
    /// The id the shell's integration messages carry.
    pub session_id: u64,
    /// The integration's messages to show before the output, in base64.
    pub replay: String,
    /// A command runs in the shell: Ferry must not type into it until the shell's next prompt.
    #[serde(default)]
    pub running: bool,
}

/// A UDP channel the daemon opened for the attaching client (see [`crate::datagram`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UdpOffer {
    pub port: u16,
    pub channel: u64,
    /// The channel's key, in base64.
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attached {
    pub created: bool,
    /// The offset of the first output byte that follows.
    pub output_offset: u64,
    /// Earlier output the client asked for is no longer kept.
    pub truncated: bool,
    /// How many input bytes of this client the session has received.
    pub input_received: u64,
    pub shell: String,
    /// A program other than the shell is in the foreground.
    pub busy: bool,
    /// The optional parts of the protocol in use (see [`feature`]).
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub udp: Option<UdpOffer>,
    /// For a client attaching afresh to an integrated session: the shell to adopt. The output
    /// that follows starts at the running command, or at the end.
    #[serde(default)]
    pub integration: Option<IntegrationReplay>,
}

impl Attached {
    pub fn has_feature(&self, name: &str) -> bool {
        self.features.iter().any(|feature| feature == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub name: String,
    pub shell: String,
    pub created_unix: u64,
    pub last_output_unix: u64,
    pub attached_clients: usize,
    pub busy: bool,
    /// The shell has exited; attaching starts it again with the earlier output.
    #[serde(default)]
    pub exited: bool,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub ended_unix: Option<u64>,
    /// The shell started with Ferry's integration loaded (see [`crate::integration`]), so a
    /// Ferry attaching takes it over as it is.
    #[serde(default)]
    pub integrated: bool,
    /// When the session will be ended for having had no client attached, if it has none now
    /// and the host ends such sessions (see [`crate::config::Config::reclaim_after`]).
    #[serde(default)]
    pub reclaim_at_unix: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientMessage {
    Hello(Hello),
    Input {
        offset: u64,
        data: Vec<u8>,
    },
    Resize {
        cols: u16,
        rows: u16,
    },
    Ping,
    /// The client has the output before `received` ([`feature::FLOW`]).
    OutputAck {
        received: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerMessage {
    Attached(Attached),
    Output {
        offset: u64,
        data: Vec<u8>,
    },
    InputAck {
        received: u64,
    },
    Exited {
        code: i32,
    },
    Pong,
    Sessions(Vec<SessionInfo>),
    History(Vec<u8>),
    Info(DaemonInfo),
    Error(String),
    /// The output `[from, to)` is skipped; `data` stands for it ([`feature::SKIP`]).
    Skipped {
        from: u64,
        to: u64,
        data: Vec<u8>,
    },
    /// See [`crate::datagram::EchoAck`] ([`feature::ECHO`]).
    EchoAck {
        input: u64,
        output: u64,
    },
    /// Device ids, answering [`Request::Receivers`] and [`Request::OutboxChanged`].
    Receivers(Vec<String>),
    /// Files wait in the outbox for this client ([`feature::INBOX`]).
    OutboxChanged,
}

mod kind {
    pub const HELLO: u8 = 1;
    pub const INPUT: u8 = 2;
    pub const RESIZE: u8 = 3;
    pub const PING: u8 = 4;
    pub const OUTPUT_ACK: u8 = 5;
    pub const ATTACHED: u8 = 101;
    pub const OUTPUT: u8 = 102;
    pub const INPUT_ACK: u8 = 103;
    pub const EXITED: u8 = 104;
    pub const PONG: u8 = 105;
    pub const SESSIONS: u8 = 106;
    pub const ERROR: u8 = 107;
    pub const HISTORY: u8 = 108;
    pub const INFO: u8 = 109;
    pub const SKIPPED: u8 = 110;
    pub const ECHO_ACK: u8 = 111;
    pub const RECEIVERS: u8 = 112;
    pub const OUTBOX_CHANGED: u8 = 113;
}

#[derive(Serialize, Deserialize)]
struct Size {
    cols: u16,
    rows: u16,
}

#[derive(Serialize, Deserialize)]
struct Received {
    received: u64,
}

#[derive(Serialize, Deserialize)]
struct Code {
    code: i32,
}

fn json<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).expect("protocol messages serialize")
}

fn with_offset(offset: u64, data: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(8 + data.len());
    payload.extend_from_slice(&offset.to_le_bytes());
    payload.extend_from_slice(data);
    payload
}

fn split_offset(payload: &[u8]) -> io::Result<(u64, Vec<u8>)> {
    if payload.len() < 8 {
        return Err(invalid("data frame without an offset"));
    }
    let (offset, data) = payload.split_at(8);
    Ok((
        u64::from_le_bytes(offset.try_into().expect("8 bytes")),
        data.to_vec(),
    ))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn from_json<T: for<'de> Deserialize<'de>>(payload: &[u8]) -> io::Result<T> {
    serde_json::from_slice(payload).map_err(|error| invalid(&error.to_string()))
}

impl ClientMessage {
    pub fn encode(&self) -> Vec<u8> {
        let (kind, payload) = match self {
            ClientMessage::Hello(hello) => (kind::HELLO, json(hello)),
            ClientMessage::Input { offset, data } => (kind::INPUT, with_offset(*offset, data)),
            ClientMessage::Resize { cols, rows } => (
                kind::RESIZE,
                json(&Size {
                    cols: *cols,
                    rows: *rows,
                }),
            ),
            ClientMessage::Ping => (kind::PING, Vec::new()),
            ClientMessage::OutputAck { received } => {
                (kind::OUTPUT_ACK, received.to_le_bytes().to_vec())
            }
        };
        frame(kind, &payload)
    }

    pub fn decode(kind: u8, payload: &[u8]) -> io::Result<Self> {
        Ok(match kind {
            kind::HELLO => ClientMessage::Hello(from_json(payload)?),
            kind::INPUT => {
                let (offset, data) = split_offset(payload)?;
                ClientMessage::Input { offset, data }
            }
            kind::RESIZE => {
                let size: Size = from_json(payload)?;
                ClientMessage::Resize {
                    cols: size.cols,
                    rows: size.rows,
                }
            }
            kind::PING => ClientMessage::Ping,
            kind::OUTPUT_ACK => ClientMessage::OutputAck {
                received: split_offset(payload)?.0,
            },
            _ => return Err(invalid("unknown client message")),
        })
    }

    pub fn read_from(reader: &mut impl Read) -> io::Result<Self> {
        let (kind, payload) = read_frame(reader)?;
        Self::decode(kind, &payload)
    }
}

impl ServerMessage {
    pub fn encode(&self) -> Vec<u8> {
        let (kind, payload) = match self {
            ServerMessage::Attached(attached) => (kind::ATTACHED, json(attached)),
            ServerMessage::Output { offset, data } => (kind::OUTPUT, with_offset(*offset, data)),
            ServerMessage::InputAck { received } => (
                kind::INPUT_ACK,
                json(&Received {
                    received: *received,
                }),
            ),
            ServerMessage::Exited { code } => (kind::EXITED, json(&Code { code: *code })),
            ServerMessage::Pong => (kind::PONG, Vec::new()),
            ServerMessage::Sessions(sessions) => (kind::SESSIONS, json(sessions)),
            ServerMessage::History(data) => (kind::HISTORY, data.clone()),
            ServerMessage::Info(info) => (kind::INFO, json(info)),
            ServerMessage::Error(message) => (kind::ERROR, json(message)),
            ServerMessage::Skipped { from, to, data } => {
                let mut payload = with_offset(*from, &to.to_le_bytes());
                payload.extend_from_slice(data);
                (kind::SKIPPED, payload)
            }
            ServerMessage::EchoAck { input, output } => {
                (kind::ECHO_ACK, with_offset(*input, &output.to_le_bytes()))
            }
            ServerMessage::Receivers(devices) => (kind::RECEIVERS, json(devices)),
            ServerMessage::OutboxChanged => (kind::OUTBOX_CHANGED, Vec::new()),
        };
        frame(kind, &payload)
    }

    pub fn decode(kind: u8, payload: &[u8]) -> io::Result<Self> {
        Ok(match kind {
            kind::ATTACHED => ServerMessage::Attached(from_json(payload)?),
            kind::OUTPUT => {
                let (offset, data) = split_offset(payload)?;
                ServerMessage::Output { offset, data }
            }
            kind::INPUT_ACK => ServerMessage::InputAck {
                received: from_json::<Received>(payload)?.received,
            },
            kind::EXITED => ServerMessage::Exited {
                code: from_json::<Code>(payload)?.code,
            },
            kind::PONG => ServerMessage::Pong,
            kind::SESSIONS => ServerMessage::Sessions(from_json(payload)?),
            kind::HISTORY => ServerMessage::History(payload.to_vec()),
            kind::INFO => ServerMessage::Info(from_json(payload)?),
            kind::ERROR => ServerMessage::Error(from_json(payload)?),
            kind::SKIPPED => {
                let (from, rest) = split_offset(payload)?;
                let (to, data) = split_offset(&rest)?;
                ServerMessage::Skipped { from, to, data }
            }
            kind::ECHO_ACK => {
                let (input, rest) = split_offset(payload)?;
                ServerMessage::EchoAck {
                    input,
                    output: split_offset(&rest)?.0,
                }
            }
            kind::RECEIVERS => ServerMessage::Receivers(from_json(payload)?),
            kind::OUTBOX_CHANGED => ServerMessage::OutboxChanged,
            _ => return Err(invalid("unknown server message")),
        })
    }

    pub fn read_from(reader: &mut impl Read) -> io::Result<Self> {
        let (kind, payload) = read_frame(reader)?;
        Self::decode(kind, &payload)
    }
}

fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len() + 1).expect("frames are small");
    let mut frame = Vec::with_capacity(5 + payload.len());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.push(kind);
    frame.extend_from_slice(payload);
    frame
}

fn read_frame(reader: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut len = [0u8; 4];
    reader.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err(invalid("frame length out of range"));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let kind = body.remove(0);
    Ok((kind, body))
}

/// Writes one encoded message and flushes.
pub fn write_frame(writer: &mut impl Write, frame: &[u8]) -> io::Result<()> {
    writer.write_all(frame)?;
    writer.flush()
}

/// Splits output into frames that stay well below [`MAX_FRAME_LEN`].
pub const MAX_DATA_CHUNK: usize = 64 << 10;

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
