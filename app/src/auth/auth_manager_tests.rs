use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use warpui::{App, SingletonEntity};

use super::{AuthManager, AuthManagerEvent};
use crate::auth::auth_view_modal::AuthRedirectPayload;
use crate::auth::credentials::{Credentials, RefreshToken};
use crate::auth::user::{FirebaseAuthTokens, TEST_USER_UID};
use crate::auth::{AuthStateProvider, UserUid};
use crate::server::server_api::auth::UserAuthenticationError;
use crate::ServerApiProvider;

fn initialize_app(app: &mut App) {
    app.add_singleton_model(|_ctx| ServerApiProvider::new_for_test());
    app.add_singleton_model(|_| AuthStateProvider::new_for_test());
    app.add_singleton_model(AuthManager::new_for_test);
}

/// Subscribes to `AuthManager` events and returns a flag that becomes `true`
/// if an `AuthFailed(InvalidStateParameter)` event is observed.
fn track_invalid_state_failures(app: &mut App) -> Arc<AtomicBool> {
    let saw_invalid_state = Arc::new(AtomicBool::new(false));
    let saw_invalid_state_for_closure = saw_invalid_state.clone();
    app.update(|ctx| {
        ctx.subscribe_to_model(&AuthManager::handle(ctx), move |_, event, _| {
            if matches!(
                event,
                AuthManagerEvent::AuthFailed(UserAuthenticationError::InvalidStateParameter)
            ) {
                saw_invalid_state_for_closure.store(true, Ordering::Relaxed);
            }
        });
    });
    saw_invalid_state
}

/// After a logged-in user successfully completes auth, pressing the browser's
/// "Take me to Warp" button a second time should silently drop the stale
/// redirect rather than surface an `InvalidStateParameter` error.
#[test]
fn test_duplicate_redirect_for_logged_in_user_is_silently_ignored() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        // Fail immediately if we see InvalidStateParameter at any point.
        app.update(|ctx| {
            ctx.subscribe_to_model(&AuthManager::handle(ctx), move |_, event, _| {
                if matches!(
                    event,
                    AuthManagerEvent::AuthFailed(UserAuthenticationError::InvalidStateParameter)
                ) {
                    panic!("Test failed: Received InvalidStateParameter error");
                }
            });
        });

        // Generate a state token and create the auth payload that we'll use for both calls.
        // The incoming user_uid matches the default test user so the stale second redirect
        // qualifies for the silent-ignore branch.
        let auth_payload = AuthManager::handle(&app).update(&mut app, |auth_manager, _ctx| {
            let state = auth_manager.generate_auth_state();

            AuthRedirectPayload {
                refresh_token: RefreshToken::new("test_refresh_token"),
                user_uid: Some(UserUid::new(TEST_USER_UID)),
                deleted_anonymous_user: Some(false),
                state: Some(state),
            }
        });

        // First call: state validates and is consumed.
        AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
            auth_manager.initialize_user_from_auth_payload(auth_payload.clone(), true, ctx);
        });

        // The CSRF token must be single-use: successful validation clears it.
        AuthManager::handle(&app).update(&mut app, |auth_manager, _ctx| {
            assert!(
                auth_manager.pending_auth_state.is_none(),
                "pending_auth_state should be cleared after successful validation"
            );
        });

        // Second call with the same (now-consumed) state: the user is already
        // logged in as the test user and the incoming user_uid matches, so we
        // must silently drop the redirect without emitting any AuthFailed event.
        AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
            auth_manager.initialize_user_from_auth_payload(auth_payload, true, ctx);
        });
    });
}

/// When the user is fully logged out, a redirect carrying a state that does
/// not match the pending token must surface an `InvalidStateParameter` error.
#[test]
fn test_stale_state_when_logged_out_emits_invalid_state_parameter() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        // Clear the default test user so we're fully logged out.
        app.update(|ctx| {
            let auth_state = AuthStateProvider::as_ref(ctx).get();
            auth_state.set_user(None);
            auth_state.set_credentials(None);
        });

        let saw_invalid_state = track_invalid_state_failures(&mut app);

        // Generate a real pending state, then deliver a redirect whose state
        // doesn't match it.
        AuthManager::handle(&app).update(&mut app, |auth_manager, _ctx| {
            let _known_state = auth_manager.generate_auth_state();
        });

        let bogus_payload = AuthRedirectPayload {
            refresh_token: RefreshToken::new("test_refresh_token"),
            user_uid: Some(UserUid::new("some_user_uid")),
            deleted_anonymous_user: Some(false),
            state: Some("not_the_real_state".to_owned()),
        };

        AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
            auth_manager.initialize_user_from_auth_payload(bogus_payload, true, ctx);
        });

        assert!(
            saw_invalid_state.load(Ordering::Relaxed),
            "expected AuthFailed(InvalidStateParameter) when logged out and state does not match"
        );
    });
}

/// Even when a user is logged in, a redirect with a bad state and a `user_uid`
/// that does NOT match the current user must surface an `InvalidStateParameter`
/// error: the silent-ignore branch is reserved for redirects that target the
/// same user who is already authenticated.
#[test]
fn test_mismatched_state_with_different_user_uid_emits_invalid_state_parameter() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        let saw_invalid_state = track_invalid_state_failures(&mut app);

        // Test user is logged in by default; generate a pending state so the
        // validation below fails because the incoming state is different.
        AuthManager::handle(&app).update(&mut app, |auth_manager, _ctx| {
            let _known_state = auth_manager.generate_auth_state();
        });

        // Attacker-style payload: bogus state, plus a user_uid that differs
        // from the currently logged-in user's uid.
        let attacker_payload = AuthRedirectPayload {
            refresh_token: RefreshToken::new("attacker_refresh_token"),
            user_uid: Some(UserUid::new("not_the_current_user")),
            deleted_anonymous_user: Some(false),
            state: Some("not_the_real_state".to_owned()),
        };

        AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
            auth_manager.initialize_user_from_auth_payload(attacker_payload, true, ctx);
        });

        assert!(
            saw_invalid_state.load(Ordering::Relaxed),
            "expected AuthFailed(InvalidStateParameter) when incoming user_uid differs from current user"
        );
    });
}

/// `log_out` must clear any pending CSRF state from an auth flow that was
/// started but never completed, so the token cannot be replayed against the
/// next session in the same process.
#[test]
fn test_log_out_clears_pending_auth_state() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        // `log_out` clears user+credentials and then calls `persist`, which
        // routes to `PersistedUser::remove_from_secure_storage`. That requires
        // a `SecureStorage` singleton, so register a no-op one for this test.
        app.update(|ctx| {
            warpui_extras::secure_storage::register_noop("warp_test", ctx);
        });

        AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
            let _pending = auth_manager.generate_auth_state();
            assert!(
                auth_manager.pending_auth_state.is_some(),
                "precondition: generate_auth_state should populate pending_auth_state"
            );

            auth_manager.log_out(ctx);

            assert!(
                auth_manager.pending_auth_state.is_none(),
                "log_out should clear pending_auth_state"
            );
        });
    });
}

// These two tests verify that `persist` skips writing to secure storage under certain conditions.
// They rely on the fact that no secure storage singleton is registered in the test app: if
// `write_to_secure_storage` were ever called, it would panic trying to look up the unregistered
// singleton, causing the test to fail.

#[test]
fn test_persist_skips_when_refresh_token_is_empty() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        // Override default test credentials with Firebase tokens that have an empty refresh token.
        app.update(|ctx| {
            let tokens = FirebaseAuthTokens {
                id_token: String::new(),
                refresh_token: String::new(),
                expiration_time: chrono::Utc::now().fixed_offset() + chrono::Duration::days(365),
            };
            AuthStateProvider::as_ref(ctx)
                .get()
                .set_credentials(Some(Credentials::Firebase(tokens)));
        });

        AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
            auth_manager.persist(ctx);
        });
    });
}

#[test]
fn test_persist_skips_when_api_key_authenticated() {
    App::test((), |mut app| async move {
        initialize_app(&mut app);

        app.update(|ctx| {
            AuthStateProvider::as_ref(ctx)
                .get()
                .set_credentials(Some(Credentials::ApiKey {
                    key: "wk-test-key".to_owned(),
                    owner_type: None,
                }));
        });

        AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
            auth_manager.persist(ctx);
        });
    });
}

mod account_session {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use anyhow::anyhow;
    use firebase::FirebaseError;
    use instant::Duration;
    use warpui::{App, SingletonEntity};

    use super::super::{
        password_auth_error_message, refresh_failure_action, reveals_nothing_about_accounts,
        AuthManager, RefreshFailureAction, FIRST_REFRESH_RETRY_DELAY, MAX_REFRESH_RETRY_DELAY,
    };
    use crate::auth::auth_state::PersistAction;
    use crate::auth::credentials::Credentials;
    use crate::auth::user::{FirebaseAuthTokens, User, UserMetadata};
    use crate::auth::AuthStateProvider;
    use crate::server::server_api::auth::{
        AccountAuthError, MockAuthClient, UserAuthenticationError,
    };
    use crate::server::telemetry::context_provider::AppTelemetryContextProvider;
    use crate::ServerApiProvider;

    fn rejected(code: &str) -> AccountAuthError {
        AccountAuthError::Rejected {
            code: code.to_owned(),
            message: "the service's own words".to_owned(),
        }
    }

    fn session_tokens(refresh_token: &str) -> FirebaseAuthTokens {
        FirebaseAuthTokens {
            id_token: "access".to_owned(),
            refresh_token: refresh_token.to_owned(),
            expiration_time: chrono::Utc::now().fixed_offset() + chrono::Duration::hours(1),
        }
    }

    /// An app whose user is signed in to an account, with `auth_client` standing in for the
    /// account backend.
    fn initialize_signed_in_app(app: &mut App, auth_client: MockAuthClient) {
        app.add_singleton_model(AppTelemetryContextProvider::new_context_provider);
        app.add_singleton_model(|_ctx| ServerApiProvider::new_for_test());
        app.add_singleton_model(|_| AuthStateProvider::new_for_test());
        app.update(|ctx| {
            warpui_extras::secure_storage::register_noop("warp_test", ctx);
            AuthStateProvider::as_ref(ctx)
                .get()
                .set_credentials(Some(Credentials::Supabase(session_tokens("refresh-1"))));
        });
        app.add_singleton_model(move |ctx| {
            let mut auth_manager = AuthManager::new_for_test(ctx);
            auth_manager.auth_client = Arc::new(auth_client);
            auth_manager
        });
    }

    /// Lets the futures that the auth manager spawned run.
    async fn settle() {
        warpui::r#async::Timer::after(Duration::from_millis(50)).await;
    }

    #[test]
    fn a_network_failure_is_retried_with_growing_pauses() {
        let network_down =
            UserAuthenticationError::Unexpected(anyhow!("Tunnel connection failed: 503"));

        assert_eq!(
            refresh_failure_action(&network_down, 0),
            RefreshFailureAction::RetryAfter(FIRST_REFRESH_RETRY_DELAY)
        );
        assert_eq!(
            refresh_failure_action(&network_down, 1),
            RefreshFailureAction::RetryAfter(FIRST_REFRESH_RETRY_DELAY * 2)
        );
        assert_eq!(
            refresh_failure_action(&network_down, 3),
            RefreshFailureAction::RetryAfter(FIRST_REFRESH_RETRY_DELAY * 8)
        );
        // The pause stops growing, however long the outage lasts.
        for failed_attempts in [10, 40, u32::MAX] {
            assert_eq!(
                refresh_failure_action(&network_down, failed_attempts),
                RefreshFailureAction::RetryAfter(MAX_REFRESH_RETRY_DELAY)
            );
        }
    }

    #[test]
    fn only_a_definitive_rejection_asks_to_sign_in_again() {
        let details = || FirebaseError {
            code: 0,
            message: "refresh_token_not_found: gone".to_owned(),
        };
        assert_eq!(
            refresh_failure_action(&UserAuthenticationError::DeniedAccessToken(details()), 0),
            RefreshFailureAction::Reauthenticate
        );
        assert_eq!(
            refresh_failure_action(&UserAuthenticationError::UserAccountDisabled(details()), 5),
            RefreshFailureAction::Reauthenticate
        );

        // How the errors of the account backend are sorted into those two kinds.
        for code in [
            "refresh_token_not_found",
            "session_not_found",
            "user_banned",
        ] {
            let error: UserAuthenticationError = rejected(code).into();
            assert_eq!(
                refresh_failure_action(&error, 0),
                RefreshFailureAction::Reauthenticate,
                "{code}"
            );
        }
        for error in [
            rejected("over_request_rate_limit"),
            rejected("http_503"),
            AccountAuthError::Unexpected(anyhow!("connection reset")),
        ] {
            let error: UserAuthenticationError = error.into();
            assert!(matches!(
                refresh_failure_action(&error, 0),
                RefreshFailureAction::RetryAfter(_)
            ));
        }
    }

    #[test]
    fn a_failed_request_for_a_reset_code_does_not_reveal_whether_the_address_has_an_account() {
        // Failures that happen before the backend looks for the account can be shown.
        assert!(reveals_nothing_about_accounts(
            &AccountAuthError::Unexpected(anyhow!("offline"))
        ));
        assert!(reveals_nothing_about_accounts(&rejected(
            "over_email_send_rate_limit"
        )));
        assert!(reveals_nothing_about_accounts(&rejected(
            "validation_failed"
        )));
        // Anything else is answered like a success.
        assert!(!reveals_nothing_about_accounts(&rejected(
            "email_address_not_authorized"
        )));
        assert!(!reveals_nothing_about_accounts(&rejected(
            "email_address_invalid"
        )));
        assert!(!reveals_nothing_about_accounts(&rejected("user_banned")));
        assert!(!reveals_nothing_about_accounts(&rejected(
            "unexpected_failure"
        )));
    }

    #[test]
    fn rejections_are_described_in_the_apps_own_words() {
        for code in [
            "invalid_credentials",
            "weak_password",
            "same_password",
            "otp_expired",
            "over_email_send_rate_limit",
            "reauthentication_needed",
        ] {
            let message = password_auth_error_message(&rejected(code));
            assert!(!message.is_empty(), "{code}");
            assert!(!message.contains("the service's own words"), "{code}");
        }
        // A failure the app has no words for falls back to the service's.
        assert_eq!(
            password_auth_error_message(&rejected("something_new")),
            "the service's own words"
        );
    }

    #[test]
    fn a_startup_refresh_that_cannot_reach_the_backend_keeps_the_user_signed_in() {
        App::test((), |mut app| async move {
            let mut auth_client = MockAuthClient::new();
            auth_client
                .expect_refresh_account_session()
                .times(1)
                .returning(|| {
                    Err(UserAuthenticationError::Unexpected(anyhow!(
                        "Tunnel connection failed: 503"
                    )))
                });
            initialize_signed_in_app(&mut app, auth_client);

            AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
                auth_manager.refresh_user(ctx);
            });
            settle().await;

            app.read(|ctx| {
                let auth_state = AuthStateProvider::as_ref(ctx).get();
                assert!(auth_state.is_logged_in());
                assert!(!auth_state.needs_reauth());
                // A retry is under way: the first one comes seconds later, not now.
                assert_eq!(AuthManager::as_ref(ctx).failed_account_refreshes, 1);
            });
        });
    }

    #[test]
    fn a_startup_refresh_that_is_rejected_asks_to_sign_in_again() {
        App::test((), |mut app| async move {
            let mut auth_client = MockAuthClient::new();
            auth_client
                .expect_refresh_account_session()
                .times(1)
                .returning(|| Err(rejected("refresh_token_not_found").into()));
            initialize_signed_in_app(&mut app, auth_client);

            AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
                auth_manager.refresh_user(ctx);
            });
            settle().await;

            app.read(|ctx| {
                let auth_state = AuthStateProvider::as_ref(ctx).get();
                assert!(auth_state.needs_reauth());
                // The user is not signed out behind their back; the banner offers to sign in.
                assert!(auth_state.is_logged_in());
                assert_eq!(AuthManager::as_ref(ctx).failed_account_refreshes, 0);
            });
        });
    }

    #[test]
    fn a_refresh_made_elsewhere_completes_a_startup_sign_in_that_was_waiting_for_a_retry() {
        App::test((), |mut app| async move {
            let mut auth_client = MockAuthClient::new();
            // Only the startup attempt: the retry it scheduled is superseded below.
            auth_client
                .expect_refresh_account_session()
                .times(1)
                .returning(|| {
                    Err(UserAuthenticationError::Unexpected(anyhow!(
                        "Tunnel connection failed: 503"
                    )))
                });
            app.update(crate::settings::init_and_register_user_preferences);
            initialize_signed_in_app(&mut app, auth_client);
            let global_resources = crate::GlobalResourceHandles::mock(&mut app);
            app.add_singleton_model(|_| {
                crate::GlobalResourceHandlesProvider::new(global_resources)
            });

            let completions = Arc::new(AtomicUsize::new(0));
            let counter = completions.clone();
            app.update(|ctx| {
                ctx.subscribe_to_model(&AuthManager::handle(ctx), move |_, event, _| {
                    if matches!(event, super::super::AuthManagerEvent::AuthComplete) {
                        counter.fetch_add(1, Ordering::Relaxed);
                    }
                });
            });

            AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
                auth_manager.refresh_user(ctx);
            });
            settle().await;
            assert_eq!(completions.load(Ordering::Relaxed), 0);

            // A token was needed, say by a shared session, and that refresh got through.
            AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
                auth_manager.on_account_session_refreshed(User::test(), ctx);
            });
            assert_eq!(completions.load(Ordering::Relaxed), 1);

            // Later refreshes are routine and complete nothing again.
            AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
                auth_manager.on_account_session_refreshed(User::test(), ctx);
            });
            assert_eq!(completions.load(Ordering::Relaxed), 1);
        });
    }

    #[test]
    fn a_refreshed_session_is_stored_with_its_new_refresh_token_and_profile() {
        App::test((), |mut app| async move {
            initialize_signed_in_app(&mut app, MockAuthClient::new());

            let user = app.read(|ctx| {
                let auth_state = AuthStateProvider::as_ref(ctx).get();
                auth_state.set_needs_reauth(true);
                // What the auth session does when it has exchanged the refresh token.
                assert!(
                    auth_state.replace_supabase_tokens("refresh-1", session_tokens("refresh-2"))
                );
                User {
                    metadata: UserMetadata {
                        email: "someone@example.com".to_owned(),
                        display_name: Some("Renamed Elsewhere".to_owned()),
                        photo_url: None,
                    },
                    ..User::test()
                }
            });
            AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
                auth_manager.failed_account_refreshes = 3;
                auth_manager.on_account_session_refreshed(user, ctx);
                assert_eq!(auth_manager.failed_account_refreshes, 0);
            });

            app.read(|ctx| {
                let auth_state = AuthStateProvider::as_ref(ctx).get();
                assert!(!auth_state.needs_reauth());
                assert_eq!(
                    auth_state.display_name().as_deref(),
                    Some("Renamed Elsewhere")
                );
                // What gets written to secure storage is the rotated refresh token: the one
                // it replaces can't be used again.
                let PersistAction::Persist(persisted) = auth_state.persist_action() else {
                    panic!("an account session should be persisted");
                };
                assert_eq!(persisted.auth_tokens.refresh_token, "refresh-2");
                assert_eq!(
                    persisted.metadata.display_name.as_deref(),
                    Some("Renamed Elsewhere")
                );
            });
        });
    }

    #[test]
    fn logging_out_clears_the_local_session_even_when_the_backend_is_unreachable() {
        App::test((), |mut app| async move {
            let revocations = Arc::new(AtomicUsize::new(0));
            let mut auth_client = MockAuthClient::new();
            let counter = revocations.clone();
            auth_client
                .expect_sign_out_account()
                .returning(move |tokens| {
                    // The session to end on the backend is the one that was signed in.
                    assert_eq!(tokens.refresh_token, "refresh-1");
                    counter.fetch_add(1, Ordering::Relaxed);
                    Err(AccountAuthError::Unexpected(anyhow!("offline")))
                });
            initialize_signed_in_app(&mut app, auth_client);
            app.read(|ctx| {
                AuthStateProvider::as_ref(ctx).get().set_needs_reauth(true);
            });

            AuthManager::handle(&app).update(&mut app, |auth_manager, ctx| {
                auth_manager.log_out(ctx);
            });
            // Nothing waits for the backend: the credentials are gone right away.
            app.read(|ctx| {
                let auth_state = AuthStateProvider::as_ref(ctx).get();
                assert!(!auth_state.is_logged_in());
                assert!(auth_state.user_id().is_none());
                assert!(!auth_state.needs_reauth());
                assert!(matches!(auth_state.persist_action(), PersistAction::Remove));
            });

            settle().await;
            assert_eq!(revocations.load(Ordering::Relaxed), 1);
        });
    }
}
