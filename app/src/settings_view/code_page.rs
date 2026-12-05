use warp_core::features::FeatureFlag;
use warp_core::report_if_error;
use warp_core::settings::ToggleableSetting as _;
use warpui::elements::{ChildView, Element};
use warpui::keymap::ContextPredicate;
use warpui::ui_components::components::UiComponent;
use warpui::ui_components::switch::SwitchStateHandle;
use warpui::{
    Action, AppContext, Entity, SingletonEntity, TypedActionView, View, ViewContext, ViewHandle,
};

#[cfg(feature = "local_fs")]
use super::features::external_editor::ExternalEditorView;
use super::settings_page::{
    build_sub_header, render_body_item, Category, LocalOnlyIconState, MatchData, PageType,
    SettingsPageMeta, SettingsPageViewHandle, SettingsWidget, ToggleState, HEADER_PADDING,
};
use super::{flags, SettingsAction, SettingsSection, ToggleSettingActionPair};
use crate::appearance::Appearance;
use crate::settings::CodeSettings;
use crate::workspace::tab_settings::TabSettings;

/// Identifies which subpage of the Code settings the user is viewing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeSubpage {
    /// External editor, code review panel, and project explorer settings.
    EditorAndCodeReview,
}

impl CodeSubpage {
    pub fn from_section(section: SettingsSection) -> Option<Self> {
        match section {
            SettingsSection::EditorAndCodeReview => Some(Self::EditorAndCodeReview),
            SettingsSection::About
            | SettingsSection::Account
            | SettingsSection::Appearance
            | SettingsSection::Features
            | SettingsSection::Keybindings
            | SettingsSection::Privacy
            | SettingsSection::Referrals
            | SettingsSection::Scripting
            | SettingsSection::SharedBlocks
            | SettingsSection::Teams
            | SettingsSection::WarpDrive
            | SettingsSection::Warpify
            | SettingsSection::RemoteSessions
            | SettingsSection::Code => None,
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::EditorAndCodeReview => "Editor and Code Review",
        }
    }
}

pub struct CodeSettingsPageView {
    page: PageType<Self>,
    active_subpage: Option<CodeSubpage>,
    #[cfg(feature = "local_fs")]
    external_editor_view: ViewHandle<ExternalEditorView>,
}

impl CodeSettingsPageView {
    pub fn new(ctx: &mut ViewContext<CodeSettingsPageView>) -> Self {
        Self {
            page: Self::build_full_page(),
            active_subpage: None,
            #[cfg(feature = "local_fs")]
            external_editor_view: ctx.add_typed_action_view(ExternalEditorView::new),
        }
    }

    /// Set the active subpage and rebuild the page to show only the relevant widgets.
    pub fn set_active_subpage(
        &mut self,
        subpage: Option<CodeSubpage>,
        ctx: &mut ViewContext<Self>,
    ) {
        if self.active_subpage != subpage {
            self.active_subpage = subpage;
            // Rebuild the page with the relevant widgets for the selected subpage,
            // or the full categorized page when subpage is None.
            if let Some(subpage) = subpage {
                let mut widgets: Vec<Box<dyn SettingsWidget<View = Self>>> =
                    vec![Box::new(CodeSubpageHeaderWidget {
                        title: subpage.title(),
                    })];
                match subpage {
                    CodeSubpage::EditorAndCodeReview => {
                        widgets.extend(Self::editor_and_code_review_widgets());
                    }
                }
                // Subpage widgets render their own subheader-sized titles,
                // so we don't pass a page-level title.
                self.page = PageType::new_uncategorized(widgets, None);
            } else {
                // None: rebuild the full categorized page (all widgets).
                self.page = Self::build_full_page();
            }
            ctx.notify();
        }
    }

    fn editor_and_code_review_widgets() -> Vec<Box<dyn SettingsWidget<View = Self>>> {
        #[cfg(feature = "local_fs")]
        let mut widgets: Vec<Box<dyn SettingsWidget<View = Self>>> =
            vec![Box::new(ExternalEditorCodeWidget)];
        #[cfg(not(feature = "local_fs"))]
        let mut widgets: Vec<Box<dyn SettingsWidget<View = Self>>> = vec![];
        widgets.extend([
            Box::new(CodeReviewPanelToggleWidget::default())
                as Box<dyn SettingsWidget<View = Self>>,
            Box::new(CodeReviewDiffStatsToggleWidget::default()),
            Box::new(FormatOnSaveToggleWidget::default()),
        ]);
        widgets
    }

    /// Builds the full categorized page with all Code widgets.
    /// Used when resetting to all-widgets mode for search.
    fn build_full_page() -> PageType<Self> {
        let categories = vec![Category::new(
            "Code Editor and Review",
            Self::editor_and_code_review_widgets(),
        )];
        PageType::new_categorized(categories, None)
    }
}

impl Entity for CodeSettingsPageView {
    type Event = ();
}

impl View for CodeSettingsPageView {
    fn ui_name() -> &'static str {
        "CodePage"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        self.page.render(self, app)
    }
}

// Define the code page actions.
#[derive(Debug, Clone)]
#[allow(clippy::enum_variant_names)]
pub enum CodeSettingsPageAction {
    ToggleCodeReviewPanel,
    ToggleShowCodeReviewDiffStats,
    ToggleFormatOnSave,
}

impl TypedActionView for CodeSettingsPageView {
    type Action = CodeSettingsPageAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            CodeSettingsPageAction::ToggleCodeReviewPanel => {
                TabSettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings.show_code_review_button.toggle_and_save_value(ctx));
                });
                ctx.notify();
            }
            CodeSettingsPageAction::ToggleShowCodeReviewDiffStats => {
                TabSettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings
                        .show_code_review_diff_stats
                        .toggle_and_save_value(ctx));
                });
                ctx.notify();
            }
            CodeSettingsPageAction::ToggleFormatOnSave => {
                CodeSettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings.format_on_save.toggle_and_save_value(ctx));
                });
                ctx.notify();
            }
        }
    }
}

pub fn init_actions_from_parent_view<T: Action + Clone>(
    app: &mut AppContext,
    context: &ContextPredicate,
    builder: fn(SettingsAction) -> T,
) {
    if FeatureFlag::OpenWarpNewSettingsModes.is_enabled() {
        ToggleSettingActionPair::add_toggle_setting_action_pairs_as_bindings(
            vec![
                ToggleSettingActionPair::new(
                    "code review button",
                    builder(SettingsAction::Code(
                        CodeSettingsPageAction::ToggleCodeReviewPanel,
                    )),
                    context,
                    flags::SHOW_CODE_REVIEW_BUTTON_FLAG,
                ),
                ToggleSettingActionPair::new(
                    "diff stats on code review button",
                    builder(SettingsAction::Code(
                        CodeSettingsPageAction::ToggleShowCodeReviewDiffStats,
                    )),
                    context,
                    flags::SHOW_CODE_REVIEW_DIFF_STATS_FLAG,
                ),
            ],
            app,
        );
    }
}

struct CodeSubpageHeaderWidget {
    title: &'static str,
}

impl SettingsWidget for CodeSubpageHeaderWidget {
    type View = CodeSettingsPageView;

    fn search_terms(&self) -> &str {
        self.title
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        build_sub_header(appearance, self.title, None)
            .with_padding_bottom(HEADER_PADDING)
            .finish()
    }
}

#[cfg(feature = "local_fs")]
struct ExternalEditorCodeWidget;

#[cfg(feature = "local_fs")]
impl SettingsWidget for ExternalEditorCodeWidget {
    type View = CodeSettingsPageView;

    fn search_terms(&self) -> &str {
        "code editor open files markdown layout pane tab"
    }

    fn render(
        &self,
        view: &Self::View,
        _appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        ChildView::new(&view.external_editor_view).finish()
    }
}

impl SettingsPageMeta for CodeSettingsPageView {
    fn section() -> SettingsSection {
        SettingsSection::Code
    }

    fn update_filter(&mut self, query: &str, ctx: &mut ViewContext<Self>) -> MatchData {
        self.page.update_filter(query, ctx)
    }

    fn should_render(&self, _ctx: &AppContext) -> bool {
        FeatureFlag::OpenWarpNewSettingsModes.is_enabled()
    }

    fn scroll_to_widget(&mut self, widget_id: &'static str) {
        self.page.scroll_to_widget(widget_id)
    }

    fn clear_highlighted_widget(&mut self) {
        self.page.clear_highlighted_widget();
    }
}

impl From<ViewHandle<CodeSettingsPageView>> for SettingsPageViewHandle {
    fn from(view_handle: ViewHandle<CodeSettingsPageView>) -> Self {
        SettingsPageViewHandle::Code(view_handle)
    }
}

#[derive(Default)]
struct CodeReviewPanelToggleWidget {
    switch_state: SwitchStateHandle,
}

impl SettingsWidget for CodeReviewPanelToggleWidget {
    type View = CodeSettingsPageView;

    fn search_terms(&self) -> &str {
        "code review panel right side diff git"
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let tab_settings = TabSettings::as_ref(app);

        render_body_item::<CodeSettingsPageAction>(
            "Show code review button".into(),
            None,
            LocalOnlyIconState::Hidden,
            ToggleState::Enabled,
            appearance,
            appearance
                .ui_builder()
                .switch(self.switch_state.clone())
                .check(*tab_settings.show_code_review_button)
                .build()
                .on_click(move |ctx, _, _| {
                    ctx.dispatch_typed_action(CodeSettingsPageAction::ToggleCodeReviewPanel);
                })
                .finish(),
            Some(
                "Show a button in the top right of the window to toggle the code review panel."
                    .into(),
            ),
        )
    }
}

#[derive(Default)]
struct CodeReviewDiffStatsToggleWidget {
    switch_state: SwitchStateHandle,
}

impl SettingsWidget for CodeReviewDiffStatsToggleWidget {
    type View = CodeSettingsPageView;

    fn search_terms(&self) -> &str {
        "code review diff stats lines added removed counts"
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let tab_settings = TabSettings::as_ref(app);

        render_body_item::<CodeSettingsPageAction>(
            "Show diff stats on code review button".into(),
            None,
            LocalOnlyIconState::Hidden,
            ToggleState::Enabled,
            appearance,
            appearance
                .ui_builder()
                .switch(self.switch_state.clone())
                .check(*tab_settings.show_code_review_diff_stats)
                .build()
                .on_click(move |ctx, _, _| {
                    ctx.dispatch_typed_action(
                        CodeSettingsPageAction::ToggleShowCodeReviewDiffStats,
                    );
                })
                .finish(),
            Some("Show lines added and removed counts on the code review button.".into()),
        )
    }
}

#[derive(Default)]
struct FormatOnSaveToggleWidget {
    switch_state: SwitchStateHandle,
}

impl SettingsWidget for FormatOnSaveToggleWidget {
    type View = CodeSettingsPageView;

    fn search_terms(&self) -> &str {
        "format on save lsp language server formatting reformat editor"
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let code_settings = CodeSettings::as_ref(app);

        render_body_item::<CodeSettingsPageAction>(
            "Format on save (requires an active language server)".into(),
            None,
            LocalOnlyIconState::Hidden,
            ToggleState::Enabled,
            appearance,
            appearance
                .ui_builder()
                .switch(self.switch_state.clone())
                .check(*code_settings.format_on_save)
                .build()
                .on_click(move |ctx, _, _| {
                    ctx.dispatch_typed_action(CodeSettingsPageAction::ToggleFormatOnSave);
                })
                .finish(),
            Some(
                "Only applies when a language server is active for the file. Automatically formats the file with the language server on save; other LSP features (hover, go-to-definition, references, diagnostics) are unaffected."
                    .into(),
            ),
        )
    }
}
