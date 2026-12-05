use std::result::Result as StdResult;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use instant::Duration;
use settings::Setting as _;
#[cfg(target_family = "wasm")]
use url::Url;
use uuid::Uuid;
use warp_core::channel::ChannelState;
use warp_core::features::FeatureFlag;
use warp_graphql::mutations::create_anonymous_user::{
    AnonymousUserType, CreateAnonymousUserResult,
};
use warp_server_auth::user::persistence::PersistedUser;
use warpui::r#async::Timer;
use warpui::{Entity, ModelContext, SingletonEntity, UpdateModel};

use super::auth_state::{AuthState, PersistAction};
use super::auth_view_modal::{AuthRedirectPayload, AuthViewVariant};
use super::credentials::{Credentials, FirebaseToken, LoginToken};
use super::user::{FirebaseAuthTokens, User};
use super::user_properties::UserProperties;
use super::{AuthStateProvider, UserUid};
use crate::autoupdate::AutoupdateState;
use crate::persistence::ModelEvent;
use crate::server::cloud_objects::update_manager::UpdateManager;
use crate::server::graphql::get_user_facing_error_message;
use crate::server::server_api::auth::{
    new_oauth_pkce_pair, oauth_authorize_url, AccountAuthError, AccountLogin, AccountUpdate,
    AnonymousUserCreationError, AuthClient, EmailCodeKind, FetchUserResult, OAuthCallback,
    OAuthCallbackListener, OAuthProvider, OAuthWaitError, SignUpOutcome, UserAuthenticationError,
    MAX_DISPLAY_NAME_LENGTH, MIN_PASSWORD_LENGTH,
};
use crate::server::server_api::{ServerApi, ServerApiProvider};
use crate::settings::cloud_preferences_syncer::CloudPreferencesSyncer;
use crate::settings::initializer::SettingsInitializer;
use crate::settings::PrivacySettings;
use crate::terminal::general_settings::GeneralSettings;
use crate::terminal::shared_session::manager::Manager as SharedSessionManager;
#[cfg(target_family = "wasm")]
use crate::uri::browser_url_handler::{parse_current_url, update_browser_url};
use crate::workspaces::team_tester::TeamTesterStatus;
use crate::{
    persistence, report_error, report_if_error, send_telemetry_from_ctx,
    GlobalResourceHandlesProvider, TelemetryEvent,
};

#[derive(Debug)]
pub enum AuthManagerEvent {
    /// Successfully authenticated a user with no errors.
    AuthComplete,
    /// Failed to authenticate a user, due to a particular `UserAuthenticationError`.
    AuthFailed(UserAuthenticationError),
    /// Failed to create an anonymous user.
    CreateAnonymousUserFailed,
    /// The user chose to skip login entirely (no Firebase user created).
    SkippedLogin,
    /// The user now needs to reauthenticate. If the user needs to reauth, an `AuthFailed`
    /// event might be triggered instead, but there are some code paths where we don't
    /// refresh the entire user, only their token, which is when this event might be emitted.
    NeedsReauth,
    /// The user is anonymous and has attempted to access a login-gated feature or link.
    AttemptedLoginGatedFeature {
        auth_view_variant: AuthViewVariant,
    },
    // The current user is anonymous and the client has received a browser intent to sign in with a different Warp account.
    // Holds an auth payload from the received browser intent.
    LoginOverrideDetected(AuthRedirectPayload),
    /// Signing in or creating an account with an email address and password failed.
    /// `message` is ready to be shown to the user.
    PasswordAuthFailed {
        message: String,
    },
    /// The account with this email address has to be confirmed with the code that was
    /// emailed to it before the user can sign in. Emitted after creating an account, and
    /// after trying to sign in to one that was never confirmed.
    SignUpConfirmationRequired {
        email: String,
    },
    /// Another confirmation code was requested for the account with this email address.
    SignUpCodeResent,
    /// A password reset code was requested for this email address. Emitted whether or not
    /// the address belongs to an account, so that it can't be used to find out.
    PasswordResetCodeRequested {
        email: String,
    },
    /// The signed-in account's password or display name was changed.
    AccountUpdated(AccountChange),
    /// Changing the signed-in account failed. `message` is ready to be shown to the user.
    AccountUpdateFailed {
        change: AccountChange,
        message: String,
    },
}

/// Something about the signed-in account that the user can change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountChange {
    Password,
    DisplayName,
}

/// A password reset whose code was accepted, but whose new password has not been set yet,
/// for example because the backend found it too weak. The code can't be used again, so the
/// session it was exchanged for is kept for the next attempt.
struct PendingPasswordReset {
    email: String,
    login: AccountLogin,
}

/// What to do after the account session could not be refreshed.
#[derive(Debug, PartialEq, Eq)]
enum RefreshFailureAction {
    /// The backend ended the session or the account is gone: the user has to sign in again.
    Reauthenticate,
    /// The backend could not be reached or was busy: the user stays signed in, and the
    /// refresh is tried again after this long.
    RetryAfter(Duration),
}

/// The pause before the first retry of a failed session refresh. It doubles with each
/// further failure, up to [`MAX_REFRESH_RETRY_DELAY`].
const FIRST_REFRESH_RETRY_DELAY: Duration = Duration::from_secs(5);
const MAX_REFRESH_RETRY_DELAY: Duration = Duration::from_secs(10 * 60);

/// Decides what a failed refresh of the account session means. `failed_attempts` counts the
/// failures in a row before this one.
fn refresh_failure_action(
    error: &UserAuthenticationError,
    failed_attempts: u32,
) -> RefreshFailureAction {
    match error {
        UserAuthenticationError::DeniedAccessToken(_)
        | UserAuthenticationError::UserAccountDisabled(_) => RefreshFailureAction::Reauthenticate,
        // A network that is down or a proxy that answers 503 says nothing about the
        // session. Signing the user out for it would throw away a session that is fine.
        UserAuthenticationError::Unexpected(_)
        | UserAuthenticationError::InvalidStateParameter
        | UserAuthenticationError::MissingStateParameter => {
            let delay = FIRST_REFRESH_RETRY_DELAY
                .saturating_mul(2u32.saturating_pow(failed_attempts.min(16)))
                .min(MAX_REFRESH_RETRY_DELAY);
            RefreshFailureAction::RetryAfter(delay)
        }
    }
}

pub type LoginGatedFeature = &'static str;

type URLConstructorCallback = Box<dyn FnOnce(Option<&str>) -> String>;

/// AuthManager is a singleton model which manages the currently logged-in user's state.
/// If you need to access the state, use `AuthStateProvider`.
pub struct AuthManager {
    auth_state: Arc<AuthState>,
    server_api: Arc<ServerApi>,
    auth_client: Arc<dyn AuthClient>,
    /// A generated state token that the web app must provide back to the client.
    pending_auth_state: Option<String>,
    pending_password_reset: Option<PendingPasswordReset>,
    /// How often in a row refreshing the account session has failed for a reason that is
    /// worth retrying.
    failed_account_refreshes: u32,
    /// Identifies the retry that is currently scheduled. A retry that wakes up to find
    /// another number here was superseded, for example by a successful refresh.
    account_refresh_retry: u64,
    /// Set while the startup refresh of the account session has not succeeded yet. Whatever
    /// refresh succeeds first, the startup one, one of its retries or one made because a
    /// token was needed, completes the sign-in.
    account_sign_in_pending: bool,
    /// Stops the sign-in with Google or GitHub that is waiting for the browser, if any.
    browser_sign_in_cancel: Option<Arc<AtomicBool>>,
    /// Identifies the latest sign-in in the browser. One that finishes to find another
    /// number here was cancelled or superseded, and its outcome is dropped.
    browser_sign_in_attempt: u64,
}

/// How long a sign-in with Google or GitHub waits for the browser to come back.
const BROWSER_SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Why a sign-in in the browser did not produce a session.
enum BrowserSignInFailure {
    /// The user started another sign-in or cancelled this one.
    Cancelled,
    /// The browser never came back.
    TimedOut,
    /// The provider or the account service refused, or could not be reached.
    Account(AccountAuthError),
}

impl AuthManager {
    /// Creates a new instance of the AuthManager. The auth state must already be initialized through
    /// [`AuthStateProvider`].
    pub fn new(
        server_api: Arc<ServerApi>,
        auth_client: Arc<dyn AuthClient>,
        ctx: &mut ModelContext<Self>,
    ) -> Self {
        let auth_state = AuthStateProvider::as_ref(ctx).get().clone();

        Self {
            auth_state,
            server_api,
            auth_client,
            pending_auth_state: None,
            pending_password_reset: None,
            failed_account_refreshes: 0,
            account_refresh_retry: 0,
            account_sign_in_pending: false,
            browser_sign_in_cancel: None,
            browser_sign_in_attempt: 0,
        }
    }

    #[cfg(test)]
    pub fn new_for_test(ctx: &mut ModelContext<Self>) -> Self {
        use crate::server::server_api::ServerApiProvider;

        let server_api_provider = ServerApiProvider::as_ref(ctx);
        let server_api = server_api_provider.get();
        let auth_client = server_api_provider.get_auth_client();
        let auth_state = AuthStateProvider::as_ref(ctx).get().clone();

        Self {
            auth_state,
            server_api,
            auth_client,
            pending_auth_state: None,
            pending_password_reset: None,
            failed_account_refreshes: 0,
            account_refresh_retry: 0,
            account_sign_in_pending: false,
            browser_sign_in_cancel: None,
            browser_sign_in_attempt: 0,
        }
    }

    /// Fetches and ultimately sets the user's auth state from an auth payload.
    /// Typically, this function is triggered when a user clicks the intent link from their browser
    /// back to Warp after login (or pastes the URL in the app).
    pub fn initialize_user_from_auth_payload(
        &mut self,
        auth_payload: AuthRedirectPayload,
        enforce_state_validation: bool,
        ctx: &mut ModelContext<Self>,
    ) {
        let AuthRedirectPayload {
            refresh_token,
            user_uid,
            deleted_anonymous_user,
            state,
        } = auth_payload.clone();

        if let Some(received_state) = &state {
            if !self.consume_auth_state(received_state) {
                if self.should_silently_ignore_stale_redirect(&user_uid) {
                    log::info!(
                        "Dropping auth redirect with stale state for already-logged-in user"
                    );
                    return;
                }
                ctx.emit(AuthManagerEvent::AuthFailed(
                    UserAuthenticationError::InvalidStateParameter,
                ));
                return;
            }
        } else if enforce_state_validation {
            if self.should_silently_ignore_stale_redirect(&user_uid) {
                log::info!("Dropping auth redirect without state for already-logged-in user");
                return;
            }
            ctx.emit(AuthManagerEvent::AuthFailed(
                UserAuthenticationError::MissingStateParameter,
            ));
            return;
        }

        let auth_client = self.auth_client.clone();

        if self.auth_state.is_user_anonymous().unwrap_or_default() {
            let incoming_user_matches_current_user = match user_uid {
                None => false,
                Some(incoming_user_uid) => self
                    .auth_state
                    .user_id()
                    .map(|current_user_uid| current_user_uid == incoming_user_uid)
                    .unwrap_or_default(),
            };
            if !incoming_user_matches_current_user && !deleted_anonymous_user.unwrap_or_default() {
                ctx.emit(AuthManagerEvent::LoginOverrideDetected(auth_payload));
                return;
            }
            send_telemetry_from_ctx!(TelemetryEvent::AnonymousUserLinkedFromBrowser, ctx);
        }

        let _ = ctx.spawn(
            async move {
                auth_client
                    .fetch_user(
                        LoginToken::Firebase(FirebaseToken::Refresh(refresh_token)),
                        false, /* for_refresh */
                    )
                    .await
            },
            Self::on_user_fetched,
        );
    }

    pub fn resume_interrupted_auth_payload(
        &mut self,
        auth_payload: AuthRedirectPayload,
        ctx: &mut ModelContext<Self>,
    ) {
        let AuthRedirectPayload {
            refresh_token,
            user_uid: _,
            deleted_anonymous_user: _,
            state: _,
        } = auth_payload;

        let auth_client = self.auth_client.clone();

        let _ = ctx.spawn(
            async move {
                auth_client
                    .fetch_user(
                        LoginToken::Firebase(FirebaseToken::Refresh(refresh_token)),
                        false, /* for_refresh */
                    )
                    .await
            },
            Self::on_user_fetched,
        );
    }

    #[cfg(target_family = "wasm")]
    pub fn initialize_user_from_session_cookie(&self, ctx: &mut ModelContext<Self>) {
        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move {
                auth_client
                    .fetch_user(LoginToken::SessionCookie, false)
                    .await
            },
            Self::on_user_fetched,
        );
    }

    /// Refreshes the user's auth state using their existing credentials.
    pub fn refresh_user(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(credentials) = self.auth_state.credentials() else {
            log::warn!("Attempted to refresh user without credentials");
            return;
        };

        let Some(token) = credentials.login_token() else {
            log::info!("Attempted to refresh a user with no login token, skipping");
            return;
        };

        match token {
            LoginToken::Supabase(_) => {
                self.account_sign_in_pending = true;
                self.refresh_account_session(ctx);
            }
            token @ (LoginToken::Firebase(_)
            | LoginToken::ApiKey(_)
            | LoginToken::SessionCookie) => {
                let auth_client = self.auth_client.clone();
                let _ = ctx.spawn(
                    async move { auth_client.fetch_user(token, true).await },
                    Self::on_user_fetched,
                );
            }
        }
    }

    /// Refreshes the session with the account backend, to find out whether it is still good
    /// and to pick up the account's current profile.
    fn refresh_account_session(&mut self, ctx: &mut ModelContext<Self>) {
        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move { auth_client.refresh_account_session().await },
            Self::on_account_session_refresh_finished,
        );
    }

    fn on_account_session_refresh_finished(
        &mut self,
        result: StdResult<(), UserAuthenticationError>,
        ctx: &mut ModelContext<Self>,
    ) {
        let error = match result {
            Ok(()) => {
                // The new tokens and profile are applied by
                // `Self::on_account_session_refreshed`.
                self.finish_pending_account_sign_in(ctx);
                return;
            }
            Err(error) => error,
        };
        if self
            .auth_state
            .credentials()
            .and_then(|c| c.as_supabase().cloned())
            .is_none()
        {
            // The user logged out while the refresh was under way.
            return;
        }

        match refresh_failure_action(&error, self.failed_account_refreshes) {
            RefreshFailureAction::Reauthenticate => {
                log::info!("The account session can no longer be refreshed: {error:#}");
                self.set_needs_reauth(true, ctx);
            }
            RefreshFailureAction::RetryAfter(delay) => {
                log::warn!(
                    "Could not refresh the account session, trying again in {}s: {error:#}",
                    delay.as_secs()
                );
                self.failed_account_refreshes += 1;
                self.account_refresh_retry += 1;
                let retry = self.account_refresh_retry;
                let _ = ctx.spawn(
                    async move {
                        let _ = Timer::after(delay).await;
                    },
                    move |me, _, ctx| {
                        let is_signed_in = me
                            .auth_state
                            .credentials()
                            .is_some_and(|credentials| credentials.as_supabase().is_some());
                        if me.account_refresh_retry == retry
                            && is_signed_in
                            && !me.auth_state.needs_reauth()
                        {
                            me.refresh_account_session(ctx);
                        }
                    },
                );
            }
        }
    }

    /// Applies what a refresh of the account session brought: the tokens are already in
    /// the auth state, so this stores them, since the refresh token was replaced and the
    /// old one no longer works, together with the account's current profile.
    pub fn on_account_session_refreshed(&mut self, user: User, ctx: &mut ModelContext<Self>) {
        if self.auth_state.user_id() != Some(user.local_id) {
            // The user logged out or switched accounts in the meantime.
            return;
        }
        self.auth_state.set_user(Some(user));
        self.persist(ctx);
        self.set_needs_reauth(false, ctx);
        // Whatever retry was scheduled is no longer needed.
        self.failed_account_refreshes = 0;
        self.account_refresh_retry += 1;
        self.finish_pending_account_sign_in(ctx);
    }

    /// Completes the sign-in at startup once the account session has been refreshed, if
    /// that has not happened yet.
    fn finish_pending_account_sign_in(&mut self, ctx: &mut ModelContext<Self>) {
        if std::mem::take(&mut self.account_sign_in_pending) {
            self.finish_account_sign_in(true, ctx);
        }
    }

    /// Signs in to an account with an email address and password. Emits
    /// [`AuthManagerEvent::AuthComplete`], [`AuthManagerEvent::SignUpConfirmationRequired`]
    /// if the account's email address was never confirmed, or
    /// [`AuthManagerEvent::PasswordAuthFailed`].
    pub fn sign_in_with_password(
        &self,
        email: String,
        password: String,
        ctx: &mut ModelContext<Self>,
    ) {
        let auth_client = self.auth_client.clone();
        let email_for_event = email.clone();
        let _ = ctx.spawn(
            async move { auth_client.sign_in_with_password(email, password).await },
            move |me, result, ctx| match result {
                Ok(login) => me.on_account_login(login, false, ctx),
                Err(error) if error.code() == Some("email_not_confirmed") => {
                    ctx.emit(AuthManagerEvent::SignUpConfirmationRequired {
                        email: email_for_event,
                    });
                }
                Err(error) => Self::on_password_auth_failed(error, ctx),
            },
        );
    }

    /// Signs in with Google or GitHub: opens the provider's sign-in page in the browser and
    /// waits for the browser to come back to a port on the loopback interface. An account
    /// is created on the first sign-in, or linked to the account with the same verified
    /// email address. Emits [`AuthManagerEvent::AuthComplete`] or
    /// [`AuthManagerEvent::PasswordAuthFailed`]; nothing if the sign-in is cancelled with
    /// [`Self::cancel_browser_sign_in`] or replaced by another one.
    pub fn sign_in_with_browser(&mut self, provider: OAuthProvider, ctx: &mut ModelContext<Self>) {
        self.cancel_browser_sign_in();

        let listener = match OAuthCallbackListener::bind() {
            Ok(listener) => listener,
            Err(error) => {
                log::warn!("Could not listen for the sign-in in the browser: {error}");
                ctx.emit(AuthManagerEvent::PasswordAuthFailed {
                    message: i18n::tr("Could not start signing in in the browser.").to_owned(),
                });
                return;
            }
        };
        let (code_challenge, code_verifier) = new_oauth_pkce_pair();
        let url = oauth_authorize_url(provider, &listener.redirect_uri(), &code_challenge);

        let cancel = Arc::new(AtomicBool::new(false));
        self.browser_sign_in_cancel = Some(cancel.clone());
        let attempt = self.browser_sign_in_attempt;
        log::info!("Signing in with {} in the browser", provider.display_name());
        ctx.open_url(&url);

        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move {
                let callback =
                    blocking::unblock(move || listener.wait(BROWSER_SIGN_IN_TIMEOUT, &cancel))
                        .await;
                match callback {
                    Ok(OAuthCallback::Code(code)) => auth_client
                        .exchange_oauth_code(code, code_verifier)
                        .await
                        .map_err(BrowserSignInFailure::Account),
                    Ok(OAuthCallback::Error { code, description }) => {
                        Err(BrowserSignInFailure::Account(AccountAuthError::Rejected {
                            code,
                            message: description,
                        }))
                    }
                    Err(OAuthWaitError::Cancelled) => Err(BrowserSignInFailure::Cancelled),
                    Err(OAuthWaitError::TimedOut) => Err(BrowserSignInFailure::TimedOut),
                    Err(OAuthWaitError::Io(error)) => Err(BrowserSignInFailure::Account(
                        AccountAuthError::Unexpected(anyhow!(error)),
                    )),
                }
            },
            move |me, result, ctx| {
                if me.browser_sign_in_attempt != attempt {
                    return;
                }
                me.browser_sign_in_cancel = None;
                let message = match result {
                    Ok(login) => return me.on_account_login(login, false, ctx),
                    Err(BrowserSignInFailure::Cancelled) => return,
                    Err(BrowserSignInFailure::TimedOut) => {
                        i18n::tr("Signing in in the browser took too long. Please try again.")
                            .to_owned()
                    }
                    Err(BrowserSignInFailure::Account(error)) => {
                        log::warn!("Signing in in the browser failed: {error:#}");
                        browser_sign_in_error_message(&error)
                    }
                };
                ctx.emit(AuthManagerEvent::PasswordAuthFailed { message });
            },
        );
    }

    /// Stops waiting for the browser to come back from signing in with a provider.
    pub fn cancel_browser_sign_in(&mut self) {
        if let Some(cancel) = self.browser_sign_in_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.browser_sign_in_attempt += 1;
    }

    /// Creates an account with an email address and password. Emits
    /// [`AuthManagerEvent::AuthComplete`] if the user is signed in right away,
    /// [`AuthManagerEvent::SignUpConfirmationRequired`] if they have to confirm their email
    /// address first, or [`AuthManagerEvent::PasswordAuthFailed`].
    pub fn sign_up_with_password(
        &self,
        email: String,
        password: String,
        ctx: &mut ModelContext<Self>,
    ) {
        if password.chars().count() < MIN_PASSWORD_LENGTH {
            Self::on_password_auth_failed(weak_password_error(), ctx);
            return;
        }
        let auth_client = self.auth_client.clone();
        let email_for_event = email.clone();
        let _ = ctx.spawn(
            async move { auth_client.sign_up_with_password(email, password).await },
            move |me, result, ctx| match result {
                Ok(SignUpOutcome::SignedIn(login)) => me.on_account_login(*login, false, ctx),
                Ok(SignUpOutcome::ConfirmationRequired) => {
                    ctx.emit(AuthManagerEvent::SignUpConfirmationRequired {
                        email: email_for_event,
                    });
                }
                Err(error) => Self::on_password_auth_failed(error, ctx),
            },
        );
    }

    /// Finishes creating an account with the code that was emailed to `email`, which signs
    /// the user in. Emits [`AuthManagerEvent::AuthComplete`] or
    /// [`AuthManagerEvent::PasswordAuthFailed`].
    pub fn confirm_sign_up(&self, email: String, code: String, ctx: &mut ModelContext<Self>) {
        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move {
                auth_client
                    .verify_email_code(EmailCodeKind::SignUp, email, code)
                    .await
            },
            |me, result, ctx| match result {
                Ok(login) => me.on_account_login(login, false, ctx),
                Err(error) => Self::on_password_auth_failed(error, ctx),
            },
        );
    }

    /// Asks for another confirmation code for the account that was created with `email`.
    /// Emits [`AuthManagerEvent::SignUpCodeResent`] or
    /// [`AuthManagerEvent::PasswordAuthFailed`].
    pub fn resend_sign_up_code(&self, email: String, ctx: &mut ModelContext<Self>) {
        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move { auth_client.resend_sign_up_code(email).await },
            |_, result, ctx| match result {
                Ok(()) => ctx.emit(AuthManagerEvent::SignUpCodeResent),
                Err(error) => Self::on_password_auth_failed(error, ctx),
            },
        );
    }

    /// Asks for a password reset code to be emailed to `email`. Emits
    /// [`AuthManagerEvent::PasswordResetCodeRequested`] whether or not an account with that
    /// address exists, or [`AuthManagerEvent::PasswordAuthFailed`] if the request could not
    /// be made at all.
    pub fn request_password_reset(&mut self, email: String, ctx: &mut ModelContext<Self>) {
        // A new code makes a reset that was under way with an earlier one moot.
        self.cancel_password_reset(ctx);
        let auth_client = self.auth_client.clone();
        let email_for_event = email.clone();
        let _ = ctx.spawn(
            async move { auth_client.request_password_recovery(email).await },
            move |_, result, ctx| match result {
                Ok(()) => ctx.emit(AuthManagerEvent::PasswordResetCodeRequested {
                    email: email_for_event,
                }),
                Err(error) if reveals_nothing_about_accounts(&error) => {
                    Self::on_password_auth_failed(error, ctx)
                }
                Err(error) => {
                    // Whatever went wrong may depend on whether the address has an
                    // account, so the user is told the same as when it worked.
                    log::warn!("Requesting a password reset code failed: {error:#}");
                    ctx.emit(AuthManagerEvent::PasswordResetCodeRequested {
                        email: email_for_event,
                    });
                }
            },
        );
    }

    /// Sets a new password for the account with `email`, proving ownership with the reset
    /// code that was emailed to it, and signs the user in. Emits
    /// [`AuthManagerEvent::AuthComplete`] or [`AuthManagerEvent::PasswordAuthFailed`].
    pub fn reset_password(
        &mut self,
        email: String,
        code: String,
        new_password: String,
        ctx: &mut ModelContext<Self>,
    ) {
        // Checked before the code is spent: a code works once.
        if new_password.chars().count() < MIN_PASSWORD_LENGTH {
            Self::on_password_auth_failed(weak_password_error(), ctx);
            return;
        }

        let verified = match self.pending_password_reset.take() {
            Some(pending) if pending.email == email => Some(pending.login),
            Some(pending) => {
                self.end_account_session(pending.login.tokens, ctx);
                None
            }
            None => None,
        };
        let auth_client = self.auth_client.clone();
        let email_for_callback = email.clone();
        let _ = ctx.spawn(
            async move {
                let login = match verified {
                    Some(login) => login,
                    None => auth_client
                        .verify_email_code(EmailCodeKind::Recovery, email, code)
                        .await
                        .map_err(|error| (None, error))?,
                };
                let update = AccountUpdate {
                    password: Some(new_password),
                    ..Default::default()
                };
                match auth_client
                    .update_account(login.tokens.id_token.clone(), update)
                    .await
                {
                    Ok(user) => Ok(AccountLogin {
                        user,
                        tokens: login.tokens,
                    }),
                    Err(error) => Err((Some(login), error)),
                }
            },
            move |me, result, ctx| match result {
                Ok(login) => me.on_account_login(login, false, ctx),
                Err((verified, error)) => {
                    if let Some(login) = verified {
                        if error.is_definitive_for_session() {
                            // The session the code was exchanged for has expired, so the
                            // user needs a new code.
                            Self::on_password_auth_failed(expired_code_error(), ctx);
                            return;
                        }
                        me.pending_password_reset = Some(PendingPasswordReset {
                            email: email_for_callback,
                            login,
                        });
                    }
                    Self::on_password_auth_failed(error, ctx);
                }
            },
        );
    }

    /// Abandons a password reset whose code was already accepted.
    pub fn cancel_password_reset(&mut self, ctx: &mut ModelContext<Self>) {
        if let Some(pending) = self.pending_password_reset.take() {
            self.end_account_session(pending.login.tokens, ctx);
        }
    }

    /// Changes the password of the signed-in account. The current password is checked by
    /// signing in with it, and the session that comes out of that replaces the current
    /// one: changing the password ends every other session of the account, including the
    /// one this app was using. Emits [`AuthManagerEvent::AccountUpdated`] or
    /// [`AuthManagerEvent::AccountUpdateFailed`].
    pub fn change_password(
        &self,
        current_password: String,
        new_password: String,
        ctx: &mut ModelContext<Self>,
    ) {
        let fail = |message: &'static str, ctx: &mut ModelContext<Self>| {
            ctx.emit(AuthManagerEvent::AccountUpdateFailed {
                change: AccountChange::Password,
                message: i18n::tr(message).to_owned(),
            });
        };
        let account = self
            .auth_state
            .credentials()
            .and_then(|credentials| credentials.as_supabase().cloned())
            .zip(self.auth_state.user_id())
            .zip(
                self.auth_state
                    .user_email()
                    .filter(|email| !email.is_empty()),
            );
        let Some(((previous_tokens, user_id), email)) = account else {
            fail("Sign in to change your password.", ctx);
            return;
        };
        if new_password.chars().count() < MIN_PASSWORD_LENGTH {
            fail(WEAK_PASSWORD_MESSAGE, ctx);
            return;
        }
        if new_password == current_password {
            fail(SAME_PASSWORD_MESSAGE, ctx);
            return;
        }

        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move {
                let login = auth_client
                    .sign_in_with_password(email, current_password.clone())
                    .await
                    .map_err(PasswordChangeError::CurrentPassword)?;
                let result = if login.user.local_id == user_id {
                    let update = AccountUpdate {
                        password: Some(new_password),
                        current_password: Some(current_password),
                        display_name: None,
                    };
                    auth_client
                        .update_account(login.tokens.id_token.clone(), update)
                        .await
                } else {
                    Err(AccountAuthError::Unexpected(anyhow!(
                        "signed in to a different account than the current one"
                    )))
                };
                match result {
                    Ok(user) => Ok(AccountLogin {
                        user,
                        tokens: login.tokens,
                    }),
                    Err(error) => {
                        // The session that only existed to check the password is not
                        // needed any more.
                        let _ = auth_client.sign_out_account(login.tokens).await;
                        Err(PasswordChangeError::Update(error))
                    }
                }
            },
            move |me, result, ctx| match result {
                Ok(login) => {
                    if me.auth_state.user_id() != Some(user_id) {
                        // The user logged out while the request was under way.
                        me.end_account_session(login.tokens, ctx);
                        return;
                    }
                    let AccountLogin { user, tokens } = login;
                    me.set_and_persist(Some(user), Some(Credentials::Supabase(tokens)), ctx);
                    me.set_needs_reauth(false, ctx);
                    // The backend ends the account's other sessions when the password
                    // changes. Should it not have, the one that was replaced ends here.
                    me.end_account_session(previous_tokens, ctx);
                    ctx.emit(AuthManagerEvent::AccountUpdated(AccountChange::Password));
                }
                Err(error) => {
                    let message = match &error {
                        PasswordChangeError::CurrentPassword(error)
                            if error.code() == Some("invalid_credentials") =>
                        {
                            i18n::tr("Your current password is incorrect.").to_owned()
                        }
                        PasswordChangeError::CurrentPassword(error)
                        | PasswordChangeError::Update(error) => {
                            log::warn!("Changing the password failed: {error:#}");
                            password_auth_error_message(error)
                        }
                    };
                    ctx.emit(AuthManagerEvent::AccountUpdateFailed {
                        change: AccountChange::Password,
                        message,
                    });
                }
            },
        );
    }

    /// Changes the name under which the signed-in account appears, among other places to
    /// the other participants of a shared session. An empty name falls back to the part of
    /// the email address before the `@`. Emits [`AuthManagerEvent::AccountUpdated`] or
    /// [`AuthManagerEvent::AccountUpdateFailed`].
    pub fn set_display_name(&self, display_name: String, ctx: &mut ModelContext<Self>) {
        let display_name = display_name.trim().to_owned();
        if display_name.chars().count() > MAX_DISPLAY_NAME_LENGTH {
            ctx.emit(AuthManagerEvent::AccountUpdateFailed {
                change: AccountChange::DisplayName,
                message: i18n::tr!(
                    "A display name can have at most {max} characters.",
                    max = MAX_DISPLAY_NAME_LENGTH
                ),
            });
            return;
        }

        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move {
                let access_token = auth_client
                    .account_access_token()
                    .await
                    .map_err(AccountAuthError::Unexpected)?;
                let update = AccountUpdate {
                    display_name: Some(display_name),
                    ..Default::default()
                };
                auth_client.update_account(access_token, update).await
            },
            |me, result, ctx| match result {
                Ok(user) => {
                    if me.auth_state.user_id() != Some(user.local_id) {
                        return;
                    }
                    me.auth_state.set_user(Some(user));
                    me.persist(ctx);
                    ctx.emit(AuthManagerEvent::AccountUpdated(AccountChange::DisplayName));
                }
                Err(error) => {
                    log::warn!("Changing the display name failed: {error:#}");
                    ctx.emit(AuthManagerEvent::AccountUpdateFailed {
                        change: AccountChange::DisplayName,
                        message: password_auth_error_message(&error),
                    });
                }
            },
        );
    }

    /// Ends a session on the account backend so that its tokens stop working. Best effort:
    /// it can't be done while offline.
    fn end_account_session(&self, tokens: FirebaseAuthTokens, ctx: &mut ModelContext<Self>) {
        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move { auth_client.sign_out_account(tokens).await },
            |_, result, _| {
                if let Err(error) = result {
                    log::warn!("Failed to end the account session: {error:#}");
                }
            },
        );
    }

    fn on_password_auth_failed(error: AccountAuthError, ctx: &mut ModelContext<Self>) {
        log::warn!("Password authentication failed: {error:#}");
        ctx.emit(AuthManagerEvent::PasswordAuthFailed {
            message: password_auth_error_message(&error),
        });
    }

    /// Applies a session with the account backend: the counterpart of [`Self::on_user_fetched`]
    /// for accounts that do not live on warp-server. None of warp-server's per-user services
    /// (teams, cloud objects, synced settings, usage) are started, since it does not know
    /// these accounts.
    fn on_account_login(
        &mut self,
        login: AccountLogin,
        from_refresh: bool,
        ctx: &mut ModelContext<Self>,
    ) {
        // Signing in settles a password reset that was left half done.
        self.cancel_password_reset(ctx);
        let AccountLogin { user, tokens } = login;
        self.set_and_persist(Some(user), Some(Credentials::Supabase(tokens)), ctx);
        self.set_needs_reauth(false, ctx);
        self.failed_account_refreshes = 0;
        self.account_refresh_retry += 1;
        self.account_sign_in_pending = false;
        self.finish_account_sign_in(from_refresh, ctx);
    }

    /// What follows once the account session is in place, after signing in and after
    /// refreshing the session at startup.
    fn finish_account_sign_in(&mut self, from_refresh: bool, ctx: &mut ModelContext<Self>) {
        if !from_refresh {
            GeneralSettings::handle(ctx).update(ctx, |settings, ctx| {
                report_if_error!(settings.did_non_anonymous_user_log_in.set_value(true, ctx));
            });

            // The user may have changed, so shared sessions have to be joined again as them.
            SharedSessionManager::handle(ctx).update(ctx, |manager, ctx| {
                manager.stop_all_shared_sessions(ctx);
                manager.rejoin_all_shared_sessions(ctx);
            });
        }

        let global_resource_handles = GlobalResourceHandlesProvider::as_ref(ctx).get().clone();
        // Reconstruct the database if logging out removed it.
        persistence::reconstruct(&global_resource_handles.model_event_sender);
        if let Some(model_event_sender) = &global_resource_handles.model_event_sender {
            if let Err(e) = model_event_sender.send(ModelEvent::UpsertCurrentUserInformation {
                user_information: PersistedCurrentUserInformation {
                    email: self.auth_state.user_email().unwrap_or_default(),
                },
            }) {
                log::error!("Error persisting user information to database: {e:?}");
            };
        }

        ctx.emit(AuthManagerEvent::AuthComplete);
    }

    /// Callback for handling a successful fetch of a user from warp-server and Firebase.
    /// This does the heavy-lifting of setting up all components of the application that depend
    /// on a user's authenticated state, and emits events to subscribers that let them know
    /// an auth event has occurred.
    fn on_user_fetched(
        &mut self,
        fetch_user_result: StdResult<FetchUserResult, UserAuthenticationError>,
        ctx: &mut ModelContext<Self>,
    ) {
        match fetch_user_result {
            Ok(fetch_user_result) => {
                let FetchUserResult {
                    user_output,
                    credentials,
                    from_refresh,
                } = fetch_user_result;
                let UserProperties {
                    user,
                    server_experiments,
                } = user_output.into();

                self.set_and_persist(Some(user.clone()), Some(credentials), ctx);

                self.set_needs_reauth(false, ctx);

                // Must be called on the main thread.
                #[cfg(feature = "crash_reporting")]
                crate::crash_reporting::set_user_id(
                    user.local_id,
                    Some(user.metadata.email.clone()),
                    ctx,
                );

                ServerApiProvider::handle(ctx).update(ctx, |provider, ctx| {
                    provider.handle_experiments_fetched(server_experiments, ctx);
                });

                SettingsInitializer::handle(ctx).update(ctx, |initializer, ctx| {
                    initializer.handle_user_fetched(self.auth_state.clone(), ctx);
                });

                // Reset the initial-load condition so that any cloud preference
                // sync waits for the *new* user's cloud objects rather than
                // resolving immediately against stale data from a prior session.
                // Only do this for non-refresh fetches (login/signup), not for
                // token refreshes where the user identity hasn't changed.
                if !from_refresh {
                    UpdateManager::handle(ctx).update(ctx, |manager, _| {
                        manager.reset_initial_load();
                    });
                }

                // Now that we have a user, start polling for team and cloud object information.
                // The polling loop's first tick fires immediately, so there is no need for a
                // separate out-of-band refresh here.
                TeamTesterStatus::handle(ctx).update(ctx, |model, ctx| {
                    model.initiate_data_pollers(false, ctx);
                });

                CloudPreferencesSyncer::handle(ctx).update(ctx, |model, ctx| {
                    model.handle_user_fetched(self.auth_state.clone(), ctx)
                });

                if !user.is_user_anonymous() {
                    GeneralSettings::handle(ctx).update(ctx, |settings, ctx| {
                        report_if_error!(settings
                            .did_non_anonymous_user_log_in
                            .set_value(true, ctx));
                    });
                }

                // Force refresh for shared sessions if user may have changed.
                if !from_refresh {
                    SharedSessionManager::handle(ctx).update(ctx, |manager, ctx| {
                        manager.stop_all_shared_sessions(ctx);
                        manager.rejoin_all_shared_sessions(ctx);
                    });
                }

                let global_resource_handles =
                    GlobalResourceHandlesProvider::as_ref(ctx).get().clone();

                // As part of Logout v0:
                // Reconstruct the database if it was removed.
                // Do nothing if the database was not removed.
                persistence::reconstruct(&global_resource_handles.model_event_sender);
                if let Some(model_event_sender) = &global_resource_handles.model_event_sender {
                    if let Err(e) =
                        model_event_sender.send(ModelEvent::UpsertCurrentUserInformation {
                            user_information: PersistedCurrentUserInformation {
                                email: self.auth_state.user_email().unwrap_or_default(),
                            },
                        })
                    {
                        log::error!("Error persisting user information to database: {e:?}");
                    };
                }

                // Fetch the user's privacy settings from the server if any or update the server settings.
                let privacy_settings_handle = PrivacySettings::handle(ctx);
                let privacy_settings_snapshot =
                    privacy_settings_handle.as_ref(ctx).get_snapshot(ctx);
                ctx.update_model(&privacy_settings_handle, |privacy_settings, ctx| {
                    privacy_settings.fetch_or_update_settings(ctx);
                });

                // Now that the user is logged in, do the daily version check.
                if FeatureFlag::Autoupdate.is_enabled() {
                    AutoupdateState::handle(ctx).update(ctx, |autoupdate_state, ctx| {
                        autoupdate_state.maybe_daily_check_for_update(ctx);
                    });
                }

                let server_api = self.server_api.clone();
                let user_id = self.auth_state.user_id().unwrap_or_default();
                let anonymous_id = self.auth_state.anonymous_id();
                let _ = ctx.spawn(
                    // Synchronously add the identify and login event to the telemetry event queue and
                    // then flush the queue to ensure the events get to Rudderstack. We need to do this
                    // one-off because the login event happens only once for the user and we don't want
                    // to drop the event if the user quits the app before the next flush of the queue.
                    // TODO(alokedesai): Investigate a more robust way of handling events
                    // that don't get flushed to Rudderstack outside of this event specifically.
                    async move {
                        warpui::telemetry::record_identify_user_event(
                            user_id.as_string(),
                            anonymous_id.clone(),
                            warpui::time::get_current_time(),
                        );
                        warpui::telemetry::record_event(
                            Some(user_id.as_string()),
                            anonymous_id,
                            TelemetryEvent::Login.name().into(),
                            TelemetryEvent::Login.payload(),
                            TelemetryEvent::Login.contains_ugc(),
                            warpui::time::get_current_time(),
                        );

                        // Note that this snapshot might get overwritten to disabled after the server fetch.
                        // However, it is still fine to flush to Rudderstack here as the login event is low-risk
                        // and it is better to err on the side of over-reporting than under-reporting.
                        if let Err(e) = server_api
                            .flush_telemetry_events(privacy_settings_snapshot)
                            .await
                        {
                            log::info!("Failed to flush events from Telemetry queue: {e}");
                        }
                        server_api.notify_login().await;
                    },
                    |_, _, _| {},
                );

                // Once the user is authenticated, attempt to report the sandbox that Warp is running in, if any.
                ctx.spawn(
                    async { warp_isolation_platform::detect() },
                    |_, platform, ctx| {
                        if let Some(platform) = platform {
                            send_telemetry_from_ctx!(
                                TelemetryEvent::DetectedIsolationPlatform { platform },
                                ctx
                            );
                        }
                    },
                );

                ctx.emit(AuthManagerEvent::AuthComplete);
            }
            Err(error) => {
                match error {
                    UserAuthenticationError::DeniedAccessToken(_) => {
                        self.set_needs_reauth(true, ctx);
                    }
                    UserAuthenticationError::UserAccountDisabled(_) => {}
                    UserAuthenticationError::Unexpected(_) => {}
                    UserAuthenticationError::InvalidStateParameter => {}
                    UserAuthenticationError::MissingStateParameter => {}
                }

                ctx.emit(AuthManagerEvent::AuthFailed(error));
            }
        }
    }

    /// Sets the user and credentials in auth state and persists to secure storage.
    /// Persistence depends on the credential type - currently, we only persist
    /// state if authenticated via a Firebase token.
    fn set_and_persist(
        &self,
        user: Option<User>,
        credentials: Option<Credentials>,
        ctx: &mut ModelContext<Self>,
    ) {
        self.auth_state.set_user(user);
        self.auth_state.set_credentials(credentials);
        self.persist(ctx);
    }

    /// Persists (or removes) the current user and credentials to/from secure storage,
    /// based on the current auth state.
    fn persist(&self, ctx: &mut ModelContext<Self>) {
        match self.auth_state.persist_action() {
            PersistAction::Persist(persisted_user) => {
                if persisted_user.auth_tokens.refresh_token.is_empty() {
                    log::warn!("Skipping user persistence due to empty refresh token");
                    return;
                }
                let _ = persisted_user.write_to_secure_storage(ctx).map_err(|err| {
                    log::warn!("Unable to persist user to secure storage: {err:?}");
                });
            }
            PersistAction::Remove => {
                let _ = PersistedUser::remove_from_secure_storage(ctx).map_err(|err| {
                    log::warn!("Unable to clear user from secure storage: {err:?}");
                });
            }
            PersistAction::DoNothing => {}
        }
    }

    /// Helper function for logging out the user.
    /// NOTE: You probably want to call auth::log_out instead; this only manages the auth state,
    /// it doesn't shut down any other user-dependent parts of the app.
    /// TODO(jeff): Can we move those pieces in here?
    pub(super) fn log_out(&mut self, ctx: &mut ModelContext<Self>) {
        // Clear any dangling CSRF token from an auth flow that was started but never
        // completed before this logout, so it can't be replayed against the next session
        // in the same process.
        self.pending_auth_state = None;

        // End the session on the account backend too, so that neither its access token nor
        // its refresh token works any more. That needs the backend to be reachable; the
        // local credentials are cleared either way.
        if let Some(Credentials::Supabase(tokens)) = self.auth_state.credentials() {
            self.end_account_session(tokens, ctx);
        }
        self.cancel_password_reset(ctx);
        self.failed_account_refreshes = 0;
        self.account_refresh_retry += 1;
        self.account_sign_in_pending = false;

        self.set_and_persist(None, None, ctx);
        // Nobody is signed in any more, so there is no login left to renew.
        self.auth_state.set_needs_reauth(false);
    }

    /// Sets whether or not this user's Firebase credentials are invalid and thus needs to reauth.
    pub fn set_needs_reauth(&self, needs_reauth: bool, ctx: &mut ModelContext<Self>) {
        let became_true = self.auth_state.set_needs_reauth(needs_reauth);

        if became_true {
            send_telemetry_from_ctx!(TelemetryEvent::NeedsReauth, ctx);
            ctx.emit(AuthManagerEvent::NeedsReauth);
        }
    }

    pub fn create_anonymous_user(
        &self,
        referral_code: Option<String>,
        ctx: &mut ModelContext<Self>,
    ) {
        let anonymous_user_type = AnonymousUserType::NativeClientAnonymousUserFeatureGated;

        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move {
                auth_client
                    .create_anonymous_user(referral_code, anonymous_user_type)
                    .await
            },
            Self::on_create_anonymous_user,
        );
    }

    fn on_create_anonymous_user(
        &mut self,
        response: Result<CreateAnonymousUserResult>,
        ctx: &mut ModelContext<Self>,
    ) {
        let custom_token = match response {
            Ok(response_data) => match response_data {
                CreateAnonymousUserResult::CreateAnonymousUserOutput(output) => Ok(output.id_token),
                CreateAnonymousUserResult::UserFacingError(user_facing_error) => {
                    Err(AnonymousUserCreationError::UserFacingError(
                        get_user_facing_error_message(user_facing_error),
                    ))
                }
                CreateAnonymousUserResult::Unknown => Err(AnonymousUserCreationError::Unknown),
            },
            Err(_) => Err(AnonymousUserCreationError::CreationFailed),
        };

        match custom_token {
            Ok(custom_token) => {
                // Exchange the custom token for an ID token.
                let auth_client = self.auth_client.clone();
                let _ = ctx.spawn(
                    async move {
                        auth_client
                            .fetch_user(
                                LoginToken::Firebase(FirebaseToken::Custom(custom_token)),
                                false, /* for_refresh */
                            )
                            .await
                    },
                    Self::on_user_fetched,
                );
            }

            Err(err) => {
                report_error!(
                    anyhow!(err).context("Encountered an error trying to create anonymous users")
                );
                ctx.emit(AuthManagerEvent::CreateAnonymousUserFailed);
            }
        }
    }

    pub fn attempt_login_gated_feature(
        &self,
        feature: LoginGatedFeature,
        auth_view_variant: AuthViewVariant,
        ctx: &mut ModelContext<Self>,
    ) {
        if self.auth_state.is_anonymous_or_logged_out() {
            send_telemetry_from_ctx!(
                TelemetryEvent::AnonymousUserAttemptLoginGatedFeature { feature },
                ctx
            );
            ctx.emit(AuthManagerEvent::AttemptedLoginGatedFeature { auth_view_variant });
        };
    }

    pub fn anonymous_user_hit_drive_object_limit(&self, ctx: &mut ModelContext<Self>) {
        if self.auth_state.is_anonymous_or_logged_out() {
            send_telemetry_from_ctx!(TelemetryEvent::AnonymousUserHitCloudObjectLimit, ctx);
            ctx.emit(AuthManagerEvent::AttemptedLoginGatedFeature {
                auth_view_variant: AuthViewVariant::HitDriveObjectLimitCloseable,
            });
        };
    }

    // Opens a page in the web app and logs the user in using a customToken if they are an anonymous user.
    // Accepts a callback that constructs the URL using the customToken to open a page and log in an anonymous user.
    pub fn open_url_maybe_with_anonymous_token(
        &self,
        ctx: &mut ModelContext<Self>,
        construct_url: URLConstructorCallback,
    ) {
        if !self.auth_state.is_user_anonymous().unwrap_or_default()
            || !self.auth_state.is_logged_in()
        {
            // Not an anonymous Firebase user, or fully logged out — open URL without token.
            let url: String = construct_url(None);
            ctx.open_url(&url);
            return;
        }

        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move { auth_client.fetch_new_custom_token().await },
            move |me, response, ctx| {
                let custom_token = me.auth_client.on_custom_token_fetched(response);
                match custom_token {
                    Ok(custom_token) => {
                        let url: String = construct_url(Some(&custom_token));
                        ctx.open_url(&url);
                    }
                    Err(e) => {
                        report_error!(anyhow!(
                        "Failed to fetch custom token for authenticating anonymous user in browser: {e:?}"
                    ))
                }
                };
            },
        );
    }

    /// Generates a unique state parameter for the authentication flow.
    fn generate_auth_state(&mut self) -> String {
        let state = Uuid::new_v4().to_string();
        self.pending_auth_state = Some(state.clone());
        state
    }

    pub fn link_sso_url(&mut self, email: &str) -> String {
        let state = self.generate_auth_state();
        format!(
            "{}/link_sso?email={}&state={}",
            ChannelState::server_root_url(),
            email,
            state,
        )
    }

    /// Validates and consumes the pending auth state token. Returns `true` if the
    /// provided state matches; in that case the pending state is cleared so the
    /// CSRF token is single-use. A subsequent call with the same value will fail.
    fn consume_auth_state(&mut self, received_state: &str) -> bool {
        if self.pending_auth_state.as_deref() == Some(received_state) {
            self.pending_auth_state = None;
            true
        } else {
            false
        }
    }

    /// Returns whether an auth redirect that failed state validation should be
    /// silently dropped rather than surfaced as an error. This covers the
    /// "user clicks the browser's 'Take me to Warp' button twice" case: once
    /// they're fully logged in, a second redirect targeting the same user is
    /// redundant and should not produce a user-visible error.
    fn should_silently_ignore_stale_redirect(&self, incoming_user_uid: &Option<UserUid>) -> bool {
        if self.auth_state.is_anonymous_or_logged_out() {
            return false;
        }
        match (self.auth_state.user_id(), incoming_user_uid) {
            (Some(current_uid), Some(incoming_uid)) => current_uid == *incoming_uid,
            _ => false,
        }
    }

    /// Sets the user as onboarded both on the server and locally.
    /// This method:
    /// 1. Updates the server by calling set_user_is_onboarded
    /// 2. Updates the local auth state and persists the user data
    pub fn set_user_onboarded(&self, ctx: &mut ModelContext<Self>) {
        // Update server
        let auth_client = self.auth_client.clone();
        let _ = ctx.spawn(
            async move { auth_client.set_user_is_onboarded().await },
            |_, _, _| {},
        );

        // Update local auth state and persist
        self.auth_state.set_is_onboarded(true);

        self.persist(ctx);
    }
}

/// Why changing the password failed.
enum PasswordChangeError {
    /// Signing in with the current password, which is how it is checked, failed.
    CurrentPassword(AccountAuthError),
    /// The backend refused to set the new password.
    Update(AccountAuthError),
}

const WEAK_PASSWORD_MESSAGE: &str = "This password is too weak. Use at least 6 characters.";
const SAME_PASSWORD_MESSAGE: &str =
    "The new password must be different from your current password.";

/// What the backend answers to a password that is too short, for passwords that are not
/// worth sending.
fn weak_password_error() -> AccountAuthError {
    AccountAuthError::Rejected {
        code: "weak_password".to_owned(),
        message: String::new(),
    }
}

/// What the backend answers to a code that is wrong, used up or too old.
fn expired_code_error() -> AccountAuthError {
    AccountAuthError::Rejected {
        code: "otp_expired".to_owned(),
        message: String::new(),
    }
}

/// Whether showing this failure of a request for a password reset code tells the user
/// nothing about whether the address has an account: the request never got an answer, what
/// was typed is not an email address at all, or too many requests were made.
///
/// Everything else is kept from the user, including `email_address_invalid` and
/// `email_address_not_authorized`: the backend only finds out that it can't deliver to an
/// address when it tries to, and it only tries for addresses that have an account.
fn reveals_nothing_about_accounts(error: &AccountAuthError) -> bool {
    match error.code() {
        None => true,
        Some(code) => matches!(
            code,
            "validation_failed" | "over_email_send_rate_limit" | "over_request_rate_limit"
        ),
    }
}

/// Describes a failed request to the account backend to the user, in the UI language.
/// Neither passwords nor codes are part of the message.
/// What to tell the user when signing in with Google or GitHub failed.
fn browser_sign_in_error_message(error: &AccountAuthError) -> String {
    let AccountAuthError::Rejected { code, message } = error else {
        return password_auth_error_message(error);
    };
    let known = match code.as_str() {
        "access_denied" => "Signing in was cancelled in the browser.",
        "provider_email_needs_verification" => {
            "Verify your email address with the provider, then try again."
        }
        "user_banned" => "This account has been disabled.",
        "signup_disabled" => "Sign-ups are currently disabled.",
        // The provider's or the account service's own description, which is only
        // available in English.
        _ => {
            return i18n::tr!(
                "Signing in in the browser failed: {message}",
                message = message
            )
        }
    };
    i18n::tr(known).to_owned()
}

fn password_auth_error_message(error: &AccountAuthError) -> String {
    let AccountAuthError::Rejected { code, message } = error else {
        return i18n::tr("Could not reach the account service. Check your network connection.")
            .to_owned();
    };
    let known = match code.as_str() {
        "invalid_credentials" => "Incorrect email or password.",
        "email_not_confirmed" => {
            "This email address has not been confirmed yet. Enter the code that was emailed to you."
        }
        "user_already_exists" | "email_exists" => {
            "An account with this email already exists. Sign in, or use \"Forgot password?\" if you don't remember the password."
        }
        "weak_password" => WEAK_PASSWORD_MESSAGE,
        "same_password" => SAME_PASSWORD_MESSAGE,
        "email_address_invalid" | "validation_failed" => "Please enter a valid email address.",
        "otp_expired" => "That code is incorrect or has expired. Check it, or request a new one.",
        "over_email_send_rate_limit" => {
            "Too many emails have been requested. Please wait a while before asking for another code."
        }
        "over_request_rate_limit" => "Too many attempts. Please try again later.",
        "email_address_not_authorized" => {
            "The account service can't send email to this address."
        }
        "signup_disabled" | "email_provider_disabled" => "Sign-ups are currently disabled.",
        "reauthentication_needed" | "reauthentication_not_valid" => {
            "For your security, log out and sign in again before changing your password."
        }
        "current_password_required" | "current_password_mismatch" | "current_password_invalid" => {
            "Your current password is incorrect."
        }
        "user_banned" => "This account has been disabled.",
        "session_not_found" | "session_expired" | "bad_jwt" | "user_not_found" => {
            "Your login has expired. Please sign in again."
        }
        // The account service's own description, which is only available in English.
        _ => return message.clone(),
    };
    i18n::tr(known).to_owned()
}

#[derive(Clone, Debug)]
pub struct PersistedCurrentUserInformation {
    pub email: String,
}

impl Entity for AuthManager {
    type Event = AuthManagerEvent;
}

impl SingletonEntity for AuthManager {}

#[cfg(test)]
#[path = "auth_manager_tests.rs"]
mod auth_manager_test;
