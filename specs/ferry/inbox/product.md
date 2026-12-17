# Inbox — Product spec

Chinese version: [product.zh.md](product.zh.md)

## Overview

When the user works in a ferry-remote session on a remote host, programs there — above all AI agents such as
Claude Code or Codex — often produce files the user wants on their own computer: a report, a chart, a build, a
log. Today the user has to fetch them with `scp` or similar. The inbox lets anything running on the host hand a
file to the user's computer with one command:

```
ferry-remote send report.pdf --note "weekly report"
```

The file is queued on the host and carried over SSH to the Ferry the user is using, where it lands in an inbox
folder and shows up in the inbox next to the user's avatar. It is the reverse of the remote clipboard (which
carries files from the user's computer to the host).

## Goals / non-goals

- Goals:
  - An agent can send a file with a plain shell command, without setup, and can tell from the command's output
    whether the file was delivered or is waiting.
  - Sending works whether or not Ferry is attached right now: files wait on the host and are delivered when a
    chosen device attaches.
  - The sender can choose which of the user's devices get the file; without a choice, the devices using the
    session get it.
  - Files travel only over the user's own SSH connections, never through a cloud service, and no credentials
    are put on the host.
  - Receiving is automatic but passive: files are never opened or run by themselves.
  - Linux, macOS and Windows hosts; Linux, macOS and Windows Ferry.
- Non-goals:
  - No delivery to the iPhone client, to the web viewer of a shared session, or to a ferry-remote client run in a
    terminal other than Ferry.
  - No delivery through Supabase or to devices that never attach to the host (a later addition may add it).
  - No MCP server; agents use the command line.
  - No sending from the user's computer to the host (that is the remote clipboard).
  - No per-file confirmation before receiving.

## Behaviour invariants

### Sending (on the host)

1. `ferry-remote send [--to DEVICE]... [--note TEXT] [--wait SECONDS] PATH...` queues each PATH as one item
   and exits 0 once all are queued. It prints, for each item and each target device, one line in English saying
   what will happen: delivering now (the device is attached) or waiting until the device next attaches. Output
   is plain text meant to be read by an agent or a person; `--json` prints the same as JSON.
2. The item holds the file's contents as they were when `send` ran: changing, moving or deleting the original
   afterwards does not change what is delivered.
3. A directory is sent as one item, a tar archive named `<directory name>.tar` holding the directory's tree.
   Symbolic links inside it are stored as links, not followed. A symbolic link given as PATH is followed.
4. The item's name is PATH's base name. A name that could reach outside a folder or is otherwise unusable as a
   file name (starts with `.`, contains `/ \ : * ? " < > |` or control characters, longer than 200 bytes) is
   changed to a usable one (offending characters become `_`, leading dots are dropped, it is shortened keeping
   the extension); the item is never refused for its name alone.
5. `--note TEXT` attaches a note of at most 500 characters (longer is cut) shown with the item in the inbox.
6. An item larger than 20 MB (after archiving a directory) is refused with an error naming the size and the limit;
   the files waiting on the host may hold at most 50 MB in all, and a `send` that would exceed it is refused.
   Refusals are all-or-nothing: when any PATH is refused (too large, missing, unreadable), nothing is queued and
   the exit code is 1. Items already waiting are never dropped to make room.
   When `send` may not write the host's queue (a read-only file system or no permission), or inside a session
   cannot reach the daemon that runs it, it exits 1 and the error says that an agent's sandbox may be the cause
   and the command should run outside it. Codex's default sandbox blocks both.
7. `send` works without a ferry-remote session (from cron, a plain `ssh` command, a service): such items are
   delivered the same way and filed under "(no session)" on the receiving side.
8. `--wait SECONDS` makes `send` wait until every target has received every item, or the time is up. It exits 0
   when all were delivered and 3 when some still wait (they stay queued). Without `--wait` it does not wait.

### Choosing devices

9. `ferry-remote devices [--json]` lists the devices that can receive: Ferry installations (with inbox support)
   that have attached to any session on this host in the last 90 days. Each line shows the device's name (its
   host name), a short id, whether it is attached to the current session now, and when it was last seen.
   Inside a session, when it cannot reach the daemon that runs it, it exits 1 with the same sandbox hint
   rather than showing every device as not attached.
10. `--to DEVICE` (repeatable) sends only to the named devices. DEVICE matches a device's id, a unique prefix of
    the id of at least 4 characters, or its name ignoring case. A DEVICE that matches none or several devices is
    an error listing the candidates, and nothing is queued.
11. Without `--to`, the targets are the receiving devices attached to the sender's session at that moment (all of
    them). When none is attached, the target is the receiving device that most recently attached to that
    session; without a session, or when no device ever attached to it, the receiving device most recently seen
    on this host. When there is no receiving device at all, `send` fails with an error saying that Ferry must
    attach to this host first, and nothing is queued.
12. Only targeted devices get an item. A device that is not a target never receives it, even when it is attached
    to the same session or attaches first.
13. iPhone clients, ferry-remote clients run outside Ferry, and Ferry versions without inbox support never appear
    in `devices`, are never default targets and cannot be named with `--to`.

### Queue and delivery

14. An item waits on the host until each target has received it, then it is removed from the host. An item not
    received by all its targets within 7 days is removed; the targets that did not receive it never will.
15. A targeted device that is attached receives a new item within a few seconds of `send` (on a working
    network), over the SSH or the UDP channel alike. A targeted device that attaches later receives the item
    within a few seconds of attaching.
16. Transfers run beside the session over a separate SSH connection and do not hold up typing or output in the
    session. A transfer that fails (network lost, connection cut halfway) leaves the item queued and is retried
    while the device stays attached, and again at the next attach; a half-received file never appears in the
    inbox.
17. Every delivered file is checked against the SHA-256 taken when it was queued; a mismatch counts as a failed
    transfer.
18. `ferry-remote outbox [--json]` lists the items waiting on the host: name, size, session, note, age, and for
    each target whether it has received the item.

### Receiving (Ferry)

19. A received item is saved as `<inbox>/<host>/<session>/<name>`, where `<inbox>` is the `inbox` folder in
    Ferry's data directory (`~/.ferry/inbox`), `<host>` is the host as Ferry connected to it (its ssh alias or
    `user@host`), and `<session>` is the sender's session or `(no session)`. When a file of that name is already
    there, the new one is saved as `name (1).ext`, `name (2).ext`, …; nothing is overwritten.
20. Received files are never executable (no execute permission on Linux and macOS) and are never opened by
    Ferry on its own. Ferry never removes a received file by itself.
21. The inbox button sits right next to the user's avatar in the window's title bar. When there are unread items
    it shows their count (9+ above 9). Opening the inbox marks all items read; the count survives restarting
    Ferry and is the same in every window.
22. The inbox lists received items, newest first: name, size, `host / session`, when it arrived, and the note.
    For each item the user can open the file, show it in the file manager, or delete it (deleting removes the
    file). The list has a button that opens the inbox folder. With nothing received it says so and shows the
    command to send a file. Items whose files were deleted outside Ferry disappear from the list.
23. When items arrive, Ferry shows a short notice naming the file and where it came from (for several at once:
    how many). The notice does not take focus or interrupt typing; clicking it opens the inbox.
24. The inbox is in English and Simplified Chinese, following Ferry's language.

### Compatibility

25. A host whose worker lacks inbox support, or a Ferry without it, keeps working exactly as before; nothing is
    delivered and nothing errs. `send` on a host never attached by an inbox-capable Ferry fails per invariant 11.
26. Sessions on Windows hosts send and are received the same way; names in any script (such as Chinese) arrive
    unchanged.

### Finding the command

27. In a ferry-remote session's shell, `ferry-remote` runs the worker without a path: the worker's directory comes
    first on `PATH`. `FERRY_REMOTE_BIN` names the worker too, for shells whose startup files set `PATH` from
    scratch; `send --help` says so.

## Open questions

- Should items also reach devices that never attach to the host (through the account, like the clipboard)?
- Should Ferry offer to extract `.tar` items?
- Should the 20 MB / 50 MB limits become settings?
