use std::sync::Arc;

use chrono::Utc;
use futures::executor::block_on;
use warp_server_auth::auth_state::AuthState;
use warp_server_auth::credentials::{AuthToken, Credentials, LoginToken};
use warp_server_auth::user::FirebaseAuthTokens;

use super::AuthSession;

fn session_with_state(
    auth_state: Arc<AuthState>,
) -> (AuthSession, async_channel::Receiver<super::AuthEvent>) {
    let (event_sender, event_receiver) = async_channel::unbounded();
    let session = AuthSession::new(
        Arc::new(http_client::Client::new()),
        auth_state,
        event_sender,
    );
    (session, event_receiver)
}

#[test]
fn bearer_credentials_are_returned_without_session_refresh_events() {
    let auth_state = Arc::new(AuthState::new_logged_out_for_test());
    auth_state.set_credentials(Some(Credentials::Bearer("daemon-token".to_string())));
    let (session, event_receiver) = session_with_state(auth_state);

    assert!(!session.allowed_to_refresh_token());
    let token = block_on(session.get_or_refresh_access_token()).unwrap();

    assert!(matches!(token, AuthToken::Bearer(token) if token == "daemon-token"));
    assert!(event_receiver.try_recv().is_err());
}

#[test]
fn unexpired_firebase_credentials_return_cached_token_without_refresh_events() {
    let auth_state = Arc::new(AuthState::new_logged_out_for_test());
    auth_state.set_credentials(Some(Credentials::Firebase(FirebaseAuthTokens {
        id_token: "cached-token".to_string(),
        refresh_token: "refresh-token".to_string(),
        expiration_time: Utc::now().fixed_offset() + chrono::Duration::hours(1),
    })));
    let (session, event_receiver) = session_with_state(auth_state);

    let token = block_on(session.get_or_refresh_access_token()).unwrap();

    assert!(matches!(token, AuthToken::Firebase(token) if token == "cached-token"));
    assert!(event_receiver.try_recv().is_err());
}

#[test]
fn api_key_exchange_defers_owner_type_until_user_properties_are_fetched() {
    let auth_state = Arc::new(AuthState::new_logged_out_for_test());
    let (session, _) = session_with_state(auth_state);

    let credentials =
        block_on(session.exchange_credentials(LoginToken::ApiKey("api-key".to_string()))).unwrap();

    assert!(matches!(
        credentials,
        Credentials::ApiKey {
            key,
            owner_type: None
        } if key == "api-key"
    ));
}

mod account_session {
    use std::cell::Cell;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use anyhow::anyhow;
    use chrono::{DateTime, FixedOffset};
    use warp_server_auth::UserUid;
    use warp_server_auth::user::{PrincipalType, User, UserMetadata};

    use super::super::{AuthEvent, RefreshMode, account_token_needs_refresh};
    use super::*;
    use crate::auth::UserAuthenticationError;
    use crate::auth::supabase::{AccountAuthError, AccountLogin};

    fn tokens(access: &str, refresh: &str, lifetime: chrono::Duration) -> FirebaseAuthTokens {
        FirebaseAuthTokens {
            id_token: access.to_owned(),
            refresh_token: refresh.to_owned(),
            expiration_time: Utc::now().fixed_offset() + lifetime,
        }
    }

    fn login(access: &str, refresh: &str) -> AccountLogin {
        AccountLogin {
            user: User {
                local_id: UserUid::new("user-1"),
                metadata: UserMetadata {
                    email: "someone@example.com".to_owned(),
                    display_name: Some("Renamed".to_owned()),
                    photo_url: None,
                },
                is_onboarded: true,
                needs_sso_link: false,
                anonymous_user_type: None,
                is_on_work_domain: false,
                linked_at: None,
                personal_object_limits: None,
                principal_type: PrincipalType::User,
                global_skills: Vec::new(),
            },
            tokens: tokens(access, refresh, chrono::Duration::hours(1)),
        }
    }

    fn signed_in(
        tokens: FirebaseAuthTokens,
    ) -> (
        Arc<AuthState>,
        AuthSession,
        async_channel::Receiver<AuthEvent>,
    ) {
        let auth_state = Arc::new(AuthState::new_logged_out_for_test());
        auth_state.set_credentials(Some(Credentials::Supabase(tokens)));
        let (session, events) = session_with_state(auth_state.clone());
        (auth_state, session, events)
    }

    fn stored_tokens(auth_state: &AuthState) -> FirebaseAuthTokens {
        match auth_state.credentials() {
            Some(Credentials::Supabase(tokens)) => tokens,
            other => panic!("expected an account session, got {other:?}"),
        }
    }

    /// Resolves the second time it is polled, like a request that is on its way.
    struct YieldOnce(bool);

    impl Future for YieldOnce {
        type Output = ();

        fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
            if self.0 {
                return Poll::Ready(());
            }
            self.0 = true;
            context.waker().wake_by_ref();
            Poll::Pending
        }
    }

    #[test]
    fn a_token_is_replaced_five_minutes_before_it_expires() {
        let now: DateTime<FixedOffset> = Utc::now().fixed_offset();
        let expires_in = |seconds| now + chrono::Duration::seconds(seconds);

        assert!(!account_token_needs_refresh(expires_in(3600), now));
        assert!(!account_token_needs_refresh(expires_in(301), now));
        assert!(account_token_needs_refresh(expires_in(300), now));
        assert!(account_token_needs_refresh(expires_in(1), now));
        assert!(account_token_needs_refresh(expires_in(-3600), now));
    }

    #[test]
    fn a_fresh_token_is_used_as_it_is() {
        let (auth_state, session, events) =
            signed_in(tokens("access-1", "refresh-1", chrono::Duration::hours(1)));

        let result = block_on(
            session.refresh_account_session_with(RefreshMode::IfExpiring, |_| async {
                panic!("a fresh token must not be refreshed")
            }),
        )
        .unwrap();

        assert_eq!(result.id_token, "access-1");
        assert_eq!(stored_tokens(&auth_state).refresh_token, "refresh-1");
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn an_expiring_token_is_refreshed_and_the_rotated_refresh_token_is_kept() {
        let (auth_state, session, events) = signed_in(tokens(
            "access-1",
            "refresh-1",
            chrono::Duration::minutes(2),
        ));

        let result = block_on(session.refresh_account_session_with(
            RefreshMode::IfExpiring,
            |refresh_token| async move {
                assert_eq!(refresh_token, "refresh-1");
                Ok(login("access-2", "refresh-2"))
            },
        ))
        .unwrap();

        assert_eq!(result.id_token, "access-2");
        let stored = stored_tokens(&auth_state);
        assert_eq!(stored.id_token, "access-2");
        assert_eq!(stored.refresh_token, "refresh-2");
        // Subscribers are told to write the new refresh token to secure storage, and get
        // the account's current profile.
        let Ok(AuthEvent::AccountSessionRefreshed { user }) = events.try_recv() else {
            panic!("expected the refreshed session to be announced");
        };
        assert_eq!(user.metadata.display_name.as_deref(), Some("Renamed"));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn a_forced_refresh_exchanges_a_token_that_is_still_fresh() {
        let (auth_state, session, _events) =
            signed_in(tokens("access-1", "refresh-1", chrono::Duration::hours(1)));

        block_on(
            session.refresh_account_session_with(RefreshMode::Always, |_| async {
                Ok(login("access-2", "refresh-2"))
            }),
        )
        .unwrap();

        assert_eq!(stored_tokens(&auth_state).refresh_token, "refresh-2");
    }

    #[test]
    fn concurrent_callers_share_one_refresh() {
        let (auth_state, session, events) = signed_in(tokens(
            "access-1",
            "refresh-1",
            chrono::Duration::seconds(-10),
        ));
        let exchanges = Cell::new(0);
        let exchange = |refresh_token: String| {
            let exchanges = &exchanges;
            async move {
                // A refresh token can be spent once: a second exchange of the same one is
                // what the single flight has to prevent.
                assert_eq!(refresh_token, "refresh-1");
                exchanges.set(exchanges.get() + 1);
                YieldOnce(false).await;
                Ok(login("access-2", "refresh-2"))
            }
        };

        let (first, second, third) = block_on(async {
            futures::join!(
                session.refresh_account_session_with(RefreshMode::IfExpiring, exchange),
                session.refresh_account_session_with(RefreshMode::IfExpiring, exchange),
                session.refresh_account_session_with(RefreshMode::Always, exchange),
            )
        });

        assert_eq!(exchanges.get(), 1);
        for result in [first, second, third] {
            assert_eq!(result.unwrap().id_token, "access-2");
        }
        assert_eq!(stored_tokens(&auth_state).refresh_token, "refresh-2");
        assert!(matches!(
            events.try_recv(),
            Ok(AuthEvent::AccountSessionRefreshed { .. })
        ));
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn a_transient_failure_keeps_the_session_and_does_not_ask_to_sign_in_again() {
        let (auth_state, session, events) = signed_in(tokens(
            "access-1",
            "refresh-1",
            chrono::Duration::seconds(-10),
        ));

        let result = block_on(session.refresh_account_session_with(
            RefreshMode::IfExpiring,
            |_| async {
                Err(AccountAuthError::Unexpected(anyhow!(
                    "Tunnel connection failed: 503"
                )))
            },
        ));

        assert!(matches!(
            result,
            Err(UserAuthenticationError::Unexpected(_))
        ));
        assert_eq!(stored_tokens(&auth_state).refresh_token, "refresh-1");
        assert!(events.try_recv().is_err());

        // The next use tries again, with the same refresh token.
        let result = block_on(session.refresh_account_session_with(
            RefreshMode::IfExpiring,
            |refresh_token| async move {
                assert_eq!(refresh_token, "refresh-1");
                Ok(login("access-2", "refresh-2"))
            },
        ));
        assert_eq!(result.unwrap().id_token, "access-2");
    }

    #[test]
    fn a_definitive_rejection_asks_to_sign_in_again() {
        for code in [
            "refresh_token_not_found",
            "session_not_found",
            "user_banned",
        ] {
            let (auth_state, session, events) = signed_in(tokens(
                "access-1",
                "refresh-1",
                chrono::Duration::seconds(-10),
            ));

            let result = block_on(session.refresh_account_session_with(
                RefreshMode::Always,
                |_| async {
                    Err(AccountAuthError::Rejected {
                        code: code.to_owned(),
                        message: "rejected".to_owned(),
                    })
                },
            ));

            assert!(result.is_err(), "{code}");
            assert!(
                matches!(events.try_recv(), Ok(AuthEvent::NeedsReauth)),
                "{code}"
            );
            // The user stays signed in locally until they choose what to do.
            assert_eq!(stored_tokens(&auth_state).refresh_token, "refresh-1");
        }
    }

    #[test]
    fn a_refresh_that_finishes_after_logging_out_does_not_sign_back_in() {
        let (auth_state, session, events) = signed_in(tokens(
            "access-1",
            "refresh-1",
            chrono::Duration::seconds(-10),
        ));

        let state = auth_state.clone();
        let result = block_on(session.refresh_account_session_with(
            RefreshMode::IfExpiring,
            |_| async move {
                state.set_credentials(None);
                Ok(login("access-2", "refresh-2"))
            },
        ));

        assert!(result.is_err());
        assert!(auth_state.credentials().is_none());
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn a_refresh_does_not_overwrite_a_session_that_replaced_it() {
        let (auth_state, session, _events) = signed_in(tokens(
            "access-1",
            "refresh-1",
            chrono::Duration::seconds(-10),
        ));

        let state = auth_state.clone();
        let result = block_on(session.refresh_account_session_with(
            RefreshMode::IfExpiring,
            |_| async move {
                // The user signed in again (or changed their password) meanwhile.
                state.set_credentials(Some(Credentials::Supabase(tokens(
                    "other-access",
                    "other-refresh",
                    chrono::Duration::hours(1),
                ))));
                Ok(login("access-2", "refresh-2"))
            },
        ));

        assert!(result.is_err());
        assert_eq!(stored_tokens(&auth_state).refresh_token, "other-refresh");
    }

    #[test]
    fn nothing_is_refreshed_without_an_account_session() {
        let auth_state = Arc::new(AuthState::new_logged_out_for_test());
        let (session, _events) = session_with_state(auth_state);

        let result = block_on(
            session.refresh_account_session_with(RefreshMode::Always, |_| async {
                panic!("there is no refresh token to exchange")
            }),
        );
        assert!(result.is_err());
    }
}
