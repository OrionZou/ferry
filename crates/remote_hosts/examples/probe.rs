//! Checks one host the way the remote hosts panel does: `cargo run -p remote_hosts --example
//! probe -- <ssh config> <alias>`.

// A developer tool for Unix hosts, where `Command` does not flash a console window.
#![allow(clippy::disallowed_types)]

use std::path::PathBuf;
use std::process::Command;

use remote_hosts::command::Target;
use remote_hosts::probe::{parse_outcome, probe_args};

fn main() {
    let mut args = std::env::args().skip(1);
    let config = PathBuf::from(args.next().expect("ssh config path"));
    let alias = args.next().expect("host alias");
    let output = Command::new("ssh")
        .args(probe_args(&config, &Target::Alias(alias)))
        .output()
        .expect("ssh runs");
    println!(
        "{:#?}",
        parse_outcome(
            output.status.code(),
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        )
    );
}
