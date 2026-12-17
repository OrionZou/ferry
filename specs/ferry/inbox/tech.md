# Inbox — Tech spec

Chinese version: [tech.zh.md](tech.zh.md)

Invariant numbers refer to [product.md](product.md).

## Current state

| Location | What is there to build on |
|---|---|
| `crates/ferry_remote/src/clipboard.rs` | The reverse direction: `sync_to_host` runs `ferry-remote clipboard-sync` on the host over an SSH connection of its own and streams files with a line protocol; `is_valid_name` |
| `crates/ferry_remote/src/client.rs` | `Transport` (`sync_clipboard`), `Client::sync_clipboard` / `clipboard_synced`: background transfers beside the session, with `running`/`again` flags and an `Event` back to the client loop |
| `crates/ferry_remote/src/daemon.rs` | `serve_connection` (one `Request` per connection), `serve_attach`, `Subscriber`, `Wake`, `StreamSender::handle`, `agreed_features` |
| `crates/ferry_remote/src/udp_server.rs`, `datagram.rs` | UDP channel: `Event::Wake`, `ServerPacket` with flag bits (bits 5–7 of the server flags are free) |
| `crates/ferry_remote/src/protocol.rs` | `Request`, `ServerMessage`, `feature`, `ClientIdentity`; protocol version 3, extensions agreed through `AttachRequest.features` |
| `crates/ferry_remote/src/visitors.rs`, `identity.rs` | `~/.ferry-remote/clients.json`: who attached (device id, host name, app); `FERRY_DEVICE_ID` |
| `crates/ferry_remote/src/pty.rs`, `pty_windows.rs` | Sessions' shells get `FERRY_REMOTE_SESSION` |
| `app/src/terminal/remote_clipboard.rs` | `FERRY_CLIPBOARD_DIR`, set for Ferry's terminals in `local_tty/unix.rs` and `local_tty/windows/environment.rs`, next to `FERRY_DEVICE_ID` |
| `app/src/workspace/view.rs` | `add_configurable_right_side_tab_bar_controls`, `render_avatar_button`, the user menu overlay anchored with `SavePosition` (`USER_AVATAR_BUTTON_POSITION_ID`) |
| `app/src/workspace/toast_stack.rs` | `ToastStack::add_ephemeral_toast` |

## Design

### Overview

```mermaid
sequenceDiagram
    participant A as Agent (host)
    participant S as ferry-remote send
    participant D as daemon
    participant C as client (in Ferry)
    participant F as outbox-fetch (host, own ssh)
    participant I as Ferry Inbox model
    A->>S: send report.pdf
    S->>D: Receivers{session}
    D-->>S: attached inbox devices
    S->>S: stage ~/.ferry-remote/outbox/<id>/ (data + item.json)
    S->>D: OutboxChanged{devices}
    D-->>C: OutboxChanged (SSH stream) / outbox generation (UDP)
    C->>F: ssh … outbox-fetch
    F-->>C: items for this device, then data
    C->>C: verify, save to ~/.ferry/inbox/<host>/<session>/, append index.jsonl
    C->>F: GOT <id> → host marks it received
    I->>I: polls index.jsonl, badge + toast
```

The daemon only knocks: it tells attached target clients that something is waiting. Files never pass through the
daemon or the session's channel; they go over a separate SSH connection, as clipboard files do (invariant 16).

### Host storage (`crates/ferry_remote/src/outbox.rs`, new)

```
~/.ferry-remote/outbox/
  <id>/                 id: 16 random hex digits
    item.json           Item (below)
    data                the contents (a tar archive for a directory)
    got-<device>        empty: <device> has received it
  .<id>.part/           being queued by send; never offered
```

```rust
struct Item {
    version: u32,          // 1
    id: String,
    name: String,          // already made usable (invariant 4)
    size: u64,
    sha256: String,        // hex
    note: Option<String>,  // at most 500 chars
    session: Option<String>,
    created_unix: u64,
    directory: bool,       // data is a tar of a directory
    targets: Vec<String>,  // device ids
}
```

- `send` copies (or archives, with the `tar` crate, `follow_symlinks(false)`) into `.<id>.part/data` while hashing,
  writes `item.json`, then renames `.<id>.part` to `<id>`: an item appears whole or not at all (invariant 2).
- Limits (invariant 6): `MAX_ITEM_BYTES = 20 MiB`, `MAX_QUEUE_BYTES = 50 MiB` summed over `data` of waiting items.
  Every PATH is staged and checked before any is renamed into place; on any refusal all staged parts are removed.
  A directory is archived into the staging folder and refused if the archive grows past the limit (stop early).
- `usable_name(name)` (invariant 4) keeps `clipboard::is_valid_name` names and repairs others.
- Device ids are used in file names only if they match `[A-Za-z0-9_-]{1,64}`; other devices cannot receive.
- Clean-up (`outbox::prune`), run by `send`, `outbox`, `outbox-fetch` and the daemon's idle loop: removes items
  whose targets all have `got-*` markers, items older than 7 days (invariant 14), and `.part` folders older than one
  hour. Removing races are harmless (errors ignored).
- Concurrent `send`s may together overshoot the queue limit slightly; accepted.

### Choosing targets

- `ClientIdentity` gains `inbox: bool` (`#[serde(default)]`): set by the client when it runs in Ferry with
  `FERRY_INBOX_DIR` and `FERRY_DEVICE_ID` set. `Visitor` gains `inbox: bool` and `sessions: Vec<(String, u64)>`
  (the 20 most recent sessions it attached to, with when); `visitors::record` takes the session name.
- New requests on the daemon socket (one per connection, like `List`):
  - `Request::Receivers { session: Option<String> }` → `ServerMessage::Receivers(Vec<String>)`: device ids of
    subscribers that agreed to `inbox` and are attached to that session (to any session when `None`); UDP
    subscribers count only if heard from within 30 s, as the daemon counts clients attached.
  - `Request::OutboxChanged { devices: Vec<String> }` → wakes those subscribers with `Wake::Outbox`; answers
    `Receivers` with the devices woken.
- `send` resolves targets (invariants 10–13) with `outbox::choose_targets(visitors, attached, session, to)`, a pure
  function: `--to` against inbox-capable visitors; else `attached`; else the visitor with the latest entry for the
  session in `sessions`; else the most recent inbox visitor; else an error.
- The daemon is not started by `send`. When it is not running (no sessions) or is an older daemon that closes the
  connection on an unknown request, `attached` is empty and nobody is woken; the item is fetched at the next attach.

### Knocking (protocol)

- New feature `feature::INBOX = "inbox"`. The client asks for it only when it has an inbox folder and a device id;
  the daemon agrees always. The subscriber records the client's device id when agreed (`Subscriber::receiver`).
- `Wake::Outbox` is sent only to subscribers whose `receiver` is in the devices of `OutboxChanged`.
- SSH stream: `StreamSender::handle` writes `ServerMessage::OutboxChanged` (kind 112, empty payload).
- UDP: the channel keeps `outbox_generation: u64`, bumped by `Wake::Outbox`. When the channel agreed to `inbox`, every
  server packet carries it (`HAS_OUTBOX = 1 << 5` in the server flags, a varint after the exit fields), and a bump
  makes the channel send a packet soon even without output. Losing packets cannot lose a knock; the client acts
  when the generation it sees grows. Without the feature nothing changes on the wire.
- The client fetches: right after an attach that agreed to `inbox`; on `OutboxChanged` or a grown generation; and
  after a failed fetch, again after 30 s, doubling up to 5 min, while attached (invariant 16). Fetches do not
  overlap (`running`/`again`, as for the clipboard).

### Fetching (`ferry-remote outbox-fetch` on the host)

A line protocol on the SSH connection's stdin/stdout; metadata lines are JSON so names and notes can hold anything.

```
C: HELLO {"device":"<id>"}
H: ITEM {Item}            (zero or more: waiting items targeted at the device without its got- marker)
H: END
C: GET <id>
H: DATA <size>\n<bytes>
C: GOT <id>               (after saving and verifying)
H: OK
   … GET/GOT repeated …
C: BYE
```

The client (`Transport::fetch_outbox`, implemented for the command-line SSH transport like `sync_clipboard`; the
iPhone transport keeps the default error) runs `worker_command(worker, ["outbox-fetch"])` with
`-T -o BatchMode=yes -o ConnectTimeout=15`.

### Saving (`crates/ferry_remote/src/inbox.rs`, new; used by the client)

- `FERRY_INBOX_DIR` names the inbox folder. The host label is `SshTarget::destination`, made usable as one path
  component; the session component is the item's session or `(no session)` (session names cannot contain
  parentheses, so it cannot clash).
- The data is streamed into `<inbox>/.partial-<id>` while hashed; on a size or SHA-256 mismatch it is deleted and
  the fetch fails (invariant 17). Otherwise it is renamed to the first free name of `name`, `name (1).ext`, … in
  `<inbox>/<host>/<session>/` (invariant 19), with permissions `0644` on Unix (invariant 20).
- Then one line is appended to `<inbox>/index.jsonl` (a single `write` with `O_APPEND`):
  `{"id","path","name","size","host","session","note","sent_unix","received_unix"}`, `path` relative with `/`.
- Before saving, the client checks whether `index.jsonl` already has the id (a previous `GOT` got lost); if so it
  skips saving and just sends `GOT`, so an item is never saved twice.

### Ferry (`app/src/inbox/`, new)

- `FERRY_INBOX_DIR` is set for Ferry's terminals next to `FERRY_CLIPBOARD_DIR` (Unix and Windows environment
  code), pointing at `<data dir>/inbox`.
- `Inbox` singleton model: reads `index.jsonl` at start and when its length or modification time changes (checked
  every 2 s); keeps entries whose files exist, newest first (invariant 22). `seen_unix` is stored in
  `<inbox>/.seen`; unread = entries with `received_unix > seen_unix` (invariant 21). Emits
  `InboxEvent::Changed` and, for entries that appeared after the first load, `InboxEvent::Arrived(entries)`.
  Methods: `mark_all_read`, `delete(id)` (removes the file), `open(id)`, `reveal(id)`, `open_folder()`.
- Title bar: an inbox icon button rendered just before the avatar in `add_configurable_right_side_tab_bar_controls`
  with an unread badge, saved at position `workspace:inbox_button`; `WorkspaceAction::ToggleInbox` opens an
  `InboxView` overlay anchored below it (like the user menu) and calls `mark_all_read`. The view closes on Escape
  and on losing focus.
- `InboxView` rows: name, size, `host / session`, relative time, note; hover buttons open / show in folder /
  delete; header button "open folder"; empty state with the `ferry-remote send` command. Strings go through
  `i18n::tr` with Chinese translations (invariant 24).
- On `Arrived`, the workspace of the active window (else the one used last) adds an ephemeral toast naming the file (or the count) and the
  `host / session`, whose click dispatches `ToggleInbox` (invariant 23).

### Command line

`main.rs` adds `send`, `devices`, `outbox` and `outbox-fetch` (host side) to `cli::run` and the usage text. `send`
reads the session from `FERRY_REMOTE_SESSION`. Exit codes: 0 queued/delivered, 1 error, 2 usage, 3 `--wait` timed
out.

Agents often run commands in a sandbox that keeps them from writing outside the project and from reaching local
services (Codex does by default). There `send` cannot write the outbox and `devices` cannot ask the daemon.
Both then exit 1 and say that a sandbox may be the cause and that the command should run outside it
(`outbox::SANDBOX_HINT`): an error that mentions neither leaves the agent guessing, and `devices` answering from
`clients.json` alone would show every device as not attached. Inside a session the daemon must be running, so
not reaching it counts as being kept from it, unless it answers `Info` but not `Receivers` (an older daemon).

### Finding the command (invariant 27)

`pty.rs` / `pty_windows.rs` start sessions' shells with `PATH` = the worker's directory (from `current_exe`) followed
by the daemon's `PATH`, and `FERRY_REMOTE_BIN` = the worker's path (`outbox::session_path`, `outbox::worker_bin`).

### Versions

Worker version 0.6.0 (new commands and feature). Ferry bundles it, so the client and the worker installed on hosts
move together; older pairs keep working without the feature (invariant 25).

## Testing and validation

| Invariant | How it is verified |
|---|---|
| 1, 8 | `fr::outbox::tests` (report lines), e2e: send with Ferry attached / detached, `--wait` exit codes |
| 2 | e2e: modify the original after `send`, compare the received SHA-256 |
| 3 | `fr::outbox::tests::a_directory_is_archived_without_following_links` |
| 4, 5 | `fr::outbox::tests::names_are_made_usable`, `notes_are_cut` |
| 6 | `fr::outbox::tests::too_large_items_are_refused`, `the_queue_limit_refuses_all_or_nothing`, `a_blocked_outbox_mentions_sandboxes`; real machines: `send` and `devices` inside Codex's default sandbox |
| 7 | e2e: `send` from `ssh host ferry-remote send …` outside a session |
| 9–13 | `fr::outbox::tests::choose_targets_*`, `fr::visitors::tests` (inbox flag, sessions); e2e with two clients; real machines: a Mac and a Linux client attached to one session on a third host, one `send` reaches both, `--to` only the named one |
| 14 | `fr::outbox::tests::prune_removes_received_and_expired_items` |
| 15 | `fr::protocol::tests`, `fr::datagram::tests` (outbox generation round trip); e2e over SSH and UDP |
| 16 | e2e: cut the fetch connection halfway (weak-network tool), check retry and no partial file |
| 17 | `fr::inbox::tests::a_mismatched_file_is_not_kept` |
| 18 | e2e: `ferry-remote outbox --json` |
| 19, 20 | `fr::inbox::tests::names_do_not_overwrite`, `saved_files_are_not_executable`, `an_item_is_saved_once` |
| 21, 22 | `warp::inbox::tests` (index parsing, unread, missing files); headless UI screenshots (empty, unread, list) in both languages |
| 23 | Headless UI: toast after an item arrives |
| 24 | Headless UI screenshots in English and Chinese |
| 25 | e2e: new Ferry with an old worker, old daemon with a new worker |
| 26 | Real machines. Windows as host: `send` from a session's PowerShell and from a plain `ssh` command, a directory, queueing while no device is attached. Windows as receiver: the Windows client in a console, and Ferry's window on the Windows desktop (notice, badge, list, open, show in folder, delete, items sent while Ferry was not running), with Chinese names and notes |
| 27 | e2e: `ferry-remote send` typed without a path in a session |
| Agent use | Real machines: Codex in a remote session asked in plain words to send a file. In its default sandbox it reports that nothing was sent and why; without the sandbox it finds the command through `FERRY_REMOTE_BIN`, sends, checks `outbox` and reports the delivery; with two devices attached it asks which one, and uses `--to` when told. Not run with Claude Code (its login on the test host had expired) |

## Risks and follow-ups

- `index.jsonl` only grows (about 200 bytes per item); compact it later if it ever matters.
- A host whose SSH needs a password per connection cannot fetch (BatchMode), as with the clipboard; the item waits
  and `outbox` shows it undelivered.
- An old daemon still running after the worker is upgraded cannot answer `Receivers`; items then go to the last
  device and arrive at its next attach. The daemon restarts when idle.
- An agent's sandbox (Codex's default one) blocks sending: the agent has to run the command outside it, which
  an interactive agent asks the user to approve. Sending through a channel a sandbox lets through would mean
  the terminal's output, which agents' tools capture (see Current state).
- On Windows, a Ferry that is killed rather than quit leaves the `ferry-remote` clients of its tabs running
  without a terminal (nothing hangs them up as on Unix). The host then sees the device attached, and `send`
  says so, but nothing is fetched until Ferry attaches again; the items wait meanwhile.
- Possible later: delivery through the account for devices that never attach; extracting `.tar` items; settings
  for the limits.
