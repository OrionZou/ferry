//! The inbox popover under the inbox button next to the avatar: the files remote hosts sent
//! to this computer (see [`crate::inbox`]).

use std::collections::HashMap;

use chrono::{Local, TimeZone as _};
use pathfinder_color::ColorU;
use warp_core::ui::theme::color::internal_colors;
use warp_core::ui::theme::Fill as ThemeFill;
use warp_core::ui::Icon as WarpIcon;
use warpui::elements::{
    Align, Border, ClippedScrollStateHandle, ClippedScrollable, ConstrainedBox, Container,
    CornerRadius, CrossAxisAlignment, Dismiss, DropShadow, Empty, Fill as ElementFill, Flex,
    Hoverable, MainAxisSize, MouseStateHandle, ParentElement, Radius, ScrollbarWidth, Shrinkable,
    Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::keymap::FixedBinding;
use warpui::platform::Cursor;
use warpui::text_layout::ClipConfig;
use warpui::{AppContext, Element, Entity, SingletonEntity, TypedActionView, View, ViewContext};

use crate::appearance::Appearance;
use crate::inbox::{Inbox, InboxEntry, InboxEvent};

const WIDTH: f32 = 380.;
const LIST_MAX_HEIGHT: f32 = 420.;
const ICON_SIZE: f32 = 14.;
const SHADOW: ColorU = ColorU {
    r: 0,
    g: 0,
    b: 0,
    a: 48,
};

pub fn init(app: &mut AppContext) {
    use warpui::keymap::macros::*;
    app.register_fixed_bindings([FixedBinding::new(
        "escape",
        InboxViewAction::Close,
        id!(InboxView::ui_name()),
    )]);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InboxViewAction {
    Open(String),
    Reveal(String),
    Delete(String),
    OpenFolder,
    Close,
}

pub enum InboxViewEvent {
    Close,
}

#[derive(Default)]
struct RowMouseStates {
    row: MouseStateHandle,
    open: MouseStateHandle,
    reveal: MouseStateHandle,
    delete: MouseStateHandle,
}

pub struct InboxView {
    open_folder: MouseStateHandle,
    scroll: ClippedScrollStateHandle,
    /// One set per entry, made when the entry appears (they must outlive renders).
    rows: HashMap<String, RowMouseStates>,
    /// Entries received after this (Unix seconds) are marked new: those not seen yet when the
    /// inbox was opened, as opening it counts them seen.
    new_after: u64,
}

impl InboxView {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        let mut view = Self {
            open_folder: Default::default(),
            scroll: Default::default(),
            rows: HashMap::new(),
            new_after: u64::MAX,
        };
        view.sync_rows(ctx);
        ctx.subscribe_to_model(&Inbox::handle(ctx), |me, _, event, ctx| match event {
            InboxEvent::Changed | InboxEvent::Arrived(_) => {
                me.sync_rows(ctx);
                ctx.notify();
            }
        });
        view
    }

    /// The inbox is being opened: what arrived after `seen_unix` is shown as new.
    pub fn opened(&mut self, seen_unix: u64, ctx: &mut ViewContext<Self>) {
        self.new_after = seen_unix;
        ctx.notify();
    }

    fn sync_rows(&mut self, ctx: &mut ViewContext<Self>) {
        let inbox = Inbox::as_ref(ctx);
        let ids: Vec<String> = inbox
            .entries()
            .iter()
            .map(|entry| entry.id.clone())
            .collect();
        self.rows.retain(|id, _| ids.contains(id));
        for id in ids {
            self.rows.entry(id).or_default();
        }
    }
}

impl Entity for InboxView {
    type Event = InboxViewEvent;
}

fn human_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// When a file arrived: the time today, else the date and time.
fn arrival_time(unix: u64) -> String {
    let Some(time) = Local.timestamp_opt(unix as i64, 0).single() else {
        return String::new();
    };
    if time.date_naive() == Local::now().date_naive() {
        time.format("%H:%M").to_string()
    } else {
        time.format("%m-%d %H:%M").to_string()
    }
}

fn icon_button(
    icon: WarpIcon,
    state: &MouseStateHandle,
    color: ColorU,
    hover_color: ColorU,
    hover_background: ThemeFill,
    action: InboxViewAction,
) -> Box<dyn Element> {
    Hoverable::new(state.clone(), move |hover| {
        let color = if hover.is_hovered() {
            hover_color
        } else {
            color
        };
        let mut container = Container::new(
            ConstrainedBox::new(icon.to_warpui_icon(color.into()).finish())
                .with_width(ICON_SIZE)
                .with_height(ICON_SIZE)
                .finish(),
        )
        .with_uniform_padding(4.)
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)));
        if hover.is_hovered() {
            container = container.with_background(hover_background);
        }
        container.finish()
    })
    .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
    .with_cursor(Cursor::PointingHand)
    .finish()
}

impl InboxView {
    fn render_row(
        &self,
        entry: &InboxEntry,
        unread: bool,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let Some(states) = self.rows.get(&entry.id) else {
            return Empty::new().finish();
        };
        let theme = appearance.theme();
        let font = appearance.ui_font_family();
        let main_text: ColorU = theme.main_text_color(theme.background()).into();
        let sub_text: ColorU = theme.sub_text_color(theme.background()).into();
        let accent: ColorU = theme.accent().into();
        let error: ColorU = theme.ui_error_color();
        let overlay = internal_colors::fg_overlay_3(theme);
        let hover_background = internal_colors::fg_overlay_2(theme);
        let id = entry.id.clone();
        let name = entry.name.clone();
        let details = format!(
            "{} · {} · {}",
            entry.source(),
            human_size(entry.size),
            arrival_time(entry.received_unix)
        );
        let note = entry.note.clone().filter(|note| !note.trim().is_empty());
        let (open, reveal, delete) = (
            states.open.clone(),
            states.reveal.clone(),
            states.delete.clone(),
        );
        Hoverable::new(states.row.clone(), move |row_hover| {
            let mut name_line = Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(6.);
            if unread {
                name_line.add_child(
                    ConstrainedBox::new(
                        Container::new(Empty::new().finish())
                            .with_background(ElementFill::from(accent))
                            .with_corner_radius(CornerRadius::with_all(Radius::Percentage(50.)))
                            .finish(),
                    )
                    .with_width(6.)
                    .with_height(6.)
                    .finish(),
                );
            }
            name_line.add_child(
                Shrinkable::new(
                    1.,
                    Align::new(
                        Text::new_inline(name.clone(), font, 13.)
                            .with_clip(ClipConfig::ellipsis())
                            .with_color(main_text)
                            .with_style(Properties::default().weight(if unread {
                                Weight::Bold
                            } else {
                                Weight::Normal
                            }))
                            .finish(),
                    )
                    .left()
                    .finish(),
                )
                .finish(),
            );
            let mut text = Flex::column()
                .with_spacing(2.)
                .with_child(name_line.finish())
                .with_child(
                    Text::new_inline(details.clone(), font, 11.)
                        .with_clip(ClipConfig::ellipsis())
                        .with_color(sub_text)
                        .finish(),
                );
            if let Some(note) = &note {
                text.add_child(
                    Text::new(note.clone(), font, 11.)
                        .with_color(main_text)
                        .finish(),
                );
            }
            let mut row = Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_spacing(4.)
                .with_child(Shrinkable::new(1., text.finish()).finish());
            if row_hover.is_hovered() {
                row.add_child(icon_button(
                    WarpIcon::LinkExternal,
                    &open,
                    sub_text,
                    main_text,
                    hover_background,
                    InboxViewAction::Open(id.clone()),
                ));
                row.add_child(icon_button(
                    WarpIcon::Folder,
                    &reveal,
                    sub_text,
                    main_text,
                    hover_background,
                    InboxViewAction::Reveal(id.clone()),
                ));
                row.add_child(icon_button(
                    WarpIcon::Trash,
                    &delete,
                    sub_text,
                    error,
                    hover_background,
                    InboxViewAction::Delete(id.clone()),
                ));
            }
            let mut container = Container::new(row.finish())
                .with_horizontal_padding(12.)
                .with_vertical_padding(8.);
            if row_hover.is_hovered() {
                container = container.with_background(overlay);
            }
            container.finish()
        })
        .on_click({
            let id = entry.id.clone();
            move |ctx, _, _| ctx.dispatch_typed_action(InboxViewAction::Open(id.clone()))
        })
        .with_cursor(Cursor::PointingHand)
        .finish()
    }

    fn render_empty(&self, appearance: &Appearance) -> Box<dyn Element> {
        let theme = appearance.theme();
        let font = appearance.ui_font_family();
        let sub_text: ColorU = theme.sub_text_color(theme.background()).into();
        let main_text: ColorU = theme.main_text_color(theme.background()).into();
        Container::new(
            Flex::column()
                .with_spacing(6.)
                .with_child(
                    Text::new_inline(i18n::tr("No files yet").to_owned(), font, 13.)
                        .with_color(main_text)
                        .finish(),
                )
                .with_child(
                    Text::new(
                        i18n::tr("Programs on a remote host can send you files with:").to_owned(),
                        font,
                        12.,
                    )
                    .with_color(sub_text)
                    .finish(),
                )
                .with_child(
                    Text::new_inline(
                        "ferry-remote send FILE".to_owned(),
                        appearance.monospace_font_family(),
                        12.,
                    )
                    .with_color(main_text)
                    .finish(),
                )
                .finish(),
        )
        .with_horizontal_padding(12.)
        .with_vertical_padding(12.)
        .finish()
    }
}

impl View for InboxView {
    fn ui_name() -> &'static str {
        "InboxView"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let font = appearance.ui_font_family();
        let main_text: ColorU = theme.main_text_color(theme.background()).into();
        let accent: ColorU = theme.accent().into();
        let inbox = Inbox::as_ref(app);

        let open_folder = Hoverable::new(self.open_folder.clone(), move |hover| {
            let mut text =
                Text::new_inline(i18n::tr("Open folder").to_owned(), font, 12.).with_color(accent);
            if hover.is_hovered() {
                text = text.with_style(Properties::default().weight(Weight::Bold));
            }
            text.finish()
        })
        .on_click(|ctx, _, _| ctx.dispatch_typed_action(InboxViewAction::OpenFolder))
        .with_cursor(Cursor::PointingHand)
        .finish();
        let header = Container::new(
            Flex::row()
                .with_main_axis_size(MainAxisSize::Max)
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(
                    Shrinkable::new(
                        1.,
                        Align::new(
                            Text::new_inline(i18n::tr("Inbox").to_owned(), font, 13.)
                                .with_color(main_text)
                                .with_style(Properties::default().weight(Weight::Bold))
                                .finish(),
                        )
                        .left()
                        .finish(),
                    )
                    .finish(),
                )
                .with_child(open_folder)
                .finish(),
        )
        .with_horizontal_padding(12.)
        .with_vertical_padding(10.)
        .with_border(Border::bottom(1.).with_border_fill(theme.outline()))
        .finish();

        let body = if inbox.entries().is_empty() {
            self.render_empty(appearance)
        } else {
            let mut list = Flex::column();
            for entry in inbox.entries() {
                let is_new = entry.received_unix > self.new_after || inbox.is_unread(entry);
                list.add_child(self.render_row(entry, is_new, appearance));
            }
            ConstrainedBox::new(
                ClippedScrollable::vertical(
                    self.scroll.clone(),
                    list.finish(),
                    ScrollbarWidth::Custom(4.),
                    theme.nonactive_ui_detail().into(),
                    theme.active_ui_detail().into(),
                    ElementFill::None,
                )
                .with_overlayed_scrollbar()
                .finish(),
            )
            .with_max_height(LIST_MAX_HEIGHT)
            .finish()
        };

        let panel = Container::new(
            ConstrainedBox::new(Flex::column().with_child(header).with_child(body).finish())
                .with_width(WIDTH)
                .finish(),
        )
        .with_background(theme.surface_2())
        .with_border(Border::all(1.).with_border_fill(theme.outline()))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(8.)))
        .with_drop_shadow(DropShadow::new_with_standard_offset_and_spread(SHADOW))
        .finish();

        // Like the user menu: a click outside only closes it (so clicking the inbox button
        // again does not open it again at once).
        Dismiss::new(panel)
            .on_dismiss(|ctx, _| ctx.dispatch_typed_action(InboxViewAction::Close))
            .prevent_interaction_with_other_elements()
            .finish()
    }
}

impl TypedActionView for InboxView {
    type Action = InboxViewAction;

    fn handle_action(&mut self, action: &InboxViewAction, ctx: &mut ViewContext<Self>) {
        match action {
            InboxViewAction::Open(id) => {
                if let Some(path) = Inbox::as_ref(ctx).path_for(id) {
                    ctx.open_file_path(&path);
                }
            }
            InboxViewAction::Reveal(id) => {
                if let Some(path) = Inbox::as_ref(ctx).path_for(id) {
                    ctx.open_file_path_in_explorer(&path);
                }
            }
            InboxViewAction::Delete(id) => {
                let id = id.clone();
                Inbox::handle(ctx).update(ctx, |inbox, ctx| inbox.delete(&id, ctx));
            }
            InboxViewAction::OpenFolder => {
                let dir = Inbox::as_ref(ctx).dir().to_path_buf();
                let _ = std::fs::create_dir_all(&dir);
                ctx.open_file_path(&dir);
            }
            InboxViewAction::Close => ctx.emit(InboxViewEvent::Close),
        }
    }
}
