use super::Availability;

// --- ALWAYS ---

#[test]
fn always_available_in_any_context() {
    let command = Availability::ALWAYS;
    assert!((Availability::LOCAL | Availability::REPOSITORY).contains(command));
    // Even a minimal remote session satisfies ALWAYS.
    assert!(Availability::empty().contains(command));
}

// --- Repository flag tests ---

#[test]
fn repository_requirement_satisfied_when_in_repo() {
    let command = Availability::REPOSITORY;
    let session = Availability::LOCAL | Availability::REPOSITORY;
    assert!(session.contains(command));
}

#[test]
fn repository_requirement_not_satisfied_when_not_in_repo() {
    let command = Availability::REPOSITORY;
    let session = Availability::LOCAL;
    assert!(!session.contains(command));
}

// --- LOCAL flag tests ---

#[test]
fn local_requirement_satisfied_in_local_session() {
    let command = Availability::LOCAL;
    let session = Availability::LOCAL;
    assert!(session.contains(command));
}

#[test]
fn local_requirement_not_satisfied_in_remote_session() {
    let command = Availability::LOCAL;
    let session = Availability::REPOSITORY; // remote: no LOCAL flag
    assert!(!session.contains(command));
}

// --- Multi-flag combination tests ---

#[test]
fn local_and_repository_both_required() {
    let command = Availability::LOCAL | Availability::REPOSITORY;
    assert!((Availability::LOCAL | Availability::REPOSITORY).contains(command));
    assert!(!Availability::LOCAL.contains(command));
    assert!(!Availability::REPOSITORY.contains(command));
}
