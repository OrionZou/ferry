use remote_hosts::command::Target;
use remote_hosts::probe::{ProbeFailure, WorkerListing, WorkerSession};

use super::*;

fn host() -> HostKey {
    HostKey::Alias("box".to_owned())
}

fn id(session: &str) -> SessionId {
    (host(), session.to_owned())
}

fn online(sessions: &[(&str, bool)]) -> HostStatus {
    HostStatus::Online {
        target: Target::Alias("box".to_owned()),
        listing: WorkerListing {
            sessions: sessions
                .iter()
                .map(|(name, exited)| {
                    serde_json::from_value::<WorkerSession>(serde_json::json!({
                        "name": name,
                        "exited": exited,
                    }))
                    .unwrap()
                })
                .collect(),
            ..Default::default()
        },
    }
}

#[test]
fn clicking_the_x_only_asks_to_confirm() {
    let mut end = EndSessions::default();
    end.request(id("work"));
    assert!(end.is_confirming(&id("work")));
    assert!(!end.is_ending(&id("work")));
}

#[test]
fn cancelling_leaves_the_session_alone() {
    let mut end = EndSessions::default();
    end.request(id("work"));
    end.cancel();
    assert!(!end.is_confirming(&id("work")));
    assert_eq!(end.confirm(), None);
    assert!(!end.is_ending(&id("work")));
}

#[test]
fn confirming_ends_the_session_waiting() {
    let mut end = EndSessions::default();
    end.request(id("work"));
    assert_eq!(end.confirm(), Some(id("work")));
    assert!(end.is_ending(&id("work")));
    assert!(!end.is_confirming(&id("work")));
    // A second confirmation ends nothing more.
    assert_eq!(end.confirm(), None);
}

#[test]
fn only_one_session_waits_for_confirmation() {
    let mut end = EndSessions::default();
    end.request(id("work"));
    end.request(id("build"));
    assert!(!end.is_confirming(&id("work")));
    assert_eq!(end.confirm(), Some(id("build")));
    assert!(!end.is_ending(&id("work")));
}

#[test]
fn a_failure_shows_the_session_running_with_the_error() {
    let mut end = EndSessions::default();
    end.request(id("work"));
    let ending = end.confirm().unwrap();
    end.failed(ending, "The host did not answer in time.");
    assert!(!end.is_ending(&id("work")));
    assert_eq!(
        end.error_for(&host()),
        Some("Could not end session work: The host did not answer in time.")
    );
    assert_eq!(end.error_for(&HostKey::Alias("other".to_owned())), None);
    // Asking again clears the error.
    end.request(id("work"));
    assert_eq!(end.error_for(&host()), None);
}

#[test]
fn ended_sessions_are_forgotten_once_the_list_shows_them() {
    let mut end = EndSessions::default();
    end.request(id("work"));
    end.confirm();
    end.request(id("build"));

    // Checking again: the last list still stands.
    let checking = HostStatus::Checking;
    end.retain_running(|(_, name)| may_run_session(Some(&checking), name));
    assert!(end.is_ending(&id("work")));
    assert!(end.is_confirming(&id("build")));

    // Still listed as running: kept.
    let still = online(&[("work", false), ("build", false)]);
    end.retain_running(|(_, name)| may_run_session(Some(&still), name));
    assert!(end.is_ending(&id("work")));
    assert!(end.is_confirming(&id("build")));

    // Exited, and gone: forgotten.
    let after = online(&[("work", true)]);
    end.retain_running(|(_, name)| may_run_session(Some(&after), name));
    assert!(!end.is_ending(&id("work")));
    assert!(!end.is_confirming(&id("build")));
}

#[test]
fn an_offline_or_unknown_host_runs_no_sessions() {
    let offline = HostStatus::Offline(OfflineReason::Probe {
        failure: ProbeFailure::TimedOut,
        target: None,
    });
    assert!(!may_run_session(Some(&offline), "work"));
    assert!(!may_run_session(None, "work"));
}
