use super::edit_line;

#[test]
fn puts_a_command_line_together() {
    let (line, submitted) = edit_line(String::new(), b"lsx\x7f -l");
    assert_eq!(line, "ls -l");
    assert!(submitted.is_empty());
    let (line, submitted) = edit_line(line, b"\x1b[D\x1b[200~ /tmp\x1b[201~\r");
    assert_eq!(line, "");
    assert_eq!(submitted, vec!["ls -l /tmp".to_owned()]);
    let (line, _) = edit_line("rm -rf".to_owned(), b"\x03");
    assert_eq!(line, "");
    let (line, submitted) = edit_line(String::new(), "echo 你好\r".as_bytes());
    assert_eq!(
        (line.as_str(), submitted),
        ("", vec!["echo 你好".to_owned()])
    );
}
