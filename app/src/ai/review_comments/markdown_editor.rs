use warp_core::ui::appearance::Appearance;
use warp_editor::render::element::VerticalExpansionBehavior;
use warpui::units::Pixels;
use warpui::{SingletonEntity, View, ViewContext, ViewHandle};

use crate::editor::InteractionState;
use crate::notebooks::editor::model::NotebooksEditorModel;
use crate::notebooks::editor::rich_text_styles;
use crate::notebooks::editor::view::{RichTextEditorConfig, RichTextEditorView};
use crate::notebooks::link::{NotebookLinks, SessionSource};
use crate::settings::FontSettings;

pub(crate) fn create_readonly_comment_markdown_editor<V>(
    markdown_content: &str,
    disable_scrolling: bool,
    max_width: Option<Pixels>,
    ctx: &mut ViewContext<V>,
) -> ViewHandle<RichTextEditorView>
where
    V: View,
{
    let editor = create_comment_markdown_editor_inner(
        Some(markdown_content),
        disable_scrolling,
        max_width,
        ctx,
    );
    editor.update(ctx, |editor, ctx| {
        editor.set_interaction_state(InteractionState::Selectable, ctx);
    });
    editor
}

fn create_comment_markdown_editor_inner<V>(
    markdown_content: Option<&str>,
    disable_scrolling: bool,
    max_width: Option<Pixels>,
    ctx: &mut ViewContext<V>,
) -> ViewHandle<RichTextEditorView>
where
    V: View,
{
    let rich_text_styles = rich_text_styles(Appearance::as_ref(ctx), FontSettings::as_ref(ctx));
    let window_id = ctx.window_id();
    let parent_view_id = ctx.view_id();

    let model = ctx.add_model(|ctx| NotebooksEditorModel::new(rich_text_styles, window_id, ctx));
    let links = ctx.add_model(|ctx| NotebookLinks::new(SessionSource::Active(window_id), ctx));

    let parent_view_name = ctx.view_name(window_id, parent_view_id).unwrap_or_default();
    let parent_position_id = format!("{}_{}", parent_view_name, parent_view_id);

    // Embedded objects (notebooks, workflows) are disabled since comments don't support them.
    // Shell command execution is disabled so Cmd/Ctrl+Enter submits the comment instead.
    // Block insertion menu (slash menu) is disabled since the comment editor is small.
    let editor = ctx.add_typed_action_view(|ctx| {
        RichTextEditorView::new(
            parent_position_id,
            model.clone(),
            links,
            RichTextEditorConfig {
                gutter_width: Some(0.0),
                embedded_objects_enabled: Some(false),
                vertical_expansion_behavior: Some(VerticalExpansionBehavior::GrowToMaxHeight),
                max_width,
                can_execute_shell_commands: Some(false),
                disable_block_insertion_menu: true,
                disable_scrolling,
            },
            ctx,
        )
    });

    if let Some(comment_content) = markdown_content {
        model.update(ctx, |m, ctx| {
            m.reset_with_markdown(comment_content, ctx);
        });
    }

    editor
}
