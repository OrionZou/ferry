//! Connects the app's session-sharing code to a session.
//!
//! The app expects a websocket to a session-sharing server: it writes the protocol's
//! upstream messages into a sink and reads downstream messages from a stream. [`share`] and
//! [`view`] hand it exactly that, plus a future that does the actual work and has to be
//! spawned. Behind the sink and stream of a sharer is the [`Host`]; behind those of a viewer
//! are the Realtime channels that lead to the sharer's host.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _};
use async_io::Timer;
use futures::future::BoxFuture;
use futures::stream::{BoxStream, FuturesUnordered};
use futures::{select, FutureExt, StreamExt as _};
use instant::Instant;
use serde_json::{json, Value};
use session_sharing_protocol::common::{FailedToAddGuestsReason, OrderedTerminalEvent, SessionId};
use session_sharing_protocol::sharer::{self, FailedToInitializeSessionReason};
use session_sharing_protocol::viewer::{self, FailedToJoinReason};
use uuid::Uuid;
use websocket::{Message, WebsocketMessage as _};

use crate::backend::{Backend, InviteError, JoinOutcome};
use crate::host::{BackendRequest, BackendResult, Host, LinePayload, Output, Profile};
use crate::realtime::{self, Incoming, Realtime};
use crate::session_files::{Handover, Outcome, Reply};
use crate::wire::{
    self, Chunk, HostFrame, LineChunk, Reassembler, ViewerFrame, DOWN_EVENT, UP_EVENT,
};

/// How often pending work is looked at: batched terminal output, heartbeats, retries.
const TICK: Duration = Duration::from_millis(100);

/// Terminal output is sent to viewers at the next tick, or sooner once this much has
/// accumulated.
const MAX_BATCHED_EVENT_BYTES: u64 = 48 * 1024;

/// Smallest gap between two broadcasts on one connection, which keeps a long replay under
/// the project's rate limit.
const MIN_SEND_INTERVAL: Duration = Duration::from_millis(20);

/// How often the sharer tells viewers which terminal event is the latest.
const SESSION_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

/// How often the access token is checked for renewal. Channels are closed when the token
/// they were joined with expires, so a session that outlives its token (an hour) depends on
/// the next one being pushed to every channel in time. The account hands out a new token
/// once the current one has a few minutes left; checking every minute leaves several tries
/// before the old one runs out, should the account service be unreachable for a moment.
const TOKEN_CHECK_INTERVAL: Duration = Duration::from_secs(60);

/// How long to wait for Realtime to answer a request to join a channel.
const JOIN_TIMEOUT: Duration = Duration::from_secs(20);

/// How often a viewer repeats its request to join until the sharer answers, and after how
/// many requests it gives up (about 40 seconds). The first request usually arrives before the
/// sharer has opened the viewer's line, which takes it a few round trips, so the first few
/// follow each other quickly.
const QUICK_JOIN_REQUESTS: u32 = 8;
const QUICK_JOIN_REQUEST_INTERVAL: Duration = Duration::from_millis(500);
const JOIN_REQUEST_INTERVAL: Duration = Duration::from_secs(2);
const MAX_JOIN_REQUESTS: u32 = 26;

/// How long a viewer waits before asking again for terminal events it is missing.
const RESEND_REQUEST_INTERVAL: Duration = Duration::from_secs(2);

/// A viewer treats the session as over when the sharer has been silent for this long.
const SHARER_SILENCE_LIMIT: Duration = Duration::from_secs(90);

/// The most viewers' private lines a sharer keeps open.
const MAX_LINES: usize = 64;

/// The most frames a viewer keeps while it waits to be let in.
const MAX_FRAMES_BEFORE_JOINING: usize = 4096;

const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(30);

/// How often opening the Realtime connection is tried before giving up, and the pause after
/// the first failure, which grows with each further one.
const MAX_CONNECT_ATTEMPTS: u32 = 4;
const CONNECT_RETRY_DELAY: Duration = Duration::from_secs(1);

/// The presence key of the sharer's connection.
const SHARER_PRESENCE_KEY: &str = "sharer";

/// The signed-in account on whose behalf a session is shared or viewed.
#[derive(Clone)]
pub struct Identity {
    pub user_id: String,
    pub profile: Profile,
}

/// The two ends the app's session-sharing code talks to, and the work behind them.
pub struct Transport<Si, St> {
    /// Takes the protocol's upstream messages as JSON text.
    pub sink: Si,
    /// Yields the protocol's downstream messages as JSON text. Ends when the connection to
    /// the session is lost.
    pub stream: St,
    /// Must be spawned for anything to happen. Completes when the session is over or the
    /// app drops the sink or the stream.
    pub driver: BoxFuture<'static, ()>,
}

/// Where the sharer's app learns of files viewers hand over, and answers them (see
/// [`crate::session_files`]), next to the session-sharing protocol, which has no word for it.
pub struct FileDesk {
    /// Files viewers who may type into the session handed over. Ends with the session.
    pub handed: async_channel::Receiver<Handover>,
    /// Takes the app's answer to each.
    pub replies: async_channel::Sender<Reply>,
}

/// Starts sharing a session as `identity`. The first message written to the sink must be
/// the sharer's `Initialize`.
pub fn share(
    backend: Backend,
    identity: Identity,
) -> (
    Transport<impl websocket::Sink, impl websocket::Stream>,
    FileDesk,
) {
    let (sink, from_app) = app_sink();
    let (to_app, stream) = app_stream();
    let (handed_tx, handed) = async_channel::unbounded();
    let (replies, replies_rx) = async_channel::unbounded();
    let files = SharerFiles {
        handed: handed_tx,
        replies: Some(replies_rx),
    };
    (
        Transport {
            sink,
            stream,
            driver: run_sharer(backend, identity, from_app, to_app, files).boxed(),
        },
        FileDesk { handed, replies },
    )
}

/// The transport's side of the [`FileDesk`].
struct SharerFiles {
    handed: async_channel::Sender<Handover>,
    /// `None` once the app has dropped its side.
    replies: Option<async_channel::Receiver<Reply>>,
}

/// Joins the session `session_id` as `identity`. The first message written to the sink must
/// be the viewer's `Initialize`.
///
/// Fails when the session's service or channels cannot be reached, which is worth trying
/// again. When the account may not join, the stream yields the refusal and ends.
pub async fn view(
    backend: Backend,
    identity: Identity,
    session_id: SessionId,
) -> anyhow::Result<Transport<impl websocket::Sink, impl websocket::Stream>> {
    let (sink, from_app) = app_sink();
    let (to_app, stream) = app_stream();
    let connected =
        ViewerSession::connect(backend, &identity, &session_id.to_string(), to_app.clone()).await?;
    Ok(Transport {
        sink,
        stream,
        driver: run_viewer(connected, from_app, to_app).boxed(),
    })
}

/// The app's sink: every text message written to it lands in a channel.
struct AppSink(async_channel::Sender<String>);

impl futures::Sink<Message> for AppSink {
    type Error = websocket::Error;

    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(self: Pin<&mut Self>, item: Message) -> Result<(), Self::Error> {
        let Some(text) = item.text() else {
            return Ok(());
        };
        self.0
            .try_send(text.to_owned())
            .map_err(|_| websocket::Error::from(anyhow!("the session connection is closed")))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.close();
        Poll::Ready(Ok(()))
    }
}

fn app_sink() -> (AppSink, BoxStream<'static, String>) {
    let (sender, receiver) = async_channel::unbounded();
    (AppSink(sender), receiver.boxed())
}

fn app_stream() -> (
    async_channel::Sender<String>,
    BoxStream<'static, Result<Message, websocket::Error>>,
) {
    let (sender, receiver) = async_channel::unbounded();
    (sender, receiver.map(|text| Ok(Message::new(text))).boxed())
}

type Socket = BoxStream<'static, Result<Message, websocket::Error>>;

/// Why the main loop of a driver woke up.
enum Wake<T> {
    /// The app wrote a message, or dropped its sink.
    App(Option<String>),
    /// Realtime sent something, or the connection ended.
    Socket(Option<Result<Message, websocket::Error>>),
    /// A database request finished.
    Task(T),
    /// The sharer's app answered a viewer that handed files over, or dropped its side.
    FilesReply(Option<Reply>),
    Tick,
}

/// Opens a Realtime connection and joins `topics` on it.
async fn connect_and_join(
    backend: &Backend,
    access_token: &str,
    presence_key: &str,
    topics: &[&str],
) -> anyhow::Result<(Realtime, Socket, Vec<Incoming>)> {
    let (realtime, socket) = connect_realtime(backend).await?;
    join_topics(realtime, socket, access_token, presence_key, topics).await
}

/// Opens a Realtime connection.
async fn connect_realtime(backend: &Backend) -> anyhow::Result<(Realtime, Socket)> {
    // Opening the connection fails now and then on flaky networks and behind proxies, and
    // costs nothing to repeat.
    let mut attempt = 1;
    let (realtime, socket) = loop {
        match Realtime::connect(&backend.project_url, &backend.api_key).await {
            Ok(connected) => break connected,
            Err(error) if attempt < MAX_CONNECT_ATTEMPTS => {
                log::info!("Retrying to connect to the realtime service: {error:#}");
                Timer::after(CONNECT_RETRY_DELAY * attempt).await;
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    };
    Ok((realtime, socket.boxed()))
}

/// Joins `topics` on an open Realtime connection, all at once: each answer takes a round trip
/// to the service.
async fn join_topics(
    mut realtime: Realtime,
    mut socket: Socket,
    access_token: &str,
    presence_key: &str,
    topics: &[&str],
) -> anyhow::Result<(Realtime, Socket, Vec<Incoming>)> {
    let mut unanswered = HashSet::new();
    for topic in topics {
        unanswered.insert(realtime.join(topic, access_token, presence_key).await?);
    }
    // Whatever arrives while waiting for the answers is handed back to the caller.
    let mut backlog = Vec::new();
    let deadline = Instant::now() + JOIN_TIMEOUT;
    while !unanswered.is_empty() {
        let frame = select! {
            frame = socket.next().fuse() => frame,
            _ = FutureExt::fuse(Timer::at(deadline)) => {
                bail!("the realtime service did not answer in time");
            }
        };
        let Some(frame) = frame else {
            bail!("the realtime service closed the connection");
        };
        let frame = frame.map_err(|error| anyhow!(error))?;
        let Some(incoming) = frame.text().and_then(realtime::parse) else {
            continue;
        };
        match incoming {
            Incoming::Reply {
                reference: answered,
                ok,
                reason,
                ..
            } if unanswered.contains(&answered) => {
                if !ok {
                    bail!("joining the session channel was refused: {reason}");
                }
                unanswered.remove(&answered);
            }
            other => backlog.push(other),
        }
    }
    Ok((realtime, socket, backlog))
}

/// Waits until at least [`MIN_SEND_INTERVAL`] has passed since the previous broadcast.
async fn pace(last_send: &mut Instant) {
    let ready_at = *last_send + MIN_SEND_INTERVAL;
    if ready_at > Instant::now() {
        Timer::at(ready_at).await;
    }
    *last_send = Instant::now();
}

// ---------------------------------------------------------------------------------------
// Sharer
// ---------------------------------------------------------------------------------------

/// What a finished database request means for the sharer.
enum SharerTask {
    /// Whether `user_id`, who announced itself on the main channel, really has access.
    Verified {
        user_id: String,
        access: Option<(session_sharing_protocol::common::Role, Profile)>,
    },
    Backend(BackendResult),
    Nothing,
}

struct Line {
    topic: String,
}

struct SharerSession {
    backend: Backend,
    identity: Identity,
    session_id: String,
    main_topic: String,
    host: Host,
    realtime: Realtime,
    socket: Socket,
    to_app: async_channel::Sender<String>,
    access_token: String,
    /// Private lines by the user they belong to.
    lines: HashMap<String, Line>,
    /// Requests to join a line that Realtime has not answered yet, by reference.
    pending_joins: HashMap<String, String>,
    /// Accounts whose access is being looked up.
    verifying: HashSet<String>,
    tasks: FuturesUnordered<BoxFuture<'static, SharerTask>>,
    reassembler: Reassembler,
    /// Terminal events waiting to be broadcast together.
    batched_events: Vec<OrderedTerminalEvent>,
    batched_event_bytes: u64,
    next_frame_id: u64,
    next_seq: u64,
    last_send: Instant,
    next_realtime_heartbeat: Instant,
    next_session_heartbeat: Instant,
    next_token_check: Instant,
    files: SharerFiles,
}

async fn run_sharer(
    backend: Backend,
    identity: Identity,
    mut from_app: BoxStream<'static, String>,
    to_app: async_channel::Sender<String>,
    files: SharerFiles,
) {
    // Nothing can happen before the app has described the session it wants to share.
    let init = loop {
        let Some(text) = from_app.next().await else {
            return;
        };
        if let Ok(sharer::UpstreamMessage::Initialize(init)) =
            sharer::UpstreamMessage::from_json(&text)
        {
            break init;
        }
    };

    let mut session =
        match SharerSession::start(backend, identity, init, to_app.clone(), files).await {
            Ok(session) => session,
            Err(error) => {
                log::warn!("Failed to start sharing a session: {error:#}");
                let failed = sharer::DownstreamMessage::FailedToInitializeSession {
                    reason: FailedToInitializeSessionReason::InternalServerError {
                        details: format!("{error:#}"),
                    },
                };
                if let Ok(json) = failed.to_json() {
                    let _ = to_app.try_send(json);
                }
                return;
            }
        };
    session.run(from_app).await;
}

impl SharerSession {
    async fn start(
        backend: Backend,
        identity: Identity,
        init: sharer::InitPayload,
        to_app: async_channel::Sender<String>,
        files: SharerFiles,
    ) -> anyhow::Result<Self> {
        let access_token = (backend.access_token)()
            .await
            .context("sharing a session requires being signed in")?;
        let session_id = backend.create_session().await?;
        let parsed_session_id: SessionId = session_id
            .parse()
            .map_err(|_| anyhow!("the session service returned a malformed session id"))?;
        let main_topic = wire::main_topic(&session_id);

        let connected =
            connect_and_join(&backend, &access_token, SHARER_PRESENCE_KEY, &[&main_topic]).await;
        let (realtime, socket, backlog) = match connected {
            Ok(connected) => connected,
            Err(error) => {
                // Do not leave a session behind that nobody hosts.
                let _ = backend.end_session(&session_id).await;
                return Err(error);
            }
        };

        let (host, outputs) = Host::new(
            parsed_session_id,
            identity.user_id.clone(),
            identity.profile.clone(),
            init,
        );
        let now = Instant::now();
        let mut session = Self {
            backend,
            identity,
            session_id,
            main_topic,
            host,
            realtime,
            socket,
            to_app,
            access_token,
            lines: HashMap::new(),
            pending_joins: HashMap::new(),
            verifying: HashSet::new(),
            tasks: FuturesUnordered::new(),
            reassembler: Reassembler::default(),
            batched_events: Vec::new(),
            batched_event_bytes: 0,
            next_frame_id: 0,
            next_seq: 0,
            last_send: now,
            next_realtime_heartbeat: now + realtime::HEARTBEAT_INTERVAL,
            next_session_heartbeat: now + SESSION_HEARTBEAT_INTERVAL,
            next_token_check: now + TOKEN_CHECK_INTERVAL,
            files,
        };
        session.deliver(outputs).await;
        for incoming in backlog {
            session.on_incoming(incoming).await;
        }
        Ok(session)
    }

    async fn run(&mut self, mut from_app: BoxStream<'static, String>) {
        let mut next_tick = Instant::now() + TICK;
        while !self.host.has_ended() {
            let wake = {
                let mut app = from_app.next().fuse();
                let mut socket = self.socket.next().fuse();
                let mut task = self.tasks.select_next_some();
                let mut reply = match &self.files.replies {
                    Some(replies) => replies.recv().map(Result::ok).boxed(),
                    None => futures::future::pending().boxed(),
                }
                .fuse();
                let mut tick = FutureExt::fuse(Timer::at(next_tick));
                select! {
                    message = app => Wake::App(message),
                    frame = socket => Wake::Socket(frame),
                    result = task => Wake::Task(result),
                    reply = reply => Wake::FilesReply(reply),
                    _ = tick => Wake::Tick,
                }
            };
            match wake {
                Wake::App(Some(text)) => match sharer::UpstreamMessage::from_json(&text) {
                    Ok(message) => {
                        let outputs = self.host.on_sharer_message(message);
                        self.deliver(outputs).await;
                    }
                    Err(error) => log::warn!("Ignoring a malformed message from the app: {error}"),
                },
                Wake::App(None) => {
                    // The app is gone without ending the session.
                    let outputs = self.host.abort();
                    self.deliver(outputs).await;
                }
                Wake::Socket(Some(Ok(frame))) => {
                    if let Some(incoming) = frame.text().and_then(realtime::parse) {
                        self.on_incoming(incoming).await;
                    }
                }
                Wake::Socket(Some(Err(_)) | None) => {
                    if !self.reconnect().await {
                        return;
                    }
                }
                Wake::Task(result) => self.on_task(result).await,
                Wake::FilesReply(Some(reply)) => {
                    let outputs = self.host.on_files_reply(reply);
                    self.deliver(outputs).await;
                }
                Wake::FilesReply(None) => self.files.replies = None,
                Wake::Tick => {
                    next_tick = Instant::now() + TICK;
                    self.on_tick().await;
                }
            }
        }

        // The session is over: let the database learn about it before going away.
        self.flush_events().await;
        let mut deadline = FutureExt::fuse(Timer::after(Duration::from_secs(5)));
        while !self.tasks.is_empty() {
            select! {
                _ = self.tasks.select_next_some() => {}
                _ = deadline => break,
            }
        }
        self.realtime.close().await;
    }

    async fn on_incoming(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Reply {
                reference,
                ok,
                reason,
                ..
            } => {
                let Some(user_id) = self.pending_joins.remove(&reference) else {
                    return;
                };
                if !ok {
                    log::warn!("Could not open the line to a viewer: {reason}");
                    self.lines.remove(&user_id);
                }
            }
            Incoming::Broadcast {
                topic,
                event,
                payload,
            } => {
                if event != UP_EVENT {
                    return;
                }
                // Only the line's own user and the sharer can broadcast on it, so the topic
                // says who the frame is from.
                let Some(user_id) = self
                    .lines
                    .iter()
                    .find(|(_, line)| line.topic == topic)
                    .map(|(user_id, _)| user_id.clone())
                else {
                    return;
                };
                let Ok(LineChunk {
                    conn: Some(conn),
                    chunk,
                }) = serde_json::from_value(payload)
                else {
                    return;
                };
                let sender = format!("{user_id}/{conn}");
                match self.reassembler.push::<ViewerFrame>(&sender, chunk) {
                    Ok(Some(frame)) => {
                        let outputs = self.host.on_viewer_frame(&user_id, &conn, frame);
                        self.deliver(outputs).await;
                    }
                    Ok(None) => {}
                    Err(error) => log::warn!("Ignoring a malformed frame from a viewer: {error:#}"),
                }
            }
            Incoming::Presence {
                topic,
                joined,
                left,
            } => {
                if topic != self.main_topic {
                    return;
                }
                for (_, presence) in joined {
                    if let Some(user_id) = presence.get("user").and_then(Value::as_str) {
                        self.open_line(user_id).await;
                    }
                }
                for (conn, _) in left {
                    let outputs = self.host.on_viewer_disconnected(&conn);
                    self.deliver(outputs).await;
                }
            }
            Incoming::ChannelClosed { topic, reason } => {
                if topic == self.main_topic {
                    log::warn!("The session channel was closed: {reason}");
                    self.reconnect().await;
                } else {
                    self.lines.retain(|_, line| line.topic != topic);
                }
            }
            Incoming::System { topic, message } => {
                log::debug!("Realtime notice on {topic}: {message}");
            }
        }
    }

    /// Opens the private line to `user_id`, who announced itself on the main channel, once
    /// it is established that the account has access. Presence is not proof of identity:
    /// someone who announces a foreign id merely causes a line to be opened that they cannot
    /// use themselves.
    async fn open_line(&mut self, user_id: &str) {
        if Uuid::parse_str(user_id).is_err()
            || self.lines.contains_key(user_id)
            || self.verifying.contains(user_id)
            || self.lines.len() + self.verifying.len() >= MAX_LINES
        {
            return;
        }
        if self.host.knows_user(user_id) {
            self.join_line(user_id).await;
            return;
        }

        self.verifying.insert(user_id.to_owned());
        let backend = self.backend.clone();
        let session_id = self.session_id.clone();
        let user_id = user_id.to_owned();
        // The owner may watch their own session from another window.
        let own_profile = (user_id == self.identity.user_id).then(|| self.identity.profile.clone());
        self.tasks.push(
            async move {
                let access = match own_profile {
                    Some(profile) => {
                        Some((session_sharing_protocol::common::Role::Executor, profile))
                    }
                    // Both are looked up at once; the profile is only used with access.
                    None => match futures::join!(
                        backend.member_role(&session_id, &user_id),
                        backend.profile(&user_id)
                    ) {
                        (Ok(Some(role)), profile) => Some((role, profile.unwrap_or_default())),
                        (Ok(None), _) => None,
                        (Err(error), _) => {
                            log::warn!("Could not check a viewer's access: {error:#}");
                            None
                        }
                    },
                };
                SharerTask::Verified { user_id, access }
            }
            .boxed(),
        );
    }

    async fn join_line(&mut self, user_id: &str) {
        let topic = wire::line_topic(&self.session_id, user_id);
        match self
            .realtime
            .join(&topic, &self.access_token, SHARER_PRESENCE_KEY)
            .await
        {
            Ok(reference) => {
                self.pending_joins.insert(reference, user_id.to_owned());
                self.lines.insert(user_id.to_owned(), Line { topic });
            }
            Err(error) => log::warn!("Could not open the line to a viewer: {error:#}"),
        }
    }

    async fn on_task(&mut self, result: SharerTask) {
        match result {
            SharerTask::Verified { user_id, access } => {
                self.verifying.remove(&user_id);
                if let Some((role, profile)) = access {
                    self.host.register_user(user_id.clone(), profile, role);
                    self.join_line(&user_id).await;
                }
            }
            SharerTask::Backend(result) => {
                let outputs = self.host.on_backend_result(result);
                self.deliver(outputs).await;
            }
            SharerTask::Nothing => {}
        }
    }

    async fn on_tick(&mut self) {
        self.flush_events().await;
        let now = Instant::now();
        if now >= self.next_realtime_heartbeat {
            self.next_realtime_heartbeat = now + realtime::HEARTBEAT_INTERVAL;
            if let Err(error) = self.realtime.heartbeat().await {
                log::warn!("{error:#}");
            }
        }
        if now >= self.next_session_heartbeat {
            self.next_session_heartbeat = now + SESSION_HEARTBEAT_INTERVAL;
            if !self.lines.is_empty() {
                let frame = HostFrame::Heartbeat {
                    seq: self.take_seq(),
                    latest_event_no: self.host.latest_event_no(),
                };
                self.broadcast(None, &frame).await;
            }
        }
        if now >= self.next_token_check {
            self.next_token_check = now + TOKEN_CHECK_INTERVAL;
            match (self.backend.access_token)().await {
                Ok(access_token) if access_token != self.access_token => {
                    self.access_token = access_token;
                    let topics = std::iter::once(&self.main_topic)
                        .chain(self.lines.values().map(|line| &line.topic));
                    for topic in topics {
                        if let Err(error) = self
                            .realtime
                            .set_access_token(topic, &self.access_token)
                            .await
                        {
                            log::warn!("{error:#}");
                        }
                    }
                }
                Ok(_) => {}
                Err(error) => log::warn!("Could not renew the session's access token: {error:#}"),
            }
        }
    }

    /// Carries out what the host asked for.
    async fn deliver(&mut self, outputs: Vec<Output>) {
        for output in outputs {
            match output {
                Output::ToSharer(message) => match message.to_json() {
                    Ok(json) => {
                        let _ = self.to_app.try_send(json);
                    }
                    Err(error) => log::warn!("Failed to serialize a message for the app: {error}"),
                },
                Output::Events(events) => {
                    self.batched_event_bytes += events
                        .iter()
                        .map(|event| event.num_bytes().as_u64())
                        .sum::<u64>();
                    self.batched_events.extend(events);
                    if self.batched_event_bytes >= MAX_BATCHED_EVENT_BYTES {
                        self.flush_events().await;
                    }
                }
                Output::ToViewers(message) => {
                    // Keep the order in which the host produced things.
                    self.flush_events().await;
                    let frame = HostFrame::Message {
                        seq: self.take_seq(),
                        message,
                    };
                    self.broadcast(None, &frame).await;
                }
                Output::ToViewer {
                    user_id,
                    conn,
                    payload,
                } => {
                    self.flush_events().await;
                    let seq = self.take_seq();
                    let frame = match payload {
                        LinePayload::Message(message) => HostFrame::Message { seq, message },
                        LinePayload::Events(events) => HostFrame::Events { seq, events },
                        LinePayload::Files(outcome) => HostFrame::FilesPasted { seq, outcome },
                    };
                    self.broadcast(Some((&user_id, &conn)), &frame).await;
                }
                Output::FilesHanded(handover) => {
                    if self.files.handed.try_send(handover.clone()).is_err() {
                        let outputs = self.host.on_files_reply(Reply {
                            user_id: handover.user_id,
                            conn: handover.conn,
                            outcome: Outcome::Failed {
                                error: "The sharer's Ferry does not take files.".to_owned(),
                            },
                        });
                        Box::pin(self.deliver(outputs)).await;
                    }
                }
                Output::Backend(request) => self.start_backend_request(request),
                Output::CloseLine { user_id } => self.close_line(&user_id).await,
                // `run` notices through the host.
                Output::SessionEnded => {}
            }
        }
    }

    async fn flush_events(&mut self) {
        if self.batched_events.is_empty() {
            return;
        }
        self.batched_event_bytes = 0;
        let frame = HostFrame::Events {
            seq: self.take_seq(),
            events: std::mem::take(&mut self.batched_events),
        };
        self.broadcast(None, &frame).await;
    }

    fn take_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    /// Sends a frame to one viewer connection, or to all viewers when `to` is `None`.
    async fn broadcast(&mut self, to: Option<(&str, &str)>, frame: &HostFrame) {
        let frame_id = self.next_frame_id;
        self.next_frame_id += 1;
        let chunks = match wire::encode(frame_id, frame) {
            Ok(chunks) => chunks,
            Err(error) => {
                log::warn!("{error:#}");
                return;
            }
        };
        let line_topic = match to {
            Some((user_id, _)) => match self.lines.get(user_id) {
                Some(line) => Some(line.topic.clone()),
                None => return,
            },
            None => None,
        };
        for chunk in chunks {
            pace(&mut self.last_send).await;
            let sent = match (&line_topic, to) {
                (Some(topic), Some((_, conn))) => {
                    let chunk = LineChunk {
                        conn: Some(conn.to_owned()),
                        chunk,
                    };
                    self.realtime.broadcast(topic, DOWN_EVENT, &chunk).await
                }
                _ => {
                    self.realtime
                        .broadcast::<Chunk>(&self.main_topic, DOWN_EVENT, &chunk)
                        .await
                }
            };
            if sent.is_err() {
                // The connection is gone; `run` will notice and reconnect. Viewers ask for
                // what they missed.
                return;
            }
        }
    }

    /// Stops using the private line of `user_id`, who no longer has access. Should they be
    /// given access again, their next announcement opens a new line once that is confirmed.
    async fn close_line(&mut self, user_id: &str) {
        self.pending_joins.retain(|_, pending| pending != user_id);
        let Some(line) = self.lines.remove(user_id) else {
            return;
        };
        if let Err(error) = self.realtime.leave(&line.topic).await {
            log::warn!("Could not close the line to a viewer: {error:#}");
        }
    }

    fn start_backend_request(&mut self, request: BackendRequest) {
        let backend = self.backend.clone();
        let session_id = self.session_id.clone();
        self.tasks.push(
            async move {
                match request {
                    BackendRequest::SetLinkRole(role) => {
                        let result = backend.set_link_role(&session_id, role).await;
                        if let Err(error) = &result {
                            log::warn!("Could not change the session link's access: {error:#}");
                        }
                        SharerTask::Backend(BackendResult::LinkRoleSet {
                            role,
                            succeeded: result.is_ok(),
                        })
                    }
                    BackendRequest::AddGuests { emails, role } => {
                        let outcome = match backend.invite(&session_id, &emails, role).await {
                            Ok(invited) => Ok(invited),
                            Err(InviteError::UnknownAccounts) => {
                                Err(FailedToAddGuestsReason::NotWarpUsers)
                            }
                            Err(InviteError::Other(error)) => {
                                log::warn!("Could not invite to the session: {error:#}");
                                Err(FailedToAddGuestsReason::Invalid)
                            }
                        };
                        SharerTask::Backend(BackendResult::GuestsAdded { role, outcome })
                    }
                    BackendRequest::RemoveGuest { user_id } => {
                        let result = backend.remove_member(&session_id, &user_id).await;
                        if let Err(error) = &result {
                            log::warn!("Could not remove a guest from the session: {error:#}");
                        }
                        SharerTask::Backend(BackendResult::GuestRemoved {
                            user_id,
                            succeeded: result.is_ok(),
                        })
                    }
                    BackendRequest::SetUserRole { user_id, role } => {
                        if let Err(error) =
                            backend.set_member_role(&session_id, &user_id, role).await
                        {
                            log::warn!("Could not record a viewer's new role: {error:#}");
                        }
                        SharerTask::Nothing
                    }
                    BackendRequest::EndSession => {
                        if let Err(error) = backend.end_session(&session_id).await {
                            log::warn!("Could not record the end of the session: {error:#}");
                        }
                        SharerTask::Nothing
                    }
                }
            }
            .boxed(),
        );
    }

    /// Re-establishes the Realtime connection after it broke. The host and everything it
    /// knows stay as they are; viewers ask for whatever they missed. Returns `false` if the
    /// app went away in the meantime.
    async fn reconnect(&mut self) -> bool {
        let mut delay = Duration::from_secs(1);
        loop {
            if self.to_app.is_closed() {
                return false;
            }
            log::info!("Reconnecting to the session channel");
            let attempt = async {
                let access_token = (self.backend.access_token)().await?;
                let connected = connect_and_join(
                    &self.backend,
                    &access_token,
                    SHARER_PRESENCE_KEY,
                    &[&self.main_topic],
                )
                .await?;
                anyhow::Ok((access_token, connected))
            };
            match attempt.await {
                Ok((access_token, (realtime, socket, backlog))) => {
                    self.access_token = access_token;
                    self.realtime = realtime;
                    self.socket = socket;
                    self.pending_joins.clear();
                    let user_ids: Vec<String> =
                        self.lines.drain().map(|(user_id, _)| user_id).collect();
                    for user_id in user_ids {
                        self.join_line(&user_id).await;
                    }
                    for incoming in backlog {
                        // Boxed because handling a closed channel can lead back here.
                        Box::pin(self.on_incoming(incoming)).await;
                    }
                    let now = Instant::now();
                    self.next_realtime_heartbeat = now + realtime::HEARTBEAT_INTERVAL;
                    // Tell viewers right away where the session stands.
                    self.next_session_heartbeat = now;
                    return true;
                }
                Err(error) => {
                    log::warn!("Could not reconnect to the session channel: {error:#}");
                    Timer::after(delay).await;
                    delay = (delay * 2).min(MAX_RECONNECT_DELAY);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Viewer
// ---------------------------------------------------------------------------------------

struct ViewerSession {
    backend: Backend,
    main_topic: String,
    line_topic: String,
    /// Identifies this connection among the user's windows.
    conn: String,
    realtime: Realtime,
    to_app: async_channel::Sender<String>,
    access_token: String,
    reassembler: Reassembler,
    next_frame_id: u64,
    last_send: Instant,
    /// The app's request to join, repeated until the sharer answers.
    join_request: Option<String>,
    join_requests_sent: u32,
    next_join_request: Instant,
    /// The last terminal event the app already has, when it is rejoining.
    last_received_event_no: Option<usize>,
    /// The position in the sharer's output at which this viewer was let in.
    joined_at_seq: Option<u64>,
    /// Frames from the main channel that arrived before the viewer was let in.
    early_frames: Vec<HostFrame>,
    next_event_no: usize,
    /// Terminal events that arrived ahead of ones still missing.
    held_events: BTreeMap<usize, OrderedTerminalEvent>,
    last_resend_request: Option<Instant>,
    last_heard_from_sharer: Instant,
    next_realtime_heartbeat: Instant,
    next_token_check: Instant,
    is_over: bool,
}

/// A viewer's connection to a session, or why the account may not join it.
type ViewerConnection = Result<(ViewerSession, Socket, Vec<Incoming>), FailedToJoinReason>;

async fn run_viewer(
    connected: ViewerConnection,
    mut from_app: BoxStream<'static, String>,
    to_app: async_channel::Sender<String>,
) {
    let (mut session, mut socket, backlog) = match connected {
        Ok(connected) => connected,
        Err(reason) => {
            if let Ok(json) = (viewer::DownstreamMessage::FailedToJoin { reason }).to_json() {
                let _ = to_app.try_send(json);
            }
            return;
        }
    };
    for incoming in backlog {
        session.on_incoming(incoming).await;
    }

    let mut next_tick = Instant::now() + TICK;
    while !session.is_over {
        let wake: Wake<()> = {
            let mut app = from_app.next().fuse();
            let mut frame = socket.next().fuse();
            let mut tick = FutureExt::fuse(Timer::at(next_tick));
            select! {
                message = app => Wake::App(message),
                frame = frame => Wake::Socket(frame),
                _ = tick => Wake::Tick,
            }
        };
        match wake {
            Wake::App(Some(text)) => session.on_app_message(text).await,
            Wake::App(None) => {
                session.send(&ViewerFrame::Leave).await;
                break;
            }
            Wake::Socket(Some(Ok(frame))) => {
                if let Some(incoming) = frame.text().and_then(realtime::parse) {
                    session.on_incoming(incoming).await;
                }
            }
            // Ending the stream makes the app reconnect and ask for what it missed.
            Wake::Socket(Some(Err(_)) | None) => break,
            Wake::Task(()) => {}
            // Only sharers take files.
            Wake::FilesReply(_) => {}
            Wake::Tick => {
                next_tick = Instant::now() + TICK;
                session.on_tick().await;
            }
        }
    }
    session.realtime.close().await;
}

impl ViewerSession {
    /// Joins the session's channels, or says why the account may not join the session.
    async fn connect(
        backend: Backend,
        identity: &Identity,
        session_id: &str,
        to_app: async_channel::Sender<String>,
    ) -> anyhow::Result<ViewerConnection> {
        let access_token = (backend.access_token)()
            .await
            .context("viewing a session requires being signed in")?;
        // The connection is opened while access is confirmed; the channels are joined once it
        // is, as that is what lets the account use them.
        let (joined, connected) =
            futures::join!(backend.join_session(session_id), connect_realtime(&backend));
        match joined? {
            JoinOutcome::Joined(_) => {}
            // The protocol has no reason for an ended session; to the app it is gone.
            JoinOutcome::Ended => return Ok(Err(FailedToJoinReason::SessionNotFound)),
            JoinOutcome::NoAccess => return Ok(Err(FailedToJoinReason::SessionNotAccessible)),
        }
        let (realtime, socket) = connected?;

        let conn = Uuid::new_v4().to_string();
        let main_topic = wire::main_topic(session_id);
        let line_topic = wire::line_topic(session_id, &identity.user_id);
        let (mut realtime, socket, backlog) = join_topics(
            realtime,
            socket,
            &access_token,
            &conn,
            &[&main_topic, &line_topic],
        )
        .await?;
        // This is how the sharer learns that there is someone to open a line to.
        realtime
            .track(&main_topic, json!({ "user": identity.user_id }))
            .await?;

        let now = Instant::now();
        Ok(Ok((
            Self {
                backend,
                main_topic,
                line_topic,
                conn,
                realtime,
                to_app,
                access_token,
                reassembler: Reassembler::default(),
                next_frame_id: 0,
                last_send: now,
                join_request: None,
                join_requests_sent: 0,
                next_join_request: now,
                last_received_event_no: None,
                joined_at_seq: None,
                early_frames: Vec::new(),
                next_event_no: 0,
                held_events: BTreeMap::new(),
                last_resend_request: None,
                last_heard_from_sharer: now,
                next_realtime_heartbeat: now + realtime::HEARTBEAT_INTERVAL,
                next_token_check: now + TOKEN_CHECK_INTERVAL,
                is_over: false,
            },
            socket,
            backlog,
        )))
    }

    async fn on_app_message(&mut self, text: String) {
        let message = match viewer::UpstreamMessage::from_json(&text) {
            Ok(message) => message,
            Err(error) => {
                log::warn!("Ignoring a malformed message from the app: {error}");
                return;
            }
        };
        if let viewer::UpstreamMessage::Initialize(init) = &message {
            self.last_received_event_no = init.last_received_event_no;
            self.join_request = Some(text);
            self.join_requests_sent = 0;
            self.next_join_request = Instant::now();
            // Sent, and repeated, from `on_tick`: the sharer may not have opened the line yet.
            return;
        }
        if let viewer::UpstreamMessage::Ping { data } = message {
            // The app pings to find out whether its connection is alive. Answering here
            // spares the sharer a round trip per viewer every few seconds; a dead Realtime
            // connection ends the stream, which is what the app really wants to know.
            self.deliver_to_app(&viewer::DownstreamMessage::Pong { data });
            return;
        }
        self.send(&ViewerFrame::Message(Box::new(message))).await;
    }

    async fn send(&mut self, frame: &ViewerFrame) {
        let frame_id = self.next_frame_id;
        self.next_frame_id += 1;
        let chunks = match wire::encode(frame_id, frame) {
            Ok(chunks) => chunks,
            Err(error) => {
                log::warn!("{error:#}");
                return;
            }
        };
        for chunk in chunks {
            pace(&mut self.last_send).await;
            let chunk = LineChunk {
                conn: Some(self.conn.clone()),
                chunk,
            };
            if self
                .realtime
                .broadcast(&self.line_topic, UP_EVENT, &chunk)
                .await
                .is_err()
            {
                return;
            }
        }
    }

    async fn on_incoming(&mut self, incoming: Incoming) {
        match incoming {
            Incoming::Broadcast {
                topic,
                event,
                payload,
            } => {
                if event != DOWN_EVENT {
                    return;
                }
                let from_line = topic == self.line_topic;
                let chunk = if from_line {
                    match serde_json::from_value::<LineChunk>(payload) {
                        Ok(line_chunk)
                            if line_chunk
                                .conn
                                .as_ref()
                                .is_none_or(|conn| *conn == self.conn) =>
                        {
                            line_chunk.chunk
                        }
                        // Meant for another window of the same account, or malformed.
                        Ok(_) | Err(_) => return,
                    }
                } else if topic == self.main_topic {
                    match serde_json::from_value::<Chunk>(payload) {
                        Ok(chunk) => chunk,
                        Err(_) => return,
                    }
                } else {
                    return;
                };
                let sender = if from_line { "line" } else { "main" };
                match self.reassembler.push::<HostFrame>(sender, chunk) {
                    Ok(Some(frame)) => self.on_host_frame(frame, from_line).await,
                    Ok(None) => {}
                    Err(error) => log::warn!("Ignoring a malformed session frame: {error:#}"),
                }
            }
            Incoming::ChannelClosed { reason, .. } => {
                // Access was withdrawn or the session ended. The app reconnects, and learns
                // which when it is refused.
                log::info!("A session channel was closed: {reason}");
                self.is_over = true;
            }
            Incoming::System { topic, message } => {
                log::debug!("Realtime notice on {topic}: {message}");
            }
            Incoming::Reply { .. } | Incoming::Presence { .. } => {}
        }
    }

    async fn on_host_frame(&mut self, frame: HostFrame, from_line: bool) {
        self.last_heard_from_sharer = Instant::now();

        let Some(joined_at_seq) = self.joined_at_seq else {
            if !from_line {
                if self.early_frames.len() < MAX_FRAMES_BEFORE_JOINING {
                    self.early_frames.push(frame);
                }
                return;
            }
            let HostFrame::Message { seq, message } = frame else {
                return;
            };
            match message.as_ref() {
                viewer::DownstreamMessage::JoinedSuccessfully { .. } => {
                    self.next_event_no = 0;
                }
                viewer::DownstreamMessage::RejoinedSuccessfully { .. } => {
                    self.next_event_no = self
                        .last_received_event_no
                        .map_or(0, |event_no| event_no + 1);
                }
                viewer::DownstreamMessage::FailedToJoin { .. } => {
                    // The sharer answers every repetition of the request the same way; the
                    // app needs to hear it once.
                    self.join_request = None;
                    self.deliver_to_app(&message);
                    self.is_over = true;
                    return;
                }
                _ => {
                    self.deliver_to_app(&message);
                    return;
                }
            }
            self.joined_at_seq = Some(seq);
            self.join_request = None;
            self.deliver_to_app(&message);
            // What the sharer broadcast before letting this viewer in is already part of
            // the state it was let in with.
            for frame in std::mem::take(&mut self.early_frames) {
                self.on_live_frame(frame, seq).await;
            }
            return;
        };

        if from_line {
            if let HostFrame::Message { message, .. } = &frame {
                if matches!(
                    message.as_ref(),
                    viewer::DownstreamMessage::JoinedSuccessfully { .. }
                        | viewer::DownstreamMessage::RejoinedSuccessfully { .. }
                ) {
                    // The answer to a repeated request to join.
                    return;
                }
            }
        }
        self.on_live_frame(frame, joined_at_seq).await;
    }

    async fn on_live_frame(&mut self, frame: HostFrame, joined_at_seq: u64) {
        match frame {
            HostFrame::Message { seq, message } => {
                if seq < joined_at_seq {
                    return;
                }
                if matches!(
                    message.as_ref(),
                    viewer::DownstreamMessage::SessionEnded { .. }
                        | viewer::DownstreamMessage::ViewerRemoved { .. }
                ) {
                    self.join_request = None;
                }
                self.deliver_to_app(&message);
            }
            HostFrame::Events { events, .. } => {
                for event in events {
                    if event.event_no >= self.next_event_no {
                        self.held_events.insert(event.event_no, event);
                    }
                }
                while let Some(event) = self.held_events.remove(&self.next_event_no) {
                    self.next_event_no += 1;
                    self.deliver_to_app(&viewer::DownstreamMessage::OrderedTerminalEvent(event));
                }
                if self.held_events.is_empty() {
                    self.last_resend_request = None;
                } else {
                    self.request_missing_events().await;
                }
            }
            HostFrame::Heartbeat {
                latest_event_no, ..
            } => {
                if latest_event_no.is_some_and(|latest| latest >= self.next_event_no) {
                    self.request_missing_events().await;
                }
            }
            // The app hands over no files.
            HostFrame::FilesPasted { .. } => {}
        }
    }

    async fn request_missing_events(&mut self) {
        let now = Instant::now();
        if self
            .last_resend_request
            .is_some_and(|last| now < last + RESEND_REQUEST_INTERVAL)
        {
            return;
        }
        self.last_resend_request = Some(now);
        let frame = ViewerFrame::Resend {
            from: self.next_event_no,
        };
        self.send(&frame).await;
    }

    fn deliver_to_app(&mut self, message: &viewer::DownstreamMessage) {
        match message.to_json() {
            Ok(json) => {
                if self.to_app.try_send(json).is_err() {
                    self.is_over = true;
                }
            }
            Err(error) => log::warn!("Failed to serialize a message for the app: {error}"),
        }
    }

    async fn on_tick(&mut self) {
        let now = Instant::now();
        if self.joined_at_seq.is_none() && now >= self.next_join_request {
            if let Some(request) = self.join_request.clone() {
                if self.join_requests_sent >= MAX_JOIN_REQUESTS {
                    // Nobody is hosting the session.
                    self.join_request = None;
                    self.deliver_to_app(&viewer::DownstreamMessage::FailedToJoin {
                        reason: FailedToJoinReason::SessionNotFound,
                    });
                    self.is_over = true;
                    return;
                }
                self.join_requests_sent += 1;
                self.next_join_request = now
                    + if self.join_requests_sent <= QUICK_JOIN_REQUESTS {
                        QUICK_JOIN_REQUEST_INTERVAL
                    } else {
                        JOIN_REQUEST_INTERVAL
                    };
                if let Ok(message) = viewer::UpstreamMessage::from_json(&request) {
                    self.send(&ViewerFrame::Message(Box::new(message))).await;
                }
            }
        }
        if !self.held_events.is_empty() {
            self.request_missing_events().await;
        }
        if self.joined_at_seq.is_some() && now >= self.last_heard_from_sharer + SHARER_SILENCE_LIMIT
        {
            // The sharer's app is gone without ending the session.
            self.deliver_to_app(&viewer::DownstreamMessage::SessionEnded {
                reason: viewer::SessionEndedReason::EndedBySharer,
            });
            self.is_over = true;
            return;
        }
        if now >= self.next_realtime_heartbeat {
            self.next_realtime_heartbeat = now + realtime::HEARTBEAT_INTERVAL;
            if let Err(error) = self.realtime.heartbeat().await {
                log::warn!("{error:#}");
            }
        }
        if now >= self.next_token_check {
            self.next_token_check = now + TOKEN_CHECK_INTERVAL;
            match (self.backend.access_token)().await {
                Ok(access_token) if access_token != self.access_token => {
                    self.access_token = access_token;
                    for topic in [&self.main_topic, &self.line_topic] {
                        if let Err(error) = self
                            .realtime
                            .set_access_token(topic, &self.access_token)
                            .await
                        {
                            log::warn!("{error:#}");
                        }
                    }
                }
                Ok(_) => {}
                Err(error) => log::warn!("Could not renew the session's access token: {error:#}"),
            }
        }
    }
}
