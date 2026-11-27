//! Client for this build's own account backend, a Supabase project.
//!
//! Accounts live in Supabase Auth rather than in Warp's Firebase project. Only the calls the
//! app needs are implemented: password sign-in and sign-up, refreshing a session, and signing
//! out. See <https://supabase.com/docs/reference/api/introduction> for the REST API.

use std::env;

use anyhow::{Context as _, anyhow};
use chrono::Local;
use instant::Duration;
use serde::Deserialize;
use thiserror::Error;
use warp_server_auth::UserUid;
use warp_server_auth::user::{FirebaseAuthTokens, PrincipalType, User, UserMetadata};

/// The Supabase project that backs accounts, unless [`URL_ENV_VAR`] overrides it.
const DEFAULT_PROJECT_URL: &str = "https://wlfkskwxqdxycbqtrrny.supabase.co";

/// The project's publishable key. It only identifies the project: what a caller may do is
/// decided by the project's row level security policies, so it is safe to ship in the client.
const DEFAULT_PUBLISHABLE_KEY: &str = "sb_publishable_UqA4inwRi3hiBkEn9pTorA__bppZgMc";

/// Points the app at a different Supabase project, e.g. a self-hosted one.
pub const URL_ENV_VAR: &str = "WARP_SUPABASE_URL";

/// The publishable (or legacy anon) key of the project named by [`URL_ENV_VAR`].
pub const KEY_ENV_VAR: &str = "WARP_SUPABASE_KEY";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Error codes with which Supabase rejects a refresh token that can no longer be used. The
/// user has to sign in again.
const SESSION_ENDED_ERROR_CODES: &[&str] = &[
    "refresh_token_not_found",
    "refresh_token_already_used",
    "session_not_found",
    "session_expired",
    "bad_jwt",
];

/// Error codes that mean the account itself is gone or blocked.
const ACCOUNT_UNAVAILABLE_ERROR_CODES: &[&str] = &["user_banned", "user_not_found"];

/// The base URL of the Supabase project, without a trailing slash.
pub fn project_url() -> String {
    env::var(URL_ENV_VAR)
        .ok()
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_PROJECT_URL.to_owned())
        .trim()
        .trim_end_matches('/')
        .to_owned()
}

/// The key sent as the `apikey` header on every request to the project.
pub fn publishable_key() -> String {
    env::var(KEY_ENV_VAR)
        .ok()
        .filter(|key| !key.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_PUBLISHABLE_KEY.to_owned())
        .trim()
        .to_owned()
}

/// A signed-in account: who the user is, and the tokens of their session.
#[derive(Clone, Debug)]
pub struct AccountLogin {
    pub user: User,
    pub tokens: FirebaseAuthTokens,
}

/// What happened when the user asked to create an account.
#[derive(Clone, Debug)]
pub enum SignUpOutcome {
    /// The account was created and the user is signed in.
    SignedIn(Box<AccountLogin>),
    /// The account was created, but the user has to follow the link in the confirmation
    /// email before they can sign in.
    ConfirmationRequired,
}

/// Why a request to the account backend failed.
#[derive(Debug, Error)]
pub enum AccountAuthError {
    /// The backend understood the request and refused it, e.g. because of a wrong password.
    #[error("the account service rejected the request ({code}): {message}")]
    Rejected {
        /// Supabase's machine-readable error code, such as `invalid_credentials`.
        code: String,
        /// Supabase's description of the problem, in English.
        message: String,
    },
    /// The request did not get a usable answer, e.g. because the network is down.
    #[error("could not reach the account service: {0:#}")]
    Unexpected(#[from] anyhow::Error),
}

impl AccountAuthError {
    /// Whether the session's refresh token was refused, so that the user has to sign in again.
    pub fn is_session_ended(&self) -> bool {
        matches!(self, Self::Rejected { code, .. } if SESSION_ENDED_ERROR_CODES.contains(&code.as_str()))
    }

    /// Whether the account no longer exists or has been blocked.
    pub fn is_account_unavailable(&self) -> bool {
        matches!(self, Self::Rejected { code, .. } if ACCOUNT_UNAVAILABLE_ERROR_CODES.contains(&code.as_str()))
    }
}

/// Signs in with an email address and password.
pub async fn sign_in_with_password(
    client: &http_client::Client,
    email: &str,
    password: &str,
) -> Result<AccountLogin, AccountAuthError> {
    let body = serde_json::json!({ "email": email, "password": password });
    let response = post(client, "/auth/v1/token?grant_type=password", None, &body).await?;
    parse_session(&response)
}

/// Creates an account with an email address and password.
pub async fn sign_up_with_password(
    client: &http_client::Client,
    email: &str,
    password: &str,
) -> Result<SignUpOutcome, AccountAuthError> {
    let body = serde_json::json!({ "email": email, "password": password });
    let response = post(client, "/auth/v1/signup", None, &body).await?;
    // When the project requires email confirmation, the response is the bare user without a
    // session.
    if response.get("access_token").is_none() {
        return Ok(SignUpOutcome::ConfirmationRequired);
    }
    Ok(SignUpOutcome::SignedIn(Box::new(parse_session(&response)?)))
}

/// Exchanges a refresh token for a new session. Supabase rotates refresh tokens, so the one
/// passed in must be replaced by the one in the returned session.
pub async fn refresh_session(
    client: &http_client::Client,
    refresh_token: &str,
) -> Result<AccountLogin, AccountAuthError> {
    let body = serde_json::json!({ "refresh_token": refresh_token });
    let response = post(
        client,
        "/auth/v1/token?grant_type=refresh_token",
        None,
        &body,
    )
    .await?;
    parse_session(&response)
}

/// Ends the session that `access_token` belongs to. Other devices stay signed in.
pub async fn sign_out(
    client: &http_client::Client,
    access_token: &str,
) -> Result<(), AccountAuthError> {
    post(
        client,
        "/auth/v1/logout?scope=local",
        Some(access_token),
        &serde_json::json!({}),
    )
    .await
    .map(|_| ())
}

/// Sends a POST request to the project and returns the JSON body of a successful response.
/// An empty successful response is returned as JSON `null`.
async fn post(
    client: &http_client::Client,
    path: &str,
    access_token: Option<&str>,
    body: &serde_json::Value,
) -> Result<serde_json::Value, AccountAuthError> {
    let mut request = client
        .post(format!("{}{path}", project_url()))
        .header("apikey", publishable_key())
        .timeout(REQUEST_TIMEOUT)
        .json(body);
    if let Some(access_token) = access_token {
        request = request.bearer_auth(access_token);
    }

    let response = request
        .send()
        .await
        .map_err(|error| anyhow!(error).context("request to the account service failed"))?;
    let status = response.status();
    let text = response
        .text()
        .await
        .map_err(|error| anyhow!(error).context("failed to read the account service response"))?;

    if status.is_success() {
        if text.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        return Ok(serde_json::from_str(&text)
            .context("the account service returned a response that is not JSON")?);
    }

    Err(parse_error(status.as_u16(), &text))
}

/// The shapes in which Supabase Auth reports an error. Newer versions send `error_code` and
/// `msg`; the OAuth-style endpoints send `error` and `error_description`.
#[derive(Deserialize)]
struct ErrorBody {
    error_code: Option<String>,
    msg: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    message: Option<String>,
}

fn parse_error(status: u16, text: &str) -> AccountAuthError {
    let Ok(body) = serde_json::from_str::<ErrorBody>(text) else {
        return AccountAuthError::Unexpected(anyhow!(
            "the account service answered with status {status}"
        ));
    };
    let code = body
        .error_code
        .or(body.error)
        .unwrap_or_else(|| format!("http_{status}"));
    let message = body
        .msg
        .or(body.error_description)
        .or(body.message)
        .unwrap_or_else(|| format!("Request failed with status {status}"));
    AccountAuthError::Rejected { code, message }
}

#[derive(Deserialize)]
struct SessionBody {
    access_token: String,
    refresh_token: String,
    /// Lifetime of the access token, in seconds.
    expires_in: i64,
    user: UserBody,
}

#[derive(Deserialize)]
struct UserBody {
    id: String,
    email: Option<String>,
    #[serde(default)]
    user_metadata: serde_json::Map<String, serde_json::Value>,
}

fn parse_session(response: &serde_json::Value) -> Result<AccountLogin, AccountAuthError> {
    let session = SessionBody::deserialize(response)
        .context("the account service returned an unexpected session")?;

    let metadata_text = |keys: &[&str]| {
        keys.iter().find_map(|key| {
            session
                .user
                .user_metadata
                .get(*key)
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
    };

    let user = User {
        local_id: UserUid::new(&session.user.id),
        metadata: UserMetadata {
            email: session.user.email.clone().unwrap_or_default(),
            display_name: metadata_text(&["display_name", "full_name", "name"]),
            photo_url: metadata_text(&["avatar_url", "picture"]),
        },
        is_onboarded: true,
        needs_sso_link: false,
        anonymous_user_type: None,
        is_on_work_domain: false,
        linked_at: None,
        personal_object_limits: None,
        principal_type: PrincipalType::User,
        global_skills: Vec::new(),
    };

    let now = Local::now();
    let tokens = FirebaseAuthTokens {
        id_token: session.access_token,
        refresh_token: session.refresh_token,
        expiration_time: now.with_timezone(now.offset())
            + chrono::Duration::seconds(session.expires_in),
    };

    Ok(AccountLogin { user, tokens })
}

#[cfg(test)]
#[path = "supabase_tests.rs"]
mod tests;
