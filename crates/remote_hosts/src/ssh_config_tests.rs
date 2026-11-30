use std::fs;
use std::path::{Path, PathBuf};

use super::*;

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "remote_hosts_ssh_config_{name}_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join(".ssh")).unwrap();
    dir
}

#[test]
fn lists_concrete_aliases_in_order_without_patterns() {
    let config = SshConfig::parse(
        "Host web db\n  HostName 10.0.0.1\nHost *.internal !bastion ?x\nHost web\nHost=api\n",
        Path::new("/cfg"),
        Path::new("/home/me"),
    );
    let aliases: Vec<&str> = config.hosts().iter().map(|h| h.alias.as_str()).collect();
    assert_eq!(aliases, ["web", "db", "api"]);
    assert_eq!(config.hosts()[0].source, Path::new("/cfg"));
}

#[test]
fn first_value_wins_and_defaults_apply() {
    let config = SshConfig::parse(
        "\
Port 2200
Host web
    HostName web.example.com
    user deploy
Host *
    User fallback
    Port 22
    HostName %h.lan
",
        Path::new("/cfg"),
        Path::new("/home/me"),
    );
    assert_eq!(
        config.resolve("web"),
        ResolvedHost {
            hostname: "web.example.com".into(),
            user: Some("deploy".into()),
            port: 2200,
        }
    );
    assert_eq!(
        config.resolve("other"),
        ResolvedHost {
            hostname: "other.lan".into(),
            user: Some("fallback".into()),
            port: 2200,
        }
    );
}

#[test]
fn unknown_alias_leads_to_itself() {
    let config = SshConfig::parse("", Path::new("/cfg"), Path::new("/home/me"));
    assert_eq!(
        config.resolve("box"),
        ResolvedHost {
            hostname: "box".into(),
            user: None,
            port: 22,
        }
    );
}

#[test]
fn negated_patterns_exclude_hosts() {
    let config = SshConfig::parse(
        "Host * !bastion\n  User jumpy\n",
        Path::new("/cfg"),
        Path::new("/home/me"),
    );
    assert_eq!(config.resolve("bastion").user, None);
    assert_eq!(config.resolve("web").user.as_deref(), Some("jumpy"));
}

#[test]
fn match_blocks_are_not_applied() {
    let config = SshConfig::parse(
        "Match host web\n  User matched\nHost web\n  User hosted\n",
        Path::new("/cfg"),
        Path::new("/home/me"),
    );
    assert_eq!(config.resolve("web").user.as_deref(), Some("hosted"));
}

#[test]
fn quoted_arguments_stay_together() {
    assert_eq!(
        split_line("  IdentityFile = \"/a b/key\" x").unwrap(),
        (
            "identityfile".to_owned(),
            vec!["/a b/key".to_owned(), "x".to_owned()]
        )
    );
    assert_eq!(split_line("# comment"), None);
    assert_eq!(split_line("   "), None);
}

#[test]
fn wildcards() {
    assert!(wildcard_match("*", "anything"));
    assert!(wildcard_match("*.lan", "box.lan"));
    assert!(!wildcard_match("*.lan", "box.lan2"));
    assert!(wildcard_match("b?x", "box"));
    assert!(wildcard_match("a*b*c", "aXXbYYc"));
    assert!(!wildcard_match("a*b*c", "aXXbYY"));
    assert!(wildcard_match("", ""));
}

#[test]
fn includes_are_followed_relative_to_dot_ssh() {
    let home = scratch_dir("include");
    fs::create_dir_all(home.join(".ssh/conf.d")).unwrap();
    fs::write(
        home.join(".ssh/config"),
        "Host mac\n  HostName 192.168.0.5\n  User me\nInclude conf.d/*.conf\n",
    )
    .unwrap();
    fs::write(home.join(".ssh/conf.d/b.conf"), "Host b-host\n").unwrap();
    fs::write(home.join(".ssh/conf.d/a.conf"), "Host a-host\n").unwrap();
    fs::write(home.join(".ssh/conf.d/ignored.txt"), "Host nope\n").unwrap();
    let ferry = home.join(".ferry/ssh_config");
    ensure_file(&ferry).unwrap();
    let mut text = fs::read_to_string(&ferry).unwrap();
    text.insert_str(0, "Host mine\n  HostName 10.1.1.1\n");
    fs::write(&ferry, text).unwrap();

    let config = SshConfig::load(&ferry, &home);
    let aliases: Vec<&str> = config.hosts().iter().map(|h| h.alias.as_str()).collect();
    assert_eq!(aliases, ["mine", "mac", "a-host", "b-host"]);
    assert_eq!(config.hosts()[0].source, ferry);
    assert_eq!(config.hosts()[1].source, home.join(".ssh/config"));
    assert_eq!(config.resolve("mac").hostname, "192.168.0.5");
    assert_eq!(config.resolve("mine").hostname, "10.1.1.1");
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn missing_file_is_empty() {
    let config = SshConfig::load(Path::new("/nonexistent/ferry"), Path::new("/nonexistent"));
    assert!(config.hosts().is_empty());
}

#[test]
fn ensure_file_keeps_existing_content() {
    let home = scratch_dir("ensure");
    let path = home.join("cfg");
    fs::write(&path, "Host keep\n").unwrap();
    ensure_file(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "Host keep\n");
    fs::remove_dir_all(home).unwrap();
}
