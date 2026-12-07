use std::sync::Arc;

use pathfinder_color::ColorU;
use warp_core::channel::ChannelState;
use warp_core::context_flag::ContextFlag;
use warp_editor::editor::NavigationKey;
#[cfg(not(target_family = "wasm"))]
use warp_server_client::iap::{IapCredentialsState, IapManager, IapManagerEvent};
use warpui::assets::asset_cache::AssetSource;
use warpui::elements::{
    Align, Border, CacheOption, ConstrainedBox, Container, CornerRadius, CrossAxisAlignment,
    Element, Empty, Flex, Image, MainAxisAlignment, MainAxisSize, MouseStateHandle, ParentElement,
    Radius, Shrinkable, Text,
};
use warpui::fonts::Weight;
use warpui::platform::Cursor;
use warpui::ui_components::button::ButtonVariant;
use warpui::ui_components::components::{Coords, UiComponent, UiComponentStyles};
use warpui::{
    AppContext, Entity, ModelHandle, SingletonEntity, TypedActionView, View, ViewContext,
    ViewHandle,
};

use super::settings_page::{
    MatchData, PageType, SettingsPageMeta, SettingsPageViewHandle, SettingsWidget, HEADER_PADDING,
};
use super::SettingsSection;
use crate::appearance::Appearance;
use crate::auth::auth_manager::{AccountChange, AuthManager, AuthManagerEvent};
use crate::auth::auth_state::AuthState;
use crate::auth::AuthStateProvider;
use crate::autoupdate::{self, AutoupdateStage, AutoupdateState};
use crate::editor::{
    EditorView, Event as EditorEvent, PropagateAndNoOpNavigationKeys, SingleLineEditorOptions,
    TextOptions,
};
use crate::terminal::shared_session::relay::relay_access;
use crate::view_components::ToastFlavor;
use crate::workspace::WorkspaceAction;

const PHOTO_SIZE: f32 = 40.;
const REGULAR_TEXT_FONT_SIZE: f32 = 12.;
const VERTICAL_MARGIN: f32 = 24.;
const LOG_OUT_TEXT: &str = "Log out";
const ACCOUNT_INPUT_WIDTH: f32 = 280.;

#[derive(Debug, Clone)]
pub enum MainPageAction {
    Relaunch,
    DownloadUpdate,
    CheckForUpdate,
    SignupAnonymousUser,
    /// Opens the field for changing the name the account appears under.
    EditDisplayName,
    SaveDisplayName,
    CancelDisplayNameEdit,
    /// Opens the form for changing the account's password.
    ShowChangePasswordForm,
    SubmitPasswordChange,
    CancelPasswordChange,
    /// Asks whether to delete the account, before deleting it.
    ShowDeleteAccountConfirmation,
    ConfirmDeleteAccount,
    CancelDeleteAccount,
    #[cfg(not(target_family = "wasm"))]
    RefreshIapCredentials,
}

#[derive(Clone)]
pub enum MainSettingsPageEvent {
    CheckForUpdate,
    SignupAnonymousUser,
    ShowToast {
        message: String,
        flavor: ToastFlavor,
    },
}

/// Where one of the account forms on this page stands.
enum AccountFormState {
    Closed,
    Editing,
    /// The change is on its way to the account service.
    Submitting,
    /// The last attempt failed. Holds the message to show.
    Failed(String),
}

impl AccountFormState {
    fn is_open(&self) -> bool {
        match self {
            Self::Closed => false,
            Self::Editing | Self::Submitting | Self::Failed(_) => true,
        }
    }

    fn is_submitting(&self) -> bool {
        matches!(self, Self::Submitting)
    }

    fn error(&self) -> Option<&str> {
        match self {
            Self::Failed(message) => Some(message),
            Self::Closed | Self::Editing | Self::Submitting => None,
        }
    }
}

/// The fields of the form for changing the password, from top to bottom.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PasswordField {
    Current,
    New,
    Confirmation,
}

const PASSWORD_FIELDS: [PasswordField; 3] = [
    PasswordField::Current,
    PasswordField::New,
    PasswordField::Confirmation,
];

/// Why the password form can't be submitted as it is filled in, if it can't.
fn password_form_problem(current: &str, new: &str, confirmation: &str) -> Option<&'static str> {
    if current.is_empty() {
        Some("Enter your current password.")
    } else if new.is_empty() {
        Some("Enter a new password.")
    } else if new != confirmation {
        Some("The new passwords don't match.")
    } else {
        None
    }
}

pub struct MainSettingsPageView {
    page: PageType<Self>,
    auth_state: Arc<AuthState>,
    display_name_editor: ViewHandle<EditorView>,
    display_name_form: AccountFormState,
    current_password_editor: ViewHandle<EditorView>,
    new_password_editor: ViewHandle<EditorView>,
    confirm_password_editor: ViewHandle<EditorView>,
    password_form: AccountFormState,
    /// Open while the user is asked to confirm deleting the account.
    delete_account_form: AccountFormState,
}

impl Entity for MainSettingsPageView {
    type Event = MainSettingsPageEvent;
}

impl TypedActionView for MainSettingsPageView {
    type Action = MainPageAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            MainPageAction::Relaunch => {
                autoupdate::initiate_relaunch_for_update(ctx);
            }
            MainPageAction::DownloadUpdate => {
                autoupdate::manually_download_new_version(ctx);
            }
            MainPageAction::CheckForUpdate => {
                ctx.emit(MainSettingsPageEvent::CheckForUpdate);
                ctx.notify();
            }
            MainPageAction::SignupAnonymousUser => {
                ctx.emit(MainSettingsPageEvent::SignupAnonymousUser);
            }
            MainPageAction::EditDisplayName => self.edit_display_name(ctx),
            MainPageAction::SaveDisplayName => self.save_display_name(ctx),
            MainPageAction::CancelDisplayNameEdit => {
                self.display_name_form = AccountFormState::Closed;
                ctx.notify();
            }
            MainPageAction::ShowChangePasswordForm => self.show_password_form(ctx),
            MainPageAction::SubmitPasswordChange => self.submit_password_change(ctx),
            MainPageAction::CancelPasswordChange => self.close_password_form(ctx),
            MainPageAction::ShowDeleteAccountConfirmation => {
                if !self.auth_state.is_anonymous_or_logged_out() {
                    self.delete_account_form = AccountFormState::Editing;
                    ctx.notify();
                }
            }
            MainPageAction::ConfirmDeleteAccount => self.delete_account(ctx),
            MainPageAction::CancelDeleteAccount => {
                if !self.delete_account_form.is_submitting() {
                    self.delete_account_form = AccountFormState::Closed;
                    ctx.notify();
                }
            }
            #[cfg(not(target_family = "wasm"))]
            MainPageAction::RefreshIapCredentials => {
                IapManager::handle(ctx).update(ctx, |manager, ctx| manager.start_refresh(ctx));
                ctx.notify();
            }
        }
    }
}

impl View for MainSettingsPageView {
    fn ui_name() -> &'static str {
        "MainSettingsPage"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        self.page.render(self, app)
    }
}

impl MainSettingsPageView {
    pub fn new(ctx: &mut ViewContext<MainSettingsPageView>) -> Self {
        let auth_state = AuthStateProvider::as_ref(ctx).get().clone();

        let autoupdate_state_handle = AutoupdateState::handle(ctx);
        ctx.observe(
            &autoupdate_state_handle,
            Self::handle_autoupdate_state_change,
        );

        let auth_manager_handle = AuthManager::handle(ctx);
        ctx.subscribe_to_model(&auth_manager_handle, |me, _, event, ctx| {
            me.handle_auth_manager_event(event, ctx);
        });

        let display_name_editor = Self::editor("Display name", false, ctx);
        ctx.subscribe_to_view(&display_name_editor, |me, _, event, ctx| match event {
            EditorEvent::Enter => me.save_display_name(ctx),
            EditorEvent::Escape => {
                me.display_name_form = AccountFormState::Closed;
                ctx.notify();
            }
            _ => {}
        });

        let current_password_editor =
            Self::password_editor("Current password", PasswordField::Current, ctx);
        let new_password_editor = Self::password_editor("New password", PasswordField::New, ctx);
        let confirm_password_editor =
            Self::password_editor("Confirm new password", PasswordField::Confirmation, ctx);

        let mut widgets: Vec<Box<dyn SettingsWidget<View = Self>>> = vec![
            Box::new(AccountWidget::default()),
            Box::new(DividerWidget {}),
            Box::new(ChangePasswordWidget::default()),
        ];

        #[cfg(not(target_family = "wasm"))]
        if IapManager::as_ref(ctx).is_enabled() {
            widgets.push(Box::new(IapCredentialsWidget::default()));
            let iap_manager_handle = IapManager::handle(ctx);
            ctx.subscribe_to_model(&iap_manager_handle, |_, _, e, ctx| {
                if matches!(e, IapManagerEvent::StateChanged) {
                    ctx.notify();
                }
            })
        }

        if ChannelState::app_version().is_some() {
            widgets.push(Box::new(VersionInfoWidget::default()));
        }

        widgets.push(Box::new(LogoutWidget::default()));
        widgets.push(Box::new(DeleteAccountWidget::default()));

        let page = PageType::new_uncategorized(widgets, Some("Account"));

        MainSettingsPageView {
            page,
            auth_state,
            display_name_editor,
            display_name_form: AccountFormState::Closed,
            current_password_editor,
            new_password_editor,
            confirm_password_editor,
            password_form: AccountFormState::Closed,
            delete_account_form: AccountFormState::Closed,
        }
    }

    fn editor(
        placeholder: &'static str,
        is_password: bool,
        ctx: &mut ViewContext<Self>,
    ) -> ViewHandle<EditorView> {
        ctx.add_typed_action_view(|ctx| {
            let options = SingleLineEditorOptions {
                text: TextOptions {
                    font_size_override: Some(REGULAR_TEXT_FONT_SIZE),
                    ..Default::default()
                },
                soft_wrap: false,
                // What is typed into a password field is never shown.
                is_password,
                // Tab moves between the fields instead of being typed into them.
                propagate_and_no_op_vertical_navigation_keys:
                    PropagateAndNoOpNavigationKeys::Always,
                ..Default::default()
            };
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text(i18n::tr(placeholder), ctx);
            editor
        })
    }

    fn password_editor(
        placeholder: &'static str,
        field: PasswordField,
        ctx: &mut ViewContext<Self>,
    ) -> ViewHandle<EditorView> {
        let editor = Self::editor(placeholder, true, ctx);
        ctx.subscribe_to_view(&editor, move |me, _, event, ctx| match event {
            EditorEvent::Enter => {
                if field == PasswordField::Confirmation {
                    me.submit_password_change(ctx);
                } else {
                    me.focus_neighbor_password_field(field, 1, ctx);
                }
            }
            EditorEvent::Navigate(NavigationKey::Tab) => {
                me.focus_neighbor_password_field(field, 1, ctx)
            }
            EditorEvent::Navigate(NavigationKey::ShiftTab) => {
                me.focus_neighbor_password_field(field, -1, ctx)
            }
            EditorEvent::Escape => me.close_password_form(ctx),
            _ => {}
        });
        editor
    }

    fn password_field_editor(&self, field: PasswordField) -> &ViewHandle<EditorView> {
        match field {
            PasswordField::Current => &self.current_password_editor,
            PasswordField::New => &self.new_password_editor,
            PasswordField::Confirmation => &self.confirm_password_editor,
        }
    }

    fn focus_neighbor_password_field(
        &mut self,
        field: PasswordField,
        offset: isize,
        ctx: &mut ViewContext<Self>,
    ) {
        let Some(position) = PASSWORD_FIELDS.iter().position(|other| *other == field) else {
            return;
        };
        let count = PASSWORD_FIELDS.len() as isize;
        let neighbor = PASSWORD_FIELDS[(position as isize + offset).rem_euclid(count) as usize];
        ctx.focus(self.password_field_editor(neighbor));
    }

    fn edit_display_name(&mut self, ctx: &mut ViewContext<Self>) {
        if self.auth_state.is_anonymous_or_logged_out() {
            return;
        }
        let current_name = self.auth_state.display_name().unwrap_or_default();
        self.display_name_editor.update(ctx, |editor, ctx| {
            editor.set_buffer_text(&current_name, ctx);
        });
        self.display_name_form = AccountFormState::Editing;
        ctx.focus(&self.display_name_editor);
        ctx.notify();
    }

    fn save_display_name(&mut self, ctx: &mut ViewContext<Self>) {
        if !self.display_name_form.is_open() || self.display_name_form.is_submitting() {
            return;
        }
        let name = self.display_name_editor.as_ref(ctx).buffer_text(ctx);
        if name.trim() == self.auth_state.display_name().unwrap_or_default() {
            self.display_name_form = AccountFormState::Closed;
            ctx.notify();
            return;
        }
        self.display_name_form = AccountFormState::Submitting;
        AuthManager::handle(ctx).update(ctx, |auth_manager, ctx| {
            auth_manager.set_display_name(name, ctx);
        });
        ctx.notify();
    }

    fn show_password_form(&mut self, ctx: &mut ViewContext<Self>) {
        if self.auth_state.is_anonymous_or_logged_out() {
            return;
        }
        if !self.password_form.is_open() {
            self.clear_password_editors(ctx);
            self.password_form = AccountFormState::Editing;
        }
        ctx.focus(&self.current_password_editor);
        ctx.notify();
    }

    fn close_password_form(&mut self, ctx: &mut ViewContext<Self>) {
        if self.password_form.is_submitting() {
            return;
        }
        self.clear_password_editors(ctx);
        self.password_form = AccountFormState::Closed;
        ctx.notify();
    }

    /// Empties the password fields, including what undo could bring back.
    fn clear_password_editors(&mut self, ctx: &mut ViewContext<Self>) {
        for field in PASSWORD_FIELDS {
            self.password_field_editor(field)
                .update(ctx, |editor, ctx| {
                    editor.clear_buffer_and_reset_undo_stack(ctx)
                });
        }
    }

    fn submit_password_change(&mut self, ctx: &mut ViewContext<Self>) {
        if !self.password_form.is_open() || self.password_form.is_submitting() {
            return;
        }
        let text = |field| {
            self.password_field_editor(field)
                .as_ref(ctx)
                .buffer_text(ctx)
        };
        let current = text(PasswordField::Current);
        let new = text(PasswordField::New);
        let confirmation = text(PasswordField::Confirmation);
        if let Some(problem) = password_form_problem(&current, &new, &confirmation) {
            self.password_form = AccountFormState::Failed(i18n::tr(problem).to_owned());
            ctx.notify();
            return;
        }

        self.password_form = AccountFormState::Submitting;
        AuthManager::handle(ctx).update(ctx, |auth_manager, ctx| {
            auth_manager.change_password(current, new, ctx);
        });
        ctx.notify();
    }

    /// Deletes the account and everything it owns, then signs out.
    fn delete_account(&mut self, ctx: &mut ViewContext<Self>) {
        if !self.delete_account_form.is_open() || self.delete_account_form.is_submitting() {
            return;
        }
        let Some(access) = relay_access(ctx) else {
            self.delete_account_form = AccountFormState::Failed(
                i18n::tr("Sign in again before deleting your account.").to_owned(),
            );
            ctx.notify();
            return;
        };
        self.delete_account_form = AccountFormState::Submitting;
        let user_id = access.identity.user_id.clone();
        ctx.spawn(
            async move { access.backend.delete_account(&user_id).await },
            |me, result, ctx| {
                match result {
                    Ok(()) => {
                        me.delete_account_form = AccountFormState::Closed;
                        ctx.emit(MainSettingsPageEvent::ShowToast {
                            message: i18n::tr("Your account was deleted.").to_owned(),
                            flavor: ToastFlavor::Success,
                        });
                        // Not `maybe_log_out`: there is no account left to stay signed in to.
                        ctx.dispatch_global_action("app:log_out", ());
                    }
                    Err(error) => {
                        log::warn!("Could not delete the account: {error:#}");
                        me.delete_account_form = AccountFormState::Failed(
                            i18n::tr("Your account could not be deleted. Try again later.")
                                .to_owned(),
                        );
                    }
                }
                ctx.notify();
            },
        );
        ctx.notify();
    }

    fn handle_auth_manager_event(&mut self, event: &AuthManagerEvent, ctx: &mut ViewContext<Self>) {
        match event {
            AuthManagerEvent::AccountUpdated(AccountChange::DisplayName) => {
                self.display_name_form = AccountFormState::Closed;
            }
            AuthManagerEvent::AccountUpdated(AccountChange::Password) => {
                self.clear_password_editors(ctx);
                self.password_form = AccountFormState::Closed;
                ctx.emit(MainSettingsPageEvent::ShowToast {
                    message: i18n::tr("Your password was changed.").to_owned(),
                    flavor: ToastFlavor::Success,
                });
            }
            AuthManagerEvent::AccountUpdateFailed { change, message } => {
                let form = match change {
                    AccountChange::DisplayName => &mut self.display_name_form,
                    AccountChange::Password => &mut self.password_form,
                };
                if form.is_submitting() {
                    *form = AccountFormState::Failed(message.clone());
                }
            }
            AuthManagerEvent::AuthComplete
            | AuthManagerEvent::AuthFailed(_)
            | AuthManagerEvent::CreateAnonymousUserFailed
            | AuthManagerEvent::SkippedLogin
            | AuthManagerEvent::NeedsReauth
            | AuthManagerEvent::AttemptedLoginGatedFeature { .. }
            | AuthManagerEvent::LoginOverrideDetected(_)
            | AuthManagerEvent::PasswordAuthFailed { .. }
            | AuthManagerEvent::SignUpConfirmationRequired { .. }
            | AuthManagerEvent::SignUpCodeResent
            | AuthManagerEvent::PasswordResetCodeRequested { .. } => {}
        }
        if self.auth_state.is_anonymous_or_logged_out() {
            // Nothing typed for one account should be left for whoever signs in next.
            self.clear_password_editors(ctx);
            self.password_form = AccountFormState::Closed;
            self.display_name_form = AccountFormState::Closed;
            self.delete_account_form = AccountFormState::Closed;
        }
        ctx.notify();
    }

    fn handle_autoupdate_state_change(
        &mut self,
        _: ModelHandle<AutoupdateState>,
        ctx: &mut ViewContext<Self>,
    ) {
        ctx.notify();
    }
}

fn account_input(editor: &ViewHandle<EditorView>, appearance: &Appearance) -> Box<dyn Element> {
    appearance
        .ui_builder()
        .text_input(editor.clone())
        .with_style(UiComponentStyles {
            width: Some(ACCOUNT_INPUT_WIDTH),
            padding: Some(Coords {
                top: 7.,
                bottom: 7.,
                left: 12.,
                right: 12.,
            }),
            background: Some(appearance.theme().surface_2().into()),
            ..Default::default()
        })
        .build()
        .finish()
}

fn account_button(
    variant: ButtonVariant,
    label: &'static str,
    mouse_state: &MouseStateHandle,
    action: MainPageAction,
    appearance: &Appearance,
) -> Box<dyn Element> {
    appearance
        .ui_builder()
        .button(variant, mouse_state.clone())
        .with_text_label(i18n::tr(label).to_owned())
        .with_style(UiComponentStyles {
            font_size: Some(REGULAR_TEXT_FONT_SIZE),
            padding: Some(Coords::uniform(6.).left(16.).right(16.)),
            ..Default::default()
        })
        .build()
        .on_click(move |ctx, _, _| ctx.dispatch_typed_action(action.clone()))
        .finish()
}

fn account_form_error(message: &str, appearance: &Appearance) -> Box<dyn Element> {
    Container::new(
        appearance
            .ui_builder()
            .paragraph(message.to_owned())
            .with_style(UiComponentStyles {
                font_color: Some(appearance.theme().ui_error_color()),
                font_size: Some(REGULAR_TEXT_FONT_SIZE),
                ..Default::default()
            })
            .build()
            .finish(),
    )
    .with_margin_top(8.)
    .finish()
}

#[derive(Default)]
struct AccountWidgetStateHandles {
    anonymous_user_sign_up_button: MouseStateHandle,
    edit_display_name_link: MouseStateHandle,
    save_display_name_button: MouseStateHandle,
    cancel_display_name_button: MouseStateHandle,
}

#[derive(Default)]
struct AccountWidget {
    ui_state_handles: AccountWidgetStateHandles,
}

impl AccountWidget {
    fn render_anonymous_account_info(&self, appearance: &Appearance) -> Box<dyn Element> {
        let button_styles = UiComponentStyles {
            font_size: Some(14.),
            font_weight: Some(Weight::Semibold),
            border_radius: Some(CornerRadius::with_all(Radius::Pixels(4.))),
            padding: Some(Coords {
                top: 12.,
                bottom: 12.,
                left: 40.,
                right: 40.,
            }),
            ..Default::default()
        };

        let sign_up_button = appearance
            .ui_builder()
            .button(
                ButtonVariant::Accent,
                self.ui_state_handles.anonymous_user_sign_up_button.clone(),
            )
            .with_style(button_styles)
            .with_text_label(i18n::tr("Sign up").to_owned())
            .build()
            .on_click(move |ctx, _, _| {
                ctx.dispatch_typed_action(MainPageAction::SignupAnonymousUser);
            })
            .finish();

        Flex::row()
            .with_child(sign_up_button)
            .with_main_axis_alignment(MainAxisAlignment::Start)
            .with_main_axis_size(MainAxisSize::Max)
            .finish()
    }

    /// The field in which the display name is edited, with its buttons.
    fn render_display_name_form(
        &self,
        view: &MainSettingsPageView,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let is_saving = view.display_name_form.is_submitting();
        let mut row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(account_input(&view.display_name_editor, appearance))
            .with_child(
                Container::new(account_button(
                    ButtonVariant::Accent,
                    if is_saving { "Saving…" } else { "Save" },
                    &self.ui_state_handles.save_display_name_button,
                    MainPageAction::SaveDisplayName,
                    appearance,
                ))
                .with_margin_left(8.)
                .finish(),
            );
        if !is_saving {
            row.add_child(
                Container::new(account_button(
                    ButtonVariant::Secondary,
                    "Cancel",
                    &self.ui_state_handles.cancel_display_name_button,
                    MainPageAction::CancelDisplayNameEdit,
                    appearance,
                ))
                .with_margin_left(8.)
                .finish(),
            );
        }

        let faded_text_color = appearance
            .theme()
            .active_ui_text_color()
            .with_opacity(60)
            .into();
        let mut form = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .with_child(row.finish())
            .with_child(
                Container::new(
                    appearance
                        .ui_builder()
                        .paragraph(i18n::tr(
                            "This is the name other people see when you share a session with them.",
                        ))
                        .with_style(UiComponentStyles {
                            font_color: Some(faded_text_color),
                            font_size: Some(REGULAR_TEXT_FONT_SIZE),
                            ..Default::default()
                        })
                        .build()
                        .finish(),
                )
                .with_margin_top(8.)
                .finish(),
            );
        if let Some(error) = view.display_name_form.error() {
            form.add_child(account_form_error(error, appearance));
        }
        form.finish()
    }

    fn render_account_info(
        &self,
        profile_image_source: Option<&AssetSource>,
        view: &MainSettingsPageView,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let auth_state = view.auth_state.as_ref();
        let mut user_info = Flex::row().with_cross_axis_alignment(CrossAxisAlignment::Center);
        if let Some(profile_image_source) = profile_image_source {
            // Only continue if profile_image_source is a source with a non empty url/path
            if matches!(profile_image_source, AssetSource::Async { ref id, .. } if !id.key().is_empty())
                || matches!(profile_image_source, AssetSource::Bundled { path, .. } if !path.is_empty())
                || matches!(profile_image_source, AssetSource::LocalFile { path, .. } if !path.is_empty())
            {
                let photo = Image::new(profile_image_source.clone(), CacheOption::BySize)
                    .with_corner_radius(CornerRadius::with_all(Radius::Percentage(50.)));
                user_info.add_child(
                    Container::new(
                        ConstrainedBox::new(photo.finish())
                            .with_height(PHOTO_SIZE)
                            .with_width(PHOTO_SIZE)
                            .finish(),
                    )
                    .with_margin_right(HEADER_PADDING)
                    .finish(),
                );
            }
        }

        let email = auth_state.user_email().unwrap_or_default();
        let faded_text_color = appearance
            .theme()
            .active_ui_text_color()
            .with_opacity(60)
            .into();
        let email_line = appearance
            .ui_builder()
            .paragraph(email.clone())
            .with_style(UiComponentStyles {
                font_color: Some(faded_text_color),
                font_size: Some(REGULAR_TEXT_FONT_SIZE),
                ..Default::default()
            })
            .build()
            .finish();

        let mut name_and_email = Flex::column()
            .with_main_axis_alignment(MainAxisAlignment::SpaceEvenly)
            .with_cross_axis_alignment(CrossAxisAlignment::Start);
        if view.display_name_form.is_open() {
            name_and_email.add_child(Container::new(email_line).with_margin_bottom(8.).finish());
            name_and_email.add_child(self.render_display_name_form(view, appearance));
        } else {
            // An account without a name of its own goes by the first part of its address.
            let display_name = auth_state
                .display_name()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| email.split('@').next().unwrap_or_default().to_owned());
            name_and_email.add_child(
                Flex::row()
                    .with_cross_axis_alignment(CrossAxisAlignment::Center)
                    .with_child(
                        Text::new_inline(display_name, appearance.ui_font_family(), 16.)
                            .with_color(appearance.theme().active_ui_text_color().into())
                            .finish(),
                    )
                    .with_child(
                        Container::new(
                            appearance
                                .ui_builder()
                                .link(
                                    i18n::tr("Edit name").into(),
                                    None,
                                    Some(Box::new(|ctx| {
                                        ctx.dispatch_typed_action(MainPageAction::EditDisplayName);
                                    })),
                                    self.ui_state_handles.edit_display_name_link.clone(),
                                )
                                .soft_wrap(false)
                                .build()
                                .finish(),
                        )
                        .with_margin_left(12.)
                        .finish(),
                    )
                    .finish(),
            );
            name_and_email.add_child(email_line);
        }
        user_info.add_child(name_and_email.finish());

        Flex::row()
            .with_child(
                Shrinkable::new(1.0, Align::new(user_info.finish()).left().finish()).finish(),
            )
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .finish()
    }
}

impl SettingsWidget for AccountWidget {
    type View = MainSettingsPageView;

    fn search_terms(&self) -> &str {
        "account sign up display name email"
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        let account_info = if view.auth_state.is_anonymous_or_logged_out() {
            self.render_anonymous_account_info(appearance)
        } else {
            let profile_image_source = view.auth_state.user_photo_url().map(|url| {
                asset_cache::url_source_with_persistence(url, &warp_core::paths::cache_dir())
            });
            self.render_account_info(profile_image_source.as_ref(), view, appearance)
        };

        Flex::column()
            .with_child(
                Container::new(account_info)
                    .with_margin_top(VERTICAL_MARGIN)
                    .finish(),
            )
            .finish()
    }
}

struct DividerWidget {}

impl SettingsWidget for DividerWidget {
    type View = MainSettingsPageView;

    fn search_terms(&self) -> &str {
        ""
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        Container::new(
            Container::new(Empty::new().finish())
                .with_border(Border::bottom(1.).with_border_fill(appearance.theme().outline()))
                .finish(),
        )
        .with_margin_top(VERTICAL_MARGIN)
        .finish()
    }
}

/// The button that opens the form for changing the account's password, and the form.
#[derive(Default)]
struct ChangePasswordWidget {
    open_form_button: MouseStateHandle,
    submit_button: MouseStateHandle,
    cancel_button: MouseStateHandle,
}

impl SettingsWidget for ChangePasswordWidget {
    type View = MainSettingsPageView;

    fn search_terms(&self) -> &str {
        "change password security"
    }

    fn should_render(&self, app: &AppContext) -> bool {
        !AuthStateProvider::as_ref(app)
            .get()
            .is_anonymous_or_logged_out()
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        if !view.password_form.is_open() {
            return Container::new(
                Align::new(account_button(
                    ButtonVariant::Secondary,
                    "Change password",
                    &self.open_form_button,
                    MainPageAction::ShowChangePasswordForm,
                    appearance,
                ))
                .left()
                .finish(),
            )
            .with_margin_top(VERTICAL_MARGIN)
            .finish();
        }

        let mut form = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .with_child(
                Text::new_inline(
                    i18n::tr("Change password").to_owned(),
                    appearance.ui_font_family(),
                    14.,
                )
                .with_color(appearance.theme().active_ui_text_color().into())
                .finish(),
            );
        for field in PASSWORD_FIELDS {
            form.add_child(
                Container::new(account_input(view.password_field_editor(field), appearance))
                    .with_margin_top(8.)
                    .finish(),
            );
        }
        if let Some(error) = view.password_form.error() {
            form.add_child(account_form_error(error, appearance));
        }

        let is_submitting = view.password_form.is_submitting();
        let mut buttons = Flex::row().with_child(account_button(
            ButtonVariant::Accent,
            if is_submitting {
                "Changing password…"
            } else {
                "Change password"
            },
            &self.submit_button,
            MainPageAction::SubmitPasswordChange,
            appearance,
        ));
        if !is_submitting {
            buttons.add_child(
                Container::new(account_button(
                    ButtonVariant::Secondary,
                    "Cancel",
                    &self.cancel_button,
                    MainPageAction::CancelPasswordChange,
                    appearance,
                ))
                .with_margin_left(8.)
                .finish(),
            );
        }
        form.add_child(
            Container::new(buttons.finish())
                .with_margin_top(12.)
                .finish(),
        );

        Container::new(form.finish())
            .with_margin_top(VERTICAL_MARGIN)
            .finish()
    }
}

#[derive(Default)]
struct VersionInfoWidget {
    copy_version_button_mouse_state: MouseStateHandle,
    version_info_cta_link_mouse_state: MouseStateHandle,
}

impl VersionInfoWidget {
    fn render_version_info(
        &self,
        version: &'static str,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let faded_text_color = appearance
            .theme()
            .active_ui_text_color()
            .with_opacity(60)
            .into();
        struct StatusContent {
            text: &'static str,
            color: ColorU,
        }
        struct CallToActionContent {
            text: &'static str,
            action: MainPageAction,
        }

        let (status_content, call_to_action_content) =
            if ContextFlag::PromptForVersionUpdates.is_enabled() {
                let ansi_red: ColorU = appearance.theme().terminal_colors().bright.red.into();
                match autoupdate::get_update_state(app) {
                    AutoupdateStage::NoUpdateAvailable => (
                        Some(StatusContent {
                            text: i18n::tr("Up to date"),
                            color: faded_text_color,
                        }),
                        Some(CallToActionContent {
                            text: i18n::tr("Check for updates"),
                            action: MainPageAction::CheckForUpdate,
                        }),
                    ),
                    AutoupdateStage::CheckingForUpdate => (
                        Some(StatusContent {
                            text: i18n::tr("checking for update..."),
                            color: faded_text_color,
                        }),
                        None,
                    ),
                    AutoupdateStage::DownloadingUpdate => (
                        Some(StatusContent {
                            text: i18n::tr("downloading update..."),
                            color: faded_text_color,
                        }),
                        None,
                    ),
                    AutoupdateStage::UpdateReady { .. } => (
                        Some(StatusContent {
                            text: i18n::tr("Update available"),
                            color: ansi_red,
                        }),
                        Some(CallToActionContent {
                            text: i18n::tr("Relaunch Ferry"),
                            action: MainPageAction::Relaunch,
                        }),
                    ),
                    AutoupdateStage::Updating { .. } => (
                        Some(StatusContent {
                            text: i18n::tr("Updating..."),
                            color: faded_text_color,
                        }),
                        None,
                    ),
                    AutoupdateStage::UpdatedPendingRestart { .. } => (
                        Some(StatusContent {
                            text: i18n::tr("Installed update"),
                            color: faded_text_color,
                        }),
                        Some(CallToActionContent {
                            text: i18n::tr("Relaunch Ferry"),
                            action: MainPageAction::Relaunch,
                        }),
                    ),
                    AutoupdateStage::UnableToUpdateToNewVersion { .. } => (
                        Some(StatusContent {
                            text: i18n::tr(
                                "A new version of Ferry is available but can't be installed",
                            ),
                            color: ansi_red,
                        }),
                        Some(CallToActionContent {
                            text: i18n::tr("Update Ferry manually"),
                            // note: the handler for this action is a no-op
                            action: MainPageAction::DownloadUpdate,
                        }),
                    ),
                    AutoupdateStage::UnableToLaunchNewVersion { .. } => (
                        Some(StatusContent {
                            text: i18n::tr(
                                "A new version of Ferry is installed but can't be launched.",
                            ),
                            color: ansi_red,
                        }),
                        Some(CallToActionContent {
                            text: i18n::tr("Update Ferry manually"),
                            // note: the handler for this action is a no-op
                            action: MainPageAction::DownloadUpdate,
                        }),
                    ),
                }
            } else {
                (None, None)
            };

        let mut first_row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .with_child(
                Shrinkable::new(
                    1.0,
                    Align::new(
                        Text::new_inline(
                            i18n::tr("Version").to_string(),
                            appearance.ui_font_family(),
                            REGULAR_TEXT_FONT_SIZE,
                        )
                        .with_color(faded_text_color)
                        .finish(),
                    )
                    .left()
                    .finish(),
                )
                .finish(),
            );
        if let Some(call_to_action_content) = call_to_action_content {
            first_row.add_child(
                appearance
                    .ui_builder()
                    .link(
                        call_to_action_content.text.into(),
                        None,
                        Some(Box::new(move |ctx| {
                            ctx.dispatch_typed_action(call_to_action_content.action.clone());
                        })),
                        self.version_info_cta_link_mouse_state.clone(),
                    )
                    .soft_wrap(false)
                    .build()
                    .finish(),
            );
        }

        let mut second_row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .with_child(
                Shrinkable::new(
                    1.0,
                    Align::new(
                        Flex::row()
                            .with_cross_axis_alignment(CrossAxisAlignment::Start)
                            .with_child(
                                appearance
                                    .ui_builder()
                                    .copy_button(16., self.copy_version_button_mouse_state.clone())
                                    .build()
                                    .with_cursor(Cursor::PointingHand)
                                    .on_click(move |ctx, _, _| {
                                        ctx.dispatch_typed_action(WorkspaceAction::CopyVersion(
                                            version,
                                        ));
                                    })
                                    .finish(),
                            )
                            .with_child(
                                Container::new(
                                    Text::new_inline(
                                        version.to_string(),
                                        appearance.ui_font_family(),
                                        REGULAR_TEXT_FONT_SIZE,
                                    )
                                    .with_color(appearance.theme().active_ui_text_color().into())
                                    .finish(),
                                )
                                .with_margin_left(8.)
                                .finish(),
                            )
                            .finish(),
                    )
                    .left()
                    .finish(),
                )
                .finish(),
            );
        if let Some(status_content) = status_content {
            second_row.add_child(
                Text::new_inline(
                    status_content.text.to_string(),
                    appearance.ui_font_family(),
                    REGULAR_TEXT_FONT_SIZE,
                )
                .with_color(status_content.color)
                .finish(),
            );
        }

        let mut version_info = Flex::column();
        version_info.add_child(first_row.finish());
        version_info.add_child(
            Container::new(second_row.finish())
                .with_margin_top(5.)
                .finish(),
        );
        version_info.finish()
    }
}

impl SettingsWidget for VersionInfoWidget {
    type View = MainSettingsPageView;

    fn search_terms(&self) -> &str {
        "version update"
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        if let Some(version) = ChannelState::app_version() {
            Container::new(self.render_version_info(version, appearance, app))
                .with_margin_top(VERTICAL_MARGIN)
                .finish()
        } else {
            log::error!("Shouldn't render VersionInfoWidget without GIT_RELEASE_TAG");
            Empty::new().finish()
        }
    }
}

#[derive(Default)]
struct LogoutWidget {
    mouse_state: MouseStateHandle,
}

impl LogoutWidget {
    fn render_logout_button(&self, appearance: &Appearance) -> Box<dyn Element> {
        appearance
            .ui_builder()
            .button(ButtonVariant::Secondary, self.mouse_state.clone())
            .with_text_label(i18n::tr(LOG_OUT_TEXT).into())
            .with_style(UiComponentStyles {
                font_size: Some(14.),
                padding: Some(Coords::uniform(8.).left(32.).right(32.)),
                ..Default::default()
            })
            .build()
            .on_click(|ctx, _, _| {
                ctx.dispatch_typed_action(WorkspaceAction::LogOut);
            })
            .finish()
    }
}

/// Widget displaying IAP credential state and a refresh button. Only
/// visible on staging channels where IAP is active.
#[cfg(not(target_family = "wasm"))]
#[derive(Default)]
struct IapCredentialsWidget {
    refresh_button_mouse_state: MouseStateHandle,
}

#[cfg(not(target_family = "wasm"))]
impl SettingsWidget for IapCredentialsWidget {
    type View = MainSettingsPageView;

    fn search_terms(&self) -> &str {
        "iap staging gcloud proxy credentials"
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        // `is_enabled()` gates widget registration in `MainSettingsPageView::new`,
        // so `state()` should be `Some` here; bail out defensively though.
        let Some(state) = IapManager::as_ref(app).state() else {
            return Empty::new().finish();
        };
        let ansi_red: ColorU = appearance.theme().terminal_colors().bright.red.into();
        let disabled: ColorU = appearance.theme().disabled_ui_text_color().into();
        let active: ColorU = appearance.theme().active_ui_text_color().into();
        let (status_text, status_color): (String, ColorU) = match &state {
            IapCredentialsState::Missing => ("Not yet loaded".to_string(), disabled),
            IapCredentialsState::Refreshing { .. } => ("Refreshing…".to_string(), active),
            IapCredentialsState::Loaded(cached) => {
                let remaining = cached
                    .expires_at
                    .saturating_duration_since(instant::Instant::now());
                let mins = remaining.as_secs() / 60;
                (format!("Loaded (refreshes in ~{mins}m)"), active)
            }
            IapCredentialsState::Failed { message, .. } => (format!("Failed: {message}"), ansi_red),
            IapCredentialsState::EnvInjected { .. } => {
                ("Using injected token (WARP_IAP_TOKEN)".to_string(), active)
            }
        };

        let is_refreshing = matches!(state, IapCredentialsState::Refreshing { .. });

        let label = Align::new(
            Text::new_inline(
                "Staging IAP credentials".to_string(),
                appearance.ui_font_family(),
                REGULAR_TEXT_FONT_SIZE,
            )
            .with_color(appearance.theme().active_ui_text_color().into())
            .finish(),
        )
        .left()
        .finish();

        let status = Container::new(
            appearance
                .ui_builder()
                .paragraph(status_text)
                .with_style(UiComponentStyles {
                    font_color: Some(status_color),
                    font_size: Some(REGULAR_TEXT_FONT_SIZE),
                    ..Default::default()
                })
                .build()
                .finish(),
        )
        .with_margin_top(4.)
        .finish();

        let refresh_button = appearance
            .ui_builder()
            .button(
                ButtonVariant::Secondary,
                self.refresh_button_mouse_state.clone(),
            )
            .with_text_label(if is_refreshing {
                "Refreshing…".into()
            } else {
                "Refresh".into()
            })
            .with_style(UiComponentStyles {
                font_size: Some(12.),
                padding: Some(Coords::uniform(6.).left(16.).right(16.)),
                ..Default::default()
            })
            .build()
            .on_click(|ctx, _, _| {
                ctx.dispatch_typed_action(MainPageAction::RefreshIapCredentials);
            })
            .finish();

        let button_row = Container::new(Align::new(refresh_button).left().finish())
            .with_margin_top(8.)
            .finish();

        Container::new(
            Flex::column()
                .with_cross_axis_alignment(CrossAxisAlignment::Start)
                .with_child(label)
                .with_child(status)
                .with_child(button_row)
                .finish(),
        )
        .with_margin_top(VERTICAL_MARGIN)
        .finish()
    }
}

impl SettingsWidget for LogoutWidget {
    type View = MainSettingsPageView;

    fn search_terms(&self) -> &str {
        "sign out log out logout"
    }

    fn should_render(&self, app: &AppContext) -> bool {
        !AuthStateProvider::as_ref(app)
            .get()
            .is_anonymous_or_logged_out()
    }

    fn render(
        &self,
        _view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        Container::new(
            Align::new(self.render_logout_button(appearance))
                .left()
                .finish(),
        )
        .with_margin_top(VERTICAL_MARGIN)
        .finish()
    }
}

/// Deleting the account, after a confirmation that says what goes with it.
#[derive(Default)]
struct DeleteAccountWidget {
    open_button: MouseStateHandle,
    confirm_button: MouseStateHandle,
    cancel_button: MouseStateHandle,
}

impl SettingsWidget for DeleteAccountWidget {
    type View = MainSettingsPageView;

    fn search_terms(&self) -> &str {
        "delete account remove data privacy"
    }

    fn should_render(&self, app: &AppContext) -> bool {
        !AuthStateProvider::as_ref(app)
            .get()
            .is_anonymous_or_logged_out()
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        _app: &AppContext,
    ) -> Box<dyn Element> {
        if !view.delete_account_form.is_open() {
            return Container::new(
                Align::new(account_button(
                    ButtonVariant::Text,
                    "Delete account…",
                    &self.open_button,
                    MainPageAction::ShowDeleteAccountConfirmation,
                    appearance,
                ))
                .left()
                .finish(),
            )
            .with_margin_top(VERTICAL_MARGIN)
            .finish();
        }

        let mut form = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Start)
            .with_child(
                Text::new_inline(
                    i18n::tr("Delete your account?").to_owned(),
                    appearance.ui_font_family(),
                    14.,
                )
                .with_color(appearance.theme().active_ui_text_color().into())
                .finish(),
            )
            .with_child(
                Container::new(
                    appearance
                        .ui_builder()
                        .paragraph(i18n::tr(DELETE_ACCOUNT_EXPLANATION).to_owned())
                        .build()
                        .finish(),
                )
                .with_margin_top(8.)
                .finish(),
            );
        if let Some(error) = view.delete_account_form.error() {
            form.add_child(account_form_error(error, appearance));
        }

        let is_submitting = view.delete_account_form.is_submitting();
        let mut buttons = Flex::row().with_child(account_button(
            ButtonVariant::Error,
            if is_submitting {
                "Deleting account…"
            } else {
                "Delete account"
            },
            &self.confirm_button,
            MainPageAction::ConfirmDeleteAccount,
            appearance,
        ));
        if !is_submitting {
            buttons.add_child(
                Container::new(account_button(
                    ButtonVariant::Secondary,
                    "Cancel",
                    &self.cancel_button,
                    MainPageAction::CancelDeleteAccount,
                    appearance,
                ))
                .with_margin_left(8.)
                .finish(),
            );
        }
        form.add_child(
            Container::new(buttons.finish())
                .with_margin_top(12.)
                .finish(),
        );

        Container::new(form.finish())
            .with_margin_top(VERTICAL_MARGIN)
            .finish()
    }
}

const DELETE_ACCOUNT_EXPLANATION: &str = "This permanently deletes your Ferry account and everything stored with it: your list of devices, phone pairings, clipboard files and shared sessions. It can't be undone. Keys of paired phones stay in ~/.ssh/authorized_keys on your computers until you remove them.";

impl SettingsPageMeta for MainSettingsPageView {
    fn section() -> SettingsSection {
        SettingsSection::Account
    }

    fn should_render(&self, _ctx: &AppContext) -> bool {
        true
    }

    fn update_filter(&mut self, query: &str, ctx: &mut ViewContext<Self>) -> MatchData {
        self.page.update_filter(query, ctx)
    }

    fn scroll_to_widget(&mut self, widget_id: &'static str) {
        self.page.scroll_to_widget(widget_id)
    }

    fn clear_highlighted_widget(&mut self) {
        self.page.clear_highlighted_widget();
    }
}

impl From<ViewHandle<MainSettingsPageView>> for SettingsPageViewHandle {
    fn from(view_handle: ViewHandle<MainSettingsPageView>) -> Self {
        SettingsPageViewHandle::Main(view_handle)
    }
}

#[cfg(test)]
#[path = "main_page_tests.rs"]
mod tests;
