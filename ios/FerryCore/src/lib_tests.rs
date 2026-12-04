use super::redact;

#[test]
fn masks_tokens_and_passwords() {
    assert_eq!(
        redact("API_TOKEN=sk-test-0000aaaa1111bbbb2222 claude"),
        "API_TOKEN=••• claude"
    );
    assert_eq!(
        redact("HTTPS_PROXY=http://someone:not-a-real-pass@10.0.0.1:3128"),
        "HTTPS_PROXY=http://someone:•••@10.0.0.1:3128"
    );
    assert_eq!(redact("Ab12Cd34Ef56Gh78Ij90KlMnOpQr more"), "••• more");
    assert_eq!(redact("export sk-abcdefghijklmnopqrstuvwxyz"), "export •••");
}

#[test]
fn leaves_ordinary_output_alone() {
    for line in [
        "tester@60822645272a:~$ ls -la",
        "Compiling ferry_remote v0.5.6 (/home/orion/repos/warp-ios/crates/ferry_remote)",
        "epoch 12/40 loss=0.0231",
        "git checkout 0fec4dd2b8c1",
        "user@example.com wrote",
    ] {
        assert_eq!(redact(line), line);
    }
}
