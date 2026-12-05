use super::*;

#[test]
fn parses_a_session_into_a_user_and_tokens() {
    let response = serde_json::json!({
        "access_token": "access",
        "token_type": "bearer",
        "expires_in": 3600,
        "refresh_token": "refresh",
        "user": {
            "id": "0b0e7f0c-6f0f-4f6e-9d53-0e0f1c1d2e3f",
            "email": "someone@example.com",
            "user_metadata": { "full_name": " Some One ", "avatar_url": "" }
        }
    });

    let before = Local::now();
    let login = parse_session(&response).expect("session should parse");

    assert_eq!(
        login.user.local_id.as_string(),
        "0b0e7f0c-6f0f-4f6e-9d53-0e0f1c1d2e3f"
    );
    assert_eq!(login.user.metadata.email, "someone@example.com");
    assert_eq!(
        login.user.metadata.display_name.as_deref(),
        Some("Some One")
    );
    assert_eq!(login.user.metadata.photo_url, None);
    assert!(!login.user.is_user_anonymous());
    assert_eq!(login.tokens.id_token, "access");
    assert_eq!(login.tokens.refresh_token, "refresh");
    let lifetime = login.tokens.expiration_time.signed_duration_since(before);
    assert!((3599..=3605).contains(&lifetime.num_seconds()));
}

#[test]
fn a_session_without_tokens_is_an_error() {
    let response = serde_json::json!({ "id": "abc", "email": "someone@example.com" });
    assert!(matches!(
        parse_session(&response),
        Err(AccountAuthError::Unexpected(_))
    ));
}

#[test]
fn parses_current_error_format() {
    let error = parse_error(
        400,
        r#"{"code":400,"error_code":"invalid_credentials","msg":"Invalid login credentials"}"#,
    );
    let AccountAuthError::Rejected { code, message } = &error else {
        panic!("expected a rejection, got {error:?}");
    };
    assert_eq!(code, "invalid_credentials");
    assert_eq!(message, "Invalid login credentials");
    assert!(!error.is_session_ended());
    assert!(!error.is_account_unavailable());
}

#[test]
fn parses_oauth_style_error_format() {
    let error = parse_error(
        400,
        r#"{"error":"invalid_grant","error_description":"Invalid Refresh Token"}"#,
    );
    assert!(matches!(
        error,
        AccountAuthError::Rejected { code, message }
            if code == "invalid_grant" && message == "Invalid Refresh Token"
    ));
}

#[test]
fn classifies_ended_sessions_and_unavailable_accounts() {
    let ended = parse_error(
        400,
        r#"{"code":400,"error_code":"refresh_token_not_found","msg":"Invalid Refresh Token: Refresh Token Not Found"}"#,
    );
    assert!(ended.is_session_ended());
    assert!(!ended.is_account_unavailable());

    let banned = parse_error(
        400,
        r#"{"code":400,"error_code":"user_banned","msg":"User is banned"}"#,
    );
    assert!(banned.is_account_unavailable());
    assert!(!banned.is_session_ended());
}

#[test]
fn a_non_json_error_body_is_unexpected() {
    assert!(matches!(
        parse_error(502, "<html>Bad Gateway</html>"),
        AccountAuthError::Unexpected(_)
    ));
}

#[test]
fn a_sign_up_without_a_session_needs_confirmation() {
    // What the project answers when it requires the email address to be confirmed.
    let response = serde_json::json!({
        "id": "0b0e7f0c-6f0f-4f6e-9d53-0e0f1c1d2e3f",
        "email": "someone@example.com",
        "confirmation_sent_at": "2026-11-29T10:00:00Z",
        "user_metadata": {}
    });
    assert!(matches!(
        parse_sign_up(&response),
        Ok(SignUpOutcome::ConfirmationRequired)
    ));
}

#[test]
fn a_sign_up_for_a_confirmed_account_is_already_registered() {
    // The project sends no email here and answers with a user that has no identities.
    let response = serde_json::json!({
        "id": "0b0e7f0c-6f0f-4f6e-9d53-0e0f1c1d2e3f",
        "email": "someone@example.com",
        "identities": [],
        "user_metadata": {}
    });
    let Err(error) = parse_sign_up(&response) else {
        panic!("expected the address to be taken");
    };
    assert_eq!(error.code(), Some("user_already_exists"));
}

#[test]
fn a_sign_up_with_identities_needs_confirmation() {
    let response = serde_json::json!({
        "id": "0b0e7f0c-6f0f-4f6e-9d53-0e0f1c1d2e3f",
        "email": "someone@example.com",
        "identities": [{ "provider": "email" }]
    });
    assert!(matches!(
        parse_sign_up(&response),
        Ok(SignUpOutcome::ConfirmationRequired)
    ));
}

#[test]
fn a_sign_up_with_a_session_is_signed_in() {
    let response = serde_json::json!({
        "access_token": "access",
        "expires_in": 3600,
        "refresh_token": "refresh",
        "user": { "id": "abc", "email": "someone@example.com" }
    });
    let Ok(SignUpOutcome::SignedIn(login)) = parse_sign_up(&response) else {
        panic!("expected to be signed in");
    };
    assert_eq!(login.tokens.refresh_token, "refresh");
    // An account without a name in its metadata has no display name.
    assert_eq!(login.user.metadata.display_name, None);
}

#[test]
fn an_updated_account_is_read_from_the_bare_user() {
    let response = serde_json::json!({
        "id": "0b0e7f0c-6f0f-4f6e-9d53-0e0f1c1d2e3f",
        "email": "someone@example.com",
        "user_metadata": { "display_name": "New Name", "full_name": "Old Name" }
    });
    let user = UserBody::deserialize(&response)
        .expect("user should parse")
        .into_user();
    assert_eq!(user.metadata.display_name.as_deref(), Some("New Name"));
    assert_eq!(user.metadata.email, "someone@example.com");
}

#[test]
fn an_account_update_only_sends_what_changes() {
    let name_only = AccountUpdate {
        display_name: Some("New Name".to_owned()),
        ..Default::default()
    };
    assert_eq!(
        name_only.to_body(),
        serde_json::json!({ "data": { "display_name": "New Name" } })
    );

    let password = AccountUpdate {
        password: Some("new-secret".to_owned()),
        current_password: Some("old-secret".to_owned()),
        display_name: None,
    };
    assert_eq!(
        password.to_body(),
        serde_json::json!({ "password": "new-secret", "current_password": "old-secret" })
    );
}

#[test]
fn an_account_update_does_not_show_passwords_when_debug_printed() {
    let update = AccountUpdate {
        password: Some("new-secret".to_owned()),
        current_password: Some("old-secret".to_owned()),
        display_name: Some("Name".to_owned()),
    };
    let printed = format!("{update:?}");
    assert!(!printed.contains("new-secret"));
    assert!(!printed.contains("old-secret"));
    assert!(printed.contains("Name"));
}

#[test]
fn email_codes_are_verified_under_supabases_names() {
    assert_eq!(EmailCodeKind::SignUp.verification_type(), "signup");
    assert_eq!(EmailCodeKind::Recovery.verification_type(), "recovery");
}

#[test]
fn parses_the_rejections_of_codes_and_passwords() {
    let wrong_code = parse_error(
        403,
        r#"{"code":403,"error_code":"otp_expired","msg":"Token has expired or is invalid"}"#,
    );
    assert_eq!(wrong_code.code(), Some("otp_expired"));

    let weak = parse_error(
        422,
        r#"{"code":422,"error_code":"weak_password","msg":"Password should be at least 6 characters.","weak_password":{"reasons":["length"]}}"#,
    );
    assert_eq!(weak.code(), Some("weak_password"));

    let same = parse_error(
        422,
        r#"{"code":422,"error_code":"same_password","msg":"New password should be different from the old password."}"#,
    );
    assert_eq!(same.code(), Some("same_password"));

    let rate_limited = parse_error(
        429,
        r#"{"code":429,"error_code":"over_email_send_rate_limit","msg":"email rate limit exceeded"}"#,
    );
    assert_eq!(rate_limited.code(), Some("over_email_send_rate_limit"));
    assert!(!rate_limited.is_definitive_for_session());
}

#[test]
fn only_ended_sessions_and_unavailable_accounts_are_definitive() {
    let definitive = [
        r#"{"code":400,"error_code":"refresh_token_not_found","msg":"x"}"#,
        r#"{"code":400,"error_code":"refresh_token_already_used","msg":"x"}"#,
        r#"{"code":403,"error_code":"session_not_found","msg":"x"}"#,
        r#"{"code":400,"error_code":"user_banned","msg":"x"}"#,
    ];
    for body in definitive {
        assert!(parse_error(400, body).is_definitive_for_session(), "{body}");
    }

    // A proxy or gateway in between, an overloaded service, a rate limit: try again later.
    assert!(!parse_error(503, "Tunnel connection failed: 503").is_definitive_for_session());
    assert!(!parse_error(503, r#"{"message":"Service Unavailable"}"#).is_definitive_for_session());
    assert!(
        !parse_error(
            429,
            r#"{"code":429,"error_code":"over_request_rate_limit","msg":"x"}"#
        )
        .is_definitive_for_session()
    );
    assert!(
        !AccountAuthError::Unexpected(anyhow!("connection refused")).is_definitive_for_session()
    );
}

#[test]
fn request_bodies_and_tokens_are_kept_out_of_the_network_log() {
    use std::sync::{Arc, Mutex};

    // What the network log would record about a request: its debug form and its payload.
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let mut client = http_client::Client::new();
    let sink = recorded.clone();
    client.set_before_request_fn(Box::new(move |request, payload| {
        sink.lock()
            .unwrap()
            .push((format!("{request:?}"), payload.clone()));
    }));

    let body = serde_json::json!({
        "email": "someone@example.com",
        "password": "hunter2-secret",
        "token": "12345678",
    });
    // Nothing listens on this port; the request only has to get as far as the hooks.
    let request = build_request(
        &client,
        Method::Put,
        "http://127.0.0.1:9/auth/v1/user".to_owned(),
        Some("access-token-secret"),
        &body,
    );
    let _ = futures::executor::block_on(request.send());

    let recorded = recorded.lock().unwrap();
    assert_eq!(
        recorded.len(),
        1,
        "the request should have reached the hooks"
    );
    let (request, payload) = &recorded[0];
    assert_eq!(*payload, None);
    for secret in ["hunter2-secret", "12345678", "access-token-secret"] {
        assert!(!request.contains(secret), "{secret} must not be logged");
    }
    assert!(request.contains("/auth/v1/user"));
}

#[test]
fn oauth_authorize_url_carries_the_provider_redirect_and_challenge() {
    let url = url::Url::parse(&oauth_authorize_url(
        OAuthProvider::GitHub,
        "http://127.0.0.1:4321/auth/callback",
        "the-challenge",
    ))
    .unwrap();
    assert_eq!(url.path(), "/auth/v1/authorize");
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["provider"], "github");
    assert_eq!(query["redirect_to"], "http://127.0.0.1:4321/auth/callback");
    assert_eq!(query["code_challenge"], "the-challenge");
    assert_eq!(query["code_challenge_method"], "s256");
}

#[test]
fn pkce_pairs_are_fresh_and_url_safe() {
    let (challenge, verifier) = new_oauth_pkce_pair();
    let (other_challenge, _) = new_oauth_pkce_pair();
    assert_ne!(challenge, other_challenge);
    assert!(verifier.len() >= 43);
    assert!(
        challenge
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    );
}
