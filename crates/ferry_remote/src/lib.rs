//! `ferry-remote`: remote shells that keep running when the connection drops, and a
//! client that reconnects to them by itself, for any terminal.
//!
//! The client runs `ssh <host> ferry-remote proxy`. On the remote host the proxy relays
//! to a long-lived daemon that owns each named session's shell on a pseudo-terminal and keeps
//! its recent output. The client passes the session's output through to the local terminal
//! unchanged, so terminals that understand shell integration sequences (Ferry, Warp) can show
//! the session natively. When the connection drops, the client connects again and continues
//! from the last byte it received; input the session did not confirm is sent again.

//! Both sides run on Linux, macOS and Windows. On Windows the sessions' shells run on a
//! pseudo console (ConPTY) and the daemon listens on a loopback port (see [`ipc`]).

// The client runs `ssh` in the user's terminal, where a console window is what it wants.
#![allow(clippy::disallowed_types)]

pub mod client;
pub mod clipboard;
pub mod config;
#[cfg(windows)]
mod conpty;
pub mod daemon;
pub mod datagram;
pub mod firewall;
pub mod history;
pub mod identity;
pub mod inbox;
pub mod integration;
pub mod ipc;
pub mod local;
pub mod outbox;
pub mod output_log;
pub mod predict;
pub mod protocol;
pub mod proxy;
#[cfg_attr(windows, path = "pty_windows.rs")]
pub mod pty;
pub mod remote;
pub mod screen;
pub mod skip;
pub mod terminal;
pub mod trace;
pub mod udp_client;
pub mod udp_server;
pub mod visitors;
