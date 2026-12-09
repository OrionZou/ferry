//! End-to-end check of syncing quick commands through the account, against the real Supabase
//! project: two installations (say a phone and a computer) sync in turns.
//!
//!   RELAY_URL=... RELAY_KEY=... TOKEN=... USER_ID=... cargo run --example quick_commands_e2e
//!
//! Use a throwaway account: the check removes all of the account's quick commands at the end.

use std::sync::Arc;

use ferry_core::share::{AccountLink, HttpAnswer, HttpCall, ShareAccount};
use ferry_core::{sync_quick_commands, FerryError, QuickCommandRow};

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

fn row(name: &str, host: &str, command: &str) -> QuickCommandRow {
    QuickCommandRow {
        name: name.to_owned(),
        host: host.to_owned(),
        command: command.to_owned(),
    }
}

fn show(rows: &[QuickCommandRow]) -> Vec<String> {
    rows.iter()
        .map(|row| format!("{}@{}={}", row.name, row.host, row.command))
        .collect()
}

/// One installation: its rows, and the account's at its last sync.
#[derive(Default)]
struct Installation {
    rows: Vec<QuickCommandRow>,
    base: Vec<QuickCommandRow>,
}

impl Installation {
    fn sync(&mut self, account: &ShareAccount, link: &Arc<dyn AccountLink>) {
        let synced = sync_quick_commands(
            account.clone(),
            link.clone(),
            self.base.clone(),
            self.rows.clone(),
        )
        .expect("sync");
        self.rows = synced.rows;
        self.base = synced.account;
    }
}

fn main() {
    let account = ShareAccount {
        project_url: var("RELAY_URL"),
        api_key: var("RELAY_KEY"),
        user_id: var("USER_ID"),
        display_name: "quick commands check".to_owned(),
        email: None,
    };
    let link: Arc<dyn AccountLink> = Arc::new(Link { token: var("TOKEN") });
    let mut phone = Installation::default();
    let mut computer = Installation::default();

    phone.rows = vec![row("dep", "*", "./deploy.sh")];
    phone.sync(&account, &link);
    computer.rows = vec![row("st", "Orion-Mac.local", "git status"), row("", "*", "half")];
    computer.sync(&account, &link);
    assert_eq!(
        show(&computer.rows),
        ["st@Orion-Mac.local=git status", "@*=half", "dep@*=./deploy.sh"]
    );
    phone.sync(&account, &link);
    assert_eq!(show(&phone.rows), ["dep@*=./deploy.sh", "st@Orion-Mac.local=git status"]);
    println!("first syncs: ok");

    // The phone edits dep and spells the host differently; the computer removes st.
    phone.rows = vec![row("dep", "*", "./deploy.sh --prod"), row("st", "orion-mac", "git status")];
    computer.rows.retain(|row| row.name != "st");
    computer.sync(&account, &link);
    phone.sync(&account, &link);
    computer.sync(&account, &link);
    assert_eq!(show(&phone.rows), ["dep@*=./deploy.sh --prod"]);
    assert_eq!(show(&computer.rows), ["@*=half", "dep@*=./deploy.sh --prod"]);
    println!("edits and removals: ok");

    // Both edit the same row: the account's (the first to sync) wins.
    phone.rows[0].command = "phone".to_owned();
    computer.rows[1].command = "computer".to_owned();
    computer.sync(&account, &link);
    phone.sync(&account, &link);
    assert_eq!(show(&phone.rows), ["dep@*=computer"]);
    println!("clash: ok");

    // Clean up.
    phone.rows.clear();
    phone.sync(&account, &link);
    computer.sync(&account, &link);
    assert_eq!(show(&computer.rows), ["@*=half"]);
    let fresh = sync_quick_commands(account, link, vec![], vec![]).expect("sync");
    assert!(fresh.account.is_empty());
    println!("removed everything: ok");
}
