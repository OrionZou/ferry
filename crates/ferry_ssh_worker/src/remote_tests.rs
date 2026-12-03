use super::*;

#[test]
fn reads_a_probe_with_a_worker_and_sessions() {
    let stdout = format!(
        "motd\nFSW-PROBE\nos=Linux\narch=x86_64\nhome=/home/me\nshell=/bin/zsh\nhostname=box-1\n\
         candidate=0 0.0.1|/old/ferry-ssh-worker\n\
         candidate={PROTOCOL_VERSION} 0.1.0|/home/me/.ferry-ssh-worker/bin/ferry-ssh-worker\n\
         FSW-SESSIONS\n[{{\"name\":\"work\",\"shell\":\"/bin/zsh\",\"created_unix\":1,\"last_output_unix\":2,\"attached_clients\":0,\"busy\":false}}]\n\nFSW-END\n"
    );
    let info = parse_probe(&stdout).unwrap();
    assert_eq!(info.os, "Linux");
    assert_eq!(info.home, "/home/me");
    assert_eq!(info.login_shell, "/bin/zsh");
    assert_eq!(info.hostname, "box-1");
    assert_eq!(
        info.worker.as_deref(),
        Some("/home/me/.ferry-ssh-worker/bin/ferry-ssh-worker")
    );
    assert_eq!(info.sessions.len(), 1);
    assert_eq!(info.sessions[0].name, "work");
}

#[test]
fn reads_a_probe_without_a_worker() {
    let info = parse_probe("FSW-PROBE\nos=Darwin\narch=arm64\nFSW-SESSIONS\n\nFSW-END\n").unwrap();
    assert_eq!(info.worker, None);
    assert!(info.sessions.is_empty());
    assert_eq!(
        info.can_install,
        cfg!(all(target_os = "macos", target_arch = "aarch64"))
    );
    assert_eq!(parse_probe("FSW-PROBE\nos=Linux\n"), None);
}

#[test]
fn platform_keys() {
    assert_eq!(
        platform_key("Linux", "x86_64").as_deref(),
        Some("linux-x86_64")
    );
    assert_eq!(
        platform_key("Linux", "aarch64").as_deref(),
        Some("linux-aarch64")
    );
    assert_eq!(
        platform_key("Linux", "arm64").as_deref(),
        Some("linux-aarch64")
    );
    assert_eq!(
        platform_key("Darwin", "arm64").as_deref(),
        Some("darwin-arm64")
    );
    assert_eq!(
        platform_key("Darwin", "x86_64").as_deref(),
        Some("darwin-x86_64")
    );
    assert_eq!(platform_key("FreeBSD", "amd64"), None);
    assert_eq!(platform_key("Linux", "riscv64"), None);
}

#[test]
fn binaries_for_other_platforms_come_from_the_binaries_dir() {
    let base = std::env::temp_dir().join(format!("fsw_binaries_{}", std::process::id()));
    let (empty, full) = (base.join("empty"), base.join("full"));
    std::fs::create_dir_all(full.join("linux-aarch64")).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    let roots = [empty.clone(), full.clone()];
    assert_eq!(find_binary(&roots, "Linux", "aarch64"), None);
    std::fs::write(full.join("linux-aarch64/ferry-ssh-worker"), b"binary").unwrap();
    assert_eq!(
        find_binary(&roots, "Linux", "arm64"),
        Some(full.join("linux-aarch64/ferry-ssh-worker"))
    );
    assert_eq!(find_binary(&roots, "Darwin", "arm64"), None);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn platforms() {
    assert_eq!(
        platform_matches("Linux", "x86_64"),
        cfg!(all(target_os = "linux", target_arch = "x86_64"))
    );
    assert_eq!(
        platform_matches("Darwin", "arm64"),
        cfg!(all(target_os = "macos", target_arch = "aarch64"))
    );
    assert!(!platform_matches("Plan9", "x86_64"));
}

#[test]
fn probe_script_has_no_single_quotes() {
    assert!(!probe_script().contains('\''));
    assert_eq!(quote("/a b/it's"), r"'/a b/it'\''s'");
}

#[test]
fn reads_the_configured_remote_command() {
    let config = "user me\nport 22\nremotecommand cd ~/repos && ls\nrequesttty auto\n";
    assert_eq!(
        parse_remote_command(config).as_deref(),
        Some("cd ~/repos && ls")
    );
    assert_eq!(parse_remote_command("user me\nremotecommand none\n"), None);
    assert_eq!(parse_remote_command("user me\n"), None);
}

#[test]
fn ssh_commands_leave_out_the_configured_remote_command() {
    let target = SshTarget {
        program: "ssh".to_owned(),
        options: vec!["-p".to_owned(), "2222".to_owned()],
        destination: "box".to_owned(),
    };
    let command = target.command(&["-T"], "true");
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_string_lossy())
        .collect();
    assert_eq!(
        args,
        [
            "-o",
            "RemoteCommand=none",
            "-p",
            "2222",
            "-T",
            "box",
            "--",
            "true"
        ]
    );
}

#[test]
fn reads_a_windows_probe() {
    let stdout = format!(
        "FSW-PROBE\r\nos=Windows\r\narch=AMD64\r\nhome=C:\\Users\\me\r\nshell=cmd.exe\r\nhostname=PC\r\n\
         candidate={PROTOCOL_VERSION} 0.4.0|C:\\Users\\me\\.ferry-ssh-worker\\bin\\ferry-ssh-worker.exe\r\n\
         FSW-SESSIONS\r\n[]\r\n\r\nFSW-END\r\n"
    );
    let info = parse_probe(&stdout).unwrap();
    assert!(info.is_windows());
    assert_eq!(info.command_shell(), CommandShell::Cmd);
    assert_eq!(
        info.worker.as_deref(),
        Some(r"C:\Users\me\.ferry-ssh-worker\bin\ferry-ssh-worker.exe")
    );
    assert_eq!(info.can_install, cfg!(all(windows, target_arch = "x86_64")));
}

#[test]
fn windows_platform_keys() {
    assert_eq!(
        platform_key(WINDOWS, "AMD64").as_deref(),
        Some("windows-x86_64")
    );
    assert_eq!(
        platform_key(WINDOWS, "ARM64").as_deref(),
        Some("windows-aarch64")
    );
    assert_eq!(binary_name(WINDOWS), "ferry-ssh-worker.exe");
    assert_eq!(binary_name("Linux"), "ferry-ssh-worker");
}

#[test]
fn worker_commands_for_each_remote_shell() {
    assert_eq!(
        worker_command(CommandShell::Posix, "/home/me/w", &["kill", "a b"]),
        "'/home/me/w' kill 'a b'"
    );
    assert_eq!(
        worker_command(CommandShell::Cmd, r"C:\Users\me\w.exe", &["proxy"]),
        r#""C:\Users\me\w.exe" proxy"#
    );
    assert_eq!(
        worker_command(
            CommandShell::PowerShell,
            r"C:\Users\o'n\w.exe",
            &["kill", "工作"]
        ),
        r"& 'C:\Users\o''n\w.exe' kill 工作"
    );
}

#[test]
fn powershell_commands_show_no_progress() {
    let command = powershell_command("Get-Date");
    let encoded = command.rsplit(' ').next().unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap();
    let utf16: Vec<u16> = bytes
        .chunks(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let script = String::from_utf16(&utf16).unwrap();
    assert_eq!(script, "$ProgressPreference = 'SilentlyContinue'\nGet-Date");
    assert!(command.starts_with("powershell -NoProfile -NonInteractive"));
}
