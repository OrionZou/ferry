//! The authority of a shared session, which runs inside the sharer's app.
//!
//! Warp's session sharing has a server in the middle that every participant talks to. This
//! build has no such server: the sharer's app keeps the session's state itself and answers
//! viewers directly. [`Host`] is that state. It speaks the server's side of the
//! session-sharing protocol to the sharer and to each viewer, so the rest of the app is
//! unaware of the difference.
//!
//! The host does no I/O. It is fed messages and returns [`Output`]s for the transport to
//! deliver.

use std::collections::HashMap;

use session_sharing_protocol::common::{
    AbsentViewer, ActivePrompt, ActivePromptUpdate, AddGuestsResponse, AgentPromptFailureReason,
    BlockId, CommandExecutionFailureReason, CommandExecutionRequestId, ControlActionFailureReason,
    FailedToAddGuestsReason, FailedToRemoveGuestReason, FailedToUpdatePendingUserRoleReason,
    FailedToUpdateTeamAccessLevelReason, Guest, InputReplicaId, InputUpdateFailureReason,
    LinkAccessLevelUpdateResponse, OrderedTerminalEvent, OrderedTerminalEventType, ParticipantId,
    ParticipantInfo, ParticipantList, ParticipantPresenceUpdate, PresenceUpdate, PresentViewer,
    ProfileData, RemoveGuestResponse, Role, RoleRequestId, RoleRequestRejectedReason,
    RoleRequestResponse, Scrollback, SessionId, SessionSecret, Sharer,
    TeamAccessLevelUpdateResponse, UpdatePendingUserRoleResponse, Viewer, WindowSize,
    WriteToPtyFailureReason, WriteToPtyRequestId,
};
use session_sharing_protocol::sharer::{
    self, ReconnectToken, ReconnectionFailedReason, RoleUpdateReason, SessionEndedReason,
};
use session_sharing_protocol::viewer::{self, FailedToJoinReason, RoleUpdatedReason};
use uuid::Uuid;

use crate::session_files::{self, HandedFile, Handover, Outcome};
use crate::wire::ViewerFrame;

/// Terminal events are resent in batches of roughly this many bytes of terminal output.
const RESEND_BATCH_BYTES: u64 = 256 * 1024;

/// How an account appears to the other participants.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub display_name: String,
    pub photo_url: Option<String>,
    pub email: Option<String>,
    /// Whether this is a visitor who watches without an account (a Supabase anonymous user).
    /// Visitors may only ever read: the database keeps their role at reader, and so does the
    /// host.
    pub is_anonymous: bool,
}

/// Something the transport has to do on the host's behalf.
pub enum Output {
    /// Deliver to the sharer's own app.
    ToSharer(Box<sharer::DownstreamMessage>),
    /// Broadcast to every viewer.
    ToViewers(Box<viewer::DownstreamMessage>),
    /// Broadcast new terminal events to every viewer.
    Events(Vec<OrderedTerminalEvent>),
    /// Deliver to one viewer connection.
    ToViewer {
        user_id: String,
        conn: String,
        payload: LinePayload,
    },
    /// Pass files a viewer who may type into the session handed over on to the sharer's app.
    FilesHanded(Handover),
    /// Change something in the session's database records.
    Backend(BackendRequest),
    /// The account no longer has access: stop using its private line. Should it be given
    /// access again, its access has to be confirmed anew before a line is opened.
    CloseLine { user_id: String },
    /// The session is over. Nothing further will be produced.
    SessionEnded,
}

/// What is sent to a single viewer.
pub enum LinePayload {
    Message(Box<viewer::DownstreamMessage>),
    Events(Vec<OrderedTerminalEvent>),
    /// What became of the files the viewer handed over.
    Files(Outcome),
}

/// A change to the session's database records. The host learns the outcome of the first
/// three through [`Host::on_backend_result`]; the others are best effort.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendRequest {
    SetLinkRole(Option<Role>),
    AddGuests { emails: Vec<String>, role: Role },
    RemoveGuest { user_id: String },
    SetUserRole { user_id: String, role: Role },
    EndSession,
}

/// The outcome of a [`BackendRequest`].
pub enum BackendResult {
    LinkRoleSet {
        role: Option<Role>,
        succeeded: bool,
    },
    GuestsAdded {
        role: Role,
        /// The accounts that were given access, or why none were.
        outcome: Result<Vec<(String, Profile)>, FailedToAddGuestsReason>,
    },
    GuestRemoved {
        user_id: String,
        succeeded: bool,
    },
}

/// Whether a role change still has to be stored in the database.
#[derive(Clone, Copy)]
enum RecordRole {
    Yes,
    /// The database already holds the new role.
    No,
}

/// An account that may take part in the session.
struct KnownUser {
    profile: Profile,
    role: Role,
    /// Whether the sharer invited this account by email, as opposed to it having joined
    /// through the link.
    is_guest: bool,
}

/// One window through which a viewer watches the session.
struct ViewerConn {
    conn: String,
    user_id: String,
    info: ParticipantInfo,
    is_present: bool,
    role_request: Option<RoleRequestId>,
}

pub struct Host {
    session_id: SessionId,
    sharer_user_id: String,
    sharer: ParticipantInfo,
    scrollback: Scrollback,
    active_prompt: ActivePrompt,
    window_size: WindowSize,
    init_block_id: BlockId,
    /// The terminal events viewers can replay, numbered from zero without gaps.
    events: Vec<OrderedTerminalEvent>,
    /// The event number the sharer is expected to send next.
    next_sharer_event_no: usize,
    /// Numbers of the sharer's events that are not passed on to viewers, in ascending order.
    withheld_event_nos: Vec<usize>,
    users: HashMap<String, KnownUser>,
    viewers: Vec<ViewerConn>,
    has_ended: bool,
}

impl Host {
    /// Starts hosting the session `session_id`, which belongs to the account
    /// `sharer_user_id`, from the state the sharer's app supplied.
    pub fn new(
        session_id: SessionId,
        sharer_user_id: String,
        sharer_profile: Profile,
        init: sharer::InitPayload,
    ) -> (Self, Vec<Output>) {
        let sharer_id = ParticipantId::new();
        let host = Self {
            session_id,
            sharer: ParticipantInfo {
                id: sharer_id.clone(),
                profile_data: profile_data(&sharer_user_id, &sharer_profile, init.input_replica_id),
                selection: init.selection,
            },
            sharer_user_id: sharer_user_id.clone(),
            scrollback: init.scrollback,
            active_prompt: init.active_prompt,
            window_size: init.window_size,
            init_block_id: init.init_block_id,
            events: Vec::new(),
            next_sharer_event_no: 0,
            withheld_event_nos: Vec::new(),
            users: HashMap::new(),
            viewers: Vec::new(),
            has_ended: false,
        };
        let initialized = sharer::DownstreamMessage::SessionInitialized {
            session_id,
            session_secret: SessionSecret::new(),
            reconnect_token: ReconnectToken::new(),
            sharer_id,
            sharer_firebase_uid: sharer_user_id,
        };
        (host, vec![Output::ToSharer(Box::new(initialized))])
    }

    pub fn session_id(&self) -> SessionId {
        self.session_id
    }

    /// The number of the latest terminal event viewers can replay.
    pub fn latest_event_no(&self) -> Option<usize> {
        self.events.len().checked_sub(1)
    }

    pub fn has_ended(&self) -> bool {
        self.has_ended
    }

    /// Whether `user_id` has been registered with [`Host::register_user`].
    pub fn knows_user(&self, user_id: &str) -> bool {
        self.users.contains_key(user_id)
    }

    /// Records that the account `user_id` has access to the session with `role`. The
    /// transport calls this once it has confirmed the account's access in the database.
    pub fn register_user(&mut self, user_id: String, profile: Profile, role: Role) {
        let role = if profile.is_anonymous {
            Role::Reader
        } else {
            role
        };
        match self.users.get_mut(&user_id) {
            Some(user) => {
                user.profile = profile;
            }
            None => {
                self.users.insert(
                    user_id,
                    KnownUser {
                        profile,
                        role,
                        is_guest: false,
                    },
                );
            }
        }
    }

    /// Handles a message from the sharer's own app.
    pub fn on_sharer_message(&mut self, message: sharer::UpstreamMessage) -> Vec<Output> {
        use sharer::UpstreamMessage as Up;

        if self.has_ended {
            return Vec::new();
        }
        let mut out = Vec::new();
        match message {
            // The session is initialized when the host is created.
            Up::Initialize(_) => {}
            Up::Ping { data } => out.push(to_sharer(sharer::DownstreamMessage::Pong { data })),
            Up::EndSession { reason } => {
                let reason = match reason {
                    SessionEndedReason::EndedBySharer => viewer::SessionEndedReason::EndedBySharer,
                    SessionEndedReason::InactivityLimitReached => {
                        viewer::SessionEndedReason::InactivityLimitReached
                    }
                    SessionEndedReason::ExceededSizeLimit => {
                        viewer::SessionEndedReason::ExceededSizeLimit
                    }
                };
                out.extend(self.end(reason));
            }
            // Nothing is retained once the sharer stops sharing.
            Up::ExtendSessionRetention { .. } => {}
            Up::UpdateActivePrompt(update) => {
                self.active_prompt = update.active_prompt.clone();
                out.push(to_viewers(viewer::DownstreamMessage::ActivePromptUpdated(
                    ActivePromptUpdate {
                        active_prompt: update.active_prompt,
                        last_event_no: self.viewer_event_no(update.last_event_no),
                    },
                )));
            }
            // Agent state is not shared.
            Up::UpdateUniversalDeveloperInputContext(_) => {}
            Up::OrderedTerminalEvent(event) => out.extend(self.on_terminal_event(event)),
            // The sharer's app never loses its connection to the host, so there is nothing
            // to reconnect to.
            Up::Reconnect(_) => out.push(to_sharer(sharer::DownstreamMessage::FailedToReconnect {
                reason: ReconnectionFailedReason::SessionNotFound,
            })),
            Up::UpdateSelection(update) => {
                self.sharer.selection = update.selection.clone();
                out.push(to_viewers(
                    viewer::DownstreamMessage::ParticipantPresenceUpdated(
                        ParticipantPresenceUpdate {
                            participant_id: self.sharer.id.clone(),
                            update: PresenceUpdate::Selection(update.selection),
                        },
                    ),
                ));
            }
            Up::UpdateRole {
                participant_id,
                role,
            } => {
                if let Some(user_id) = self.user_of_participant(&participant_id) {
                    out.extend(self.set_user_role(
                        &user_id,
                        role,
                        RoleUpdatedReason::UpdatedBySharer,
                        RecordRole::Yes,
                    ));
                }
            }
            Up::UpdateUserRole { user_uid, role } => {
                out.extend(self.set_user_role(
                    &user_uid,
                    role,
                    RoleUpdatedReason::UpdatedBySharer,
                    RecordRole::Yes,
                ));
            }
            // Only existing accounts can be invited, so there are no pending users.
            Up::UpdatePendingUserRole { .. } => out.push(to_sharer(
                sharer::DownstreamMessage::UpdatePendingUserRoleResponse(
                    UpdatePendingUserRoleResponse::Error(
                        FailedToUpdatePendingUserRoleReason::Invalid,
                    ),
                ),
            )),
            Up::RespondToRoleRequest {
                participant_id,
                request_id,
                response,
            } => {
                let Some(viewer) = self
                    .viewers
                    .iter_mut()
                    .find(|viewer| viewer.info.id == participant_id)
                else {
                    return out;
                };
                if viewer.role_request.as_ref() != Some(&request_id) {
                    return out;
                }
                viewer.role_request = None;
                let (user_id, conn) = (viewer.user_id.clone(), viewer.conn.clone());
                let new_role = match &response {
                    RoleRequestResponse::Approved { new_role } => Some(*new_role),
                    RoleRequestResponse::Rejected { .. } => None,
                };
                out.push(to_viewer(
                    &user_id,
                    &conn,
                    viewer::DownstreamMessage::RoleRequestResponse(response),
                ));
                if let Some(role) = new_role {
                    out.extend(self.set_user_role(
                        &user_id,
                        role,
                        RoleUpdatedReason::UpdatedBySharer,
                        RecordRole::Yes,
                    ));
                }
            }
            Up::UpdateAllRolesToReader { reason } => {
                let reason = match reason {
                    RoleUpdateReason::UpdatedBySharer => RoleUpdatedReason::UpdatedBySharer,
                    RoleUpdateReason::InactivityLimitReached => {
                        RoleUpdatedReason::InactivityLimitReached
                    }
                };
                let mut user_ids: Vec<String> = self
                    .users
                    .iter()
                    .filter(|(_, user)| user.role != Role::Reader)
                    .map(|(user_id, _)| user_id.clone())
                    .collect();
                user_ids.sort();
                for user_id in user_ids {
                    out.extend(self.set_user_role(&user_id, Role::Reader, reason, RecordRole::Yes));
                }
            }
            Up::UpdateInput(update) => {
                // Every participant, the author included, receives the update; the author
                // treats it as the acknowledgement.
                out.push(to_sharer(sharer::DownstreamMessage::InputUpdated(
                    update.clone(),
                )));
                out.push(to_viewers(viewer::DownstreamMessage::InputUpdated(update)));
            }
            Up::RejectInputUpdate { id, reason } => {
                out.push(to_viewers(viewer::DownstreamMessage::InputUpdateRejected {
                    id: id.clone(),
                    reason,
                }));
                out.push(to_sharer(
                    sharer::DownstreamMessage::InputUpdateRejectedAck { id },
                ));
            }
            Up::RejectCommandExecutionRequest {
                id,
                participant_id,
                reason,
            } => {
                if let Some((user_id, conn)) = self.address_of_participant(&participant_id) {
                    out.push(to_viewer(
                        &user_id,
                        &conn,
                        viewer::DownstreamMessage::CommandExecutionRequestFailed { id, reason },
                    ));
                }
            }
            Up::RejectWriteToPtyRequest { id, reason } => {
                if let Some((user_id, conn)) = self.address_of_participant(&id.participant_id) {
                    out.push(to_viewer(
                        &user_id,
                        &conn,
                        viewer::DownstreamMessage::WriteToPtyRequestFailed { reason },
                    ));
                }
            }
            // Viewers cannot make these requests, so there is nothing to reject.
            Up::RejectAgentPromptRequest { .. } | Up::RejectControlActionRequest { .. } => {}
            Up::UpdateLinkAccessLevel { role } => {
                out.push(Output::Backend(BackendRequest::SetLinkRole(role)));
            }
            // This build has no teams.
            Up::UpdateTeamAccessLevel { .. } => out.push(to_sharer(
                sharer::DownstreamMessage::TeamAccessLevelUpdateResponse(
                    TeamAccessLevelUpdateResponse::Error(
                        FailedToUpdateTeamAccessLevelReason::Invalid,
                    ),
                ),
            )),
            Up::AddGuests { emails, role } => {
                out.push(Output::Backend(BackendRequest::AddGuests { emails, role }));
            }
            Up::RemoveGuest { user_uid } => {
                out.push(Output::Backend(BackendRequest::RemoveGuest {
                    user_id: user_uid,
                }));
            }
            Up::RemovePendingGuest { .. } => {
                out.push(to_sharer(sharer::DownstreamMessage::RemoveGuestResponse(
                    RemoveGuestResponse::Error(FailedToRemoveGuestReason::Invalid),
                )))
            }
        }
        out
    }

    /// Handles a frame that arrived on the private line of the account `user_id`, from its
    /// connection `conn`.
    pub fn on_viewer_frame(
        &mut self,
        user_id: &str,
        conn: &str,
        frame: ViewerFrame,
    ) -> Vec<Output> {
        if self.has_ended {
            return Vec::new();
        }
        match frame {
            ViewerFrame::Message(message) => self.on_viewer_message(user_id, conn, *message),
            ViewerFrame::Resend { from } => {
                if self.viewer_index(user_id, conn).is_none() {
                    return Vec::new();
                }
                self.replay_events(user_id, conn, from)
            }
            ViewerFrame::Leave => self.on_viewer_disconnected(conn),
            ViewerFrame::Files { files } => self.on_files_handed(user_id, conn, files),
        }
    }

    /// Passes files the viewer put into the session's folder on to the sharer's app, when the
    /// viewer may type into the session; the files go in its stead.
    fn on_files_handed(
        &mut self,
        user_id: &str,
        conn: &str,
        files: Vec<HandedFile>,
    ) -> Vec<Output> {
        let Some(index) = self.viewer_index(user_id, conn) else {
            // Not joined: the viewer has to initialize first.
            return Vec::new();
        };
        let refuse = |error: &str| {
            vec![Output::ToViewer {
                user_id: user_id.to_owned(),
                conn: conn.to_owned(),
                payload: LinePayload::Files(Outcome::Failed {
                    error: error.to_owned(),
                }),
            }]
        };
        let can_execute = self
            .users
            .get(user_id)
            .is_some_and(|user| user.role.can_execute());
        if !can_execute {
            return refuse("Only participants who can edit the session can hand files to it.");
        }
        if let Err(error) = session_files::check_files(&files) {
            return refuse(&format!("{error:#}"));
        }
        vec![Output::FilesHanded(Handover {
            session_id: self.session_id.to_string(),
            user_id: user_id.to_owned(),
            conn: conn.to_owned(),
            participant_id: self.viewers[index].info.id.clone(),
            files,
        })]
    }

    /// Answers the viewer that handed files over.
    pub fn on_files_reply(&mut self, reply: session_files::Reply) -> Vec<Output> {
        if self.has_ended || self.viewer_index(&reply.user_id, &reply.conn).is_none() {
            return Vec::new();
        }
        vec![Output::ToViewer {
            user_id: reply.user_id,
            conn: reply.conn,
            payload: LinePayload::Files(reply.outcome),
        }]
    }

    /// Records that the connection `conn` is gone.
    pub fn on_viewer_disconnected(&mut self, conn: &str) -> Vec<Output> {
        if self.has_ended {
            return Vec::new();
        }
        let Some(viewer) = self
            .viewers
            .iter_mut()
            .find(|viewer| viewer.conn == conn && viewer.is_present)
        else {
            return Vec::new();
        };
        viewer.is_present = false;
        let mut out = Vec::new();
        if let Some(request_id) = viewer.role_request.take() {
            out.push(to_sharer(sharer::DownstreamMessage::RoleRequestCancelled {
                participant_id: viewer.info.id.clone(),
                request_id,
            }));
        }
        out.extend(self.participants_changed());
        out
    }

    /// Applies the outcome of a [`BackendRequest`].
    pub fn on_backend_result(&mut self, result: BackendResult) -> Vec<Output> {
        if self.has_ended {
            return Vec::new();
        }
        let mut out = Vec::new();
        match result {
            BackendResult::LinkRoleSet { role, succeeded } => {
                let response = if succeeded {
                    LinkAccessLevelUpdateResponse::Ok { role }
                } else {
                    LinkAccessLevelUpdateResponse::Error
                };
                if succeeded {
                    out.push(to_viewers(
                        viewer::DownstreamMessage::LinkAccessLevelUpdateResponse(response.clone()),
                    ));
                }
                out.push(to_sharer(
                    sharer::DownstreamMessage::LinkAccessLevelUpdateResponse(response),
                ));
                if succeeded {
                    out.extend(self.apply_link_role(role));
                }
            }
            BackendResult::GuestsAdded { role, outcome } => match outcome {
                Ok(accounts) => {
                    let mut changed_roles = Vec::new();
                    for (user_id, profile) in accounts {
                        if user_id == self.sharer_user_id {
                            continue;
                        }
                        match self.users.get_mut(&user_id) {
                            Some(user) => {
                                user.is_guest = true;
                                user.profile = profile;
                                if user.role != role {
                                    changed_roles.push(user_id);
                                }
                            }
                            None => {
                                self.users.insert(
                                    user_id,
                                    KnownUser {
                                        profile,
                                        role,
                                        is_guest: true,
                                    },
                                );
                            }
                        }
                    }
                    out.push(to_sharer(sharer::DownstreamMessage::AddGuestsResponse(
                        AddGuestsResponse::Success,
                    )));
                    for user_id in changed_roles {
                        // The invitation already stored the role.
                        out.extend(self.set_user_role(
                            &user_id,
                            role,
                            RoleUpdatedReason::UpdatedBySharer,
                            RecordRole::No,
                        ));
                    }
                    out.extend(self.participants_changed());
                }
                Err(reason) => out.push(to_sharer(sharer::DownstreamMessage::AddGuestsResponse(
                    AddGuestsResponse::Error(reason),
                ))),
            },
            BackendResult::GuestRemoved { user_id, succeeded } => {
                if !succeeded {
                    out.push(to_sharer(sharer::DownstreamMessage::RemoveGuestResponse(
                        RemoveGuestResponse::Error(FailedToRemoveGuestReason::Invalid),
                    )));
                    return out;
                }
                out.extend(self.remove_user(&user_id));
                out.push(to_sharer(sharer::DownstreamMessage::RemoveGuestResponse(
                    RemoveGuestResponse::Success,
                )));
                out.extend(self.participants_changed());
            }
        }
        out
    }

    /// Ends the session because the sharer's app went away without saying so.
    pub fn abort(&mut self) -> Vec<Output> {
        if self.has_ended {
            return Vec::new();
        }
        self.end(viewer::SessionEndedReason::EndedBySharer)
    }

    fn end(&mut self, reason: viewer::SessionEndedReason) -> Vec<Output> {
        self.has_ended = true;
        vec![
            to_viewers(viewer::DownstreamMessage::SessionEnded { reason }),
            Output::Backend(BackendRequest::EndSession),
            Output::SessionEnded,
        ]
    }

    fn on_terminal_event(&mut self, event: OrderedTerminalEvent) -> Vec<Output> {
        let sharer_event_no = event.event_no;
        let ack = to_sharer(sharer::DownstreamMessage::EventsProcessedAck {
            latest_processed_event_no: sharer_event_no,
        });
        // The sharer sends events again when it is unsure they arrived.
        if sharer_event_no < self.next_sharer_event_no {
            return vec![ack];
        }
        self.next_sharer_event_no = sharer_event_no + 1;

        let is_shared = match &event.event_type {
            OrderedTerminalEventType::PtyBytesRead { .. }
            | OrderedTerminalEventType::CommandExecutionStarted { .. }
            | OrderedTerminalEventType::CommandExecutionFinished { .. }
            | OrderedTerminalEventType::Resize { .. } => true,
            // Viewers replay the terminal, not agent conversations.
            OrderedTerminalEventType::AgentResponseEvent { .. }
            | OrderedTerminalEventType::AgentConversationReplayStarted
            | OrderedTerminalEventType::AgentConversationReplayEnded
            | OrderedTerminalEventType::CloudModeSetupPhaseEnded => false,
        };
        if !is_shared {
            self.withheld_event_nos.push(sharer_event_no);
            return vec![ack];
        }

        let event = OrderedTerminalEvent {
            event_no: self.events.len(),
            event_type: event.event_type,
        };
        self.events.push(event.clone());
        vec![Output::Events(vec![event]), ack]
    }

    /// Translates one of the sharer's event numbers into the numbering viewers see, which
    /// skips the events that are withheld from them.
    fn viewer_event_no(&self, sharer_event_no: usize) -> usize {
        let withheld = self
            .withheld_event_nos
            .partition_point(|event_no| *event_no <= sharer_event_no);
        sharer_event_no.saturating_sub(withheld)
    }

    fn on_viewer_message(
        &mut self,
        user_id: &str,
        conn: &str,
        message: viewer::UpstreamMessage,
    ) -> Vec<Output> {
        use viewer::UpstreamMessage as Up;

        let message = match message {
            Up::Initialize(init) => return self.on_viewer_initialize(user_id, conn, init),
            other => other,
        };
        let Some(index) = self.viewer_index(user_id, conn) else {
            // Not joined: the viewer has to initialize first.
            return Vec::new();
        };
        let participant_id = self.viewers[index].info.id.clone();
        let can_execute = self
            .users
            .get(user_id)
            .is_some_and(|user| user.role.can_execute());
        let reply = |message| to_viewer(user_id, conn, message);

        let mut out = Vec::new();
        match message {
            // Handled above.
            Up::Initialize(_) => {}
            Up::Ping { data } => out.push(reply(viewer::DownstreamMessage::Pong { data })),
            Up::UpdateSelection(update) => {
                self.viewers[index].info.selection = update.selection.clone();
                let update = ParticipantPresenceUpdate {
                    participant_id,
                    update: PresenceUpdate::Selection(update.selection),
                };
                out.push(to_sharer(
                    sharer::DownstreamMessage::ParticipantPresenceUpdated(update.clone()),
                ));
                out.push(to_viewers(
                    viewer::DownstreamMessage::ParticipantPresenceUpdated(update),
                ));
            }
            Up::RequestRole(_) if self.is_anonymous(user_id) => {
                // Visitors may only watch; there is nothing to ask the sharer.
                out.push(reply(viewer::DownstreamMessage::RoleRequestResponse(
                    RoleRequestResponse::Rejected {
                        reason: RoleRequestRejectedReason::RejectedBySharer,
                    },
                )));
            }
            Up::RequestRole(role) => {
                let request_id = RoleRequestId::new();
                self.viewers[index].role_request = Some(request_id.clone());
                out.push(reply(viewer::DownstreamMessage::RoleRequestInFlight(
                    request_id.clone(),
                )));
                out.push(to_sharer(sharer::DownstreamMessage::RoleRequested {
                    participant_id,
                    request_id,
                    role,
                }));
            }
            Up::CancelRoleRequest(request_id) => {
                if self.viewers[index].role_request.as_ref() == Some(&request_id) {
                    self.viewers[index].role_request = None;
                    out.push(to_sharer(sharer::DownstreamMessage::RoleRequestCancelled {
                        participant_id,
                        request_id,
                    }));
                }
            }
            Up::UpdateInput(update) => {
                if can_execute && update.id.participant_id == participant_id {
                    out.push(to_sharer(sharer::DownstreamMessage::InputUpdated(
                        update.clone(),
                    )));
                    out.push(to_viewers(viewer::DownstreamMessage::InputUpdated(update)));
                } else {
                    out.push(reply(viewer::DownstreamMessage::InputUpdateRejected {
                        id: update.id,
                        reason: InputUpdateFailureReason::InsufficientPermissions,
                    }));
                }
            }
            Up::ExecuteCommand { buffer_id, command } => {
                let id = CommandExecutionRequestId::new();
                if can_execute {
                    out.push(reply(
                        viewer::DownstreamMessage::CommandExecutionRequestInFlight(id.clone()),
                    ));
                    out.push(to_sharer(
                        sharer::DownstreamMessage::CommandExecutionRequested {
                            id,
                            participant_id,
                            buffer_id,
                            command,
                        },
                    ));
                } else {
                    out.push(reply(
                        viewer::DownstreamMessage::CommandExecutionRequestFailed {
                            id,
                            reason: CommandExecutionFailureReason::InsufficientPermissions,
                        },
                    ));
                }
            }
            Up::WriteToPty { request_id, bytes } => {
                if can_execute {
                    out.push(to_sharer(sharer::DownstreamMessage::WriteToPtyRequested {
                        // The request is attributed to the connection it arrived on, whatever
                        // it claims.
                        id: WriteToPtyRequestId {
                            participant_id,
                            op_no: request_id.op_no,
                        },
                        bytes,
                    }));
                } else {
                    out.push(reply(viewer::DownstreamMessage::WriteToPtyRequestFailed {
                        reason: WriteToPtyFailureReason::InsufficientPermissions,
                    }));
                }
            }
            // This build has no agent for viewers to drive.
            Up::SendAgentPrompt(_) => {
                out.push(reply(viewer::DownstreamMessage::AgentPromptRequestFailed {
                    reason: AgentPromptFailureReason::InsufficientPermissions,
                }));
            }
            Up::SendControlAction(_) => {
                out.push(reply(
                    viewer::DownstreamMessage::ControlActionRequestFailed {
                        reason: ControlActionFailureReason::InsufficientPermissions,
                    },
                ));
            }
            Up::UpdateUniversalDeveloperInputContext(_)
            | Up::Reauthenticated { .. }
            | Up::ReportTerminalSize { .. } => {}
            // Only the sharer manages who has access.
            Up::UpdateLinkAccessLevel { .. } => {
                out.push(reply(
                    viewer::DownstreamMessage::LinkAccessLevelUpdateResponse(
                        LinkAccessLevelUpdateResponse::Error,
                    ),
                ));
            }
            Up::UpdateTeamAccessLevel { .. } => {
                out.push(reply(
                    viewer::DownstreamMessage::TeamAccessLevelUpdateResponse(
                        TeamAccessLevelUpdateResponse::Error(
                            FailedToUpdateTeamAccessLevelReason::Invalid,
                        ),
                    ),
                ));
            }
            Up::AddGuests { .. } => {
                out.push(reply(viewer::DownstreamMessage::AddGuestsResponse(
                    AddGuestsResponse::Error(FailedToAddGuestsReason::Invalid),
                )));
            }
            Up::RemoveGuest { .. } | Up::RemovePendingGuest { .. } => {
                out.push(reply(viewer::DownstreamMessage::RemoveGuestResponse(
                    RemoveGuestResponse::Error(FailedToRemoveGuestReason::Invalid),
                )));
            }
            Up::UpdateUserRole { .. } | Up::UpdatePendingUserRole { .. } => {
                out.push(reply(
                    viewer::DownstreamMessage::UpdatePendingUserRoleResponse(
                        UpdatePendingUserRoleResponse::Error(
                            FailedToUpdatePendingUserRoleReason::Invalid,
                        ),
                    ),
                ));
            }
        }
        out
    }

    fn on_viewer_initialize(
        &mut self,
        user_id: &str,
        conn: &str,
        init: viewer::InitPayload,
    ) -> Vec<Output> {
        let Some(user) = self.users.get(user_id) else {
            return vec![to_viewer(
                user_id,
                conn,
                viewer::DownstreamMessage::FailedToJoin {
                    reason: FailedToJoinReason::SessionNotAccessible,
                },
            )];
        };

        // A viewer that already joined repeats its request until it hears back; answering
        // again would make it replay everything twice.
        if init.viewer_id.is_none() && self.viewer_index(user_id, conn).is_some() {
            return Vec::new();
        }

        let returning = init.viewer_id.as_ref().and_then(|viewer_id| {
            self.viewers
                .iter()
                .position(|viewer| viewer.user_id == user_id && &viewer.info.id == viewer_id)
        });

        let mut out = Vec::new();
        match returning {
            Some(index) => {
                let viewer = &mut self.viewers[index];
                viewer.conn = conn.to_owned();
                viewer.is_present = true;
                out.push(to_viewer(
                    user_id,
                    conn,
                    viewer::DownstreamMessage::RejoinedSuccessfully {
                        participant_list: Box::new(self.participant_list()),
                    },
                ));
                let from = init
                    .last_received_event_no
                    .map_or(0, |event_no| event_no + 1);
                out.extend(self.replay_events(user_id, conn, from));
            }
            None => {
                let viewer_id = ParticipantId::new();
                let input_replica_id = InputReplicaId::from(Uuid::new_v4().to_string());
                self.viewers.push(ViewerConn {
                    conn: conn.to_owned(),
                    user_id: user_id.to_owned(),
                    info: ParticipantInfo {
                        id: viewer_id.clone(),
                        profile_data: profile_data(
                            user_id,
                            &user.profile,
                            input_replica_id.clone(),
                        ),
                        selection: Default::default(),
                    },
                    is_present: true,
                    role_request: None,
                });
                #[allow(deprecated)]
                let joined = viewer::DownstreamMessage::JoinedSuccessfully {
                    scrollback: Box::new(self.scrollback.clone()),
                    active_prompt: self.active_prompt.clone(),
                    latest_event_no: self.latest_event_no(),
                    window_size: self.window_size,
                    participant_list: Box::new(self.participant_list()),
                    viewer_id,
                    viewer_firebase_uid: user_id.to_owned(),
                    init_block_id: self.init_block_id.clone(),
                    input_replica_id,
                    universal_developer_input_context: None,
                    source_type: Default::default(),
                    detailed_source_type: Default::default(),
                    source_task_id: None,
                };
                out.push(to_viewer(user_id, conn, joined));
                out.extend(self.replay_events(user_id, conn, 0));
            }
        }
        out.extend(self.participants_changed());
        out
    }

    /// Sends the terminal events from `from` onwards to one viewer.
    fn replay_events(&self, user_id: &str, conn: &str, from: usize) -> Vec<Output> {
        let mut out = Vec::new();
        let mut batch = Vec::new();
        let mut batch_bytes = 0;
        for event in self.events.iter().skip(from) {
            batch_bytes += event.num_bytes().as_u64();
            batch.push(event.clone());
            if batch_bytes >= RESEND_BATCH_BYTES {
                out.push(Output::ToViewer {
                    user_id: user_id.to_owned(),
                    conn: conn.to_owned(),
                    payload: LinePayload::Events(std::mem::take(&mut batch)),
                });
                batch_bytes = 0;
            }
        }
        if !batch.is_empty() {
            out.push(Output::ToViewer {
                user_id: user_id.to_owned(),
                conn: conn.to_owned(),
                payload: LinePayload::Events(batch),
            });
        }
        out
    }

    /// Changes the role of an account, which applies to all of its connections.
    fn set_user_role(
        &mut self,
        user_id: &str,
        role: Role,
        reason: RoleUpdatedReason,
        record: RecordRole,
    ) -> Vec<Output> {
        let Some(user) = self.users.get_mut(user_id) else {
            return Vec::new();
        };
        if user.role == role {
            return Vec::new();
        }
        if user.profile.is_anonymous && role != Role::Reader {
            // Visitors may only watch. The sharer's app learns the role is unchanged.
            return vec![to_sharer(
                sharer::DownstreamMessage::ParticipantListUpdated(self.participant_list()),
            )];
        }
        user.role = role;

        let mut out = Vec::new();
        match record {
            RecordRole::Yes => out.push(Output::Backend(BackendRequest::SetUserRole {
                user_id: user_id.to_owned(),
                role,
            })),
            RecordRole::No => {}
        }
        for viewer in self
            .viewers
            .iter()
            .filter(|viewer| viewer.user_id == user_id)
        {
            out.push(to_sharer(
                sharer::DownstreamMessage::ParticipantRoleChanged {
                    participant_id: viewer.info.id.clone(),
                    role,
                },
            ));
            out.push(to_viewers(
                viewer::DownstreamMessage::ParticipantRoleChanged {
                    participant_id: viewer.info.id.clone(),
                    reason,
                    role,
                },
            ));
        }
        // The list carries each guest's role, which the sharer's dialog shows.
        out.extend(self.participants_changed());
        out
    }

    /// Applies a new role of the session's link to the accounts that joined through it (the
    /// database does the same to their records): they lose access when the link is closed, and
    /// otherwise take on the link's role. Invited accounts and the sharer's own are unaffected.
    fn apply_link_role(&mut self, role: Option<Role>) -> Vec<Output> {
        let mut link_users: Vec<String> = self
            .users
            .iter()
            .filter(|(user_id, user)| !user.is_guest && **user_id != self.sharer_user_id)
            .map(|(user_id, _)| user_id.clone())
            .collect();
        link_users.sort();

        let mut out = Vec::new();
        match role {
            None => {
                if link_users.is_empty() {
                    return out;
                }
                for user_id in link_users {
                    out.extend(self.remove_user(&user_id));
                }
                out.extend(self.participants_changed());
            }
            Some(role) => {
                // Visitors stay readers whatever the link allows.
                link_users.retain(|user_id| !self.is_anonymous(user_id));
                for user_id in link_users {
                    out.extend(self.set_user_role(
                        &user_id,
                        role,
                        RoleUpdatedReason::UpdatedBySharer,
                        RecordRole::No,
                    ));
                }
            }
        }
        out
    }

    /// Forgets the account `user_id` and disconnects its connections, telling each that it
    /// lost access. The caller announces the new participant list.
    fn remove_user(&mut self, user_id: &str) -> Vec<Output> {
        let mut out = Vec::new();
        self.users.remove(user_id);
        let (removed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.viewers)
            .into_iter()
            .partition(|viewer| viewer.user_id == user_id);
        self.viewers = kept;
        for viewer in removed {
            if let Some(request_id) = viewer.role_request {
                out.push(to_sharer(sharer::DownstreamMessage::RoleRequestCancelled {
                    participant_id: viewer.info.id.clone(),
                    request_id,
                }));
            }
            if viewer.is_present {
                out.push(to_viewer(
                    &viewer.user_id,
                    &viewer.conn,
                    viewer::DownstreamMessage::ViewerRemoved {
                        reason: viewer::ViewerRemovedReason::LostAccess,
                    },
                ));
            }
        }
        out.push(Output::CloseLine {
            user_id: user_id.to_owned(),
        });
        out
    }

    /// Tells everyone the current list of participants.
    fn participants_changed(&self) -> Vec<Output> {
        vec![
            to_sharer(sharer::DownstreamMessage::ParticipantListUpdated(
                self.participant_list(),
            )),
            to_viewers(viewer::DownstreamMessage::ParticipantListUpdated(
                self.participant_list(),
            )),
        ]
    }

    fn participant_list(&self) -> ParticipantList {
        let role_of = |viewer: &ViewerConn| {
            self.users
                .get(&viewer.user_id)
                .map_or(Role::Reader, |user| user.role)
        };
        let mut guests: Vec<Guest> = self
            .users
            .iter()
            .filter(|(_, user)| user.is_guest)
            .map(|(user_id, user)| Guest {
                profile_data: profile_data(user_id, &user.profile, InputReplicaId::default()),
                direct_acl: user.role,
            })
            .collect();
        guests.sort_by(|a, b| {
            a.profile_data
                .firebase_uid
                .cmp(&b.profile_data.firebase_uid)
        });

        ParticipantList {
            sharer: Sharer {
                info: self.sharer.clone(),
            },
            viewers: self
                .viewers
                .iter()
                .map(|viewer| Viewer {
                    info: viewer.info.clone(),
                    role: role_of(viewer),
                    is_present: viewer.is_present,
                })
                .collect(),
            present_viewers: self
                .viewers
                .iter()
                .filter(|viewer| viewer.is_present)
                .map(|viewer| PresentViewer {
                    info: viewer.info.clone(),
                    max_acl: role_of(viewer),
                })
                .collect(),
            absent_viewers: self
                .viewers
                .iter()
                .filter(|viewer| !viewer.is_present)
                .map(|viewer| AbsentViewer {
                    info: viewer.info.clone(),
                })
                .collect(),
            guests,
            pending_guests: Vec::new(),
        }
    }

    fn is_anonymous(&self, user_id: &str) -> bool {
        self.users
            .get(user_id)
            .is_some_and(|user| user.profile.is_anonymous)
    }

    fn viewer_index(&self, user_id: &str, conn: &str) -> Option<usize> {
        self.viewers
            .iter()
            .position(|viewer| viewer.user_id == user_id && viewer.conn == conn)
    }

    fn user_of_participant(&self, participant_id: &ParticipantId) -> Option<String> {
        self.address_of_participant(participant_id)
            .map(|(user_id, _)| user_id)
    }

    fn address_of_participant(&self, participant_id: &ParticipantId) -> Option<(String, String)> {
        self.viewers
            .iter()
            .find(|viewer| &viewer.info.id == participant_id)
            .map(|viewer| (viewer.user_id.clone(), viewer.conn.clone()))
    }
}

fn profile_data(user_id: &str, profile: &Profile, input_replica_id: InputReplicaId) -> ProfileData {
    let display_name = if profile.is_anonymous {
        // Visitors have no name; the start of their id tells them apart.
        let id: String = user_id.chars().take(4).collect();
        i18n::tr!("Visitor {id}", id = id)
    } else {
        profile.display_name.clone()
    };
    ProfileData {
        firebase_uid: user_id.to_owned(),
        display_name,
        photo_url: profile.photo_url.clone(),
        email: profile.email.clone(),
        input_replica_id,
    }
}

fn to_sharer(message: sharer::DownstreamMessage) -> Output {
    Output::ToSharer(Box::new(message))
}

fn to_viewers(message: viewer::DownstreamMessage) -> Output {
    Output::ToViewers(Box::new(message))
}

fn to_viewer(user_id: &str, conn: &str, message: viewer::DownstreamMessage) -> Output {
    Output::ToViewer {
        user_id: user_id.to_owned(),
        conn: conn.to_owned(),
        payload: LinePayload::Message(Box::new(message)),
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
