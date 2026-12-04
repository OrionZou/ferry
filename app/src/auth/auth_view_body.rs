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
use warpui::ui_components::button::ButtonVariant;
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
use crate::server::server_api::auth::OAuthProvider;
use crate::server::telemetry::{LoginEventSource, TelemetryEvent};
use crate::settings::PrivacySettings;
use crate::themes::theme::Fill as ThemeFill;
use crate::util::color::{darken, lighten};
use crate::{send_telemetry_from_ctx, send_telemetry_sync_from_ctx};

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
    sign_up_mouse_state_handle: MouseStateHandle,
    submit_password_form_mouse_state_handle: MouseStateHandle,
    switch_password_form_mode_mouse_state_handle: MouseStateHandle,
    forgot_password_mouse_state_handle: MouseStateHandle,
    resend_code_mouse_state_handle: MouseStateHandle,
    enter_reset_code_mouse_state_handle: MouseStateHandle,
    back_to_sign_in_mouse_state_handle: MouseStateHandle,
    google_sign_in_mouse_state_handle: MouseStateHandle,
    github_sign_in_mouse_state_handle: MouseStateHandle,
    cancel_browser_sign_in_mouse_state_handle: MouseStateHandle,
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
    /// Takes the one-time code that was emailed to the user.
    code_input: ViewHandle<EditorView>,
    password_form_mode: PasswordFormMode,
    password_form_status: PasswordFormStatus,
    /// The email address that the steps which ask for an emailed code are about.
    code_email: String,
    /// The provider the user is signing in with in the browser, while the app waits for the
    /// browser to come back.
    browser_sign_in: Option<OAuthProvider>,
}

/// What the account form is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordFormMode {
    /// Signs in to an existing account with an email address and password.
    SignIn,
    /// Creates an account with an email address and password.
    SignUp,
    /// Finishes creating an account with the code that was emailed to its address.
    ConfirmSignUp,
    /// Asks for the email address to send a password reset code to.
    ForgotPassword,
    /// Sets a new password with the reset code that was emailed.
    ResetPassword,
}

/// The inputs of the account form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FormField {
    Email,
    Password,
    Code,
}

impl PasswordFormMode {
    /// The inputs the form shows in this mode, from top to bottom.
    fn fields(self) -> &'static [FormField] {
        match self {
            Self::SignIn | Self::SignUp => &[FormField::Email, FormField::Password],
            Self::ConfirmSignUp => &[FormField::Code],
            Self::ForgotPassword => &[FormField::Email],
            Self::ResetPassword => &[FormField::Code, FormField::Password],
        }
    }
}

/// What the account form is currently telling the user.
enum PasswordFormStatus {
    Idle,
    /// A request is in flight; the form can't be submitted again until it finishes.
    Submitting,
    /// The last attempt failed. Holds the message to show.
    Failed(String),
    /// Something the user should know that is not a failure, such as that a new code was
    /// sent.
    Notice(String),
}

/// Undoes what a CJK input method (or a paste) can slip into text that must be ASCII, such
/// as an email address: full-width forms (`ｕｓｅｒ＠ｅｘａｍｐｌｅ．ｃｏｍ`) become ASCII, the
/// ideographic full stop `。` becomes `.`, and whitespace and invisible format characters
/// (zero-width spaces, BOMs) are dropped.
fn normalize_typed_ascii(input: &str) -> String {
    input
        .chars()
        .filter_map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0),
            '\u{3002}' | '\u{FF61}' => Some('.'),
            '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}' => None,
            c if c.is_whitespace() => None,
            c => Some(c),
        })
        .collect()
}

/// Normalizes a typed email address (see [`normalize_typed_ascii`]). Returns `Err` with the
/// offending characters if it still contains anything other than ASCII, which the account
/// backend rejects as an invalid address.
fn normalize_email(input: &str) -> Result<String, Vec<char>> {
    let email = normalize_typed_ascii(input);
    let non_ascii: Vec<char> = email.chars().filter(|c| !c.is_ascii()).collect();
    if non_ascii.is_empty() {
        Ok(email)
    } else {
        Err(non_ascii)
    }
}

/// The shortest and longest one-time code the account backend may be set up to send.
const EMAIL_CODE_LENGTHS: std::ops::RangeInclusive<usize> = 6..=10;

/// Turns what the user typed or pasted into the code field into the code itself, or
/// `None` if it can't be one. Spaces are dropped, since codes are often shown in groups.
fn normalize_email_code(input: &str) -> Option<String> {
    let code = normalize_typed_ascii(input);
    (EMAIL_CODE_LENGTHS.contains(&code.len()) && code.chars().all(|c| c.is_ascii_digit()))
        .then_some(code)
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
    ForgotPassword,
    /// Goes on to the step that takes a reset code, for a code the user already has.
    EnterResetCode,
    ResendCode,
    BackToSignIn,
    /// Signs in with Google or GitHub in the browser.
    SignInWithBrowser(OAuthProvider),
    CancelBrowserSignIn,
    ShowOverlay(AuthViewOverlay),
    HideOverlay,
    ToggleTelemetry,
    ToggleCrashReporting,
    Close,
}

impl AuthViewBody {
    pub fn new(variant: AuthViewVariant, ctx: &mut ViewContext<Self>) -> Self {
        let email_input = Self::build_form_input("Email", FormField::Email, ctx);
        let password_input = Self::build_form_input("Password", FormField::Password, ctx);
        let code_input = Self::build_form_input("Code from the email", FormField::Code, ctx);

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
            code_input,
            password_form_mode: PasswordFormMode::SignUp,
            password_form_status: PasswordFormStatus::Idle,
            code_email: String::new(),
            browser_sign_in: None,
        }
    }

    fn build_form_input(
        placeholder: &'static str,
        field: FormField,
        ctx: &mut ViewContext<Self>,
    ) -> ViewHandle<EditorView> {
        let input = ctx.add_typed_action_view(|ctx| {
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
                    // What is typed into the password field is never shown.
                    is_password: field == FormField::Password,
                    // Tab moves between the fields instead of being typed into them.
                    propagate_and_no_op_vertical_navigation_keys:
                        PropagateAndNoOpNavigationKeys::Always,
                    ..Default::default()
                },
                ctx,
            );
            editor.set_placeholder_text(i18n::tr(placeholder), ctx);
            editor
        });
        ctx.subscribe_to_view(&input, move |me, _, event, ctx| {
            use crate::editor::Event::{Enter, Navigate};
            match event {
                Enter => me.advance_from_field(field, ctx),
                Navigate(NavigationKey::Tab) => me.focus_neighbor_field(field, 1, ctx),
                Navigate(NavigationKey::ShiftTab) => me.focus_neighbor_field(field, -1, ctx),
                _ => {}
            }
        });
        input
    }

    fn input(&self, field: FormField) -> &ViewHandle<EditorView> {
        match field {
            FormField::Email => &self.email_input,
            FormField::Password => &self.password_input,
            FormField::Code => &self.code_input,
        }
    }

    fn all_inputs(&self) -> [&ViewHandle<EditorView>; 3] {
        [&self.email_input, &self.password_input, &self.code_input]
    }

    /// Enter moves on to the next field, and submits the form from the last one.
    fn advance_from_field(&mut self, field: FormField, ctx: &mut ViewContext<Self>) {
        let fields = self.password_form_mode.fields();
        if fields.last() == Some(&field) {
            self.submit_password_form(ctx);
        } else {
            self.focus_neighbor_field(field, 1, ctx);
        }
    }

    /// Focuses the field `offset` places after `field`, wrapping around.
    fn focus_neighbor_field(
        &mut self,
        field: FormField,
        offset: isize,
        ctx: &mut ViewContext<Self>,
    ) {
        let fields = self.password_form_mode.fields();
        let Some(position) = fields.iter().position(|candidate| *candidate == field) else {
            return;
        };
        let count = fields.len() as isize;
        let neighbor = fields[(position as isize + offset).rem_euclid(count) as usize];
        ctx.focus(self.input(neighbor));
    }

    fn focus_first_field(&mut self, ctx: &mut ViewContext<Self>) {
        if let Some(field) = self.password_form_mode.fields().first() {
            ctx.focus(self.input(*field));
        }
    }

    /// Shows the account form in the given mode and focuses it.
    pub fn show_password_form(&mut self, mode: PasswordFormMode, ctx: &mut ViewContext<Self>) {
        if self.password_form_mode == PasswordFormMode::ResetPassword
            && mode != PasswordFormMode::ResetPassword
        {
            // Leaving the reset form abandons a reset whose code was already accepted.
            AuthManager::handle(ctx).update(ctx, |auth_manager, ctx| {
                auth_manager.cancel_password_reset(ctx);
            });
        }
        self.password_form_mode = mode;
        self.password_form_status = PasswordFormStatus::Idle;
        self.auth_step = AuthStep::EmailPassword;
        self.set_password_form_editable(true, ctx);

        // The email address is kept when moving between the steps; secrets are not.
        for input in [&self.password_input, &self.code_input] {
            input.update(ctx, |editor, ctx| {
                editor.clear_buffer_and_reset_undo_stack(ctx)
            });
        }
        let password_placeholder = match mode {
            PasswordFormMode::ResetPassword => "New password",
            PasswordFormMode::SignIn
            | PasswordFormMode::SignUp
            | PasswordFormMode::ConfirmSignUp
            | PasswordFormMode::ForgotPassword => "Password",
        };
        self.password_input.update(ctx, |editor, ctx| {
            editor.set_placeholder_text(i18n::tr(password_placeholder), ctx)
        });

        self.focus_first_field(ctx);
        ctx.notify();
    }

    fn set_password_form_editable(&mut self, is_editable: bool, ctx: &mut ViewContext<Self>) {
        let interaction_state = match is_editable {
            false => InteractionState::Disabled,
            true => InteractionState::Editable,
        };
        for input in self.all_inputs() {
            input.update(ctx, |editor, ctx| {
                editor.set_interaction_state(interaction_state, ctx)
            });
        }
    }

    fn fail_password_form(&mut self, message: &'static str, ctx: &mut ViewContext<Self>) {
        self.password_form_status = PasswordFormStatus::Failed(i18n::tr(message).to_owned());
        ctx.notify();
    }

    fn submit_password_form(&mut self, ctx: &mut ViewContext<Self>) {
        if matches!(self.password_form_status, PasswordFormStatus::Submitting) {
            return;
        }

        let email = match normalize_email(&self.email_input.as_ref(ctx).buffer_text(ctx)) {
            Ok(email) => email,
            Err(non_ascii) => {
                // Log the code points only, not the address.
                let code_points = non_ascii
                    .iter()
                    .map(|c| format!("U+{:04X}", *c as u32))
                    .collect::<Vec<_>>()
                    .join(" ");
                log::warn!("Email address contains non-ASCII characters: {code_points}");
                self.fail_password_form(
                    "The email address contains non-English characters. Switch to an English input method and type it again.",
                    ctx,
                );
                return;
            }
        };
        let password = self.password_input.as_ref(ctx).buffer_text(ctx);
        let code = normalize_email_code(&self.code_input.as_ref(ctx).buffer_text(ctx));
        let code_email = self.code_email.clone();
        let mode = self.password_form_mode;

        // Checks that need no round trip.
        match mode {
            PasswordFormMode::SignIn | PasswordFormMode::SignUp => {
                if email.is_empty() || password.is_empty() {
                    self.fail_password_form("Enter your email address and password.", ctx);
                    return;
                }
            }
            PasswordFormMode::ForgotPassword => {
                if email.is_empty() {
                    self.fail_password_form("Enter your email address.", ctx);
                    return;
                }
            }
            PasswordFormMode::ConfirmSignUp => {
                if code.is_none() {
                    self.fail_password_form("Enter the code from the email.", ctx);
                    return;
                }
            }
            PasswordFormMode::ResetPassword => {
                if code.is_none() {
                    self.fail_password_form("Enter the code from the email.", ctx);
                    return;
                }
                if password.is_empty() {
                    self.fail_password_form("Enter a new password.", ctx);
                    return;
                }
            }
        }
        let code = code.unwrap_or_default();

        self.password_form_status = PasswordFormStatus::Submitting;
        self.set_password_form_editable(false, ctx);
        AuthManager::handle(ctx).update(ctx, |auth_manager, ctx| match mode {
            PasswordFormMode::SignIn => auth_manager.sign_in_with_password(email, password, ctx),
            PasswordFormMode::SignUp => auth_manager.sign_up_with_password(email, password, ctx),
            PasswordFormMode::ConfirmSignUp => auth_manager.confirm_sign_up(code_email, code, ctx),
            PasswordFormMode::ForgotPassword => auth_manager.request_password_reset(email, ctx),
            PasswordFormMode::ResetPassword => {
                auth_manager.reset_password(code_email, code, password, ctx)
            }
        });
        ctx.notify();
    }

    /// Asks for the code of the current step to be emailed again.
    fn resend_code(&mut self, ctx: &mut ViewContext<Self>) {
        if matches!(self.password_form_status, PasswordFormStatus::Submitting) {
            return;
        }
        let email = self.code_email.clone();
        let mode = self.password_form_mode;
        match mode {
            PasswordFormMode::ConfirmSignUp | PasswordFormMode::ResetPassword => {}
            PasswordFormMode::SignIn
            | PasswordFormMode::SignUp
            | PasswordFormMode::ForgotPassword => return,
        }
        self.password_form_status = PasswordFormStatus::Submitting;
        self.set_password_form_editable(false, ctx);
        AuthManager::handle(ctx).update(ctx, |auth_manager, ctx| {
            if mode == PasswordFormMode::ConfirmSignUp {
                auth_manager.resend_sign_up_code(email, ctx);
            } else {
                auth_manager.request_password_reset(email, ctx);
            }
        });
        ctx.notify();
    }

    /// Opens the provider's sign-in page in the browser and waits for it to come back.
    fn start_browser_sign_in(&mut self, provider: OAuthProvider, ctx: &mut ViewContext<Self>) {
        if matches!(self.password_form_status, PasswordFormStatus::Submitting) {
            return;
        }
        self.browser_sign_in = Some(provider);
        self.password_form_status = PasswordFormStatus::Idle;
        AuthManager::handle(ctx).update(ctx, |auth_manager, ctx| {
            auth_manager.sign_in_with_browser(provider, ctx);
        });
        ctx.notify();
    }

    fn cancel_browser_sign_in(&mut self, ctx: &mut ViewContext<Self>) {
        if self.browser_sign_in.take().is_some() {
            AuthManager::handle(ctx).update(ctx, |auth_manager, _| {
                auth_manager.cancel_browser_sign_in();
            });
            ctx.notify();
        }
    }

    fn handle_auth_manager_event(&mut self, event: &AuthManagerEvent, ctx: &mut ViewContext<Self>) {
        if let AuthManagerEvent::AuthComplete = event {
            self.clear_password_form(ctx);
            ctx.notify();
            return;
        }
        // Signing in in the browser fails the same way as with a password.
        if self.browser_sign_in.is_some() {
            if let AuthManagerEvent::PasswordAuthFailed { message } = event {
                self.browser_sign_in = None;
                self.password_form_status = PasswordFormStatus::Failed(message.clone());
                ctx.notify();
                return;
            }
        }
        // There is one of these forms per place the user can sign in from. Only the one
        // that made the request reacts to its outcome.
        if !matches!(self.password_form_status, PasswordFormStatus::Submitting) {
            return;
        }

        match event {
            AuthManagerEvent::PasswordAuthFailed { message } => {
                self.password_form_status = PasswordFormStatus::Failed(message.clone());
                self.set_password_form_editable(true, ctx);
                // Where the user most likely has to correct something.
                let field = match self.password_form_mode {
                    PasswordFormMode::SignIn | PasswordFormMode::SignUp => FormField::Password,
                    PasswordFormMode::ForgotPassword => FormField::Email,
                    PasswordFormMode::ConfirmSignUp | PasswordFormMode::ResetPassword => {
                        FormField::Code
                    }
                };
                ctx.focus(self.input(field));
            }
            AuthManagerEvent::SignUpConfirmationRequired { email } => {
                self.code_email = email.clone();
                self.show_password_form(PasswordFormMode::ConfirmSignUp, ctx);
            }
            AuthManagerEvent::SignUpCodeResent => {
                self.password_form_status = PasswordFormStatus::Notice(
                    i18n::tr("We sent you a new code. It can take a minute to arrive.").to_owned(),
                );
                self.set_password_form_editable(true, ctx);
                self.focus_first_field(ctx);
            }
            AuthManagerEvent::PasswordResetCodeRequested { email } => {
                if self.password_form_mode == PasswordFormMode::ResetPassword {
                    // The user asked for the code again.
                    self.password_form_status = PasswordFormStatus::Notice(
                        i18n::tr("If this address has an account, a new code is on its way.")
                            .to_owned(),
                    );
                    self.set_password_form_editable(true, ctx);
                    self.focus_first_field(ctx);
                } else {
                    self.code_email = email.clone();
                    self.show_password_form(PasswordFormMode::ResetPassword, ctx);
                }
            }
            AuthManagerEvent::AuthComplete
            | AuthManagerEvent::AuthFailed(_)
            | AuthManagerEvent::CreateAnonymousUserFailed
            | AuthManagerEvent::SkippedLogin
            | AuthManagerEvent::NeedsReauth
            | AuthManagerEvent::AttemptedLoginGatedFeature { .. }
            | AuthManagerEvent::LoginOverrideDetected(_)
            | AuthManagerEvent::AccountUpdated(_)
            | AuthManagerEvent::AccountUpdateFailed { .. } => return,
        }
        ctx.notify();
    }

    fn clear_password_form(&mut self, ctx: &mut ViewContext<Self>) {
        self.password_form_status = PasswordFormStatus::Idle;
        self.browser_sign_in = None;
        self.code_email.clear();
        self.set_password_form_editable(true, ctx);
        for input in self.all_inputs() {
            input.update(ctx, |editor, ctx| {
                editor.clear_buffer_and_reset_undo_stack(ctx)
            });
        }
    }

    pub fn reset_login_screen(&mut self, ctx: &mut ViewContext<Self>) {
        self.cancel_browser_sign_in(ctx);
        if self.password_form_mode == PasswordFormMode::ResetPassword {
            AuthManager::handle(ctx).update(ctx, |auth_manager, ctx| {
                auth_manager.cancel_password_reset(ctx);
            });
            self.password_form_mode = PasswordFormMode::SignIn;
        }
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

        // Ferry has its own accounts, so it doesn't point people at Warp's Terms of Service.
        let disclaimer = Flex::column()
            .with_child(
                ui_builder
                    .paragraph(i18n::tr("If you'd like to opt out of analytics,"))
                    .with_style(disclaimer_styles)
                    .build()
                    .finish(),
            )
            .with_child(
                Flex::row()
                    .with_child(
                        ui_builder
                            .paragraph(i18n::tr("you can adjust your "))
                            .with_style(disclaimer_styles)
                            .build()
                            .finish(),
                    )
                    .with_child(
                        ui_builder
                            .link(
                                i18n::tr("Privacy Settings").into(),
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
            .finish();

        vec![Container::new(disclaimer)
            .with_margin_top(AUTH_MODAL_GAP)
            .finish()]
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
                        .paragraph(i18n::tr("Are you sure you want to skip login?"))
                        .build()
                        .finish(),
                )
                .with_child(
                    ui_builder
                        .paragraph(i18n::tr(
                            "You can sign up later, but some features, such as session sharing,",
                        ))
                        .build()
                        .finish(),
                )
                .with_child(
                    Flex::row()
                        .with_child(
                            ui_builder
                                .span(i18n::tr("are only available to logged-in users. "))
                                .build()
                                .finish(),
                        )
                        .with_child(
                            ui_builder
                                .link(
                                    i18n::tr("Yes, skip login").into(),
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
            AuthViewVariant::RequireLoginCloseable => {
                i18n::tr("In order to collaborate with others, please create an account.")
            }
            AuthViewVariant::HitDriveObjectLimitCloseable => {
                i18n::tr("In order to create more objects in Warp Drive, please create an account.")
            }
            AuthViewVariant::ShareRequirementCloseable => {
                i18n::tr("In order to share, please create an account.")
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
            AuthViewVariant::Initial => "Welcome to Ferry!",
            AuthViewVariant::RequireLoginCloseable
            | AuthViewVariant::HitDriveObjectLimitCloseable
            | AuthViewVariant::ShareRequirementCloseable => "Sign up for Ferry",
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

    /// The buttons for signing in with Google or GitHub, and while the browser is open, what
    /// the user is waiting for and a way to stop waiting.
    fn render_browser_sign_in(
        &self,
        appearance: &Appearance,
        ui_builder: &UiBuilder,
    ) -> Vec<Box<dyn Element>> {
        let theme = appearance.theme();
        let mut contents = vec![Container::new(
            Align::new(
                ui_builder
                    .span(i18n::tr("or").to_owned())
                    .with_style(UiComponentStyles {
                        font_color: Some(theme.disabled_ui_text_color().into()),
                        ..Default::default()
                    })
                    .build()
                    .finish(),
            )
            .finish(),
        )
        .with_margin_top(12.)
        .with_margin_bottom(12.)
        .finish()];

        let handles = &self.mouse_state_handles;
        for (provider, mouse_state) in [
            (
                OAuthProvider::Google,
                &handles.google_sign_in_mouse_state_handle,
            ),
            (
                OAuthProvider::GitHub,
                &handles.github_sign_in_mouse_state_handle,
            ),
        ] {
            let label = i18n::tr!(
                "Continue with {provider}",
                provider = provider.display_name()
            );
            contents.push(
                Container::new(
                    ui_builder
                        .button(ButtonVariant::Outlined, mouse_state.clone())
                        .with_centered_text_label(label)
                        .with_style(UiComponentStyles {
                            font_size: Some(14.),
                            font_family_id: Some(appearance.ui_font_family()),
                            border_radius: Some(CornerRadius::with_all(Radius::Pixels(4.))),
                            height: Some(40.),
                            ..Default::default()
                        })
                        .build()
                        .on_click(move |ctx, _, _| {
                            ctx.dispatch_typed_action(AuthViewBodyAction::SignInWithBrowser(
                                provider,
                            ));
                        })
                        .finish(),
                )
                .with_margin_bottom(8.)
                .finish(),
            );
        }

        if let Some(provider) = self.browser_sign_in {
            let waiting = i18n::tr!(
                "Finish signing in with {provider} in your browser.",
                provider = provider.display_name()
            );
            contents.push(
                Flex::row()
                    .with_child(ui_builder.span(waiting).build().finish())
                    .with_child(
                        Container::new(
                            ui_builder
                                .link(
                                    i18n::tr("Cancel").to_owned(),
                                    None,
                                    Some(Box::new(|ctx| {
                                        ctx.dispatch_typed_action(
                                            AuthViewBodyAction::CancelBrowserSignIn,
                                        )
                                    })),
                                    handles.cancel_browser_sign_in_mouse_state_handle.clone(),
                                )
                                .soft_wrap(false)
                                .build()
                                .finish(),
                        )
                        .with_margin_left(8.)
                        .finish(),
                    )
                    .finish(),
            );
        }
        contents
    }

    fn render_password_form_content(
        &self,
        appearance: &Appearance,
        ui_builder: &UiBuilder,
    ) -> Vec<Box<dyn Element>> {
        let logo = Container::new(self.render_logo_row(appearance, ui_builder))
            .with_margin_bottom(AUTH_MODAL_GAP)
            .finish();

        let mode = self.password_form_mode;
        let header_text = match mode {
            PasswordFormMode::SignIn => "Sign in to your account",
            PasswordFormMode::SignUp => "Create an account",
            PasswordFormMode::ConfirmSignUp => "Confirm your email address",
            PasswordFormMode::ForgotPassword | PasswordFormMode::ResetPassword => {
                "Reset your password"
            }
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

        let mut contents = vec![logo, header];

        // What the step is about, for the steps that need explaining.
        let explanation = match mode {
            PasswordFormMode::SignIn | PasswordFormMode::SignUp => None,
            PasswordFormMode::ConfirmSignUp => Some(i18n::tr!(
                "We emailed a code to {email}. Enter it to finish creating your account. If the email has a link instead of a code, open the link, then sign in. If you already have an account with this address, sign in instead.",
                email = self.code_email
            )),
            PasswordFormMode::ForgotPassword => Some(
                i18n::tr("Enter your account's email address and we'll send you a code to reset your password.")
                    .to_owned(),
            ),
            // Worded the same whether or not the address has an account.
            PasswordFormMode::ResetPassword => Some(i18n::tr!(
                "If {email} has an account, we emailed it a code. Enter the code and choose a new password.",
                email = self.code_email
            )),
        };
        if let Some(explanation) = explanation {
            contents.push(
                Container::new(ui_builder.paragraph(explanation).build().finish())
                    .with_margin_bottom(AUTH_MODAL_GAP)
                    .finish(),
            );
        }

        for field in mode.fields() {
            contents.push(self.render_form_input(self.input(*field), appearance));
        }

        let status = match &self.password_form_status {
            PasswordFormStatus::Idle | PasswordFormStatus::Submitting => None,
            PasswordFormStatus::Failed(message) => {
                Some((message.clone(), appearance.theme().ui_error_color()))
            }
            PasswordFormStatus::Notice(message) => Some((
                message.clone(),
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
        let submit_label = match (mode, is_submitting) {
            (PasswordFormMode::SignIn, false) => "Sign in",
            (PasswordFormMode::SignIn, true) => "Signing in…",
            (PasswordFormMode::SignUp, false) => "Sign up",
            (PasswordFormMode::SignUp, true) => "Creating account…",
            (PasswordFormMode::ConfirmSignUp, false) => "Confirm",
            (PasswordFormMode::ForgotPassword, false) => "Send code",
            (PasswordFormMode::ResetPassword, false) => "Reset password",
            (
                PasswordFormMode::ConfirmSignUp
                | PasswordFormMode::ForgotPassword
                | PasswordFormMode::ResetPassword,
                true,
            ) => "Please wait…",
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

        if matches!(mode, PasswordFormMode::SignIn | PasswordFormMode::SignUp) {
            contents.extend(self.render_browser_sign_in(appearance, ui_builder));
        }

        let link =
            |label: &'static str, action: AuthViewBodyAction, mouse_state: &MouseStateHandle| {
                ui_builder
                    .link(
                        i18n::tr(label).to_owned(),
                        None,
                        Some(Box::new(move |ctx| ctx.dispatch_typed_action(action))),
                        mouse_state.clone(),
                    )
                    .soft_wrap(false)
                    .build()
                    .finish()
            };
        let handles = &self.mouse_state_handles;
        let back_to_sign_in = || {
            link(
                "Back to sign in",
                AuthViewBodyAction::BackToSignIn,
                &handles.back_to_sign_in_mouse_state_handle,
            )
        };
        let resend_code = || {
            link(
                "Resend code",
                AuthViewBodyAction::ResendCode,
                &handles.resend_code_mouse_state_handle,
            )
        };
        let switch_mode = |prompt: &'static str, label: &'static str| {
            Flex::row()
                .with_child(
                    ui_builder
                        .span(i18n::tr(prompt).to_owned())
                        .build()
                        .finish(),
                )
                .with_child(link(
                    label,
                    AuthViewBodyAction::SwitchPasswordFormMode,
                    &handles.switch_password_form_mode_mouse_state_handle,
                ))
                .finish()
        };
        // The ways out of the step, one per line.
        let footer_rows: Vec<Box<dyn Element>> = match mode {
            PasswordFormMode::SignIn => vec![
                link(
                    "Forgot password?",
                    AuthViewBodyAction::ForgotPassword,
                    &handles.forgot_password_mouse_state_handle,
                ),
                switch_mode("Don't have an account? ", "Sign up"),
            ],
            PasswordFormMode::SignUp => vec![switch_mode("Already have an account? ", "Sign in")],
            PasswordFormMode::ConfirmSignUp | PasswordFormMode::ResetPassword => {
                vec![resend_code(), back_to_sign_in()]
            }
            PasswordFormMode::ForgotPassword => vec![
                link(
                    "I already have a code",
                    AuthViewBodyAction::EnterResetCode,
                    &handles.enter_reset_code_mouse_state_handle,
                ),
                back_to_sign_in(),
            ],
        };
        for (index, row) in footer_rows.into_iter().enumerate() {
            let margin_top = if index == 0 { AUTH_MODAL_GAP } else { 8. };
            contents.push(
                Container::new(Flex::row().with_child(row).finish())
                    .with_margin_top(margin_top)
                    .finish(),
            );
        }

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
                    PasswordFormMode::SignUp
                    | PasswordFormMode::ConfirmSignUp
                    | PasswordFormMode::ForgotPassword
                    | PasswordFormMode::ResetPassword => PasswordFormMode::SignIn,
                };
                self.show_password_form(mode, ctx);
            }
            AuthViewBodyAction::ForgotPassword => {
                self.show_password_form(PasswordFormMode::ForgotPassword, ctx);
            }
            AuthViewBodyAction::EnterResetCode => {
                let email = normalize_typed_ascii(&self.email_input.as_ref(ctx).buffer_text(ctx));
                if email.is_empty() {
                    self.fail_password_form("Enter your email address.", ctx);
                } else {
                    self.code_email = email;
                    self.show_password_form(PasswordFormMode::ResetPassword, ctx);
                }
            }
            AuthViewBodyAction::ResendCode => {
                self.resend_code(ctx);
            }
            AuthViewBodyAction::BackToSignIn => {
                self.show_password_form(PasswordFormMode::SignIn, ctx);
            }
            AuthViewBodyAction::SignInWithBrowser(provider) => {
                self.start_browser_sign_in(*provider, ctx);
            }
            AuthViewBodyAction::CancelBrowserSignIn => {
                self.cancel_browser_sign_in(ctx);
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
            "Welcome to Ferry!",
            "Press enter to sign up or sign in with your email address and password.",
            WarpA11yRole::HelpRole,
        ))
    }

    fn on_focus(&mut self, focus_ctx: &FocusContext, ctx: &mut ViewContext<Self>) {
        if focus_ctx.is_self_focused() {
            if matches!(self.auth_step, AuthStep::EmailPassword) {
                self.focus_first_field(ctx);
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
                    stack.add_child(
                        Dismiss::new(render_overlay(
                            render_privacy_settings_overlay_body(
                                appearance,
                                app,
                                &self.privacy_settings_handles,
                                &self.privacy_settings_actions(),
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

#[cfg(test)]
#[path = "auth_view_body_tests.rs"]
mod tests;
