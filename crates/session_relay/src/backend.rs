//! The session records in the Supabase project's database, reached through its REST API.
//!
//! Every call is made as the signed-in account, so the project's row level security
//! policies decide what it may read or change.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _};
use futures::future::BoxFuture;
use serde::Deserialize;
use serde_json::{json, Value};
use session_sharing_protocol::common::Role;

use crate::host::Profile;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The most accounts that can be invited in one request, which the database enforces too.
const MAX_INVITEES: usize = 50;

/// Returns a currently valid access token of the signed-in account.
pub type TokenProvider = Arc<dyn Fn() -> BoxFuture<'static, anyhow::Result<String>> + Send + Sync>;

/// How to reach the Supabase project, and as whom.
#[derive(Clone)]
pub struct Backend {
    pub client: Arc<http_client::Client>,
    /// The project's base URL, without a trailing slash.
    pub project_url: String,
    /// The project's publishable key.
    pub api_key: String,
    pub access_token: TokenProvider,
}

/// What an account may do in a session it asked to join.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pub owner_id: String,
    pub role: Role,
    pub is_owner: bool,
}

/// Why accounts could not be invited.
#[derive(Debug)]
pub enum InviteError {
    /// At least one address does not belong to an account.
    UnknownAccounts,
    Other(anyhow::Error),
}

impl Backend {
    /// Creates the record of a new session owned by the signed-in account and returns its id.
    /// Nobody else has access until the owner opens the link or invites someone.
    pub async fn create_session(&self) -> anyhow::Result<String> {
        let rows = self
            .request(Method::Post, "/rest/v1/shared_sessions", Some(json!({})))
            .await?;
        first_row(&rows)
            .and_then(|row| row.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .context("the session record came back without an id")
    }

    pub async fn end_session(&self, session_id: &str) -> anyhow::Result<()> {
        self.request(
            Method::Patch,
            &format!("/rest/v1/shared_sessions?id=eq.{session_id}"),
            Some(json!({ "ended_at": "now" })),
        )
        .await
        .map(|_| ())
    }

    /// Sets what anyone holding the session's link may do. `None` closes the link.
    pub async fn set_link_role(&self, session_id: &str, role: Option<Role>) -> anyhow::Result<()> {
        let rows = self
            .request(
                Method::Patch,
                &format!("/rest/v1/shared_sessions?id=eq.{session_id}"),
                Some(json!({ "link_role": role.map(role_name) })),
            )
            .await?;
        if first_row(&rows).is_none() {
            bail!("the session record was not updated");
        }
        Ok(())
    }

    /// Joins the session as the signed-in account. Returns `None` if the session does not
    /// exist, has ended, or is not open to this account.
    pub async fn join_session(&self, session_id: &str) -> anyhow::Result<Option<Membership>> {
        #[derive(Deserialize)]
        struct Row {
            owner_id: String,
            role: Option<String>,
            is_owner: bool,
        }

        let rows = self
            .request(
                Method::Post,
                "/rest/v1/rpc/join_shared_session",
                Some(json!({ "target_session_id": session_id })),
            )
            .await?;
        let Some(row) = first_row(&rows) else {
            return Ok(None);
        };
        let row = Row::deserialize(row).context("unexpected answer when joining a session")?;
        let role = if row.is_owner {
            Role::Executor
        } else {
            match row.role.as_deref().and_then(parse_role) {
                Some(role) => role,
                None => return Ok(None),
            }
        };
        Ok(Some(Membership {
            owner_id: row.owner_id,
            role,
            is_owner: row.is_owner,
        }))
    }

    /// The role with which `user_id` has access to the session, if it has any. Only the
    /// session's owner can ask about other accounts.
    pub async fn member_role(
        &self,
        session_id: &str,
        user_id: &str,
    ) -> anyhow::Result<Option<Role>> {
        let rows = self
            .request(
                Method::Get,
                &format!(
                    "/rest/v1/shared_session_members?session_id=eq.{session_id}&user_id=eq.{user_id}&select=role"
                ),
                None,
            )
            .await?;
        Ok(first_row(&rows)
            .and_then(|row| row.get("role"))
            .and_then(Value::as_str)
            .and_then(parse_role))
    }

    /// How the account `user_id` presents itself.
    pub async fn profile(&self, user_id: &str) -> anyhow::Result<Profile> {
        let rows = self
            .request(
                Method::Get,
                &format!("/rest/v1/profiles?id=eq.{user_id}&select=display_name,avatar_url"),
                None,
            )
            .await?;
        let row = first_row(&rows);
        let text = |key: &str| {
            row.and_then(|row| row.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Ok(Profile {
            display_name: text("display_name").unwrap_or_default(),
            photo_url: text("avatar_url"),
            email: None,
        })
    }

    /// Gives the accounts with the given email addresses access to the session with `role`.
    /// Either all of them are invited or none is.
    pub async fn invite(
        &self,
        session_id: &str,
        emails: &[String],
        role: Role,
    ) -> Result<Vec<(String, Profile)>, InviteError> {
        #[derive(Deserialize)]
        struct Account {
            user_id: String,
            email: String,
        }

        let mut wanted: Vec<String> = emails
            .iter()
            .map(|email| email.trim().to_lowercase())
            .filter(|email| !email.is_empty())
            .collect();
        wanted.sort();
        wanted.dedup();
        if wanted.is_empty() || wanted.len() > MAX_INVITEES {
            return Err(InviteError::Other(anyhow!(
                "between 1 and {MAX_INVITEES} addresses can be invited at once"
            )));
        }

        let found = self
            .request(
                Method::Post,
                "/rest/v1/rpc/find_users_by_email",
                Some(json!({ "emails": wanted })),
            )
            .await
            .map_err(InviteError::Other)?;
        let accounts: Vec<Account> = serde_json::from_value(found)
            .context("unexpected answer when looking up accounts")
            .map_err(InviteError::Other)?;
        if wanted.iter().any(|email| {
            !accounts
                .iter()
                .any(|account| account.email.to_lowercase() == *email)
        }) {
            return Err(InviteError::UnknownAccounts);
        }

        let members: Vec<Value> = accounts
            .iter()
            .map(|account| {
                json!({
                    "session_id": session_id,
                    "user_id": account.user_id,
                    "role": role_name(role),
                })
            })
            .collect();
        self.request(
            Method::Upsert,
            "/rest/v1/shared_session_members?on_conflict=session_id,user_id",
            Some(Value::Array(members)),
        )
        .await
        .map_err(InviteError::Other)?;

        let mut invited = Vec::new();
        for account in accounts {
            // The profile only decorates the participant list, so a failure here must not
            // undo the invitation.
            let mut profile = self.profile(&account.user_id).await.unwrap_or_default();
            profile.email = Some(account.email);
            invited.push((account.user_id, profile));
        }
        Ok(invited)
    }

    /// Takes away the access of `user_id`.
    pub async fn remove_member(&self, session_id: &str, user_id: &str) -> anyhow::Result<()> {
        self.request(
            Method::Delete,
            &format!(
                "/rest/v1/shared_session_members?session_id=eq.{session_id}&user_id=eq.{user_id}"
            ),
            None,
        )
        .await
        .map(|_| ())
    }

    pub async fn set_member_role(
        &self,
        session_id: &str,
        user_id: &str,
        role: Role,
    ) -> anyhow::Result<()> {
        self.request(
            Method::Patch,
            &format!(
                "/rest/v1/shared_session_members?session_id=eq.{session_id}&user_id=eq.{user_id}"
            ),
            Some(json!({ "role": role_name(role) })),
        )
        .await
        .map(|_| ())
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<Value> {
        let access_token = (self.access_token)().await?;
        let url = format!("{}{path}", self.project_url);
        let request = match method {
            Method::Get => self.client.get(url),
            Method::Post | Method::Upsert => self.client.post(url),
            Method::Patch => self.client.patch(url),
            Method::Delete => self.client.delete(url),
        };
        let prefer = match method {
            Method::Upsert => "return=representation,resolution=merge-duplicates",
            Method::Get | Method::Post | Method::Patch | Method::Delete => "return=representation",
        };
        let mut request = request
            .header("apikey", self.api_key.as_str())
            .header("Prefer", prefer)
            .bearer_auth(access_token)
            .timeout(REQUEST_TIMEOUT);
        if let Some(body) = &body {
            request = request.json(body);
        }

        let response = request
            .send()
            .await
            .map_err(|error| anyhow!(error).context("request to the session service failed"))?;
        let status = response.status();
        let text = response.text().await.map_err(|error| {
            anyhow!(error).context("failed to read the session service response")
        })?;
        if !status.is_success() {
            // The body names the violated policy or constraint; it holds nothing secret.
            let detail: String = text.chars().take(200).collect();
            bail!("the session service answered with status {status}: {detail}");
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text)
            .context("the session service returned a response that is not JSON")
    }
}

#[derive(Clone, Copy)]
enum Method {
    Get,
    Post,
    /// A POST that updates rows that already exist.
    Upsert,
    Patch,
    Delete,
}

fn first_row(rows: &Value) -> Option<&Value> {
    rows.as_array().and_then(|rows| rows.first())
}

/// The database knows two roles. Whoever may type may do everything a viewer can do here.
fn role_name(role: Role) -> &'static str {
    match role {
        Role::Reader => "reader",
        Role::Executor | Role::Full => "executor",
    }
}

fn parse_role(name: &str) -> Option<Role> {
    match name {
        "reader" => Some(Role::Reader),
        "executor" => Some(Role::Executor),
        _ => None,
    }
}
