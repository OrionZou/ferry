//! A read-only code snippet with a shell label and "Copy" / "Run in terminal" buttons.

use warpui::elements::{
    Border, Container, CornerRadius, CrossAxisAlignment, Empty, Flex, MainAxisAlignment,
    MainAxisSize, MouseStateHandle, ParentElement, Radius, Text,
};
use warpui::ui_components::components::UiComponent;
use warpui::{AppContext, Element, EventContext, SingletonEntity};

use crate::appearance::Appearance;
use crate::terminal::shell::ShellType;
use crate::ui_components::blended_colors;
use crate::ui_components::buttons::icon_button;
use crate::ui_components::icons::Icon;
use crate::view_components::inline_action_header::{
    INLINE_ACTION_HEADER_VERTICAL_PADDING, INLINE_ACTION_HORIZONTAL_PADDING,
};

const CODE_BLOCK_CORNER_RADIUS: f32 = 8.0;

#[derive(Default, Clone)]
pub struct CodeSnippetButtonHandles {
    pub copy_button: MouseStateHandle,
    pub run_button: MouseStateHandle,
}

pub type HandleCode = Box<dyn FnMut(String, &mut EventContext)>;

fn render_button(
    appearance: &Appearance,
    icon: Icon,
    tooltip_text: &str,
    mouse_handle: MouseStateHandle,
    code: String,
    mut on_click: HandleCode,
) -> Container {
    let ui_builder = appearance.ui_builder().clone();
    let tooltip_text = tooltip_text.to_owned();

    Container::new(
        icon_button(appearance, icon, false, mouse_handle)
            .with_tooltip(move || ui_builder.tool_tip(tooltip_text.clone()).build().finish())
            .build()
            .on_click(move |ctx, _, _| {
                on_click(code.clone(), ctx);
            })
            .finish(),
    )
}

/// Renders a selectable code snippet with buttons to copy it and to run it in the terminal.
/// If `shell_type` is given, the shell's name is shown as a label below the snippet.
pub fn render_runnable_code_snippet(
    code_snippet: &str,
    shell_type: Option<ShellType>,
    on_execute: HandleCode,
    on_copy: HandleCode,
    mouse_handles: CodeSnippetButtonHandles,
    app: &AppContext,
) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let theme = appearance.theme();

    let code_element = Text::new(
        code_snippet.to_owned(),
        appearance.monospace_font_family(),
        appearance.monospace_font_size(),
    )
    .with_color(blended_colors::text_main(theme, theme.surface_1()))
    .with_selectable(true)
    .finish();

    let shell_label = match shell_type {
        Some(shell_type) => Text::new_inline(
            shell_type.name().to_owned(),
            appearance.monospace_font_family(),
            appearance.monospace_font_size(),
        )
        .with_color(blended_colors::text_sub(theme, theme.surface_3()))
        .finish(),
        None => Empty::new().finish(),
    };

    let copy_button = render_button(
        appearance,
        Icon::Copy,
        i18n::tr("Copy"),
        mouse_handles.copy_button,
        code_snippet.to_owned(),
        on_copy,
    )
    .finish();
    let run_button = render_button(
        appearance,
        Icon::TerminalInput,
        i18n::tr("Run in terminal"),
        mouse_handles.run_button,
        code_snippet.to_owned(),
        on_execute,
    )
    .with_margin_left(8.)
    .finish();

    let footer_row = Flex::row()
        .with_cross_axis_alignment(CrossAxisAlignment::Center)
        .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
        .with_main_axis_size(MainAxisSize::Max)
        .with_child(shell_label)
        .with_child(
            Flex::row()
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(copy_button)
                .with_child(run_button)
                .finish(),
        );

    let content = Flex::column()
        .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
        .with_child(
            Container::new(code_element)
                .with_background(theme.surface_2())
                .with_padding_top(INLINE_ACTION_HEADER_VERTICAL_PADDING)
                .with_padding_bottom(INLINE_ACTION_HEADER_VERTICAL_PADDING)
                .with_horizontal_padding(INLINE_ACTION_HORIZONTAL_PADDING)
                .with_corner_radius(CornerRadius::with_top(Radius::Pixels(
                    CODE_BLOCK_CORNER_RADIUS,
                )))
                .finish(),
        )
        .with_child(
            Container::new(footer_row.finish())
                .with_background(theme.surface_2())
                .with_padding_top(6.)
                .with_padding_bottom(12.)
                .with_horizontal_padding(INLINE_ACTION_HORIZONTAL_PADDING)
                .with_corner_radius(CornerRadius::with_bottom(Radius::Pixels(
                    CODE_BLOCK_CORNER_RADIUS,
                )))
                .finish(),
        );

    Container::new(content.finish())
        .with_border(Border::all(1.).with_border_fill(theme.outline()))
        .with_corner_radius(CornerRadius::with_all(Radius::Pixels(
            CODE_BLOCK_CORNER_RADIUS,
        )))
        .finish()
}
