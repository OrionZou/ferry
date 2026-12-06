use std::path::Path;

use super::*;

const CONFIG: &str = "/home/me/.ferry/ssh_config";
const WORKER: &str = "/opt/ferry/ferry-remote";

#[test]
fn worker_commands_for_an_alias() {
    let target = Target::Alias("mac".into());
    assert_eq!(
        worker_attach_command(
            Path::new(WORKER),
            Path::new(CONFIG),
            &target,
            "main",
            None,
            true
        ),
        "/opt/ferry/ferry-remote -F /home/me/.ferry/ssh_config mac main"
    );
    assert_eq!(
        worker_attach_command(
            Path::new(WORKER),
            Path::new(CONFIG),
            &target,
            "main",
            None,
            false
        ),
        "/opt/ferry/ferry-remote --no-udp -F /home/me/.ferry/ssh_config mac main"
    );
    assert_eq!(
        worker_list_args(Path::new(CONFIG), &target, false),
        ["--list", "--json", "--batch", "-F", CONFIG, "mac"]
    );
    assert_eq!(
        worker_list_args(Path::new(CONFIG), &target, true),
        [
            "--list",
            "--json",
            "--batch",
            "--install",
            "-F",
            CONFIG,
            "mac"
        ]
    );
}

#[test]
fn worker_command_for_an_address_quotes_what_needs_it() {
    let target = Target::Address {
        host: "192.168.0.9".into(),
        user: Some("orion".into()),
        port: 1111,
    };
    assert_eq!(
        worker_attach_command(
            Path::new("/Applications/My Ferry.app/Contents/MacOS/ferry-remote"),
            Path::new(CONFIG),
            &target,
            "工作",
            Some(0),
            true
        ),
        if cfg!(windows) {
            // The local shell is PowerShell, which needs `&` to run a quoted program.
            "& '/Applications/My Ferry.app/Contents/MacOS/ferry-remote' --history 0 \
             -F /home/me/.ferry/ssh_config -p 1111 -l orion 192.168.0.9 '工作'"
        } else {
            "'/Applications/My Ferry.app/Contents/MacOS/ferry-remote' --history 0 \
             -F /home/me/.ferry/ssh_config -p 1111 -l orion 192.168.0.9 '工作'"
        }
    );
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
    if cfg!(windows) {
        // PowerShell doubles a quote inside quotes, and quotes `=`.
        assert_eq!(
            command,
            "ssh -o 'RemoteCommand=none' -F '/home/it''s me/cfg' box"
        );
    } else {
        assert_eq!(
            command,
            r"ssh -o RemoteCommand=none -F '/home/it'\''s me/cfg' box"
        );
    }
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

#[test]
fn history_command() {
    assert_eq!(
        remote_history_command("/opt/ferry/ferry-remote", false),
        " /opt/ferry/ferry-remote history --before-attach"
    );
    assert_eq!(
        remote_history_command("/Users/me/My Apps/ferry-remote", false),
        " '/Users/me/My Apps/ferry-remote' history --before-attach"
    );
    assert_eq!(
        remote_history_command(r"C:\Users\O'Neil\.ferry-remote\bin\ferry-remote.exe", true),
        r" & 'C:\Users\O''Neil\.ferry-remote\bin\ferry-remote.exe' history --before-attach"
    );
}

#[test]
fn kill_args() {
    assert_eq!(
        worker_kill_args(Path::new(CONFIG), &Target::Alias("mac".into()), "work"),
        ["--kill", "work", "--batch", "-F", CONFIG, "mac"]
    );
}

#[test]
fn powershell_commands_run_quoted_programs_with_the_call_operator() {
    let args = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        join_quoted(
            &args(&[
                "C:/Users/me/AppData/Local/Programs/Ferry/ferry-remote.exe",
                "-F",
                "C:/Users/me/.ferry/ssh_config",
                "dev",
                "main",
            ]),
            Shell::PowerShell
        ),
        "C:/Users/me/AppData/Local/Programs/Ferry/ferry-remote.exe -F C:/Users/me/.ferry/ssh_config dev main"
    );
    assert_eq!(
        join_quoted(
            &args(&[
                "C:/Users/Jo Lee/Ferry/ferry-remote.exe",
                "--cwd",
                "~/it's here",
                "user@host",
            ]),
            Shell::PowerShell
        ),
        "& 'C:/Users/Jo Lee/Ferry/ferry-remote.exe' --cwd '~/it''s here' 'user@host'"
    );
    assert_eq!(
        join_quoted(&args(&["/opt/my apps/worker", "a,b"]), Shell::Posix),
        "'/opt/my apps/worker' a,b"
    );
}
