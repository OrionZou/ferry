use session_sharing_protocol::common::{
    BufferId, InputOperationId, InputOperationSeqNo, InputUpdate, ScrollbackBlock, Selection,
    SelectionUpdate, UserID, WriteToPtySeqNo,
};

use super::*;

const SHARER: &str = "sharer-uid";
const ALICE: &str = "alice-uid";
const BOB: &str = "bob-uid";

fn profile(name: &str) -> Profile {
    Profile {
        display_name: name.to_owned(),
        photo_url: None,
        email: Some(format!("{name}@example.com")),
        is_anonymous: false,
    }
}

fn new_host() -> Host {
    let init = sharer::InitPayload {
        scrollback: Scrollback {
            blocks: vec![ScrollbackBlock {
                raw: b"history".to_vec(),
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
    };
    let (host, out) = Host::new(SessionId::new(), SHARER.to_owned(), profile("sharer"), init);
    assert!(matches!(
        sharer_messages(&out).as_slice(),
        [sharer::DownstreamMessage::SessionInitialized { sharer_firebase_uid, .. }]
            if sharer_firebase_uid == SHARER
    ));
    host
}

fn pty(event_no: usize, bytes: &[u8]) -> sharer::UpstreamMessage {
    sharer::UpstreamMessage::OrderedTerminalEvent(OrderedTerminalEvent {
        event_no,
        event_type: OrderedTerminalEventType::PtyBytesRead {
            bytes: bytes.to_vec(),
        },
    })
}

fn viewer_init(viewer_id: Option<ParticipantId>, last: Option<usize>) -> ViewerFrame {
    ViewerFrame::Message(Box::new(viewer::UpstreamMessage::Initialize(
        viewer::InitPayload {
            viewer_id,
            user_id: UserID::default(),
            last_received_event_no: last,
            latest_block_id: None,
            telemetry_context: None,
            feature_support: Default::default(),
        },
    )))
}

fn message(message: viewer::UpstreamMessage) -> ViewerFrame {
    ViewerFrame::Message(Box::new(message))
}

fn sharer_messages(out: &[Output]) -> Vec<&sharer::DownstreamMessage> {
    out.iter()
        .filter_map(|output| match output {
            Output::ToSharer(message) => Some(message.as_ref()),
            _ => None,
        })
        .collect()
}

fn broadcasts(out: &[Output]) -> Vec<&viewer::DownstreamMessage> {
    out.iter()
        .filter_map(|output| match output {
            Output::ToViewers(message) => Some(message.as_ref()),
            _ => None,
        })
        .collect()
}

fn line_messages<'a>(out: &'a [Output], to_conn: &str) -> Vec<&'a viewer::DownstreamMessage> {
    out.iter()
        .filter_map(|output| match output {
            Output::ToViewer {
                conn,
                payload: LinePayload::Message(message),
                ..
            } if conn == to_conn => Some(message.as_ref()),
            _ => None,
        })
        .collect()
}

fn line_event_nos(out: &[Output], to_conn: &str) -> Vec<usize> {
    out.iter()
        .filter_map(|output| match output {
            Output::ToViewer {
                conn,
                payload: LinePayload::Events(events),
                ..
            } if conn == to_conn => Some(events.iter().map(|event| event.event_no)),
            _ => None,
        })
        .flatten()
        .collect()
}

fn backend_requests(out: &[Output]) -> Vec<BackendRequest> {
    out.iter()
        .filter_map(|output| match output {
            Output::Backend(request) => Some(request.clone()),
            _ => None,
        })
        .collect()
}

fn closed_lines(out: &[Output]) -> Vec<String> {
    out.iter()
        .filter_map(|output| match output {
            Output::CloseLine { user_id } => Some(user_id.clone()),
            _ => None,
        })
        .collect()
}

/// Invites `user_id` with `role`, as the sharer's dialog does.
fn invite(host: &mut Host, user_id: &str, role: Role) {
    host.on_backend_result(BackendResult::GuestsAdded {
        role,
        outcome: Ok(vec![(user_id.to_owned(), profile(user_id))]),
    });
}

/// Joins `user_id` through `conn` and returns the participant id it was given.
fn join(host: &mut Host, user_id: &str, conn: &str, role: Role) -> ParticipantId {
    host.register_user(user_id.to_owned(), profile(user_id), role);
    let out = host.on_viewer_frame(user_id, conn, viewer_init(None, None));
    match line_messages(&out, conn).as_slice() {
        [viewer::DownstreamMessage::JoinedSuccessfully { viewer_id, .. }] => viewer_id.clone(),
        _ => panic!("expected the viewer to join"),
    }
}

#[test]
fn terminal_events_are_acknowledged_and_broadcast_once() {
    let mut host = new_host();
    let out = host.on_sharer_message(pty(0, b"ls\n"));
    assert!(matches!(
        out.as_slice(),
        [
            Output::Events(events),
            Output::ToSharer(ack),
        ] if events.len() == 1 && events[0].event_no == 0 && matches!(
            ack.as_ref(),
            sharer::DownstreamMessage::EventsProcessedAck { latest_processed_event_no: 0 }
        )
    ));

    // The sharer repeats events it is unsure about; viewers must not see them twice.
    let out = host.on_sharer_message(pty(0, b"ls\n"));
    assert!(matches!(out.as_slice(), [Output::ToSharer(_)]));
    assert_eq!(host.latest_event_no(), Some(0));
}

#[test]
fn agent_events_are_withheld_and_numbering_stays_gapless() {
    let mut host = new_host();
    host.on_sharer_message(pty(0, b"a"));
    let out = host.on_sharer_message(sharer::UpstreamMessage::OrderedTerminalEvent(
        OrderedTerminalEvent {
            event_no: 1,
            event_type: OrderedTerminalEventType::AgentResponseEvent {
                response_initiator: None,
                response_event: "secret conversation".to_owned(),
                forked_from_conversation_token: None,
            },
        },
    ));
    assert!(matches!(out.as_slice(), [Output::ToSharer(_)]));

    let out = host.on_sharer_message(pty(2, b"b"));
    let Output::Events(events) = &out[0] else {
        panic!("expected events");
    };
    assert_eq!(events[0].event_no, 1);

    // The prompt update refers to the sharer's event 2, which viewers know as event 1.
    let out = host.on_sharer_message(sharer::UpstreamMessage::UpdateActivePrompt(
        ActivePromptUpdate {
            active_prompt: ActivePrompt::WarpPrompt("~".to_owned()),
            last_event_no: 2,
        },
    ));
    assert!(matches!(
        broadcasts(&out).as_slice(),
        [viewer::DownstreamMessage::ActivePromptUpdated(update)] if update.last_event_no == 1
    ));
}

#[test]
fn an_unregistered_account_cannot_join() {
    let mut host = new_host();
    let out = host.on_viewer_frame(ALICE, "c1", viewer_init(None, None));
    assert!(matches!(
        line_messages(&out, "c1").as_slice(),
        [viewer::DownstreamMessage::FailedToJoin {
            reason: FailedToJoinReason::SessionNotAccessible
        }]
    ));
    assert!(sharer_messages(&out).is_empty());
}

#[test]
fn a_new_viewer_receives_the_scrollback_and_every_event_so_far() {
    let mut host = new_host();
    host.on_sharer_message(pty(0, b"one"));
    host.on_sharer_message(pty(1, b"two"));
    host.register_user(ALICE.to_owned(), profile("alice"), Role::Reader);

    let out = host.on_viewer_frame(ALICE, "c1", viewer_init(None, None));
    let [viewer::DownstreamMessage::JoinedSuccessfully {
        scrollback,
        latest_event_no,
        participant_list,
        viewer_firebase_uid,
        ..
    }] = line_messages(&out, "c1")[..]
    else {
        panic!("expected the viewer to join");
    };
    assert_eq!(scrollback.blocks[0].raw, b"history");
    assert_eq!(*latest_event_no, Some(1));
    assert_eq!(viewer_firebase_uid, ALICE);
    assert_eq!(participant_list.viewers.len(), 1);
    assert_eq!(
        participant_list.viewers[0].info.profile_data.display_name,
        "alice"
    );
    assert_eq!(line_event_nos(&out, "c1"), vec![0, 1]);

    // Both the sharer and the other viewers learn about the newcomer.
    assert!(matches!(
        sharer_messages(&out).as_slice(),
        [sharer::DownstreamMessage::ParticipantListUpdated(list)] if list.viewers.len() == 1
    ));
    assert!(matches!(
        broadcasts(&out).as_slice(),
        [viewer::DownstreamMessage::ParticipantListUpdated(_)]
    ));

    // The viewer repeats its request until it is answered; the repeat is ignored.
    assert!(host
        .on_viewer_frame(ALICE, "c1", viewer_init(None, None))
        .is_empty());
}

#[test]
fn a_returning_viewer_only_receives_what_it_missed() {
    let mut host = new_host();
    host.on_sharer_message(pty(0, b"one"));
    let viewer_id = join(&mut host, ALICE, "c1", Role::Reader);
    host.on_viewer_disconnected("c1");
    host.on_sharer_message(pty(1, b"two"));
    host.on_sharer_message(pty(2, b"three"));

    let out = host.on_viewer_frame(ALICE, "c2", viewer_init(Some(viewer_id.clone()), Some(0)));
    assert!(matches!(
        line_messages(&out, "c2").as_slice(),
        [viewer::DownstreamMessage::RejoinedSuccessfully { participant_list }]
            if participant_list.viewers.len() == 1 && participant_list.viewers[0].is_present
    ));
    assert_eq!(line_event_nos(&out, "c2"), vec![1, 2]);

    // Another account cannot take over the viewer's identity.
    host.register_user(BOB.to_owned(), profile("bob"), Role::Reader);
    let out = host.on_viewer_frame(BOB, "c3", viewer_init(Some(viewer_id), Some(0)));
    assert!(matches!(
        line_messages(&out, "c3").as_slice(),
        [viewer::DownstreamMessage::JoinedSuccessfully { .. }]
    ));
}

#[test]
fn a_viewer_can_ask_for_events_again() {
    let mut host = new_host();
    for event_no in 0..4 {
        host.on_sharer_message(pty(event_no, b"x"));
    }
    join(&mut host, ALICE, "c1", Role::Reader);
    let out = host.on_viewer_frame(ALICE, "c1", ViewerFrame::Resend { from: 2 });
    assert_eq!(line_event_nos(&out, "c1"), vec![2, 3]);

    // Someone who has not joined gets nothing.
    host.register_user(BOB.to_owned(), profile("bob"), Role::Reader);
    assert!(host
        .on_viewer_frame(BOB, "c9", ViewerFrame::Resend { from: 0 })
        .is_empty());
}

#[test]
fn readers_cannot_type_or_run_commands() {
    let mut host = new_host();
    let viewer_id = join(&mut host, ALICE, "c1", Role::Reader);

    let update = InputUpdate {
        id: InputOperationId {
            participant_id: viewer_id.clone(),
            buffer_id: BufferId::from("block-0".to_owned()),
            op_no: InputOperationSeqNo::zero(),
        },
        ops: Vec::new(),
    };
    let out = host.on_viewer_frame(
        ALICE,
        "c1",
        message(viewer::UpstreamMessage::UpdateInput(update)),
    );
    assert!(sharer_messages(&out).is_empty());
    assert!(matches!(
        line_messages(&out, "c1").as_slice(),
        [viewer::DownstreamMessage::InputUpdateRejected { .. }]
    ));

    let out = host.on_viewer_frame(
        ALICE,
        "c1",
        message(viewer::UpstreamMessage::ExecuteCommand {
            buffer_id: BufferId::from("block-0".to_owned()),
            command: "rm -rf /".to_owned(),
        }),
    );
    assert!(sharer_messages(&out).is_empty());
    assert!(matches!(
        line_messages(&out, "c1").as_slice(),
        [viewer::DownstreamMessage::CommandExecutionRequestFailed { .. }]
    ));

    let out = host.on_viewer_frame(
        ALICE,
        "c1",
        message(viewer::UpstreamMessage::WriteToPty {
            request_id: WriteToPtyRequestId {
                participant_id: viewer_id,
                op_no: WriteToPtySeqNo::zero(),
            },
            bytes: b"y\n".to_vec(),
        }),
    );
    assert!(sharer_messages(&out).is_empty());
    assert!(matches!(
        line_messages(&out, "c1").as_slice(),
        [viewer::DownstreamMessage::WriteToPtyRequestFailed { .. }]
    ));
}

#[test]
fn executors_reach_the_sharer_under_their_own_identity() {
    let mut host = new_host();
    let alice = join(&mut host, ALICE, "c1", Role::Executor);
    let bob = join(&mut host, BOB, "c2", Role::Executor);

    let out = host.on_viewer_frame(
        ALICE,
        "c1",
        message(viewer::UpstreamMessage::ExecuteCommand {
            buffer_id: BufferId::from("block-0".to_owned()),
            command: "ls".to_owned(),
        }),
    );
    assert!(matches!(
        sharer_messages(&out).as_slice(),
        [sharer::DownstreamMessage::CommandExecutionRequested { participant_id, command, .. }]
            if *participant_id == alice && command == "ls"
    ));

    // Alice claims to be Bob; the request is attributed to her connection regardless.
    let out = host.on_viewer_frame(
        ALICE,
        "c1",
        message(viewer::UpstreamMessage::WriteToPty {
            request_id: WriteToPtyRequestId {
                participant_id: bob.clone(),
                op_no: WriteToPtySeqNo::zero(),
            },
            bytes: b"y\n".to_vec(),
        }),
    );
    assert!(matches!(
        sharer_messages(&out).as_slice(),
        [sharer::DownstreamMessage::WriteToPtyRequested { id, .. }] if id.participant_id == alice
    ));

    // An input update in someone else's name is refused.
    let out = host.on_viewer_frame(
        ALICE,
        "c1",
        message(viewer::UpstreamMessage::UpdateInput(InputUpdate {
            id: InputOperationId {
                participant_id: bob,
                buffer_id: BufferId::from("block-0".to_owned()),
                op_no: InputOperationSeqNo::zero(),
            },
            ops: Vec::new(),
        })),
    );
    assert!(sharer_messages(&out).is_empty());
}

#[test]
fn an_approved_role_request_changes_the_role_for_everyone() {
    let mut host = new_host();
    let alice = join(&mut host, ALICE, "c1", Role::Reader);

    let out = host.on_viewer_frame(
        ALICE,
        "c1",
        message(viewer::UpstreamMessage::RequestRole(Role::Executor)),
    );
    let [sharer::DownstreamMessage::RoleRequested { request_id, .. }] = sharer_messages(&out)[..]
    else {
        panic!("expected the sharer to be asked");
    };

    let out = host.on_sharer_message(sharer::UpstreamMessage::RespondToRoleRequest {
        participant_id: alice.clone(),
        request_id: request_id.clone(),
        response: RoleRequestResponse::Approved {
            new_role: Role::Executor,
        },
    });
    assert!(matches!(
        line_messages(&out, "c1").as_slice(),
        [viewer::DownstreamMessage::RoleRequestResponse(
            RoleRequestResponse::Approved { .. }
        )]
    ));
    assert!(matches!(
        broadcasts(&out).as_slice(),
        [
            viewer::DownstreamMessage::ParticipantRoleChanged { participant_id, role: Role::Executor, .. },
            viewer::DownstreamMessage::ParticipantListUpdated(_),
        ] if *participant_id == alice
    ));
    assert_eq!(
        backend_requests(&out),
        vec![BackendRequest::SetUserRole {
            user_id: ALICE.to_owned(),
            role: Role::Executor
        }]
    );

    // Answering the same request twice has no further effect.
    let out = host.on_sharer_message(sharer::UpstreamMessage::RespondToRoleRequest {
        participant_id: alice,
        request_id: request_id.clone(),
        response: RoleRequestResponse::Approved {
            new_role: Role::Reader,
        },
    });
    assert!(out.is_empty());
}

#[test]
fn a_leaving_viewer_is_marked_absent() {
    let mut host = new_host();
    join(&mut host, ALICE, "c1", Role::Reader);
    let out = host.on_viewer_frame(ALICE, "c1", ViewerFrame::Leave);
    assert!(matches!(
        sharer_messages(&out).as_slice(),
        [sharer::DownstreamMessage::ParticipantListUpdated(list)]
            if list.present_viewers.is_empty() && list.absent_viewers.len() == 1
    ));
    // The presence signal for the same connection arrives afterwards and changes nothing.
    assert!(host.on_viewer_disconnected("c1").is_empty());
}

#[test]
fn guests_are_added_and_removed_through_the_backend() {
    let mut host = new_host();
    let out = host.on_sharer_message(sharer::UpstreamMessage::AddGuests {
        emails: vec!["alice@example.com".to_owned()],
        role: Role::Executor,
    });
    assert_eq!(
        backend_requests(&out),
        vec![BackendRequest::AddGuests {
            emails: vec!["alice@example.com".to_owned()],
            role: Role::Executor
        }]
    );

    let out = host.on_backend_result(BackendResult::GuestsAdded {
        role: Role::Executor,
        outcome: Ok(vec![(ALICE.to_owned(), profile("alice"))]),
    });
    assert!(matches!(
        sharer_messages(&out).as_slice(),
        [
            sharer::DownstreamMessage::AddGuestsResponse(AddGuestsResponse::Success),
            sharer::DownstreamMessage::ParticipantListUpdated(list),
        ] if list.guests.len() == 1 && list.guests[0].direct_acl == Role::Executor
    ));

    // The guest is known without a further lookup, with the role it was invited with.
    assert!(host.knows_user(ALICE));
    host.register_user(ALICE.to_owned(), profile("alice"), Role::Reader);
    let out = host.on_viewer_frame(ALICE, "c1", viewer_init(None, None));
    let [viewer::DownstreamMessage::JoinedSuccessfully {
        participant_list, ..
    }] = line_messages(&out, "c1")[..]
    else {
        panic!("expected the guest to join");
    };
    assert_eq!(participant_list.viewers[0].role, Role::Executor);

    let out = host.on_backend_result(BackendResult::GuestRemoved {
        user_id: ALICE.to_owned(),
        succeeded: true,
    });
    assert!(matches!(
        line_messages(&out, "c1").as_slice(),
        [viewer::DownstreamMessage::ViewerRemoved { .. }]
    ));
    assert_eq!(closed_lines(&out), vec![ALICE.to_owned()]);
    assert!(!host.knows_user(ALICE));
    assert!(matches!(
        sharer_messages(&out).as_slice(),
        [
            sharer::DownstreamMessage::RemoveGuestResponse(RemoveGuestResponse::Success),
            sharer::DownstreamMessage::ParticipantListUpdated(list),
        ] if list.guests.is_empty() && list.viewers.is_empty()
    ));
    // A removed viewer's later messages are ignored.
    assert!(host
        .on_viewer_frame(ALICE, "c1", ViewerFrame::Resend { from: 0 })
        .is_empty());
}

#[test]
fn ending_the_session_tells_viewers_and_stops_everything() {
    let mut host = new_host();
    join(&mut host, ALICE, "c1", Role::Reader);
    let out = host.on_sharer_message(sharer::UpstreamMessage::EndSession {
        reason: SessionEndedReason::EndedBySharer,
    });
    assert!(matches!(
        broadcasts(&out).as_slice(),
        [viewer::DownstreamMessage::SessionEnded { .. }]
    ));
    assert_eq!(backend_requests(&out), vec![BackendRequest::EndSession]);
    assert!(matches!(out.last(), Some(Output::SessionEnded)));
    assert!(host.has_ended());

    assert!(host.on_sharer_message(pty(0, b"late")).is_empty());
    assert!(host
        .on_viewer_frame(ALICE, "c1", ViewerFrame::Resend { from: 0 })
        .is_empty());
    assert!(host.abort().is_empty());
}

#[test]
fn the_sharers_selection_is_broadcast() {
    let mut host = new_host();
    let out = host.on_sharer_message(sharer::UpstreamMessage::UpdateSelection(SelectionUpdate {
        selection: Selection::Blocks {
            block_ids: vec![BlockId::from("block-0".to_owned())],
        },
        event_no: 0.into(),
    }));
    assert!(matches!(
        broadcasts(&out).as_slice(),
        [viewer::DownstreamMessage::ParticipantPresenceUpdated(_)]
    ));
}

#[test]
fn a_guests_new_role_reaches_the_sharers_list_of_guests() {
    let mut host = new_host();
    invite(&mut host, ALICE, Role::Reader);
    let alice = join(&mut host, ALICE, "c1", Role::Reader);

    let out = host.on_sharer_message(sharer::UpstreamMessage::UpdateRole {
        participant_id: alice,
        role: Role::Executor,
    });
    assert!(sharer_messages(&out).iter().any(|message| matches!(
        message,
        sharer::DownstreamMessage::ParticipantListUpdated(list)
            if list.guests.len() == 1 && list.guests[0].direct_acl == Role::Executor
    )));

    // Also for a guest who is not connected.
    invite(&mut host, BOB, Role::Reader);
    let out = host.on_sharer_message(sharer::UpstreamMessage::UpdateUserRole {
        user_uid: BOB.to_owned(),
        role: Role::Executor,
    });
    assert!(sharer_messages(&out).iter().any(|message| matches!(
        message,
        sharer::DownstreamMessage::ParticipantListUpdated(list)
            if list.guests.iter().all(|guest| guest.direct_acl == Role::Executor)
    )));
}

#[test]
fn closing_the_link_removes_only_those_who_came_through_it() {
    let mut host = new_host();
    invite(&mut host, ALICE, Role::Reader);
    join(&mut host, ALICE, "c1", Role::Reader);
    join(&mut host, BOB, "c2", Role::Reader);
    // The sharer watching from another window.
    join(&mut host, SHARER, "c3", Role::Executor);

    let out = host.on_backend_result(BackendResult::LinkRoleSet {
        role: None,
        succeeded: true,
    });
    assert!(matches!(
        line_messages(&out, "c2").as_slice(),
        [viewer::DownstreamMessage::ViewerRemoved {
            reason: viewer::ViewerRemovedReason::LostAccess
        }]
    ));
    assert!(line_messages(&out, "c1").is_empty());
    assert!(line_messages(&out, "c3").is_empty());
    assert_eq!(closed_lines(&out), vec![BOB.to_owned()]);
    assert!(!host.knows_user(BOB));
    assert!(host.knows_user(ALICE));
    assert!(host.knows_user(SHARER));
    // The database already removed them along with the link.
    assert!(backend_requests(&out).is_empty());
    assert!(matches!(
        sharer_messages(&out).last(),
        Some(sharer::DownstreamMessage::ParticipantListUpdated(list)) if list.viewers.len() == 2
    ));
}

#[test]
fn changing_the_links_role_changes_the_role_of_those_who_came_through_it() {
    let mut host = new_host();
    invite(&mut host, ALICE, Role::Reader);
    join(&mut host, ALICE, "c1", Role::Reader);
    let bob = join(&mut host, BOB, "c2", Role::Reader);

    let out = host.on_backend_result(BackendResult::LinkRoleSet {
        role: Some(Role::Executor),
        succeeded: true,
    });
    let changed: Vec<&ParticipantId> = broadcasts(&out)
        .into_iter()
        .filter_map(|message| match message {
            viewer::DownstreamMessage::ParticipantRoleChanged {
                participant_id,
                role: Role::Executor,
                ..
            } => Some(participant_id),
            _ => None,
        })
        .collect();
    assert_eq!(changed, vec![&bob]);
    // The database changed their records along with the link.
    assert!(backend_requests(&out).is_empty());
    assert!(closed_lines(&out).is_empty());

    // A link change that failed changes nobody.
    let out = host.on_backend_result(BackendResult::LinkRoleSet {
        role: None,
        succeeded: false,
    });
    assert!(closed_lines(&out).is_empty());
    assert!(host.knows_user(BOB));
}

fn handed(keys: &[&str]) -> ViewerFrame {
    ViewerFrame::Files {
        files: keys
            .iter()
            .map(|key| HandedFile {
                key: (*key).to_owned(),
                name: format!("{key}.png"),
            })
            .collect(),
    }
}

fn file_outcomes<'a>(out: &'a [Output], to_conn: &str) -> Vec<&'a Outcome> {
    out.iter()
        .filter_map(|output| match output {
            Output::ToViewer {
                conn,
                payload: LinePayload::Files(outcome),
                ..
            } if conn == to_conn => Some(outcome),
            _ => None,
        })
        .collect()
}

#[test]
fn editors_hand_files_to_the_sharer_under_their_own_identity() {
    let mut host = new_host();
    let alice = join(&mut host, ALICE, "alice-1", Role::Executor);

    let out = host.on_viewer_frame(ALICE, "alice-1", handed(&["k1", "k2"]));
    let [Output::FilesHanded(handover)] = out.as_slice() else {
        panic!("the files go to the sharer's app");
    };
    assert_eq!(handover.user_id, ALICE);
    assert_eq!(handover.conn, "alice-1");
    assert_eq!(handover.participant_id, alice);
    assert_eq!(handover.files.len(), 2);

    // The app's answer goes back to that connection only.
    let outcome = Outcome::Pasted {
        paths: vec!["/tmp/a".to_owned()],
        typed: true,
    };
    let out = host.on_files_reply(session_files::Reply {
        user_id: ALICE.to_owned(),
        conn: "alice-1".to_owned(),
        outcome: outcome.clone(),
    });
    assert_eq!(file_outcomes(&out, "alice-1"), vec![&outcome]);
    assert_eq!(out.len(), 1);
}

#[test]
fn readers_and_strangers_cannot_hand_files_over() {
    let mut host = new_host();
    join(&mut host, BOB, "bob-1", Role::Reader);
    let out = host.on_viewer_frame(BOB, "bob-1", handed(&["k1"]));
    assert!(!out.iter().any(|o| matches!(o, Output::FilesHanded(_))));
    assert!(matches!(
        file_outcomes(&out, "bob-1").as_slice(),
        [Outcome::Failed { .. }]
    ));

    // A connection that has not joined gets nothing.
    assert!(host
        .on_viewer_frame(ALICE, "alice-1", handed(&["k1"]))
        .is_empty());
}

#[test]
fn malformed_handovers_are_refused() {
    let mut host = new_host();
    join(&mut host, ALICE, "alice-1", Role::Executor);
    for frame in [handed(&[]), handed(&["../etc/passwd"])] {
        let out = host.on_viewer_frame(ALICE, "alice-1", frame);
        assert!(matches!(
            file_outcomes(&out, "alice-1").as_slice(),
            [Outcome::Failed { .. }]
        ));
    }
}

#[test]
fn answers_to_gone_connections_are_dropped() {
    let mut host = new_host();
    let out = host.on_files_reply(session_files::Reply {
        user_id: ALICE.to_owned(),
        conn: "alice-1".to_owned(),
        outcome: Outcome::Failed {
            error: "x".to_owned(),
        },
    });
    assert!(out.is_empty());
}

const VISITOR: &str = "1a2b3c4d-visitor";

fn visitor_profile() -> Profile {
    Profile {
        is_anonymous: true,
        ..Profile::default()
    }
}

/// Joins an anonymous visitor through `conn`, registered with `role` as if the database had
/// granted it, and returns the participant id it was given.
fn join_visitor(host: &mut Host, conn: &str, role: Role) -> ParticipantId {
    host.register_user(VISITOR.to_owned(), visitor_profile(), role);
    let out = host.on_viewer_frame(VISITOR, conn, viewer_init(None, None));
    match line_messages(&out, conn).as_slice() {
        [viewer::DownstreamMessage::JoinedSuccessfully { viewer_id, .. }] => viewer_id.clone(),
        _ => panic!("expected the visitor to join"),
    }
}

#[test]
fn visitors_are_readers_whatever_they_were_registered_with() {
    let mut host = new_host();
    let visitor = join_visitor(&mut host, "c1", Role::Executor);

    let out = host.on_viewer_frame(
        VISITOR,
        "c1",
        message(viewer::UpstreamMessage::ExecuteCommand {
            buffer_id: BufferId::from("block-0".to_owned()),
            command: "rm -rf /".to_owned(),
        }),
    );
    assert!(sharer_messages(&out).is_empty());

    let list = host.participant_list();
    let entry = list
        .viewers
        .iter()
        .find(|viewer| viewer.info.id == visitor)
        .expect("the visitor is listed");
    assert_eq!(entry.role, Role::Reader);
    assert!(entry.info.profile_data.display_name.ends_with("1a2b"));
}

#[test]
fn visitors_role_requests_are_declined_without_asking_the_sharer() {
    let mut host = new_host();
    join_visitor(&mut host, "c1", Role::Reader);

    let out = host.on_viewer_frame(
        VISITOR,
        "c1",
        message(viewer::UpstreamMessage::RequestRole(Role::Executor)),
    );
    assert!(sharer_messages(&out).is_empty());
    assert!(matches!(
        line_messages(&out, "c1").as_slice(),
        [viewer::DownstreamMessage::RoleRequestResponse(
            RoleRequestResponse::Rejected { .. }
        )]
    ));
}

#[test]
fn the_sharer_cannot_give_visitors_edit_access() {
    let mut host = new_host();
    let visitor = join_visitor(&mut host, "c1", Role::Reader);

    let out = host.on_sharer_message(sharer::UpstreamMessage::UpdateRole {
        participant_id: visitor,
        role: Role::Executor,
    });
    assert!(backend_requests(&out).is_empty());
    assert!(broadcasts(&out).is_empty());
    // The sharer's app is told the list as it stands, with the visitor still a reader.
    assert!(matches!(
        sharer_messages(&out).as_slice(),
        [sharer::DownstreamMessage::ParticipantListUpdated(list)]
            if list.viewers.iter().all(|viewer| viewer.role == Role::Reader)
    ));

    // Nor does opening the link for editing.
    let bob = join(&mut host, BOB, "c2", Role::Reader);
    let out = host.on_backend_result(BackendResult::LinkRoleSet {
        role: Some(Role::Executor),
        succeeded: true,
    });
    let changed: Vec<&ParticipantId> = broadcasts(&out)
        .into_iter()
        .filter_map(|message| match message {
            viewer::DownstreamMessage::ParticipantRoleChanged { participant_id, .. } => {
                Some(participant_id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(changed, vec![&bob]);
}
