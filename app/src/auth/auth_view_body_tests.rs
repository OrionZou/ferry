use super::{normalize_email, normalize_email_code, FormField, PasswordFormMode};

#[test]
fn a_code_is_six_to_ten_digits() {
    assert_eq!(normalize_email_code("123456").as_deref(), Some("123456"));
    assert_eq!(
        normalize_email_code("12345678").as_deref(),
        Some("12345678")
    );
    assert_eq!(normalize_email_code("12345"), None);
    assert_eq!(normalize_email_code("12345678901"), None);
    assert_eq!(normalize_email_code(""), None);
}

#[test]
fn a_pasted_code_may_contain_spaces() {
    assert_eq!(
        normalize_email_code(" 1234 5678\n").as_deref(),
        Some("12345678")
    );
}

#[test]
fn a_code_has_nothing_but_digits() {
    assert_eq!(normalize_email_code("12345a"), None);
    assert_eq!(normalize_email_code("123-456"), None);
    // Digits of other scripts are not what the email contains.
    assert_eq!(normalize_email_code("١٢٣٤٥٦"), None);
}

#[test]
fn a_code_typed_with_a_cjk_input_method_is_accepted() {
    // Full-width digits, as a Chinese input method types them.
    assert_eq!(
        normalize_email_code("１２３４５６").as_deref(),
        Some("123456")
    );
}

#[test]
fn an_email_typed_with_a_cjk_input_method_becomes_ascii() {
    assert_eq!(
        normalize_email("ｕｓｅｒ＠ｅｘａｍｐｌｅ．ｃｏｍ").as_deref(),
        Ok("user@example.com")
    );
    // The ideographic full stop is what a Chinese input method types for ".".
    assert_eq!(
        normalize_email("user@example。com").as_deref(),
        Ok("user@example.com")
    );
}

#[test]
fn an_email_loses_whitespace_and_invisible_characters() {
    assert_eq!(
        normalize_email(" user@exam\u{200B}ple.com\u{FEFF}\n").as_deref(),
        Ok("user@example.com")
    );
}

#[test]
fn an_email_with_other_non_ascii_characters_is_rejected() {
    assert_eq!(normalize_email("用户@example.com"), Err(vec!['用', '户']));
}

#[test]
fn each_step_asks_only_for_what_it_needs() {
    use FormField::{Code, Email, Password};
    assert_eq!(PasswordFormMode::SignIn.fields(), [Email, Password]);
    assert_eq!(PasswordFormMode::SignUp.fields(), [Email, Password]);
    assert_eq!(PasswordFormMode::ConfirmSignUp.fields(), [Code]);
    assert_eq!(PasswordFormMode::ForgotPassword.fields(), [Email]);
    assert_eq!(PasswordFormMode::ResetPassword.fields(), [Code, Password]);
}
