//! Settings for remote sessions (ferry-remote): what this host allows other devices that
//! connect to it, which its daemon applies (`~/.ferry-remote/config.toml`, read and written
//! through the bundled `ferry-remote`), and how Ferry connects to remote hosts.

use pathfinder_color::ColorU;
use pathfinder_geometry::vector::vec2f;
use serde::Deserialize;
use settings::{Setting as _, ToggleableSetting as _};
use warpui::assets::asset_cache::{AssetCache, AssetSource};
use warpui::elements::{
    Border, CacheOption, ChildAnchor, ConstrainedBox, Container, CornerRadius, CrossAxisAlignment,
    Empty, Flex, Hoverable, Image, MouseStateHandle, OffsetPositioning, ParentAnchor,
    ParentElement, ParentOffsetBounds, Radius, Shrinkable, Stack, Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::image_cache::ImageType;
use warpui::keymap::ContextPredicate;
use warpui::platform::Cursor;
use warpui::ui_components::button::ButtonVariant;
use warpui::ui_components::components::{UiComponent, UiComponentStyles};
use warpui::ui_components::switch::SwitchStateHandle;
use warpui::{
    Action, AppContext, Element, Entity, SingletonEntity, TypedActionView, View, ViewContext,
    ViewHandle,
};

use super::device_graph::{
    edges_svg, DeviceRow, Graph, Group, Layout, LinkRow, Node, NodeDetail, VisitorRow,
    GROUP_TITLE_HEIGHT, NODE_HEIGHT, NODE_WIDTH,
};
use super::settings_page::{
    render_body_item, render_dropdown_item, render_page_title, Category, LocalOnlyIconState,
    MatchData, PageType, SettingsPageEvent, SettingsPageMeta, SettingsPageViewHandle,
    SettingsWidget, ToggleState, HEADER_FONT_SIZE,
};
use super::{flags, SettingsAction, SettingsSection, ToggleSettingActionPair};
use crate::appearance::Appearance;
use crate::report_if_error;
use crate::settings::{RemoteSessionSettings, RemoteTransport, REATTACH_WAIT_CHOICES};
use crate::terminal::shared_session::relay::relay_access;
use crate::ui_components::blended_colors;
use crate::view_components::{Dropdown, DropdownItem};
use crate::workspace::WorkspaceAction;

const CONTENT_FONT_SIZE: f32 = 12.;
const ITEM_SPACING: f32 = 16.;

const MAX_SESSIONS_CHOICES: [usize; 6] = [4, 8, 16, 32, 64, 128];
const OUTPUT_LOG_CHOICES: [usize; 5] = [5, 10, 20, 50, 100];
const RECLAIM_HOURS_CHOICES: [u64; 6] = [0, 1, 24, 3 * 24, 7 * 24, 30 * 24];

/// The settings of this host's daemon, as `ferry-remote status` reports them.
#[derive(Clone, Debug, Deserialize, PartialEq)]
struct DaemonConfig {
    max_sessions: usize,
    output_log_mb: usize,
    reclaim_detached_after_hours: u64,
    udp: bool,
    udp_ports: (u16, u16),
}

#[derive(Clone, Debug, Deserialize)]
struct DaemonInfo {
    version: String,
    pid: u32,
    running_sessions: usize,
    #[serde(default)]
    config: Option<DaemonConfig>,
}

#[derive(Clone, Debug, Deserialize)]
struct SessionRow {
    name: String,
    attached_clients: usize,
    #[serde(default)]
    exited: bool,
    #[serde(default)]
    reclaim_at_unix: Option<u64>,
}

/// What `ferry-remote status` prints.
#[derive(Clone, Debug, Deserialize)]
struct HostStatus {
    version: String,
    #[serde(default)]
    config_path: Option<String>,
    config: DaemonConfig,
    #[serde(default)]
    config_warnings: Vec<String>,
    daemon: Option<DaemonInfo>,
    #[serde(default)]
    sessions: Vec<SessionRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RemoteSessionsPageAction {
    SetMaxSessions(usize),
    SetOutputLogMb(usize),
    SetReclaimHours(u64),
    ToggleUdp,
    SetTransport(RemoteTransport),
    ToggleAutoInstall,
    ToggleReattach,
    SetReattachWait(u32),
    Refresh,
    RestartDaemon,
    /// Ends a session running on this computer.
    KillSession(String),
    /// Shows a node's details under the graph.
    SelectGraphNode(usize),
}

/// The command palette's enable/disable entries for this page's toggles.
pub fn init_actions_from_parent_view<T: Action + Clone>(
    app: &mut AppContext,
    context: &ContextPredicate,
    builder: fn(SettingsAction) -> T,
) {
    ToggleSettingActionPair::add_toggle_setting_action_pairs_as_bindings(
        vec![
            ToggleSettingActionPair::new(
                "installing the remote worker on remote hosts",
                builder(SettingsAction::RemoteSessions(
                    RemoteSessionsPageAction::ToggleAutoInstall,
                )),
                context,
                flags::AUTO_INSTALL_REMOTE_WORKER_CONTEXT_FLAG,
            ),
            ToggleSettingActionPair::new(
                "attaching restored tabs to their remote sessions",
                builder(SettingsAction::RemoteSessions(
                    RemoteSessionsPageAction::ToggleReattach,
                )),
                context,
                flags::REATTACH_REMOTE_SESSIONS_CONTEXT_FLAG,
            ),
        ],
        app,
    );
}

pub struct RemoteSessionsPageView {
    page: PageType<Self>,
    status: Option<HostStatus>,
    /// Why the status could not be read, when it could not.
    status_error: Option<String>,
    is_loading: bool,
    max_sessions_dropdown: ViewHandle<Dropdown<RemoteSessionsPageAction>>,
    output_log_dropdown: ViewHandle<Dropdown<RemoteSessionsPageAction>>,
    reclaim_dropdown: ViewHandle<Dropdown<RemoteSessionsPageAction>>,
    transport_dropdown: ViewHandle<Dropdown<RemoteSessionsPageAction>>,
    reattach_wait_dropdown: ViewHandle<Dropdown<RemoteSessionsPageAction>>,
    /// The account's devices and what they reach, once read.
    graph: GraphState,
    /// One per running session of [`Self::status`], for its end button.
    session_kill_buttons: Vec<MouseStateHandle>,
}

enum GraphState {
    SignedOut,
    Loading,
    Failed(String),
    Ready {
        graph: Graph,
        layout: Layout,
        /// The arrows, as an SVG in the asset cache.
        edges_image: AssetSource,
        /// One per node, made with the graph.
        node_mouse_states: Vec<MouseStateHandle>,
        selected: Option<usize>,
    },
}

fn sessions_label(count: usize) -> String {
    count.to_string()
}

fn output_log_label(mb: usize) -> String {
    format!("{mb} MB")
}

fn reclaim_label(hours: u64) -> String {
    match hours {
        0 => i18n::tr("Never").to_owned(),
        hours if hours.is_multiple_of(24) => i18n::tr!("{days} days", days = hours / 24),
        hours => i18n::tr!("{hours} hours", hours = hours),
    }
}

fn wait_label(secs: u32) -> String {
    if secs.is_multiple_of(60) {
        i18n::tr!("{minutes} min", minutes = secs / 60)
    } else {
        i18n::tr!("{seconds} s", seconds = secs)
    }
}

/// The preset choices, with `current` added in order when the file holds another value.
fn choices_with<T: Copy + Ord>(presets: &[T], current: Option<T>) -> Vec<T> {
    let mut choices = presets.to_vec();
    if let Some(current) = current {
        if !choices.contains(&current) {
            choices.push(current);
            choices.sort();
        }
    }
    choices
}

impl RemoteSessionsPageView {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        let max_sessions_dropdown = ctx.add_typed_action_view(Dropdown::new);
        let output_log_dropdown = ctx.add_typed_action_view(Dropdown::new);
        let reclaim_dropdown = ctx.add_typed_action_view(Dropdown::new);
        let transport_dropdown = ctx.add_typed_action_view(|ctx| {
            let mut dropdown = Dropdown::new(ctx);
            dropdown.add_items(
                [RemoteTransport::Auto, RemoteTransport::SshOnly]
                    .into_iter()
                    .map(|transport| {
                        DropdownItem::new(
                            i18n::tr(transport.label()),
                            RemoteSessionsPageAction::SetTransport(transport),
                        )
                    })
                    .collect(),
                ctx,
            );
            let current = *RemoteSessionSettings::as_ref(ctx).transport.value();
            dropdown.set_selected_by_action(RemoteSessionsPageAction::SetTransport(current), ctx);
            dropdown
        });
        let reattach_wait_dropdown = ctx.add_typed_action_view(|ctx| {
            let mut dropdown = Dropdown::new(ctx);
            let current = *RemoteSessionSettings::as_ref(ctx)
                .reattach_wait_secs
                .value();
            dropdown.add_items(
                choices_with(&REATTACH_WAIT_CHOICES, Some(current))
                    .into_iter()
                    .map(|secs| {
                        DropdownItem::new(
                            wait_label(secs),
                            RemoteSessionsPageAction::SetReattachWait(secs),
                        )
                    })
                    .collect(),
                ctx,
            );
            dropdown
                .set_selected_by_action(RemoteSessionsPageAction::SetReattachWait(current), ctx);
            dropdown
        });

        let mut page = Self {
            page: Self::build_page(),
            status: None,
            status_error: None,
            is_loading: false,
            max_sessions_dropdown,
            output_log_dropdown,
            reclaim_dropdown,
            transport_dropdown,
            reattach_wait_dropdown,
            graph: GraphState::Loading,
            session_kill_buttons: Vec::new(),
        };
        page.refresh_daemon_dropdowns(ctx);
        page.refresh(ctx);
        page
    }

    fn build_page() -> PageType<Self> {
        PageType::new_categorized(
            vec![
                Category::new("", vec![Box::new(TitleWidget)]),
                Category::new(
                    "This computer as a remote host",
                    vec![
                        Box::new(DaemonStatusWidget::default()),
                        Box::new(HostLimitsWidget),
                        Box::new(UdpWidget::default()),
                        Box::new(SessionsWidget),
                    ],
                )
                .with_subtitle(
                    "Applies when other devices connect to this computer. Changes take effect \
                     the next time this computer's ferry-remote daemon starts.",
                ),
                Category::new("Devices", vec![Box::new(DeviceGraphWidget)]).with_subtitle(
                    "Which devices can control which: an arrow from A to B means A can open \
                     remote sessions on B. Dashed: not reachable at the last check.",
                ),
                Category::new(
                    "Connecting to remote hosts",
                    vec![
                        Box::new(TransportWidget),
                        Box::new(AutoInstallWidget::default()),
                        Box::new(ReattachWidget::default()),
                    ],
                ),
            ],
            None,
        )
    }

    /// Reads the account's devices and their links, and draws the graph of them.
    fn refresh_graph(&mut self, ctx: &mut ViewContext<Self>) {
        // Debug builds can show a sample graph without an account, to work on how it looks:
        // `{"this_device": ID, "devices": [...], "links": [...]}` in the rows' shapes.
        #[cfg(debug_assertions)]
        if let Ok(path) = std::env::var("FERRY_DEVICE_GRAPH_SAMPLE") {
            let sample = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
            if let Some(sample) = sample {
                let rows = |key: &str| sample[key].as_array().cloned().unwrap_or_default();
                let this_device = sample["this_device"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                self.show_graph(
                    rows("devices"),
                    rows("links"),
                    rows("visitors"),
                    &this_device,
                    ctx,
                );
                return;
            }
        }
        let Some(access) = relay_access(ctx) else {
            self.graph = GraphState::SignedOut;
            return;
        };
        // Without the remote hosts model (in tests), no node counts as this computer.
        #[cfg(not(target_family = "wasm"))]
        let this_device = if ctx.has_singleton_model::<crate::remote_hosts::RemoteHosts>() {
            crate::remote_hosts::RemoteHosts::as_ref(ctx)
                .device_id()
                .to_owned()
        } else {
            String::new()
        };
        #[cfg(target_family = "wasm")]
        let this_device = String::new();
        ctx.spawn(
            async move {
                let devices = access.backend.devices().await?;
                let links = access.backend.device_links().await?;
                let visitors = access.backend.device_visitors().await?;
                anyhow::Ok((devices, links, visitors))
            },
            move |me, result, ctx| match result {
                Ok((devices, links, visitors)) => {
                    me.show_graph(devices, links, visitors, &this_device, ctx)
                }
                Err(error) => {
                    log::warn!("Could not read the account's devices: {error:#}");
                    me.graph = GraphState::Failed(format!("{error:#}"));
                    ctx.notify();
                }
            },
        );
    }

    /// Builds the graph from rows of `devices` and `device_links`, and puts its arrows in the
    /// asset cache.
    fn show_graph(
        &mut self,
        devices: Vec<serde_json::Value>,
        links: Vec<serde_json::Value>,
        visitors: Vec<serde_json::Value>,
        this_device: &str,
        ctx: &mut ViewContext<Self>,
    ) {
        let devices: Vec<DeviceRow> = devices
            .into_iter()
            .filter_map(|row| serde_json::from_value(row).ok())
            .collect();
        let links: Vec<LinkRow> = links
            .into_iter()
            .filter_map(|row| serde_json::from_value(row).ok())
            .collect();
        let visitors: Vec<VisitorRow> = visitors
            .into_iter()
            .filter_map(|row| serde_json::from_value(row).ok())
            .collect();
        let graph = Graph::build(&devices, &links, &visitors, this_device, chrono::Utc::now());
        let layout = Layout::of(&graph);
        let theme = Appearance::as_ref(ctx).theme();
        let svg = edges_svg(
            &graph,
            &layout,
            &hex(theme.accent().into_solid()),
            &hex(theme.sub_text_color(theme.background()).into_solid()),
        );
        let id = format!("device-graph-{:x}", fxhash(&svg));
        AssetCache::handle(ctx).update(ctx, |cache, ctx| {
            cache.insert_raw_asset_bytes::<ImageType>(id.clone(), svg.as_bytes(), ctx);
        });
        let node_mouse_states = graph.nodes.iter().map(|_| Default::default()).collect();
        self.graph = GraphState::Ready {
            graph,
            layout,
            edges_image: AssetSource::Raw { id },
            node_mouse_states,
            selected: None,
        };
        ctx.notify();
    }

    /// Reads this host's version, settings, daemon and sessions with `ferry-remote status`.
    fn refresh(&mut self, ctx: &mut ViewContext<Self>) {
        if self.is_loading {
            return;
        }
        self.refresh_graph(ctx);
        self.is_loading = true;
        ctx.notify();
        ctx.spawn(run_worker(vec!["status".to_owned()]), |me, result, ctx| {
            me.is_loading = false;
            match result.and_then(|output| {
                serde_json::from_str::<HostStatus>(&output).map_err(|error| error.to_string())
            }) {
                Ok(status) => {
                    me.session_kill_buttons = status
                        .sessions
                        .iter()
                        .filter(|session| !session.exited)
                        .map(|_| Default::default())
                        .collect();
                    me.status = Some(status);
                    me.status_error = None;
                }
                Err(error) => {
                    log::warn!("Could not read this host's ferry-remote status: {error}");
                    me.status_error = Some(error);
                }
            }
            me.refresh_daemon_dropdowns(ctx);
            ctx.notify();
        });
    }

    /// Fills the dropdowns of the daemon's settings with the file's values.
    fn refresh_daemon_dropdowns(&mut self, ctx: &mut ViewContext<Self>) {
        let config = self.status.as_ref().map(|status| status.config.clone());
        let max_sessions = config.as_ref().map(|config| config.max_sessions);
        let output_log = config.as_ref().map(|config| config.output_log_mb);
        let reclaim = config
            .as_ref()
            .map(|config| config.reclaim_detached_after_hours);
        self.max_sessions_dropdown.update(ctx, |dropdown, ctx| {
            dropdown.set_items(
                choices_with(&MAX_SESSIONS_CHOICES, max_sessions)
                    .into_iter()
                    .map(|count| {
                        DropdownItem::new(
                            sessions_label(count),
                            RemoteSessionsPageAction::SetMaxSessions(count),
                        )
                    })
                    .collect(),
                ctx,
            );
            if let Some(count) = max_sessions {
                dropdown
                    .set_selected_by_action(RemoteSessionsPageAction::SetMaxSessions(count), ctx);
            }
        });
        self.output_log_dropdown.update(ctx, |dropdown, ctx| {
            dropdown.set_items(
                choices_with(&OUTPUT_LOG_CHOICES, output_log)
                    .into_iter()
                    .map(|mb| {
                        DropdownItem::new(
                            output_log_label(mb),
                            RemoteSessionsPageAction::SetOutputLogMb(mb),
                        )
                    })
                    .collect(),
                ctx,
            );
            if let Some(mb) = output_log {
                dropdown.set_selected_by_action(RemoteSessionsPageAction::SetOutputLogMb(mb), ctx);
            }
        });
        self.reclaim_dropdown.update(ctx, |dropdown, ctx| {
            dropdown.set_items(
                choices_with(&RECLAIM_HOURS_CHOICES, reclaim)
                    .into_iter()
                    .map(|hours| {
                        DropdownItem::new(
                            reclaim_label(hours),
                            RemoteSessionsPageAction::SetReclaimHours(hours),
                        )
                    })
                    .collect(),
                ctx,
            );
            if let Some(hours) = reclaim {
                dropdown
                    .set_selected_by_action(RemoteSessionsPageAction::SetReclaimHours(hours), ctx);
            }
        });
        let enabled = self.status.is_some();
        for dropdown in [
            &self.max_sessions_dropdown,
            &self.output_log_dropdown,
            &self.reclaim_dropdown,
        ] {
            dropdown.update(ctx, |dropdown, ctx| {
                if enabled {
                    dropdown.set_enabled(ctx);
                } else {
                    dropdown.set_disabled(ctx);
                }
            });
        }
    }

    /// Changes one of the daemon's settings with `ferry-remote config set`, then reads the
    /// status again.
    fn set_daemon_setting(&mut self, key: &str, value: String, ctx: &mut ViewContext<Self>) {
        let args = vec![
            "config".to_owned(),
            "set".to_owned(),
            format!("{key}={value}"),
        ];
        ctx.spawn(run_worker(args), |me, result, ctx| {
            if let Err(error) = result {
                log::warn!("Could not change this host's ferry-remote settings: {error}");
                me.status_error = Some(error);
            }
            me.refresh(ctx);
        });
    }

    fn restart_daemon(&mut self, ctx: &mut ViewContext<Self>) {
        ctx.spawn(
            run_worker(vec!["restart-daemon".to_owned()]),
            |me, result, ctx| {
                if let Err(error) = result {
                    me.status_error = Some(error);
                }
                me.refresh(ctx);
            },
        );
    }

    /// Whether the running daemon applies other settings than the file holds.
    fn daemon_is_outdated(&self) -> bool {
        self.status.as_ref().is_some_and(|status| {
            status.daemon.as_ref().is_some_and(|daemon| {
                daemon.version != status.version
                    || daemon
                        .config
                        .as_ref()
                        .is_some_and(|config| *config != status.config)
            })
        })
    }
}

/// `#rrggbb`, for the SVG.
fn hex(color: ColorU) -> String {
    format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
}

/// A cheap content hash, so that a changed graph gets a new image in the asset cache.
fn fxhash(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

/// Runs the bundled `ferry-remote` with `args` and returns what it printed.
async fn run_worker(args: Vec<String>) -> Result<String, String> {
    #[cfg(not(target_family = "wasm"))]
    {
        let output = command::r#async::Command::new(crate::remote_hosts::worker_path())
            .args(args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = args;
        Err("not available here".to_owned())
    }
}

impl Entity for RemoteSessionsPageView {
    type Event = SettingsPageEvent;
}

impl View for RemoteSessionsPageView {
    fn ui_name() -> &'static str {
        "RemoteSessionsPageView"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        self.page.render(self, app)
    }
}

impl TypedActionView for RemoteSessionsPageView {
    type Action = RemoteSessionsPageAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        use RemoteSessionsPageAction::*;
        match action {
            SetMaxSessions(count) => {
                self.set_daemon_setting("max_sessions", count.to_string(), ctx)
            }
            SetOutputLogMb(mb) => self.set_daemon_setting("output_log_mb", mb.to_string(), ctx),
            SetReclaimHours(hours) => {
                self.set_daemon_setting("reclaim_detached_after_hours", hours.to_string(), ctx)
            }
            ToggleUdp => {
                let udp = self.status.as_ref().is_some_and(|status| status.config.udp);
                self.set_daemon_setting("udp", (!udp).to_string(), ctx);
            }
            SetTransport(transport) => {
                RemoteSessionSettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings.transport.set_value(*transport, ctx));
                });
            }
            ToggleAutoInstall => {
                RemoteSessionSettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings.auto_install_worker.toggle_and_save_value(ctx));
                });
                ctx.notify();
            }
            ToggleReattach => {
                RemoteSessionSettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings.reattach_on_restart.toggle_and_save_value(ctx));
                });
                ctx.notify();
            }
            SetReattachWait(secs) => {
                RemoteSessionSettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings.reattach_wait_secs.set_value(*secs, ctx));
                });
            }
            Refresh => self.refresh(ctx),
            RestartDaemon => self.restart_daemon(ctx),
            KillSession(name) => {
                ctx.spawn(
                    run_worker(vec!["kill".to_owned(), name.clone()]),
                    |me, result, ctx| {
                        if let Err(error) = result {
                            me.status_error = Some(error);
                        }
                        me.refresh(ctx);
                    },
                );
            }
            SelectGraphNode(index) => {
                if let GraphState::Ready { selected, .. } = &mut self.graph {
                    *selected = Some(*index);
                    ctx.notify();
                }
            }
        }
    }
}

impl SettingsPageMeta for RemoteSessionsPageView {
    fn section() -> SettingsSection {
        SettingsSection::RemoteSessions
    }

    fn should_render(&self, _ctx: &AppContext) -> bool {
        cfg!(not(target_family = "wasm"))
    }

    fn update_filter(&mut self, query: &str, ctx: &mut ViewContext<Self>) -> MatchData {
        self.page.update_filter(query, ctx)
    }

    fn scroll_to_widget(&mut self, widget_id: &'static str) {
        self.page.scroll_to_widget(widget_id)
    }

    fn clear_highlighted_widget(&mut self) {
        self.page.clear_highlighted_widget();
    }
}

impl From<ViewHandle<RemoteSessionsPageView>> for SettingsPageViewHandle {
    fn from(view_handle: ViewHandle<RemoteSessionsPageView>) -> Self {
        SettingsPageViewHandle::RemoteSessions(view_handle)
    }
}

fn paragraph(text: String, appearance: &Appearance) -> Box<dyn Element> {
    appearance
        .ui_builder()
        .paragraph(text)
        .with_style(UiComponentStyles {
            font_size: Some(CONTENT_FONT_SIZE),
            font_color: Some(blended_colors::text_sub(
                appearance.theme(),
                appearance.theme().surface_1(),
            )),
            ..Default::default()
        })
        .build()
        .finish()
}

fn spaced(element: Box<dyn Element>) -> Box<dyn Element> {
    Container::new(element)
        .with_margin_bottom(ITEM_SPACING)
        .finish()
}

struct TitleWidget;

impl SettingsWidget for TitleWidget {
    type View = RemoteSessionsPageView;

    fn search_terms(&self) -> &str {
        "remote session ferry-remote ssh host"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        let mut column = Flex::column()
            .with_child(render_page_title(
                i18n::tr("Remote sessions"),
                HEADER_FONT_SIZE,
                appearance,
            ))
            .with_child(paragraph(
                i18n::tr(
                    "ferry-remote keeps terminal sessions running on remote hosts: they survive \
                     lost connections and Ferry restarts.",
                )
                .to_owned(),
                appearance,
            ));
        if let Some(status) = &view.status {
            column.add_child(paragraph(
                i18n::tr!("Bundled ferry-remote: {version}", version = status.version),
                appearance,
            ));
        }
        spaced(column.finish())
    }
}

#[derive(Default)]
struct DaemonStatusWidget {
    refresh_button: MouseStateHandle,
    restart_button: MouseStateHandle,
}

impl SettingsWidget for DaemonStatusWidget {
    type View = RemoteSessionsPageView;

    fn search_terms(&self) -> &str {
        "daemon ferry-remote version restart status"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        let text = match (&view.status, &view.status_error) {
            (None, Some(error)) => i18n::tr!(
                "Could not read this computer's ferry-remote status: {error}",
                error = error
            ),
            (None, None) => i18n::tr("Reading…").to_owned(),
            (Some(status), _) => match &status.daemon {
                None => {
                    i18n::tr("Daemon: not running (it starts when a device connects)").to_owned()
                }
                Some(daemon) => i18n::tr!(
                    "Daemon: running, version {version}, process {pid}, {count} sessions",
                    version = daemon.version,
                    pid = daemon.pid,
                    count = daemon.running_sessions
                ),
            },
        };
        let mut column = Flex::column().with_child(paragraph(text, appearance));
        if let Some(status) = &view.status {
            for warning in &status.config_warnings {
                column.add_child(paragraph(
                    i18n::tr!("Settings file: {warning}", warning = warning),
                    appearance,
                ));
            }
            if let Some(path) = &status.config_path {
                column.add_child(paragraph(
                    i18n::tr!("Settings file: {path}", path = path),
                    appearance,
                ));
            }
        }
        let can_restart = view.status.as_ref().is_some_and(|status| {
            status
                .daemon
                .as_ref()
                .is_some_and(|daemon| daemon.running_sessions == 0)
        });
        if view.daemon_is_outdated() {
            column.add_child(paragraph(
                if can_restart {
                    i18n::tr("The running daemon uses older settings or an older version. Restart it to apply them.")
                } else {
                    i18n::tr("The running daemon uses older settings or an older version. It applies them once its sessions have ended and it has restarted.")
                }
                .to_owned(),
                appearance,
            ));
        }
        let mut buttons = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(8.);
        let refresh_label = if view.is_loading {
            i18n::tr("Refreshing…")
        } else {
            i18n::tr("Refresh")
        };
        buttons.add_child(
            appearance
                .ui_builder()
                .button(ButtonVariant::Secondary, self.refresh_button.clone())
                .with_text_label(refresh_label.to_owned())
                .build()
                .on_click(|ctx, _, _| ctx.dispatch_typed_action(RemoteSessionsPageAction::Refresh))
                .finish(),
        );
        if can_restart {
            buttons.add_child(
                appearance
                    .ui_builder()
                    .button(ButtonVariant::Secondary, self.restart_button.clone())
                    .with_text_label(i18n::tr("Restart daemon").to_owned())
                    .build()
                    .on_click(|ctx, _, _| {
                        ctx.dispatch_typed_action(RemoteSessionsPageAction::RestartDaemon)
                    })
                    .finish(),
            );
        }
        column.add_child(
            Container::new(buttons.finish())
                .with_margin_top(8.)
                .finish(),
        );
        spaced(column.finish())
    }
}

struct HostLimitsWidget;

impl SettingsWidget for HostLimitsWidget {
    type View = RemoteSessionsPageView;

    fn search_terms(&self) -> &str {
        "sessions maximum limit output memory reclaim idle detached lifetime keep"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        let row = |label: &str, dropdown| {
            spaced(render_dropdown_item(
                appearance,
                i18n::tr(label),
                None,
                None,
                LocalOnlyIconState::Hidden,
                None,
                dropdown,
            ))
        };
        Flex::column()
            .with_child(row(
                "Sessions this computer runs at most",
                &view.max_sessions_dropdown,
            ))
            .with_child(row("Output each session keeps", &view.output_log_dropdown))
            .with_child(row(
                "End sessions with no device attached after",
                &view.reclaim_dropdown,
            ))
            .finish()
    }
}

#[derive(Default)]
struct UdpWidget {
    switch: SwitchStateHandle,
}

impl SettingsWidget for UdpWidget {
    type View = RemoteSessionsPageView;

    fn search_terms(&self) -> &str {
        "udp ports firewall weak network"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        let config = view.status.as_ref().map(|status| &status.config);
        let description = config.map(|config| {
            i18n::tr!(
                "Ports {first}–{last}. To use others, edit the settings file; this computer's firewall must let them through.",
                first = config.udp_ports.0,
                last = config.udp_ports.1
            )
        });
        let switch = appearance
            .ui_builder()
            .switch(self.switch.clone())
            .check(config.is_some_and(|config| config.udp))
            .build()
            .on_click(|ctx, _, _| ctx.dispatch_typed_action(RemoteSessionsPageAction::ToggleUdp))
            .finish();
        render_body_item::<RemoteSessionsPageAction>(
            i18n::tr("Let devices connect over UDP").to_owned(),
            None,
            LocalOnlyIconState::Hidden,
            if config.is_some() {
                ToggleState::Enabled
            } else {
                ToggleState::Disabled
            },
            appearance,
            switch,
            description,
        )
    }
}

struct SessionsWidget;

impl SettingsWidget for SessionsWidget {
    type View = RemoteSessionsPageView;

    fn search_terms(&self) -> &str {
        "sessions running attached reclaim"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        let Some(status) = &view.status else {
            return Flex::column().finish();
        };
        let running: Vec<&SessionRow> = status
            .sessions
            .iter()
            .filter(|session| !session.exited)
            .collect();
        let mut column = Flex::column().with_child(paragraph(
            i18n::tr!("Sessions on this computer: {count}", count = running.len()),
            appearance,
        ));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_secs())
            .unwrap_or_default();
        for (session, button) in running.into_iter().zip(&view.session_kill_buttons) {
            let state = match (session.attached_clients, session.reclaim_at_unix) {
                (0, Some(at)) => i18n::tr!(
                    "no device attached; ends in {time}",
                    time = duration_text(at.saturating_sub(now))
                ),
                (0, None) => i18n::tr("no device attached").to_owned(),
                (count, _) => i18n::tr!("{count} devices attached", count = count),
            };
            let name = session.name.clone();
            column.add_child(
                Flex::row()
                    .with_cross_axis_alignment(CrossAxisAlignment::Center)
                    .with_spacing(8.)
                    .with_child(paragraph(
                        format!("  {} · {state}", session.name),
                        appearance,
                    ))
                    .with_child(
                        appearance
                            .ui_builder()
                            .button(ButtonVariant::Text, button.clone())
                            .with_text_label(i18n::tr("End").to_owned())
                            .build()
                            .on_click(move |ctx, _, _| {
                                ctx.dispatch_typed_action(RemoteSessionsPageAction::KillSession(
                                    name.clone(),
                                ))
                            })
                            .finish(),
                    )
                    .finish(),
            );
        }
        spaced(column.finish())
    }
}

/// `3 d 4 h`, `5 h 10 min`, `12 min`.
fn duration_text(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86400, seconds % 86400 / 3600, seconds % 3600 / 60);
    if days > 0 {
        i18n::tr!("{days} d {hours} h", days = days, hours = hours)
    } else if hours > 0 {
        i18n::tr!("{hours} h {minutes} min", hours = hours, minutes = minutes)
    } else {
        i18n::tr!("{minutes} min", minutes = minutes.max(1))
    }
}

struct TransportWidget;

impl SettingsWidget for TransportWidget {
    type View = RemoteSessionsPageView;

    fn search_terms(&self) -> &str {
        "transport udp ssh connection"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        spaced(render_dropdown_item(
            appearance,
            i18n::tr("Connect over"),
            None,
            None,
            LocalOnlyIconState::Hidden,
            None,
            &view.transport_dropdown,
        ))
    }
}

#[derive(Default)]
struct AutoInstallWidget {
    switch: SwitchStateHandle,
}

impl SettingsWidget for AutoInstallWidget {
    type View = RemoteSessionsPageView;

    fn search_terms(&self) -> &str {
        "install upgrade worker remote host automatically"
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let checked = *RemoteSessionSettings::as_ref(app)
            .auto_install_worker
            .value();
        render_body_item::<RemoteSessionsPageAction>(
            i18n::tr("Install and upgrade ferry-remote on remote hosts").to_owned(),
            None,
            LocalOnlyIconState::Hidden,
            ToggleState::Enabled,
            appearance,
            appearance
                .ui_builder()
                .switch(self.switch.clone())
                .check(checked)
                .build()
                .on_click(|ctx, _, _| {
                    ctx.dispatch_typed_action(RemoteSessionsPageAction::ToggleAutoInstall)
                })
                .finish(),
            Some(
                "When Ferry checks a host that has no ferry-remote or an older one, it copies its own there."
                    .to_owned(),
            ),
        )
    }
}

#[derive(Default)]
struct ReattachWidget {
    switch: SwitchStateHandle,
}

impl SettingsWidget for ReattachWidget {
    type View = RemoteSessionsPageView;

    fn search_terms(&self) -> &str {
        "reattach restart restore reconnect wait"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let checked = *RemoteSessionSettings::as_ref(app)
            .reattach_on_restart
            .value();
        let toggle = render_body_item::<RemoteSessionsPageAction>(
            i18n::tr("Attach restored tabs to their remote sessions again").to_owned(),
            None,
            LocalOnlyIconState::Hidden,
            ToggleState::Enabled,
            appearance,
            appearance
                .ui_builder()
                .switch(self.switch.clone())
                .check(checked)
                .build()
                .on_click(|ctx, _, _| {
                    ctx.dispatch_typed_action(RemoteSessionsPageAction::ToggleReattach)
                })
                .finish(),
            None,
        );
        let mut column = Flex::column().with_child(toggle);
        if checked {
            column.add_child(spaced(render_dropdown_item(
                appearance,
                i18n::tr("Wait for the host to come online for up to"),
                None,
                None,
                LocalOnlyIconState::Hidden,
                None,
                &view.reattach_wait_dropdown,
            )));
        }
        column.finish()
    }
}

struct DeviceGraphWidget;

impl DeviceGraphWidget {
    fn render_node(node: &Node, highlighted: bool, appearance: &Appearance) -> Box<dyn Element> {
        let theme = appearance.theme();
        let title = if node.is_this_device {
            i18n::tr!("{name} (this computer)", name = node.title)
        } else {
            node.title.clone()
        };
        let dot_color = if node.online {
            theme.ui_green_color()
        } else {
            theme.sub_text_color(theme.surface_2()).into_solid()
        };
        let dot = ConstrainedBox::new(
            Container::new(Empty::new().finish())
                .with_background_color(dot_color)
                .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
                .finish(),
        )
        .with_width(8.)
        .with_height(8.)
        .finish();
        let title_row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(6.)
            .with_child(dot)
            .with_child(
                Shrinkable::new(
                    1.,
                    Text::new_inline(title, appearance.ui_font_family(), 12.)
                        .with_color(theme.main_text_color(theme.surface_2()).into_solid())
                        .with_style(Properties::default().weight(Weight::Semibold))
                        .finish(),
                )
                .finish(),
            )
            .finish();
        let subtitle = Text::new_inline(node.subtitle.clone(), appearance.ui_font_family(), 11.)
            .with_color(theme.sub_text_color(theme.surface_2()).into_solid())
            .finish();
        ConstrainedBox::new(
            Container::new(
                Flex::column()
                    .with_child(title_row)
                    .with_child(Container::new(subtitle).with_margin_top(3.).finish())
                    .finish(),
            )
            .with_background(theme.surface_2())
            .with_border(
                Border::all(1.).with_border_fill(if node.is_this_device || highlighted {
                    theme.accent()
                } else {
                    theme.outline()
                }),
            )
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(8.)))
            .with_horizontal_padding(10.)
            .with_vertical_padding(7.)
            .finish(),
        )
        .with_width(NODE_WIDTH)
        .with_height(NODE_HEIGHT)
        .finish()
    }
}

impl SettingsWidget for DeviceGraphWidget {
    type View = RemoteSessionsPageView;

    fn search_terms(&self) -> &str {
        "devices graph hosts account control connect map"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        let (graph, layout, edges_image, node_mouse_states, selected) = match &view.graph {
            GraphState::SignedOut => {
                return spaced(paragraph(
                    i18n::tr("Sign in to see your account's devices.").to_owned(),
                    appearance,
                ))
            }
            GraphState::Loading => {
                return spaced(paragraph(i18n::tr("Reading…").to_owned(), appearance))
            }
            GraphState::Failed(error) => {
                return spaced(paragraph(
                    i18n::tr!(
                        "Could not read the account's devices: {error}",
                        error = error
                    ),
                    appearance,
                ))
            }
            GraphState::Ready {
                graph,
                layout,
                edges_image,
                node_mouse_states,
                selected,
            } => (graph, layout, edges_image, node_mouse_states, *selected),
        };
        let theme = appearance.theme();
        let mut stack = Stack::new().with_child(
            ConstrainedBox::new(Image::new(edges_image.clone(), CacheOption::Original).finish())
                .with_width(layout.width)
                .with_height(layout.height)
                .finish(),
        );
        let place = |stack: &mut Stack, element: Box<dyn Element>, x: f32, y: f32| {
            stack.add_positioned_child(
                element,
                OffsetPositioning::offset_from_parent(
                    vec2f(x, y),
                    ParentOffsetBounds::Unbounded,
                    ParentAnchor::TopLeft,
                    ChildAnchor::TopLeft,
                ),
            );
        };
        let group_titles = [
            i18n::tr("Outside devices that control yours"),
            i18n::tr("Your account's devices"),
            i18n::tr("Outside hosts yours control"),
        ];
        for (column, title) in group_titles.into_iter().enumerate() {
            place(
                &mut stack,
                ConstrainedBox::new(
                    Text::new_inline(title.to_owned(), appearance.ui_font_family(), 11.)
                        .with_color(theme.sub_text_color(theme.background()).into_solid())
                        .finish(),
                )
                .with_width(NODE_WIDTH)
                .finish(),
                layout.columns[column],
                6.,
            );
        }
        if !graph.nodes.iter().any(|node| node.group == Group::Left) {
            place(
                &mut stack,
                ConstrainedBox::new(
                    Text::new(
                        i18n::tr("No outside device has connected to your devices yet.").to_owned(),
                        appearance.ui_font_family(),
                        11.,
                    )
                    .with_color(theme.sub_text_color(theme.background()).into_solid())
                    .finish(),
                )
                .with_width(NODE_WIDTH)
                .finish(),
                layout.columns[0],
                GROUP_TITLE_HEIGHT + 14.,
            );
        }
        let mut hovered = None;
        for (index, ((node, (x, y)), mouse_state)) in graph
            .nodes
            .iter()
            .zip(&layout.positions)
            .zip(node_mouse_states)
            .enumerate()
        {
            if mouse_state.lock().unwrap().is_hovered() {
                hovered = Some(index);
            }
            let panel_key = node.panel_key.clone();
            let node_element = Hoverable::new(mouse_state.clone(), {
                let node = node.clone();
                move |hover| {
                    Self::render_node(
                        &node,
                        hover.is_hovered() || selected == Some(index),
                        appearance,
                    )
                }
            })
            .on_click(move |ctx, _, _| {
                ctx.dispatch_typed_action(RemoteSessionsPageAction::SelectGraphNode(index));
                // Hosts this computer lists open in its remote hosts panel, ready to connect.
                if let Some(key) = &panel_key {
                    ctx.dispatch_typed_action(WorkspaceAction::ShowRemoteHost(key.clone()));
                }
            })
            .with_cursor(Cursor::PointingHand)
            .finish();
            place(&mut stack, node_element, *x, *y);
        }
        let mut column = Flex::column().with_child(
            ConstrainedBox::new(stack.finish())
                .with_width(layout.width)
                .with_height(layout.height)
                .finish(),
        );
        if let Some(node) = hovered
            .or(selected)
            .and_then(|index| graph.nodes.get(index))
        {
            column.add_child(
                Container::new(paragraph(node_details(node), appearance))
                    .with_margin_top(6.)
                    .finish(),
            );
        }
        if !graph.has_links() {
            column.add_child(paragraph(
                i18n::tr("No links yet: each device reports the hosts it reaches a few minutes after it checks them.")
                    .to_owned(),
                appearance,
            ));
        }
        spaced(column.finish())
    }
}

/// What the line under the graph says of a node.
fn node_details(node: &Node) -> String {
    let mut parts = vec![node.title.clone()];
    match &node.detail {
        NodeDetail::None => {}
        NodeDetail::Address(address) => parts.push(address.clone()),
        NodeDetail::Visitor { attaches, ferry } => {
            parts.push(match (*attaches, *ferry) {
                (0, true) => i18n::tr("connected with Ferry").to_owned(),
                (0, false) => i18n::tr("connected with ferry-remote").to_owned(),
                (count, true) => i18n::tr!("connected {count} times with Ferry", count = count),
                (count, false) => {
                    i18n::tr!("connected {count} times with ferry-remote", count = count)
                }
            });
        }
    }
    if let Some(time) = node.last_activity {
        let ago = (chrono::Utc::now() - time).num_seconds().max(0) as u64;
        let when = if ago < 60 {
            i18n::tr("just now").to_owned()
        } else {
            i18n::tr!("{time} ago", time = duration_text(ago))
        };
        parts.push(match node.group {
            Group::Middle => i18n::tr!("last reported {when}", when = when),
            Group::Right => i18n::tr!("last reachable {when}", when = when),
            Group::Left => i18n::tr!("last connected {when}", when = when),
        });
    }
    if node.panel_key.is_some() {
        parts.push(i18n::tr("click to open it in the remote hosts panel").to_owned());
    }
    parts.join(" · ")
}
