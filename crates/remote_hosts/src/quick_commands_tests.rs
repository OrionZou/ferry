use std::collections::HashMap;

use super::*;

fn row(name: &str, host: &str, command: &str) -> QuickCommand {
    QuickCommand {
        name: name.into(),
        host: host.into(),
        command: command.into(),
    }
}

fn commands() -> QuickCommands {
    QuickCommands {
        rows: vec![
            row("dep", "Host", "make deploy"),
            row("dep", "dgx-spark", "cd ~/repos/app && ./deploy.sh gpu"),
            row("dep", "*", "echo no deploy here"),
            row("gs", "*", "git status -sb"),
            row("only-mac", "mac", "brew update"),
            row("empty", "*", "  "),
        ],
    }
}

fn host<'a>(hostname: &'a str, names: &'a HashMap<String, String>) -> ShellHost<'a> {
    ShellHost {
        hostname,
        local_hostname: "orion-wp",
        hostnames_by_ssh_name: names,
    }
}

#[test]
fn picks_the_row_for_the_shells_host() {
    let names = HashMap::from([("dgx-spark".to_owned(), "spark-0722".to_owned())]);
    let commands = commands();
    assert_eq!(
        commands.expand("dep", &host("orion-wp", &names)).as_deref(),
        Some("make deploy")
    );
    assert_eq!(
        commands
            .expand("dep --dry-run", &host("spark-0722", &names))
            .as_deref(),
        Some("cd ~/repos/app && ./deploy.sh gpu --dry-run")
    );
    assert_eq!(
        commands
            .expand("dep", &host("elsewhere", &names))
            .as_deref(),
        Some("echo no deploy here")
    );
    assert_eq!(
        commands
            .expand("  gs  ", &host("spark-0722", &names))
            .as_deref(),
        Some("git status -sb")
    );
}

#[test]
fn ssh_names_also_match_host_names_directly() {
    let names = HashMap::new();
    let commands = commands();
    assert_eq!(
        commands
            .expand("only-mac", &host("MAC.local", &names))
            .as_deref(),
        Some("brew update")
    );
    assert_eq!(commands.expand("only-mac", &host("orion-wp", &names)), None);
}

#[test]
fn leaves_other_input_alone() {
    let names = HashMap::new();
    let commands = commands();
    for input in ["", "   ", "deploy", "ls dep", "empty", "depx"] {
        assert_eq!(
            commands.expand(input, &host("orion-wp", &names)),
            None,
            "{input}"
        );
    }
}

#[test]
fn round_trips_through_a_file() {
    let path =
        std::env::temp_dir().join(format!("ferry_quick_commands_{}.toml", std::process::id()));
    let _ = std::fs::remove_file(&path);
    assert_eq!(
        QuickCommands::load(&path).unwrap(),
        QuickCommands::default()
    );
    let commands = commands();
    commands.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# Ferry quick commands"), "{text}");
    assert!(text.contains("[[quick_command]]"), "{text}");
    assert_eq!(QuickCommands::load(&path).unwrap(), commands);
    std::fs::write(&path, "not = [valid").unwrap();
    assert!(QuickCommands::load(&path).is_err());
    std::fs::remove_file(&path).unwrap();
}
