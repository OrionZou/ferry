//! An optional trace of the UDP transport's packets, for looking into how it behaves on a
//! given network. The client writes it to the file named by `FERRY_SSH_WORKER_TRACE`; the
//! daemon writes it to `trace.log` in its run directory when `FERRY_SSH_WORKER_TRACE` is set
//! for it or a file named `trace` exists there.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static TRACE: OnceLock<Option<Mutex<File>>> = OnceLock::new();

/// Starts tracing to `path` when `enabled`. Only the first call counts.
pub fn init(path: &Path, enabled: bool) {
    TRACE.get_or_init(|| {
        enabled
            .then(|| OpenOptions::new().create(true).append(true).open(path).ok())
            .flatten()
            .map(Mutex::new)
    });
}

/// Starts the client's trace when `FERRY_SSH_WORKER_TRACE` names a file.
pub fn init_from_env() {
    match std::env::var_os("FERRY_SSH_WORKER_TRACE") {
        Some(path) if !path.is_empty() => init(Path::new(&path), true),
        _ => init(Path::new(""), false),
    }
}

pub fn enabled() -> bool {
    TRACE.get().is_some_and(Option::is_some)
}

/// Writes a line, stamped with the wall clock in milliseconds, so that the client's and the
/// daemon's traces line up.
pub fn write(line: std::fmt::Arguments) {
    if let Some(Some(file)) = TRACE.get() {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_millis() % 100_000_000)
            .unwrap_or_default();
        let mut file = file.lock().expect("trace lock");
        let _ = writeln!(file, "{millis} {line}");
    }
}

/// Traces a line when tracing is on, without formatting it otherwise.
#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {
        if $crate::trace::enabled() {
            $crate::trace::write(format_args!($($arg)*));
        }
    };
}
