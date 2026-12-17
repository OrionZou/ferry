//! Command line of `ferry-remote`. Run `ferry-remote --help` for usage.

#![allow(clippy::disallowed_types)]

fn main() {
    std::process::exit(match cli::run(std::env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("ferry-remote: {error:#}");
            255
        }
    });
}

mod cli {
    use std::io::Write as _;

    use anyhow::{bail, Context as _, Result};
    use ferry_remote::client::{self, AttachOptions};
    use ferry_remote::protocol::{
        write_frame, ClientMessage, Hello, Request, ServerMessage, SessionInfo, PROTOCOL_VERSION,
    };
    use ferry_remote::remote::{self, SshTarget};
    use ferry_remote::terminal::text;
    use ferry_remote::{
        clipboard, config, daemon, firewall, history, identity, outbox, proxy, visitors,
    };

    const USAGE: &str = "\
Usage:
  ferry-remote [options] DESTINATION SESSION   attach to SESSION, creating it if needed
  ferry-remote --list [--json] [--install] [options] DESTINATION
  ferry-remote install [options] DESTINATION
  ferry-remote open-udp [options] DESTINATION   let UDP 60001-61000 through the host's
                                                   firewall (asks for sudo there)
  ferry-remote --kill SESSION [options] DESTINATION   end a running session

On the remote host:
  ferry-remote list [--json]                   sessions on this host
  ferry-remote status                          this host's version, settings, daemon and
                                                   sessions, as JSON
  ferry-remote config set KEY=VALUE...         change this host's settings (see
                                                   ~/.ferry-remote/config.toml)
  ferry-remote restart-daemon                  stop the daemon when it runs no sessions, so
                                                   that it starts again with the current
                                                   settings (~/.ferry-remote/config.toml)
  ferry-remote kill SESSION                    end a running session
  ferry-remote clipboard [--latest | --dir]    files pasted into this host's sessions
  ferry-remote send [--to DEVICE]... [--note TEXT] [--wait SECONDS] PATH...
                                               send files to the inbox of the user's Ferry
                                                   (see `ferry-remote send --help`)
  ferry-remote devices [--json]                the Ferry devices that can receive files
  ferry-remote outbox [--json]                 files sent from here, waiting for a device
  ferry-remote history [--session NAME] [--max-bytes N] [--before-attach]
                                                   a session's output so far (or only from
                                                   before it was last attached)

DESTINATION is anything ssh accepts, such as a host alias or user@host. A RemoteCommand
set for it in the SSH configuration (such as `cd ~/repos`) is run by each new session's
shell when it starts.
While attached, press Ctrl-^ then . to detach; the session keeps running.

Options:
  -F FILE, -p PORT, -l USER, -i FILE, -J JUMP, -o OPTION   passed to ssh
  --ssh PROGRAM      ssh program to run (default: ssh)
  --history BYTES    earlier output to show when attaching (default: 262144)
  --cwd DIRECTORY    where a new session's shell starts (default: the home directory)
  --batch            never ask for passwords or host keys
  --no-udp           stay on the SSH connection instead of moving to UDP
  --json             print --list results as JSON
  --install          with --list, install the worker on the host if it has none
";

    const DEFAULT_HISTORY: u64 = 256 << 10;

    pub fn run(args: Vec<String>) -> Result<i32> {
        match args.first().map(String::as_str) {
            Some("daemon") => daemon::run().map(|_| 0),
            Some("proxy") => proxy::run().map(|_| 0),
            Some("list") => list_local(args.iter().any(|arg| arg == "--json")),
            Some("status") => status_local(),
            Some("config") if args.get(1).map(String::as_str) == Some("set") => {
                set_config(&args[2..])
            }
            Some("restart-daemon") => {
                let restarted = proxy::restart_daemon()?;
                println!(
                    "{}",
                    if restarted {
                        "stopped the daemon; the next connection starts it with the current settings"
                    } else {
                        "no daemon is running"
                    }
                );
                Ok(0)
            }
            Some("kill") => {
                let name = args.get(1).context("missing SESSION")?;
                kill_local(name)
            }
            Some("history") => {
                let mut session = None;
                let mut max_bytes = DEFAULT_HISTORY;
                let mut before_attach = false;
                let mut rest = args[1..].iter();
                while let Some(arg) = rest.next() {
                    match arg.as_str() {
                        "--session" => session = rest.next().cloned(),
                        "--before-attach" => before_attach = true,
                        "--max-bytes" => {
                            max_bytes = rest
                                .next()
                                .context("--max-bytes needs a value")?
                                .parse()
                                .context("--max-bytes needs a number")?
                        }
                        other => bail!("unknown argument {other}"),
                    }
                }
                history_local(session, max_bytes, before_attach)
            }
            Some("clipboard") => clipboard::run_list(&args[1..]),
            Some("clipboard-sync") => clipboard::run_sync_server(),
            Some("send") => outbox::run_send(&args[1..]),
            Some("devices") => outbox::run_devices(&args[1..]),
            Some("outbox") => outbox::run_list(&args[1..]),
            Some("outbox-fetch") => outbox::run_fetch_server(),
            Some("protocol-version") => {
                println!("{PROTOCOL_VERSION} {}", env!("CARGO_PKG_VERSION"));
                Ok(0)
            }
            Some("--version" | "-V") => {
                println!("ferry-remote {}", env!("CARGO_PKG_VERSION"));
                Ok(0)
            }
            Some("--help" | "-h") | None => {
                print!("{USAGE}");
                Ok(if args.is_empty() { 2 } else { 0 })
            }
            Some("open-udp") => {
                let parsed = parse(&args[1..])?;
                let target = parsed.target()?;
                let outcome = firewall::open_udp(&target)?;
                firewall::note_asked(&target);
                println!("{}", outcome.describe());
                Ok(0)
            }
            Some("install") => {
                let parsed = parse(&args[1..])?;
                let target = parsed.target()?;
                let info = remote::probe(&target, parsed.batch)?;
                let worker = remote::ensure_worker(&target, &info, parsed.batch)?;
                println!("{worker}");
                Ok(0)
            }
            Some(_) => {
                let parsed = parse(&args)?;
                if parsed.list {
                    let target = parsed.target()?;
                    let mut info = remote::probe(&target, parsed.batch)?;
                    let needs_install = info.worker.is_none() || info.worker_outdated;
                    if parsed.install && needs_install && info.can_install {
                        let worker = remote::ensure_worker(&target, &info, parsed.batch)?;
                        info.worker = Some(worker);
                        info.installed_now = true;
                    }
                    print_list(&info, parsed.json)?;
                    return Ok(0);
                }
                if let Some(name) = &parsed.kill {
                    let target = parsed.target()?;
                    let info = remote::probe(&target, parsed.batch)?;
                    let worker = info.worker.clone().context(
                        "ferry-remote is not installed on this host, so it has no sessions",
                    )?;
                    let mut options = vec!["-T"];
                    if parsed.batch {
                        options.extend(["-o", "BatchMode=yes"]);
                    }
                    let output = remote::run_to_completion(
                        &mut target
                            .command(&options, &info.worker_command(&worker, &["kill", name])),
                    )
                    .context("could not run ssh")?;
                    std::io::stdout().write_all(&output.stdout)?;
                    std::io::stderr().write_all(&output.stderr)?;
                    return Ok(output.status.code().unwrap_or(255));
                }
                let session = parsed
                    .positional
                    .get(1)
                    .cloned()
                    .context("missing SESSION")?;
                validate_session_name(&session)?;
                let target = parsed.target()?;
                let settings = remote::ssh_settings(&target);
                client::attach(AttachOptions {
                    target,
                    session,
                    history_bytes: parsed.history.unwrap_or(DEFAULT_HISTORY),
                    cwd: parsed.cwd.clone(),
                    start_command: settings.remote_command,
                    hostname: settings.hostname,
                    udp: parsed.udp,
                })
            }
        }
    }

    #[derive(Default)]
    struct Parsed {
        ssh: Option<String>,
        ssh_options: Vec<String>,
        positional: Vec<String>,
        history: Option<u64>,
        list: bool,
        json: bool,
        batch: bool,
        install: bool,
        kill: Option<String>,
        cwd: Option<String>,
        udp: bool,
    }

    impl Parsed {
        fn target(&self) -> Result<SshTarget> {
            Ok(SshTarget {
                program: self.ssh.clone().unwrap_or_else(|| "ssh".to_owned()),
                options: self.ssh_options.clone(),
                destination: self
                    .positional
                    .first()
                    .cloned()
                    .context("missing DESTINATION")?,
            })
        }
    }

    fn parse(args: &[String]) -> Result<Parsed> {
        let mut parsed = Parsed {
            udp: std::env::var_os("FERRY_REMOTE_NO_UDP").is_none(),
            ..Parsed::default()
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-F" | "-p" | "-l" | "-i" | "-J" | "-o" => {
                    let value = args
                        .next()
                        .with_context(|| format!("{arg} needs a value"))?;
                    parsed.ssh_options.push(arg.clone());
                    parsed.ssh_options.push(value.clone());
                }
                "--ssh" => parsed.ssh = Some(args.next().context("--ssh needs a value")?.clone()),
                "--history" => {
                    parsed.history = Some(
                        args.next()
                            .context("--history needs a value")?
                            .parse()
                            .context("--history needs a number of bytes")?,
                    )
                }
                "--list" => parsed.list = true,
                "--json" => parsed.json = true,
                "--batch" => parsed.batch = true,
                "--install" => parsed.install = true,
                "--no-udp" => parsed.udp = false,
                "--cwd" => {
                    parsed.cwd = Some(args.next().context("--cwd needs a DIRECTORY")?.clone())
                }
                "--kill" => {
                    parsed.kill = Some(args.next().context("--kill needs a SESSION")?.clone())
                }
                flag if flag.starts_with('-') && flag.len() > 1 => {
                    bail!("unknown option {flag}\n\n{USAGE}")
                }
                _ => parsed.positional.push(arg.clone()),
            }
        }
        Ok(parsed)
    }

    fn validate_session_name(name: &str) -> Result<()> {
        let valid = !name.is_empty()
            && name.chars().count() <= 64
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !valid {
            bail!("session names use letters, digits, \".\", \"_\" and \"-\" (at most 64)");
        }
        Ok(())
    }

    fn print_list(info: &remote::RemoteInfo, json: bool) -> Result<()> {
        if json {
            println!("{}", serde_json::to_string(info)?);
            return Ok(());
        }
        if info.worker.is_none() {
            println!(
                "ferry-remote is not installed on this host{}.",
                if info.can_install {
                    "; it will be installed on first attach"
                } else {
                    " and cannot be copied there from this machine"
                }
            );
            return Ok(());
        }
        if info.sessions.is_empty() {
            println!("No sessions.");
        }
        for session in &info.sessions {
            println!(
                "{}\t{}{}",
                session.name,
                if session.exited {
                    "exited"
                } else if session.busy {
                    "busy"
                } else {
                    "idle"
                },
                if session.attached_clients > 0 {
                    format!("\t{} attached", session.attached_clients)
                } else {
                    String::new()
                }
            );
        }
        Ok(())
    }

    /// `ferry-remote list [--json]` on the remote host: the daemon's sessions, as a table
    /// in a terminal and as JSON otherwise (or with `--json`).
    fn list_local(json: bool) -> Result<i32> {
        let sessions = match proxy::connect_existing()? {
            None => Vec::new(),
            Some(mut stream) => {
                let hello = ClientMessage::Hello(Hello {
                    version: PROTOCOL_VERSION,
                    request: Request::List,
                });
                write_frame(&mut stream, &hello.encode())?;
                match ServerMessage::read_from(&mut stream)? {
                    ServerMessage::Sessions(sessions) => sessions,
                    ServerMessage::Error(message) => bail!("{message}"),
                    other => bail!("unexpected answer {other:?}"),
                }
            }
        };
        let to_terminal = std::io::IsTerminal::is_terminal(&std::io::stdout());
        if json || !to_terminal {
            println!("{}", serde_json::to_string(&sessions)?);
            return Ok(0);
        }
        print!("{}", sessions_table(&sessions, now_unix()));
        Ok(0)
    }

    /// `ferry-remote status`: what Ferry's settings show of this host as a remote host.
    fn status_local() -> Result<i32> {
        let (config, config_warnings) = config::load();
        let daemon = proxy::running_daemon_info();
        let sessions = match proxy::connect_existing()? {
            None => Vec::new(),
            Some(mut stream) => {
                let hello = ClientMessage::Hello(Hello {
                    version: PROTOCOL_VERSION,
                    request: Request::List,
                });
                write_frame(&mut stream, &hello.encode())?;
                match ServerMessage::read_from(&mut stream)? {
                    ServerMessage::Sessions(sessions) => sessions,
                    _ => Vec::new(),
                }
            }
        };
        let status = serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "machine_hash": identity::local_machine_hash(),
            "hostname": identity::local_hostname(),
            "username": identity::local_username(),
            "visitors": visitors::load(),
            "config_path": config::path().ok(),
            "config": config,
            "config_warnings": config_warnings,
            "daemon": daemon,
            "sessions": sessions,
        });
        println!("{status}");
        Ok(0)
    }

    /// `ferry-remote config set KEY=VALUE...`: changes settings in `~/.ferry-remote/config.toml`,
    /// keeping the others, and refuses values the daemon would not accept.
    fn set_config(pairs: &[String]) -> Result<i32> {
        anyhow::ensure!(
            !pairs.is_empty(),
            "usage: ferry-remote config set KEY=VALUE..."
        );
        let (current, _) = config::load();
        let mut text = current.to_toml();
        for pair in pairs {
            let (key, value) = pair
                .split_once('=')
                .with_context(|| format!("expected KEY=VALUE, got {pair:?}"))?;
            text.push_str(&format!("{} = {}\n", key.trim(), value.trim()));
        }
        let (updated, warnings) = config::parse(&text);
        anyhow::ensure!(warnings.is_empty(), "{}", warnings.join("; "));
        let path = config::path()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, updated.to_toml())
            .with_context(|| format!("could not write {}", path.display()))?;
        println!("{}", serde_json::to_string(&updated)?);
        Ok(0)
    }

    fn now_unix() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_secs())
            .unwrap_or_default()
    }

    /// How long ago `then` was, briefly: `5s`, `3m`, `2h`, `4d`.
    fn ago(then: u64, now: u64) -> String {
        let seconds = now.saturating_sub(then);
        match seconds {
            0..60 => format!("{seconds}s"),
            60..3600 => format!("{}m", seconds / 60),
            3600..86400 => format!("{}h", seconds / 3600),
            _ => format!("{}d", seconds / 86400),
        }
    }

    pub(crate) fn sessions_table(sessions: &[SessionInfo], now: u64) -> String {
        if sessions.is_empty() {
            return format!("{}\n", text("No sessions.", "没有会话。"));
        }
        let header = [
            text("SESSION", "会话"),
            text("STATE", "状态"),
            text("ATTACHED", "已接入"),
            text("CREATED", "创建于"),
            text("LAST OUTPUT", "最近输出"),
            text("SHELL", "shell"),
        ];
        let rows: Vec<[String; 6]> = sessions
            .iter()
            .map(|session| {
                [
                    session.name.clone(),
                    if session.exited {
                        match session.exit_code {
                            Some(code) => format!("{} ({code})", text("exited", "已退出")),
                            None => text("exited", "已退出").to_owned(),
                        }
                    } else if session.busy {
                        text("running", "运行程序中").to_owned()
                    } else {
                        text("idle", "空闲").to_owned()
                    },
                    session.attached_clients.to_string(),
                    format!("{} {}", ago(session.created_unix, now), text("ago", "前")),
                    format!(
                        "{} {}",
                        ago(session.last_output_unix, now),
                        text("ago", "前")
                    ),
                    session.shell.clone(),
                ]
            })
            .collect();
        let width = |column: usize| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .chain([header[column].chars().count()])
                .max()
                .unwrap_or(0)
        };
        let widths: Vec<usize> = (0..6).map(width).collect();
        let line = |cells: Vec<&str>| {
            let mut line = cells
                .iter()
                .zip(&widths)
                .map(|(cell, width)| {
                    let pad = width.saturating_sub(cell.chars().count());
                    format!("{cell}{}", " ".repeat(pad))
                })
                .collect::<Vec<_>>()
                .join("  ");
            line.truncate(line.trim_end().len());
            line + "\n"
        };
        let mut table = line(header.to_vec());
        for row in &rows {
            table += &line(row.iter().map(String::as_str).collect());
        }
        table
    }

    /// `ferry-remote kill SESSION` on the remote host: ends the session and prints the
    /// session list as JSON.
    fn kill_local(name: &str) -> Result<i32> {
        let mut stream =
            proxy::connect_existing()?.context(format!("there is no session named {name:?}"))?;
        let hello = ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::Kill {
                session: name.to_owned(),
            },
        });
        write_frame(&mut stream, &hello.encode())?;
        match ServerMessage::read_from(&mut stream)? {
            ServerMessage::Sessions(sessions) => {
                println!("{}", serde_json::to_string(&sessions)?);
                Ok(0)
            }
            ServerMessage::Error(message) => bail!("{message}"),
            other => bail!("unexpected answer {other:?}"),
        }
    }

    /// `ferry-remote history` inside a session: prints the session's earlier output,
    /// marked so that a later history leaves it out.
    fn history_local(session: Option<String>, max_bytes: u64, before_attach: bool) -> Result<i32> {
        let session = session
            .or_else(|| std::env::var("FERRY_REMOTE_SESSION").ok())
            .context(text(
                "not inside a ferry-remote session; name one with --session",
                "当前不在 ferry-remote 会话里；请用 --session 指定会话",
            ))?;
        let mut stream =
            proxy::connect_existing()?.context("no ferry-remote daemon is running here")?;
        let hello = ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::History {
                session,
                max_bytes,
                before_attach,
            },
        });
        write_frame(&mut stream, &hello.encode())?;
        let data = match ServerMessage::read_from(&mut stream)? {
            ServerMessage::History(data) => data,
            ServerMessage::Error(message) => bail!("{message}"),
            other => bail!("unexpected answer {other:?}"),
        };
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(history::BEGIN_MARKER)?;
        stdout.write_all(&data)?;
        if !data.is_empty() && !data.ends_with(b"\n") {
            stdout.write_all(b"\r\n")?;
        }
        stdout.write_all(history::END_MARKER)?;
        stdout.flush()?;
        Ok(0)
    }

    #[cfg(test)]
    #[path = "main_tests.rs"]
    mod tests;
}
