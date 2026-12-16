//! Where shared sessions travel in this build: the Realtime channels of its own Supabase
//! project, with the sharer's app as the authority, instead of Warp's session-sharing
//! server. See the `session_relay` crate.

use std::sync::Arc;

use futures::future::BoxFuture;
use futures::FutureExt as _;
use session_relay::backend::Backend;
use session_relay::host::Profile;
use session_relay::transport::Identity;
use warp_server_client::auth::supabase;
use warpui::{AppContext, SingletonEntity};

use crate::auth::AuthStateProvider;
use crate::server::server_api::ServerApiProvider;

/// What is needed to reach a shared session as the signed-in account.
#[derive(Clone)]
pub struct RelayAccess {
    pub backend: Backend,
    pub identity: Identity,
}

/// Returns `None` when nobody is signed in to an account. Sharing and viewing both require
/// one: access to a session is granted to accounts.
pub fn relay_access(ctx: &AppContext) -> Option<RelayAccess> {
    let auth_state = AuthStateProvider::as_ref(ctx).get();
    auth_state.credentials()?.as_supabase()?;
    let user_id = auth_state.user_id()?.as_string();
    let email = auth_state.user_email().filter(|email| !email.is_empty());
    let display_name = auth_state
        .display_name()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            // The part before the `@` is how the account's profile is named by default.
            email
                .as_deref()
                .and_then(|email| email.split('@').next())
                .map(str::to_owned)
        })
        .unwrap_or_default();

    let server_api = ServerApiProvider::as_ref(ctx);
    let auth_client = server_api.get_auth_client();
    Some(RelayAccess {
        backend: Backend {
            client: server_api.get_http_client(),
            project_url: supabase::project_url(),
            api_key: supabase::publishable_key(),
            access_token: Arc::new(move || -> BoxFuture<'static, anyhow::Result<String>> {
                let auth_client = auth_client.clone();
                async move { auth_client.account_access_token().await }.boxed()
            }),
        },
        identity: Identity {
            user_id,
            profile: Profile {
                display_name,
                photo_url: auth_state.user_photo_url(),
                email,
                is_anonymous: false,
            },
        },
    })
}
