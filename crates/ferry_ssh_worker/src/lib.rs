//! `ferry-ssh-worker`: remote shells that keep running when the connection drops, and a
//! client that reconnects to them by itself, for any terminal.
//!
//! The client runs `ssh <host> ferry-ssh-worker proxy`. On the remote host the proxy relays
//! to a long-lived daemon that owns each named session's shell on a pseudo-terminal and keeps
//! its recent output. The client passes the session's output through to the local terminal
//! unchanged, so terminals that understand shell integration sequences (Ferry, Warp) can show
//! the session natively. When the connection drops, the client connects again and continues
//! from the last byte it received; input the session did not confirm is sent again.

#![cfg(unix)]
// `std::process::Command` only flashes a console window on Windows, which this crate does not
// support.
#![allow(clippy::disallowed_types)]

pub mod client;
pub mod daemon;
pub mod history;
pub mod output_log;
pub mod protocol;
pub mod proxy;
pub mod pty;
pub mod remote;
pub mod terminal;
