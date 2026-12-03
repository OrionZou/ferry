//! End-to-end check of the iOS core against a real host, from a desktop:
//!
//!   cargo run --example e2e -- keygen KEYFILE          writes a key, prints its public line
//!   cargo run --example e2e -- run HOST PORT USER KEYFILE [SESSION]
//!
//! `run` checks the host, attaches to SESSION (default `ios-e2e`), types a command, waits for
//! its output, reports the link state, detaches and lists the sessions again.

// Warp's lint against `Instant` (for WASM) does not apply to this desktop check.
#![allow(clippy::disallowed_types)]

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferry_core::{generate_key, AttachConfig, FerryHost, HostConfig, SessionEnd, SessionListener};

#[derive(Debug)]
enum Heard {
    Output(String),
    Attached,
    Link(bool),
    Notice(String),
    Ended(String),
}

struct Listener(Mutex<Sender<Heard>>);

impl SessionListener for Listener {
    fn on_output(&self, data: Vec<u8>) {
        let _ = self
            .0
            .lock()
            .unwrap()
            .send(Heard::Output(String::from_utf8_lossy(&data).into_owned()));
    }
    fn on_attached(&self) {
        let _ = self.0.lock().unwrap().send(Heard::Attached);
    }
    fn on_link(&self, up: bool) {
        let _ = self.0.lock().unwrap().send(Heard::Link(up));
    }
    fn on_notice(&self, message: String) {
        let _ = self.0.lock().unwrap().send(Heard::Notice(message));
    }
    fn on_ended(&self, end: SessionEnd) {
        let text = match end {
            SessionEnd::Exited { code } => format!("exited {code}"),
            SessionEnd::Detached => "detached".to_owned(),
            SessionEnd::Failed { error } => format!("failed: {error}"),
        };
        let _ = self.0.lock().unwrap().send(Heard::Ended(text));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("keygen") => {
            let pair = generate_key("ferry-e2e".to_owned()).unwrap();
            std::fs::write(&args[1], pair.private_openssh).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&args[1], std::fs::Permissions::from_mode(0o600)).unwrap();
            }
            println!("{}", pair.public_openssh);
        }
        Some("run") => run(&args[1..]),
        Some("focus") => focus(&args[1..]),
        Some("upload") => upload(&args[1..]),
        Some("password") => password(&args[1..]),
        _ => eprintln!("usage: e2e keygen KEYFILE | run HOST PORT USER KEYFILE [SESSION]"),
    }
}

fn run(args: &[String]) {
    let host = FerryHost::new(HostConfig {
        host: args[0].clone(),
        port: args[1].parse().unwrap(),
        user: args[2].clone(),
        private_key: std::fs::read_to_string(&args[3]).unwrap(),
        expected_host_keys: Vec::new(),
    })
    .unwrap();
    let session = args.get(4).cloned().unwrap_or_else(|| "ios-e2e".to_owned());

    let status = host.check().expect("check");
    println!(
        "check: {} {} {} worker={:?} {:?} sessions={:?}",
        status.os,
        status.arch,
        status.hostname,
        status.worker,
        status.worker_version,
        status.sessions.iter().map(|s| &s.name).collect::<Vec<_>>()
    );
    println!("host key: {:?}", host.host_key());

    let (sender, heard) = mpsc::channel();
    let attached = host.attach(
        AttachConfig {
            session: session.clone(),
            cols: 60,
            rows: 20,
            history_bytes: 4096,
            lang: Some("en_US.UTF-8".to_owned()),
            udp: true,
        },
        Arc::new(Listener(Mutex::new(sender))),
    );
    let marker = format!("hello-from-ios-{}", std::process::id());
    attached.send_input(format!("echo {marker}; stty size\r").into_bytes());
    let mut output = String::new();
    let mut link_up = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut resized = false;
    while std::time::Instant::now() < deadline {
        match heard.recv_timeout(Duration::from_millis(200)) {
            Ok(Heard::Output(text)) => output.push_str(&text),
            Ok(Heard::Attached) => println!("attached"),
            Ok(Heard::Link(up)) => {
                println!("link up={up}");
                link_up = up;
            }
            Ok(Heard::Notice(message)) => println!("notice: {message}"),
            Ok(Heard::Ended(end)) => {
                println!("ended: {end}");
                break;
            }
            Err(_) => {}
        }
        let echoed = output.matches(&marker).count() >= 2;
        if echoed && link_up && !resized {
            resized = true;
            attached.resize(50, 15);
            attached.focus();
            attached.send_input(b"stty size\r".to_vec());
        }
        if resized && output.contains("15 50") {
            break;
        }
    }
    println!("--- output (last 600 bytes) ---");
    let tail: String = output
        .chars()
        .rev()
        .take(600)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    println!("{tail}");
    println!("---");
    assert!(
        output.matches(&marker).count() >= 2,
        "command output missing"
    );
    assert!(output.contains("20 60"), "initial size not applied");
    assert!(output.contains("15 50"), "resize not applied");
    attached.detach();
    while let Ok(event) = heard.recv_timeout(Duration::from_secs(5)) {
        if let Heard::Ended(end) = event {
            println!("ended: {end}");
            break;
        }
    }
    let status = host.check().expect("check again");
    let found = status.sessions.iter().find(|s| s.name == session);
    println!(
        "after detach: {:?}",
        found.map(|s| (&s.name, s.attached_clients, s.busy))
    );
    assert!(found.is_some(), "session not kept");
    let previews = host
        .session_previews(vec!["ios-e2e".to_owned()], 2)
        .expect("previews");
    for preview in &previews {
        println!("preview {}: {:?}", preview.name, preview.lines);
    }
    println!("OK");
}

fn host_of(args: &[String]) -> Arc<FerryHost> {
    FerryHost::new(HostConfig {
        host: args[0].clone(),
        port: args[1].parse().unwrap(),
        user: args[2].clone(),
        private_key: std::fs::read_to_string(&args[3]).unwrap(),
        expected_host_keys: Vec::new(),
    })
    .unwrap()
}

/// Two clients on one session with different sizes; the first one turning back (focus)
/// without typing must get its size back, over UDP.
fn focus(args: &[String]) {
    ferry_remote::trace::init_from_env();
    let host = host_of(args);
    let session = format!("ios-focus-{}", std::process::id());
    let attach = |cols, rows| {
        let (sender, heard) = mpsc::channel();
        let attached = host.attach(
            AttachConfig {
                session: session.clone(),
                cols,
                rows,
                history_bytes: 0,
                lang: None,
                udp: true,
            },
            Arc::new(Listener(Mutex::new(sender))),
        );
        (attached, heard)
    };
    let wait_for = |heard: &mpsc::Receiver<Heard>, text: &str, output: &mut String| {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            if let Ok(Heard::Output(chunk)) = heard.recv_timeout(Duration::from_millis(100)) {
                output.push_str(&chunk);
                if output.contains(text) {
                    return true;
                }
            }
        }
        false
    };
    let (a, a_heard) = attach(60, 20);
    a.send_input(b"while true; do echo \"size=$(stty size)\"; sleep 0.3; done\r".to_vec());
    let mut a_out = String::new();
    assert!(wait_for(&a_heard, "size=20 60", &mut a_out), "A's size");
    std::thread::sleep(Duration::from_secs(2));
    let (b, b_heard) = attach(90, 30);
    let mut b_out = String::new();
    assert!(
        wait_for(&b_heard, "size=30 90", &mut b_out),
        "B's size on attach"
    );
    println!("B took the size");
    a_out.clear();
    a.focus();
    assert!(
        wait_for(&a_heard, "size=20 60", &mut a_out),
        "A's size after focus"
    );
    println!("A took the size back with focus");
    b.focus();
    b_out.clear();
    assert!(
        wait_for(&b_heard, "size=30 90", &mut b_out),
        "B's size after focus"
    );
    println!("B took it back with focus");
    a.send_input(vec![3]);
    a.detach();
    b.detach();
    std::thread::sleep(Duration::from_millis(500));
    host.kill_session(session).expect("kill");
    println!("OK");
}

/// Sends a file to the host's clipboard folder and reads its quick commands.
fn upload(args: &[String]) {
    let host = host_of(args);
    let data = b"hello from the phone".to_vec();
    let path = host
        .upload_clipboard("20261204-test-note.txt".to_owned(), data)
        .expect("upload");
    println!("uploaded to {path}");
    assert!(path.ends_with("/.ferry-remote/clipboard/iphone/20261204-test-note.txt"));
    assert!(host
        .upload_clipboard("../escape".to_owned(), b"x".to_vec())
        .is_err());
    let rows = host.quick_commands().expect("quick commands");
    println!(
        "quick commands: {:?}",
        rows.iter().map(|r| (&r.name, &r.host)).collect::<Vec<_>>()
    );
    println!("OK");
}

/// Installs a fresh key with a password (HOST PORT USER PASSWORD), then logs in with the key.
fn password(args: &[String]) {
    let pair = generate_key("ferry-e2e-password".to_owned()).unwrap();
    let config = |key: String| HostConfig {
        host: args[0].clone(),
        port: args[1].parse().unwrap(),
        user: args[2].clone(),
        private_key: key,
        expected_host_keys: Vec::new(),
    };
    let host = FerryHost::new(config(pair.private_openssh.clone())).unwrap();
    assert!(host.check().is_err(), "the new key should not work yet");
    let wrong = host.install_key_with_password("wrong-password".to_owned());
    println!("wrong password: {wrong:?}");
    host.install_key_with_password(args[3].clone())
        .expect("install");
    host.install_key_with_password(args[3].clone())
        .expect("install again");
    let fresh = FerryHost::new(config(pair.private_openssh)).unwrap();
    let status = fresh.check().expect("check with the installed key");
    println!(
        "logged in with the new key: {} sessions",
        status.sessions.len()
    );
    println!("OK");
}
