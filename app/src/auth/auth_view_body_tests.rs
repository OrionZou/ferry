use super::{normalize_email_code, FormField, PasswordFormMode};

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
    assert_eq!(normalize_email_code("１２３４５６"), None);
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
