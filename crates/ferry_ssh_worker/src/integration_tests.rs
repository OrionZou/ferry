use super::*;

fn hook(name: &str) -> Vec<u8> {
    let json = format!("{{\"hook\": \"{name}\", \"value\": {{\"session_id\": 7}}}}");
    let hex: String = json.bytes().map(|byte| format!("{byte:02x}")).collect();
    let mut message = HOOK_START.to_vec();
    message.extend_from_slice(hex.as_bytes());
    message.extend_from_slice(HOOK_END);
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
fn only_bash_is_supported_so_far() {
    assert!(supports("/bin/bash"));
    assert!(supports("/usr/local/bin/bash"));
    assert!(!supports("/bin/zsh"));
    assert!(!supports("/usr/bin/fish"));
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
