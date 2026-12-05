use std::fmt;
use std::future::Future;
use std::result::Result as StdResult;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, bail};
use firebase::FetchAccessTokenResponse;
use instant::Duration;
use oauth2::TokenResponse as _;
use url::Url;
use warp_core::channel::ChannelState;
use warp_server_auth::auth_state::AuthState;
use warp_server_auth::credentials::{
    AuthToken, Credentials, FirebaseToken, LoginToken, RefreshToken,
};
use warp_server_auth::user::{FirebaseAuthTokens, User};
use warpui_core::r#async::{BoxFuture, Timer};

use super::UserAuthenticationError;
use super::supabase::{
    self, AccountAuthError, AccountLogin, AccountUpdate, EmailCodeKind, SignUpOutcome,
};

const FETCH_ACCESS_TOKEN_TIMEOUT: Duration = Duration::from_secs(5);

/// An account access token is replaced once it has less than this long to live, so that a
/// request made with it does not expire on the way, and so that the realtime channels of a
/// shared session, which are closed when their token expires, get the next one in time.
const ACCOUNT_TOKEN_REFRESH_MARGIN_SECS: i64 = 5 * 60;

/// How often ending the session on the account backend is tried when the backend cannot be
/// reached, and the pause before each further attempt.
const SIGN_OUT_ATTEMPTS: u32 = 3;
const SIGN_OUT_RETRY_DELAY: Duration = Duration::from_secs(2);

/// Whether an account access token that expires at `expiration_time` should be replaced
/// before it is used at `now`.
pub fn account_token_needs_refresh(
    expiration_time: chrono::DateTime<chrono::FixedOffset>,
    now: chrono::DateTime<chrono::FixedOffset>,
) -> bool {
    now + chrono::Duration::seconds(ACCOUNT_TOKEN_REFRESH_MARGIN_SECS) >= expiration_time
}

/// When a call that needs the account session should exchange the refresh token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefreshMode {
    /// Only if the access token has expired or is about to.
    IfExpiring,
    /// In any case, to learn whether the session is still good and to get the account's
    /// current profile.
    Always,
}

/// Authentication and authenticated-transport conditions observed by shared client code.
#[derive(Clone)]
pub enum AuthEvent {
    /// A staging API call was blocked, which may indicate a firewall misconfiguration.
    StagingAccessBlocked,
    /// The user's access token was invalid, so they need to reauthenticate.
    NeedsReauth,
    /// The user's account has been disabled.
    UserAccountDisabled,
    /// The current bearer token was refreshed.
    AccessTokenRefreshed {
        #[cfg_attr(target_family = "wasm", allow(dead_code))]
        token: String,
    },
    /// An Identity-Aware Proxy challenge was received.
    IapChallengeReceived,
    /// The session with the account backend was refreshed. Its refresh token was replaced,
    /// so the stored credentials have to be written again. Carries the account's profile as
    /// the backend reported it.
    AccountSessionRefreshed { user: Box<User> },
}

impl fmt::Debug for AuthEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StagingAccessBlocked => f.write_str("StagingAccessBlocked"),
            Self::NeedsReauth => f.write_str("NeedsReauth"),
            Self::UserAccountDisabled => f.write_str("UserAccountDisabled"),
            Self::AccessTokenRefreshed { .. } => f
                .debug_struct("AccessTokenRefreshed")
                .field("token", &"<redacted>")
                .finish(),
            Self::IapChallengeReceived => f.write_str("IapChallengeReceived"),
            Self::AccountSessionRefreshed { .. } => f.write_str("AccountSessionRefreshed"),
        }
    }
}

/// The OAuth client type configured for Warp's device authorization endpoints.
type OAuth2Client = oauth2::basic::BasicClient<
    oauth2::EndpointNotSet,
    oauth2::EndpointSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointNotSet,
    oauth2::EndpointSet,
>;

/// Reusable authentication-session mechanics for server clients.
///
/// An `AuthSession` combines authentication state with the HTTP transport required to
/// exchange credentials, refresh access tokens, and complete OAuth device authorization.
/// Changes in authentication state that may require reactions from application logic are
/// emitted through an [`AuthEvent`] channel.
pub struct AuthSession {
    client: Arc<http_client::Client>,
    auth_state: Arc<AuthState>,
    event_sender: async_channel::Sender<AuthEvent>,
    oauth_client: OAuth2Client,
    /// Held while the account session's refresh token is being exchanged. A refresh token
    /// can be spent once, so callers that need a new access token at the same time must
    /// share one exchange rather than each start their own.
    account_refresh_lock: futures::lock::Mutex<()>,
}

impl AuthSession {
    pub fn new(
        client: Arc<http_client::Client>,
        auth_state: Arc<AuthState>,
        event_sender: async_channel::Sender<AuthEvent>,
    ) -> Self {
        Self {
            client,
            auth_state,
            event_sender,
            oauth_client: Self::create_oauth_client(),
            account_refresh_lock: futures::lock::Mutex::new(()),
        }
    }

    pub fn allowed_to_refresh_token(&self) -> bool {
        self.auth_state
            .credentials()
            .is_none_or(|credentials| !credentials.is_externally_managed())
    }

    pub async fn get_or_refresh_access_token(&self) -> Result<AuthToken> {
        if cfg!(feature = "skip_login") {
            bail!("skip_login enabled; failing all authenticated requests");
        }

        let Some(credentials) = self.auth_state.credentials() else {
            bail!("missing authentication credentials");
        };

        match credentials {
            Credentials::ApiKey { key, .. } => Ok(AuthToken::ApiKey(key)),
            Credentials::Bearer(token) => Ok(AuthToken::Bearer(token)),
            Credentials::Firebase(auth_tokens) => {
                let expiration_time = auth_tokens.expiration_time;

                // Generate a new ID token if the token has expired or will expire in the
                // next five minutes. This matches the behavior of the Firebase Auth SDK.
                if chrono::Local::now().fixed_offset() + chrono::Duration::minutes(5)
                    >= expiration_time
                {
                    let refresh_token = auth_tokens.refresh_token.clone();
                    let firebase_token = FirebaseToken::Refresh(RefreshToken::new(refresh_token));
                    let result = self.fetch_auth_tokens(firebase_token).await;

                    if let Err(UserAuthenticationError::DeniedAccessToken(_)) = result {
                        let _ = self.event_sender.send(AuthEvent::NeedsReauth).await;
                    }
                    let new_firebase_token_info = result?;
                    self.auth_state
                        .update_firebase_tokens(new_firebase_token_info.clone());
                    let _ = self
                        .event_sender
                        .send(AuthEvent::AccessTokenRefreshed {
                            token: new_firebase_token_info.id_token.clone(),
                        })
                        .await;
                    Ok(AuthToken::Firebase(new_firebase_token_info.id_token))
                } else {
                    Ok(AuthToken::Firebase(auth_tokens.id_token))
                }
            }
            // The account backend's tokens mean nothing to warp-server, and must not be
            // sent to it.
            Credentials::Supabase(_) => {
                bail!("signed in with an account that warp-server does not recognize")
            }
            Credentials::SessionCookie => Ok(AuthToken::NoAuth),
            #[cfg(any(feature = "integration_tests", feature = "skip_login"))]
            Credentials::Test => Ok(AuthToken::NoAuth),
        }
    }

    /// Exchanges a long-lived token for fresh [`Credentials`].
    pub async fn exchange_credentials(
        &self,
        token: LoginToken,
    ) -> StdResult<Credentials, UserAuthenticationError> {
        match token {
            LoginToken::Firebase(firebase_token) => {
                let tokens = self.fetch_auth_tokens(firebase_token).await?;
                Ok(Credentials::Firebase(tokens))
            }
            LoginToken::ApiKey(key) => Ok(Credentials::ApiKey {
                key,
                owner_type: None,
            }),
            // An account session is refreshed in place by `refresh_account_session`, which
            // keeps its rotating refresh token consistent; it is not exchanged here.
            LoginToken::Supabase(_) => Err(UserAuthenticationError::Unexpected(anyhow!(
                "account sessions are refreshed in place, not exchanged"
            ))),
            LoginToken::SessionCookie => Ok(Credentials::SessionCookie),
        }
    }

    /// Signs in to the account backend with an email address and password.
    pub async fn sign_in_with_password(
        &self,
        email: &str,
        password: &str,
    ) -> StdResult<AccountLogin, AccountAuthError> {
        supabase::sign_in_with_password(&self.client, email, password).await
    }

    /// Creates an account on the account backend.
    pub async fn sign_up_with_password(
        &self,
        email: &str,
        password: &str,
    ) -> StdResult<SignUpOutcome, AccountAuthError> {
        supabase::sign_up_with_password(&self.client, email, password).await
    }

    /// Sends the code that confirms a new account's email address again.
    pub async fn resend_sign_up_code(&self, email: &str) -> StdResult<(), AccountAuthError> {
        supabase::resend_sign_up_code(&self.client, email).await
    }

    /// Asks for a password reset code to be emailed to `email`.
    pub async fn request_password_recovery(&self, email: &str) -> StdResult<(), AccountAuthError> {
        supabase::request_password_recovery(&self.client, email).await
    }

    /// Exchanges a one-time code that was emailed to `email` for a session.
    pub async fn verify_email_code(
        &self,
        kind: EmailCodeKind,
        email: &str,
        code: &str,
    ) -> StdResult<AccountLogin, AccountAuthError> {
        supabase::verify_email_code(&self.client, kind, email, code).await
    }

    /// Exchanges the code from signing in with a provider in the browser for a session.
    pub async fn exchange_oauth_code(
        &self,
        auth_code: &str,
        code_verifier: &str,
    ) -> StdResult<AccountLogin, AccountAuthError> {
        supabase::exchange_oauth_code(&self.client, auth_code, code_verifier).await
    }

    /// Changes the account that `access_token` belongs to.
    pub async fn update_account(
        &self,
        access_token: &str,
        update: &AccountUpdate,
    ) -> StdResult<User, AccountAuthError> {
        supabase::update_account(&self.client, access_token, update).await
    }

    /// Ends the session that `tokens` belong to on the account backend, so that neither its
    /// access token nor its refresh tokens can be used again. This does not touch the stored
    /// credentials: the caller clears those whether or not the backend could be reached.
    pub async fn sign_out_account(
        &self,
        tokens: FirebaseAuthTokens,
    ) -> StdResult<(), AccountAuthError> {
        // Wait for a refresh that is under way, so that it does not spend the refresh token
        // while it is needed here.
        let _guard = self.account_refresh_lock.lock().await;

        let mut attempt = 1;
        let mut access_token = tokens.id_token;
        let mut is_expired = chrono::Local::now().fixed_offset() >= tokens.expiration_time;
        loop {
            let result = async {
                if is_expired {
                    // The backend only ends a session for a caller with a valid access
                    // token, so get one first.
                    let login =
                        supabase::refresh_session(&self.client, &tokens.refresh_token).await?;
                    access_token = login.tokens.id_token;
                    is_expired = false;
                }
                supabase::sign_out(&self.client, &access_token).await
            }
            .await;
            match result {
                Ok(()) => return Ok(()),
                // The session is gone already, which is what was asked for.
                Err(error) if error.is_definitive_for_session() => return Ok(()),
                Err(error @ AccountAuthError::Rejected { .. }) => return Err(error),
                Err(error @ AccountAuthError::Unexpected(_)) => {
                    if attempt >= SIGN_OUT_ATTEMPTS {
                        return Err(error);
                    }
                    attempt += 1;
                    let _ = Timer::after(SIGN_OUT_RETRY_DELAY).await;
                }
            }
        }
    }

    /// Returns an access token for the account backend, refreshing the session first if the
    /// current token has expired or is about to.
    pub async fn account_access_token(&self) -> Result<String> {
        let client = self.client.clone();
        let tokens = self
            .refresh_account_session_with(RefreshMode::IfExpiring, |refresh_token| async move {
                supabase::refresh_session(&client, &refresh_token).await
            })
            .await?;
        Ok(tokens.id_token)
    }

    /// Exchanges the account session's refresh token for a new session now, whether or not
    /// the access token is about to expire. Used at startup to find out whether the stored
    /// session is still good and to pick up changes to the account's profile.
    pub async fn refresh_account_session(&self) -> StdResult<(), UserAuthenticationError> {
        let client = self.client.clone();
        self.refresh_account_session_with(RefreshMode::Always, |refresh_token| async move {
            supabase::refresh_session(&client, &refresh_token).await
        })
        .await
        .map(|_| ())
    }

    /// The one place where the account session's refresh token is spent. `exchange` trades
    /// the refresh token for a new session; it is a parameter so that tests can stand in
    /// for the backend.
    ///
    /// Supabase rotates refresh tokens: each can be exchanged once, and the session that
    /// comes back carries the next one. So exchanges are serialized, a caller that waited
    /// for another caller's exchange uses its result instead of starting a second one, and
    /// the new tokens replace exactly the ones they were obtained from. Subscribers are
    /// then told to write the new refresh token to secure storage.
    ///
    /// A definitive rejection (the session was ended, or the account is gone) emits
    /// [`AuthEvent::NeedsReauth`]. Any other failure leaves the session as it was, so that
    /// the next call tries again.
    async fn refresh_account_session_with<F, Fut>(
        &self,
        mode: RefreshMode,
        exchange: F,
    ) -> StdResult<FirebaseAuthTokens, UserAuthenticationError>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = StdResult<AccountLogin, AccountAuthError>>,
    {
        let tokens_before = self.account_tokens()?;
        if mode == RefreshMode::IfExpiring && !Self::needs_refresh(&tokens_before) {
            return Ok(tokens_before);
        }

        let _guard = self.account_refresh_lock.lock().await;

        // Another caller may have refreshed the session while this one waited.
        let tokens = self.account_tokens()?;
        let refreshed_meanwhile = tokens.refresh_token != tokens_before.refresh_token;
        if !Self::needs_refresh(&tokens) && (mode == RefreshMode::IfExpiring || refreshed_meanwhile)
        {
            return Ok(tokens);
        }

        let spent_refresh_token = tokens.refresh_token;
        let login = match exchange(spent_refresh_token.clone()).await {
            Ok(login) => login,
            Err(error) => {
                if error.is_definitive_for_session() {
                    let _ = self.event_sender.send(AuthEvent::NeedsReauth).await;
                }
                return Err(error.into());
            }
        };

        if !self
            .auth_state
            .replace_supabase_tokens(&spent_refresh_token, login.tokens.clone())
        {
            return Err(UserAuthenticationError::Unexpected(anyhow!(
                "the account session changed while it was being refreshed"
            )));
        }
        let _ = self
            .event_sender
            .send(AuthEvent::AccountSessionRefreshed {
                user: Box::new(login.user),
            })
            .await;
        Ok(login.tokens)
    }

    fn account_tokens(&self) -> StdResult<FirebaseAuthTokens, UserAuthenticationError> {
        match self.auth_state.credentials() {
            Some(Credentials::Supabase(tokens)) => Ok(tokens),
            _ => Err(UserAuthenticationError::Unexpected(anyhow!(
                "not signed in to an account"
            ))),
        }
    }

    fn needs_refresh(tokens: &FirebaseAuthTokens) -> bool {
        account_token_needs_refresh(tokens.expiration_time, chrono::Local::now().fixed_offset())
    }

    pub async fn request_device_code(
        &self,
    ) -> StdResult<oauth2::StandardDeviceAuthorizationResponse, UserAuthenticationError> {
        self.oauth_client
            .exchange_device_code()
            .request_async(self.client.as_ref())
            .await
            .context("Failed to generate device code")
            .map_err(UserAuthenticationError::Unexpected)
    }

    pub async fn exchange_device_access_token(
        &self,
        details: &oauth2::StandardDeviceAuthorizationResponse,
        timeout: Duration,
    ) -> StdResult<FirebaseToken, UserAuthenticationError> {
        let result = self
            .oauth_client
            .exchange_device_access_token(details)
            .request_async(
                self.client.as_ref(),
                |delay| async move {
                    let _ = Timer::after(delay).await;
                },
                Some(timeout),
            )
            .await
            .context("Unable to obtain access token")
            .map_err(UserAuthenticationError::Unexpected)?;
        // Firebase does not directly support the device flow, so the server mints a
        // short-lived custom access token that can be exchanged for a refresh token.
        Ok(FirebaseToken::Custom(
            result.access_token().secret().to_string(),
        ))
    }

    fn create_oauth_client() -> OAuth2Client {
        let server_root =
            Url::parse(&ChannelState::server_root_url()).expect("Server root URL must be valid");
        let token_url = server_root
            .join("/api/v1/oauth/token")
            .expect("Invalid token URL");
        let device_url = server_root
            .join("/api/v1/oauth/device/auth")
            .expect("Invalid device URL");

        oauth2::basic::BasicClient::new(oauth2::ClientId::new("warp-cli".to_string()))
            .set_token_uri(oauth2::TokenUrl::from_url(token_url))
            .set_device_authorization_url(oauth2::DeviceAuthorizationUrl::from_url(device_url))
    }

    fn fetch_auth_tokens(
        &self,
        token: FirebaseToken,
    ) -> BoxFuture<'static, StdResult<FirebaseAuthTokens, UserAuthenticationError>> {
        let client = self.client.clone();
        Box::pin(async move {
            let firebase_api_key = ChannelState::firebase_api_key();
            let url = token.access_token_url(&firebase_api_key);
            let request_body = token.access_token_request_body();
            let proxy_url = token.proxy_url(&ChannelState::server_root_url(), &firebase_api_key);
            let response = match client
                .post(&url)
                .form(&request_body)
                .timeout(FETCH_ACCESS_TOKEN_TIMEOUT)
                .send()
                .await
            {
                Ok(response) => match response.error_for_status_ref() {
                    Ok(_) => Ok(response),
                    Err(error) => {
                        log::warn!(
                            "Request to firebase to fetch access token completed, but was unsuccessful: {error:?}"
                        );

                        Self::fetch_access_token_via_proxy(client, &request_body, proxy_url).await
                    }
                },
                Err(error) => {
                    log::warn!(
                        "Failed to make response to firebase to fetch access token: {error:?}"
                    );

                    Self::fetch_access_token_via_proxy(client, &request_body, proxy_url).await
                }
            }?;

            let response = response
                .json::<FetchAccessTokenResponse>()
                .await
                .map_err(anyhow::Error::from)?;
            match response {
                FetchAccessTokenResponse::Success {
                    id_token,
                    expires_in,
                    refresh_token,
                } => Ok(FirebaseAuthTokens::from_response(
                    id_token,
                    refresh_token,
                    expires_in,
                )?),
                FetchAccessTokenResponse::Error { error } => Err(error.into()),
            }
        })
    }

    fn fetch_access_token_via_proxy<'a>(
        client: Arc<http_client::Client>,
        request_body: &'a [(&'a str, &'a str)],
        proxy_url: String,
    ) -> BoxFuture<'a, Result<http_client::Response>> {
        Box::pin(async move {
            client
                .post(&proxy_url)
                .form(request_body)
                .send()
                .await
                .map_err(anyhow::Error::from)
        })
    }
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod tests;
