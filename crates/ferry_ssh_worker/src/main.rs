//! Command line of `ferry-ssh-worker`. Run `ferry-ssh-worker --help` for usage.

#![allow(clippy::disallowed_types)]

#[cfg(unix)]
fn main() {
    std::process::exit(match cli::run(std::env::args().skip(1).collect()) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("ferry-ssh-worker: {error:#}");
            255
        }
    });
}

#[cfg(not(unix))]
fn main() {
    eprintln!("ferry-ssh-worker only runs on Unix systems");
    std::process::exit(1);
}

#[cfg(unix)]
mod cli {
    use anyhow::{bail, Context as _, Result};
    use ferry_ssh_worker::client::{self, AttachOptions};
    use ferry_ssh_worker::protocol::{
        write_frame, ClientMessage, Hello, Request, ServerMessage, PROTOCOL_VERSION,
    };
    use ferry_ssh_worker::remote::{self, SshTarget};
    use ferry_ssh_worker::{daemon, proxy};

    const USAGE: &str = "\
Usage:
  ferry-ssh-worker [options] DESTINATION SESSION   attach to SESSION, creating it if needed
  ferry-ssh-worker --list [--json] [options] DESTINATION
  ferry-ssh-worker install [options] DESTINATION

DESTINATION is anything ssh accepts, such as a host alias or user@host.
While attached, press Ctrl-^ then . to detach; the session keeps running.

Options:
  -F FILE, -p PORT, -l USER, -i FILE, -J JUMP, -o OPTION   passed to ssh
  --ssh PROGRAM      ssh program to run (default: ssh)
  --history BYTES    earlier output to show when attaching (default: 262144)
  --batch            never ask for passwords or host keys
  --json             print --list results as JSON
";

    const DEFAULT_HISTORY: u64 = 256 << 10;

    pub fn run(args: Vec<String>) -> Result<i32> {
        match args.first().map(String::as_str) {
            Some("daemon") => daemon::run().map(|_| 0),
            Some("proxy") => proxy::run().map(|_| 0),
            Some("list") if args.len() == 1 => list_local(),
            Some("protocol-version") => {
                println!("{PROTOCOL_VERSION} {}", env!("CARGO_PKG_VERSION"));
                Ok(0)
            }
            Some("--version" | "-V") => {
                println!("ferry-ssh-worker {}", env!("CARGO_PKG_VERSION"));
                Ok(0)
            }
            Some("--help" | "-h") | None => {
                print!("{USAGE}");
                Ok(if args.is_empty() { 2 } else { 0 })
            }
            Some("install") => {
                let parsed = parse(&args[1..])?;
                let target = parsed.target()?;
                let info = remote::probe(&target, parsed.batch)?;
                let worker = remote::ensure_worker(&target, &info)?;
                println!("{worker}");
                Ok(0)
            }
            Some(_) => {
                let parsed = parse(&args)?;
                if parsed.list {
                    let target = parsed.target()?;
                    let info = remote::probe(&target, parsed.batch)?;
                    print_list(&info, parsed.json)?;
                    return Ok(0);
                }
                let session = parsed
                    .positional
                    .get(1)
                    .cloned()
                    .context("missing SESSION")?;
                validate_session_name(&session)?;
                client::attach(AttachOptions {
                    target: parsed.target()?,
                    session,
                    history_bytes: parsed.history.unwrap_or(DEFAULT_HISTORY),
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
        let mut parsed = Parsed::default();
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
                "ferry-ssh-worker is not installed on this host{}.",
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
                if session.busy { "busy" } else { "idle" },
                if session.attached_clients > 0 {
                    format!("\t{} attached", session.attached_clients)
                } else {
                    String::new()
                }
            );
        }
        Ok(())
    }

    /// `ferry-ssh-worker list` on the remote host: the daemon's sessions as JSON, or `[]`
    /// when no daemon is running.
    fn list_local() -> Result<i32> {
        let Some(mut stream) = proxy::connect_existing()? else {
            println!("[]");
            return Ok(0);
        };
        let hello = ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::List,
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
}
