use super::*;

#[test]
fn reads_the_result_line() {
    assert_eq!(
        Outcome::parse("[sudo] password:\r\nFSW-FW opened ufw\r\n"),
        Some(Outcome::Opened {
            firewall: "ufw".to_owned(),
            temporary: false
        })
    );
    assert_eq!(
        Outcome::parse("FSW-FW opened-temporary iptables"),
        Some(Outcome::Opened {
            firewall: "iptables".to_owned(),
            temporary: true
        })
    );
    assert_eq!(Outcome::parse("FSW-FW none\n"), Some(Outcome::NoneFound));
    assert_eq!(
        Outcome::parse("FSW-FW needs-admin"),
        Some(Outcome::NeedsAdmin)
    );
    assert_eq!(Outcome::parse("sudo: a password is required\n"), None);
}

#[test]
fn the_relay_shows_prompts_and_keeps_results_back() {
    let mut relay = Relay::default();
    let mut shown = Vec::new();
    relay.push(b"[sudo] password for me: ", &mut shown);
    // The prompt shows before the line ends.
    assert_eq!(shown, b"[sudo] password for me: ");
    relay.push(b"\r\nFSW-", &mut shown);
    relay.push(b"FW opened ufw\r\nF", &mut shown);
    relay.push(b"ine\n", &mut shown);
    assert_eq!(
        String::from_utf8_lossy(&shown),
        "[sudo] password for me: \r\nFine\n"
    );
    assert_eq!(
        Outcome::parse(&relay.finish()),
        Some(Outcome::Opened {
            firewall: "ufw".to_owned(),
            temporary: false
        })
    );
}

#[test]
fn the_scripts_have_no_single_quotes_where_the_shell_would_see_them() {
    let info = RemoteInfo {
        os: "Linux".to_owned(),
        worker: Some("/home/o'brien/w".to_owned()),
        ..RemoteInfo::default()
    };
    let command = remote_command(&info);
    let inner = command
        .strip_prefix("sh -c '")
        .and_then(|rest| rest.strip_suffix('\''))
        .expect("sh -c '…'");
    assert!(!inner.contains('\''));
}
