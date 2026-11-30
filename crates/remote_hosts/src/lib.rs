//! Remote hosts for Ferry's remote hosts panel: the SSH configuration that names them, the
//! check that tells whether they can be reached, the mosh + zellij command that connects to
//! them, and what a Ferry installation reports about itself so that the account's other
//! installations can find it.

pub mod command;
pub mod device;
pub mod probe;
pub mod ssh_config;
