pub mod oauth_callback;
mod session;
pub mod supabase;

use std::result::Result as StdResult;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use async_trait::async_trait;
use cynic::{MutationBuilder, QueryBuilder};
use firebase::FirebaseError;
use instant::Duration;
#[cfg(any(test, feature = "test-util"))]
use mockall::automock;
pub use session::*;
pub use supabase::{
    AccountAuthError, AccountLogin, AccountUpdate, EmailCodeKind, MAX_DISPLAY_NAME_LENGTH,
    MIN_PASSWORD_LENGTH, OAuthProvider, SignUpOutcome, new_oauth_pkce_pair, oauth_authorize_url,
};
use thiserror::Error;
pub use user_uid::{TEST_USER_EMAIL, TEST_USER_UID, UserUid};
use warp_core::errors::{AnyhowErrorExt, ErrorExt, register_error};
use warp_graphql::client::Operation;
use warp_graphql::mutations::create_anonymous_user::{
    AnonymousUserType, CreateAnonymousUser, CreateAnonymousUserResult, CreateAnonymousUserVariables,
};
use warp_graphql::mutations::expire_api_key::{
    ExpireApiKey, ExpireApiKeyResult, ExpireApiKeyVariables,
};
use warp_graphql::mutations::generate_api_key::{
    GenerateApiKey, GenerateApiKeyInput, GenerateApiKeyResult, GenerateApiKeyVariables,
};
use warp_graphql::mutations::mint_custom_token::{MintCustomTokenResult, MintCustomTokenVariables};
use warp_graphql::mutations::set_user_is_onboarded::{
    SetUserIsOnboarded, SetUserIsOnboardedResult, SetUserIsOnboardedVariables,
};
use warp_graphql::mutations::update_user_settings::{
    UpdateUserSettings, UpdateUserSettingsInput, UpdateUserSettingsResult,
    UpdateUserSettingsVariables,
};
use warp_graphql::queries::api_keys::{
    ApiKeyProperties, ApiKeyPropertiesResult, ApiKeys, ApiKeysVariables,
};
use warp_graphql::queries::get_user::{GetUser, GetUserVariables, UserOutput as GqlUserOutput};
use warp_graphql::queries::get_user_settings::{GetUserSettings, GetUserSettingsVariables};
use warp_server_auth::credentials::{AuthToken, Credentials, FirebaseToken, LoginToken};
use warp_server_auth::user::{FirebaseAuthTokens, User};
pub use warp_server_auth::user_uid;

use crate::base_client::BaseClient;
use crate::graphql_helpers::send_graphql_request;
use crate::ids::ApiKeyUid;

/// Header key used to associate unauthenticated requests with an experiment identity.
pub const EXPERIMENT_ID_HEADER: &str = "X-Warp-Experiment-Id";

/// A named agent identity from the public API.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct AgentIdentity {
    pub uid: String,
    pub name: String,
    pub available: bool,
}

/// Wrapper for the `GET /api/v1/agent/identities` response.
#[derive(serde::Deserialize)]
struct AgentIdentitiesResponse {
    agents: Vec<AgentIdentity>,
}

/// User settings that are stored server-side on a per-user basis.
#[derive(Copy, Clone, Debug, Default)]
pub struct SyncedUserSettings {
    pub is_crash_reporting_enabled: bool,
    pub is_telemetry_enabled: bool,
}

/// Protocol-level results of fetching the current user.
pub struct FetchUserResult {
    pub user_output: GqlUserOutput,
    /// The credentials used to authenticate this user.
    pub credentials: Credentials,
    /// Whether this attempt to fetch the user was for refreshing an existing logged-in user.
    pub from_refresh: bool,
}

#[cfg_attr(any(test, feature = "test-util"), automock)]
#[cfg_attr(not(target_family = "wasm"), async_trait)]
#[cfg_attr(target_family = "wasm", async_trait(?Send))]
pub trait AuthClient: Send + Sync {
    /// Creates an anonymous user who is allowed to use Warp but may lack the ability
    /// to interact with particular features.
    async fn create_anonymous_user(
        &self,
        referral_code: Option<String>,
        anonymous_user_type: AnonymousUserType,
    ) -> Result<CreateAnonymousUserResult>;

    /// Returns the cached access token if it is still valid.
    ///
    /// If it has expired, this fetches a new access token using the user's refresh
    /// token, caches it, and then returns it. It may return an auth mode that does
    /// not require an Authorization header, such as session cookies or test credentials.
    async fn get_or_refresh_access_token(&self) -> Result<AuthToken>;

    /// Fetches the user's metadata and authentication tokens.
    async fn fetch_user(
        &self,
        token: LoginToken,
        for_refresh: bool,
    ) -> StdResult<FetchUserResult, UserAuthenticationError>;

    /// Creates and fetches a new custom token for the current user from Firebase.
    ///
    /// This only works for anonymous users and surfaces an error if the user is not anonymous.
    async fn fetch_new_custom_token(&self) -> Result<MintCustomTokenResult>;

    /// Handles the response from [`Self::fetch_new_custom_token`] by returning the newly minted custom token.
    fn on_custom_token_fetched(
        &self,
        response: Result<MintCustomTokenResult>,
    ) -> Result<String, MintCustomTokenError>;

    /// Queries warp-server for a set of the currently logged-in user's fields.
    async fn fetch_user_properties<'a>(&self, auth_token: Option<&'a str>)
    -> Result<GqlUserOutput>;

    /// Returns the user's settings retrieved from the server, if any.
    ///
    /// The user may not have server-side settings if they onboarded before telemetry
    /// opt-out launched, have not logged in since the launch, and have never changed
    /// defaults for any setting in [`SyncedUserSettings`]. If the fetched settings
    /// object exists but is missing required fields, or if the request itself fails,
    /// this returns an error.
    async fn get_user_settings(&self) -> Result<Option<SyncedUserSettings>>;

    async fn set_is_telemetry_enabled(&self, value: bool) -> Result<()>;

    async fn set_is_crash_reporting_enabled(&self, value: bool) -> Result<()>;

    /// Sends a request to update the user's settings on the server with values in the given input.
    async fn update_user_settings(&self, input: UpdateUserSettingsInput) -> Result<()>;

    async fn set_user_is_onboarded(&self) -> Result<bool>;

    /// Requests a device authorization code from the server for headless CLI or SDK authentication.
    async fn request_device_code(
        &self,
    ) -> StdResult<oauth2::StandardDeviceAuthorizationResponse, UserAuthenticationError>;

    /// Waits for the request to be approved or rejected and exchanges it for a short-lived custom access token.
    async fn exchange_device_access_token(
        &self,
        details: &oauth2::StandardDeviceAuthorizationResponse,
        timeout: Duration,
    ) -> StdResult<FirebaseToken, UserAuthenticationError>;

    async fn list_api_keys(&self) -> Result<Vec<ApiKeyProperties>>;

    async fn create_api_key(
        &self,
        name: String,
        team_id: Option<cynic::Id>,
        agent_uid: Option<cynic::Id>,
        expires_at: Option<warp_graphql::scalars::Time>,
    ) -> Result<GenerateApiKeyResult>;

    async fn expire_api_key(&self, key_uid: &ApiKeyUid) -> Result<ExpireApiKeyResult>;

    /// Fetches the list of named agent identities for the user's team.
    async fn list_agent_identities(&self) -> Result<Vec<AgentIdentity>>;

    /// Signs in to the account backend with an email address and password.
    async fn sign_in_with_password(
        &self,
        email: String,
        password: String,
    ) -> StdResult<AccountLogin, AccountAuthError>;

    /// Creates an account on the account backend.
    async fn sign_up_with_password(
        &self,
        email: String,
        password: String,
    ) -> StdResult<SignUpOutcome, AccountAuthError>;

    /// Sends the code that confirms a new account's email address again.
    async fn resend_sign_up_code(&self, email: String) -> StdResult<(), AccountAuthError>;

    /// Asks the account backend to email a password reset code to `email`. Succeeds whether
    /// or not an account with that address exists.
    async fn request_password_recovery(&self, email: String) -> StdResult<(), AccountAuthError>;

    /// Exchanges a one-time code that was emailed to `email` for a session.
    async fn verify_email_code(
        &self,
        kind: EmailCodeKind,
        email: String,
        code: String,
    ) -> StdResult<AccountLogin, AccountAuthError>;

    /// Exchanges the code that the browser brought back from signing in with Google or
    /// GitHub for a session, proving with `code_verifier` that this app started the flow.
    async fn exchange_oauth_code(
        &self,
        auth_code: String,
        code_verifier: String,
    ) -> StdResult<AccountLogin, AccountAuthError>;

    /// Changes the password or display name of the account that `access_token` belongs to
    /// and returns the account as it is afterwards.
    async fn update_account(
        &self,
        access_token: String,
        update: AccountUpdate,
    ) -> StdResult<User, AccountAuthError>;

    /// Refreshes the session with the account backend now, to check that it is still good
    /// and to pick up the account's current profile. The outcome reaches the app as an
    /// [`AuthEvent::AccountSessionRefreshed`] or [`AuthEvent::NeedsReauth`]; an error that is
    /// neither means the backend could not be reached and the session is unchanged.
    async fn refresh_account_session(&self) -> StdResult<(), UserAuthenticationError>;

    /// Ends the session that `tokens` belong to on the account backend.
    async fn sign_out_account(&self, tokens: FirebaseAuthTokens)
    -> StdResult<(), AccountAuthError>;

    /// Returns a valid access token for the account backend, refreshing the session if
    /// needed. This is the token to use for the backend's own APIs; it is unrelated to
    /// [`Self::get_or_refresh_access_token`], which authenticates against warp-server.
    async fn account_access_token(&self) -> Result<String>;
}

/// Implements the [`AuthClient`] trait on top of a base client and auth session.
pub struct AuthClientImpl {
    base_client: Arc<BaseClient>,
    auth_session: Arc<AuthSession>,
}

impl AuthClientImpl {
    pub fn new(base_client: Arc<BaseClient>) -> Self {
        let auth_session = base_client.auth_session();
        Self {
            base_client,
            auth_session,
        }
    }

    async fn update_settings(
        &self,
        input: UpdateUserSettingsInput,
        unknown_error_message: &'static str,
    ) -> Result<()> {
        let operation = UpdateUserSettings::build(UpdateUserSettingsVariables {
            input,
            request_context: warp_graphql::client::get_request_context(),
        });
        let result = send_graphql_request(&self.base_client, operation, None)
            .await?
            .update_user_settings;
        Self::on_settings_updated(result, unknown_error_message)
    }

    fn on_settings_updated(
        result: UpdateUserSettingsResult,
        unknown_error_message: &'static str,
    ) -> Result<()> {
        match result {
            UpdateUserSettingsResult::UpdateUserSettingsOutput(_) => Ok(()),
            UpdateUserSettingsResult::UserFacingError(error) => Err(anyhow!(
                warp_graphql::client::get_user_facing_error_message(error)
            )),
            UpdateUserSettingsResult::Unknown => Err(anyhow!(unknown_error_message)),
        }
    }
}

#[cfg_attr(not(target_family = "wasm"), async_trait)]
#[cfg_attr(target_family = "wasm", async_trait(?Send))]
impl AuthClient for AuthClientImpl {
    async fn create_anonymous_user(
        &self,
        referral_code: Option<String>,
        anonymous_user_type: AnonymousUserType,
    ) -> Result<CreateAnonymousUserResult> {
        let operation = CreateAnonymousUser::build(CreateAnonymousUserVariables {
            input: warp_graphql::mutations::create_anonymous_user::CreateAnonymousUserInput {
                anonymous_user_type,
                expiration_type: warp_graphql::mutations::create_anonymous_user::AnonymousUserExpirationType::NoExpiration,
                referral_code,
            },
            request_context: warp_graphql::client::get_request_context(),
        });
        let response = operation
            .send_request(
                self.base_client.owned_http_client(),
                self.base_client.graphql_request_options_with_token(None),
            )
            .await?;
        Ok(response
            .data
            .ok_or_else(|| anyhow!("missing data in response"))?
            .create_anonymous_user)
    }

    async fn get_or_refresh_access_token(&self) -> Result<AuthToken> {
        self.auth_session.get_or_refresh_access_token().await
    }

    async fn fetch_user(
        &self,
        token: LoginToken,
        for_refresh: bool,
    ) -> StdResult<FetchUserResult, UserAuthenticationError> {
        if let LoginToken::Supabase(_) = token {
            // Account-backend sessions carry their own user profile; see `refresh_account`.
            return Err(UserAuthenticationError::Unexpected(anyhow!(
                "account sessions are not fetched from warp-server"
            )));
        }
        let new_credentials = self.auth_session.exchange_credentials(token).await?;
        let auth_token = new_credentials.bearer_token();
        let user_output = self
            .fetch_user_properties(auth_token.as_bearer_token())
            .await
            .context("Failed to fetch user response data")
            .map_err(UserAuthenticationError::Unexpected)?;
        // Store the owner type if using an API key.
        let new_credentials = match new_credentials {
            Credentials::ApiKey { key, .. } => Credentials::ApiKey {
                key,
                owner_type: user_output.api_key_owner_type,
            },
            other => other,
        };
        Ok(FetchUserResult {
            user_output,
            credentials: new_credentials,
            from_refresh: for_refresh,
        })
    }

    async fn fetch_new_custom_token(&self) -> Result<MintCustomTokenResult> {
        let operation = warp_graphql::mutations::mint_custom_token::MintCustomToken::build(
            MintCustomTokenVariables {
                request_context: warp_graphql::client::get_request_context(),
            },
        );
        let response = send_graphql_request(&self.base_client, operation, None).await?;
        Ok(response.mint_custom_token)
    }

    fn on_custom_token_fetched(
        &self,
        response: Result<MintCustomTokenResult>,
    ) -> Result<String, MintCustomTokenError> {
        match response {
            Ok(MintCustomTokenResult::MintCustomTokenOutput(output)) => Ok(output.custom_token),
            Ok(MintCustomTokenResult::UserFacingError(error)) => {
                Err(MintCustomTokenError::UserFacingError(
                    warp_graphql::client::get_user_facing_error_message(error),
                ))
            }
            Ok(MintCustomTokenResult::Unknown) | Err(_) => Err(MintCustomTokenError::Unknown),
        }
    }

    async fn fetch_user_properties<'a>(
        &self,
        auth_token: Option<&'a str>,
    ) -> Result<GqlUserOutput> {
        let operation = GetUser::build(GetUserVariables {
            request_context: warp_graphql::client::get_request_context(),
        });
        let mut options = self
            .base_client
            .graphql_request_options_with_token(auth_token.map(ToOwned::to_owned));
        options.headers.insert(
            EXPERIMENT_ID_HEADER.to_string(),
            self.base_client.anonymous_id(),
        );
        let response = operation
            .send_request(self.base_client.owned_http_client(), options)
            .await?
            .data
            .ok_or_else(|| anyhow!("Expected valid response.data"))?;
        match response.user {
            warp_graphql::queries::get_user::UserResult::UserOutput(user_output) => Ok(user_output),
            warp_graphql::queries::get_user::UserResult::Unknown => {
                Err(anyhow!("Unable to fetch user"))
            }
        }
    }

    async fn get_user_settings(&self) -> Result<Option<SyncedUserSettings>> {
        let operation = GetUserSettings::build(GetUserSettingsVariables {
            request_context: warp_graphql::client::get_request_context(),
        });
        let response = send_graphql_request(self.base_client.as_ref(), operation, None).await?;
        match response.user {
            warp_graphql::queries::get_user_settings::UserResult::UserOutput(user_output) => {
                Ok(user_output
                    .user
                    .settings
                    .map(|settings| SyncedUserSettings {
                        is_crash_reporting_enabled: settings.is_crash_reporting_enabled,
                        is_telemetry_enabled: settings.is_telemetry_enabled,
                    }))
            }
            warp_graphql::queries::get_user_settings::UserResult::Unknown => {
                Err(anyhow!("Unable to fetch user settings"))
            }
        }
    }

    async fn set_is_telemetry_enabled(&self, value: bool) -> Result<()> {
        self.update_settings(
            UpdateUserSettingsInput {
                telemetry_enabled: Some(value),
                ..Default::default()
            },
            "failed to set telemetry enabled",
        )
        .await
    }

    async fn set_is_crash_reporting_enabled(&self, value: bool) -> Result<()> {
        self.update_settings(
            UpdateUserSettingsInput {
                crash_reporting_enabled: Some(value),
                ..Default::default()
            },
            "failed to set crash reporting enabled",
        )
        .await
    }

    async fn update_user_settings(&self, input: UpdateUserSettingsInput) -> Result<()> {
        self.update_settings(input, "failed to update user settings")
            .await
    }

    async fn set_user_is_onboarded(&self) -> Result<bool> {
        let operation = SetUserIsOnboarded::build(SetUserIsOnboardedVariables {
            request_context: warp_graphql::client::get_request_context(),
        });
        let result = send_graphql_request(self.base_client.as_ref(), operation, None)
            .await?
            .set_user_is_onboarded;
        match result {
            SetUserIsOnboardedResult::SetUserIsOnboardedOutput(_) => Ok(true),
            SetUserIsOnboardedResult::UserFacingError(error) => Err(anyhow!(
                warp_graphql::client::get_user_facing_error_message(error)
            )),
            SetUserIsOnboardedResult::Unknown => Err(anyhow!("failed to set user is onboarded")),
        }
    }

    async fn request_device_code(
        &self,
    ) -> StdResult<oauth2::StandardDeviceAuthorizationResponse, UserAuthenticationError> {
        self.auth_session.request_device_code().await
    }

    async fn exchange_device_access_token(
        &self,
        details: &oauth2::StandardDeviceAuthorizationResponse,
        timeout: Duration,
    ) -> StdResult<FirebaseToken, UserAuthenticationError> {
        self.auth_session
            .exchange_device_access_token(details, timeout)
            .await
    }

    async fn list_api_keys(&self) -> Result<Vec<ApiKeyProperties>> {
        let operation = ApiKeys::build(ApiKeysVariables {
            request_context: warp_graphql::client::get_request_context(),
        });
        let response = send_graphql_request(self.base_client.as_ref(), operation, None).await?;
        match response.api_keys {
            ApiKeyPropertiesResult::ApiKeyPropertiesOutput(output) => Ok(output.api_keys),
            ApiKeyPropertiesResult::UserFacingError(error) => Err(anyhow!(
                warp_graphql::client::get_user_facing_error_message(error)
            )),
            ApiKeyPropertiesResult::Unknown => Err(anyhow!("failed to fetch API keys")),
        }
    }

    async fn create_api_key(
        &self,
        name: String,
        team_id: Option<cynic::Id>,
        agent_uid: Option<cynic::Id>,
        expires_at: Option<warp_graphql::scalars::Time>,
    ) -> Result<GenerateApiKeyResult> {
        let operation = GenerateApiKey::build(GenerateApiKeyVariables {
            input: GenerateApiKeyInput {
                name,
                team_id,
                agent_uid,
                expires_at,
            },
            request_context: warp_graphql::client::get_request_context(),
        });
        let response = send_graphql_request(self.base_client.as_ref(), operation, None).await?;
        Ok(response.generate_api_key)
    }

    async fn expire_api_key(&self, key_uid: &ApiKeyUid) -> Result<ExpireApiKeyResult> {
        let operation = ExpireApiKey::build(ExpireApiKeyVariables {
            key_uid: key_uid.into(),
            request_context: warp_graphql::client::get_request_context(),
        });
        let response = send_graphql_request(self.base_client.as_ref(), operation, None).await?;
        Ok(response.expire_api_key)
    }

    async fn list_agent_identities(&self) -> Result<Vec<AgentIdentity>> {
        let response: AgentIdentitiesResponse =
            self.base_client.get_public_api("agent/identities").await?;
        Ok(response.agents)
    }

    async fn sign_in_with_password(
        &self,
        email: String,
        password: String,
    ) -> StdResult<AccountLogin, AccountAuthError> {
        self.auth_session
            .sign_in_with_password(&email, &password)
            .await
    }

    async fn sign_up_with_password(
        &self,
        email: String,
        password: String,
    ) -> StdResult<SignUpOutcome, AccountAuthError> {
        self.auth_session
            .sign_up_with_password(&email, &password)
            .await
    }

    async fn resend_sign_up_code(&self, email: String) -> StdResult<(), AccountAuthError> {
        self.auth_session.resend_sign_up_code(&email).await
    }

    async fn request_password_recovery(&self, email: String) -> StdResult<(), AccountAuthError> {
        self.auth_session.request_password_recovery(&email).await
    }

    async fn verify_email_code(
        &self,
        kind: EmailCodeKind,
        email: String,
        code: String,
    ) -> StdResult<AccountLogin, AccountAuthError> {
        self.auth_session
            .verify_email_code(kind, &email, &code)
            .await
    }

    async fn exchange_oauth_code(
        &self,
        auth_code: String,
        code_verifier: String,
    ) -> StdResult<AccountLogin, AccountAuthError> {
        self.auth_session
            .exchange_oauth_code(&auth_code, &code_verifier)
            .await
    }

    async fn update_account(
        &self,
        access_token: String,
        update: AccountUpdate,
    ) -> StdResult<User, AccountAuthError> {
        self.auth_session
            .update_account(&access_token, &update)
            .await
    }

    async fn refresh_account_session(&self) -> StdResult<(), UserAuthenticationError> {
        self.auth_session.refresh_account_session().await
    }

    async fn sign_out_account(
        &self,
        tokens: FirebaseAuthTokens,
    ) -> StdResult<(), AccountAuthError> {
        self.auth_session.sign_out_account(tokens).await
    }

    async fn account_access_token(&self) -> Result<String> {
        self.auth_session.account_access_token().await
    }
}

/// Error type when retrieving a user and validating it against Firebase.
#[derive(Error, Debug)]
pub enum UserAuthenticationError {
    /// The user's refresh token is invalid, which can occur after the user changes
    /// a password for Google or GitHub authentication.
    #[error("Firebase returned a token error when fetching an ID token")]
    DeniedAccessToken(FirebaseError),
    /// The user's account is invalid, which can occur after the user requests
    /// account deletion under GDPR or CCPA.
    #[error("Firebase returned a user error when fetching an ID token")]
    UserAccountDisabled(FirebaseError),
    #[error("Invalid state parameter in auth redirect")]
    InvalidStateParameter,
    #[error("Missing state parameter in auth redirect")]
    MissingStateParameter,
    #[error("unexpected error occurred when fetching an ID token: {0:#}")]
    Unexpected(#[from] anyhow::Error),
}

impl ErrorExt for UserAuthenticationError {
    fn is_actionable(&self) -> bool {
        match self {
            UserAuthenticationError::DeniedAccessToken(error) => {
                // If a request to our server failed because the user's refresh token
                // has expired, they should reauthenticate, but there is no value in
                // reporting this back to us.
                log::info!("ignoring denied access token error: {error:#}");
                false
            }
            UserAuthenticationError::UserAccountDisabled(error) => {
                // If the user's account is disabled, they cannot make requests.
                log::info!("ignoring user account disabled error: {error:#}");
                false
            }
            UserAuthenticationError::Unexpected(error) => error.is_actionable(),
            UserAuthenticationError::InvalidStateParameter
            | UserAuthenticationError::MissingStateParameter => {
                // These errors remain actionable because a surplus could indicate a problem in
                // the login flow, although an attempt to spoof the `state` variable is not actionable.
                true
            }
        }
    }
}
register_error!(UserAuthenticationError);

impl From<FirebaseError> for UserAuthenticationError {
    fn from(error: FirebaseError) -> Self {
        // These Firebase errors indicate that the user's token is in an errored state
        // and that the user likely just needs to log in again.
        const SOFT_ERRORS: &[&str] = &[
            "TOKEN_EXPIRED",
            "INVALID_REFRESH_TOKEN",
            "MISSING_REFRESH_TOKEN",
        ];
        // These Firebase errors indicate that the user's account is in an errored state
        // and that the user likely can no longer sign in with it.
        const HARD_ERRORS: &[&str] = &["USER_DISABLED", "USER_NOT_FOUND"];
        if SOFT_ERRORS.contains(&error.message.as_str()) {
            UserAuthenticationError::DeniedAccessToken(error)
        } else if HARD_ERRORS.contains(&error.message.as_str()) {
            UserAuthenticationError::UserAccountDisabled(error)
        } else {
            UserAuthenticationError::Unexpected(
                anyhow::Error::from(error)
                    .context("Failed to exchange refresh token with access token."),
            )
        }
    }
}

impl From<AccountAuthError> for UserAuthenticationError {
    fn from(error: AccountAuthError) -> Self {
        let session_ended = error.is_session_ended();
        let account_unavailable = error.is_account_unavailable();
        match error {
            AccountAuthError::Rejected { code, message }
                if session_ended || account_unavailable =>
            {
                // `FirebaseError` is the payload these variants were built around; here it
                // only carries the account backend's code and message for logging.
                let details = FirebaseError {
                    code: 0,
                    message: format!("{code}: {message}"),
                };
                if session_ended {
                    UserAuthenticationError::DeniedAccessToken(details)
                } else {
                    UserAuthenticationError::UserAccountDisabled(details)
                }
            }
            other => UserAuthenticationError::Unexpected(
                anyhow::Error::from(other).context("Failed to refresh the account session."),
            ),
        }
    }
}

/// Error type when minting a new custom token for an anonymous user.
#[derive(Error, Debug)]
pub enum MintCustomTokenError {
    #[error("Received a user facing error: {0}")]
    UserFacingError(String),
    #[error("Failed to create new custom token with unknown error")]
    Unknown,
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
