use super::{password_form_problem, AccountFormState};

#[test]
fn the_password_form_needs_every_field() {
    assert_eq!(
        password_form_problem("", "new-secret", "new-secret"),
        Some("Enter your current password.")
    );
    assert_eq!(
        password_form_problem("old-secret", "", ""),
        Some("Enter a new password.")
    );
}

#[test]
fn the_new_password_has_to_be_typed_the_same_twice() {
    assert_eq!(
        password_form_problem("old-secret", "new-secret", "new-secert"),
        Some("The new passwords don't match.")
    );
    assert_eq!(
        password_form_problem("old-secret", "new-secret", "new-secret"),
        None
    );
}

#[test]
fn only_a_failed_form_shows_an_error() {
    assert_eq!(AccountFormState::Closed.error(), None);
    assert_eq!(AccountFormState::Submitting.error(), None);
    assert_eq!(
        AccountFormState::Failed("no".to_owned()).error(),
        Some("no")
    );
    assert!(!AccountFormState::Closed.is_open());
    assert!(AccountFormState::Failed("no".to_owned()).is_open());
}
