//! The quick commands table: one row per short command and host, with the full command that
//! runs there. Changes are saved as they are made.

use remote_hosts::device::local_hostname;
use remote_hosts::quick_commands::{same_host, QuickCommand, ANY_HOST, LOCAL_HOST};
use warp_core::ui::theme::color::internal_colors;
use warp_core::ui::Icon as WarpIcon;
use warpui::elements::{
    ChildView, ClippedScrollStateHandle, ClippedScrollable, ConstrainedBox, Container,
    CornerRadius, CrossAxisAlignment, Fill as ElementFill, Flex, Hoverable, MainAxisSize,
    MouseStateHandle, Padding, ParentElement, Radius, ScrollbarWidth, Shrinkable, Text,
};
use warpui::fonts::{Properties, Weight};
use warpui::platform::Cursor;
use warpui::ui_components::components::{UiComponent, UiComponentStyles};
use warpui::ui_components::text_input::TextInput;
use warpui::{
    AppContext, Element, Entity, SingletonEntity, TypedActionView, View, ViewContext, ViewHandle,
};

use super::QuickCommandsModel;
use crate::appearance::Appearance;
use crate::editor::{EditorView, Event as EditorEvent, SingleLineEditorOptions, TextOptions};
use crate::modal::{Modal, ModalEvent};
use crate::remote_hosts::RemoteHosts;
use crate::view_components::dropdown::{Dropdown, DropdownItem};

const MODAL_WIDTH: f32 = 820.;
const MODAL_HEIGHT: f32 = 560.;
const NAME_COLUMN_WIDTH: f32 = 140.;
const HOST_COLUMN_WIDTH: f32 = 190.;
const ROW_SPACING: f32 = 8.;

pub enum QuickCommandsModalEvent {
    Close,
}

/// The dialog around the table.
pub struct QuickCommandsModal {
    modal: ViewHandle<Modal<QuickCommandsTable>>,
    table: ViewHandle<QuickCommandsTable>,
}

impl QuickCommandsModal {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        let table = ctx.add_typed_action_view(QuickCommandsTable::new);
        let modal = ctx.add_typed_action_view(|ctx| {
            Modal::new(
                Some(i18n::tr("Quick commands").to_owned()),
                table.clone(),
                ctx,
            )
            .with_modal_style(UiComponentStyles {
                width: Some(MODAL_WIDTH),
                height: Some(MODAL_HEIGHT),
                ..Default::default()
            })
            .with_background_opacity(100)
            .with_dismiss_on_click()
        });
        ctx.subscribe_to_view(&modal, |_, _, event, ctx| match event {
            ModalEvent::Close => ctx.emit(QuickCommandsModalEvent::Close),
        });
        Self { modal, table }
    }

    /// Shows the rows as saved, with the hosts currently known. The remote hosts are checked
    /// meanwhile, which also learns their host names.
    pub fn open(&mut self, ctx: &mut ViewContext<Self>) {
        QuickCommandsModel::handle(ctx).update(ctx, |model, ctx| model.set_editing(true, ctx));
        if ctx.has_singleton_model::<RemoteHosts>() {
            RemoteHosts::handle(ctx).update(ctx, |hosts, ctx| hosts.refresh_if_stale(ctx));
        }
        self.table.update(ctx, |table, ctx| table.load(ctx));
    }

    /// The modal was closed: the rows as left are synced with the account.
    pub fn closed(&mut self, ctx: &mut ViewContext<Self>) {
        QuickCommandsModel::handle(ctx).update(ctx, |model, ctx| model.set_editing(false, ctx));
    }
}

impl Entity for QuickCommandsModal {
    type Event = QuickCommandsModalEvent;
}

impl View for QuickCommandsModal {
    fn ui_name() -> &'static str {
        "QuickCommandsModal"
    }

    fn render(&self, _app: &AppContext) -> Box<dyn Element> {
        ChildView::new(&self.modal).finish()
    }
}

impl TypedActionView for QuickCommandsModal {
    type Action = ();

    fn handle_action(&mut self, _action: &Self::Action, _ctx: &mut ViewContext<Self>) {}
}

struct RowViews {
    id: u64,
    name: ViewHandle<EditorView>,
    host: ViewHandle<Dropdown<QuickCommandsTableAction>>,
    /// The host chosen in [`Self::host`].
    host_value: String,
    command: ViewHandle<EditorView>,
    delete: MouseStateHandle,
}

pub struct QuickCommandsTable {
    rows: Vec<RowViews>,
    next_id: u64,
    add_button: MouseStateHandle,
    scroll_state: ClippedScrollStateHandle,
}

#[derive(Clone, Debug, PartialEq)]
pub enum QuickCommandsTableAction {
    Add,
    Delete(u64),
    SetHost { row: u64, host: String },
}

impl QuickCommandsTable {
    fn new(ctx: &mut ViewContext<Self>) -> Self {
        let mut table = Self {
            rows: Vec::new(),
            next_id: 0,
            add_button: Default::default(),
            scroll_state: Default::default(),
        };
        table.load(ctx);
        table
    }

    /// Rebuilds the rows from the saved quick commands.
    fn load(&mut self, ctx: &mut ViewContext<Self>) {
        let rows = QuickCommandsModel::handle(ctx).update(ctx, |model, _| {
            model.reload();
            model.rows().to_vec()
        });
        self.rows.clear();
        for row in rows {
            self.add_row(row, ctx);
        }
        ctx.notify();
    }

    /// The hosts a row can be for: this machine, the SSH names of the remote hosts, every
    /// other host, and `current` if it is none of those.
    fn host_choices(current: &str, app: &AppContext) -> Vec<(String, String)> {
        let mut choices = vec![(
            LOCAL_HOST.to_owned(),
            // `Host` is a different machine on each computer, so it shows this one's name.
            i18n::tr!("{name} (this computer)", name = local_hostname()),
        )];
        if app.has_singleton_model::<RemoteHosts>() {
            for name in RemoteHosts::as_ref(app).ssh_names() {
                choices.push((name.clone(), name));
            }
        }
        choices.push((
            ANY_HOST.to_owned(),
            format!("{ANY_HOST} ({})", i18n::tr("any other host")),
        ));
        if !current.is_empty() && !choices.iter().any(|(value, _)| value == current) {
            choices.insert(1, (current.to_owned(), current.to_owned()));
        }
        choices
    }

    fn new_editor(
        text: &str,
        placeholder: &str,
        ctx: &mut ViewContext<Self>,
    ) -> ViewHandle<EditorView> {
        let editor = ctx.add_typed_action_view(|ctx| {
            let appearance = Appearance::as_ref(ctx);
            let options = SingleLineEditorOptions {
                text: TextOptions::ui_text(Some(13.), appearance),
                ..Default::default()
            };
            EditorView::single_line(options, ctx)
        });
        let placeholder = placeholder.to_owned();
        let text = text.to_owned();
        editor.update(ctx, |editor, ctx| {
            editor.set_placeholder_text(placeholder, ctx);
            editor.set_buffer_text(&text, ctx);
        });
        ctx.subscribe_to_view(&editor, |me, _, event, ctx| {
            if let EditorEvent::Edited(_) = event {
                me.save(ctx);
            }
        });
        editor
    }

    fn add_row(&mut self, row: QuickCommand, ctx: &mut ViewContext<Self>) {
        let id = self.next_id;
        self.next_id += 1;
        let name = Self::new_editor(&row.name, i18n::tr("e.g. dep"), ctx);
        let command = Self::new_editor(
            &row.command,
            i18n::tr("e.g. cd ~/repos/app && ./deploy.sh"),
            ctx,
        );
        let host_value = if row.host.trim().is_empty() || same_host(&row.host, &local_hostname()) {
            LOCAL_HOST.to_owned()
        } else {
            row.host.trim().to_owned()
        };
        let choices = Self::host_choices(&host_value, ctx);
        let selected = host_value.clone();
        let host = ctx.add_typed_action_view(move |ctx| {
            let mut dropdown = Dropdown::new(ctx);
            dropdown.set_top_bar_max_width(HOST_COLUMN_WIDTH);
            dropdown.set_items(
                choices
                    .into_iter()
                    .map(|(value, label)| {
                        DropdownItem::new(
                            label,
                            QuickCommandsTableAction::SetHost {
                                row: id,
                                host: value,
                            },
                        )
                    })
                    .collect(),
                ctx,
            );
            dropdown.set_selected_by_action(
                QuickCommandsTableAction::SetHost {
                    row: id,
                    host: selected,
                },
                ctx,
            );
            dropdown
        });
        self.rows.push(RowViews {
            id,
            name,
            host,
            host_value,
            command,
            delete: Default::default(),
        });
    }

    /// Saves the rows as they stand. Rows with neither a name nor a command are left out.
    fn save(&mut self, ctx: &mut ViewContext<Self>) {
        let rows: Vec<QuickCommand> = self
            .rows
            .iter()
            .map(|row| QuickCommand {
                name: row.name.as_ref(ctx).buffer_text(ctx).trim().to_owned(),
                host: row.host_value.clone(),
                command: row.command.as_ref(ctx).buffer_text(ctx).trim().to_owned(),
            })
            .filter(|row| !row.name.is_empty() || !row.command.is_empty())
            .collect();
        QuickCommandsModel::handle(ctx).update(ctx, |model, ctx| model.set_rows(rows, ctx));
    }

    fn render_header(appearance: &Appearance) -> Box<dyn Element> {
        let theme = appearance.theme();
        let color = theme.sub_text_color(theme.background()).into();
        let title = |text: &str| -> Box<dyn Element> {
            Text::new_inline(text.to_owned(), appearance.ui_font_family(), 12.)
                .with_style(Properties::default().weight(Weight::Semibold))
                .with_color(color)
                .finish()
        };
        Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_spacing(ROW_SPACING)
            .with_child(
                ConstrainedBox::new(title(i18n::tr("Short command")))
                    .with_width(NAME_COLUMN_WIDTH)
                    .finish(),
            )
            .with_child(
                ConstrainedBox::new(title(i18n::tr("Host")))
                    .with_width(HOST_COLUMN_WIDTH)
                    .finish(),
            )
            .with_child(Shrinkable::new(1., title(i18n::tr("Full command"))).finish())
            .with_child(ConstrainedBox::new(title("")).with_width(22.).finish())
            .finish()
    }

    fn render_input(editor: &ViewHandle<EditorView>, appearance: &Appearance) -> Box<dyn Element> {
        Container::new(
            TextInput::new(
                editor.clone(),
                UiComponentStyles::default()
                    .set_background(ElementFill::None)
                    .set_border_radius(CornerRadius::with_all(Radius::Pixels(0.)))
                    .set_border_width(0.),
            )
            .build()
            .finish(),
        )
        .with_padding(Padding::uniform(5.).with_left(8.).with_right(8.))
        .with_background(internal_colors::fg_overlay_1(appearance.theme()))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(4.)))
        .finish()
    }

    fn render_row(row: &RowViews, appearance: &Appearance) -> Box<dyn Element> {
        let theme = appearance.theme();
        let sub_text = theme.sub_text_color(theme.background());
        let main_text = theme.main_text_color(theme.background());
        let id = row.id;
        let delete = Hoverable::new(row.delete.clone(), move |hover| {
            let color = if hover.is_hovered() {
                main_text
            } else {
                sub_text
            };
            Container::new(
                ConstrainedBox::new(WarpIcon::X.to_warpui_icon(color).finish())
                    .with_width(14.)
                    .with_height(14.)
                    .finish(),
            )
            .with_padding(Padding::uniform(4.))
            .finish()
        })
        .on_click(move |ctx, _, _| ctx.dispatch_typed_action(QuickCommandsTableAction::Delete(id)))
        .with_cursor(Cursor::PointingHand)
        .finish();

        Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_spacing(ROW_SPACING)
            .with_child(
                ConstrainedBox::new(Self::render_input(&row.name, appearance))
                    .with_width(NAME_COLUMN_WIDTH)
                    .finish(),
            )
            .with_child(
                ConstrainedBox::new(ChildView::new(&row.host).finish())
                    .with_width(HOST_COLUMN_WIDTH)
                    .finish(),
            )
            .with_child(Shrinkable::new(1., Self::render_input(&row.command, appearance)).finish())
            .with_child(delete)
            .finish()
    }
}

impl Entity for QuickCommandsTable {
    type Event = ();
}

impl View for QuickCommandsTable {
    fn ui_name() -> &'static str {
        "QuickCommandsTable"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();
        let sub_text = theme.sub_text_color(theme.background()).into();

        let hint = Text::new(
            i18n::tr(
                "Typing a short command in a terminal runs the full command set for the host the terminal is on; anything typed after it is added to the end. * is any other host.",
            )
            .to_owned(),
            appearance.ui_font_family(),
            12.,
        )
        .with_color(sub_text)
        .finish();

        let mut rows = Flex::column().with_spacing(6.);
        if let Some(error) = QuickCommandsModel::as_ref(app).load_error() {
            rows.add_child(
                Text::new(
                    i18n::tr!(
                        "{path} could not be read, so changes here are not saved: {error}",
                        path = QuickCommandsModel::as_ref(app).path().display(),
                        error = error
                    ),
                    appearance.ui_font_family(),
                    12.,
                )
                .with_color(theme.ui_error_color())
                .finish(),
            );
        }
        if self.rows.is_empty() {
            rows.add_child(
                Text::new_inline(
                    i18n::tr("No quick commands yet.").to_owned(),
                    appearance.ui_font_family(),
                    12.,
                )
                .with_color(sub_text)
                .finish(),
            );
        }
        for row in &self.rows {
            rows.add_child(Self::render_row(row, appearance));
        }
        let list = ClippedScrollable::vertical(
            self.scroll_state.clone(),
            rows.finish(),
            ScrollbarWidth::Custom(4.),
            theme.nonactive_ui_detail().into(),
            theme.active_ui_detail().into(),
            ElementFill::None,
        )
        .finish();

        let add = appearance
            .ui_builder()
            .button(
                warpui::ui_components::button::ButtonVariant::Outlined,
                self.add_button.clone(),
            )
            .with_centered_text_label(i18n::tr("Add quick command").to_owned())
            .build()
            .with_cursor(Cursor::PointingHand)
            .on_click(|ctx, _, _| ctx.dispatch_typed_action(QuickCommandsTableAction::Add))
            .finish();

        Flex::column()
            .with_main_axis_size(MainAxisSize::Max)
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_spacing(12.)
            .with_child(hint)
            .with_child(Self::render_header(appearance))
            .with_child(Shrinkable::new(1., list).finish())
            .with_child(Flex::row().with_child(add).finish())
            .finish()
    }
}

impl TypedActionView for QuickCommandsTable {
    type Action = QuickCommandsTableAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            QuickCommandsTableAction::Add => {
                self.add_row(QuickCommand::default(), ctx);
                if let Some(row) = self.rows.last() {
                    ctx.focus(&row.name);
                }
            }
            QuickCommandsTableAction::Delete(id) => {
                self.rows.retain(|row| row.id != *id);
                self.save(ctx);
            }
            QuickCommandsTableAction::SetHost { row, host } => {
                if let Some(row) = self.rows.iter_mut().find(|candidate| candidate.id == *row) {
                    row.host_value = host.clone();
                }
                self.save(ctx);
            }
        }
        ctx.notify();
    }
}
