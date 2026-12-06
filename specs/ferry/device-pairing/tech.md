# Device pairing — Tech spec

Chinese version: [tech.zh.md](tech.zh.md)

This document was written after the fact and describes the merged implementation. Invariant numbers refer to [product.md](product.md).

## Current state

| Location | Contents |
|---|---|
| `crates/remote_hosts/src/pairing.rs` | Platform-independent logic: `PairingRequest`, `key_body`, `install_key`, `remove_key`, `fingerprint`, `host_key_fingerprints` |
| `app/src/remote_hosts/pairing.rs` | Computer-side singleton model `DevicePairings`: polling, answering, unpairing |
| `app/src/workspace/pairing_dialog.rs` | In-app dialog `PairingDialog` |
| `app/src/workspace/view.rs` | `build_pairing_dialog`: subscribes to `DevicePairingsEvent`, posts the system notification, focuses the dialog; at render time overlays the dialog when there is a `pending()` |
| `app/src/lib.rs` | `add_singleton_model(DevicePairings::new)` at startup |
| `crates/session_relay/src/backend.rs` | `Backend::device_pairings` (query), `Backend::update_device_pairing` (PATCH), `checked_uuid` |
| `ios/Ferry/Sources/Model/Supabase.swift` | `requestPairing`, `pairingState`, `cancelPairing`, `requestUnpair` |
| `ios/Ferry/Sources/Model/AppModel.swift` | `requestPairing` (generates the confirmation code), `pairingApproved`, `unpair`, `installKey(on:password:)`, `connect`, `trustNewHostKey` |
| `ios/Ferry/Sources/Model/Hosts.swift` | `HostStore`: per-host trusted fingerprints, pairing records, `pairedTargets` |
| `ios/Ferry/Sources/Views/PairingView.swift` | `PairingView` (pairing sheet), `PasswordPairingView` (password sheet) |
| `ios/Ferry/Sources/Views/SessionsView.swift` | Opens the pairing/password sheet on authentication failure; the "主机密钥变了" ("Host key changed") failure page; the unpair menu |
| `ios/FerryCore/src/ssh.rs` | `HostKeyCheck` (verifies fingerprints during the handshake), `SshLink::install_key_with_password` |
| Backend repo `supabase/migrations/*_device_pairings.sql` | Table, RLS, triggers (not in this repo) |

## Design

### Data model: the `device_pairings` table

One row is one pairing request, and also the record of that pairing from then on (it is used again for unpairing).

| Column | Written by | Notes |
|---|---|---|
| `id` | Server | uuid; also the `ferry-pairing:<id>` in the `authorized_keys` comment |
| `user_id` | Server (defaults to the current user) | Which account the row belongs to |
| `target_device_id` | Phone | The target computer's id in the `devices` table, equal to the contents of the `device_id` file in the computer's data directory |
| `requester_name` | Phone | Name shown to the user at the computer ("iPhone (<phone name>)"), 1–100 characters |
| `requester_kind` | Server default | Currently only `ios` is allowed; clients do not read it |
| `public_key` | Phone | OpenSSH public key line, limited to five types, length 20–2000 |
| `code` | Phone | `^[0-9]{4}$` |
| `status` | Both | `pending` / `approved` / `denied` / `revoke_requested` / `revoked` |
| `username` | Computer | Local login name written back on approval (`device::local_username`: `USER`/`LOGNAME`/`USERNAME`) |
| `host_keys` | Computer | Array of SHA256 fingerprints written back on approval, at most 8 |
| `created_at` / `expires_at` | Server | Forced to `now()` / `now() + 10 minutes` by a trigger on insert |
| `decided_at` | Server | Written by a trigger when the status changes |

State transitions (in practice RLS allows the account to make any update; the transitions rely on clients following them):

```mermaid
stateDiagram-v2
    [*] --> pending: phone POST
    pending --> [*]: phone cancels (DELETE ... status=eq.pending)
    pending --> approved: computer "Allow" and write succeeded
    pending --> denied: computer "Deny" or write failed
    approved --> revoke_requested: phone "Unpair"
    revoke_requested --> revoked: computer deletes the matching line
```

Backend constraints (from the migration; clients rely on them; invariants 4, 5, 6): RLS only allows the account to select/insert/update/delete its own rows, and on insert `status` must be `pending`;
a `before insert or update` trigger, on update, restores `id`, `user_id`, `target_device_id`, `requester_name`, `requester_kind`, `public_key`, `code`,
`created_at` and `expires_at` to their old values, and on insert resets the timestamps and limits each account to 50 `pending`. Expiry does not change the status in the database; readers filter by `expires_at`.

### Computer: polling and dialog

`DevicePairings` (`SingletonEntity`) holds `device_id` (`load_or_create_device_id`), the home directory, the currently shown `pending`, `seen: HashSet<id>` of requests already shown in this run, and a `polling` flag.

- `schedule_poll`: calls `poll` for the first time 15 seconds after startup and every `POLL_INTERVAL` (6 seconds) after that. Skips if the previous request has not returned (`polling`).
- `poll`: when `relay_access(ctx)` is `None` (signed out or not Supabase credentials) it does nothing (invariants 11, 27). Otherwise it calls
  `Backend::device_pairings(device_id, ["pending", "revoke_requested"], now)`:
  `GET /rest/v1/device_pairings?select=id,requester_name,public_key,code,status,expires_at&target_device_id=eq.<id>&status=in.(...)&order=created_at.asc&limit=20`,
  then drops `pending` rows with `expires_at <= now` on the client (invariant 4). `device_id` is first validated with `checked_uuid` to prevent it from being spliced into the query string.
- `on_requests`:
  1. Calls `revoke` for each `revoke_requested` row (invariant 26).
  2. If the currently shown request no longer appears as `pending` in the results → clear it and emit `Answered` (invariant 14).
  3. When no request is being shown, take the first `pending` not in `seen`, add it to `seen`, and emit `Requested` (invariants 13, 15).
- `answer(allow)`: takes `pending` and emits `Answered`; on allow, calls `pairing::install_key`, and on success writes back
  `{status: approved, username, host_keys: host_key_fingerprints()}`, on failure writes back `{status: denied}` and calls `log::warn` (invariants 16, 17).
- `revoke(id)`: `pairing::remove_key`; on error it returns (staying `revoke_requested`, retried at the next poll); otherwise writes back `{status: revoked}`.
- `send_update`: `PATCH /rest/v1/device_pairings?id=eq.<id>`; on failure it only logs, no retry.

`Workspace::build_pairing_dialog` subscribes to the model: on `Requested` it posts a `UserNotification` (title "{name} wants to connect to this computer", body "Code: {code}"; failure only logs at info level)
and focuses the dialog. `Workspace`'s render overlays `PairingDialog` as a centred overlay when `pending().is_some()`; the dialog reads the request directly from the singleton,
so every window shows the same request (invariant 18). The dialog has only "允许 / 拒绝" ("Allow / Deny"); the buttons dispatch `PairingDialogAction::Answer(bool)`;
the `MouseStateHandle`s are created once in `PairingDialog::new`. All text goes through `i18n::tr`.

### Editing authorized_keys (`crates/remote_hosts/src/pairing.rs`)

- `key_body(public_key)`: takes the first two whitespace-separated words; the first must be one of the five types and the second must base64-decode to something non-empty; returns "type data".
  Lines with options (first word is not a type) return `None`, so options such as `command=` or `from=` are never written (invariant 19).
- `install_key(home, id, public_key)`: `line_for` produces `"<type> <data> ferry-pairing:<id>"`; `create_dir_all(~/.ssh)` and set 700;
  read the existing file (treated as empty if missing); if any line contains `key_body`, return `Ok` immediately (invariant 20); otherwise add a newline if needed, append the new line, and `write_keys`.
- `remove_key(home, id)`: removes lines that "when split on whitespace, have a word exactly equal to `ferry-pairing:<id>`" (exact match; `ferry-pairing:12` does not wrongly delete `ferry-pairing:123`),
  and joins the other lines back unchanged and in order; when no line was removed it returns `Ok(false)` and does not write the file (invariants 21, 26).
- `write_keys`: writes `authorized_keys.ferry-tmp`, sets 600, and overwrites with `rename` (invariant 22). `set_mode` is a no-op on non-Unix.

### Fingerprint collection

`fingerprint(line)` base64-decodes the second word of a public key line, applies SHA-256, and outputs `SHA256:<unpadded base64>`, matching `ssh-keygen -l` and russh's
`key.fingerprint(HashAlg::Sha256)`. `host_key_fingerprints()` reads `/etc/ssh/ssh_host_*_key.pub`, sorts, deduplicates, and keeps at most 8 (consistent with the table constraint).
When the directory does not exist or cannot be read (e.g. Windows) it returns an empty list, and the phone falls back to "trust on first use" (invariant 23).

### iOS

- **Initiating**: when `SessionsView.load` fails to connect with an `AuthFailed` error, it automatically opens a sheet only once per visit: if the target is an account device (`target.source == .device` and
  `model.device(for:)` finds it) it opens `PairingView`, otherwise `PasswordPairingView` (invariants 7, 28).
- **Request**: `AppModel.requestPairing` generates the code with `String(format: "%04d", Int.random(in: 0...9999))`, and `Supabase.requestPairing` inserts with
  `POST device_pairings?select=id` and gets the id back (invariants 1, 3).
- **Waiting**: `PairingView.run` does `GET device_pairings?select=status,username,host_keys&id=eq.<id>` every 2 seconds, with a local 10-minute deadline;
  `approved` → `AppModel.pairingApproved`: a non-empty `host_keys` overwrites via `HostStore.setHostKeys`, saves `Pairing { id, username }`, marks the target as paired, and drops the old connection;
  `denied` → failure page (invariants 8, 10, 23). Cancelling does `DELETE device_pairings?id=eq.<id>&status=eq.pending` (invariant 9); `interactiveDismissDisabled` while waiting.
- **Host key verification**: `HostConfig.expected_host_keys` comes from `HostStore.hostKeys` (new key `hostKeyLists`, compatible with the old single `hostKeys`).
  `HostKeyCheck::check_server_key` accepts when the list is empty or contains the fingerprint, and records the fingerprint it saw; when the handshake fails and the fingerprint seen is not in the list it reports
  `HOST_KEY_CHANGED`, mapped to `FerryError::HostKeyChanged`. Host keys in certificate form are rejected outright. When `connect` succeeds and the list is empty, the fingerprint seen is remembered;
  `trustNewHostKey` clears the list (invariant 24).
- **Unpairing**: when there is a pairing record, `AppModel.unpair` does `PATCH ... {status: revoke_requested}` (errors ignored), then clears the local record (invariant 25).
- **Password method**: `AppModel.installKey(on:password:)` tries the host addresses in turn; `FerryHost::install_key_with_password` → `SshLink::install_key_with_password`:
  first `handshake` (including host key verification), then `authenticate_password`, reporting `PASSWORD_REJECTED` on failure; on success it runs, in one exec channel,
  `umask 077; mkdir -p ~/.ssh && touch ~/.ssh/authorized_keys && (grep -qF <type data> ... || printf '%s\n' <full line> >> ...) && chmod 700 ~/.ssh && chmod 600 ...`,
  with arguments passed through `remote::quote`. The password is only passed in as a function argument; on success the Swift side clears the `@State`, and it is not written to the Keychain or UserDefaults (invariants 29, 30).
- **Regenerating the key**: `makeKey` calls `HostStore.forgetPairings`, which clears `pairedTargets` and `pairings`, and sends no unpair requests (invariant 32).

### Security considerations

- **Who can write requests**: only clients signed in to the same account (RLS: `user_id = auth.uid()`). Other accounts can neither see nor write this account's requests, so the computer only sees requests sent by this account's devices.
- **What stops a stranger's public key**: (1) account isolation — a stranger would first need this account's login credentials; (2) the person at the computer must tap "允许" ("Allow"); the computer never grants access automatically;
  (3) the confirmation code lets the user confirm that the request in the dialog was sent by the phone in their hand, and not by another request arriving at the same time. The confirmation code is stored in a table readable by the account,
  so an attacker with the account credentials can also see it; it therefore protects against "accidentally allowing someone else's request", not against "an attacker forging the same code in front of the user" — ultimately this relies on the user only tapping Allow when they have just started pairing themselves.
- The written line carries no `authorized_keys` options, so even if the public key in the request has been tampered with, it can only be a plain public key; type and base64 are validated both on the client and in the database.
- In `remove_key` the computer only deletes lines carrying this request's id, so an unpair request can never delete keys the user added themselves.
- Unpairing needs no confirmation on the computer: the worst case is someone with the account credentials revoking the phone's access, which does not widen access.
- The fingerprints the phone trusts come from this account's computer via the backend; the backend (or someone with the account credentials) could write back fake fingerprints. That can only make the phone connect to an impersonating host,
  and the impersonating host cannot obtain the phone's private key. When the fingerprints are empty, the phone falls back to trust on first use.
- The password method only sends the password after host key verification passes; the first connection (no record) is trust on first use, with a risk of the password being intercepted by a man in the middle, the same as a normal first `ssh` connection.

## Testing and validation

Unit tests are in `crates/remote_hosts/src/pairing_tests.rs` (`cargo nextest run -p remote_hosts pairing`).

| Invariant | How it is verified |
|---|---|
| 1 | Manual: when authentication fails for a manually added host, the password sheet appears, not the pairing sheet; `AppModel.requestPairing` throws for non-account devices |
| 2, 5, 6 | Backend migration constraints and triggers; manual: change `public_key`/`code` via REST and read back unchanged values |
| 3 | Manual: the code on the pairing sheet matches the computer dialog; code inspection of `%04d` |
| 4 | Manual: start a request and leave it; after 10 minutes the phone shows the timeout and the computer dialog disappears (expiry filtering in `Backend::device_pairings`, no unit test) |
| 7, 8, 10 | Manual (device or simulator): entering the host page of an unpaired account device → pairing sheet; deny on the computer → "没有允许" ("not allowed"), retry gives a new code |
| 9, 14 | Manual: tap Cancel while waiting; the computer dialog disappears at the next check (≤ 6 seconds) |
| 11, 27 | Manual: start a request while the computer is signed out; the phone keeps waiting; after signing in within 10 minutes the dialog still appears |
| 12, 18 | Manual: the computer shows a system notification and the dialog; with multiple windows it is shown in all and closes in all at the same time |
| 13, 15 | Manual: send two requests in a row; after answering the first, the second appears; after restarting Ferry, unanswered requests are shown again |
| 16 | Manual: after denying, `authorized_keys` is unchanged |
| 17 | Manual: after allowing, the phone can connect and the table has `username` and `host_keys`; make `~/.ssh` unwritable and allow → `denied` |
| 19 | `remote_hosts::pairing::tests::key_body_keeps_type_and_data_only` |
| 20, 21 | `remote_hosts::pairing::tests::installs_once_and_removes_by_id` |
| 22 | `remote_hosts::pairing::tests::creates_ssh_dir_and_file`; 600 permissions are checked in `installs_once_and_removes_by_id` (Unix only); 700 directory permissions manually |
| 23 | `remote_hosts::pairing::tests::fingerprints_match_ssh_keygen`; manual: after pairing, compare with `ssh-keygen -lf /etc/ssh/ssh_host_*_key.pub` |
| 24 | Manual: after pairing, replace the host key (or point at another machine); the phone shows "主机密钥变了" ("Host key changed"), and after tapping trust it can connect |
| 25, 26 | `installs_once_and_removes_by_id` (deletes by id, only one line); manual: after unpairing on the phone, the line disappears within ≤ 6 seconds and the status is `revoked` |
| 28–30 | Under `ios/FerryCore`, `cargo run --example e2e -- password HOST PORT USER PASSWORD` (wrong password, install twice, then log in with the public key); manual: password sheet |
| 31 | Manual: after "忘掉访问" ("Forget access") on a manual host, the line is still on the host |
| 32 | Manual: after regenerating the key in Settings, the host page shows the pairing/password sheet again |

## Risks and follow-ups

- **Write failures reported as `denied`**: the user cannot tell denial from error. An `error` field or a separate status could be added later.
- **Write-backs are not retried**: when `send_update` fails it only logs, and the request is already in `seen`, so it will not be shown again in this run; if the answer was "Allow", the public key is already written but the phone keeps waiting until it times out.
  Also, if the user signs out while the dialog is open, `answer` still writes the public key, but cannot write back because there is no `relay_access`.
- **Expiry race**: if the user taps "Allow" after expiry but before the next poll, the database does not check `expires_at`, so the public key is still written and the status still changed, but the phone has already stopped waiting,
  has no pairing record, and afterwards cannot revoke that line from the phone. A condition `expires_at=gt.now` could be added to the PATCH, or the expiry time compared before `answer`.
- **Orphan lines from the idempotent skip**: when the public key already exists `install_key` does not append, so the new request id is not in the file; unpairing later with the new id cannot delete the old line (e.g. it was added earlier via the password method, or a line from an old pairing is still there).
  The comment on that line could be changed to the new id when it already exists, or "nothing new was written this time" could be recorded.
- **Duplicate notifications with multiple windows**: each `Workspace` subscribes and posts the system notification on its own, so with several windows open the user may get several identical notifications.
- **Windows**: host keys are not in `/etc/ssh`, so the fingerprints are empty and the phone falls back to trust on first use; OpenSSH reads `administrators_authorized_keys` for administrator accounts, so the file written by pairing may have no effect; `set_mode` does not set ACLs.
- **Incomplete revocation coverage**: regenerating the key, deleting the app, or losing the phone sends no unpair request, and the old public key stays on the computer; there is also no paired-device list on the computer. A computer-side list and revocation entry point are under consideration.
- **Failed unpair requests are ignored**: when the phone is offline `requestUnpair` fails, the local record is already cleared, and the line on the computer is never deleted. A pending unpair request could be kept locally.
- **`username` is returned but unused**: the phone saves `Pairing.username`, but the connection username is still taken from the value reported by the device or from the connection settings.
- **The password method depends on a POSIX shell**: it fails when the host has no `sh`/`grep`/`chmod` (e.g. the Windows default shell).
