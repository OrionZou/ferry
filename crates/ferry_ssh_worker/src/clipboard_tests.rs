use std::io::{BufReader, Cursor};
use std::sync::mpsc;
use std::thread;

use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fsw-clipboard-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs the client and the host side of a sync against each other over in-memory pipes.
fn sync(local: &Path, host: &Path) {
    let entries = entries(local);
    let (to_host_tx, to_host_rx) = mpsc::channel::<Vec<u8>>();
    let (to_client_tx, to_client_rx) = mpsc::channel::<Vec<u8>>();
    let host = host.to_owned();
    let server = thread::spawn(move || {
        let mut input = BufReader::new(ChannelReader::new(to_host_rx));
        let mut output = ChannelWriter(to_client_tx);
        serve_sync(&host, &mut input, &mut output).unwrap();
    });
    let mut to_host = ChannelWriter(to_host_tx);
    let mut from_host = BufReader::new(ChannelReader::new(to_client_rx));
    client_sync(local, &entries, &mut to_host, &mut from_host).unwrap();
    server.join().unwrap();
}

struct ChannelWriter(mpsc::Sender<Vec<u8>>);

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = self.0.send(buf.to_vec());
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct ChannelReader {
    receiver: mpsc::Receiver<Vec<u8>>,
    pending: Cursor<Vec<u8>>,
}

impl ChannelReader {
    fn new(receiver: mpsc::Receiver<Vec<u8>>) -> Self {
        Self {
            receiver,
            pending: Cursor::new(Vec::new()),
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.pending.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            match self.receiver.recv() {
                Ok(chunk) => self.pending = Cursor::new(chunk),
                Err(_) => return Ok(0),
            }
        }
    }
}

#[test]
fn mirrors_the_folder_and_sends_only_what_changed() {
    let local = temp_dir("local");
    let host = temp_dir("host");
    fs::write(local.join("shot.png"), b"png bytes").unwrap();
    fs::write(local.join("notes.txt"), b"hello").unwrap();
    fs::write(host.join("old.txt"), b"gone soon").unwrap();
    fs::write(host.join("notes.txt"), b"stale").unwrap();
    fs::write(host.join(".x.1.part"), b"leftover").unwrap();

    sync(&local, &host);
    let mut names: Vec<_> = fs::read_dir(&host)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["notes.txt", "shot.png"]);
    assert_eq!(fs::read(host.join("notes.txt")).unwrap(), b"hello");
    assert_eq!(fs::read(host.join("shot.png")).unwrap(), b"png bytes");

    // A second sync with nothing changed sends nothing and keeps the files.
    sync(&local, &host);
    assert_eq!(fs::read(host.join("shot.png")).unwrap(), b"png bytes");

    let _ = fs::remove_dir_all(local);
    let _ = fs::remove_dir_all(host);
}

#[test]
fn only_plain_names_are_clipboard_files() {
    assert!(is_valid_name("20261202-153012-screenshot.png"));
    assert!(is_valid_name("截图.png"));
    assert!(!is_valid_name("../etc/passwd"));
    assert!(!is_valid_name("a/b"));
    assert!(!is_valid_name("a\\b"));
    assert!(!is_valid_name(".hidden"));
    assert!(!is_valid_name(""));
    assert!(!is_valid_name("tab\there"));
}

#[test]
fn takes_ferry_requests_out_of_the_input() {
    let (requests, rest) = take_requests(b"ab\x1b]6974;paste;one.png;two.txt\x07cd");
    assert_eq!(
        requests,
        [Request::Paste(vec![
            "one.png".to_owned(),
            "two.txt".to_owned()
        ])]
    );
    assert_eq!(rest, b"abcd");

    let (requests, rest) = take_requests(b"\x1b]6974;sync\x07");
    assert_eq!(requests, [Request::Sync]);
    assert!(rest.is_empty());

    // An Escape key and other sequences pass through, as does a request cut in two.
    let (requests, rest) = take_requests(b"\x1b[A\x1b]6974;sync");
    assert!(requests.is_empty());
    assert_eq!(rest, b"\x1b[A\x1b]6974;sync");

    // Names that reach outside the folder are dropped.
    let (requests, _) = take_requests(b"\x1b]6974;paste;../x;ok.png\x07");
    assert_eq!(requests, [Request::Paste(vec!["ok.png".to_owned()])]);
}

#[test]
fn types_the_paths_on_the_host() {
    assert_eq!(
        host_paths("/home/me", false, &["a.png".to_owned(), "b.txt".to_owned()]),
        "/home/me/.ferry-ssh-worker/clipboard/a.png /home/me/.ferry-ssh-worker/clipboard/b.txt"
    );
    assert_eq!(
        host_paths(r"C:\Users\me", true, &["a.png".to_owned()]),
        r"C:\Users\me\.ferry-ssh-worker\clipboard\a.png"
    );
}
