use super::*;

fn hex(text: &str) -> String {
    text.bytes().map(|b| format!("{b:02x}")).collect()
}

fn hook(json: &str) -> Vec<u8> {
    format!("\x1bP$d{}\x1b\\", hex(json)).into_bytes()
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap()
}

#[test]
fn draws_a_prompt_line_and_the_exit_code() {
    let mut renderer = Renderer::new();
    renderer.active_block = Some("b-0".to_owned());
    let mut out = renderer.feed(&hook(
        r#"{"hook":"InitShell","value":{"home_dir":"/home/me"}}"#,
    ));
    out.extend(renderer.feed(&hook(
        r#"{"hook":"Precmd","value":{"pwd":"/home/me/src","git_branch":"main"}}"#,
    )));
    assert!(!renderer.running);
    out.extend(renderer.feed(b"false\r\n"));
    out.extend(renderer.feed(&hook(r#"{"hook":"Preexec","value":{"command":"false"}}"#)));
    assert!(renderer.running);
    out.extend(renderer.feed(&hook(
        r#"{"hook":"CommandFinished","value":{"exit_code":1,"next_block_id":"b-1"}}"#,
    )));
    assert!(!renderer.running);
    assert_eq!(renderer.active_block.as_deref(), Some("b-1"));
    out.extend(renderer.feed(&hook(r#"{"hook":"Precmd","value":{"pwd":"/tmp"}}"#)));
    let shown = text(out);
    assert_eq!(
        shown,
        "\x1b[0m\x1b[36m~/src\x1b[0m  \x1b[35mmain\x1b[0m\r\n\x1b[2m$\x1b[0m false\r\n\
         \x1b[0m\x1b[31m✗ exit 1\x1b[0m\r\n\r\n\x1b[0m\x1b[36m/tmp\x1b[0m\r\n\x1b[2m$\x1b[0m "
    );
}

#[test]
fn renders_the_scrollback_and_finds_the_active_block() {
    let blocks: Vec<ScrollbackBlock> = vec![
        serde_json::from_value(serde_json::json!({
            "id": "b-1", "stylized_command": b"ls".to_vec(), "stylized_output": b"a\nb\n".to_vec(),
            "pwd": "/root", "exit_code": 0, "did_execute": true, "completed_ts": "2026-12-05T00:00:00Z",
        }))
        .unwrap(),
        serde_json::from_value(serde_json::json!({
            "id": "b-2", "stylized_command": b"sleep 9".to_vec(), "stylized_output": [],
            "pwd": "/root", "did_execute": true, "completed_ts": null, "unknown_field": 1,
        }))
        .unwrap(),
    ];
    let mut renderer = Renderer::new();
    let shown = text(renderer.scrollback(&blocks, "b-0"));
    assert!(
        shown.contains("\x1b[2m$\x1b[0m ls\r\na\r\nb\x1b[0m\r\n"),
        "{shown:?}"
    );
    assert!(shown.ends_with("\x1b[2m$\x1b[0m sleep 9\r\n"), "{shown:?}");
    assert_eq!(renderer.active_block.as_deref(), Some("b-2"));
    assert!(renderer.running);
}

#[test]
fn shortens_home_directories() {
    assert_eq!(shorten_path("/home/me/x", None), "~/x");
    assert_eq!(shorten_path("/Users/me", None), "~");
    assert_eq!(shorten_path("/srv/x", Some("/srv")), "~/x");
    assert_eq!(shorten_path("/opt", None), "/opt");
}
