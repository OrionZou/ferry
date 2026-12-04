use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use super::*;

#[test]
fn parses_code() {
    assert_eq!(
        parse_request_line("GET /auth/callback?code=abc-123 HTTP/1.1"),
        Some(OAuthCallback::Code("abc-123".to_owned()))
    );
}

#[test]
fn parses_error_with_description() {
    assert_eq!(
        parse_request_line(
            "GET /auth/callback?error=access_denied&error_code=provider_disabled&error_description=Unsupported+provider%3A+github HTTP/1.1"
        ),
        Some(OAuthCallback::Error {
            code: "provider_disabled".to_owned(),
            description: "Unsupported provider: github".to_owned(),
        })
    );
}

#[test]
fn ignores_other_requests() {
    assert_eq!(parse_request_line("GET /favicon.ico HTTP/1.1"), None);
    assert_eq!(parse_request_line("GET /auth/callback HTTP/1.1"), None);
    assert_eq!(
        parse_request_line("POST /auth/callback?code=x HTTP/1.1"),
        None
    );
    assert_eq!(parse_request_line(""), None);
}

#[test]
fn escapes_error_text() {
    assert_eq!(html_escape("<b>&\"'"), "&lt;b&gt;&amp;&quot;&#39;");
}

fn get(port: u16, target: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

#[test]
fn receives_the_redirect_after_other_requests() {
    let listener = OAuthCallbackListener::bind().unwrap();
    let redirect_uri = listener.redirect_uri();
    let port: u16 = redirect_uri
        .trim_start_matches("http://127.0.0.1:")
        .trim_end_matches("/auth/callback")
        .parse()
        .unwrap();

    let browser = std::thread::spawn(move || {
        let not_found = get(port, "/favicon.ico");
        let callback = get(port, "/auth/callback?code=the-code");
        (not_found, callback)
    });
    let cancel = AtomicBool::new(false);
    let callback = listener.wait(Duration::from_secs(10), &cancel).unwrap();
    assert_eq!(callback, OAuthCallback::Code("the-code".to_owned()));

    let (not_found, page) = browser.join().unwrap();
    assert!(not_found.starts_with("HTTP/1.1 404"));
    assert!(page.starts_with("HTTP/1.1 200"));
}

#[test]
fn stops_when_cancelled() {
    let listener = OAuthCallbackListener::bind().unwrap();
    let cancel = AtomicBool::new(true);
    assert!(matches!(
        listener.wait(Duration::from_secs(10), &cancel),
        Err(OAuthWaitError::Cancelled)
    ));
}
