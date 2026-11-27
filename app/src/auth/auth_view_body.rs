use lazy_static::lazy_static;
use warp_core::features::FeatureFlag;
use warp_core::ui::appearance::DEFAULT_COMMAND_PALETTE_FONT_SIZE;
use warp_core::ui::builder::UiBuilder;
use warp_editor::editor::NavigationKey;
use warpui::accessibility::{AccessibilityContent, WarpA11yRole};
use warpui::color::ColorU;
use warpui::elements::{
    Align, Border, Container, CornerRadius, CrossAxisAlignment, Dismiss, Fill, Flex,
    MainAxisAlignment, MainAxisSize, MouseStateHandle, ParentElement, Radius, Stack,
};
use warpui::fonts::Weight;
use warpui::keymap::FixedBinding;
use warpui::ui_components::components::{Coords, UiComponent, UiComponentStyles};
use warpui::{
    AppContext, Element, Entity, FocusContext, SingletonEntity, TypedActionView, UpdateModel, View,
    ViewContext, ViewHandle,
};

use super::auth_manager::{AuthManager, AuthManagerEvent};
use super::auth_view_modal::AuthViewVariant;
use super::auth_view_shared_helpers::{
    action_button_color_and_variant, render_offline_info_overlay_body, render_overlay,
    render_privacy_settings_overlay_body, render_square_logo, PrivacySettingsActions,
    PrivacySettingsHandles,
};
use super::AuthStateProvider;
use crate::appearance::Appearance;
use crate::auth::auth_view_shared_helpers::render_offline_contents;
use crate::editor::{
    EditorView, InteractionState, PropagateAndNoOpNavigationKeys, SingleLineEditorOptions,
    TextColors, TextOptions,
};
use crate::modal::MODAL_CORNER_RADIUS;
use crate::network::NetworkStatus;
use crate::server::telemetry::{LoginEventSource, TelemetryEvent};
use crate::settings::{AISettings, PrivacySettings};
use crate::themes::theme::Fill as ThemeFill;
use crate::util::color::{darken, lighten};
use crate::{send_telemetry_from_ctx, send_telemetry_sync_from_ctx};

const TOS_URL: &str = "https://www.warp.dev/terms-of-service";

const COMMON_BODY_UI_FONT_SIZE: f32 = 12.;
const AUTH_MODAL_GAP: f32 = 16.;

const AUTH_TOKEN_INPUT_BORDER_RADIUS: Radius = Radius::Pixels(4.);

lazy_static! {
    static ref BODY_TEXT_COLOR: ColorU = ColorU::new(157, 157, 157, 255);
    static ref HOVERED_BODY_TEXT_COLOR: ColorU = lighten(*BODY_TEXT_COLOR);
    static ref AUTH_TOKEN_INPUT_BACKGROUND: Fill = ColorU::white().into();
    static ref AUTH_TOKEN_INPUT_TEXT_COLOR: ThemeFill = ThemeFill::Solid(ColorU::black());
    static ref AUTH_TOKEN_INPUT_TEXT_DISABLED: ThemeFill =
        AUTH_TOKEN_INPUT_TEXT_COLOR.with_opacity(20);
    static ref AUTH_TOKEN_INPUT_TEXT_HINT: ThemeFill = AUTH_TOKEN_INPUT_TEXT_COLOR.with_opacity(40);
}

pub fn init(app: &mut AppContext) {
    use warpui::keymap::macros::*;

    app.register_fixed_bindings([FixedBinding::new(
        "enter",
        AuthViewBodyAction::Signup,
        id!("AuthViewBody"),
    )]);
    app.register_fixed_bindings([FixedBinding::new(
        "escape",
        AuthViewBodyAction::Close,
        id!("AuthViewBody"),
    )]);
}

#[derive(Default)]
struct MouseStateHandles {
    login_link_mouse_state_handle: MouseStateHandle,
    enter_login_later_mouse_state_handle: MouseStateHandle,
    confirm_login_later_mouse_state_handle: MouseStateHandle,
    tos_mouse_state_handle: MouseStateHandle,
    sign_up_mouse_state_handle: MouseStateHandle,
    submit_password_form_mouse_state_handle: MouseStateHandle,
    switch_password_form_mode_mouse_state_handle: MouseStateHandle,
    learn_more_mouse_state_handle: MouseStateHandle,
    privacy_settings_mouse_state_handle: MouseStateHandle,
    close_button_mouse_state_handle: MouseStateHandle,
}

#[derive(Copy, Clone, Debug)]
pub enum AuthViewOverlay {
    PrivacySettings,
    OfflineInfo,
}

pub struct AuthViewBody {
    variant: AuthViewVariant,
    mouse_state_handles: MouseStateHandles,
    privacy_settings_handles: PrivacySettingsHandles,
    active_overlay: Option<AuthViewOverlay>,
    auth_step: AuthStep,
    loginless_step: LoginlessStep,
    allow_loginless: bool,
    email_input: ViewHandle<EditorView>,
    password_input: ViewHandle<EditorView>,
    password_form_mode: PasswordFormMode,
    password_form_status: PasswordFormStatus,
}

/// Whether the email and password form signs in to an existing account or creates one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordFormMode {
    SignIn,
    SignUp,
}

/// What the email and password form is currently telling the user.
enum PasswordFormStatus {
    Idle,
    /// A request is in flight; the form can't be submitted again until it finishes.
    Submitting,
    /// The last attempt failed. Holds the message to show.
    Failed(String),
    /// An account was created for this email address, and has to be confirmed through the
    /// link that was emailed to it.
    ConfirmationSent(String),
}

/// State for two-step loginless flow for anonymous users
enum LoginlessStep {
    /// Initial state: user has not yet clicked "sign up later" entrypoint
    Start,
    /// Confirmation state: user has clicked "sign up later" and is now in confirmation view
    Initiated,
}

pub enum AuthStep {
    SelectAuthPathway,
    /// The form for signing in or signing up with an email address and password.
    EmailPassword,
}

#[derive(Clone, Copy, Debug)]
pub enum AuthViewBodyAction {
    Login,
    InitiateLoginLater,
    LoginLater,
    Signup,
    SignupAnonymousUser,
    SubmitPasswordForm,
    SwitchPasswordFormMode,
    ShowOverlay(AuthViewOverlay),
    HideOverlay,
    ToggleTelemetry,
    ToggleCrashReporting,
    ToggleCloudConversationStorage,
    Close,
}

impl AuthViewBody {
    pub fn new(variant: AuthViewVariant, ctx: &mut ViewContext<Self>) -> Self {
        let email_input = Self::build_form_input("Email", false, ctx);
        let password_input = Self::build_form_input("Password", true, ctx);

        ctx.subscribe_to_view(&email_input, |me, _, event, ctx| {
            use crate::editor::Event::{Enter, Navigate};
            match event {
                Enter | Navigate(NavigationKey::Tab | NavigationKey::ShiftTab) => {
                    ctx.focus(&me.password_input)
                }
                _ => {}
            }
        });
        ctx.subscribe_to_view(&password_input, |me, _, event, ctx| {
            use crate::editor::Event::{Enter, Navigate};
            match event {
                Enter => me.submit_password_form(ctx),
                Navigate(NavigationKey::Tab | NavigationKey::ShiftTab) => {
                    ctx.focus(&me.email_input)
                }
                _ => {}
            }
        });

        ctx.subscribe_to_model(&AuthManager::handle(ctx), |me, _, event, ctx| {
            me.handle_auth_manager_event(event, ctx);
        });

        let allow_loginless = !FeatureFlag::ForceLogin.is_enabled();

        let network_status = NetworkStatus::handle(ctx);
        ctx.subscribe_to_model(&network_status, |_, _, _, ctx| {
            ctx.notify();
        });

        AuthViewBody {
            variant,
            mouse_state_handles: Default::default(),
            privacy_settings_handles: Default::default(),
            active_overlay: None,
            auth_step: AuthStep::SelectAuthPathway,
            loginless_step: LoginlessStep::Start,
            allow_loginless,
            email_input,
            password_input,
            password_form_mode: PasswordFormMode::SignUp,
            password_form_status: PasswordFormStatus::Idle,
        }
    }

    fn build_form_input(
        placeholder: &'static str,
        is_password: bool,
        ctx: &mut ViewContext<Self>,
    ) -> ViewHandle<EditorView> {
        ctx.add_typed_action_view(|ctx| {
            let appearance = Appearance::as_ref(ctx);
            let mut editor = EditorView::single_line(
                SingleLineEditorOptions {
                    text: TextOptions {
                        font_size_override: Some(COMMON_BODY_UI_FONT_SIZE),
                        font_family_override: Some(appearance.ui_font_family()),
                        text_colors_override: Some(TextColors {
                            default_color: *AUTH_TOKEN_INPUT_TEXT_COLOR,
                            disabled_color: *AUTH_TOKEN_INPUT_TEXT_DISABLED,
                            hint_color: *AUTH_TOKEN_INPUT_TEXT_HINT,
                        }),
                        ..Default::default()
                    },
                    soft_wrap: false,
                    is_password,
                    // Tab moves between the two fields instead of being typed into them.
                    propagate_and_no_op_vertical_navigation_keys:
                        PropagateAndNoOpNavigationKeys::Always,
                    ..Default::default()
                },
                ctx,
            );
            editor.set_placeholder_text(i18n::tr(placeholder), ctx);
            editor
        })
    }

    /// Shows the email and password form in the given mode and focuses it.
    pub fn show_password_form(&mut self, mode: PasswordFormMode, ctx: &mut ViewContext<Self>) {
        self.password_form_mode = mode;
        self.password_form_status = PasswordFormStatus::Idle;
        self.auth_step = AuthStep::EmailPassword;
        self.set_password_form_editable(true, ctx);
        ctx.focus(&self.email_input);
        ctx.notify();
    }

    fn set_password_form_editable(&mut self, is_editable: bool, ctx: &mut ViewContext<Self>) {
        let interaction_state = match is_editable {
            false => InteractionState::Disabled,
            true => InteractionState::Editable,
        };
        for input in [&self.email_input, &self.password_input] {
            input.update(ctx, |editor, ctx| {
                editor.set_interaction_state(interaction_state, ctx)
            });
        }
    }

    fn submit_password_form(&mut self, ctx: &mut ViewContext<Self>) {
        if matches!(self.password_form_status, PasswordFormStatus::Submitting) {
            return;
        }

        let email = self.email_input.as_ref(ctx).buffer_text(ctx);
        let email = email.trim();
        let password = self.password_input.as_ref(ctx).buffer_text(ctx);
        if email.is_empty() || password.is_empty() {
            self.password_form_status = PasswordFormStatus::Failed(
                i18n::tr("Enter your email address and password.").to_owned(),
            );
            ctx.notify();
            return;
        }

        self.password_form_status = PasswordFormStatus::Submitting;
        self.set_password_form_editable(false, ctx);
        let (email, mode) = (email.to_owned(), self.password_form_mode);
        AuthManager::handle(ctx).update(ctx, |auth_manager, ctx| match mode {
            PasswordFormMode::SignIn => auth_manager.sign_in_with_password(email, password, ctx),
            PasswordFormMode::SignUp => auth_manager.sign_up_with_password(email, password, ctx),
        });
        ctx.notify();
    }

    fn handle_auth_manager_event(&mut self, event: &AuthManagerEvent, ctx: &mut ViewContext<Self>) {
        match event {
            AuthManagerEvent::PasswordAuthFailed { message } => {
                self.password_form_status = PasswordFormStatus::Failed(message.clone());
                self.set_password_form_editable(true, ctx);
                ctx.focus(&self.password_input);
            }
            AuthManagerEvent::SignUpConfirmationRequired { email } => {
                // Once the address is confirmed, the user signs in with the same form.
                self.password_form_mode = PasswordFormMode::SignIn;
                self.password_form_status = PasswordFormStatus::ConfirmationSent(email.clone());
                self.set_password_form_editable(true, ctx);
                self.password_input
                    .update(ctx, |editor, ctx| editor.clear_buffer(ctx));
            }
            AuthManagerEvent::AuthComplete => {
                self.clear_password_form(ctx);
            }
            AuthManagerEvent::AuthFailed(_)
            | AuthManagerEvent::CreateAnonymousUserFailed
            | AuthManagerEvent::SkippedLogin
            | AuthManagerEvent::NeedsReauth
            | AuthManagerEvent::AttemptedLoginGatedFeature { .. }
            | AuthManagerEvent::LoginOverrideDetected(_)
            | AuthManagerEvent::MintCustomTokenFailed(_)
            | AuthManagerEvent::ReceivedDeviceAuthorizationCode { .. } => return,
        }
        ctx.notify();
    }

    fn clear_password_form(&mut self, ctx: &mut ViewContext<Self>) {
        self.password_form_status = PasswordFormStatus::Idle;
        self.set_password_form_editable(true, ctx);
        for input in [&self.email_input, &self.password_input] {
            input.update(ctx, |editor, ctx| editor.clear_buffer(ctx));
        }
    }

    pub fn reset_login_screen(&mut self, ctx: &mut ViewContext<Self>) {
        self.clear_password_form(ctx);
        self.auth_step = AuthStep::SelectAuthPathway;
        self.loginless_step = LoginlessStep::Start;
    }

    pub fn set_variant(&mut self, variant: AuthViewVariant) {
        self.variant = variant;
    }

    fn privacy_settings_actions(&self) -> PrivacySettingsActions<AuthViewBodyAction> {
        PrivacySettingsActions {
            toggle_telemetry: AuthViewBodyAction::ToggleTelemetry,
            toggle_crash_reporting: AuthViewBodyAction::ToggleCrashReporting,
            toggle_cloud_conversation_storage: AuthViewBodyAction::ToggleCloudConversationStorage,
            hide_overlay: AuthViewBodyAction::HideOverlay,
        }
    }

    fn render_privacy_information(
        &self,
        appearance: &Appearance,
        ui_builder: &UiBuilder,
    ) -> Vec<Box<dyn Element>> {
        let disclaimer_color = appearance
            .theme()
            .sub_text_color(appearance.theme().background())
            .into();

        let disclaimer_styles = UiComponentStyles {
            font_color: Some(disclaimer_color),
            ..Default::default()
        };

        let link_styles = UiComponentStyles {
            font_color: Some(disclaimer_color),
            border_color: Some(Fill::Solid(disclaimer_color)),
            ..Default::default()
        };

        let disclaimer_line_1 = Container::new(
            Flex::row()
                .with_child(
                    ui_builder
                        .span("By continuing, you agree to Warp's ")
                        .with_style(disclaimer_styles)
                        .build()
                        .finish(),
                )
                .with_child(
                    ui_builder
                        .link(
                            "Terms of Service".into(),
                            Some(TOS_URL.into()),
                            None,
                            self.mouse_state_handles.tos_mouse_state_handle.clone(),
                        )
                        .soft_wrap(false)
                        .with_style(link_styles)
                        .build()
                        .finish(),
                )
                .finish(),
        )
        .with_margin_top(AUTH_MODAL_GAP)
        .with_margin_bottom(8.)
        .finish();

        let disclaimer_line_2 = if FeatureFlag::GlobalAIAnalyticsBanner.is_enabled() {
            Align::new(
                ui_builder
                    .link(
                        "Privacy Settings".into(),
                        None,
                        Some(Box::new(|ctx| {
                            ctx.dispatch_typed_action(AuthViewBodyAction::ShowOverlay(
                                AuthViewOverlay::PrivacySettings,
                            ));
                        })),
                        self.mouse_state_handles
                            .privacy_settings_mouse_state_handle
                            .clone(),
                    )
                    .soft_wrap(false)
                    .build()
                    .finish(),
            )
            .left()
            .finish()
        } else {
            Flex::column()
                .with_child(
                    ui_builder
                        .paragraph("If you'd like to opt out of analytics and AI features,")
                        .with_style(disclaimer_styles)
                        .build()
                        .finish(),
                )
                .with_child(
                    Flex::row()
                        .with_child(
                            ui_builder
                                .paragraph("you can adjust your ")
                                .with_style(disclaimer_styles)
                                .build()
                                .finish(),
                        )
                        .with_child(
                            ui_builder
                                .link(
                                    "Privacy Settings".into(),
                                    None,
                                    Some(Box::new(|ctx| {
                                        ctx.dispatch_typed_action(AuthViewBodyAction::ShowOverlay(
                                            AuthViewOverlay::PrivacySettings,
                                        ));
                                    })),
                                    self.mouse_state_handles
                                        .privacy_settings_mouse_state_handle
                                        .clone(),
                                )
                                .soft_wrap(false)
                                .with_style(link_styles)
                                .build()
                                .finish(),
                        )
                        .finish(),
                )
                .finish()
        };

        vec![disclaimer_line_1, disclaimer_line_2]
    }

    fn render_sign_up_button(
        &self,
        is_anonymous: bool,
        appearance: &Appearance,
        ui_builder: &UiBuilder,
    ) -> Box<dyn Element> {
        let (button_color, button_variant) = action_button_color_and_variant(appearance);
        let button_styles = UiComponentStyles {
            font_size: Some(14.),
            font_family_id: Some(appearance.ui_font_family()),
            font_weight: Some(Weight::Bold),
            background: Some(Fill::Solid(button_color)),
            border_width: Some(2.),
            border_color: Some(Fill::Solid(ColorU::transparent_black())),
            border_radius: Some(CornerRadius::with_all(Radius::Pixels(4.))),
            padding: Some(Coords {
                top: 0.,
                bottom: 0.,
                left: 12., // Unequal padding for optical centering
                right: 8.,
            }),
            height: Some(40.),
            ..Default::default()
        };

        let hover_button_style = UiComponentStyles {
            border_color: Some(Fill::Solid(lighten(button_color))),
            ..button_styles
        };

        let click_button_style = UiComponentStyles {
            background: Some(Fill::Solid(darken(button_color))),
            ..hover_button_style
        };

        let on_click_action = if is_anonymous
            && matches!(
                self.variant,
                AuthViewVariant::RequireLoginCloseable
                    | AuthViewVariant::HitDriveObjectLimitCloseable
                    | AuthViewVariant::ShareRequirementCloseable
            ) {
            AuthViewBodyAction::SignupAnonymousUser
        } else {
            AuthViewBodyAction::Signup
        };

        ui_builder
            .button_with_custom_styles(
                button_variant,
                self.mouse_state_handles.sign_up_mouse_state_handle.clone(),
                button_styles,
                Some(hover_button_style),
                Some(click_button_style),
                None,
            )
            .with_centered_text_label(i18n::tr("Sign up").to_owned())
            .build()
            .on_click(move |ctx, _, _| {
                ctx.dispatch_typed_action(on_click_action);
            })
            .finish()
    }

    fn render_sign_in_row(&self, ui_builder: &UiBuilder) -> Box<dyn Element> {
        Flex::row()
            .with_child(
                ui_builder
                    .span(i18n::tr("Already have an account? ").to_owned())
                    .build()
                    .finish(),
            )
            .with_child(
                ui_builder
                    .link(
                        i18n::tr("Sign in").to_owned(),
                        None,
                        Some(Box::new(|ctx| {
                            ctx.dispatch_typed_action(AuthViewBodyAction::Login);
                        })),
                        self.mouse_state_handles
                            .login_link_mouse_state_handle
                            .clone(),
                    )
                    .soft_wrap(false)
                    .build()
                    .finish(),
            )
            .finish()
    }

    fn render_sign_up_later_row(&self, ui_builder: &UiBuilder) -> Box<dyn Element> {
        Container::new(
            Flex::row()
                .with_child(
                    ui_builder
                        .span(i18n::tr("Don't want to sign in right now? ").to_owned())
                        .build()
                        .finish(),
                )
                .with_child(
                    ui_builder
                        .link(
                            i18n::tr("Skip for now").to_owned(),
                            None,
                            Some(Box::new(|ctx| {
                                ctx.dispatch_typed_action(AuthViewBodyAction::InitiateLoginLater);
                            })),
                            self.mouse_state_handles
                                .enter_login_later_mouse_state_handle
                                .clone(),
                        )
                        .soft_wrap(false)
                        .build()
                        .finish(),
                )
                .finish(),
        )
        .with_margin_top(8.)
        .finish()
    }

    fn render_sign_in_later_confirm_row(&self, ui_builder: &UiBuilder) -> Box<dyn Element> {
        Container::new(
            Flex::column()
                .with_child(
                    ui_builder
                        .paragraph("Are you sure you want to skip login?")
                        .build()
                        .finish(),
                )
                .with_child(
                    ui_builder
                        .paragraph("You can sign up later, but some features, such as AI,")
                        .build()
                        .finish(),
                )
                .with_child(
                    Flex::row()
                        .with_child(
                            ui_builder
                                .span("are only available to logged-in users. ")
                                .build()
                                .finish(),
                        )
                        .with_child(
                            ui_builder
                                .link(
                                    "Yes, skip login".into(),
                                    None,
                                    Some(Box::new(|ctx| {
                                        ctx.dispatch_typed_action(AuthViewBodyAction::LoginLater);
                                    })),
                                    self.mouse_state_handles
                                        .confirm_login_later_mouse_state_handle
                                        .clone(),
                                )
                                .soft_wrap(false)
                                .build()
                                .finish(),
                        )
                        .finish(),
                )
                .finish(),
        )
        .with_margin_top(8.)
        .finish()
    }

    fn render_force_login_disclaimer(
        &self,
        appearance: &Appearance,
        ui_builder: &UiBuilder,
    ) -> Box<dyn Element> {
        let disclaimer_color = appearance
            .theme()
            .sub_text_color(appearance.theme().background())
            .into();

        let disclaimer_styles = UiComponentStyles {
            font_color: Some(disclaimer_color),
            ..Default::default()
        };

        let text = match self.variant {
            AuthViewVariant::RequireLoginCloseable  => {
                "In order to use Warp’s AI features or collaborate with others, please create an account."
            }
            AuthViewVariant::HitDriveObjectLimitCloseable => {
                "In order to create more objects in Warp Drive, please create an account."
            }
            AuthViewVariant::ShareRequirementCloseable => {
                "In order to share, please create an account."
            }
            _ => "",
        };

        Container::new(
            ui_builder
                .paragraph(text)
                .with_style(disclaimer_styles)
                .build()
                .finish(),
        )
        .with_margin_bottom(AUTH_MODAL_GAP)
        .finish()
    }

    fn render_header(&self, appearance: &Appearance, ui_builder: &UiBuilder) -> Box<dyn Element> {
        let header_styles = UiComponentStyles {
            font_family_id: Some(appearance.header_font_family()),
            font_color: Some(appearance.theme().active_ui_text_color().into()),
            font_size: Some(20.),
            font_weight: Some(Weight::Semibold),
            ..Default::default()
        };

        let text = match self.variant {
            AuthViewVariant::Initial => "Welcome to Warp!",
            AuthViewVariant::RequireLoginCloseable
            | AuthViewVariant::HitDriveObjectLimitCloseable
            | AuthViewVariant::ShareRequirementCloseable => "Sign up for Warp",
        };

        ui_builder
            .span(i18n::tr(text).to_owned())
            .with_style(header_styles)
            .build()
            .finish()
    }

    fn render_logo_row(&self, appearance: &Appearance, ui_builder: &UiBuilder) -> Box<dyn Element> {
        let logo = render_square_logo(appearance);
        let mut row = Flex::row()
            .with_main_axis_size(MainAxisSize::Max)
            .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
            .with_child(logo);

        if matches!(
            self.variant,
            AuthViewVariant::RequireLoginCloseable
                | AuthViewVariant::HitDriveObjectLimitCloseable
                | AuthViewVariant::ShareRequirementCloseable
        ) {
            let close_button = ui_builder
                .close_button(
                    24.,
                    self.mouse_state_handles
                        .close_button_mouse_state_handle
                        .clone(),
                )
                .build()
                .on_click(|ctx, _, _| ctx.dispatch_typed_action(AuthViewBodyAction::Close))
                .finish();
            row = row.with_child(close_button)
        };

        row.finish()
    }

    fn render_select_auth_pathway_content(
        &self,
        is_anonymous: bool,
        appearance: &Appearance,
        ui_builder: &UiBuilder,
        app: &AppContext,
    ) -> Vec<Box<dyn Element>> {
        let logo = Container::new(self.render_logo_row(appearance, ui_builder))
            .with_margin_bottom(AUTH_MODAL_GAP)
            .finish();
        let header = Container::new(self.render_header(appearance, ui_builder))
            .with_margin_bottom(AUTH_MODAL_GAP)
            .finish();
        let sign_up_button = self.render_sign_up_button(is_anonymous, appearance, ui_builder);
        let sign_in_row = Container::new(self.render_sign_in_row(ui_builder))
            .with_margin_top(AUTH_MODAL_GAP)
            .finish();
        let force_login_disclaimer = self.render_force_login_disclaimer(appearance, ui_builder);

        match self.variant {
            AuthViewVariant::Initial => {
                if !NetworkStatus::as_ref(app).is_online() {
                    let offline_contents = render_offline_contents(
                        appearance,
                        ui_builder,
                        self.mouse_state_handles
                            .learn_more_mouse_state_handle
                            .clone(),
                        AuthViewBodyAction::ShowOverlay(AuthViewOverlay::OfflineInfo),
                    );
                    vec![logo, header, offline_contents]
                } else if self.active_overlay.is_none() {
                    let mut contents = if self.allow_loginless {
                        let sign_up_later_row = match self.loginless_step {
                            LoginlessStep::Start => self.render_sign_up_later_row(ui_builder),
                            LoginlessStep::Initiated => {
                                self.render_sign_in_later_confirm_row(ui_builder)
                            }
                        };
                        vec![logo, header, sign_up_button, sign_in_row, sign_up_later_row]
                    } else {
                        vec![logo, header, sign_up_button, sign_in_row]
                    };

                    contents.append(&mut self.render_privacy_information(appearance, ui_builder));
                    contents
                } else {
                    vec![]
                }
            }
            AuthViewVariant::RequireLoginCloseable
            | AuthViewVariant::HitDriveObjectLimitCloseable
            | AuthViewVariant::ShareRequirementCloseable => {
                vec![logo, header, force_login_disclaimer, sign_up_button]
            }
        }
    }

    fn render_form_input(
        &self,
        input: &ViewHandle<EditorView>,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        appearance
            .ui_builder()
            .text_input(input.clone())
            .with_style(UiComponentStyles {
                background: Some(*AUTH_TOKEN_INPUT_BACKGROUND),
                border_width: Some(0.),
                border_radius: Some(CornerRadius::with_all(AUTH_TOKEN_INPUT_BORDER_RADIUS)),
                padding: Some(Coords {
                    top: 12.,
                    bottom: 12.,
                    left: 16.,
                    right: 16.,
                }),
                margin: Some(Coords {
                    top: 0.,
                    bottom: 8.,
                    left: 0.,
                    right: 0.,
                }),
                ..Default::default()
            })
            .build()
            .finish()
    }

    fn render_password_form_content(
        &self,
        appearance: &Appearance,
        ui_builder: &UiBuilder,
    ) -> Vec<Box<dyn Element>> {
        let logo = Container::new(self.render_logo_row(appearance, ui_builder))
            .with_margin_bottom(AUTH_MODAL_GAP)
            .finish();

        let header_text = match self.password_form_mode {
            PasswordFormMode::SignIn => "Sign in to your account",
            PasswordFormMode::SignUp => "Create an account",
        };
        let header = Container::new(
            ui_builder
                .span(i18n::tr(header_text).to_owned())
                .with_style(UiComponentStyles {
                    font_family_id: Some(appearance.header_font_family()),
                    font_color: Some(appearance.theme().active_ui_text_color().into()),
                    font_size: Some(20.),
                    font_weight: Some(Weight::Semibold),
                    ..Default::default()
                })
                .build()
                .finish(),
        )
        .with_margin_bottom(AUTH_MODAL_GAP)
        .finish();

        let mut contents = vec![
            logo,
            header,
            self.render_form_input(&self.email_input, appearance),
            self.render_form_input(&self.password_input, appearance),
        ];

        let status = match &self.password_form_status {
            PasswordFormStatus::Idle | PasswordFormStatus::Submitting => None,
            PasswordFormStatus::Failed(message) => {
                Some((message.clone(), appearance.theme().ui_error_color()))
            }
            PasswordFormStatus::ConfirmationSent(email) => Some((
                i18n::tr!(
                    "We sent a confirmation link to {email}. Open it, then sign in here.",
                    email = email
                ),
                appearance.theme().active_ui_text_color().into(),
            )),
        };
        if let Some((message, color)) = status {
            contents.push(
                Container::new(
                    ui_builder
                        .paragraph(message)
                        .with_style(UiComponentStyles {
                            font_color: Some(color),
                            ..Default::default()
                        })
                        .build()
                        .finish(),
                )
                .with_margin_bottom(8.)
                .finish(),
            );
        }

        let is_submitting = matches!(self.password_form_status, PasswordFormStatus::Submitting);
        let submit_label = match (self.password_form_mode, is_submitting) {
            (PasswordFormMode::SignIn, false) => "Sign in",
            (PasswordFormMode::SignIn, true) => "Signing in…",
            (PasswordFormMode::SignUp, false) => "Sign up",
            (PasswordFormMode::SignUp, true) => "Creating account…",
        };
        let (button_color, button_variant) = action_button_color_and_variant(appearance);
        let button_styles = UiComponentStyles {
            font_size: Some(14.),
            font_family_id: Some(appearance.ui_font_family()),
            font_weight: Some(Weight::Bold),
            background: Some(Fill::Solid(button_color)),
            border_width: Some(2.),
            border_color: Some(Fill::Solid(ColorU::transparent_black())),
            border_radius: Some(CornerRadius::with_all(Radius::Pixels(4.))),
            height: Some(40.),
            ..Default::default()
        };
        let hover_button_style = UiComponentStyles {
            border_color: Some(Fill::Solid(lighten(button_color))),
            ..button_styles
        };
        let click_button_style = UiComponentStyles {
            background: Some(Fill::Solid(darken(button_color))),
            ..hover_button_style
        };
        contents.push(
            ui_builder
                .button_with_custom_styles(
                    button_variant,
                    self.mouse_state_handles
                        .submit_password_form_mouse_state_handle
                        .clone(),
                    button_styles,
                    Some(hover_button_style),
                    Some(click_button_style),
                    None,
                )
                .with_centered_text_label(i18n::tr(submit_label).to_owned())
                .build()
                .on_click(|ctx, _, _| {
                    ctx.dispatch_typed_action(AuthViewBodyAction::SubmitPasswordForm);
                })
                .finish(),
        );

        let (switch_prompt, switch_link) = match self.password_form_mode {
            PasswordFormMode::SignIn => ("Don't have an account? ", "Sign up"),
            PasswordFormMode::SignUp => ("Already have an account? ", "Sign in"),
        };
        contents.push(
            Container::new(
                Flex::row()
                    .with_child(
                        ui_builder
                            .span(i18n::tr(switch_prompt).to_owned())
                            .build()
                            .finish(),
                    )
                    .with_child(
                        ui_builder
                            .link(
                                i18n::tr(switch_link).to_owned(),
                                None,
                                Some(Box::new(|ctx| {
                                    ctx.dispatch_typed_action(
                                        AuthViewBodyAction::SwitchPasswordFormMode,
                                    );
                                })),
                                self.mouse_state_handles
                                    .switch_password_form_mode_mouse_state_handle
                                    .clone(),
                            )
                            .soft_wrap(false)
                            .build()
                            .finish(),
                    )
                    .finish(),
            )
            .with_margin_top(AUTH_MODAL_GAP)
            .finish(),
        );

        // The full-screen variant has no close button, so keep the way to continue
        // without an account reachable from the form.
        if matches!(self.variant, AuthViewVariant::Initial) && self.allow_loginless {
            contents.push(match self.loginless_step {
                LoginlessStep::Start => self.render_sign_up_later_row(ui_builder),
                LoginlessStep::Initiated => self.render_sign_in_later_confirm_row(ui_builder),
            });
        }

        contents
    }
}

pub enum AuthViewBodyEvent {
    SignUpButtonClicked,
    LoginLaterClicked,
    Close,
}

impl Entity for AuthViewBody {
    type Event = AuthViewBodyEvent;
}

impl TypedActionView for AuthViewBody {
    type Action = AuthViewBodyAction;

    fn handle_action(&mut self, action: &AuthViewBodyAction, ctx: &mut ViewContext<Self>) {
        match action {
            AuthViewBodyAction::Login => {
                send_telemetry_from_ctx!(
                    TelemetryEvent::LoginButtonClicked {
                        source: LoginEventSource::AuthModal,
                    },
                    ctx
                );
                self.show_password_form(PasswordFormMode::SignIn, ctx);
            }
            AuthViewBodyAction::InitiateLoginLater => {
                send_telemetry_from_ctx!(
                    TelemetryEvent::LoginLaterButtonClicked {
                        source: LoginEventSource::AuthModal,
                    },
                    ctx
                );
                self.loginless_step = LoginlessStep::Initiated;
            }
            AuthViewBodyAction::LoginLater => {
                // Send synchronously since this is an important event in the sign up funnel and we
                // don't want to lose events if the user quits before the event queue is flushed.
                send_telemetry_sync_from_ctx!(
                    TelemetryEvent::LoginLaterConfirmationButtonClicked {
                        source: LoginEventSource::AuthModal,
                    },
                    ctx
                );
                ctx.emit(AuthViewBodyEvent::LoginLaterClicked);
            }
            AuthViewBodyAction::Signup | AuthViewBodyAction::SignupAnonymousUser => {
                // Send synchronously since this is an important event in the sign up funnel and we
                // don't want to lose events if the user quits before the event queue is flushed.
                send_telemetry_sync_from_ctx!(TelemetryEvent::SignUpButtonClicked, ctx);
                self.show_password_form(PasswordFormMode::SignUp, ctx);
                ctx.emit(AuthViewBodyEvent::SignUpButtonClicked);
            }
            AuthViewBodyAction::SubmitPasswordForm => {
                self.submit_password_form(ctx);
            }
            AuthViewBodyAction::SwitchPasswordFormMode => {
                let mode = match self.password_form_mode {
                    PasswordFormMode::SignIn => PasswordFormMode::SignUp,
                    PasswordFormMode::SignUp => PasswordFormMode::SignIn,
                };
                self.show_password_form(mode, ctx);
            }
            AuthViewBodyAction::ShowOverlay(overlay) => {
                if let AuthViewOverlay::PrivacySettings = overlay {
                    send_telemetry_sync_from_ctx!(
                        TelemetryEvent::OpenAuthPrivacySettings {
                            source: LoginEventSource::AuthModal,
                        },
                        ctx
                    );
                }
                self.active_overlay = Some(*overlay);
                ctx.notify();
            }
            AuthViewBodyAction::HideOverlay => {
                self.active_overlay = None;
                ctx.notify();
            }
            AuthViewBodyAction::ToggleTelemetry => {
                let privacy_settings_handle = PrivacySettings::handle(ctx);
                ctx.update_model(&privacy_settings_handle, |privacy_settings, ctx| {
                    privacy_settings
                        .set_is_telemetry_enabled(!privacy_settings.is_telemetry_enabled, ctx);
                });
                ctx.notify();
            }
            AuthViewBodyAction::ToggleCrashReporting => {
                let privacy_settings_handle = PrivacySettings::handle(ctx);
                ctx.update_model(&privacy_settings_handle, |privacy_settings, ctx| {
                    privacy_settings.set_is_crash_reporting_enabled(
                        !privacy_settings.is_crash_reporting_enabled,
                        ctx,
                    );
                });
                ctx.notify();
            }
            AuthViewBodyAction::ToggleCloudConversationStorage => {
                let privacy_settings_handle = PrivacySettings::handle(ctx);
                ctx.update_model(&privacy_settings_handle, |privacy_settings, ctx| {
                    privacy_settings.set_is_cloud_conversation_storage_enabled(
                        !privacy_settings.is_cloud_conversation_storage_enabled,
                        ctx,
                    );
                });
                ctx.notify();
            }
            AuthViewBodyAction::Close => {
                ctx.emit(AuthViewBodyEvent::Close);
            }
        }
    }
}

impl View for AuthViewBody {
    fn ui_name() -> &'static str {
        "AuthViewBody"
    }

    fn accessibility_contents(&self, _: &AppContext) -> Option<AccessibilityContent> {
        Some(AccessibilityContent::new(
            "Welcome to Warp!",
            "Press enter to open your browser to Sign Up or Sign In.",
            WarpA11yRole::HelpRole,
        ))
    }

    fn on_focus(&mut self, focus_ctx: &FocusContext, ctx: &mut ViewContext<Self>) {
        if focus_ctx.is_self_focused() {
            if matches!(self.auth_step, AuthStep::EmailPassword) {
                ctx.focus(&self.email_input);
            }
            ctx.notify();
        }
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        let appearance = Appearance::as_ref(app);
        let ui_builder = UiBuilder::new(
            appearance.theme().clone(),
            appearance.ui_font_family(),
            COMMON_BODY_UI_FONT_SIZE,
            DEFAULT_COMMAND_PALETTE_FONT_SIZE,
            appearance.line_height_ratio(),
        );

        let is_anonymous = AuthStateProvider::as_ref(app)
            .get()
            .is_user_anonymous()
            .unwrap_or_default();

        let mut content = Flex::column().with_cross_axis_alignment(CrossAxisAlignment::Stretch);
        content = content.with_children(match self.auth_step {
            AuthStep::SelectAuthPathway => {
                self.render_select_auth_pathway_content(is_anonymous, appearance, &ui_builder, app)
            }
            AuthStep::EmailPassword => self.render_password_form_content(appearance, &ui_builder),
        });

        let content = content.finish();

        let mut stack = Stack::new();
        stack.add_child(
            Container::new(content)
                .with_background(appearance.theme().surface_1())
                .with_border(Border::all(1.).with_border_fill(appearance.theme().outline()))
                .with_corner_radius(CornerRadius::with_all(MODAL_CORNER_RADIUS))
                .with_uniform_padding(32.)
                .finish(),
        );

        if let Some(overlay) = &self.active_overlay {
            match overlay {
                AuthViewOverlay::PrivacySettings => {
                    // The `is_any_ai_enabled` helper also accounts for login /
                    // remote-session gating, so the cloud-conversation toggle
                    // hides whenever AI isn't effectively available.
                    let is_ai_enabled = AISettings::as_ref(app).is_any_ai_enabled(app);
                    stack.add_child(
                        Dismiss::new(render_overlay(
                            render_privacy_settings_overlay_body(
                                appearance,
                                app,
                                &self.privacy_settings_handles,
                                &self.privacy_settings_actions(),
                                is_ai_enabled,
                            ),
                            appearance,
                        ))
                        .on_dismiss(|ctx, _app| {
                            ctx.dispatch_typed_action(AuthViewBodyAction::HideOverlay)
                        })
                        .finish(),
                    );
                }
                AuthViewOverlay::OfflineInfo => {
                    stack.add_child(
                        Dismiss::new(render_overlay(
                            render_offline_info_overlay_body(
                                appearance,
                                self.privacy_settings_handles.close_button_mouse.clone(),
                                AuthViewBodyAction::HideOverlay,
                            ),
                            appearance,
                        ))
                        .on_dismiss(|ctx, _app| {
                            ctx.dispatch_typed_action(AuthViewBodyAction::HideOverlay)
                        })
                        .finish(),
                    );
                }
            }
        }

        stack.finish()
    }
}
