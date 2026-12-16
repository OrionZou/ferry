//! Session sharing, as in the desktop app: sharing a session this iPhone is attached to
//! ([`sharer`]), and watching a session someone shares ([`viewer`]).
//!
//! Both go through `session_relay`, the desktop app's transport on the Supabase project's
//! Realtime channels, with the sharer's app as the authority. The app (Swift) lends its
//! account: the access token and HTTP requests come from it ([`AccountLink`]).

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use futures::future::BoxFuture;
use futures::FutureExt as _;
use session_relay::backend::Backend;
use session_relay::host::Profile;
use session_relay::http::{HttpClient, HttpError, HttpMethod, HttpRequest, HttpResponse};
use session_relay::transport::Identity;
use session_sharing_protocol::common::{Role, SessionId};

use crate::{runtime, FerryError};

pub mod outgoing;
pub mod render;
pub mod sharer;
pub mod stream;
pub mod viewer;

/// Where share links point: the share page, which opens a browser viewer.
pub const SHARE_PAGE: &str = "https://ferry-share-hhr.pages.dev/shared_session";

/// The signed-in account, as other participants see it.
#[derive(Clone, uniffi::Record)]
pub struct ShareAccount {
    /// The Supabase project's base URL, without a trailing slash.
    pub project_url: String,
    pub api_key: String,
    pub user_id: String,
    pub display_name: String,
    pub email: Option<String>,
}

/// An HTTP request for the app to make.
#[derive(uniffi::Record)]
pub struct HttpCall {
    pub method: String,
    pub url: String,
    pub headers: HashMap<String, String>,
    pub body: Option<Vec<u8>>,
    pub timeout_seconds: f64,
}

#[derive(uniffi::Record)]
pub struct HttpAnswer {
    pub status: u16,
    pub body: Vec<u8>,
}

/// What the app lends the core for sharing: the account's current access token, and HTTP
/// requests. Both are called on a background thread and may block.
#[uniffi::export(with_foreign)]
pub trait AccountLink: Send + Sync {
    fn access_token(&self) -> Result<String, FerryError>;
    /// Fails only when no answer came.
    fn http(&self, call: HttpCall) -> Result<HttpAnswer, FerryError>;
}

/// What a participant may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ShareRole {
    Reader,
    Editor,
}

impl ShareRole {
    pub(crate) fn from_role(role: Role) -> Self {
        if role.can_execute() {
            Self::Editor
        } else {
            Self::Reader
        }
    }

    pub(crate) fn role(self) -> Role {
        match self {
            Self::Reader => Role::Reader,
            Self::Editor => Role::Executor,
        }
    }
}

/// The link to a shared session.
#[uniffi::export]
pub fn share_link(session_id: String) -> String {
    format!("{SHARE_PAGE}/{session_id}")
}

/// Finds the session a piece of text refers to: a share link (`https://…/shared_session/<id>`
/// or `ferry://shared_session/<id>`), a message containing one, or the bare id.
#[uniffi::export]
pub fn shared_session_id(text: String) -> Option<String> {
    const LINK_MARKER: &str = "shared_session/";
    let is_id_char = |c: char| c.is_ascii_hexdigit() || c == '-';
    text.split_whitespace().find_map(|word| {
        let candidate = match word.find(LINK_MARKER) {
            Some(start) => &word[start + LINK_MARKER.len()..],
            None => word.trim_start_matches(|c| !is_id_char(c)),
        };
        let end = candidate
            .find(|c| !is_id_char(c))
            .unwrap_or(candidate.len());
        SessionId::from_str(&candidate[..end])
            .ok()
            .map(|id| id.to_string())
    })
}

/// How to reach the session service as the app's account.
pub(crate) fn backend(account: &ShareAccount, link: Arc<dyn AccountLink>) -> Backend {
    let tokens = link.clone();
    Backend {
        client: Arc::new(AppHttp(link)),
        project_url: account.project_url.trim_end_matches('/').to_owned(),
        api_key: account.api_key.clone(),
        access_token: Arc::new(move || -> BoxFuture<'static, anyhow::Result<String>> {
            let tokens = tokens.clone();
            async move {
                runtime()
                    .spawn_blocking(move || tokens.access_token())
                    .await?
                    .map_err(|error| anyhow!("{error}"))
            }
            .boxed()
        }),
    }
}

pub(crate) fn identity(account: &ShareAccount) -> Identity {
    let display_name = if account.display_name.trim().is_empty() {
        account
            .email
            .as_deref()
            .and_then(|email| email.split('@').next())
            .unwrap_or_default()
            .to_owned()
    } else {
        account.display_name.clone()
    };
    Identity {
        user_id: account.user_id.clone(),
        profile: Profile {
            display_name,
            photo_url: None,
            email: account.email.clone().filter(|email| !email.is_empty()),
            is_anonymous: false,
        },
    }
}

/// The app's HTTP, as the transport's client.
struct AppHttp(Arc<dyn AccountLink>);

impl HttpClient for AppHttp {
    fn send<'a>(&'a self, request: HttpRequest) -> BoxFuture<'a, Result<HttpResponse, HttpError>> {
        let link = self.0.clone();
        async move {
            let call = HttpCall {
                method: match request.method {
                    HttpMethod::Get => "GET",
                    HttpMethod::Post => "POST",
                    HttpMethod::Patch => "PATCH",
                    HttpMethod::Delete => "DELETE",
                }
                .to_owned(),
                url: request.url,
                headers: request
                    .headers
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect(),
                body: request.body,
                timeout_seconds: request.timeout.as_secs_f64(),
            };
            let answer = runtime()
                .spawn_blocking(move || link.http(call))
                .await
                .map_err(|error| HttpError::NotSent(anyhow!(error)))?
                .map_err(|error| HttpError::NotSent(anyhow!("{error}")))?;
            Ok(HttpResponse {
                status: answer.status,
                body: answer.body,
            })
        }
        .boxed()
    }
}

/// How long to wait before trying to reach a session again, after `attempt` failures.
pub(crate) fn retry_delay(attempt: u32) -> Duration {
    Duration::from_secs(u64::from(attempt.min(5)) * 2 + 1)
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
