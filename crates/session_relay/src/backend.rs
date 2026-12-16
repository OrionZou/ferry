//! The session records in the Supabase project's database, reached through its REST API.
//!
//! Every call is made as the signed-in account, so the project's row level security
//! policies decide what it may read or change.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _};
use async_io::Timer;
use futures::future::BoxFuture;
use serde::Deserialize;
use serde_json::{json, Value};
use session_sharing_protocol::common::Role;

use crate::host::Profile;
use crate::http::{HttpClient, HttpError, HttpMethod, HttpRequest};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// How often a request that did not get through is tried, and the pause after the first
/// failure, which grows with each further one.
const MAX_REQUEST_ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(500);

/// The most accounts that can be invited in one request, which the database enforces too.
const MAX_INVITEES: usize = 50;

/// Returns a currently valid access token of the signed-in account.
pub type TokenProvider = Arc<dyn Fn() -> BoxFuture<'static, anyhow::Result<String>> + Send + Sync>;

/// How to reach the Supabase project, and as whom.
#[derive(Clone)]
pub struct Backend {
    pub client: Arc<dyn HttpClient>,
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

/// The answer to a request to join a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JoinOutcome {
    Joined(Membership),
    /// The account took part in the session, which has ended since.
    Ended,
    /// The session does not exist, or is not open to this account.
    NoAccess,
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

    /// Joins the session as the signed-in account.
    pub async fn join_session(&self, session_id: &str) -> anyhow::Result<JoinOutcome> {
        let rows = self
            .request(
                Method::Post,
                "/rest/v1/rpc/join_shared_session",
                Some(json!({ "target_session_id": session_id })),
            )
            .await?;
        parse_join_outcome(&rows)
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
                &format!(
                    "/rest/v1/profiles?id=eq.{user_id}&select=display_name,avatar_url,is_anonymous"
                ),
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
            is_anonymous: row
                .and_then(|row| row.get("is_anonymous"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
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
                    // Invited accounts keep their access whatever happens to the link.
                    "via_link": false,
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

    /// Takes away the access of `user_id`, who cannot come back through the link until
    /// invited again.
    pub async fn remove_member(&self, session_id: &str, user_id: &str) -> anyhow::Result<()> {
        self.request(
            Method::Post,
            "/rest/v1/rpc/remove_shared_session_member",
            Some(json!({
                "target_session_id": session_id,
                "target_user_id": user_id,
            })),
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

    /// Writes the signed-in account's record of this device (a row of the `devices` table),
    /// creating it the first time. `record` must carry the device's `id`.
    /// Deletes the signed-in account and everything it owns. Its clipboard files are deleted
    /// first: the database deletes the account's rows, but can't delete files in Storage, and
    /// refuses while any are left.
    pub async fn delete_account(&self, user_id: &str) -> anyhow::Result<()> {
        self.remove_all_clipboard_objects(user_id)
            .await
            .context("could not delete the account's clipboard files")?;
        self.request(
            Method::Post,
            "/rest/v1/rpc/delete_my_account",
            Some(json!({})),
        )
        .await
        .map(|_| ())
    }

    pub async fn report_device(&self, record: Value) -> anyhow::Result<()> {
        self.request(
            Method::Upsert,
            "/rest/v1/devices?on_conflict=id",
            Some(record),
        )
        .await
        .map(|_| ())
    }

    /// The signed-in account's devices, most recently seen first.
    pub async fn devices(&self) -> anyhow::Result<Vec<Value>> {
        let rows = self
            .request(
                Method::Get,
                "/rest/v1/devices?select=*&order=last_seen.desc&limit=100",
                None,
            )
            .await?;
        match rows {
            Value::Array(rows) => Ok(rows),
            other => bail!("the device list came back as {other}"),
        }
    }

    /// Pairing requests (rows of `device_pairings`) addressed to the device `device_id` with
    /// one of `statuses`, oldest first. Pending ones that expired before `now` (RFC 3339) are
    /// left out.
    pub async fn device_pairings(
        &self,
        device_id: &str,
        statuses: &[&str],
        now: &str,
    ) -> anyhow::Result<Vec<Value>> {
        let rows = self
            .request(
                Method::Get,
                &format!(
                    "/rest/v1/device_pairings?select=id,requester_name,public_key,code,status,expires_at\
                     &target_device_id=eq.{}&status=in.({})&order=created_at.asc&limit=20",
                    checked_uuid(device_id)?,
                    statuses.join(",")
                ),
                None,
            )
            .await?;
        let Value::Array(rows) = rows else {
            bail!("the pairing requests came back as {rows}");
        };
        Ok(rows
            .into_iter()
            .filter(|row| {
                row["status"] != "pending"
                    || row["expires_at"].as_str().is_none_or(|expires| {
                        chrono::DateTime::parse_from_rfc3339(expires)
                            .ok()
                            .zip(chrono::DateTime::parse_from_rfc3339(now).ok())
                            .is_none_or(|(expires, now)| expires > now)
                    })
            })
            .collect())
    }

    /// Answers a pairing request: its new `status`, and when approved the login name and host
    /// key fingerprints.
    pub async fn update_device_pairing(&self, id: &str, update: Value) -> anyhow::Result<()> {
        self.request(
            Method::Patch,
            &format!("/rest/v1/device_pairings?id=eq.{}", checked_uuid(id)?),
            Some(update),
        )
        .await
        .map(|_| ())
    }

    /// Writes rows of the `device_links` table for one device (each must carry `from_device`
    /// and `target_key`), replacing those with the same target.
    pub async fn report_device_links(&self, rows: Vec<Value>) -> anyhow::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        self.request(
            Method::Upsert,
            "/rest/v1/device_links?on_conflict=from_device,target_key",
            Some(Value::Array(rows)),
        )
        .await
        .map(|_| ())
    }

    /// Removes the links of `from_device` to targets other than `keep`.
    pub async fn remove_other_device_links(
        &self,
        from_device: &str,
        keep: &[String],
    ) -> anyhow::Result<()> {
        let from_device = uuid::Uuid::parse_str(from_device)?;
        let mut path = format!("/rest/v1/device_links?from_device=eq.{from_device}");
        if !keep.is_empty() {
            let list = keep
                .iter()
                .map(|key| postgrest_quoted(key))
                .collect::<Vec<_>>()
                .join(",");
            path.push_str("&target_key=not.in.(");
            path.push_str(&percent_encode(&list));
            path.push(')');
        }
        self.request(Method::Delete, &path, None).await.map(|_| ())
    }

    /// Writes rows of the `device_visitors` table for one device (each must carry `device` and
    /// `visitor_key`), replacing those with the same visitor.
    pub async fn report_device_visitors(&self, rows: Vec<Value>) -> anyhow::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        self.request(
            Method::Upsert,
            "/rest/v1/device_visitors?on_conflict=device,visitor_key",
            Some(Value::Array(rows)),
        )
        .await
        .map(|_| ())
    }

    /// Removes the visitors of `device` other than `keep`.
    pub async fn remove_other_device_visitors(
        &self,
        device: &str,
        keep: &[String],
    ) -> anyhow::Result<()> {
        let device = uuid::Uuid::parse_str(device)?;
        let mut path = format!("/rest/v1/device_visitors?device=eq.{device}");
        if !keep.is_empty() {
            let list = keep
                .iter()
                .map(|key| postgrest_quoted(key))
                .collect::<Vec<_>>()
                .join(",");
            path.push_str("&visitor_key=not.in.(");
            path.push_str(&percent_encode(&list));
            path.push(')');
        }
        self.request(Method::Delete, &path, None).await.map(|_| ())
    }

    /// The visitors of all of the signed-in account's devices.
    pub async fn device_visitors(&self) -> anyhow::Result<Vec<Value>> {
        let rows = self
            .request(
                Method::Get,
                "/rest/v1/device_visitors?select=*&limit=2000",
                None,
            )
            .await?;
        match rows {
            Value::Array(rows) => Ok(rows),
            other => bail!("the device visitors came back as {other}"),
        }
    }

    /// The links of all of the signed-in account's devices.
    pub async fn device_links(&self) -> anyhow::Result<Vec<Value>> {
        let rows = self
            .request(
                Method::Get,
                "/rest/v1/device_links?select=*&limit=2000",
                None,
            )
            .await?;
        match rows {
            Value::Array(rows) => Ok(rows),
            other => bail!("the device links came back as {other}"),
        }
    }

    /// Makes a request, repeating it a few times when it did not get through: proxies and
    /// flaky networks fail requests now and then before they reach the service.
    pub(crate) async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<Value> {
        let mut attempt = 1;
        loop {
            match self.request_once(method, path, body.as_ref()).await {
                Err(RequestError::Transient(error)) if attempt < MAX_REQUEST_ATTEMPTS => {
                    log::info!("Retrying a request to the session service: {error:#}");
                    Timer::after(RETRY_DELAY * attempt).await;
                    attempt += 1;
                }
                Err(RequestError::Transient(error) | RequestError::Fatal(error)) => {
                    return Err(error)
                }
                Ok(value) => return Ok(value),
            }
        }
    }

    async fn request_once(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Value, RequestError> {
        let access_token = (self.access_token)().await.map_err(RequestError::Fatal)?;
        let prefer = match method {
            Method::Upsert => "return=representation,resolution=merge-duplicates",
            Method::Get | Method::Post | Method::Patch | Method::Delete => "return=representation",
        };
        let mut headers = vec![
            ("apikey", self.api_key.clone()),
            ("Prefer", prefer.to_owned()),
            ("Authorization", format!("Bearer {access_token}")),
        ];
        let body = body.map(|body| {
            headers.push(("Content-Type", "application/json".to_owned()));
            body.to_string().into_bytes()
        });
        let request = HttpRequest {
            method: match method {
                Method::Get => HttpMethod::Get,
                Method::Post | Method::Upsert => HttpMethod::Post,
                Method::Patch => HttpMethod::Patch,
                Method::Delete => HttpMethod::Delete,
            },
            url: format!("{}{path}", self.project_url),
            headers,
            body,
            timeout: REQUEST_TIMEOUT,
        };

        let response = self
            .client
            .send(request)
            .await
            .map_err(|error| match error {
                // Nothing was received when sending failed, so the request may be repeated.
                HttpError::NotSent(error) => {
                    RequestError::Transient(error.context("request to the session service failed"))
                }
                HttpError::CutShort(error) => RequestError::Fatal(
                    error.context("failed to read the session service response"),
                ),
            })?;
        let status = response.status;
        let text = String::from_utf8_lossy(&response.body).into_owned();
        if !response.is_success() {
            // The body names the violated policy or constraint; it holds nothing secret.
            let detail: String = text.chars().take(200).collect();
            let error = anyhow!("the session service answered with status {status}: {detail}");
            return Err(if is_transient_status(status) {
                RequestError::Transient(error)
            } else {
                RequestError::Fatal(error)
            });
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text)
            .context("the session service returned a response that is not JSON")
            .map_err(RequestError::Fatal)
    }
}

enum RequestError {
    /// The request did not reach the service, or the service was briefly unavailable.
    Transient(anyhow::Error),
    Fatal(anyhow::Error),
}

/// Statuses with which a gateway or proxy says that the service could not be reached, so
/// the request was not carried out.
fn is_transient_status(status: u16) -> bool {
    matches!(status, 502..=504)
}

/// Reads the answer of `join_shared_session`.
fn parse_join_outcome(rows: &Value) -> anyhow::Result<JoinOutcome> {
    #[derive(Deserialize)]
    struct Row {
        owner_id: String,
        role: Option<String>,
        is_owner: bool,
        has_ended: bool,
    }

    let Some(row) = first_row(rows) else {
        return Ok(JoinOutcome::NoAccess);
    };
    let row = Row::deserialize(row).context("unexpected answer when joining a session")?;
    if row.has_ended {
        return Ok(JoinOutcome::Ended);
    }
    let role = if row.is_owner {
        Role::Executor
    } else {
        match row.role.as_deref().and_then(parse_role) {
            Some(role) => role,
            None => return Ok(JoinOutcome::NoAccess),
        }
    };
    Ok(JoinOutcome::Joined(Membership {
        owner_id: row.owner_id,
        role,
        is_owner: row.is_owner,
    }))
}

#[derive(Clone, Copy)]
pub(crate) enum Method {
    Get,
    Post,
    /// A POST that updates rows that already exist.
    Upsert,
    Patch,
    Delete,
}

/// A value in a PostgREST `in.(...)` list: double-quoted, with `"` and `\` escaped, so that
/// commas and parentheses in it are taken literally.
fn postgrest_quoted(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Percent-encodes what may not appear as is in a URL's query.
pub(crate) fn percent_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b',' | b':' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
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

#[cfg(test)]
#[path = "backend_tests.rs"]
mod tests;

/// `id` when it looks like a UUID, so that it can go into a query string as it is.
fn checked_uuid(id: &str) -> anyhow::Result<&str> {
    let valid = id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    if !valid {
        bail!("{id:?} is not an id");
    }
    Ok(id)
}
