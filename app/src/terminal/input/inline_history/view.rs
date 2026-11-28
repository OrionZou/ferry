//! Inline history menu view for up-arrow command history.
use pathfinder_color::ColorU;
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::color::internal_colors;
use warp_core::ui::theme::Fill;
use warpui::elements::ChildView;
use warpui::{AppContext, Element, Entity, ModelHandle, View, ViewContext, ViewHandle};

use crate::features::FeatureFlag;
use crate::search::data_source::{Query, QueryFilter};
use crate::search::mixer::SearchMixer;
use crate::terminal::history::LinkedWorkflowData;
use crate::terminal::input::buffer_model::InputBufferModel;
use crate::terminal::input::inline_history::data_source::{
    AcceptHistoryItem, InlineHistoryMenuDataSource,
};
use crate::terminal::input::inline_menu::{
    InlineMenuEvent, InlineMenuHeaderConfig, InlineMenuPositioner, InlineMenuView,
};
use crate::terminal::input::suggestions_mode_model::{
    InputSuggestionsModeEvent, InputSuggestionsModeModel,
};
use crate::terminal::model::session::active_session::ActiveSession;
use crate::ui_components::icons::Icon;
use crate::view_components::action_button::{ActionButton, ActionButtonTheme, ButtonSize};
use crate::workspace::WorkspaceAction;

#[derive(Debug, Clone)]
pub enum InlineHistoryMenuEvent {
    AcceptCommand {
        command: String,
        linked_workflow_data: Option<LinkedWorkflowData>,
    },
    SelectCommand {
        command: String,
        linked_workflow_data: Option<LinkedWorkflowData>,
    },
    NoResults,
    /// Emitted when the inline menu should be closed and additionally restore the
    /// original input buffer contents.
    Close,
}

struct ConfigureButtonTheme;

impl ActionButtonTheme for ConfigureButtonTheme {
    fn background(&self, _hovered: bool, _appearance: &Appearance) -> Option<Fill> {
        None
    }

    fn text_color(
        &self,
        hovered: bool,
        _background: Option<Fill>,
        appearance: &Appearance,
    ) -> ColorU {
        let theme = appearance.theme();
        if hovered {
            internal_colors::text_main(theme, theme.background())
        } else {
            internal_colors::text_sub(theme, theme.background())
        }
    }
}

pub struct InlineHistoryMenuView {
    menu_view: ViewHandle<InlineMenuView<AcceptHistoryItem>>,
    mixer: ModelHandle<SearchMixer<AcceptHistoryItem>>,
    buffer_model: ModelHandle<InputBufferModel>,
}

impl InlineHistoryMenuView {
    pub fn new(
        active_session: ModelHandle<ActiveSession>,
        input_suggestions_model: &ModelHandle<InputSuggestionsModeModel>,
        positioner: &ModelHandle<InlineMenuPositioner>,
        buffer_model: ModelHandle<InputBufferModel>,
        ctx: &mut ViewContext<Self>,
    ) -> Self {
        let data_source = ctx.add_model(|_| InlineHistoryMenuDataSource::new(active_session));

        let mixer = ctx.add_model(|ctx| {
            let mut mixer = SearchMixer::<AcceptHistoryItem>::new();
            mixer.add_sync_source(data_source, [QueryFilter::Commands]);
            mixer.run_query(
                Query {
                    text: String::new(),
                    filters: Default::default(),
                },
                ctx,
            );
            mixer
        });

        let menu_view = if FeatureFlag::InlineMenuHeaders.is_enabled() {
            let configure_button = ctx.add_view(|_| {
                ActionButton::new(i18n::tr("Configure"), ConfigureButtonTheme)
                    .with_icon(Icon::Settings)
                    .with_size(ButtonSize::Small)
                    .on_click(|ctx| {
                        ctx.dispatch_typed_action(WorkspaceAction::ShowSettingsPageWithSearch {
                            search_query: "commands history".into(),
                            section: None,
                        });
                    })
            });
            let header_config = InlineMenuHeaderConfig {
                label: i18n::tr("History").to_string(),
                trailing_element: Some(Box::new(move |_app: &AppContext| {
                    ChildView::new(&configure_button).finish()
                })),
            };
            ctx.add_typed_action_view(|ctx| {
                InlineMenuView::new(
                    mixer.clone(),
                    positioner.clone(),
                    input_suggestions_model,
                    ctx,
                )
                .with_header_config(header_config)
            })
        } else {
            ctx.add_typed_action_view(|ctx| {
                InlineMenuView::new(
                    mixer.clone(),
                    positioner.clone(),
                    input_suggestions_model,
                    ctx,
                )
            })
        };

        ctx.subscribe_to_model(input_suggestions_model, |me, model, event, ctx| {
            let InputSuggestionsModeEvent::ModeChanged { .. } = event;
            if model.as_ref(ctx).is_inline_history_menu() {
                me.open_with_current_buffer(ctx);
            }
        });

        ctx.subscribe_to_view(&menu_view, |_, _, event, ctx| match event {
            InlineMenuEvent::AcceptedItem { item } => {
                ctx.emit(InlineHistoryMenuEvent::AcceptCommand {
                    command: item.command.clone(),
                    linked_workflow_data: item.linked_workflow_data.clone(),
                });
            }
            InlineMenuEvent::SelectedItem { item } => {
                ctx.emit(InlineHistoryMenuEvent::SelectCommand {
                    command: item.command.clone(),
                    linked_workflow_data: item.linked_workflow_data.clone(),
                });
            }
            InlineMenuEvent::Dismissed => {
                ctx.emit(InlineHistoryMenuEvent::Close);
            }
            InlineMenuEvent::NoResults => {
                ctx.emit(InlineHistoryMenuEvent::NoResults);
            }
        });

        Self {
            menu_view,
            mixer,
            buffer_model,
        }
    }

    /// The command of the currently selected item, if any.
    pub fn selected_command(&self, app: &AppContext) -> Option<String> {
        self.menu_view
            .as_ref(app)
            .model()
            .as_ref(app)
            .selected_item()
            .map(|item| item.command.clone())
    }

    pub fn result_count(&self, app: &AppContext) -> usize {
        self.menu_view.as_ref(app).result_count()
    }

    pub fn select_up(&self, ctx: &mut ViewContext<Self>) {
        self.menu_view.update(ctx, |v, ctx| v.select_up(ctx));
    }

    pub fn select_down(&self, ctx: &mut ViewContext<Self>) {
        let should_close = self.menu_view.read(ctx, |v, _| {
            let result_count = v.result_count();
            let is_last_item_selected =
                result_count > 0 && v.selected_idx().is_some_and(|idx| idx == result_count - 1);
            is_last_item_selected || result_count == 0
        });

        if should_close {
            ctx.emit(InlineHistoryMenuEvent::Close);
        } else {
            self.menu_view.update(ctx, |v, ctx| v.select_down(ctx));
        }
    }

    pub fn accept_selected_item(&self, ctx: &mut ViewContext<Self>) {
        self.menu_view
            .update(ctx, |v, ctx| v.accept_selected_item(ctx));
    }

    fn open_with_current_buffer(&mut self, ctx: &mut ViewContext<Self>) {
        let query_text = self.buffer_model.as_ref(ctx).current_value().to_owned();
        self.mixer.update(ctx, |mixer, ctx| {
            mixer.run_query(
                Query {
                    text: query_text,
                    filters: Default::default(),
                },
                ctx,
            );
        });
    }
}

impl View for InlineHistoryMenuView {
    fn ui_name() -> &'static str {
        "InlineHistoryMenuView"
    }

    fn render(&self, _app: &warpui::AppContext) -> Box<dyn Element> {
        ChildView::new(&self.menu_view).finish()
    }
}

impl Entity for InlineHistoryMenuView {
    type Event = InlineHistoryMenuEvent;
}
