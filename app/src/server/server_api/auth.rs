use thiserror::Error;
pub use warp_server_client::auth::oauth_callback::{
    OAuthCallback, OAuthCallbackListener, OAuthWaitError,
};
#[cfg(test)]
pub use warp_server_client::auth::MockAuthClient;
pub use warp_server_client::auth::{
    new_oauth_pkce_pair, oauth_authorize_url, AccountAuthError, AccountLogin, AccountUpdate,
    AuthClient, EmailCodeKind, FetchUserResult, OAuthProvider, SignUpOutcome, SyncedUserSettings,
    UserAuthenticationError, MAX_DISPLAY_NAME_LENGTH, MIN_PASSWORD_LENGTH,
};

#[derive(Error, Debug)]
/// Error type when creating anonymous users.
pub enum AnonymousUserCreationError {
    #[error("The network request to create the anonymous user failed")]
    CreationFailed,

    #[error("Received a user facing error: {0}")]
    UserFacingError(String),

    /// Failure that occurs after the user is created, but the ID token could not be fetched.
    #[error("The user was created, but the ID token could not be fetched")]
    UserAuthenticationFailed(#[from] UserAuthenticationError),

    #[error("Failed to create anonymous user with unknown error")]
    Unknown,
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
