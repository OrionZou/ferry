use pathfinder_geometry::vector::vec2f;
use ui_components::{button, Component as _, Options as _};
use warp_core::send_telemetry_from_ctx;
use warp_core::ui::appearance::Appearance;
use warp_core::ui::theme::WarpTheme;
use warpui_core::assets::asset_cache::AssetSource;
use warpui_core::elements::{
    CacheOption, ChildAnchor, Container, Empty, Image, OffsetPositioning, ParentAnchor,
    ParentElement, ParentOffsetBounds, Rect, Shrinkable, Stack,
};
use warpui_core::image_cache::ImageType;
use warpui_core::keymap::macros::*;
use warpui_core::keymap::{FixedBinding, Keystroke};
use warpui_core::presenter::ChildView;
use warpui_core::{
    AppContext, Element, Entity, ModelHandle, SingletonEntity as _, TypedActionView, View,
    ViewContext, ViewHandle,
};

use crate::model::{OnboardingStateEvent, OnboardingStateModel, OnboardingStep, SelectedSettings};
use crate::slides::{
    CustomizeUISlide, IntroSlide, IntroSlideEvent, OnboardingSlide, ThemePickerSlide,
    ThemePickerSlideEvent,
};
use crate::telemetry::OnboardingEvent;

#[derive(Clone, Debug)]
pub enum OnboardingViewEvent {
    ThemeSelected {
        theme_name: String,
    },
    SyncWithOsToggled {
        enabled: bool,
    },
    OnboardingCompleted(SelectedSettings),
    OnboardingSkipped,
    /// Emitted when the user clicks "Log in" on the welcome slide (existing users).
    LoginFromWelcomeRequested,
    /// Emitted when the user clicks the "Privacy Settings" link on the theme slide.
    PrivacySettingsRequested,
}

pub struct OnboardingView {
    onboarding_state: ModelHandle<OnboardingStateModel>,
    intro_slide: ViewHandle<IntroSlide>,
    theme_picker_slide: ViewHandle<ThemePickerSlide>,
    customize_slide: ViewHandle<CustomizeUISlide>,
    skippable: bool,
    close_button: button::Button,
}

#[derive(Clone, Copy, Debug)]
pub enum OnboardingAction {
    UpKey,
    DownKey,
    LeftKey,
    RightKey,
    TabKey,
    EnterKey,
    CmdOrCtrlEnterKey,
    Escape,
}

fn dispatch_onboarding_action_to_slide<V: OnboardingSlide>(
    slide: &mut V,
    action: OnboardingAction,
    ctx: &mut ViewContext<V>,
) {
    match action {
        OnboardingAction::UpKey => slide.on_up(ctx),
        OnboardingAction::DownKey => slide.on_down(ctx),
        OnboardingAction::LeftKey => slide.on_left(ctx),
        OnboardingAction::RightKey => slide.on_right(ctx),
        OnboardingAction::TabKey => slide.on_tab(ctx),
        OnboardingAction::EnterKey => slide.on_enter(ctx),
        OnboardingAction::CmdOrCtrlEnterKey => slide.on_cmd_or_ctrl_enter(ctx),
        OnboardingAction::Escape => slide.on_escape(ctx),
    }
}

impl OnboardingView {
    pub fn new(
        theme_picker_themes: [WarpTheme; 4],
        skippable: bool,
        ctx: &mut ViewContext<Self>,
    ) -> Self {
        let onboarding_state = ctx.add_model(|_| OnboardingStateModel::new());
        ctx.subscribe_to_model(&onboarding_state, |me, _model, event, ctx| {
            // If any of the model state changes, re-focus the onboarding view if necessary.
            if !ctx.is_self_or_child_focused() {
                ctx.focus_self();
            }
            ctx.notify();

            match event {
                OnboardingStateEvent::Completed => {
                    me.handle_onboarding_completed(ctx);
                }
                OnboardingStateEvent::SelectedSlideChanged => {}
            }
        });

        let intro_slide = {
            let onboarding_state = onboarding_state.clone();
            ctx.add_typed_action_view(move |_| IntroSlide::new(onboarding_state))
        };

        ctx.subscribe_to_view(&intro_slide, |_me, _view, event, ctx| match event {
            IntroSlideEvent::LoginRequested => {
                ctx.emit(OnboardingViewEvent::LoginFromWelcomeRequested);
            }
        });

        let theme_picker_slide = {
            let onboarding_state = onboarding_state.clone();
            ctx.add_typed_action_view(move |ctx| {
                ThemePickerSlide::new(theme_picker_themes, onboarding_state, ctx)
            })
        };

        let customize_slide = {
            let onboarding_state = onboarding_state.clone();
            ctx.add_typed_action_view(move |_| CustomizeUISlide::new(onboarding_state))
        };

        ctx.subscribe_to_view(&theme_picker_slide, |me, _view, event, ctx| {
            me.handle_theme_picker_slide_event(event, ctx);
        });

        Self {
            onboarding_state,
            intro_slide,
            theme_picker_slide,
            customize_slide,
            skippable,
            close_button: button::Button::default(),
        }
    }

    /// Returns the user's in-progress "use vertical tabs" choice from the
    /// Customize slide. Reads the onboarding model directly because the
    /// global `TabSettings` is not updated until the flow completes.
    pub fn use_vertical_tabs(&self, ctx: &AppContext) -> bool {
        self.onboarding_state
            .as_ref(ctx)
            .ui_customization()
            .use_vertical_tabs
    }

    /// Start the onboarding flow.
    pub fn start_onboarding(&self, ctx: &mut ViewContext<Self>) {
        ctx.focus_self();

        Self::preload_onboarding_images(ctx);

        send_telemetry_from_ctx!(OnboardingEvent::OnboardingStarted, ctx);
        send_telemetry_from_ctx!(
            OnboardingEvent::SlideViewed {
                slide_name: "intro".to_string(),
            },
            ctx
        );
    }

    /// Eagerly load all onboarding images into the asset cache so they render
    /// instantly when each slide is shown.
    fn preload_onboarding_images(ctx: &mut ViewContext<Self>) {
        let asset_cache = warpui_core::assets::asset_cache::AssetCache::as_ref(ctx);
        asset_cache.load_asset::<ImageType>(AssetSource::Bundled {
            path: crate::slides::layout::ONBOARDING_BG_PATH,
        });
        for path in CustomizeUISlide::VISUAL_IMAGE_PATHS {
            asset_cache.load_asset::<ImageType>(AssetSource::Bundled { path });
        }
        for path in ThemePickerSlide::VISUAL_IMAGE_PATHS {
            asset_cache.load_asset::<ImageType>(AssetSource::Bundled { path });
        }
    }

    fn handle_onboarding_completed(&mut self, ctx: &mut ViewContext<Self>) {
        let settings = self.onboarding_state.as_ref(ctx).settings();
        ctx.emit(OnboardingViewEvent::OnboardingCompleted(settings));
    }

    fn handle_theme_picker_slide_event(
        &mut self,
        event: &ThemePickerSlideEvent,
        ctx: &mut ViewContext<Self>,
    ) {
        match event {
            ThemePickerSlideEvent::ThemeSelected { theme_name } => {
                ctx.emit(OnboardingViewEvent::ThemeSelected {
                    theme_name: theme_name.clone(),
                });
            }
            ThemePickerSlideEvent::SyncWithOsToggled { enabled } => {
                ctx.emit(OnboardingViewEvent::SyncWithOsToggled { enabled: *enabled });
            }
            ThemePickerSlideEvent::PrivacySettingsRequested => {
                ctx.emit(OnboardingViewEvent::PrivacySettingsRequested);
            }
        }
    }
}

impl Entity for OnboardingView {
    type Event = OnboardingViewEvent;
}

impl View for OnboardingView {
    fn ui_name() -> &'static str {
        "OnboardingView"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let theme = appearance.theme();

        let mut stack = Stack::new();

        if let Some(img) = theme.background_image() {
            // Render the image behind everything.
            stack.add_child(
                Shrinkable::new(
                    1.,
                    Image::new(img.source(), CacheOption::Original)
                        .cover()
                        .finish(),
                )
                .finish(),
            );

            // Overlay the theme background so the image shows through at img.opacity.
            let overlay_opacity = (100u8).saturating_sub(img.opacity);
            stack.add_child(
                Rect::new()
                    .with_background(theme.background().with_opacity(overlay_opacity))
                    .finish(),
            );
        } else {
            stack.add_child(
                Container::new(Empty::new().finish())
                    .with_background(theme.background())
                    .finish(),
            );
        }

        let selected_slide = self.onboarding_state.as_ref(app).step();
        let slide = match selected_slide {
            OnboardingStep::Intro => ChildView::new(&self.intro_slide).finish(),
            OnboardingStep::ThemePicker => ChildView::new(&self.theme_picker_slide).finish(),
            OnboardingStep::Customize => ChildView::new(&self.customize_slide).finish(),
        };

        stack.add_child(slide);

        if self.skippable {
            let esc = Keystroke::parse("escape").unwrap_or_default();

            let close_button = self.close_button.render(
                appearance,
                button::Params {
                    content: button::Content::Label(i18n::tr("Skip").into()),
                    theme: &button::themes::Naked,
                    options: button::Options {
                        size: button::Size::Small,
                        keystroke: Some(esc),
                        on_click: Some(Box::new(|ctx, _app, _pos| {
                            ctx.dispatch_typed_action(OnboardingAction::Escape);
                        })),
                        ..button::Options::default(appearance)
                    },
                },
            );

            stack.add_positioned_child(
                close_button,
                OffsetPositioning::offset_from_parent(
                    vec2f(-24., 24.),
                    ParentOffsetBounds::WindowByPosition,
                    ParentAnchor::TopRight,
                    ChildAnchor::TopRight,
                ),
            );
        }

        stack.finish()
    }
}

impl TypedActionView for OnboardingView {
    type Action = OnboardingAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        if matches!(action, OnboardingAction::Escape) && self.skippable {
            ctx.emit(OnboardingViewEvent::OnboardingSkipped);
            return;
        }

        let selected_slide = self.onboarding_state.as_ref(ctx).step();

        match selected_slide {
            OnboardingStep::Intro => self.intro_slide.update(ctx, |slide, ctx| {
                dispatch_onboarding_action_to_slide(slide, *action, ctx)
            }),
            OnboardingStep::ThemePicker => self.theme_picker_slide.update(ctx, |slide, ctx| {
                dispatch_onboarding_action_to_slide(slide, *action, ctx)
            }),
            OnboardingStep::Customize => self.customize_slide.update(ctx, |slide, ctx| {
                dispatch_onboarding_action_to_slide(slide, *action, ctx)
            }),
        }
    }
}

pub fn init(app: &mut AppContext) {
    app.register_fixed_bindings([
        FixedBinding::new(
            "up",
            OnboardingAction::UpKey,
            id!(OnboardingView::ui_name()),
        ),
        FixedBinding::new(
            "down",
            OnboardingAction::DownKey,
            id!(OnboardingView::ui_name()),
        ),
        FixedBinding::new(
            "left",
            OnboardingAction::LeftKey,
            id!(OnboardingView::ui_name()),
        ),
        FixedBinding::new(
            "right",
            OnboardingAction::RightKey,
            id!(OnboardingView::ui_name()),
        ),
        FixedBinding::new(
            "tab",
            OnboardingAction::TabKey,
            id!(OnboardingView::ui_name()),
        ),
        FixedBinding::new(
            "enter",
            OnboardingAction::EnterKey,
            id!(OnboardingView::ui_name()),
        ),
        FixedBinding::new(
            "numpadenter",
            OnboardingAction::EnterKey,
            id!(OnboardingView::ui_name()),
        ),
        FixedBinding::new(
            "cmdorctrl-enter",
            OnboardingAction::CmdOrCtrlEnterKey,
            id!(OnboardingView::ui_name()),
        ),
        FixedBinding::new(
            "cmdorctrl-numpadenter",
            OnboardingAction::CmdOrCtrlEnterKey,
            id!(OnboardingView::ui_name()),
        ),
        FixedBinding::new(
            "escape",
            OnboardingAction::Escape,
            id!(OnboardingView::ui_name()),
        ),
    ]);
}
