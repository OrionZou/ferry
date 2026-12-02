use super::*;

fn hook(name: &str) -> Vec<u8> {
    let json = format!("{{\"hook\": \"{name}\", \"value\": {{\"session_id\": 7}}}}");
    let hex: String = json.bytes().map(|byte| format!("{byte:02x}")).collect();
    let mut message = HOOK_KINDS[0].0.to_vec();
    message.extend_from_slice(hex.as_bytes());
    message.extend_from_slice(HOOK_KINDS[0].1);
    message
}

#[test]
fn the_script_is_put_together_as_ferry_does() {
    let script = bash_script();
    assert!(script.contains("WARP_BOOTSTRAP_VAR"));
    assert!(script.contains("function warp_bootstrapped"));
    assert!(!script.contains("#include"));
    assert!(!script.contains("@@USING_CON_PTY_BOOLEAN@@"));
    assert!(script
        .lines()
        .all(|line| !line.trim_start().starts_with('#')));
    assert!(script.ends_with('\n'));
    let rc = bash_rc();
    assert!(rc.starts_with("HISTCONTROL=ignorespace"));
    assert!(rc.contains("\\\"hook\\\": \\\"InitShell\\\""));
}

#[test]
fn follows_the_shell_through_its_messages() {
    let mut tracker = Tracker::default();
    let mut output = Vec::new();
    for part in [
        hook("InitShell"),
        b"setup noise".to_vec(),
        hook("CommandFinished"),
        hook("Precmd"),
        hook("Bootstrapped"),
        hook("CommandFinished"),
        hook("Precmd"),
    ] {
        output.extend(part);
    }
    tracker.observe(0, &output);
    assert!(tracker.replay().is_some());
    assert_eq!(tracker.running_from(), None);

    // A command starts: an adopting view's output starts after the prompt, with the command
    // line the shell echoed.
    let prompt_end = output.len() as u64;
    let mut more = b"sleep 600\r\n".to_vec();
    more.extend(hook("Preexec"));
    more.extend_from_slice(b"program output");
    tracker.observe(prompt_end, &more);
    assert_eq!(tracker.running_from(), Some(prompt_end));

    // It ends at the next prompt.
    let mut end = hook("CommandFinished");
    end.extend(hook("Precmd"));
    tracker.observe(prompt_end + more.len() as u64, &end);
    assert_eq!(tracker.running_from(), None);

    let replay = tracker.replay().unwrap();
    let mut expected = Vec::new();
    for part in [
        hook("InitShell"),
        hook("CommandFinished"),
        hook("Precmd"),
        hook("Bootstrapped"),
        hook("CommandFinished"),
        hook("Precmd"),
    ] {
        expected.extend(part);
    }
    assert_eq!(replay, expected);
}

#[test]
fn messages_split_across_reads_are_found() {
    let mut output = hook("Precmd");
    output.extend_from_slice(b"ls\r\n");
    let preexec_at = hook("Precmd").len() as u64;
    output.extend(hook("Preexec"));
    output.extend_from_slice(b"after");
    // Every way of cutting the output in two.
    for cut in 0..output.len() {
        let mut tracker = Tracker::default();
        tracker.observe(0, &output[..cut]);
        tracker.observe(cut as u64, &output[cut..]);
        assert_eq!(tracker.running_from(), Some(preexec_at), "cut at {cut}");
    }
    // And in many small pieces.
    let mut tracker = Tracker::default();
    for (index, byte) in output.iter().enumerate() {
        tracker.observe(index as u64, std::slice::from_ref(byte));
    }
    assert_eq!(tracker.running_from(), Some(preexec_at));
}

#[test]
fn bash_zsh_and_fish_are_supported() {
    assert_eq!(Shell::of("/bin/bash"), Some(Shell::Bash));
    assert_eq!(Shell::of("/usr/local/bin/bash"), Some(Shell::Bash));
    assert_eq!(Shell::of("/bin/zsh"), Some(Shell::Zsh));
    assert_eq!(Shell::of("/opt/homebrew/bin/fish"), Some(Shell::Fish));
    assert_eq!(
        Shell::of(r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe"),
        Some(Shell::PowerShell)
    );
    assert_eq!(
        Shell::of(r"C:\Program Files\PowerShell\7\pwsh.exe"),
        Some(Shell::PowerShell)
    );
    assert!(!supports("/bin/sh"));
    assert!(!supports(r"C:\Windows\System32\cmd.exe"));
    assert_eq!(Shell::PowerShell.is_supported_here(), cfg!(windows));
    assert_eq!(Shell::Zsh.is_supported_here(), cfg!(unix));
}

#[test]
fn the_powershell_startup_says_who_it_is_then_loads_the_integration() {
    let startup = powershell_startup();
    assert!(startup.starts_with('\u{feff}'));
    let init = startup.find("hook = 'InitShell'").unwrap();
    let body = startup.find("New-Module -Name Warp-Module").unwrap();
    assert!(init < body);
    assert!(startup.contains("shell = 'pwsh'"));
    assert!(startup.contains("is_subshell = $true"));
    // The script's own header, which may only come first in a file, is left out.
    assert!(!startup.contains("\nparam()\n"));
    assert!(!startup[..body].contains("SuppressMessageAttribute"));
    // Functions keep theirs.
    assert!(startup.contains("        param()"));
}

/// An integration message as PowerShell sends it.
fn osc_hook(name: &str) -> Vec<u8> {
    let json = format!("{{\"hook\":\"{name}\",\"value\":{{\"session_id\":7}}}}");
    let hex: String = json.bytes().map(|byte| format!("{byte:02X}")).collect();
    let mut message = b"\x1b]9278;d;".to_vec();
    message.extend_from_slice(hex.as_bytes());
    message.push(0x07);
    message
}

#[test]
fn powershell_messages_are_followed_too() {
    let mut output = Vec::new();
    for part in [
        osc_hook("InitShell"),
        b"PS> ".to_vec(),
        osc_hook("CommandFinished"),
        osc_hook("Precmd"),
        osc_hook("Bootstrapped"),
        osc_hook("CommandFinished"),
        osc_hook("Precmd"),
    ] {
        output.extend(part);
    }
    let prompt_end = output.len() as u64;
    output.extend_from_slice(b"ping localhost\r\n");
    output.extend(osc_hook("Preexec"));
    output.extend_from_slice(b"Pinging");
    for cut in 0..output.len() {
        let mut tracker = Tracker::default();
        tracker.observe(0, &output[..cut]);
        tracker.observe(cut as u64, &output[cut..]);
        assert!(tracker.replay().is_some(), "cut at {cut}");
        assert_eq!(tracker.running_from(), Some(prompt_end), "cut at {cut}");

        let mut stripper = Stripper::default();
        let mut shown = stripper.strip(&output[..cut]);
        shown.extend(stripper.strip(&output[cut..]));
        assert_eq!(shown, b"PS> ping localhost\r\nPinging", "cut at {cut}");
    }
}

#[test]
fn the_zsh_and_fish_scripts_are_put_together_as_ferry_does() {
    for (script, shell) in [(zsh_script(), "zsh"), (fish_script(), "fish")] {
        assert!(!script.contains("#include"), "{shell}");
        assert!(!script.contains("@@"), "{shell}");
        assert!(
            script
                .lines()
                .all(|line| !line.trim_start().starts_with('#')),
            "{shell}"
        );
        assert!(script.ends_with('\n'), "{shell}");
    }
    assert!(zsh_script().contains("WARP_BOOTSTRAP_VAR"));
    assert!(fish_script().contains("warp_bootstrapped"));
    for (rc, shell) in [(zsh_rc(), "zsh"), (fish_init(), "fish")] {
        assert!(
            rc.contains(&format!("\\\"shell\\\": \\\"{shell}\\\"")),
            "{shell}"
        );
        assert!(rc.contains("\\\"is_subshell\\\": true"), "{shell}");
    }
    // zsh gets its own ZDOTDIR back before the user's startup files are read.
    let rc = zsh_rc();
    assert!(rc.find("ZDOTDIR=$FERRY_INTEGRATION_ZDOTDIR").unwrap() < rc.find(".zshrc").unwrap());
}

#[test]
fn startup_files_are_written_once_per_version() {
    let dir = std::env::temp_dir().join(format!("fsw-integration-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bash = write_startup(Shell::Bash, &dir).unwrap();
    assert_eq!(std::fs::read_to_string(&bash).unwrap(), bash_rc());
    let zdotdir = write_startup(Shell::Zsh, &dir).unwrap();
    assert_eq!(
        std::fs::read_to_string(zdotdir.join(".zshenv")).unwrap(),
        zsh_env()
    );
    assert_eq!(
        std::fs::read_to_string(zdotdir.join(".zshrc")).unwrap(),
        zsh_rc()
    );
    let fish = write_startup(Shell::Fish, &dir).unwrap();
    assert_eq!(std::fs::read_to_string(&fish).unwrap(), fish_init());
    // Written again unchanged, with nothing left over.
    assert_eq!(write_startup(Shell::Zsh, &dir).unwrap(), zdotdir);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
    assert_eq!(std::fs::read_dir(&zdotdir).unwrap().count(), 2);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn other_terminals_get_the_output_without_the_messages() {
    let mut output = b"before ".to_vec();
    output.extend(hook("Precmd"));
    output.extend_from_slice(b"after");
    for cut in 0..output.len() {
        let mut stripper = Stripper::default();
        let mut shown = stripper.strip(&output[..cut]);
        shown.extend(stripper.strip(&output[cut..]));
        assert_eq!(shown, b"before after", "cut at {cut}");
    }
    // An Escape on its own goes through once what follows shows it is not a message.
    let mut stripper = Stripper::default();
    let mut shown = stripper.strip(b"x\x1b");
    shown.extend(stripper.strip(b"[A"));
    assert_eq!(shown, b"x\x1b[A");
}

#[test]
fn an_idle_shell_is_replayed_with_its_prompt() {
    let mut output = Vec::new();
    for part in [
        hook("InitShell"),
        hook("CommandFinished"),
        hook("Precmd"),
        hook("Bootstrapped"),
        hook("CommandFinished"),
        hook("Precmd"),
    ] {
        output.extend(part);
    }
    let prompt = b"\r\x1b[K\x1b]133;A\x07zsh-user ~ % \x1b]133;B\x07".to_vec();
    output.extend_from_slice(&prompt);
    output.extend_from_slice(b"typed");
    // Every way of cutting the output in two.
    for cut in 0..output.len() {
        let mut tracker = Tracker::default();
        tracker.observe(0, &output[..cut]);
        tracker.observe(cut as u64, &output[cut..]);
        let replay = tracker.replay().unwrap();
        assert!(replay.ends_with(&prompt), "cut at {cut}");
        assert!(!replay.ends_with(b"typed"), "cut at {cut}");
    }

    // While a command runs, its output (which starts with the prompt) follows the replay.
    let mut tracker = Tracker::default();
    tracker.observe(0, &output);
    let mut more = b"\r\n".to_vec();
    more.extend(hook("Preexec"));
    tracker.observe(output.len() as u64, &more);
    assert!(!tracker.replay().unwrap().ends_with(&prompt));

    // A new prompt replaces the old one.
    let mut end = hook("CommandFinished");
    end.extend(hook("Precmd"));
    end.extend_from_slice(b"\x1b]133;A\x07second % \x1b]133;B\x07");
    tracker.observe((output.len() + more.len()) as u64, &end);
    assert!(tracker
        .replay()
        .unwrap()
        .ends_with(b"\x1b]133;A\x07second % \x1b]133;B\x07"));
}
