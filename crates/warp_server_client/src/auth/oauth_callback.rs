//! Receives the browser's redirect at the end of signing in with Google or GitHub.
//!
//! The app listens on a random port of the loopback interface and asks Supabase to send the
//! browser to `http://127.0.0.1:<port>/auth/callback` (RFC 8252's loopback redirect for
//! native apps). This works the same on every platform and in development builds, which may
//! not have the app's URL scheme registered. The code that arrives is useless without the
//! PKCE verifier, which never leaves the app.

use instant::{Duration, Instant};
use std::io::{self, Read as _, Write as _};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};

use thiserror::Error;

/// The path that Supabase redirects the browser to.
const CALLBACK_PATH: &str = "/auth/callback";

/// How often the listener checks whether it has been cancelled while no browser connects.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// How long a connected browser has to send its request.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// The largest request head that is read. The redirect carries a code and maybe an error
/// description, which fit easily.
const MAX_REQUEST_HEAD: usize = 16 * 1024;

/// What the browser brought back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OAuthCallback {
    /// The user signed in; the code is exchanged for a session.
    Code(String),
    /// Signing in did not work, e.g. because the user declined or the provider is not set up.
    Error { code: String, description: String },
}

#[derive(Debug, Error)]
pub enum OAuthWaitError {
    #[error("signing in in the browser was cancelled")]
    Cancelled,
    #[error("the browser did not come back in time")]
    TimedOut,
    #[error("the sign-in listener failed: {0}")]
    Io(#[from] io::Error),
}

/// A listener for one browser redirect.
pub struct OAuthCallbackListener {
    listener: TcpListener,
    port: u16,
}

impl OAuthCallbackListener {
    /// Starts listening on a free port of the loopback interface.
    pub fn bind() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        Ok(Self { listener, port })
    }

    /// The URL that the browser is to be sent back to.
    pub fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}{CALLBACK_PATH}", self.port)
    }

    /// Blocks until the browser arrives at the callback, `cancel` is set or `timeout` has
    /// passed. Other requests, such as for a favicon, are answered with "not found".
    pub fn wait(
        self,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<OAuthCallback, OAuthWaitError> {
        let deadline = Instant::now() + timeout;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(OAuthWaitError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(OAuthWaitError::TimedOut);
            }
            match self.listener.accept() {
                Ok((stream, _)) => match handle_connection(stream) {
                    Ok(Some(callback)) => return Ok(callback),
                    Ok(None) => {}
                    Err(error) => {
                        log::debug!("Ignoring a bad sign-in callback connection: {error}")
                    }
                },
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

/// Reads one request and answers it. Returns what the browser brought back if the request
/// was for the callback.
fn handle_connection(mut stream: TcpStream) -> io::Result<Option<OAuthCallback>> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(READ_TIMEOUT))?;
    stream.set_write_timeout(Some(READ_TIMEOUT))?;

    let mut head = Vec::new();
    let mut buffer = [0; 2048];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") && head.len() < MAX_REQUEST_HEAD {
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        head.extend_from_slice(&buffer[..read]);
    }
    let head = String::from_utf8_lossy(&head);
    let request_line = head.lines().next().unwrap_or_default();

    let callback = parse_request_line(request_line);
    let (status, body) = match &callback {
        None => ("404 Not Found", String::from("Not found")),
        Some(OAuthCallback::Code(_)) => ("200 OK", page(SUCCESS_TITLE, SUCCESS_TEXT)),
        Some(OAuthCallback::Error { description, .. }) => {
            ("200 OK", page(FAILURE_TITLE, &html_escape(description)))
        }
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes())?;
    stream.flush()?;
    Ok(callback)
}

/// Parses a request line such as `GET /auth/callback?code=… HTTP/1.1`. Returns `None` for
/// anything other than a request for the callback that carries a code or an error.
pub(crate) fn parse_request_line(line: &str) -> Option<OAuthCallback> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "GET" {
        return None;
    }
    let target = parts.next()?;
    let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if url.path() != CALLBACK_PATH {
        return None;
    }

    let mut code = None;
    let mut error = None;
    let mut error_code = None;
    let mut error_description = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "code" => code = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            "error_code" => error_code = Some(value.into_owned()),
            "error_description" => error_description = Some(value.into_owned()),
            _ => {}
        }
    }

    if let Some(code) = code.filter(|code| !code.is_empty()) {
        return Some(OAuthCallback::Code(code));
    }
    if error.is_none() && error_code.is_none() && error_description.is_none() {
        return None;
    }
    let code = error_code
        .or(error)
        .unwrap_or_else(|| "oauth_error".to_owned());
    let description = error_description.unwrap_or_else(|| code.clone());
    Some(OAuthCallback::Error { code, description })
}

const SUCCESS_TITLE: &str = "Ferry";
const SUCCESS_TEXT: &str = "Return to Ferry to finish signing in. You can close this tab.<br>请回到 Ferry 完成登录，此页面可以关闭。";
const FAILURE_TITLE: &str = "Ferry: signing in failed · 登录失败";

fn page(title: &str, text: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title>\
         <style>body{{font-family:system-ui,sans-serif;display:flex;align-items:center;\
         justify-content:center;height:100vh;margin:0;background:#101828;color:#e4e7ec}}\
         p{{max-width:32em;line-height:1.6;text-align:center}}</style></head>\
         <body><p><strong>{title}</strong><br>{text}</p></body></html>"
    )
}

fn html_escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
#[path = "oauth_callback_tests.rs"]
mod tests;
