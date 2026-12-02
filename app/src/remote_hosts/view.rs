//! The remote hosts list in the left panel.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use pathfinder_color::ColorU;
use remote_hosts::command::{
    remote_history_command, ssh_login_command, validate_session_name, worker_attach_command,
    SessionNameError, Target, MAX_SESSION_NAME_CHARS,
};
use remote_hosts::probe::ProbeFailure;
use warp_core::ui::theme::color::internal_colors;
use warp_core::ui::Icon as WarpIcon;
use warpui::elements::{
    ClippedScrollStateHandle, ClippedScrollable, ConstrainedBox, Container, CornerRadius,
    CrossAxisAlignment, Empty, Fill as ElementFill, Flex, Hoverable, MainAxisSize,
    MouseStateHandle, Padding, ParentElement, Radius, ScrollbarWidth, Shrinkable, Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::platform::Cursor;
use warpui::text_layout::ClipConfig;
use warpui::ui_components::button::ButtonVariant;
use warpui::ui_components::components::{Coords, UiComponent, UiComponentStyles};
use warpui::ui_components::text_input::TextInput;
use warpui::{
    AppContext, Element, Entity, ModelHandle, SingletonEntity, TypedActionView, View, ViewContext,
    ViewHandle,
};

use super::{worker_path, HostEntry, HostKey, HostSource, HostStatus, OfflineReason, RemoteHosts};
use crate::appearance::Appearance;
use crate::editor::{EditorView, Event as EditorEvent, SingleLineEditorOptions, TextOptions};
use crate::terminal::shell::ShellType;

const HORIZONTAL_PADDING: f32 = 8.;
const STATUS_DOT_SIZE: f32 = 8.;
const ICON_BUTTON_SIZE: f32 = 14.;

#[derive(Default)]
struct HostMouseStates {
    row: MouseStateHandle,
    connect: MouseStateHandle,
    login: MouseStateHandle,
    /// The heading of the session list, which folds it.
    sessions_heading: MouseStateHandle,
    sessions_scroll: ClippedScrollStateHandle,
    sessions: HashMap<String, SessionMouseStates>,
}

#[derive(Default)]
struct SessionMouseStates {
    row: MouseStateHandle,
}

/// How many sessions the list shows before it scrolls.
const MAX_VISIBLE_SESSIONS: usize = 10;
/// The height of a session row and the space between rows.
const SESSION_ROW_HEIGHT: f32 = 22.;
const SESSION_ROW_SPACING: f32 = 2.;

/// What a session row says about the session.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionState {
    Running,
    RunningProgram,
    Exited,
}

pub struct RemoteHostsPanel {
    model: ModelHandle<RemoteHosts>,
    expanded: Option<HostKey>,
    session_editor: ViewHandle<EditorView>,
    /// Hosts whose session list is folded.
    folded_sessions: HashSet<HostKey>,
    /// Why the typed session name cannot be used.
    session_error: Option<String>,
    scroll_state: ClippedScrollStateHandle,
    refresh_button: MouseStateHandle,
    edit_button: MouseStateHandle,
    host_mouse_states: HashMap<HostKey, HostMouseStates>,
}

#[derive(Clone, Debug)]
pub enum RemoteHostsPanelAction {
    Refresh,
    EditConfig,
    ToggleHost(HostKey),
    /// Connects to the expanded host with the typed session name.
    Connect,
    AttachSession {
        key: HostKey,
        session: String,
    },
    SshLogin(HostKey),
    /// Folds or unfolds a host's session list.
    ToggleSessions(HostKey),
}

pub enum RemoteHostsPanelEvent {
    /// Open a new terminal tab titled `title` and run `command` in it. With `remote_shell`,
    /// the command opens that shell remotely and the tab sets it up for Ferry's blocks;
    /// `was_set_up_before` says the shell already existed and may carry an earlier setup, and
    /// `after_setup` is run in it once it is set up.
    RunInNewTab {
        /// The remote host, whose tabs are kept together in a tab group named after it.
        host: String,
        title: String,
        command: String,
        remote_shell: Option<ShellType>,
        was_set_up_before: bool,
        after_setup: Option<String>,
        /// The ferry-ssh-worker session the command attaches to: a tab already attached to it
        /// is shown instead of opening another.
        session: Option<String>,
    },
    OpenFile(PathBuf),
}

impl RemoteHostsPanel {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        let model = RemoteHosts::handle(ctx);
        ctx.subscribe_to_model(&model, |me, _, _, ctx| {
            me.sync_mouse_states(ctx);
            ctx.notify();
        });

        let session_editor = ctx.add_typed_action_view(|ctx| {
            let appearance = Appearance::as_ref(ctx);
            let options = SingleLineEditorOptions {
                text: TextOptions::ui_text(Some(12.), appearance),
                ..Default::default()
            };
            EditorView::single_line(options, ctx)
        });
        session_editor.update(ctx, |editor, ctx| {
            editor.set_placeholder_text(i18n::tr("Session name"), ctx);
        });
        ctx.subscribe_to_view(&session_editor, |me, _, event, ctx| match event {
            EditorEvent::Enter => me.connect_with_typed_name(ctx),
            EditorEvent::Edited(_) => {
                if me.session_error.take().is_some() {
                    ctx.notify();
                }
            }
            _ => {}
        });

        let mut panel = Self {
            model,
            expanded: None,
            session_editor,
            folded_sessions: HashSet::new(),
            session_error: None,
            scroll_state: Default::default(),
            refresh_button: Default::default(),
            edit_button: Default::default(),
            host_mouse_states: HashMap::new(),
        };
        panel.sync_mouse_states(ctx);
        panel
    }

    /// Called when the panel is shown: checks the hosts unless that happened moments ago.
    pub fn on_shown(&mut self, ctx: &mut ViewContext<Self>) {
        self.model
            .update(ctx, |model, ctx| model.refresh_if_stale(ctx));
    }

    /// Mouse states are created once per host and session and then kept, as the UI framework
    /// requires.
    fn sync_mouse_states(&mut self, ctx: &mut ViewContext<Self>) {
        let model = self.model.as_ref(ctx);
        self.host_mouse_states
            .retain(|key, _| model.entries().iter().any(|entry| entry.key == *key));
        for entry in model.entries() {
            let states = self.host_mouse_states.entry(entry.key.clone()).or_default();
            if let Some(HostStatus::Online { listing, .. }) = model.status(&entry.key) {
                states
                    .sessions
                    .retain(|name, _| listing.sessions.iter().any(|s| s.name == *name));
                for session in &listing.sessions {
                    states.sessions.entry(session.name.clone()).or_default();
                }
            }
        }
        if let Some(expanded) = &self.expanded {
            if !model.entries().iter().any(|entry| entry.key == *expanded) {
                self.expanded = None;
            }
        }
    }

    fn connect_with_typed_name(&mut self, ctx: &mut ViewContext<Self>) {
        let Some(key) = self.expanded.clone() else {
            return;
        };
        let typed = self.session_editor.as_ref(ctx).buffer_text(ctx);
        match validate_session_name(&typed) {
            Ok(name) => {
                let name = name.to_owned();
                self.connect(&key, &name, ctx);
            }
            Err(error) => {
                self.session_error = Some(session_name_error_text(&error));
                ctx.notify();
            }
        }
    }

    fn connect(&mut self, key: &HostKey, session: &str, ctx: &mut ViewContext<Self>) {
        let model = self.model.as_ref(ctx);
        let Some(entry) = model.entries().iter().find(|entry| entry.key == *key) else {
            return;
        };
        let Some(HostStatus::Online { target, listing }) = model.status(key) else {
            return;
        };
        // Typing Ferry's shell setup into a session where a program is running would go to that
        // program, so only a shell waiting at its prompt is set up.
        let existing = listing.session(session);
        let is_busy = existing.is_some_and(|session| session.busy);
        // PowerShell cannot be set up by typing into it, so on Windows hosts only a session
        // whose shell started with Ferry's integration loaded is taken over as set up (one
        // being started is too, once it says so); others run as a plain terminal, with their
        // earlier output replayed on attach.
        let is_integrated = existing.is_some_and(|session| session.integrated);
        let remote_shell = if is_busy {
            None
        } else {
            ShellType::from_name(listing.shell_of(session))
                .filter(|shell| *shell != ShellType::PowerShell || is_integrated)
        };
        // Earlier output replayed on attach would end up in the block that the setup hides, so
        // an existing session set up again shows it with a history command afterwards instead.
        let after_setup = match (existing, remote_shell, &listing.worker) {
            (Some(_), Some(shell), Some(remote_worker)) => Some(remote_history_command(
                remote_worker,
                shell == ShellType::PowerShell,
            )),
            _ => None,
        };
        let command = worker_attach_command(
            &worker_path(),
            model.config_path(),
            target,
            session,
            after_setup.as_ref().map(|_| 0),
        );
        // The tab joins the host's tab group, which shows the host's name.
        let host = entry.name.clone();
        let title = session.to_owned();
        let was_set_up_before = existing.is_some();
        self.session_error = None;
        ctx.emit(RemoteHostsPanelEvent::RunInNewTab {
            host,
            title,
            command,
            remote_shell,
            was_set_up_before,
            after_setup,
            session: Some(session.to_owned()),
        });
        // The session list changes once the session has started (or started again).
        let key = key.clone();
        self.model.update(ctx, |model, ctx| {
            model.check_host_later(&key, Duration::from_secs(5), ctx)
        });
        ctx.notify();
    }

    fn ssh_login(&mut self, key: &HostKey, ctx: &mut ViewContext<Self>) {
        let model = self.model.as_ref(ctx);
        let Some(entry) = model.entries().iter().find(|entry| entry.key == *key) else {
            return;
        };
        let Some(target) = model.status(key).and_then(login_target) else {
            return;
        };
        let command = ssh_login_command(model.config_path(), &target);
        let host = entry.name.clone();
        let title = "ssh".to_owned();
        ctx.emit(RemoteHostsPanelEvent::RunInNewTab {
            host,
            title,
            command,
            remote_shell: None,
            was_set_up_before: false,
            after_setup: None,
            session: None,
        });
    }

    fn render_header(&self, appearance: &Appearance, app: &AppContext) -> Box<dyn Element> {
        let theme = appearance.theme();
        let main_text = theme.main_text_color(theme.background());
        let model = self.model.as_ref(app);
        let title = Text::new_inline(
            i18n::tr("Remote hosts").to_owned(),
            appearance.ui_font_family(),
            13.,
        )
        .with_style(Properties::default().weight(Weight::Bold))
        .with_color(main_text.into())
        .finish();

        let refresh = icon_button(
            WarpIcon::Refresh,
            if model.is_checking() {
                i18n::tr("Checking…")
            } else {
                i18n::tr("Check again")
            },
            self.refresh_button.clone(),
            RemoteHostsPanelAction::Refresh,
            appearance,
        );
        let edit = icon_button(
            WarpIcon::Pencil,
            i18n::tr("Edit ~/.ferry/ssh_config"),
            self.edit_button.clone(),
            RemoteHostsPanelAction::EditConfig,
            appearance,
        );

        Container::new(
            Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(4.)
                .with_child(Shrinkable::new(1., title).finish())
                .with_child(refresh)
                .with_child(edit)
                .finish(),
        )
        .with_padding(
            Padding::uniform(6.)
                .with_left(HORIZONTAL_PADDING)
                .with_right(HORIZONTAL_PADDING),
        )
        .finish()
    }

    fn render_notes(&self, appearance: &Appearance, app: &AppContext) -> Vec<Box<dyn Element>> {
        let model = self.model.as_ref(app);
        let mut notes = Vec::new();
        if model.entries().is_empty() {
            notes.push(i18n::tr(
                "No hosts yet. Add them to ~/.ferry/ssh_config (pencil button above), in the same format as ~/.ssh/config.",
            ));
        }
        if !model.is_signed_in() {
            notes.push(i18n::tr(
                "Sign in to also see your other devices with Ferry installed.",
            ));
        } else if model.devices_error().is_some() {
            notes.push(i18n::tr("Could not get the list of your other devices."));
        }
        notes
            .into_iter()
            .map(|note| {
                Container::new(small_text(note, sub_text_color(appearance), appearance))
                    .with_padding(
                        Padding::uniform(4.)
                            .with_left(HORIZONTAL_PADDING)
                            .with_right(HORIZONTAL_PADDING),
                    )
                    .finish()
            })
            .collect()
    }

    fn render_host(
        &self,
        entry: &HostEntry,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let theme = appearance.theme();
        let model = self.model.as_ref(app);
        let status = model.status(&entry.key);
        let is_expanded = self.expanded.as_ref() == Some(&entry.key);
        let Some(states) = self.host_mouse_states.get(&entry.key) else {
            return Empty::new().finish();
        };

        let dot_color = match status {
            Some(HostStatus::Online { .. }) => theme.ui_green_color(),
            Some(HostStatus::Offline(_)) => theme.ui_error_color(),
            Some(HostStatus::Checking) | None => sub_text_color(appearance),
        };
        let dot = ConstrainedBox::new(
            Container::new(Empty::new().finish())
                .with_background_color(dot_color)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(STATUS_DOT_SIZE / 2.)))
                .finish(),
        )
        .with_width(STATUS_DOT_SIZE)
        .with_height(STATUS_DOT_SIZE)
        .finish();

        let mut name_line = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(6.)
            .with_child(
                Shrinkable::new(
                    1.,
                    Text::new_inline(entry.name.clone(), appearance.ui_font_family(), 13.)
                        .with_clip(ClipConfig::ellipsis())
                        .with_color(theme.main_text_color(theme.background()).into())
                        .finish(),
                )
                .finish(),
            );
        if let Some(badge) = source_badge(&entry.source) {
            name_line.add_child(
                Text::new_inline(badge.to_owned(), appearance.ui_font_family(), 10.)
                    .with_color(sub_text_color(appearance))
                    .finish(),
            );
        }
        let summary = Flex::column()
            .with_child(name_line.finish())
            .with_child(
                Text::new_inline(entry.address.clone(), appearance.ui_font_family(), 11.)
                    .with_clip(ClipConfig::ellipsis())
                    .with_color(sub_text_color(appearance))
                    .finish(),
            )
            .finish();

        let key = entry.key.clone();
        let row = Hoverable::new(states.row.clone(), move |hover| {
            let content = Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(8.)
                .with_child(dot)
                .with_child(Shrinkable::new(1., summary).finish())
                .finish();
            let mut container = Container::new(content)
                .with_padding(Padding::uniform(6.))
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)));
            if is_expanded {
                container = container.with_background(internal_colors::fg_overlay_2(theme));
            } else if hover.is_hovered() {
                container = container.with_background(internal_colors::fg_overlay_1(theme));
            }
            container.finish()
        })
        .on_click(move |ctx, _, _| {
            ctx.dispatch_typed_action(RemoteHostsPanelAction::ToggleHost(key.clone()));
        })
        .with_cursor(Cursor::PointingHand)
        .finish();

        let mut column = Flex::column().with_child(row);
        if is_expanded {
            column.add_child(
                Container::new(self.render_details(entry, status, states, appearance))
                    .with_padding(Padding::uniform(6.).with_left(22.))
                    .finish(),
            );
        }
        Container::new(column.finish())
            .with_padding(
                Padding::uniform(1.)
                    .with_left(HORIZONTAL_PADDING - 2.)
                    .with_right(HORIZONTAL_PADDING - 2.),
            )
            .finish()
    }

    fn render_details(
        &self,
        entry: &HostEntry,
        status: Option<&HostStatus>,
        states: &HostMouseStates,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let sub_text = sub_text_color(appearance);
        let mut column = Flex::column().with_spacing(6.);
        if let HostSource::Discovered {
            last_seen: Some(last_seen),
            ..
        } = &entry.source
        {
            if let Some(ago) = time_ago(last_seen) {
                column.add_child(small_text(
                    &i18n::tr!("Ferry last reported {ago}", ago = ago),
                    sub_text,
                    appearance,
                ));
            }
        }
        match status {
            None | Some(HostStatus::Checking) => {
                column.add_child(small_text(i18n::tr("Checking…"), sub_text, appearance));
            }
            Some(HostStatus::Online { listing, .. }) => {
                column.add_child(self.render_connect_row(states, appearance));
                if let Some(error) = &self.session_error {
                    column.add_child(small_text(
                        error,
                        appearance.theme().ui_error_color(),
                        appearance,
                    ));
                }
                if listing.installed_now {
                    column.add_child(small_text(
                        i18n::tr("ferry-ssh-worker was installed on this host."),
                        sub_text,
                        appearance,
                    ));
                }
                if listing.sessions.is_empty() {
                    column.add_child(small_text(
                        i18n::tr("No sessions yet. Type a name to create one."),
                        sub_text,
                        appearance,
                    ));
                } else {
                    let is_folded = self.folded_sessions.contains(&entry.key);
                    column.add_child(render_sessions_heading(
                        &entry.key,
                        listing.sessions.len(),
                        is_folded,
                        states.sessions_heading.clone(),
                        appearance,
                    ));
                    if !is_folded {
                        column.add_child(self.render_session_list(
                            entry,
                            &listing.sessions,
                            states,
                            appearance,
                        ));
                    }
                }
            }
            Some(HostStatus::Offline(reason)) => {
                column.add_child(small_text(
                    &offline_reason_text(reason),
                    appearance.theme().ui_error_color(),
                    appearance,
                ));
                if login_target(status.expect("status is known here")).is_some() {
                    let key = entry.key.clone();
                    column.add_child(
                        appearance
                            .ui_builder()
                            .button(ButtonVariant::Outlined, states.login.clone())
                            .with_centered_text_label(
                                i18n::tr("Log in with SSH in a new tab").to_owned(),
                            )
                            .with_style(small_button_style())
                            .build()
                            .with_cursor(Cursor::PointingHand)
                            .on_click(move |ctx, _, _| {
                                ctx.dispatch_typed_action(RemoteHostsPanelAction::SshLogin(
                                    key.clone(),
                                ))
                            })
                            .finish(),
                    );
                }
            }
        }
        column.finish()
    }

    /// The host's sessions, scrolling when there are more than [`MAX_VISIBLE_SESSIONS`].
    fn render_session_list(
        &self,
        entry: &HostEntry,
        sessions: &[remote_hosts::probe::WorkerSession],
        states: &HostMouseStates,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let mut list = Flex::column().with_spacing(SESSION_ROW_SPACING);
        for session in sessions {
            let Some(mouse_states) = states.sessions.get(&session.name) else {
                continue;
            };
            let state = if session.exited {
                SessionState::Exited
            } else if session.busy {
                SessionState::RunningProgram
            } else {
                SessionState::Running
            };
            list.add_child(
                ConstrainedBox::new(render_session_row(
                    &entry.key,
                    &session.name,
                    state,
                    mouse_states,
                    appearance,
                ))
                .with_height(SESSION_ROW_HEIGHT)
                .finish(),
            );
        }
        if sessions.len() <= MAX_VISIBLE_SESSIONS {
            return list.finish();
        }
        let theme = appearance.theme();
        let visible = MAX_VISIBLE_SESSIONS as f32;
        ConstrainedBox::new(
            ClippedScrollable::vertical(
                states.sessions_scroll.clone(),
                list.finish(),
                ScrollbarWidth::Custom(4.),
                theme.nonactive_ui_detail().into(),
                theme.active_ui_detail().into(),
                ElementFill::None,
            )
            .with_overlayed_scrollbar()
            .finish(),
        )
        .with_height(visible * SESSION_ROW_HEIGHT + (visible - 1.) * SESSION_ROW_SPACING)
        .finish()
    }

    fn render_connect_row(
        &self,
        states: &HostMouseStates,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let theme = appearance.theme();
        let input = Container::new(
            TextInput::new(
                self.session_editor.clone(),
                UiComponentStyles::default()
                    .set_background(ElementFill::None)
                    .set_border_radius(CornerRadius::with_all(Radius::Pixels(0.)))
                    .set_border_width(0.),
            )
            .build()
            .finish(),
        )
        .with_padding(Padding::uniform(3.).with_left(6.).with_right(6.))
        .with_background(internal_colors::fg_overlay_1(theme))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
        .finish();
        let connect = appearance
            .ui_builder()
            .button(ButtonVariant::Accent, states.connect.clone())
            .with_centered_text_label(i18n::tr("Connect").to_owned())
            .with_style(small_button_style())
            .build()
            .with_cursor(Cursor::PointingHand)
            .on_click(|ctx, _, _| ctx.dispatch_typed_action(RemoteHostsPanelAction::Connect))
            .finish();
        Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(6.)
            .with_child(Shrinkable::new(1., input).finish())
            .with_child(connect)
            .finish()
    }
}

impl Entity for RemoteHostsPanel {
    type Event = RemoteHostsPanelEvent;
}

impl View for RemoteHostsPanel {
    fn ui_name() -> &'static str {
        "RemoteHostsPanel"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let model = self.model.as_ref(app);

        let mut list = Flex::column();
        for note in self.render_notes(appearance, app) {
            list.add_child(note);
        }
        for entry in model.entries() {
            list.add_child(self.render_host(entry, appearance, app));
        }
        let scrollable = ClippedScrollable::vertical(
            self.scroll_state.clone(),
            list.finish(),
            ScrollbarWidth::Custom(4.),
            theme.nonactive_ui_detail().into(),
            theme.active_ui_detail().into(),
            ElementFill::None,
        )
        .with_overlayed_scrollbar()
        .finish();

        Flex::column()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(self.render_header(appearance, app))
            .with_child(Shrinkable::new(1., scrollable).finish())
            .finish()
    }
}

impl TypedActionView for RemoteHostsPanel {
    type Action = RemoteHostsPanelAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            RemoteHostsPanelAction::Refresh => {
                self.model.update(ctx, |model, ctx| model.refresh(ctx));
            }
            RemoteHostsPanelAction::EditConfig => {
                match self.model.as_ref(ctx).ensure_config_file() {
                    Ok(path) => {
                        let path = path.to_owned();
                        ctx.emit(RemoteHostsPanelEvent::OpenFile(path));
                    }
                    Err(error) => log::warn!("Could not create the remote hosts config: {error}"),
                }
            }
            RemoteHostsPanelAction::ToggleHost(key) => {
                if self.expanded.as_ref() == Some(key) {
                    self.expanded = None;
                } else {
                    self.expanded = Some(key.clone());
                    self.session_error = None;
                    self.session_editor.update(ctx, |editor, ctx| {
                        editor.clear_buffer_and_reset_undo_stack(ctx);
                    });
                    let is_online = self
                        .model
                        .as_ref(ctx)
                        .status(key)
                        .is_some_and(HostStatus::is_online);
                    if is_online {
                        ctx.focus(&self.session_editor);
                    }
                    self.model
                        .update(ctx, |model, ctx| model.refresh_if_stale(ctx));
                }
                ctx.notify();
            }
            RemoteHostsPanelAction::Connect => self.connect_with_typed_name(ctx),
            RemoteHostsPanelAction::AttachSession { key, session } => {
                self.connect(key, session, ctx);
            }
            RemoteHostsPanelAction::SshLogin(key) => self.ssh_login(key, ctx),
            RemoteHostsPanelAction::ToggleSessions(key) => {
                if !self.folded_sessions.remove(key) {
                    self.folded_sessions.insert(key.clone());
                }
                ctx.notify();
            }
        }
    }
}

fn render_session_row(
    key: &HostKey,
    name: &str,
    state: SessionState,
    mouse_states: &SessionMouseStates,
    appearance: &Appearance,
) -> Box<dyn Element> {
    let theme = appearance.theme();
    let main_text: ColorU = theme.main_text_color(theme.background()).into();
    let sub_text = sub_text_color(appearance);
    let font = appearance.ui_font_family();
    let label = name.to_owned();
    let (state_text, state_color) = match state {
        SessionState::Running => (i18n::tr("running"), theme.ui_green_color()),
        SessionState::RunningProgram => (i18n::tr("running a program"), theme.ui_green_color()),
        SessionState::Exited => (i18n::tr("exited"), sub_text),
    };
    let name_color = if state == SessionState::Exited {
        sub_text
    } else {
        main_text
    };
    // Clicking an exited session starts it again, with its earlier output.
    let attach = RemoteHostsPanelAction::AttachSession {
        key: key.clone(),
        session: name.to_owned(),
    };
    Hoverable::new(mouse_states.row.clone(), move |hover| {
        let row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(6.)
            .with_child(
                ConstrainedBox::new(WarpIcon::Terminal.to_warpui_icon(sub_text.into()).finish())
                    .with_width(12.)
                    .with_height(12.)
                    .finish(),
            )
            .with_child(
                Shrinkable::new(
                    1.,
                    Text::new_inline(label.clone(), font, 12.)
                        .with_clip(ClipConfig::ellipsis())
                        .with_color(name_color)
                        .finish(),
                )
                .finish(),
            )
            .with_child(
                Text::new_inline(state_text.to_owned(), font, 10.)
                    .with_color(state_color)
                    .finish(),
            );
        let mut container = Container::new(row.finish())
            .with_padding(Padding::uniform(3.).with_left(4.))
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)));
        if hover.is_hovered() {
            container = container.with_background(internal_colors::fg_overlay_2(theme));
        }
        container.finish()
    })
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(attach.clone()))
    .with_cursor(Cursor::PointingHand)
    .finish()
}

/// The heading of a host's session list, which folds and unfolds it.
fn render_sessions_heading(
    key: &HostKey,
    count: usize,
    is_folded: bool,
    mouse_state: MouseStateHandle,
    appearance: &Appearance,
) -> Box<dyn Element> {
    let theme = appearance.theme();
    let sub_text = sub_text_color(appearance);
    let font = appearance.ui_font_family();
    let label = i18n::tr!("Sessions ({count}, click one to attach)", count = count);
    let chevron = if is_folded {
        WarpIcon::ChevronRight
    } else {
        WarpIcon::ChevronDown
    };
    let toggle = RemoteHostsPanelAction::ToggleSessions(key.clone());
    Hoverable::new(mouse_state, move |hover| {
        let row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(4.)
            .with_child(
                ConstrainedBox::new(chevron.to_warpui_icon(sub_text.into()).finish())
                    .with_width(12.)
                    .with_height(12.)
                    .finish(),
            )
            .with_child(
                Text::new_inline(label.clone(), font, 11.)
                    .with_color(sub_text)
                    .finish(),
            );
        let mut container = Container::new(row.finish())
            .with_padding(Padding::uniform(2.))
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)));
        if hover.is_hovered() {
            container = container.with_background(internal_colors::fg_overlay_2(theme));
        }
        container.finish()
    })
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(toggle.clone()))
    .with_cursor(Cursor::PointingHand)
    .finish()
}

fn icon_button(
    icon: WarpIcon,
    tooltip: &str,
    mouse_state: MouseStateHandle,
    action: RemoteHostsPanelAction,
    appearance: &Appearance,
) -> Box<dyn Element> {
    let theme = appearance.theme();
    let sub_text = theme.sub_text_color(theme.background());
    let main_text = theme.main_text_color(theme.background());
    let tooltip = tooltip.to_owned();
    let ui_builder = appearance.ui_builder().clone();
    Hoverable::new(mouse_state, move |hover| {
        let icon = ConstrainedBox::new(
            icon.to_warpui_icon(if hover.is_hovered() {
                main_text
            } else {
                sub_text
            })
            .finish(),
        )
        .with_width(ICON_BUTTON_SIZE)
        .with_height(ICON_BUTTON_SIZE)
        .finish();
        let mut container = Container::new(icon)
            .with_padding(Padding::uniform(3.))
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)));
        if hover.is_hovered() {
            container = container.with_background(internal_colors::fg_overlay_2(theme));
        }
        let button = container.finish();
        if hover.is_hovered() {
            let mut stack = warpui::elements::Stack::new().with_child(button);
            stack.add_positioned_overlay_child(
                ui_builder.tool_tip(tooltip.clone()).build().finish(),
                warpui::elements::OffsetPositioning::offset_from_parent(
                    pathfinder_geometry::vector::vec2f(0., 4.),
                    warpui::elements::ParentOffsetBounds::WindowByPosition,
                    warpui::elements::ParentAnchor::BottomMiddle,
                    warpui::elements::ChildAnchor::TopMiddle,
                ),
            );
            stack.finish()
        } else {
            button
        }
    })
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
    .with_cursor(Cursor::PointingHand)
    .finish()
}

fn small_text(text: &str, color: ColorU, appearance: &Appearance) -> Box<dyn Element> {
    Text::new(text.to_owned(), appearance.ui_font_family(), 11.)
        .with_color(color)
        .finish()
}

fn sub_text_color(appearance: &Appearance) -> ColorU {
    let theme = appearance.theme();
    theme.sub_text_color(theme.background()).into()
}

fn small_button_style() -> UiComponentStyles {
    UiComponentStyles {
        font_size: Some(12.),
        padding: Some(Coords {
            top: 4.,
            bottom: 4.,
            left: 10.,
            right: 10.,
        }),
        ..Default::default()
    }
}

fn source_badge(source: &HostSource) -> Option<&'static str> {
    match source {
        HostSource::Ferry => None,
        HostSource::SshConfig => Some("~/.ssh"),
        HostSource::Discovered { .. } => Some(i18n::tr("discovered")),
    }
}

/// Where a manual `ssh` login would go: only offered when logging in itself is the problem.
fn login_target(status: &HostStatus) -> Option<Target> {
    match status {
        HostStatus::Offline(OfflineReason::Probe {
            failure:
                ProbeFailure::HostKeyUnknown
                | ProbeFailure::AuthFailed
                | ProbeFailure::UnexpectedOutput(_)
                | ProbeFailure::Other(_),
            target,
        }) => target.clone(),
        HostStatus::Offline(
            OfflineReason::Probe { .. }
            | OfflineReason::NoWorker { .. }
            | OfflineReason::NoSshServer
            | OfflineReason::NoReachableAddress
            | OfflineReason::NoLocalWorker,
        )
        | HostStatus::Online { .. }
        | HostStatus::Checking => None,
    }
}

fn offline_reason_text(reason: &OfflineReason) -> String {
    match reason {
        OfflineReason::Probe { failure, .. } => match failure {
            ProbeFailure::UnknownHost => i18n::tr("The host name could not be found.").to_owned(),
            ProbeFailure::Unreachable => i18n::tr("The host cannot be reached.").to_owned(),
            ProbeFailure::Refused => {
                i18n::tr("The connection was refused. Is an SSH server running there?").to_owned()
            }
            ProbeFailure::TimedOut => i18n::tr("The host did not answer in time.").to_owned(),
            ProbeFailure::HostKeyUnknown => i18n::tr(
                "This host's key has not been confirmed yet. Log in once with SSH to confirm it.",
            )
            .to_owned(),
            ProbeFailure::HostKeyChanged => i18n::tr(
                "This host's key has changed since it was recorded in known_hosts. If you did not expect that, someone may be intercepting the connection.",
            )
            .to_owned(),
            ProbeFailure::AuthFailed => i18n::tr(
                "Logging in needs a password or a key that is not available. Set up key login (for example with ssh-copy-id) to connect from here.",
            )
            .to_owned(),
            ProbeFailure::UnexpectedOutput(detail) | ProbeFailure::Other(detail) => {
                i18n::tr!("The check failed: {detail}", detail = detail)
            }
        },
        OfflineReason::NoWorker { os, arch } => i18n::tr!(
            "This host ({os} {arch}) has no ferry-ssh-worker, and this computer's cannot run there. Install Ferry on it first.",
            os = os,
            arch = arch
        ),
        OfflineReason::NoSshServer => {
            i18n::tr("No SSH server is running on this device.").to_owned()
        }
        OfflineReason::NoReachableAddress => {
            i18n::tr("None of this device's addresses can be reached from here.").to_owned()
        }
        OfflineReason::NoLocalWorker => {
            i18n::tr("ferry-ssh-worker could not be started on this computer.").to_owned()
        }
    }
}

fn session_name_error_text(error: &SessionNameError) -> String {
    match error {
        SessionNameError::Empty => i18n::tr("Enter a session name first.").to_owned(),
        SessionNameError::TooLong => i18n::tr!(
            "Session names can have at most {max} characters.",
            max = MAX_SESSION_NAME_CHARS
        ),
        SessionNameError::InvalidCharacter(c) => i18n::tr!(
            "Session names can only use letters, digits, \".\", \"_\" and \"-\", not \"{char}\".",
            char = c
        ),
    }
}

/// How long ago an RFC 3339 timestamp was, for example "5 minutes ago".
fn time_ago(timestamp: &str) -> Option<String> {
    let then = chrono::DateTime::parse_from_rfc3339(timestamp).ok()?;
    let seconds = (chrono::Utc::now() - then.with_timezone(&chrono::Utc))
        .num_seconds()
        .max(0);
    Some(if seconds < 60 {
        i18n::tr("just now").to_owned()
    } else if seconds < 3600 {
        i18n::tr!("{n} minutes ago", n = seconds / 60)
    } else if seconds < 86400 {
        i18n::tr!("{n} hours ago", n = seconds / 3600)
    } else {
        i18n::tr!("{n} days ago", n = seconds / 86400)
    })
}
