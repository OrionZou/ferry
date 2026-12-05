//! End-to-end check of session sharing in the iOS core, against the real Supabase project and
//! a real host, from a desktop:
//!
//!   cargo run --example share_e2e -- HOST PORT USER KEYFILE
//!   cargo run --example share_e2e -- host HOST PORT USER KEYFILE SECONDS
//!   cargo run --example share_e2e -- watch LINK SECONDS
//!
//! `host` only shares a session (as A, open to editors) and prints a line every few seconds;
//! `watch` only watches one (as B), types into it with edit access and asks for it otherwise:
//! to try the app against.
//!
//! Needs two signed-in accounts: `RELAY_URL`, `RELAY_KEY`, and `A_TOKEN`/`A_USER` (shares)
//! and `B_TOKEN`/`B_USER` (watches). Account A attaches to a new session on the host and
//! shares it; B watches it, types into it with edit access, loses edit access, asks for it
//! back, and sees the share end.

// Warp's lint against `Instant` (for WASM) does not apply to this desktop check.
#![allow(clippy::disallowed_types)]

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ferry_core::share::sharer::{RoleRequest, ShareListener, ShareParticipant};
use ferry_core::share::viewer::{watch_shared_session, ViewerListener};
use ferry_core::share::{
    shared_session_id, AccountLink, HttpAnswer, HttpCall, ShareAccount, ShareRole,
};
use ferry_core::{AttachConfig, FerryError, FerryHost, HostConfig, SessionEnd, SessionListener};

fn var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} must be set"))
}

struct Link {
    token: String,
}

impl AccountLink for Link {
    fn access_token(&self) -> Result<String, FerryError> {
        Ok(self.token.clone())
    }

    /// Through `curl`, which knows the proxies set in the environment.
    fn http(&self, call: HttpCall) -> Result<HttpAnswer, FerryError> {
        let failed = |message: String| FerryError::Failed { message };
        let mut command = std::process::Command::new("curl");
        command
            .args(["-sS", "-X", &call.method, "--max-time"])
            .arg(format!("{}", call.timeout_seconds.ceil()))
            .args(["-w", "\n%{http_code}", "--data-binary", "@-"]);
        for (name, value) in &call.headers {
            command.arg("-H").arg(format!("{name}: {value}"));
        }
        if call.body.is_none() && call.method == "GET" {
            command.arg("-G");
        }
        let mut child = command
            .arg(&call.url)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|error| failed(error.to_string()))?;
        {
            use std::io::Write as _;
            let mut stdin = child.stdin.take().unwrap();
            stdin
                .write_all(call.body.as_deref().unwrap_or_default())
                .ok();
        }
        let output = child
            .wait_with_output()
            .map_err(|error| failed(error.to_string()))?;
        let mut body = output.stdout;
        let newline = body
            .iter()
            .rposition(|&b| b == b'\n')
            .ok_or_else(|| failed("no status".to_owned()))?;
        let status: u16 = String::from_utf8_lossy(&body[newline + 1..])
            .trim()
            .parse()
            .map_err(|_| failed("bad status".to_owned()))?;
        if status == 0 {
            return Err(failed("no answer".to_owned()));
        }
        body.truncate(newline);
        Ok(HttpAnswer { status, body })
    }
}

fn account(token: &str, user: &str, name: &str) -> (ShareAccount, Arc<dyn AccountLink>) {
    (
        ShareAccount {
            project_url: var("RELAY_URL"),
            api_key: var("RELAY_KEY"),
            user_id: user.to_owned(),
            display_name: name.to_owned(),
            email: None,
        },
        Arc::new(Link {
            token: token.to_owned(),
        }),
    )
}

// The fields are read when printing what was heard.
#[allow(dead_code)]
#[derive(Debug)]
enum Heard {
    SessionOutput(String),
    Shared(String),
    Participants(Vec<(String, ShareRole, bool)>),
    LinkRole(Option<ShareRole>),
    RoleRequest(RoleRequest),
    ShareNotice(String),
    ShareEnded(String),
    Joined(String, ShareRole, u16),
    ViewOutput(String),
    Role(ShareRole),
    Running(bool),
    Viewers(Vec<String>),
    ViewLink(bool),
    ViewNotice(String),
    ViewEnded(String),
    Other(String),
}

struct To(Mutex<Sender<Heard>>);

impl To {
    fn send(&self, heard: Heard) {
        let _ = self.0.lock().unwrap().send(heard);
    }
}

impl SessionListener for To {
    fn on_output(&self, data: Vec<u8>) {
        self.send(Heard::SessionOutput(
            String::from_utf8_lossy(&data).into_owned(),
        ));
    }
    fn on_attached(&self) {
        self.send(Heard::Other("attached".to_owned()));
    }
    fn on_link(&self, up: bool) {
        self.send(Heard::Other(format!("session link {up}")));
    }
    fn on_notice(&self, message: String) {
        self.send(Heard::Other(message));
    }
    fn on_ended(&self, end: SessionEnd) {
        let end = match end {
            SessionEnd::Exited { code } => format!("exited {code}"),
            SessionEnd::Detached => "detached".to_owned(),
            SessionEnd::Failed { error } => format!("failed: {error}"),
        };
        self.send(Heard::Other(format!("session ended {end}")));
    }
}

impl ShareListener for To {
    fn on_shared(&self, link: String) {
        self.send(Heard::Shared(link));
    }
    fn on_participants(&self, participants: Vec<ShareParticipant>) {
        self.send(Heard::Participants(
            participants
                .into_iter()
                .map(|p| (p.name, p.role, p.present))
                .collect(),
        ));
    }
    fn on_link_role(&self, role: Option<ShareRole>) {
        self.send(Heard::LinkRole(role));
    }
    fn on_role_request(&self, request: RoleRequest) {
        self.send(Heard::RoleRequest(request));
    }
    fn on_role_request_cancelled(&self, request_id: String) {
        self.send(Heard::Other(format!("request cancelled {request_id}")));
    }
    fn on_notice(&self, message: String) {
        self.send(Heard::ShareNotice(message));
    }
    fn on_ended(&self, reason: String) {
        self.send(Heard::ShareEnded(reason));
    }
}

impl ViewerListener for To {
    fn on_joined(&self, sharer: String, role: ShareRole, cols: u16, _rows: u16) {
        self.send(Heard::Joined(sharer, role, cols));
    }
    fn on_output(&self, data: Vec<u8>) {
        self.send(Heard::ViewOutput(
            String::from_utf8_lossy(&data).into_owned(),
        ));
    }
    fn on_size(&self, cols: u16, rows: u16) {
        self.send(Heard::Other(format!("size {cols}x{rows}")));
    }
    fn on_role(&self, role: ShareRole) {
        self.send(Heard::Role(role));
    }
    fn on_running(&self, running: bool) {
        self.send(Heard::Running(running));
    }
    fn on_pending_line(&self, line: String) {
        self.send(Heard::Other(format!("pending line {line:?}")));
    }
    fn on_viewers(&self, names: Vec<String>) {
        self.send(Heard::Viewers(names));
    }
    fn on_link(&self, up: bool) {
        self.send(Heard::ViewLink(up));
    }
    fn on_notice(&self, message: String) {
        self.send(Heard::ViewNotice(message));
    }
    fn on_ended(&self, reason: String) {
        self.send(Heard::ViewEnded(reason));
    }
}

/// Collects what is heard until `done` says so, failing after `seconds`.
struct Ears {
    heard: Receiver<Heard>,
    session_output: String,
    view_output: String,
    running: Option<bool>,
}

impl Ears {
    fn until(&mut self, what: &str, seconds: u64, mut done: impl FnMut(&Heard, &Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        if done(&Heard::Other(String::new()), self) {
            println!("ok: {what}");
            return;
        }
        while Instant::now() < deadline {
            let Ok(heard) = self.heard.recv_timeout(Duration::from_millis(200)) else {
                continue;
            };
            match &heard {
                Heard::SessionOutput(text) => self.session_output.push_str(text),
                Heard::ViewOutput(text) => self.view_output.push_str(text),
                Heard::Running(running) => {
                    self.running = Some(*running);
                    println!("  heard {heard:?}");
                }
                other => println!("  heard {other:?}"),
            }
            if done(&heard, self) {
                println!("ok: {what}");
                return;
            }
        }
        panic!(
            "timed out waiting for: {what}\n--- session output ---\n{}\n--- view output ---\n{}",
            self.session_output, self.view_output
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("host") => host_only(&args[1..]),
        Some("watch") => watch_only(&args[1..]),
        _ => full_check(&args),
    }
}

fn host_only(args: &[String]) {
    let host = FerryHost::new(HostConfig {
        host: args[0].clone(),
        port: args[1].parse().unwrap(),
        user: args[2].clone(),
        private_key: std::fs::read_to_string(&args[3]).unwrap(),
        expected_host_keys: Vec::new(),
    })
    .unwrap();
    let seconds: u64 = args[4].parse().unwrap();
    let (sender, heard) = mpsc::channel();
    let to = Arc::new(To(Mutex::new(sender)));
    let name = format!("share-host-{}", std::process::id());
    let session = host.attach(
        AttachConfig {
            session: name.clone(),
            cols: 60,
            rows: 20,
            history_bytes: 4096,
            lang: Some("en_US.UTF-8".to_owned()),
            udp: true,
        },
        to.clone(),
    );
    session.send_input(
        b"printf '\\033[32mhello from the shared session\\033[0m\\n'; cd /tmp\r".to_vec(),
    );
    let (account_a, link_a) = account(&var("A_TOKEN"), &var("A_USER"), "Sharer A");
    let share = session.share(account_a, link_a, to.clone());
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut tick = 0;
    let mut next_tick = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(heard) = heard.recv_timeout(Duration::from_millis(200)) {
            match heard {
                Heard::SessionOutput(_) => {}
                Heard::Shared(link) => {
                    println!("LINK {link}");
                    share.set_link_role(Some(ShareRole::Editor));
                }
                other => println!("  heard {other:?}"),
            }
        }
        if Instant::now() >= next_tick {
            tick += 1;
            session.send_input(format!("echo tick {tick}\r").into_bytes());
            next_tick = Instant::now() + Duration::from_secs(8);
        }
    }
    share.stop();
    std::thread::sleep(Duration::from_secs(3));
    session.detach();
    host.kill_session(name).ok();
}

fn watch_only(args: &[String]) {
    let seconds: u64 = args[1].parse().unwrap();
    let (sender, heard) = mpsc::channel();
    let to = Arc::new(To(Mutex::new(sender)));
    let (account_b, link_b) = account(&var("B_TOKEN"), &var("B_USER"), "Viewer B");
    let id = shared_session_id(args[0].clone()).expect("a share link");
    let view = watch_shared_session(account_b, link_b, id, to);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut output = String::new();
    let mut typed = false;
    while Instant::now() < deadline {
        let Ok(heard) = heard.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        match heard {
            Heard::ViewOutput(text) => output.push_str(&text),
            Heard::Joined(name, role, cols) => {
                println!("  joined {name}'s session as {role:?}, {cols} columns");
                if role == ShareRole::Reader {
                    view.request_edit();
                }
            }
            Heard::Role(ShareRole::Editor) | Heard::Running(true) if !typed => {
                typed = true;
                view.send_input(
                    format!("echo typed-from-linux-{}\r", std::process::id()).into_bytes(),
                );
            }
            other => println!("  heard {other:?}"),
        }
    }
    view.leave();
    println!("--- view output ---\n{output}");
}

fn full_check(args: &[String]) {
    let host = FerryHost::new(HostConfig {
        host: args[0].clone(),
        port: args[1].parse().unwrap(),
        user: args[2].clone(),
        private_key: std::fs::read_to_string(&args[3]).unwrap(),
        expected_host_keys: Vec::new(),
    })
    .unwrap();
    let pid = std::process::id();
    let session_name = format!("share-e2e-{pid}");
    let (sender, heard) = mpsc::channel();
    let to = Arc::new(To(Mutex::new(sender)));
    let mut ears = Ears {
        heard,
        session_output: String::new(),
        view_output: String::new(),
        running: None,
    };

    let session = host.attach(
        AttachConfig {
            session: session_name.clone(),
            cols: 70,
            rows: 20,
            history_bytes: 4096,
            lang: Some("en_US.UTF-8".to_owned()),
            udp: true,
        },
        to.clone(),
    );
    let before = format!("before-share-{pid}");
    session.send_input(format!("echo {before}\r").into_bytes());
    ears.until("output before sharing", 30, |_, ears| {
        ears.session_output.matches(&before).count() >= 2
    });

    let (account_a, link_a) = account(&var("A_TOKEN"), &var("A_USER"), "Sharer A");
    let share = session.share(account_a, link_a, to.clone());
    let mut link = String::new();
    ears.until("the share is set up", 40, |heard, _| {
        if let Heard::Shared(shared) = heard {
            link = shared.clone();
            true
        } else {
            false
        }
    });
    println!("link: {link}");
    share.set_link_role(Some(ShareRole::Editor));
    ears.until("the link lets editors in", 20, |heard, _| {
        matches!(heard, Heard::LinkRole(Some(ShareRole::Editor)))
    });

    let (account_b, link_b) = account(&var("B_TOKEN"), &var("B_USER"), "Viewer B");
    let session_id = shared_session_id(link.clone()).expect("session id in the link");
    let view = watch_shared_session(account_b, link_b, session_id, to.clone());
    ears.until("B joins as an editor", 60, |heard, _| {
        matches!(heard, Heard::Joined(name, ShareRole::Editor, 70) if name == "Sharer A")
    });
    ears.until("B sees the output from before sharing", 30, |_, ears| {
        ears.view_output.contains(&before)
    });
    ears.until("B is told a command runs", 10, |_, ears| {
        ears.running == Some(true)
    });

    let during = format!("during-share-{pid}");
    session.send_input(format!("echo {during}\r").into_bytes());
    ears.until("B sees new output", 30, |_, ears| {
        ears.view_output.matches(&during).count() >= 2
    });

    let typed = format!("typed-by-viewer-{pid}");
    view.send_input(format!("echo {typed}\r").into_bytes());
    ears.until("what B typed runs in the session", 30, |_, ears| {
        ears.session_output.matches(&typed).count() >= 2
            && ears.view_output.matches(&typed).count() >= 2
    });

    share.set_link_role(Some(ShareRole::Reader));
    ears.until("the link is for viewing only, B too", 20, |heard, _| {
        matches!(heard, Heard::Role(ShareRole::Reader))
    });
    view.request_edit();
    let mut request = None;
    ears.until("A hears B ask for edit access", 30, |heard, _| {
        if let Heard::RoleRequest(asked) = heard {
            request = Some(asked.clone());
            true
        } else {
            false
        }
    });
    let request = request.unwrap();
    println!("  request from {:?}", request.name);
    share.answer_role_request(request.request_id, true);
    ears.until("B gets edit access", 30, |heard, _| {
        matches!(heard, Heard::Role(ShareRole::Editor))
    });

    share.stop();
    ears.until(
        "B sees the share end",
        60,
        |heard, _| matches!(heard, Heard::ViewEnded(reason) if reason.contains("stopped sharing")),
    );
    ears.until("A's share is over", 30, |heard, _| {
        matches!(heard, Heard::ShareEnded(_))
    });

    session.detach();
    host.kill_session(session_name).ok();
    println!("all checks passed");
}
