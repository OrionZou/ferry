use std::any::Any;
use std::sync::Arc;

use async_broadcast::InactiveReceiver;
use parking_lot::FairMutex;
use pathfinder_geometry::vector::Vector2F;
use session_sharing_protocol::common::{
    ActivePrompt, AddGuestsResponse, CommandExecutionFailureReason, LinkAccessLevelUpdateResponse,
    RemoveGuestResponse, SessionId, TeamAccessLevelUpdateResponse, UpdatePendingUserRoleResponse,
};
use session_sharing_protocol::viewer::SessionEndedReason;
use settings::Setting as _;
use warpui::{
    AppContext, ModelHandle, SingletonEntity, ViewContext, ViewHandle, WeakViewHandle, WindowId,
};

use super::network::{
    command_execution_failure_reason_string, session_ended_reason_string,
    viewer_removed_reason_string, write_to_pty_failure_reason_string, Network, NetworkEvent,
};
use crate::context_chips::prompt_snapshot::PromptSnapshot;
use crate::context_chips::prompt_type::PromptType;
use crate::network::{NetworkStatus, NetworkStatusEvent, NetworkStatusKind};
use crate::pane_group::pane::DetachType;
use crate::pane_group::TerminalViewResources;
use crate::settings::{DebugSettings, InputModeSettings, WarpPromptSeparator};
use crate::terminal::event_listener::ChannelEventListener;
use crate::terminal::input::CommandExecutionSource;
use crate::terminal::model::session::Sessions;
use crate::terminal::model::ObfuscateSecrets;
use crate::terminal::model_events::ModelEventDispatcher;
use crate::terminal::session_settings::SessionSettings;
use crate::terminal::shared_session::manager::Manager;
use crate::terminal::shared_session::permissions_manager::SessionPermissionsManager;
use crate::terminal::shared_session::SharedSessionStatus;
use crate::terminal::terminal_manager::{compute_block_size, terminal_colors_list};
use crate::terminal::view::ExecuteCommandEvent;
use crate::terminal::{
    Event as TerminalViewEvent, TerminalModel, TerminalView, PTY_READS_BROADCAST_CHANNEL_SIZE,
};
use crate::view_components::ToastFlavor;

pub struct TerminalManager {
    model: Arc<FairMutex<TerminalModel>>,
    view: ViewHandle<TerminalView>,

    // We store this here just to keep it from being dropped.
    _model_events: ModelHandle<ModelEventDispatcher>,

    /// An inactive receiver for PTY reads received from the sharer over the network.
    /// We hold onto this so that the broadcast channel isn't closed prematurely.
    _inactive_pty_reads_rx: InactiveReceiver<Arc<Vec<u8>>>,

    /// The network model for the shared session viewer.
    network: ModelHandle<Network>,
}

impl TerminalManager {
    /// Handles a failed viewer command request.
    fn handle_command_execution_request_failed(
        terminal_view: &mut TerminalView,
        reason: &CommandExecutionFailureReason,
        ctx: &mut ViewContext<TerminalView>,
    ) {
        let reason_string = command_execution_failure_reason_string(reason);
        terminal_view.show_persistent_toast(reason_string, ToastFlavor::Error, ctx);

        // On command execution request, the input is frozen and set to a loading state.
        // We only need to restore the input for errors that aren't the result of a new buffer.
        if matches!(
            reason,
            CommandExecutionFailureReason::InsufficientPermissions
        ) {
            terminal_view.input().update(ctx, |input, ctx| {
                input.on_execute_command_for_shared_session_participant_failure(ctx);
            })
        }
    }

    /// Create a new terminal manager for viewing a shared session.
    pub fn new(
        session_id: SessionId,
        resources: TerminalViewResources,
        initial_size: Vector2F,
        window_id: WindowId,
        ctx: &mut AppContext,
    ) -> Self {
        // Create all the necessary channels we need for communication.
        let (wakeups_tx, wakeups_rx) = async_channel::unbounded();
        let (events_tx, events_rx) = async_channel::unbounded();
        let (executor_command_tx, _executor_command_rx) = async_channel::unbounded();

        // Although the viewer doesn't have a local PTY, it receives PTY bytes from the sharer
        // over the network. Those bytes are still broadcast through the ChannelEventListener,
        // so we keep an inactive listener alive for PTY recordings and other consumers.
        let (pty_reads_tx, pty_reads_rx) =
            async_broadcast::broadcast(PTY_READS_BROADCAST_CHANNEL_SIZE);
        let inactive_pty_reads_rx = pty_reads_rx.deactivate();

        let channel_event_proxy = ChannelEventListener::new(wakeups_tx, events_tx, pty_reads_tx);

        let show_memory_stats = DebugSettings::as_ref(ctx).should_show_memory_stats();

        // TODO: we have to figure out what prompt the viewer will see.
        // For now, just respect the viewer's settings.
        let honor_ps1 = *SessionSettings::as_ref(ctx).honor_ps1;
        let input_mode = *InputModeSettings::as_ref(ctx).input_mode.value();
        let is_inverted = input_mode.is_inverted_blocklist();

        // TODO: use the sharer's size.
        let sizes = compute_block_size(initial_size, ctx);

        let model = TerminalModel::new_for_shared_session_viewer(
            sizes,
            terminal_colors_list(ctx),
            channel_event_proxy.clone(),
            ctx.background_executor().clone(),
            show_memory_stats,
            honor_ps1,
            is_inverted,
            // When viewing a shared session, we don't want to apply our own
            // secret redaction rules but rather rely on the sharer obfuscating
            // the contents before reaching us.
            ObfuscateSecrets::No,
        );

        let colors = model.colors();
        let model = Arc::new(FairMutex::new(model));

        let sessions: ModelHandle<Sessions> =
            ctx.add_model(|ctx| Sessions::new(executor_command_tx, ctx));
        let cloned_model = model.clone();
        let model_events =
            ctx.add_model(|ctx| ModelEventDispatcher::new(events_rx, sessions.clone(), ctx));
        // The prompt is initially empty until we receive the update from the server.
        let prompt_type =
            ctx.add_model(|_| PromptType::new_static(vec![], false, WarpPromptSeparator::None));

        let view = ctx.add_typed_action_view(window_id, |ctx| {
            let size_info = cloned_model.lock().block_list().size().to_owned();
            TerminalView::new(
                resources,
                wakeups_rx,
                model_events.clone(),
                cloned_model,
                sessions.clone(),
                size_info,
                colors,
                None, // model_event_sender - not used for viewer
                prompt_type.clone(),
                Some(inactive_pty_reads_rx.clone()),
                ctx,
            )
        });

        // Set up the channel for forwarding write-to-pty events over the network to the sharer.
        // Whenever the user writes to a long-running command (e.g. ctrl-c or typing), those bytes
        // are sent from the terminal view through this channel to the network.
        let (write_to_pty_events_tx, write_to_pty_events_rx) = async_channel::unbounded();
        model
            .lock()
            .set_write_to_pty_events_for_shared_session_tx(write_to_pty_events_tx);
        model
            .lock()
            .set_shared_session_status(SharedSessionStatus::ViewPending);

        let network = ctx.add_model(|ctx| {
            Network::new(
                session_id,
                channel_event_proxy,
                view.downgrade(),
                model.clone(),
                write_to_pty_events_rx,
                ctx,
            )
        });

        Self::handle_network_events(&network, &view, model.clone(), prompt_type, ctx);
        Self::handle_view_events(network.clone(), &view, model.clone(), ctx);
        Self::handle_network_status_events(&view, network.clone(), ctx);

        Self {
            model,
            _model_events: model_events,
            view,
            _inactive_pty_reads_rx: inactive_pty_reads_rx,
            network,
        }
    }

    fn handle_network_events(
        network: &ModelHandle<Network>,
        view: &ViewHandle<TerminalView>,
        model: Arc<FairMutex<TerminalModel>>,
        prompt_type: ModelHandle<PromptType>,
        ctx: &mut AppContext,
    ) {
        // We use a weak view handle instead of a strong reference because we may add a subscription to the view which moves a strong reference of the Model into the callback,
        // which would create a reference cycle and cause a memory leak. Instead, upgrade the weak view handle lazily.
        let weak_view_handle = view.downgrade();

        ctx.subscribe_to_model(network, move |network, event, ctx| match event {
            NetworkEvent::JoinedSuccessfully {
                active_prompt,
                viewer_id,
                viewer_firebase_uid,
                participant_list,
                input_replica_id,
            } => {
                Self::handle_active_prompt_update(
                    model.clone(),
                    prompt_type.clone(),
                    weak_view_handle.clone(),
                    active_prompt,
                    ctx,
                );

                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };

                let session_id = network.as_ref(ctx).session_id();
                Manager::handle(ctx).update(ctx, |manager, ctx| {
                    manager.joined_share(weak_view_handle.clone(), session_id, ctx);
                });

                view.update(ctx, |terminal_view, ctx| {
                    terminal_view.on_session_share_joined(
                        viewer_id.clone(),
                        *viewer_firebase_uid,
                        input_replica_id.clone(),
                        participant_list.clone(),
                        session_id,
                        ctx,
                    );
                });

                #[cfg(target_family = "wasm")]
                crate::platform::wasm::emit_event(crate::platform::wasm::WarpEvent::SessionJoined);
            }
            NetworkEvent::SessionEnded { reason } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                Self::shared_session_ended(&view, model.clone(), ctx);
                view.update(ctx, |terminal_view, ctx| {
                    let reason_string = session_ended_reason_string(reason);
                    match reason {
                        SessionEndedReason::EndedBySharer
                        | SessionEndedReason::ExceededSizeLimit => {}
                        SessionEndedReason::InactivityLimitReached => {
                            terminal_view.show_persistent_toast(
                                reason_string,
                                ToastFlavor::Error,
                                ctx,
                            );
                        }
                        _ => {
                            terminal_view.show_persistent_toast(
                                reason_string,
                                ToastFlavor::Error,
                                ctx,
                            );
                        }
                    }
                });
            }
            NetworkEvent::ViewerRemoved { reason } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                Self::shared_session_ended(&view, model.clone(), ctx);
                view.update(ctx, |terminal_view, ctx| {
                    let reason_string = viewer_removed_reason_string(reason);
                    terminal_view.show_persistent_toast(reason_string, ToastFlavor::Error, ctx);
                });
            }
            NetworkEvent::FailedToJoin { reason } => {
                let session_id = network.as_ref(ctx).session_id();
                log::warn!(
                    "viewer TerminalManager: NetworkEvent::FailedToJoin \
                     session_id={session_id} reason={reason:?}; pane stays in ViewPending \
                     until manual retry"
                );
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                view.update(ctx, |terminal_view, ctx| {
                    terminal_view.show_persistent_toast(
                        reason.user_facing_error_message().to_string(),
                        ToastFlavor::Error,
                        ctx,
                    );
                });
            }
            NetworkEvent::FailedToReconnect => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                Self::shared_session_ended(&view, model.clone(), ctx);
                view.update(ctx, |terminal_view, ctx| {
                    terminal_view.show_persistent_toast(
                        i18n::tr("Failed to reconnect. Please try again later.").to_owned(),
                        ToastFlavor::Error,
                        ctx,
                    );
                });
            }
            NetworkEvent::SharerActivePromptUpdated(active_prompt_update) => {
                Self::handle_active_prompt_update(
                    model.clone(),
                    prompt_type.clone(),
                    weak_view_handle.clone(),
                    &active_prompt_update.active_prompt,
                    ctx,
                );
            }
            NetworkEvent::Reconnecting => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                view.update(ctx, |view, ctx| {
                    view.on_shared_session_reconnection_status_changed(true, ctx)
                });
            }
            NetworkEvent::ParticipantListUpdated(participant_list) => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };

                // A change to our role may have originated from the server,
                // make sure that our own state changes if it does.
                view.update(ctx, |view, ctx| {
                    view.on_self_role_maybe_changed(participant_list.as_ref(), ctx);
                });

                if let Some(presence_manager) = view.as_ref(ctx).shared_session_presence_manager() {
                    presence_manager.update(ctx, |presence_manager, ctx| {
                        presence_manager.update_participants(*participant_list.clone(), ctx)
                    });
                };

                if let Some(session_id) = view.as_ref(ctx).shared_session_id().cloned() {
                    SessionPermissionsManager::handle(ctx).update(
                        ctx,
                        |permissions_manager, ctx| {
                            permissions_manager.updated_guests(
                                ctx,
                                session_id,
                                participant_list.guests.clone(),
                                participant_list.pending_guests.clone(),
                            );
                        },
                    );
                }
            }
            NetworkEvent::ParticipantPresenceUpdated(update) => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };

                view.update(ctx, |view, ctx| {
                    view.on_participant_presence_updated(update, ctx);
                });
            }
            NetworkEvent::ReconnectedSuccessfully => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };

                view.update(ctx, |view, ctx| {
                    view.on_shared_session_reconnection_status_changed(false, ctx)
                });
            }
            NetworkEvent::ParticipantRoleChanged {
                participant_id,
                reason,
                role,
            } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };

                view.update(ctx, |view, ctx| {
                    view.maybe_show_role_changed_toast(participant_id, *reason, *role, ctx);
                    view.on_participant_role_changed(participant_id, *role, ctx);
                });
            }
            NetworkEvent::InputUpdated {
                block_id,
                operations,
            } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };

                view.update(ctx, |view, ctx| {
                    view.apply_viewer_shared_session_input_update(block_id, operations.clone(), ctx);
                })
            }
            NetworkEvent::RoleRequestInFlight(role_request_id) => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };

                view.update(ctx, |view, ctx| {
                    view.on_shared_session_viewer_role_request_in_flight(
                        role_request_id.clone(),
                        ctx,
                    );
                });
            }
            NetworkEvent::RoleRequestResponse(role_request_response) => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };

                view.update(ctx, |view, ctx| {
                    view.on_shared_session_role_request_response(
                        role_request_response.clone(),
                        ctx,
                    );
                });
            }
            NetworkEvent::CommandExecutionRequestFailed { reason, .. } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                view.update(ctx, |terminal_view, ctx| {
                    Self::handle_command_execution_request_failed(terminal_view, reason, ctx);
                });
            }
            NetworkEvent::WriteToPtyRequestFailed { reason } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                view.update(ctx, |terminal_view, ctx| {
                    let reason_string = write_to_pty_failure_reason_string(reason);
                    terminal_view.show_persistent_toast(reason_string, ToastFlavor::Error, ctx);
                });
            }
            NetworkEvent::LinkAccessLevelUpdated { role } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                view.update(ctx, |terminal_view, ctx| {
                    let Some(session_id) = terminal_view.shared_session_id() else {
                        return;
                    };
                    SessionPermissionsManager::handle(ctx).update(
                        ctx,
                        |permissions_manager, ctx| {
                            permissions_manager.updated_link_permissions(*session_id, *role, ctx);
                        },
                    );
                });
            }
            NetworkEvent::TeamAccessLevelUpdated { team_acl } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                view.update(ctx, |terminal_view, ctx| {
                    let Some(session_id) = terminal_view.shared_session_id() else {
                        return;
                    };
                    SessionPermissionsManager::handle(ctx).update(
                        ctx,
                        |permissions_manager, ctx| {
                            permissions_manager.updated_team_permissions(
                                *session_id,
                                team_acl.clone(),
                                ctx,
                            );
                        },
                    );
                });
            }
            NetworkEvent::LinkAccessLevelUpdateResponse { response } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                view.update(ctx, |terminal_view, ctx| match response {
                    LinkAccessLevelUpdateResponse::Ok { role } => {
                        let Some(session_id) = terminal_view.shared_session_id() else {
                            return;
                        };
                        SessionPermissionsManager::handle(ctx).update(
                            ctx,
                            |permissions_manager, ctx| {
                                permissions_manager.updated_link_permissions(
                                    *session_id,
                                    *role,
                                    ctx,
                                );
                            },
                        );
                    }
                    LinkAccessLevelUpdateResponse::Error => {
                        terminal_view.show_persistent_toast(
                            i18n::tr("Failed to update permissions for shared session").to_owned(),
                            ToastFlavor::Error,
                            ctx,
                        );
                    }
                });
            }
            NetworkEvent::TeamAccessLevelUpdateResponse { response } => {
                let Some(view) = weak_view_handle.upgrade(ctx) else {
                    return;
                };
                view.update(ctx, |terminal_view, ctx| match response {
                    TeamAccessLevelUpdateResponse::Success { team_acl, .. } => {
                        let Some(session_id) = terminal_view.shared_session_id() else {
                            return;
                        };
                        SessionPermissionsManager::handle(ctx).update(
                            ctx,
                            |permissions_manager, ctx| {
                                permissions_manager.updated_team_permissions(
                                    *session_id,
                                    team_acl.clone(),
                                    ctx,
                                );
                            },
                        );
                    }
                    TeamAccessLevelUpdateResponse::Error(_) => {
                        terminal_view.show_persistent_toast(
                            i18n::tr("Something went wrong. Please try again.").to_owned(),
                            ToastFlavor::Error,
                            ctx,
                        );
                    }
                });
            }
            NetworkEvent::AddGuestsResponse { response } => {
                if let AddGuestsResponse::Error(reason) = response {
                    let Some(view) = weak_view_handle.upgrade(ctx) else {
                        return;
                    };
                    view.update(ctx, |terminal_view, ctx| {
                        let reason_string = match reason {
                            session_sharing_protocol::common::FailedToAddGuestsReason::NotWarpUsers => {
                                i18n::tr("One or more of the emails are not Warp users.").to_owned()
                            }
                            session_sharing_protocol::common::FailedToAddGuestsReason::GuestAlreadyAdded => {
                                i18n::tr("One or more of the guests has already been added.").to_owned()
                            }
                            _ => i18n::tr("Something went wrong. Please try again.").to_owned(),
                        };
                        terminal_view.show_persistent_toast(reason_string, ToastFlavor::Error, ctx);
                    });
                }
            }
            NetworkEvent::RemoveGuestResponse { response } => {
                if let RemoveGuestResponse::Error(_) = response {
                    let Some(view) = weak_view_handle.upgrade(ctx) else {
                        return;
                    };
                    view.update(ctx, |terminal_view, ctx| {
                        terminal_view.show_persistent_toast(
                            i18n::tr("Something went wrong. Please try again.").to_owned(),
                            ToastFlavor::Error,
                            ctx,
                        );
                    });
                }
            }
            NetworkEvent::UpdatePendingUserRoleResponse { response } => {
                if let UpdatePendingUserRoleResponse::Error(_) = response {
                    let Some(view) = weak_view_handle.upgrade(ctx) else {
                        return;
                    };
                    view.update(ctx, |terminal_view, ctx| {
                        terminal_view.show_persistent_toast(
                            i18n::tr("Something went wrong. Please try again.").to_owned(),
                            ToastFlavor::Error,
                            ctx,
                        );
                    });
                }
            }
        });
    }

    fn handle_active_prompt_update(
        model: Arc<FairMutex<TerminalModel>>,
        prompt_type: ModelHandle<PromptType>,
        weak_view_handle: WeakViewHandle<TerminalView>,
        active_prompt: &ActivePrompt,
        ctx: &mut AppContext,
    ) {
        let mut model = model.lock();
        match active_prompt {
            ActivePrompt::WarpPrompt(serialized_prompt_snapshot) => {
                match serde_json::from_str::<PromptSnapshot>(serialized_prompt_snapshot) {
                    Ok(prompt_snapshot) => {
                        model.block_list_mut().set_honor_ps1(false);
                        // Overwrite the static prompt with the new snapshot.
                        prompt_type.update(ctx, |prompt_type, ctx| {
                            if let PromptType::Static { snapshot } = prompt_type {
                                *snapshot = prompt_snapshot;
                                ctx.notify();
                            } else {
                                log::warn!("Received ActivePrompt::WarpPrompt updated but prompt type is not Static");
                            }
                        });
                    }
                    Err(e) => {
                        log::error!(
                            "Failed to deserialize prompt snapshot from shared session server: {e}"
                        )
                    }
                }
            }
            ActivePrompt::PS1 => {
                // The viewer already receives bytes from the pty for the PS1 prompt, so we only need to choose to render it.
                model.block_list_mut().set_honor_ps1(true);
            }
        }
        let Some(view) = weak_view_handle.upgrade(ctx) else {
            return;
        };
        // This is needed to re-render the input if we changed prompt types.
        view.update(ctx, |view, ctx| {
            view.input().update(ctx, |input, ctx| {
                input.notify_and_notify_children(ctx);
            })
        });
    }

    fn handle_view_events(
        network: ModelHandle<Network>,
        view: &ViewHandle<TerminalView>,
        model: Arc<FairMutex<TerminalModel>>,
        ctx: &mut AppContext,
    ) {
        ctx.subscribe_to_view(view, move |view, event, ctx| match event {
            TerminalViewEvent::SelectedBlocksChanged | TerminalViewEvent::SelectedTextChanged => {
                let selection = view.read(ctx, |view, ctx| {
                    view.get_shared_session_presence_selection(ctx)
                });
                network.update(ctx, |network, _| {
                    network.send_presence_selection_if_changed(selection);
                });
            }
            TerminalViewEvent::RequestSharedSessionRole(role) => {
                network.update(ctx, |network, _| {
                    network.send_role_request(*role);
                });
            }
            TerminalViewEvent::CancelRoleRequest(role_request_id) => {
                network.update(ctx, |network, _| {
                    network.send_cancel_role_request(role_request_id.clone());
                });
            }
            TerminalViewEvent::InputEditorUpdated {
                block_id,
                operations,
            } => {
                let should_send_input_update = {
                    let model = model.lock();
                    model.block_list().active_block_id() == block_id
                        && model.shared_session_status().is_executor()
                };
                if should_send_input_update {
                    network.update(ctx, |network, _| {
                        network.send_input_update(block_id, operations.iter());
                    });
                }
            }
            TerminalViewEvent::ExecuteCommand(ExecuteCommandEvent {
                command, source, ..
            }) => {
                // For a viewer, only the SharedSession execution source is valid.
                let CommandExecutionSource::SharedSession { block_id, .. } = source
                else {
                    log::warn!("Got a TerminalViewEvent::ExecuteCommand in viewer::TerminalManager where the source was not SharedSession");
                    return;
                };

                // If the block ID has become stale by the time we get here,
                // we don't need to send this update to the server.
                if model.lock().block_list().active_block_id() != block_id {
                    return;
                }

                // Only send command execution request if the viewer is an executor.
                if model.lock().shared_session_status().is_executor() {
                    network.update(ctx, |network, _| {
                        network.send_command_execution_request(block_id, command.to_owned());
                    });
                }
            }
            TerminalViewEvent::RejoinCurrentSession => {
                network.update(ctx, |network, ctx| {
                    network.reauthenticate_viewer(ctx);
                });
            }
            TerminalViewEvent::ReportViewerTerminalSize { window_size } => {
                network.update(ctx, |network, _| {
                    network.send_report_terminal_size(*window_size);
                });
            }
            TerminalViewEvent::UpdateSessionLinkPermissions { role } => {
                network.update(ctx, |network, _| {
                    network.send_link_permission_update(*role);
                });
            }
            TerminalViewEvent::UpdateSessionTeamPermissions { role, team_uid } => {
                network.update(ctx, |network, _| {
                    network.send_team_permission_update(*role, team_uid.clone());
                });
            }
            TerminalViewEvent::AddGuests { emails, role } => {
                network.update(ctx, |network, _| {
                    network.send_add_guests(emails.clone(), *role);
                });
            }
            TerminalViewEvent::RemoveGuest { user_uid } => {
                network.update(ctx, |network, _| {
                    network.send_remove_guest(*user_uid);
                });
            }
            TerminalViewEvent::RemovePendingGuest { email } => {
                network.update(ctx, |network, _| {
                    network.send_remove_pending_guest(email.clone());
                });
            }
            TerminalViewEvent::UpdateUserRole { user_uid, role } => {
                network.update(ctx, |network, _| {
                    network.send_user_role_update(*user_uid, *role);
                });
            }
            TerminalViewEvent::UpdatePendingUserRole { email, role } => {
                network.update(ctx, |network, _| {
                    network.send_pending_user_role_update(email.clone(), *role);
                });
            }
            _ => (),
        });
    }

    fn handle_network_status_events(
        view: &ViewHandle<TerminalView>,
        network: ModelHandle<Network>,
        ctx: &mut AppContext,
    ) {
        let weak_view_handle = view.downgrade();
        let network_status = NetworkStatus::handle(ctx);

        ctx.subscribe_to_model(&network_status, move |_, event, ctx| {
            let Some(view) = weak_view_handle.upgrade(ctx) else {
                return;
            };
            let NetworkStatusEvent::NetworkStatusChanged { new_status } = event;
            match new_status {
                NetworkStatusKind::Online => {
                    if network.as_ref(ctx).is_connected() {
                        view.update(ctx, |view, ctx| {
                            view.on_shared_session_reconnection_status_changed(false, ctx)
                        });
                    }
                }
                NetworkStatusKind::Offline => {
                    view.update(ctx, |view, ctx| {
                        view.on_shared_session_reconnection_status_changed(true, ctx)
                    });
                }
            }
        });
    }

    fn shared_session_ended(
        terminal_view: &ViewHandle<TerminalView>,
        model: Arc<FairMutex<TerminalModel>>,
        ctx: &mut AppContext,
    ) {
        let terminal_view_id = terminal_view.id();

        Manager::handle(ctx).update(ctx, |manager, _| {
            manager.left_share(terminal_view_id);
        });

        terminal_view.update(ctx, |terminal_view, ctx| {
            terminal_view.on_session_share_ended(ctx);
        });

        model
            .lock()
            .set_shared_session_status(SharedSessionStatus::FinishedViewer);
        model
            .lock()
            .clear_write_to_pty_events_for_shared_session_tx();
    }
}

impl crate::terminal::TerminalManager for TerminalManager {
    fn model(&self) -> Arc<FairMutex<TerminalModel>> {
        self.model.clone()
    }

    fn view(&self) -> ViewHandle<TerminalView> {
        self.view.clone()
    }

    fn on_view_detached(&self, detach_type: DetachType, app: &mut AppContext) {
        // Keep the network + shared-session state alive for non-permanent detaches:
        // - `HiddenForClose`: the pane may be restored from the undo-close stack within the
        //   grace window (~60s default). If the tab is never restored, we'll be invoked again
        //   with `Closed` from the grace-period expiry and tear down then.
        // - `Moved`: the same `TerminalManager` is reused in the target pane group (the
        //   `Box<dyn AnyPaneContent>` is transferred via `remove_pane_for_move` and then
        //   immediately re-attached), so tearing down the network would break the live
        //   session.
        if !matches!(detach_type, DetachType::Closed) {
            return;
        }

        self.network.update(app, |network, _| {
            network.close_without_reconnection();
        });
        self.model
            .lock()
            .set_shared_session_status(SharedSessionStatus::FinishedViewer);
        self.view
            .update(app, |view, ctx| view.on_session_share_ended(ctx));
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
