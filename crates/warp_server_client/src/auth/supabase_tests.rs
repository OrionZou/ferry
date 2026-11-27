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
