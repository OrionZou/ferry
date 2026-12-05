use super::*;

// Fake secrets are put together at run time, so that the source holds nothing that looks
// like a real one to secret scanners.
fn anthropic() -> String {
    format!(
        "sk-ant-oat01-{}_{}-{}",
        "Ab1".repeat(12),
        "Cd2".repeat(10),
        "Ef3".repeat(8)
    )
}

fn github() -> String {
    format!("ghp_{}", "aB3".repeat(12))
}

fn redact(text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    Redactor::builtin().redact_text(&mut bytes);
    String::from_utf8(bytes).unwrap()
}

fn redact_terminal(text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    Redactor::builtin().redact_terminal(&mut bytes);
    String::from_utf8(bytes).unwrap()
}

fn stars(text: &str) -> String {
    "*".repeat(text.len())
}

#[test]
fn every_builtin_pattern_compiles() {
    for pattern in BUILTIN {
        regex::Regex::new(pattern.regex)
            .unwrap_or_else(|error| panic!("{}: {error}", pattern.name));
    }
}

#[test]
fn masks_keys_by_their_shape() {
    let key = anthropic();
    assert_eq!(
        redact(&format!("key {key} end")),
        format!("key {} end", stars(&key))
    );
    let token = github();
    assert_eq!(
        redact(&format!("[{token}]")),
        format!("[{}]", stars(&token))
    );
    let aws = format!("AKIA{}", "ABCD1234".repeat(2));
    assert_eq!(redact(&aws), stars(&aws));
}

#[test]
fn keeps_lengths() {
    let text = format!("a {} b http://u:pw123@h c", anthropic());
    assert_eq!(redact(&text).len(), text.len());
}

#[test]
fn masks_only_the_value_of_secret_variables() {
    let key = anthropic();
    assert_eq!(
        redact(&format!("CLAUDE_CODE_OAUTH_TOKEN={key} claude")),
        format!("CLAUDE_CODE_OAUTH_TOKEN={} claude", stars(&key))
    );
    assert_eq!(redact("DB_PASSWORD=hunter2x ok"), "DB_PASSWORD=******** ok");
    assert_eq!(
        redact("export API_KEY=\"abc def\""),
        "export API_KEY=**** ****"
    );
}

#[test]
fn leaves_numbers_references_and_lowercase_names() {
    for text in [
        "MAX_TOKENS=1024",
        "GH_TOKEN=$GITHUB_TOKEN",
        "max_tokens=abc",
        "is_secret_redaction_enabled: bool",
        "Self::ToggleSecretRedaction => x",
        "ssh git@github.com:org/repo.git",
        "http://example.com:8080/path",
        "192.168.0.193 and 10.0.0.1",
    ] {
        assert_eq!(redact(text), text);
    }
}

#[test]
fn masks_passwords_in_urls_but_not_the_rest() {
    assert_eq!(
        redact("HTTPS_PROXY=http://lanproxy:S3cretPass@192.168.0.193:7891 claude"),
        "HTTPS_PROXY=http://lanproxy:**********@192.168.0.193:7891 claude"
    );
}

#[test]
fn masks_authorization_headers_and_json_fields() {
    assert_eq!(
        redact("curl -H 'Authorization: Bearer abc.def-ghi' x"),
        "curl -H 'Authorization: Bearer ***********' x"
    );
    assert_eq!(
        redact(r#"{"access_token": "abcdef123", "max_tokens": 5}"#),
        r#"{"access_token": "*********", "max_tokens": 5}"#
    );
}

#[test]
fn masked_text_is_not_found_again() {
    let once = redact(&format!("A_TOKEN=abc123 {} http://u:p@h", anthropic()));
    let mut bytes = once.clone().into_bytes();
    assert_eq!(Redactor::builtin().redact_text(&mut bytes), 0);
    assert_eq!(String::from_utf8(bytes).unwrap(), once);
}

#[test]
fn finds_secrets_split_by_escape_sequences() {
    // As bash draws pasted text: highlighted in pieces.
    let output = "\x1b[7mHTTPS_PROXY=http://lanproxy\x1b[27m\x1b[7m:\x1b[27m\x1b[7mS3cretPass@192.168.0.193:7891\x1b[27m";
    let expected = "\x1b[7mHTTPS_PROXY=http://lanproxy\x1b[27m\x1b[7m:\x1b[27m\x1b[7m**********@192.168.0.193:7891\x1b[27m";
    assert_eq!(redact_terminal(output), expected);

    let key = anthropic();
    let (head, tail) = key.split_at(15);
    let output = format!("\x1b[1m{head}\x1b]0;title\x07{tail}\x1b[0m\r\n");
    let masked = redact_terminal(&output);
    assert_eq!(
        masked,
        format!(
            "\x1b[1m{}\x1b]0;title\x07{}\x1b[0m\r\n",
            stars(head),
            stars(tail)
        )
    );
}

#[test]
fn does_not_join_text_across_lines() {
    // Neither line alone is a key.
    let output = "sk-abcdefghij\r\nklmnopqrstuvwxyz";
    assert_eq!(redact_terminal(output), output);
}

#[test]
fn leaves_escape_sequences_and_other_text_alone() {
    let output = "\x1b[38;5;196m中文 text\x1b[0m \x1b]8;;http://u:p@h\x1b\\link\x1b]8;;\x1b\\";
    assert_eq!(redact_terminal(output), output);
}

#[test]
fn extra_patterns_add_to_the_builtin_ones() {
    let (redactor, errors) = Redactor::with_extra(["corp-[0-9]{6}", "("]);
    assert_eq!(errors.len(), 1);
    let mut bytes = format!("id corp-123456 {}", github()).into_bytes();
    assert_eq!(redactor.redact_text(&mut bytes), 2);
    assert!(String::from_utf8(bytes)
        .unwrap()
        .starts_with("id *********** "));
}
