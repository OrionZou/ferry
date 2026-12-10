//! Sharing a session this iPhone is attached to.
//!
//! The iPhone hosts the shared session (as the desktop app does): its output goes to the
//! viewers, and editors' typing comes back into the session. Viewers see one command running
//! (see [`super::outgoing`]), so a desktop viewer with edit access types straight into it.
//!
//! The share lives as long as the app does not drop it; when iOS suspends the app, viewers
//! wait for it to come back (the transport reconnects) or give up after a while.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt as _, StreamExt as _};
use session_relay::transport::{share, Transport};
use session_sharing_protocol::common::{
    ActivePrompt, BlockId, CommandExecutionFailureReason, FailedToAddGuestsReason, InputReplicaId,
    OrderedTerminalEvent, OrderedTerminalEventType, ParticipantId, ParticipantList, Role,
    RoleRequestId, RoleRequestRejectedReason, RoleRequestResponse, Scrollback, Selection, UserID,
    WindowSize, WriteToPtyFailureReason,
};
use session_sharing_protocol::sharer::{
    DownstreamMessage, FailedToInitializeSessionReason, InitPayload, SessionEndedReason,
    SessionTerminatedReason, UpstreamMessage,
};
use websocket::{Message, WebsocketMessage as _};

use super::outgoing::OutputLog;
use super::{backend, identity, share_link, AccountLink, ShareAccount, ShareRole};
use crate::runtime;

/// Output is sent to viewers after this long, or sooner once this much has accumulated.
const BATCH_INTERVAL: Duration = Duration::from_millis(50);
const MAX_BATCH_BYTES: usize = 32 * 1024;

/// The most (compressed) output one share may send, as on the desktop.
const MAX_SHARED_BYTES: usize = 100 * 1024 * 1024;

/// How long to wait for the session service to set the share up.
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// The output of an attached session, kept for a share and passed on to one while it runs.
#[derive(Default)]
pub(crate) struct ShareFeed {
    state: Mutex<FeedState>,
}

#[derive(Default)]
struct FeedState {
    log: OutputLog,
    live: Option<tokio::sync::mpsc::UnboundedSender<Feed>>,
    size: (u16, u16),
}

enum Feed {
    Output(Vec<u8>),
    Resize(u16, u16),
}

impl ShareFeed {
    /// Output of the session.
    pub(crate) fn output(&self, bytes: &[u8]) {
        let mut state = self.state.lock().expect("share feed");
        let plain = state.log.push(bytes);
        if plain.is_empty() {
            return;
        }
        if let Some(live) = &state.live {
            if live.send(Feed::Output(plain)).is_err() {
                state.live = None;
            }
        }
    }

    /// This iPhone's terminal size, which viewers' terminals take.
    pub(crate) fn resize(&self, cols: u16, rows: u16) {
        let mut state = self.state.lock().expect("share feed");
        if state.size == (cols, rows) {
            return;
        }
        state.size = (cols, rows);
        if let Some(live) = &state.live {
            let _ = live.send(Feed::Resize(cols, rows));
        }
    }

    /// Starts passing output on; returns what the share starts with and the size.
    fn start(
        &self,
    ) -> (
        Vec<u8>,
        (u16, u16),
        tokio::sync::mpsc::UnboundedReceiver<Feed>,
    ) {
        let mut state = self.state.lock().expect("share feed");
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        state.live = Some(sender);
        (state.log.snapshot(), state.size, receiver)
    }

    fn stop(&self) {
        self.state.lock().expect("share feed").live = None;
    }
}

/// Someone who has the session's link open, or was invited.
#[derive(Clone, Debug, uniffi::Record)]
pub struct ShareParticipant {
    /// The participant's id in the session, or empty for an invited account not present.
    pub participant_id: String,
    pub user_id: String,
    pub name: String,
    pub email: Option<String>,
    pub role: ShareRole,
    pub present: bool,
}

/// A viewer asking for edit access.
#[derive(Clone, Debug, uniffi::Record)]
pub struct RoleRequest {
    pub participant_id: String,
    pub request_id: String,
    pub name: String,
}

/// What happens to a share, called on a background thread.
#[uniffi::export(with_foreign)]
pub trait ShareListener: Send + Sync {
    /// The share is set up; `link` opens it.
    fn on_shared(&self, link: String);
    fn on_participants(&self, participants: Vec<ShareParticipant>);
    /// What anyone with the link may do; `None` when the link is closed.
    fn on_link_role(&self, role: Option<ShareRole>);
    fn on_role_request(&self, request: RoleRequest);
    fn on_role_request_cancelled(&self, request_id: String);
    fn on_notice(&self, message: String);
    /// The share is over (also when it could not be set up).
    fn on_ended(&self, reason: String);
}

enum Command {
    SetLinkRole(Option<ShareRole>),
    SetRole {
        participant_id: String,
        role: ShareRole,
    },
    SetAccountRole {
        user_id: String,
        role: ShareRole,
    },
    Answer {
        request_id: String,
        approve: bool,
    },
    Invite {
        emails: Vec<String>,
        role: ShareRole,
    },
    RemoveGuest {
        user_id: String,
    },
    Stop,
}

/// A running share (see [`crate::FerrySession::share`]).
#[derive(uniffi::Object)]
pub struct SessionShare {
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
}

#[uniffi::export]
impl SessionShare {
    /// What anyone with the link may do; `None` closes the link to all but invited accounts.
    pub fn set_link_role(&self, role: Option<ShareRole>) {
        let _ = self.commands.send(Command::SetLinkRole(role));
    }

    /// Changes what a present viewer may do.
    pub fn set_role(&self, participant_id: String, role: ShareRole) {
        let _ = self.commands.send(Command::SetRole {
            participant_id,
            role,
        });
    }

    /// Changes what an invited account may do.
    pub fn set_account_role(&self, user_id: String, role: ShareRole) {
        let _ = self
            .commands
            .send(Command::SetAccountRole { user_id, role });
    }

    pub fn answer_role_request(&self, request_id: String, approve: bool) {
        let _ = self.commands.send(Command::Answer {
            request_id,
            approve,
        });
    }

    /// Gives the accounts with these emails access, even with the link closed.
    pub fn invite(&self, emails: Vec<String>, role: ShareRole) {
        let _ = self.commands.send(Command::Invite { emails, role });
    }

    pub fn remove_guest(&self, user_id: String) {
        let _ = self.commands.send(Command::RemoveGuest { user_id });
    }

    /// Ends the share; the session itself goes on.
    pub fn stop(&self) {
        let _ = self.commands.send(Command::Stop);
    }
}

/// Starts sharing; `title` names the session in the viewers' terminals.
pub(crate) fn start(
    feed: Arc<ShareFeed>,
    input: Arc<dyn Fn(Vec<u8>) + Send + Sync>,
    account: ShareAccount,
    link: Arc<dyn AccountLink>,
    listener: Arc<dyn ShareListener>,
) -> Arc<SessionShare> {
    let (commands, receiver) = tokio::sync::mpsc::unbounded_channel();
    runtime().spawn(async move {
        let reason = run(&feed, input, &account, link, &listener, receiver).await;
        feed.stop();
        listener.on_ended(reason);
    });
    Arc::new(SessionShare { commands })
}

struct State {
    /// Participants' roles, by participant id.
    roles: HashMap<String, Role>,
    /// Open requests for edit access, by request id: the participant and the role asked for.
    requests: HashMap<String, (ParticipantId, Role)>,
    names: HashMap<String, String>,
    event_no: usize,
    shared_bytes: usize,
}

/// Runs a share until it ends; returns why it ended.
async fn run(
    feed: &ShareFeed,
    input: Arc<dyn Fn(Vec<u8>) + Send + Sync>,
    account: &ShareAccount,
    link: Arc<dyn AccountLink>,
    listener: &Arc<dyn ShareListener>,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
) -> String {
    // The phone takes no files from viewers: dropping its desk has them told so.
    let (
        Transport {
            mut sink,
            mut stream,
            driver,
        },
        _,
    ) = share(backend(account, link), identity(account));
    let driver = runtime().spawn(driver);
    // Output from now on is kept for the share, so none is lost while it is set up.
    let (snapshot, size, mut output) = feed.start();
    let window_size = WindowSize {
        num_rows: usize::from(size.1.max(1)),
        num_cols: usize::from(size.0.max(1)),
    };

    let send = |message: UpstreamMessage| Message::new(message.to_json().expect("serializable"));
    let init = UpstreamMessage::Initialize(InitPayload {
        scrollback: Scrollback {
            blocks: Vec::new(),
            is_alt_screen_active: false,
        },
        active_prompt: ActivePrompt::PS1,
        window_size,
        user_id: UserID::default(),
        selection: Selection::None,
        init_block_id: BlockId::from(uuid::Uuid::new_v4().to_string()),
        input_replica_id: InputReplicaId::from(uuid::Uuid::new_v4().to_string()),
        telemetry_context: None,
        lifetime: Default::default(),
        universal_developer_input_context: None,
        source_type: Default::default(),
        source_task_id: None,
        feature_support: Default::default(),
    });
    if sink.send(send(init)).await.is_err() {
        driver.abort();
        return failed_to_share("the connection closed");
    }

    // Waits for the session to be set up.
    let sharer_id = loop {
        let message = tokio::time::timeout(START_TIMEOUT, stream.next()).await;
        let Ok(message) = message else {
            driver.abort();
            return failed_to_share("no answer from the session service");
        };
        let Some(Ok(message)) = message else {
            driver.abort();
            return failed_to_share("the connection closed");
        };
        let Some(message) = message
            .text()
            .and_then(|text| DownstreamMessage::from_json(text).ok())
        else {
            continue;
        };
        match message {
            DownstreamMessage::SessionInitialized {
                session_id,
                sharer_id,
                ..
            } => {
                listener.on_shared(share_link(session_id.to_string()));
                break sharer_id;
            }
            DownstreamMessage::FailedToInitializeSession { reason } => {
                driver.abort();
                return failed_to_share(&match reason {
                    FailedToInitializeSessionReason::UserNotFound => {
                        "sign in to share sessions".to_owned()
                    }
                    FailedToInitializeSessionReason::InternalServerError { details } => details,
                    other => format!("{other:?}"),
                });
            }
            _ => {}
        }
    };

    let mut state = State {
        roles: HashMap::new(),
        requests: HashMap::new(),
        names: HashMap::new(),
        event_no: 0,
        shared_bytes: 0,
    };
    // Viewers see the session as a command running in the sharer's terminal.
    let started = state.event(OrderedTerminalEventType::CommandExecutionStarted {
        participant_id: sharer_id,
        ai_metadata: None,
    });
    let mut pending = vec![started];
    if !snapshot.is_empty() {
        let mut snapshot = snapshot;
        redact(&mut snapshot);
        pending.push(state.pty(&snapshot));
    }
    for message in pending {
        if sink.send(send(message)).await.is_err() {
            driver.abort();
            return ended_connection();
        }
    }

    let mut batch: Vec<u8> = Vec::new();
    let mut ticker = tokio::time::interval(BATCH_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let reason = loop {
        let mut outgoing = Vec::new();
        tokio::select! {
            item = output.recv() => match item {
                Some(Feed::Output(bytes)) => {
                    batch.extend_from_slice(&bytes);
                    if batch.len() >= MAX_BATCH_BYTES {
                        outgoing.push(state.flush(&mut batch));
                    }
                }
                Some(Feed::Resize(cols, rows)) => {
                    if !batch.is_empty() {
                        outgoing.push(state.flush(&mut batch));
                    }
                    outgoing.push(state.event(OrderedTerminalEventType::Resize {
                        window_size: WindowSize {
                            num_rows: usize::from(rows.max(1)),
                            num_cols: usize::from(cols.max(1)),
                        },
                    }));
                }
                None => break String::from("Sharing stopped: the session was closed."),
            },
            _ = ticker.tick() => {
                if !batch.is_empty() {
                    outgoing.push(state.flush(&mut batch));
                }
            }
            command = commands.recv() => match command {
                Some(Command::Stop) | None => {
                    if !batch.is_empty() {
                        outgoing.push(state.flush(&mut batch));
                    }
                    outgoing.push(UpstreamMessage::EndSession {
                        reason: SessionEndedReason::EndedBySharer,
                    });
                    for message in outgoing.drain(..) {
                        let _ = sink.send(send(message)).await;
                    }
                    // Lets the transport tell the viewers before it is dropped.
                    let _ = tokio::time::timeout(Duration::from_secs(5), async {
                        while stream.next().await.is_some() {}
                    })
                    .await;
                    break String::new();
                }
                Some(command) => outgoing.extend(state.command(command)),
            },
            message = stream.next() => match message {
                Some(Ok(message)) => {
                    let Some(message) = message
                        .text()
                        .and_then(|text| DownstreamMessage::from_json(text).ok())
                    else {
                        continue;
                    };
                    match state.on_message(message, &input, listener) {
                        Ok(messages) => outgoing.extend(messages),
                        Err(reason) => break reason,
                    }
                }
                Some(Err(_)) => continue,
                None => break ended_connection(),
            },
        }
        if state.shared_bytes > MAX_SHARED_BYTES {
            let _ = sink
                .send(send(UpstreamMessage::EndSession {
                    reason: SessionEndedReason::ExceededSizeLimit,
                }))
                .await;
            break String::from("Sharing stopped: the session's output passed the 100 MB limit.");
        }
        let mut failed = false;
        for message in outgoing {
            if sink.send(send(message)).await.is_err() {
                failed = true;
                break;
            }
        }
        if failed {
            break ended_connection();
        }
    };
    driver.abort();
    reason
}

fn failed_to_share(detail: &str) -> String {
    format!("Could not share the session: {detail}")
}

fn ended_connection() -> String {
    String::from("Sharing stopped: the connection to the session service was lost.")
}

/// Hides what looks like secrets, as the desktop app does before output leaves it.
fn redact(bytes: &mut [u8]) {
    static REDACTOR: std::sync::OnceLock<secret_redact::Redactor> = std::sync::OnceLock::new();
    REDACTOR
        .get_or_init(secret_redact::Redactor::builtin)
        .redact_terminal(bytes);
}

impl State {
    fn event(&mut self, event_type: OrderedTerminalEventType) -> UpstreamMessage {
        let event_no = self.event_no;
        self.event_no += 1;
        UpstreamMessage::OrderedTerminalEvent(OrderedTerminalEvent {
            event_no,
            event_type,
        })
    }

    /// Output as an event, compressed as the desktop app sends it.
    fn pty(&mut self, bytes: &[u8]) -> UpstreamMessage {
        let compressed = lz4_flex::block::compress_prepend_size(bytes);
        self.shared_bytes += compressed.len();
        self.event(OrderedTerminalEventType::PtyBytesRead { bytes: compressed })
    }

    fn flush(&mut self, batch: &mut Vec<u8>) -> UpstreamMessage {
        let mut bytes = std::mem::take(batch);
        redact(&mut bytes);
        self.pty(&bytes)
    }

    fn can_edit(&self, participant_id: &ParticipantId) -> bool {
        self.roles
            .get(&participant_id.to_string())
            .is_some_and(Role::can_execute)
    }

    fn command(&mut self, command: Command) -> Vec<UpstreamMessage> {
        match command {
            Command::SetLinkRole(role) => vec![UpstreamMessage::UpdateLinkAccessLevel {
                role: role.map(ShareRole::role),
            }],
            Command::SetRole {
                participant_id,
                role,
            } => vec![UpstreamMessage::UpdateRole {
                participant_id: ParticipantId::from(participant_id),
                role: role.role(),
            }],
            Command::SetAccountRole { user_id, role } => vec![UpstreamMessage::UpdateUserRole {
                user_uid: user_id,
                role: role.role(),
            }],
            Command::Answer {
                request_id,
                approve,
            } => {
                let Some((participant_id, role)) = self.requests.remove(&request_id) else {
                    return Vec::new();
                };
                let response = if approve {
                    RoleRequestResponse::Approved { new_role: role }
                } else {
                    RoleRequestResponse::Rejected {
                        reason: RoleRequestRejectedReason::RejectedBySharer,
                    }
                };
                vec![UpstreamMessage::RespondToRoleRequest {
                    participant_id,
                    request_id: RoleRequestId::from(request_id),
                    response,
                }]
            }
            Command::Invite { emails, role } => vec![UpstreamMessage::AddGuests {
                emails,
                role: role.role(),
            }],
            Command::RemoveGuest { user_id } => {
                vec![UpstreamMessage::RemoveGuest { user_uid: user_id }]
            }
            Command::Stop => Vec::new(),
        }
    }

    /// Handles a message of the session; `Err` when the share is over.
    fn on_message(
        &mut self,
        message: DownstreamMessage,
        input: &Arc<dyn Fn(Vec<u8>) + Send + Sync>,
        listener: &Arc<dyn ShareListener>,
    ) -> Result<Vec<UpstreamMessage>, String> {
        match message {
            DownstreamMessage::ParticipantListUpdated(list) => {
                listener.on_participants(self.participants(&list));
            }
            DownstreamMessage::ParticipantRoleChanged {
                participant_id,
                role,
            } => {
                self.roles.insert(participant_id.to_string(), role);
            }
            DownstreamMessage::RoleRequested {
                participant_id,
                request_id,
                role,
            } => {
                let name = self
                    .names
                    .get(&participant_id.to_string())
                    .cloned()
                    .unwrap_or_default();
                self.requests
                    .insert(request_id.to_string(), (participant_id.clone(), role));
                listener.on_role_request(RoleRequest {
                    participant_id: participant_id.to_string(),
                    request_id: request_id.to_string(),
                    name,
                });
            }
            DownstreamMessage::RoleRequestCancelled { request_id, .. } => {
                self.requests.remove(&request_id.to_string());
                listener.on_role_request_cancelled(request_id.to_string());
            }
            DownstreamMessage::WriteToPtyRequested { id, bytes } => {
                if !self.can_edit(&id.participant_id) {
                    return Ok(vec![UpstreamMessage::RejectWriteToPtyRequest {
                        id,
                        reason: WriteToPtyFailureReason::InsufficientPermissions,
                    }]);
                }
                input(bytes);
            }
            DownstreamMessage::CommandExecutionRequested {
                id,
                participant_id,
                command,
                ..
            } => {
                // Viewers normally type into the running session; a command run from a
                // viewer's input editor is typed in too.
                if !self.can_edit(&participant_id) {
                    return Ok(vec![UpstreamMessage::RejectCommandExecutionRequest {
                        id,
                        participant_id,
                        reason: CommandExecutionFailureReason::InsufficientPermissions,
                    }]);
                }
                let mut bytes = command.into_bytes();
                bytes.push(b'\r');
                input(bytes);
            }
            DownstreamMessage::LinkAccessLevelUpdateResponse(response) => match response {
                session_sharing_protocol::common::LinkAccessLevelUpdateResponse::Ok { role } => {
                    listener.on_link_role(role.map(ShareRole::from_role));
                }
                session_sharing_protocol::common::LinkAccessLevelUpdateResponse::Error => {
                    listener.on_notice("The link's access could not be changed.".to_owned());
                }
            },
            DownstreamMessage::AddGuestsResponse(response) => {
                if let session_sharing_protocol::common::AddGuestsResponse::Error(reason) = response
                {
                    listener.on_notice(
                        match reason {
                            FailedToAddGuestsReason::NotWarpUsers => {
                                "No Ferry account uses that email."
                            }
                            FailedToAddGuestsReason::GuestAlreadyAdded => {
                                "That account is invited already."
                            }
                            FailedToAddGuestsReason::Invalid => "The invitation failed.",
                        }
                        .to_owned(),
                    );
                }
            }
            DownstreamMessage::RemoveGuestResponse(
                session_sharing_protocol::common::RemoveGuestResponse::Error(_),
            ) => {
                listener.on_notice("The account could not be removed.".to_owned());
            }
            DownstreamMessage::SessionTerminated { reason } => {
                return Err(match reason {
                    SessionTerminatedReason::ExceededSizeLimit => {
                        "Sharing stopped: the session's output passed the size limit.".to_owned()
                    }
                    SessionTerminatedReason::InternalServerError { details } => {
                        format!("Sharing stopped: {details}")
                    }
                    SessionTerminatedReason::NoUserQuotaRemaining { .. } => {
                        "Sharing stopped: no quota left.".to_owned()
                    }
                });
            }
            DownstreamMessage::SessionInitialized { .. }
            | DownstreamMessage::FailedToInitializeSession { .. }
            | DownstreamMessage::SessionReconnected { .. }
            | DownstreamMessage::FailedToReconnect { .. }
            | DownstreamMessage::EventsProcessedAck { .. }
            | DownstreamMessage::ParticipantPresenceUpdated(_)
            | DownstreamMessage::ControlActionRequested { .. }
            | DownstreamMessage::InputUpdated(_)
            | DownstreamMessage::InputUpdateRejectedAck { .. }
            | DownstreamMessage::AgentPromptRequested { .. }
            | DownstreamMessage::RemoveGuestResponse(_)
            | DownstreamMessage::UpdatePendingUserRoleResponse(_)
            | DownstreamMessage::TeamAccessLevelUpdateResponse(_)
            | DownstreamMessage::UniversalDeveloperInputContextUpdated(_)
            | DownstreamMessage::ViewerTerminalSizeReported { .. }
            | DownstreamMessage::Pong { .. } => {}
        }
        Ok(Vec::new())
    }

    fn participants(&mut self, list: &ParticipantList) -> Vec<ShareParticipant> {
        let mut participants = Vec::new();
        self.roles.clear();
        for viewer in &list.viewers {
            let id = viewer.info.id.to_string();
            let profile = &viewer.info.profile_data;
            self.roles.insert(id.clone(), viewer.role);
            self.names.insert(id.clone(), profile.display_name.clone());
            participants.push(ShareParticipant {
                participant_id: id,
                user_id: profile.firebase_uid.clone(),
                name: profile.display_name.clone(),
                email: profile.email.clone(),
                role: ShareRole::from_role(viewer.role),
                present: viewer.is_present,
            });
        }
        for guest in &list.guests {
            let profile = &guest.profile_data;
            if participants
                .iter()
                .any(|participant| participant.user_id == profile.firebase_uid)
            {
                continue;
            }
            participants.push(ShareParticipant {
                participant_id: String::new(),
                user_id: profile.firebase_uid.clone(),
                name: profile.display_name.clone(),
                email: profile.email.clone(),
                role: ShareRole::from_role(guest.direct_acl),
                present: false,
            });
        }
        participants
    }
}
