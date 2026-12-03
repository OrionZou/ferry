//! Remote hosts for Ferry's remote hosts panel: the SSH configuration that names them, the
//! check (through `ferry-remote`) that tells whether they can be reached and which
//! sessions they have, the commands that connect to them, and what a Ferry installation
//! reports about itself so that the account's other installations can find it.

pub mod command;
pub mod device;
pub mod pairing;
pub mod probe;
pub mod quick_commands;
pub mod ssh_config;
