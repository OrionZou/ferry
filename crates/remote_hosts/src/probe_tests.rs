use super::*;

const LISTING: &str = r#"{"os":"Darwin","arch":"arm64","home":"/Users/me","login_shell":"/bin/zsh","worker":"/Users/me/.ferry-ssh-worker/bin/ferry-ssh-worker","can_install":false,"sessions":[{"name":"work","shell":"/bin/bash","created_unix":1,"last_output_unix":2,"attached_clients":1,"busy":true},{"name":"old","shell":"/bin/sh","exited":true,"exit_code":129}]}"#;

#[test]
fn reads_a_listing() {
    let listing = parse_outcome(Some(0), &format!("motd\n{LISTING}\n"), "").unwrap();
    assert_eq!(listing.os, "Darwin");
    assert!(listing.can_connect());
    assert_eq!(listing.sessions.len(), 2);
    assert!(listing.sessions[0].busy);
    assert!(!listing.sessions[0].exited);
    assert!(listing.sessions[1].exited);
    assert_eq!(listing.sessions[1].exit_code, Some(129));
    assert_eq!(listing.shell_of("work"), "/bin/bash");
    assert_eq!(listing.shell_of("new"), "/bin/zsh");
    assert!(listing.session("work").is_some());
}

#[test]
fn a_host_without_a_usable_worker_cannot_connect() {
    let listing = parse_outcome(
        Some(0),
        r#"{"os":"Linux","arch":"riscv64","worker":null,"can_install":false,"sessions":[]}"#,
        "",
    )
    .unwrap();
    assert!(!listing.can_connect());
}

#[test]
fn ssh_errors_are_classified() {
    let cases = [
        ("ferry-ssh-worker: ssh: Could not resolve hostname nope: Name or service not known", ProbeFailure::UnknownHost),
        ("ssh: connect to host 10.0.0.9 port 22: Connection refused", ProbeFailure::Refused),
        ("ssh: connect to host 10.0.0.9 port 22: Connection timed out", ProbeFailure::TimedOut),
        ("ssh: connect to host 10.0.0.9 port 22: No route to host", ProbeFailure::Unreachable),
        ("me@box: Permission denied (publickey,password).", ProbeFailure::AuthFailed),
        ("No ED25519 host key is known for box and you have requested strict checking.\nHost key verification failed.", ProbeFailure::HostKeyUnknown),
        ("@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\nHost key verification failed.", ProbeFailure::HostKeyChanged),
        ("kex_exchange_identification: read: Connection reset by peer", ProbeFailure::Other("kex_exchange_identification: read: Connection reset by peer".into())),
    ];
    for (stderr, expected) in cases {
        assert_eq!(
            parse_outcome(Some(255), "", stderr),
            Err(expected),
            "{stderr}"
        );
    }
}

#[test]
fn output_that_is_not_a_listing_is_unexpected() {
    assert_eq!(
        parse_outcome(Some(0), "This account is restricted\n", ""),
        Err(ProbeFailure::UnexpectedOutput(
            "This account is restricted".into()
        ))
    );
}
