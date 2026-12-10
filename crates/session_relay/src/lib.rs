//! Session sharing without a server in the middle.
//!
//! The sharer's app hosts the session ([`host`]) and reaches viewers through the Realtime
//! channels of this build's Supabase project. Who may use those channels is decided by the
//! project's row level security policies.

pub mod backend;
pub mod clipboard;
pub mod host;
pub mod http;
pub mod quick_commands;
pub mod realtime;
pub mod session_files;
pub mod transport;
pub mod wire;
