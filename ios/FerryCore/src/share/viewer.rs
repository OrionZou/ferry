//! Watching a session someone shares, and typing into it with edit access.
//!
//! What the sharer's terminal shows is turned into plain terminal output ([`Renderer`]).
//! Typing goes where the desktop's viewers send it: while a command runs, straight into the
//! session as keys; at the prompt, the line is put together here and run as a command once
//! Return is pressed (the sharer's input editor takes whole commands, not keys).
//!
//! When the connection is lost (the app was suspended, the network changed), the viewer joins
//! again and goes on from the last event it got.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt as _, StreamExt as _};
use session_relay::transport::{view, Transport};
use session_sharing_protocol::common::{
    BlockId, BufferId, OrderedTerminalEvent, OrderedTerminalEventType, ParticipantId,
    ParticipantList, Role, RoleRequestResponse, SessionId, UserID, WindowSize, WriteToPtyRequestId,
    WriteToPtySeqNo,
};
use session_sharing_protocol::viewer::{
    DownstreamMessage, FailedToJoinReason, InitPayload, SessionEndedReason, UpstreamMessage,
};
use websocket::{Message, WebsocketMessage as _};

use super::render::{Renderer, ScrollbackBlock};
use super::{backend, identity, retry_delay, AccountLink, ShareAccount, ShareRole};
use crate::runtime;

/// How long to keep trying to join again after the connection was lost.
const REJOIN_FOR: Duration = Duration::from_secs(10 * 60);

/// Keys typed while a command runs are sent after this long, together.
const KEY_BATCH: Duration = Duration::from_millis(30);

/// What happens to a watched session, called on a background thread.
#[uniffi::export(with_foreign)]
pub trait ViewerListener: Send + Sync {
    /// Joined: who shares the session, this account's role, and the sharer's terminal size.
    fn on_joined(&self, sharer: String, role: ShareRole, cols: u16, rows: u16);
    /// Output for the terminal.
    fn on_output(&self, data: Vec<u8>);
    fn on_size(&self, cols: u16, rows: u16);
    fn on_role(&self, role: ShareRole);
    /// Whether a command runs (keys go to it) or the prompt waits for a command.
    fn on_running(&self, running: bool);
    /// The command being put together at the prompt.
    fn on_pending_line(&self, line: String);
    /// The others watching.
    fn on_viewers(&self, names: Vec<String>);
    /// The connection is up, or lost and being restored.
    fn on_link(&self, up: bool);
    fn on_notice(&self, message: String);
    fn on_ended(&self, reason: String);
}

enum Command {
    Input(Vec<u8>),
    RequestEdit,
    Leave,
}

/// A watched session (see [`watch_shared_session`]).
#[derive(uniffi::Object)]
pub struct SharedSessionView {
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
}

#[uniffi::export]
impl SharedSessionView {
    /// Typed or pasted input; with edit access only.
    pub fn send_input(&self, data: Vec<u8>) {
        let _ = self.commands.send(Command::Input(data));
    }

    /// Asks the sharer for edit access.
    pub fn request_edit(&self) {
        let _ = self.commands.send(Command::RequestEdit);
    }

    pub fn leave(&self) {
        let _ = self.commands.send(Command::Leave);
    }
}

/// Joins the shared session `session_id` as the app's account.
#[uniffi::export]
pub fn watch_shared_session(
    account: ShareAccount,
    link: Arc<dyn AccountLink>,
    session_id: String,
    listener: Arc<dyn ViewerListener>,
) -> Arc<SharedSessionView> {
    let (commands, receiver) = tokio::sync::mpsc::unbounded_channel();
    runtime().spawn(async move {
        let reason = run(account, link, session_id, &listener, receiver).await;
        listener.on_ended(reason);
    });
    Arc::new(SharedSessionView { commands })
}

/// Why a connection to the session ended.
enum Stop {
    /// For good, with this explanation.
    Over(String),
    /// The connection was lost; joining again may work.
    Lost,
}

struct Viewer {
    renderer: Renderer,
    role: Role,
    viewer_id: Option<ParticipantId>,
    /// The next terminal event to show, and those that came early.
    next_event: usize,
    early: BTreeMap<usize, OrderedTerminalEventType>,
    running_shown: Option<bool>,
    /// The command being put together at the prompt.
    line: String,
    /// Keys for the running command not sent yet.
    keys: Vec<u8>,
    write_no: WriteToPtySeqNo,
}

async fn run(
    account: ShareAccount,
    link: Arc<dyn AccountLink>,
    session_id: String,
    listener: &Arc<dyn ViewerListener>,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
) -> String {
    let session_id: SessionId = match session_id.parse() {
        Ok(id) => id,
        Err(_) => return "This is not a shared session link.".to_owned(),
    };
    let viewer = Arc::new(Mutex::new(Viewer {
        renderer: Renderer::new(),
        role: Role::Reader,
        viewer_id: None,
        next_event: 0,
        early: BTreeMap::new(),
        running_shown: None,
        line: String::new(),
        keys: Vec::new(),
        write_no: WriteToPtySeqNo::zero(),
    }));
    let mut lost_since: Option<tokio::time::Instant> = None;
    let mut attempt = 0;
    loop {
        let joined_before = viewer.lock().expect("viewer").viewer_id.is_some();
        let connected = view(
            backend(&account, link.clone()),
            identity(&account),
            session_id,
        )
        .await;
        let stop = match connected {
            Ok(transport) => {
                attempt = 0;
                connection(transport, &viewer, listener, &mut commands).await
            }
            Err(error) if !joined_before && attempt >= 2 => {
                return format!("Could not reach the shared session: {error:#}");
            }
            Err(_) => Stop::Lost,
        };
        match stop {
            Stop::Over(reason) => return reason,
            Stop::Lost => {
                listener.on_link(false);
                let since = *lost_since.get_or_insert_with(tokio::time::Instant::now);
                if since.elapsed() > REJOIN_FOR {
                    return "The connection to the shared session was lost.".to_owned();
                }
                attempt += 1;
                // Waits, but leaves at once when asked to.
                let wait = tokio::time::sleep(retry_delay(attempt));
                tokio::pin!(wait);
                loop {
                    tokio::select! {
                        _ = &mut wait => break,
                        command = commands.recv() => match command {
                            Some(Command::Leave) | None => return String::new(),
                            Some(_) => {}
                        },
                    }
                }
            }
        }
        if viewer.lock().expect("viewer").viewer_id.is_some() {
            lost_since = None;
        }
    }
}

/// Uses one connection until it ends.
async fn connection(
    transport: Transport<impl websocket::Sink, impl websocket::Stream>,
    viewer: &Arc<Mutex<Viewer>>,
    listener: &Arc<dyn ViewerListener>,
    commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
) -> Stop {
    let Transport {
        mut sink,
        mut stream,
        driver,
    } = transport;
    let driver = runtime().spawn(driver);
    let send = |message: UpstreamMessage| Message::new(message.to_json().expect("serializable"));
    let init = {
        let viewer = viewer.lock().expect("viewer");
        UpstreamMessage::Initialize(InitPayload {
            viewer_id: viewer.viewer_id.clone(),
            user_id: UserID::default(),
            last_received_event_no: viewer.next_event.checked_sub(1),
            latest_block_id: viewer
                .viewer_id
                .as_ref()
                .and(viewer.renderer.active_block.clone())
                .map(BlockId::from),
            telemetry_context: None,
            feature_support: Default::default(),
        })
    };
    if sink.send(send(init)).await.is_err() {
        driver.abort();
        return Stop::Lost;
    }

    let mut ticker = tokio::time::interval(KEY_BATCH);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let stop = loop {
        let outgoing = tokio::select! {
            message = stream.next() => match message {
                Some(Ok(message)) => {
                    let Some(message) = message
                        .text()
                        .and_then(|text| DownstreamMessage::from_json(text).ok())
                    else {
                        continue;
                    };
                    match viewer.lock().expect("viewer").on_message(message, listener) {
                        Ok(()) => Vec::new(),
                        Err(stop) => break stop,
                    }
                }
                Some(Err(_)) => continue,
                None => break Stop::Lost,
            },
            command = commands.recv() => match command {
                Some(Command::Input(bytes)) => viewer.lock().expect("viewer").input(&bytes, listener),
                Some(Command::RequestEdit) => vec![UpstreamMessage::RequestRole(Role::Executor)],
                Some(Command::Leave) | None => break Stop::Over(String::new()),
            },
            _ = ticker.tick() => viewer.lock().expect("viewer").flush_keys().into_iter().collect(),
        };
        let mut failed = false;
        for message in outgoing {
            if sink.send(send(message)).await.is_err() {
                failed = true;
                break;
            }
        }
        if failed {
            break Stop::Lost;
        }
    };
    driver.abort();
    stop
}

impl Viewer {
    fn on_message(
        &mut self,
        message: DownstreamMessage,
        listener: &Arc<dyn ViewerListener>,
    ) -> Result<(), Stop> {
        match message {
            DownstreamMessage::JoinedSuccessfully {
                scrollback,
                latest_event_no: _,
                window_size,
                participant_list,
                viewer_id,
                init_block_id,
                ..
            } => {
                self.role = role_of(&participant_list, &viewer_id).unwrap_or(Role::Reader);
                self.viewer_id = Some(viewer_id);
                let blocks: Vec<ScrollbackBlock> = scrollback
                    .blocks
                    .iter()
                    .filter_map(|block| serde_json::from_slice(&block.raw).ok())
                    .collect();
                let text = self
                    .renderer
                    .scrollback(&blocks, &init_block_id.to_string());
                let (cols, rows) = size(window_size);
                listener.on_joined(
                    participant_list
                        .sharer
                        .info
                        .profile_data
                        .display_name
                        .clone(),
                    ShareRole::from_role(self.role),
                    cols,
                    rows,
                );
                listener.on_link(true);
                if !text.is_empty() {
                    listener.on_output(text);
                }
                self.show_viewers(&participant_list, listener);
                self.show_running(listener);
            }
            DownstreamMessage::RejoinedSuccessfully { participant_list } => {
                if let Some(id) = &self.viewer_id {
                    if let Some(role) = role_of(&participant_list, id) {
                        self.set_role(role, listener);
                    }
                }
                listener.on_link(true);
                self.show_viewers(&participant_list, listener);
            }
            DownstreamMessage::FailedToJoin { reason } => {
                return Err(Stop::Over(
                    match reason {
                        FailedToJoinReason::SessionNotFound => {
                            "This shared session does not exist."
                        }
                        FailedToJoinReason::SessionNotAccessible => {
                            "This session is not shared with your account."
                        }
                        FailedToJoinReason::MaxNumberOfParticipantsReached => {
                            "This session has as many viewers as it can take."
                        }
                        FailedToJoinReason::Invalid
                        | FailedToJoinReason::WrongPassword
                        | FailedToJoinReason::InternalServerError => {
                            "Could not join the shared session."
                        }
                    }
                    .to_owned(),
                ));
            }
            DownstreamMessage::SessionEnded { reason } => {
                return Err(Stop::Over(
                    match reason {
                        SessionEndedReason::EndedBySharer => "The sharer stopped sharing.",
                        SessionEndedReason::InactivityLimitReached => {
                            "The shared session ended after a long time without activity."
                        }
                        SessionEndedReason::ExceededSizeLimit => {
                            "The shared session passed its size limit."
                        }
                        SessionEndedReason::InternalServerError => "The shared session ended.",
                    }
                    .to_owned(),
                ));
            }
            DownstreamMessage::ViewerRemoved { .. } => {
                return Err(Stop::Over(
                    "You no longer have access to this session.".to_owned(),
                ));
            }
            DownstreamMessage::OrderedTerminalEvent(event) => self.on_event(event, listener),
            DownstreamMessage::ParticipantListUpdated(list) => {
                if let Some(id) = &self.viewer_id {
                    if let Some(role) = role_of(&list, id) {
                        self.set_role(role, listener);
                    }
                }
                self.show_viewers(&list, listener);
            }
            DownstreamMessage::ParticipantRoleChanged {
                participant_id,
                role,
                ..
            } => {
                if self.viewer_id.as_ref() == Some(&participant_id) {
                    self.set_role(role, listener);
                }
            }
            DownstreamMessage::RoleRequestResponse(response) => match response {
                RoleRequestResponse::Approved { new_role } => self.set_role(new_role, listener),
                RoleRequestResponse::Rejected { .. } => {
                    listener.on_notice("The sharer declined edit access.".to_owned());
                }
            },
            DownstreamMessage::CommandExecutionRequestFailed { .. } => {
                listener.on_notice("The command was not run.".to_owned());
            }
            DownstreamMessage::WriteToPtyRequestFailed { .. } => {
                listener.on_notice("What you typed did not reach the session.".to_owned());
            }
            DownstreamMessage::ActivePromptUpdated(_)
            | DownstreamMessage::UniversalDeveloperInputContextUpdated(_)
            | DownstreamMessage::ParticipantPresenceUpdated(_)
            | DownstreamMessage::RoleRequestInFlight(_)
            | DownstreamMessage::InputUpdated(_)
            | DownstreamMessage::InputUpdateRejected { .. }
            | DownstreamMessage::CommandExecutionRequestInFlight(_)
            | DownstreamMessage::AgentPromptRequestInFlight(_)
            | DownstreamMessage::AgentPromptRequestFailed { .. }
            | DownstreamMessage::ControlActionRequestFailed { .. }
            | DownstreamMessage::LinkAccessLevelUpdated { .. }
            | DownstreamMessage::TeamAccessLevelUpdated { .. }
            | DownstreamMessage::LinkAccessLevelUpdateResponse(_)
            | DownstreamMessage::AddGuestsResponse(_)
            | DownstreamMessage::RemoveGuestResponse(_)
            | DownstreamMessage::UpdatePendingUserRoleResponse(_)
            | DownstreamMessage::TeamAccessLevelUpdateResponse(_)
            | DownstreamMessage::Pong { .. } => {}
        }
        Ok(())
    }

    fn on_event(&mut self, event: OrderedTerminalEvent, listener: &Arc<dyn ViewerListener>) {
        if event.event_no < self.next_event {
            return;
        }
        self.early.insert(event.event_no, event.event_type);
        let mut output = Vec::new();
        while let Some(event) = self.early.remove(&self.next_event) {
            self.next_event += 1;
            match event {
                OrderedTerminalEventType::PtyBytesRead { bytes } => {
                    if let Ok(bytes) = lz4_flex::block::decompress_size_prepended(&bytes) {
                        output.extend(self.renderer.feed(&bytes));
                    }
                }
                OrderedTerminalEventType::CommandExecutionStarted { .. } => {
                    self.renderer.command_started();
                }
                OrderedTerminalEventType::CommandExecutionFinished { next_block_id } => {
                    self.renderer.running = false;
                    self.renderer.active_block = Some(next_block_id.to_string());
                }
                OrderedTerminalEventType::Resize { window_size } => {
                    if !output.is_empty() {
                        listener.on_output(std::mem::take(&mut output));
                    }
                    let (cols, rows) = size(window_size);
                    listener.on_size(cols, rows);
                }
                OrderedTerminalEventType::AgentResponseEvent { .. }
                | OrderedTerminalEventType::AgentConversationReplayStarted
                | OrderedTerminalEventType::AgentConversationReplayEnded
                | OrderedTerminalEventType::CloudModeSetupPhaseEnded => {}
            }
        }
        if !output.is_empty() {
            listener.on_output(output);
        }
        self.show_running(listener);
    }

    fn set_role(&mut self, role: Role, listener: &Arc<dyn ViewerListener>) {
        if ShareRole::from_role(role) != ShareRole::from_role(self.role) {
            listener.on_role(ShareRole::from_role(role));
        }
        self.role = role;
    }

    fn show_running(&mut self, listener: &Arc<dyn ViewerListener>) {
        let running = self.renderer.running;
        if self.running_shown != Some(running) {
            self.running_shown = Some(running);
            listener.on_running(running);
        }
    }

    fn show_viewers(&self, list: &ParticipantList, listener: &Arc<dyn ViewerListener>) {
        listener.on_viewers(
            list.present_viewers
                .iter()
                .filter(|viewer| Some(&viewer.info.id) != self.viewer_id.as_ref())
                .map(|viewer| viewer.info.profile_data.display_name.clone())
                .collect(),
        );
    }

    /// Typed input: keys for a running command, a line at the prompt.
    fn input(&mut self, bytes: &[u8], listener: &Arc<dyn ViewerListener>) -> Vec<UpstreamMessage> {
        if !self.role.can_execute() {
            listener.on_notice("You can only watch. Ask for edit access to type.".to_owned());
            return Vec::new();
        }
        if self.renderer.running {
            self.keys.extend_from_slice(bytes);
            return Vec::new();
        }
        let (line, submitted) = edit_line(std::mem::take(&mut self.line), bytes);
        self.line = line;
        let mut messages = Vec::new();
        for command in submitted {
            if command.trim().is_empty() {
                continue;
            }
            let Some(block) = self.renderer.active_block.clone() else {
                continue;
            };
            messages.push(UpstreamMessage::ExecuteCommand {
                buffer_id: BufferId::from(block),
                command,
            });
        }
        listener.on_pending_line(self.line.clone());
        messages
    }

    fn flush_keys(&mut self) -> Option<UpstreamMessage> {
        if self.keys.is_empty() {
            return None;
        }
        let viewer_id = self.viewer_id.clone()?;
        let request_id = WriteToPtyRequestId {
            participant_id: viewer_id,
            op_no: self.write_no,
        };
        self.write_no.advance();
        Some(UpstreamMessage::WriteToPty {
            request_id,
            bytes: std::mem::take(&mut self.keys),
        })
    }
}

/// Applies typed bytes to a command line being put together: printable text is added,
/// Backspace removes a character, Ctrl-U and Ctrl-C clear the line, escape sequences (arrow
/// keys, bracketed paste markers) are ignored, Return submits. Returns the line and the
/// commands submitted.
pub(crate) fn edit_line(mut line: String, bytes: &[u8]) -> (String, Vec<String>) {
    let text = String::from_utf8_lossy(bytes);
    let mut submitted = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\r' | '\n' => submitted.push(std::mem::take(&mut line)),
            '\u{7f}' | '\u{8}' => {
                line.pop();
            }
            '\u{15}' | '\u{3}' => line.clear(),
            '\u{1b}' => {
                // CSI: ESC [ parameters final; SS3: ESC O x; else one character.
                match chars.next() {
                    Some('[') => {
                        for c in chars.by_ref() {
                            if ('@'..='~').contains(&c) {
                                break;
                            }
                        }
                    }
                    Some('O') => {
                        chars.next();
                    }
                    Some(_) | None => {}
                }
            }
            '\t' => line.push(' '),
            c if c.is_control() => {}
            c => line.push(c),
        }
    }
    (line, submitted)
}

fn role_of(list: &ParticipantList, id: &ParticipantId) -> Option<Role> {
    list.viewers
        .iter()
        .find(|viewer| &viewer.info.id == id)
        .map(|viewer| viewer.role)
        .or_else(|| {
            list.present_viewers
                .iter()
                .find(|viewer| &viewer.info.id == id)
                .map(|viewer| viewer.max_acl)
        })
}

fn size(window_size: WindowSize) -> (u16, u16) {
    (
        u16::try_from(window_size.num_cols)
            .unwrap_or(u16::MAX)
            .max(1),
        u16::try_from(window_size.num_rows)
            .unwrap_or(u16::MAX)
            .max(1),
    )
}

#[cfg(test)]
#[path = "viewer_tests.rs"]
mod tests;
