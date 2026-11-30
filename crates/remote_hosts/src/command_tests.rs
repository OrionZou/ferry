use std::path::Path;

use super::*;

const CONFIG: &str = "/home/me/.ferry/ssh_config";

fn tools(utf8_locale: bool, os: &'static str) -> RemoteTools<'static> {
    RemoteTools {
        mosh_server: "/opt/homebrew/bin/mosh-server",
        zellij: "/opt/homebrew/bin/zellij",
        os,
        utf8_locale,
    }
}

#[test]
fn mosh_command_for_an_alias() {
    assert_eq!(
        mosh_command(
            Path::new(CONFIG),
            &Target::Alias("mac".into()),
            &tools(true, "Darwin"),
            "main"
        ),
        "mosh '--ssh=ssh -F /home/me/.ferry/ssh_config' --server=/opt/homebrew/bin/mosh-server \
         mac -- /opt/homebrew/bin/zellij attach --create main"
    );
}

#[test]
fn mosh_command_sets_a_locale_when_the_host_has_none() {
    let command = mosh_command(
        Path::new(CONFIG),
        &Target::Address {
            host: "192.168.0.9".into(),
            user: Some("orion".into()),
            port: 2222,
        },
        &tools(false, "Linux"),
        "工作",
    );
    assert_eq!(
        command,
        "mosh '--ssh=ssh -F /home/me/.ferry/ssh_config -p 2222' \
         '--server=env LC_ALL=C.UTF-8 /opt/homebrew/bin/mosh-server' orion@192.168.0.9 -- \
         /opt/homebrew/bin/zellij attach --create '工作'"
    );
    let mac = mosh_command(
        Path::new(CONFIG),
        &Target::Alias("m".into()),
        &tools(false, "Darwin"),
        "s",
    );
    assert!(mac.contains("LC_ALL=en_US.UTF-8"), "{mac}");
}

#[test]
fn quotes_paths_with_spaces_and_quotes() {
    let command = ssh_login_command(
        Path::new("/home/it's me/cfg"),
        &Target::Address {
            host: "box".into(),
            user: None,
            port: 22,
        },
    );
    assert_eq!(command, r"ssh -F '/home/it'\''s me/cfg' box");
}

#[test]
fn session_names() {
    assert_eq!(validate_session_name("  main "), Ok("main"));
    assert_eq!(validate_session_name("my-proj_1.2"), Ok("my-proj_1.2"));
    assert_eq!(validate_session_name("工作"), Ok("工作"));
    assert_eq!(validate_session_name(" "), Err(SessionNameError::Empty));
    assert_eq!(
        validate_session_name("a b"),
        Err(SessionNameError::InvalidCharacter(' '))
    );
    assert_eq!(
        validate_session_name("x;rm"),
        Err(SessionNameError::InvalidCharacter(';'))
    );
    assert_eq!(
        validate_session_name(&"a".repeat(65)),
        Err(SessionNameError::TooLong)
    );
}

#[test]
fn ssh_args_for_targets() {
    assert_eq!(Target::Alias("a".into()).ssh_args(), ["a"]);
    assert_eq!(
        Target::Address {
            host: "h".into(),
            user: Some("u".into()),
            port: 22
        }
        .ssh_args(),
        ["u@h"]
    );
}
