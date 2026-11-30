use std::path::Path;

use super::*;

const REPORT: &str = "\
Last login: whatever
FERRY-PROBE-1
os=Darwin
charmap=UTF-8
mosh-server=/opt/homebrew/bin/mosh-server
zellij=/opt/homebrew/bin/zellij
FERRY-SESSIONS
main [Created 2h 3m ago] (current)
\u{1b}[32;1mold\u{1b}[m [Created 5days ago] (EXITED - attach to resurrect)
main [Created 2h 3m ago]
FERRY-END
";

#[test]
fn reads_a_full_report() {
    let report = parse_outcome(Some(0), REPORT, "").unwrap();
    assert_eq!(
        report,
        ProbeReport {
            os: "Darwin".into(),
            utf8_locale: true,
            mosh_server: Some("/opt/homebrew/bin/mosh-server".into()),
            zellij: Some("/opt/homebrew/bin/zellij".into()),
            sessions: vec![
                ZellijSession {
                    name: "main".into(),
                    exited: false
                },
                ZellijSession {
                    name: "old".into(),
                    exited: true
                },
            ],
        }
    );
    assert!(report.can_connect());
}

#[test]
fn missing_tools_and_no_sessions() {
    let stdout = "FERRY-PROBE-1\nos=Linux\ncharmap=ANSI_X3.4-1968\nmosh-server=\nzellij=\nFERRY-SESSIONS\nFERRY-END\n";
    let report = parse_outcome(Some(0), stdout, "").unwrap();
    assert!(!report.utf8_locale);
    assert_eq!(report.mosh_server, None);
    assert!(report.sessions.is_empty());
    assert!(!report.can_connect());
}

#[test]
fn zellij_without_sessions_message_is_ignored() {
    let stdout =
        "FERRY-PROBE-1\nzellij=/z\nFERRY-SESSIONS\nNo active zellij sessions found.\nFERRY-END\n";
    assert!(parse_outcome(Some(0), stdout, "")
        .unwrap()
        .sessions
        .is_empty());
}

#[test]
fn ssh_errors_are_classified() {
    let cases = [
        ("ssh: Could not resolve hostname nope: Name or service not known", ProbeFailure::UnknownHost),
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
fn truncated_output_is_unexpected() {
    assert_eq!(
        parse_outcome(Some(1), "This account is restricted\n", ""),
        Err(ProbeFailure::UnexpectedOutput(
            "This account is restricted".into()
        ))
    );
    assert_eq!(
        parse_outcome(Some(0), "FERRY-PROBE-1\nos=Linux\n", ""),
        Err(ProbeFailure::UnexpectedOutput("os=Linux".into()))
    );
}

#[test]
fn warnings_do_not_hide_a_report() {
    let stderr = "Warning: Permanently added 'box' (ED25519) to the list of known hosts.";
    assert!(parse_outcome(Some(0), REPORT, stderr).is_ok());
}

#[test]
fn probe_args_run_the_script_in_one_argument() {
    let args = probe_args(
        Path::new("/cfg"),
        &crate::command::Target::Alias("mac".into()),
    );
    assert_eq!(&args[..3], ["-F", "/cfg", "-T"]);
    assert!(args.contains(&"BatchMode=yes".to_owned()));
    let mac = args.iter().position(|arg| arg == "mac").unwrap();
    assert_eq!(mac, args.len() - 2);
    let script = args.last().unwrap();
    assert!(script.starts_with("sh -c 'echo FERRY-PROBE-1"));
    assert_eq!(script.matches('\'').count(), 2);
}

/// Runs the check script with the local `sh`, as the remote host would.
#[cfg(unix)]
#[test]
#[allow(clippy::disallowed_types)]
fn script_runs_under_sh() {
    let output = std::process::Command::new("sh")
        .arg("-c")
        .arg(REMOTE_SCRIPT)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report = parse_outcome(output.status.code(), &stdout, "").unwrap();
    assert!(!report.os.is_empty());
}
