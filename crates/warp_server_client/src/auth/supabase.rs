//! Client for this build's own account backend, a Supabase project.
//!
//! Accounts live in Supabase Auth rather than in Warp's Firebase project. Only the calls the
//! app needs are implemented: password sign-in and sign-up, signing in with Google or GitHub
//! in the browser, the one-time codes that confirm a sign-up or reset a password, changing the password or display name, refreshing a session,
//! and signing out. See <https://supabase.com/docs/reference/api/introduction> for the REST
//! API.
//!
//! Passwords and one-time codes only ever travel in request bodies. They must not be put into
//! error values or log lines.

use std::{env, fmt};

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

/// The shortest password the project accepts. The project's own setting is what counts; this
/// only spares a round trip (and, when resetting a password, a one-time code) for passwords
/// that are certain to be refused.
pub const MIN_PASSWORD_LENGTH: usize = 6;

/// The longest display name a profile can hold, in characters.
pub const MAX_DISPLAY_NAME_LENGTH: usize = 80;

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
    /// The account was created, but the user has to prove that the email address is theirs
    /// with the code that was sent to it before they can sign in. An address whose account
    /// was never confirmed gets this answer too, along with a new code.
    ConfirmationRequired,
}

/// What a one-time code that was emailed to the user is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmailCodeKind {
    /// Confirms the email address of a newly created account.
    SignUp,
    /// Lets the owner of an account choose a new password.
    Recovery,
}

impl EmailCodeKind {
    /// The name Supabase gives this kind of code in `/auth/v1/verify`.
    fn verification_type(self) -> &'static str {
        match self {
            Self::SignUp => "signup",
            Self::Recovery => "recovery",
        }
    }
}

/// An identity provider the user can sign in with in the browser, instead of with a password.
/// Supabase links the provider's identity to an existing account with the same verified email
/// address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthProvider {
    Google,
    GitHub,
}

impl OAuthProvider {
    /// The provider's name in Supabase Auth.
    fn id(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::GitHub => "github",
        }
    }

    /// The provider's name as shown to the user.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::GitHub => "GitHub",
        }
    }
}

/// The page that starts signing in with `provider`, to be opened in the browser. After the
/// user has signed in there, Supabase sends the browser to `redirect_to` with a `code` query
/// parameter (or `error` and `error_description`), which [`exchange_oauth_code`] turns into a
/// session together with the verifier that `code_challenge` was derived from (PKCE, S256).
pub fn oauth_authorize_url(
    provider: OAuthProvider,
    redirect_to: &str,
    code_challenge: &str,
) -> String {
    let mut url = url::Url::parse(&format!("{}/auth/v1/authorize", project_url()))
        .expect("the project URL is a valid URL");
    url.query_pairs_mut()
        .append_pair("provider", provider.id())
        .append_pair("redirect_to", redirect_to)
        .append_pair("code_challenge", code_challenge)
        .append_pair("code_challenge_method", "s256");
    url.into()
}

/// A fresh PKCE verifier and the S256 challenge derived from it, for one sign-in with a
/// provider. Returns `(code_challenge, code_verifier)`.
pub fn new_oauth_pkce_pair() -> (String, String) {
    let (challenge, verifier) = oauth2::PkceCodeChallenge::new_random_sha256();
    (challenge.as_str().to_owned(), verifier.into_secret())
}

/// Exchanges the code that the browser brought back from signing in with a provider for a
/// session. A code can be used once, and only with the verifier of the flow that started it.
pub async fn exchange_oauth_code(
    client: &http_client::Client,
    auth_code: &str,
    code_verifier: &str,
) -> Result<AccountLogin, AccountAuthError> {
    let body = serde_json::json!({ "auth_code": auth_code, "code_verifier": code_verifier });
    let response = post(client, "/auth/v1/token?grant_type=pkce", None, &body).await?;
    parse_session(&response)
}

/// Changes to make to the signed-in account. Fields that are `None` are left as they are.
#[derive(Clone, Default)]
pub struct AccountUpdate {
    pub password: Option<String>,
    /// The password the account has now. Projects that require it for a password change
    /// check it; the others ignore it.
    pub current_password: Option<String>,
    pub display_name: Option<String>,
}

impl fmt::Debug for AccountUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted = |value: &Option<String>| value.as_ref().map(|_| "<redacted>");
        f.debug_struct("AccountUpdate")
            .field("password", &redacted(&self.password))
            .field("current_password", &redacted(&self.current_password))
            .field("display_name", &self.display_name)
            .finish()
    }
}

impl AccountUpdate {
    fn to_body(&self) -> serde_json::Value {
        let mut body = serde_json::Map::new();
        if let Some(password) = &self.password {
            body.insert("password".to_owned(), password.as_str().into());
        }
        if let Some(current_password) = &self.current_password {
            body.insert(
                "current_password".to_owned(),
                current_password.as_str().into(),
            );
        }
        if let Some(display_name) = &self.display_name {
            body.insert(
                "data".to_owned(),
                serde_json::json!({ "display_name": display_name }),
            );
        }
        body.into()
    }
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
    /// Supabase's machine-readable code, if the backend answered at all.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Rejected { code, .. } => Some(code),
            Self::Unexpected(_) => None,
        }
    }

    /// Whether the failure says something definite about the session or the account, as
    /// opposed to a network problem, an overloaded service or a rate limit, after which the
    /// same request can succeed later.
    pub fn is_definitive_for_session(&self) -> bool {
        self.is_session_ended() || self.is_account_unavailable()
    }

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
    parse_sign_up(&response)
}

/// Sends the code that confirms a new account's email address again.
pub async fn resend_sign_up_code(
    client: &http_client::Client,
    email: &str,
) -> Result<(), AccountAuthError> {
    let body = serde_json::json!({ "type": "signup", "email": email });
    post(client, "/auth/v1/resend", None, &body)
        .await
        .map(|_| ())
}

/// Asks for a password reset code to be emailed to `email`. Succeeds whether or not an
/// account with that address exists, so that the answer does not reveal which addresses
/// have accounts.
pub async fn request_password_recovery(
    client: &http_client::Client,
    email: &str,
) -> Result<(), AccountAuthError> {
    let body = serde_json::json!({ "email": email });
    post(client, "/auth/v1/recover", None, &body)
        .await
        .map(|_| ())
}

/// Exchanges a one-time code that was emailed to `email` for a session. A code can be used
/// once.
pub async fn verify_email_code(
    client: &http_client::Client,
    kind: EmailCodeKind,
    email: &str,
    code: &str,
) -> Result<AccountLogin, AccountAuthError> {
    let body = serde_json::json!({
        "type": kind.verification_type(),
        "email": email,
        "token": code,
    });
    let response = post(client, "/auth/v1/verify", None, &body).await?;
    parse_session(&response)
}

/// Changes the password or the display name of the account that `access_token` belongs to,
/// and returns the account as it is afterwards. Changing the password ends the account's
/// other sessions.
pub async fn update_account(
    client: &http_client::Client,
    access_token: &str,
    update: &AccountUpdate,
) -> Result<User, AccountAuthError> {
    let response = send(
        client,
        Method::Put,
        "/auth/v1/user",
        Some(access_token),
        &update.to_body(),
    )
    .await?;
    let user = UserBody::deserialize(&response)
        .context("the account service returned an unexpected account")?;
    Ok(user.into_user())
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

/// Ends the session that `access_token` belongs to, which also invalidates its refresh
/// tokens. Other devices stay signed in.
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

#[derive(Clone, Copy)]
enum Method {
    Post,
    Put,
}

async fn post(
    client: &http_client::Client,
    path: &str,
    access_token: Option<&str>,
    body: &serde_json::Value,
) -> Result<serde_json::Value, AccountAuthError> {
    send(client, Method::Post, path, access_token, body).await
}

/// Builds a request to `url`. The body is attached as raw bytes rather than with
/// `RequestBuilder::json`, which hands a readable copy of the payload to the request hooks
/// that feed the network log: these bodies carry passwords, one-time codes and refresh
/// tokens, none of which may show up in a log.
fn build_request<'a>(
    client: &'a http_client::Client,
    method: Method,
    url: String,
    access_token: Option<&str>,
    body: &serde_json::Value,
) -> http_client::RequestBuilder<'a> {
    let request = match method {
        Method::Post => client.post(url),
        Method::Put => client.put(url),
    };
    let mut request = request
        .header("apikey", publishable_key())
        .header("Content-Type", "application/json")
        .timeout(REQUEST_TIMEOUT)
        .body(body.to_string());
    if let Some(access_token) = access_token {
        request = request.bearer_auth(access_token);
    }
    request
}

/// Sends a request to the project and returns the JSON body of a successful response.
/// An empty successful response is returned as JSON `null`.
async fn send(
    client: &http_client::Client,
    method: Method,
    path: &str,
    access_token: Option<&str>,
    body: &serde_json::Value,
) -> Result<serde_json::Value, AccountAuthError> {
    let url = format!("{}{path}", project_url());
    let request = build_request(client, method, url, access_token, body);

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

impl UserBody {
    fn into_user(self) -> User {
        let metadata_text = |keys: &[&str]| {
            keys.iter().find_map(|key| {
                self.user_metadata
                    .get(*key)
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
        };

        User {
            local_id: UserUid::new(&self.id),
            metadata: UserMetadata {
                email: self.email.clone().unwrap_or_default(),
                display_name: metadata_text(&[
                    "display_name",
                    "full_name",
                    "name",
                    "user_name",
                    "preferred_username",
                ]),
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
        }
    }
}

/// When the project requires email confirmation, or the address is already taken, the answer
/// to a sign-up is the bare user without a session.
///
/// If the address already belongs to a confirmed account, the project sends no email and
/// answers with a made-up user whose `identities` list is empty. That is reported as
/// `user_already_exists`, because otherwise the user waits for a code that never comes.
fn parse_sign_up(response: &serde_json::Value) -> Result<SignUpOutcome, AccountAuthError> {
    if response.get("access_token").is_none() {
        let has_no_identities = response
            .get("identities")
            .and_then(serde_json::Value::as_array)
            .is_some_and(Vec::is_empty);
        if has_no_identities {
            return Err(AccountAuthError::Rejected {
                code: "user_already_exists".to_owned(),
                message: "User already registered".to_owned(),
            });
        }
        return Ok(SignUpOutcome::ConfirmationRequired);
    }
    Ok(SignUpOutcome::SignedIn(Box::new(parse_session(response)?)))
}

fn parse_session(response: &serde_json::Value) -> Result<AccountLogin, AccountAuthError> {
    let session = SessionBody::deserialize(response)
        .context("the account service returned an unexpected session")?;

    let now = Local::now();
    let tokens = FirebaseAuthTokens {
        id_token: session.access_token,
        refresh_token: session.refresh_token,
        expiration_time: now.with_timezone(now.offset())
            + chrono::Duration::seconds(session.expires_in),
    };

    Ok(AccountLogin {
        user: session.user.into_user(),
        tokens,
    })
}

#[cfg(test)]
#[path = "supabase_tests.rs"]
mod tests;
