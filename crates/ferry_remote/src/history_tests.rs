use super::*;

fn clean_text(output: &[u8]) -> String {
    String::from_utf8(clean(output, usize::MAX)).unwrap()
}

#[test]
fn keeps_ordinary_output() {
    assert_eq!(clean_text(b"$ ls\r\na  b\r\n"), "$ ls\r\na  b\r\n");
}

#[test]
fn drops_shell_integration_hooks() {
    let output = b"echo hi\r\n\x1bP$d7b2268{\"hook\":1}\x1b\\hi\r\n\x1b]9278;f;{}\x07done\r\n\x1b]0;title\x07";
    assert_eq!(
        clean_text(output),
        "echo hi\r\nhi\r\ndone\r\n\x1b]0;title\x07"
    );
}

#[test]
fn drops_full_screen_programs() {
    let output = b"vim x\r\n\x1b[?1049h\x1b[2J~\r\n~\r\n\x1b[?1049lafter\r\n";
    assert_eq!(clean_text(output), "vim x\r\nafter\r\n");
}

#[test]
fn drops_earlier_history_and_setup_lines() {
    let mut output = Vec::new();
    output.extend_from_slice(b" [ -z $WARP_BOOTSTRAPPED ] && eval 'x'\r\n");
    output.extend_from_slice(b"first\r\n");
    output.extend_from_slice(b" '/opt/ferry/ferry-remote' history\r\n");
    output.extend_from_slice(BEGIN_MARKER);
    output.extend_from_slice(b"first\r\n");
    output.extend_from_slice(END_MARKER);
    output.extend_from_slice(b"second\r\n");
    assert_eq!(clean_text(&output), "first\r\nsecond\r\n");
}

#[test]
fn unterminated_sequences_run_to_the_end() {
    assert_eq!(clean_text(b"ok\r\n\x1bP$dpartial"), "ok\r\n");
    let mut output = b"ok\r\n".to_vec();
    output.extend_from_slice(BEGIN_MARKER);
    output.extend_from_slice(b"cut");
    assert_eq!(clean_text(&output), "ok\r\n");
}

#[test]
fn keeps_the_tail_from_a_line_start() {
    assert_eq!(clean(b"one\ntwo\nthree\n", 9), b"three\n");
    assert_eq!(clean(b"one\ntwo\n", 100), b"one\ntwo\n");
}

#[test]
fn drops_the_echoed_setup_script() {
    let output = "\
first\r\n\
me@box:~$  [ -z $WARP_BOOTSTRAPPED ] && eval 'x'\r\n\
me@box:~$  # comment\r\n\
me@box:~$  read -r -d '' WARP_BOOTSTRAP_VAR << 'EOM'\r\n\
> if [ -z \"$X\" ]; then\r\n\
>   warp_bootstrapped\r\n\
> fi\r\n\
> EOM\r\n\
me@box:~$  # or everything freezes up\r\n\
me@box:~$  stty sane\r\n\
me@box:~$  eval \"$WARP_BOOTSTRAP_VAR\"; unset WARP_BOOTSTRAP_VAR\r\n\
Welcome\r\n\
second\r\n";
    assert_eq!(
        clean_text(output.as_bytes()),
        "first\r\nWelcome\r\nsecond\r\n"
    );

    let zsh = "a\r\n [ -z $WARP_BOOTSTRAPPED ] && eval 'x'\r\n read -r -d '' WARP_BOOTSTRAP_VAR << 'EOM'; eval \"$WARP_BOOTSTRAP_VAR\"; unset WARP_BOOTSTRAP_VAR\r\nheredoc> body\r\nheredoc> EOM\r\nb\r\n";
    assert_eq!(clean_text(zsh.as_bytes()), "a\r\nb\r\n");

    let fish = "a\r\n test -z \"$WARP_BOOTSTRAPPED\"; and eval x\r\nbegin\r\n  set -g WARP_BOOTSTRAPPED 1\r\n  set -g fish_private_mode $saved_fish_private_mode\r\nend\r\nb\r\n";
    assert_eq!(clean_text(fish.as_bytes()), "a\r\nb\r\n");
}

#[test]
fn a_setup_line_without_a_script_only_drops_itself() {
    assert_eq!(
        clean_text(b"a\r\n [ -z $WARP_BOOTSTRAPPED ] && eval 'x'\r\nb\r\n"),
        "a\r\nb\r\n"
    );
}

#[test]
fn recognises_setup_lines_behind_control_sequences() {
    let output = b"a\r\n\x1b[?2004l\r\x1b[?2004h\x1b]0;t\x07\x1b[01;32mme\x1b[00m$  [ -z $WARP_BOOTSTRAPPED ] && eval 'x'\r\n\x1b[?2004l\r\x1b[?2004h>  body\r\n\x1b[?2004l\r\x1b[?2004h> EOM\r\n\x1b[?2004l\r\x1b[?2004h\x1b[01;32mme\x1b[00m$  stty sane\r\nb\r\n";
    assert_eq!(clean_text(output), "a\r\nb\r\n");
    assert_eq!(
        visible_text(b"\x1b[?2004l\r\x1b[?2004h> EOM\r\n"),
        "> EOM\r\n"
    );
}

fn hook(json: &str) -> Vec<u8> {
    let mut sequence = b"\x1bP$d".to_vec();
    sequence.extend(
        json.bytes()
            .flat_map(|byte| format!("{byte:02x}").into_bytes()),
    );
    sequence.extend_from_slice(b"\x1b\\");
    sequence
}

#[test]
fn drops_what_the_setup_printed_until_it_is_complete() {
    let mut output = b"before\r\n$  [ -z $WARP_BOOTSTRAPPED ] && eval 'x'\r\n".to_vec();
    output.extend(hook(r#"{"hook": "InitShell", "value": {}}"#));
    output.extend_from_slice(b"> EOM\r\nWelcome to the host\r\n");
    output.extend(hook(
        r#"{"hook": "Bootstrapped", "value": {"shell": "bash"}}"#,
    ));
    output.extend(hook(r#"{"hook": "Precmd", "value": {}}"#));
    output.extend_from_slice(b"echo after\r\nafter\r\n");
    assert_eq!(clean_text(&output), "before\r\necho after\r\nafter\r\n");
}

#[test]
fn a_lone_setup_hook_leaves_no_trace() {
    let mut output = b"a\r\n".to_vec();
    output.extend(hook(r#"{"hook": "Bootstrapped"}"#));
    output.extend_from_slice(b"b\r\n");
    assert_eq!(clean_text(&output), "a\r\nb\r\n");
}

#[test]
fn drops_background_generator_commands() {
    let output = b"a\r\nwarp_run_generator_command 1796033695439503 'git --no-optional-locks branch --no-color'\r\n\x1b[?2004lwarp_run_generator_command 17 ' cd /Users/me && find . -maxdepth 1 -type d -print0'\r\nb\r\n";
    assert_eq!(clean_text(output), "a\r\nb\r\n");
}

#[test]
fn drops_generator_commands_zsh_redrew() {
    // zsh echoes a pasted command, redraws its pasted part highlighted, then returns to the
    // start of the line before moving on.
    let output = b"a\r\nzsh-user ~ % warp_run_generator_command 17 'git branch'\x1b[12D\x1b[7mgit branch'\x1b[27m\r\r\nb\r\n";
    assert_eq!(clean_text(output), "a\r\nb\r\n");
}

#[test]
fn a_line_shows_what_overwrote_it() {
    assert_eq!(visible_text(b"50%\r100%\r\n"), "100%\r\n");
    assert_eq!(visible_text(b"abcdef\rxy\n"), "xycdef\n");
    assert_eq!(visible_text(b"abcdef\rxy\x1b[K"), "xy");
    assert_eq!(visible_text(b"abc\x08\x08X"), "aXc");
    assert_eq!(visible_text(b"abc\x1b[2DY\x1b[3CZ"), "aYc  Z");
}

#[test]
fn drops_marked_prompts() {
    let output = b"a\r\n\x1b]133;A\x07zsh-user ~ % \x1b]133;B\x07\x1b]133;P;k=r\x07right\x1b]133;B\x07echo first\x1b[10Decho first\r\r\nfirst\r\n\x1b]133;A\x07zsh-user ~ % \x1b]133;B\x07";
    assert_eq!(
        clean_text(output),
        "a\r\necho first\x1b[10Decho first\r\r\nfirst\r\n"
    );
    // A marker that is not followed by the end of a prompt only goes itself.
    assert_eq!(clean_text(b"x\x1b]133;A\x07y\r\n"), "xy\r\n");
}

#[test]
fn drops_background_commands_redrawn_over_several_lines() {
    let precmd = hook(r#"{"hook": "Precmd", "value": {}}"#);
    let generator = hook(
        r#"{"hook": "Preexec", "value": {"command": "warp_run_generator_command 1 ' cd /home && find .'"}}"#,
    );
    let user = hook(r#"{"hook": "Preexec", "value": {"command": "echo first"}}"#);
    let mut output = precmd.clone();
    output.extend_from_slice(
        b"> warp_run_generator_command 1 '\r\n && find . -maxdepth 1\r\n     \\'\r\n",
    );
    output.extend(generator);
    output.extend_from_slice(b"\r\n");
    output.extend(precmd.clone());
    output.extend_from_slice(b"echo first\r\n");
    output.extend(user);
    output.extend_from_slice(b"first\r\n");
    output.extend(precmd);
    output.extend_from_slice(b"> ");
    assert_eq!(clean_text(&output), "echo first\r\nfirst\r\n> ");
}

#[test]
fn drops_powershell_background_commands() {
    fn osc(json: &str) -> Vec<u8> {
        let mut sequence = b"\x1b]9278;d;".to_vec();
        sequence.extend(
            json.bytes()
                .flat_map(|byte| format!("{byte:02X}").into_bytes()),
        );
        sequence.push(0x07);
        sequence
    }
    let precmd = osc(r#"{"hook":"Precmd","value":{}}"#);
    let mut output = precmd.clone();
    output.extend_from_slice(b"PS> Warp-Run-GeneratorCommand 1 'Get-ChildItem'\r\n");
    output.extend(osc(
        r#"{"hook":"Preexec","value":{"command":"Warp-Run-GeneratorCommand 1 'Get-ChildItem'"}}"#,
    ));
    output.extend(precmd.clone());
    output.extend_from_slice(b"Get-Date\r\n");
    output.extend(osc(r#"{"hook":"Preexec","value":{"command":"Get-Date"}}"#));
    output.extend_from_slice(b"Tuesday\r\n");
    output.extend(precmd);
    assert_eq!(clean_text(&output), "Get-Date\r\nTuesday\r\n");
}

#[test]
fn drops_questions_to_the_terminal() {
    assert_eq!(
        clean_text(b"\x1b[c\x1b[>0c\x1b[6na\x1b[1mb\x1b[0m\r\n"),
        "a\x1b[1mb\x1b[0m\r\n"
    );
}

#[test]
fn keeps_a_run_with_the_users_command_among_background_ones() {
    let precmd = hook(r#"{"hook": "Precmd", "value": {}}"#);
    let mut output = precmd.clone();
    output.extend_from_slice(b"echo kept\r\n");
    output.extend(hook(
        r#"{"hook": "Preexec", "value": {"command": "echo kept"}}"#,
    ));
    output.extend_from_slice(b"kept\r\n");
    output.extend(hook(
        r#"{"hook": "Preexec", "value": {"command": "warp_run_generator_command 1 'ls'"}}"#,
    ));
    output.extend(precmd);
    assert_eq!(clean_text(&output), "echo kept\r\nkept\r\n");
}

#[test]
fn output_drawn_from_the_top_after_each_reset_is_put_together() {
    let output =
        b"\x1b[1;1Hfirst\r\nout one\r\n\x1b]9279\x07\x1b[1;1Hsecond\r\nout two\r\n\x1b]9279";
    assert_eq!(
        String::from_utf8(render_drawn(output, 40, 5)).unwrap(),
        "first\r\nout one\r\nsecond\r\nout two\r\n"
    );
}

/// About what a session running a full-screen-ish program inline (redrawing with cursor
/// movement, as Claude Code does) with many shell integration hooks keeps: `clean` must stay
/// fast on it, as it runs for every history request. `cargo test --release -- --ignored`.
#[test]
#[ignore]
fn cleans_a_full_log_quickly() {
    let hook = |name: &str| {
        let json = format!("{{\"hook\":\"{name}\",\"value\":{{\"command\":\"ls\"}}}}");
        let hex: String = json.bytes().map(|byte| format!("{byte:02x}")).collect();
        format!("\x1bP$d{hex}\x1b\\").into_bytes()
    };
    let mut output = Vec::new();
    while output.len() < 10 * 1024 * 1024 {
        output.extend_from_slice(&hook("Preexec"));
        for line in 0..20 {
            output.extend_from_slice(
                format!("\x1b[2K\x1b[1A\x1b[38;5;{line}m│ some redrawn text {line} \x1b[0m\r\n")
                    .as_bytes(),
            );
        }
        output.extend_from_slice(b"\x1b]133;A\x07$ \x1b]133;B\x07");
        output.extend_from_slice(&hook("Precmd"));
    }
    let started = std::time::Instant::now();
    let cleaned = clean(&output, 6000);
    let took = started.elapsed();
    eprintln!("cleaned {} bytes in {took:?}", output.len());
    assert!(cleaned.len() <= 6000);
    assert!(took < std::time::Duration::from_secs(2), "took {took:?}");
}

/// A cursor movement to a huge column, which any program's output can ask for, neither pads
/// the line out to it (taking all the memory) nor overflows.
#[test]
fn huge_cursor_movements_stay_cheap() {
    for movement in ["999999999999C", "18446744073709551615C", "999999999999G"] {
        let output = format!("a\x1b[{movement}b\r\n\x1b[5C\x1b[{movement}c\r\n");
        let started = std::time::Instant::now();
        assert_eq!(clean_text(output.as_bytes()), output);
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }
}

/// A setup line redrawn with cursor movements is still recognised.
#[test]
fn recognises_setup_lines_redrawn_with_cursor_movements() {
    let output = b"x\x1b[3D ferry-remote\x1b[1Chistory\r\nkept\r\n";
    assert_eq!(clean_text(output), "kept\r\n");
}
