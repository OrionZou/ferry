//! Asks the user whether a phone of the account may connect to this computer (see
//! [`crate::remote_hosts::pairing`]), showing the code the phone shows.

use pathfinder_geometry::vector::vec2f;
use warp_core::ui::theme::Fill;
use warpui::elements::{
    Align, ChildAnchor, Container, MouseStateHandle, OffsetPositioning, ParentAnchor,
    ParentOffsetBounds, Stack,
};
use warpui::fonts::Weight;
use warpui::platform::Cursor;
use warpui::ui_components::button::ButtonVariant;
use warpui::ui_components::components::{Coords, UiComponent, UiComponentStyles};
use warpui::{AppContext, Element, Entity, SingletonEntity, TypedActionView, View, ViewContext};

use crate::appearance::Appearance;
use crate::remote_hosts::pairing::DevicePairings;
use crate::ui_components::dialog::{dialog_styles, Dialog};

pub struct PairingDialog {
    deny_mouse_state: MouseStateHandle,
    allow_mouse_state: MouseStateHandle,
}

impl PairingDialog {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        // The dialog renders from the pending request, so it has to be redrawn when that
        // changes: views are only redrawn when notified, and this one is first drawn at
        // startup, with no request.
        ctx.subscribe_to_model(&DevicePairings::handle(ctx), |_, _, _, ctx| ctx.notify());
        Self {
            deny_mouse_state: Default::default(),
            allow_mouse_state: Default::default(),
        }
    }
}

impl Entity for PairingDialog {
    type Event = ();
}

impl View for PairingDialog {
    fn ui_name() -> &'static str {
        "PairingDialog"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let Some(request) = DevicePairings::as_ref(app).pending() else {
            return warpui::elements::Empty::new().finish();
        };
        let button_style = UiComponentStyles {
            font_size: Some(14.),
            font_weight: Some(Weight::Bold),
            width: Some(160.),
            height: Some(40.),
            ..Default::default()
        };
        let allow_button = appearance
            .ui_builder()
            .button(ButtonVariant::Accent, self.allow_mouse_state.clone())
            .with_centered_text_label(i18n::tr("Allow").into())
            .with_style(button_style)
            .build()
            .with_cursor(Cursor::PointingHand)
            .on_click(|ctx, _, _| ctx.dispatch_typed_action(PairingDialogAction::Answer(true)))
            .finish();
        let deny_button = appearance
            .ui_builder()
            .button(ButtonVariant::Basic, self.deny_mouse_state.clone())
            .with_centered_text_label(i18n::tr("Deny").into())
            .with_style(button_style)
            .build()
            .with_cursor(Cursor::PointingHand)
            .on_click(|ctx, _, _| ctx.dispatch_typed_action(PairingDialogAction::Answer(false)))
            .finish();

        let title = i18n::tr!(
            "{name} wants to connect to this computer",
            name = request.requester_name
        );
        let body = i18n::tr!(
            "Code: {code}\n\nCheck that the phone shows the same code. Allowing it adds the phone's key to ~/.ssh/authorized_keys, so that it can open terminal sessions here as {user}. Unpairing on the phone takes it out again.",
            code = request.code,
            user = remote_hosts::device::local_username()
        );
        let dialog = Container::new(
            Dialog::new(
                title,
                Some(body),
                UiComponentStyles {
                    width: Some(460.),
                    padding: Some(Coords::uniform(24.)),
                    ..dialog_styles(appearance)
                },
            )
            .with_bottom_row_child(deny_button)
            .with_bottom_row_child(allow_button)
            .build()
            .finish(),
        )
        .with_margin_top(35.)
        .finish();

        let mut stack = Stack::new();
        stack.add_positioned_child(
            dialog,
            OffsetPositioning::offset_from_parent(
                vec2f(0., 0.),
                ParentOffsetBounds::WindowByPosition,
                ParentAnchor::Center,
                ChildAnchor::Center,
            ),
        );
        Container::new(Align::new(stack.finish()).finish())
            .with_background_color(Fill::blur().into())
            .with_corner_radius(app.windows().window_corner_radius())
            .finish()
    }
}

#[derive(Debug)]
pub enum PairingDialogAction {
    Answer(bool),
}

impl TypedActionView for PairingDialog {
    type Action = PairingDialogAction;

    fn handle_action(&mut self, action: &PairingDialogAction, ctx: &mut ViewContext<Self>) {
        match action {
            PairingDialogAction::Answer(allow) => {
                let allow = *allow;
                DevicePairings::handle(ctx)
                    .update(ctx, |pairings, ctx| pairings.answer(allow, ctx));
            }
        }
    }
}
