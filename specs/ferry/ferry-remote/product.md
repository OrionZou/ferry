# ferry-remote — Product spec

Chinese version: [product.zh.md](product.zh.md)

(A spec written after the fact, describing the behaviour of ferry-remote 0.5.10.)

## Overview

ferry-remote is Ferry's own remote terminal, replacing the mosh + zellij combination: sessions live on the remote host,
and losing the network, switching networks, or the computer sleeping or restarting does not end the remote shell or the
programs in it; you reconnect and carry on. On a weak network, typing and recovery are no worse than mosh.
Unlike zellij/tmux, it does not draw its own interface: the session's output is handed to the local terminal as is, so in
Ferry it shows up as Ferry's own command blocks, and in other terminals it is just an ordinary terminal.

It has three parts: the worker program `ferry-remote` installed on the remote host, a daemon on the remote host (one per
user) that holds all sessions, and the client that runs in the local terminal (the same program, `ferry-remote DESTINATION SESSION`).
The client first connects through the user's own `ssh`, and switches to an encrypted UDP channel when UDP is usable. Ferry's
remote hosts panel (called “设备” (Devices) in the UI) calls it to check a host, list and end sessions, and open sessions;
the Ferry package ships workers for every platform, which are installed and upgraded automatically when connecting.
Linux, macOS and Windows can all act as client and as remote host.

## Goals / non-goals

- Goals:
  - Persistent sessions: a dropped connection, a killed client or a restart of the local machine does not affect the remote
    session, and you can later reconnect to the same shell.
  - Usable on weak networks: typing echo, round trips, switching networks and recovery after an outage are not noticeably
    worse than mosh in any respect (experiments in `docs/ferry-remote-weaknet.md`).
  - Input is delivered exactly once, and output is neither duplicated nor lost (within what the session retains).
  - Display is left to the terminal itself: in Ferry there are command blocks, and Ferry can take over the shell directly
    whenever it connects.
  - Users never have to install or upgrade the remote program by hand.
- Non-goals:
  - No terminal multiplexer interface such as window splits, multiple panes or a status bar.
  - SSH authentication is not handled: keys, passwords and host keys are handled by the user's `ssh` and ssh config, and host
    keys are never trusted automatically.
  - Screen state is not synchronised (mosh's approach): the session retains output as a byte stream and the client resumes
    by byte.
  - Cloud security groups or UDP blocking along the network path are not changed; only the remote host's own firewall can be
    handled.
  - A newer worker on the remote is never downgraded.

## Behaviour invariants

### Sessions and lifecycle

1. `ferry-remote DESTINATION SESSION` connects to the session named SESSION on the remote host, creating it if it does not
   exist (using the remote user's login shell; on Windows see 44). The Ferry UI only accepts session names made of letters,
   digits, `.`, `_` and `-`, at most 64 characters long.
2. Sessions are held by the daemon on the remote host: after ssh disconnects, the client is killed, or the local machine
   sleeps or restarts, the remote shell and the programs in it keep running; connecting to the same session name again
   returns to the original shell, and the output produced while disconnected is visible.
3. A new session starts in the directory given by `--cwd` (`~` means the home directory; the default is the home directory);
   if the directory does not exist it starts in the home directory and prints a one-line notice in the session (in Chinese
   when the client's `LANG`/`LC_ALL` is `zh*`). The host's `RemoteCommand` in the ssh config (e.g. `cd ~/repos`) runs only
   once, after a new session's shell starts, and does not run when connecting to an existing session.
4. Pressing `Ctrl-^` then `.` disconnects, and the session keeps running; pressing `Ctrl-^` twice sends one `Ctrl-^` to the
   session.
5. When the shell exits, connected clients first receive the remaining output and then exit with the shell's exit code. Ended
   sessions are marked as ended in the list (with the exit code); at most 32 are remembered, for 7 days. Connecting to the
   same session name again starts a new shell, appended after the earlier output, with a `session started again` line in
   between.
6. When resuming after a disconnect, if the session has already ended, the client gets a “会话已结束” (session has ended)
   error, not an empty session with the same name.
7. `--kill SESSION` (“结束会话” (End session) in the panel) first hangs up the shell, forcibly ends it if it has not ended
   within 3 seconds, and then returns the latest session list; it reports an error when there is no such session.
8. A session with no connected client is ended after the configured duration (7 days by default, counted from when the last
   client left; the timer restarts when someone reconnects), with a line giving the reason written at the end of its output;
   setting it to 0 means never reclaim. The daemon exits by itself after 60 seconds with no sessions, no connections and no
   remembered ended sessions, and is started automatically on the next connection.

### Connecting and reconnecting

9. When the remote already has a worker whose protocol number and version are both exactly the same as the client's,
   connecting uses a single ssh connection; otherwise the host is checked first, the worker is installed or upgraded if
   needed (see 33–36), and then the connection is made.
10. When ssh fails to connect on the first connection (exit code 255 with no output), the client shows “未能连上远程主机，正在重试”
    (Could not reach the remote host, retrying) and retries, at most 6 times, with a 5-second connect timeout each time; when
    ssh reports a password/authentication failure, a failed or changed host key check, an unresolvable host name or a refused
    connection, it reports the error immediately without retrying.
11. By default the client connects over ssh first, switches to UDP and closes ssh when the daemon offers a UDP channel, and
    stays on ssh if UDP gets no response within 5 seconds. `--no-udp`, the environment variable `FERRY_REMOTE_NO_UDP`, and the
    Ferry setting “只用 SSH” (SSH only) all keep the connection on ssh.
12. During a disconnect and across a reconnect, input is delivered exactly once: input the session has not acknowledged is
    resent after reconnecting, and input already received is not written again; output resumes from the last byte the client
    received, with nothing duplicated or missed (except what the session has discarded, see 28).
13. On UDP, as soon as the network comes back after an outage, the backlog of output is delivered immediately, without a new
    ssh connection; while there is no response, the client probes every 100 ms for the first 10 minutes and once a second
    after that.
14. On UDP, switching networks (Wi-Fi to wired and back, roaming, an address change after waking from sleep) needs no
    reconnect: when the client notices its outbound address has changed it switches socket and sends immediately, and the
    daemon follows the source address of the latest valid packet; replaying old packets cannot pull the channel to another
    address.
15. When UDP has been silent for 15 seconds, the client starts an ssh connection attempt in parallel (the interval then
    doubles, up to 2 minutes); when the daemon has restarted and does not recognise the channel, the client immediately
    reconnects over ssh instead.
16. When using ssh only: a ping every 3 seconds, 10 seconds without any message counts as disconnected, and reconnection is
    retried at intervals starting at 0.5 seconds and doubling up to 10 seconds, until connected or the user disconnects.
17. Disconnect notices: in Ferry (`FERRY_TERMINAL` non-empty), once the remote side has not answered for about 1.5
    seconds the status bar at the top of the pane turns red, and turns back to connected after recovery, with no notice
    written into the session output; in other terminals, a line “连接中断，正在重连…（按 Ctrl-^ 再按 . 可断开）”
    (Connection lost, reconnecting… (press Ctrl-^ then . to disconnect)) is printed, and after recovery a line
    “已重新连接。” (Reconnected.); these lines are not written inside full-screen programs (alternate screen). On UDP
    the 1.5 seconds count from when an answer was due: from the last output when output was streaming, from a
    keystroke that is not confirmed, and on an idle session from the next heartbeat (one every 3 seconds), so an idle
    session shows an outage 1.5 to 4.5 seconds after it began. An answer that is only late, or a single lost packet,
    shows nothing. During one outage the notice appears once and stays until something arrives.
18. When the link is losing packets (estimated loss rate above 1%, or a loss within the last 60 seconds), keystroke packets are
    sent a second time 15 ms later; Ctrl-C, Ctrl-\ and Ctrl-Z are always sent twice. Duplicate packets never duplicate input.
19. When Ctrl-C, Ctrl-\ or Ctrl-Z is pressed during heavy output and the client is still 24 KB or more behind, it jumps
    straight to the latest ~2 KB (starting at a line start); sequences in the skipped part that change terminal state
    (alternate screen, modes, character sets, final colours, title, shell integration sequences) still take effect, and
    full-screen programs are made to redraw. The skipped content remains in the session history (see 30).
20. When an online client (a message within 5 seconds) is more than 1 MB behind, the programs in the session are throttled
    (as they would be under ssh) instead of output being dropped; for 2 seconds after Ctrl-C there is no throttling, so the
    program can stop.
21. Predictive echo: when the round-trip time is at least 30 ms, typed printable characters are drawn at the cursor first
    (underlined), shown only after the first prediction in the same round has been confirmed, and all undone if a guess
    is wrong. Predictions are only made when the client is sure of the screen contents (after the screen was cleared, or on
    the alternate screen); there are no predictions on the normal screen (command blocks) in Ferry/Warp.
22. When UDP does not get through, the client shows a notice once in the session and records the host; the next time it
    connects to that host, before entering the session, it asks once whether to open the remote firewall (ufw, firewalld,
    iptables, the macOS application firewall, Windows Firewall; requires sudo or administrator rights on the remote). Once
    declined, it does not ask again; when UDP gets through, the record is removed, and if it stops getting through later it
    will ask again. `ferry-remote open-udp DESTINATION` can open it by hand at any time.

### Multiple devices

23. The same session can be connected to by several devices and several clients at once: all see the same output, and input
    from any client is sent into the session. “已连接” (Connected) in the session list only counts clients with a message
    within the last 30 seconds.
24. A session has only one terminal size, set by the client that most recently attached, resized its window or typed (like
    tmux's `window-size latest`): when a client types and the session is not currently at its size, the session is first
    changed to its size and then the input is sent. Reports of 0 rows or 0 columns do not count.
25. When a client that supports `focus` (the iPhone client) comes to the foreground, the session is changed to its size even
    if the size has not changed and it has not typed yet.
26. When a new client attaches to an existing session that is running a full-screen program, the program is made to redraw.
27. In Ferry, clicking a session that is already open or connecting switches to that tab instead of opening a new one (a
    connecting tab holds this claim for at most 60 seconds).

### Output history

28. Each session retains its most recent output (10 MB by default, configurable from 1 to 1024 MB); anything beyond that is
    discarded from the oldest end.
29. A new attach (not a resume) replays the previous 256 KB of output by default (changeable with `--history BYTES`); when
    part of what is wanted has already been discarded, it starts from the earliest point still available.
30. Running `ferry-remote history` inside a session prints the cleaned history: shell integration messages, full-screen
    programs' screens, the output of earlier history runs, the echo and output of Ferry's initialisation script, background
    completion commands and queries to the terminal are removed; `--before-attach` prints only the part before the last new
    attach. For Windows sessions the history is first drawn on a screen model and then output as text.
31. By default the daemon masks secrets when storing output (API keys, all kinds of tokens, passwords in URLs, Authorization
    headers, etc., replaced by the same number of `*`), including secrets split across two reads; everything seen afterwards
    on attach, reconnect and history is the masked output. The host setting `redact_output = false` turns this off.
32. After Ferry restarts, tabs that were connected to a remote session before closing and had been opened from the remote
    hosts panel reconnect to the same session automatically once the host is confirmed online (waiting at most 90 seconds,
    configurable from 10 to 3600 seconds). If the host is offline or the wait times out, the tab stays in a local shell and it
    tries again on the next launch; it does not reconnect when the session no longer exists on the host, or when something
    has already been typed in the tab or a command is running. The setting “重启后重连” (Reconnect after restart) turns
    this off.
50. Right after attaching, and after the local terminal's size changes, the client holds the session's output back until it
    pauses for 400 ms (at most 3 seconds) and then writes it at once. A program that draws itself again from the start
    when its size changes (Claude Code prints its whole conversation again when the width changes) therefore shows its
    latest output straight away instead of scrolling the terminal through everything before it.

### Installing and upgrading the worker

33. The Ferry package ships workers for Linux x86_64/aarch64, macOS arm64/x86_64 and Windows x86_64. When the remote has no
    compatible worker, connecting to a session automatically installs the worker for the matching platform into
    `~/.ferry-remote/bin/`.
34. Version rules: a worker with a different protocol number (currently 3) is treated as absent; a remote worker older than
    the client is replaced when the local machine has a worker for that platform; one of the same version or newer is left
    alone, so any change to the worker code requires a version bump. When the local machine has no worker for that platform
    and the remote has no compatible worker either, an error is reported stating the remote's OS and architecture.
35. When the remote hosts panel checks a host, it installs or upgrades only if the setting “自动安装/升级 worker”
    (Automatically install/upgrade worker) is on (on by default); connecting to a session from the panel or the command line
    always installs or upgrades according to 34.
36. After an upgrade, an old daemon with no running sessions is stopped and replaced by the new one; an old daemon with
    running sessions keeps serving them, without interrupting the sessions. Between old and new clients and daemons, only
    capabilities supported by both sides are used. Daemons with different protocol numbers do not interfere with each other
    (each has its own runtime directory).

### Shell integration

37. Sessions created by Ferry load Ferry's shell integration as soon as the shell starts: bash, zsh and fish on Unix,
    PowerShell on Windows; the user's own startup files are read as usual, and fish saves history as usual. The session list
    marks which sessions were started this way.
38. When Ferry attaches to such a session it takes it over directly: there are command blocks, no initialisation commands are
    typed, and the block containing the connect command is hidden; when a command is running it is shown as a running block
    (with that command's output since it started), and nothing is typed into the session until it finishes. When other
    terminals attach to the same session, these integration messages are not in their output.
39. Sessions not started this way (created by an older worker or another client): if the shell is idle, Ferry initialises it
    after connecting, and the earlier output is shown after initialisation using `history --before-attach`; if a program is
    running, or it is PowerShell on Windows, it connects as an ordinary terminal (replaying the earlier output), and the
    “Warpify 子 shell” (Warpify subshell) prompt is not shown.

### Remote clipboard

40. When an image, or files copied in a file manager, are pasted into a pane connected to a ferry-remote session, the files are
    stored in the local clipboard folder and synced to the host's `~/.ferry-remote/clipboard/`, and what is pasted into the
    session is the files' absolute paths on the host; plain text is pasted as usual. On Linux, it only counts as copied files
    when every line is a `file://` address.
41. When the shell is idle the paths are filled into the input box; when a program is running, the paths are typed into the
    session once the files have reached the host. A sync failure is reported once (not inside full-screen programs).
42. A single file over 20 MB is refused; the folder is capped at 50 MB, evicting least recently used first; pasting a file with
    the same content again reuses the existing file. Syncing transfers only the files the host is missing and deletes extras.
    The folder follows the signed-in account and is synced between that account's Ferry installations; switching accounts
    clears it first.

### Visitor records

43. A client reports its identity when attaching: a hash of the machine ID (the raw value never leaves the machine), host name,
    user name, whether it is running in Ferry, and its device ID if so. The daemon records it in `~/.ferry-remote/clients.json`;
    the same visitor is updated rather than added again, with at most 200 entries kept for 90 days. Old clients that do not
    report an identity (before 0.5.9) are not recorded.

### Windows hosts

44. Windows (x86_64) with the OpenSSH server installed can act as a remote host: checking the host recognises Windows and
    sshd's default shell (cmd.exe or PowerShell), runs the worker using that shell's syntax, and can install and upgrade the
    worker automatically. The session's shell is `FERRY_REMOTE_SHELL`, otherwise `pwsh.exe` on PATH, otherwise Windows
    PowerShell.
45. On a Windows host, the session keeps running after ssh disconnects; pressing Ctrl-C in the session stops the program; the
    session's output is in the right order (a command's output comes before “command finished”); ending the session ends all
    processes the session started, and the session counts as “运行中” (Running) whenever any child process is running in it.
46. When upgrading the worker on Windows, a running old version does not make the install fail or be falsely reported as
    failed; the old file is deleted during some later install once it is no longer running. On the first connection to a
    Windows host, cmd.exe's “sh not found” message is not shown in the terminal.

### Limits and settings

47. Each host allows at most 16 sessions by default (configurable from 1 to 256); when full, creating a new session reports
    `too many sessions (N)`, and existing sessions are unaffected.
48. Host settings live in `~/.ferry-remote/config.toml` (session limit, output retention, reclaim duration, UDP on/off and
    ports, redaction); every key may be omitted, and unrecognised values keep their defaults and are written to the daemon
    log. The daemon reads it only at startup, so changes wait until it restarts (`ferry-remote restart-daemon` stops it only
    when there are no running sessions). The UDP ports default to 60001–61000, and the environment variable
    `FERRY_REMOTE_UDP_PORTS` (a range, a single port or `off`) takes precedence over the file. Ferry's “远程会话” (Remote
    sessions) settings page can change these settings for the local machine acting as a host, and shows the daemon status
    and the session list; the client-side settings are the connection method, automatic worker install/upgrade, reconnect
    after restart, and the wait time.

### Errors

49. When the remote host cannot be reached, “无法连接到远程主机。” (Unable to connect to the remote host.) is reported; ssh's
    own error messages are shown as usual; on command-line errors the exit code is 255. When the daemon has not started
    within 5 seconds, an error is reported pointing to the remote `daemon.log`. Errors reported by the daemon during a
    connection are shown as a one-line notice and do not end the client.

## Open questions

- After an outage of 30 seconds or more, recovery on a weak network is about 1 second slower than mosh (0.9–1.8 seconds vs
  0.2–0.7 seconds); presumably the ssh reconnect that starts after 15 seconds of UDP silence has to finish first, and the
  in-progress ssh reconnect could be abandoned when UDP recovers.
- When using ssh only, switching networks takes 10–15 seconds (waiting for the ssh keepalive timeout); the outbound address
  could be watched as with UDP, reconnecting immediately when it changes.
- After the host's UDP ports are changed, `open-udp` still opens the default ports (it runs on the client and cannot read the
  remote config).
- “Automatically install/upgrade worker” only governs the panel's check; connecting to a session still installs or upgrades
  (35). Should it govern connecting too?
- Reconnect after restart (32) treats “ended sessions the host still remembers” as existing too, and starts a new shell under
  that name; should it only connect to running sessions?
- Cases of reconnect after restart not yet tested: the wait timing out, and text already typed in the tab before
  reconnecting. After reconnecting, the block title of the replayed history shows the local path; tabs that failed to
  reconnect and stayed in a local shell are still listed in the host's tab group.
- After ending a session from the panel, overlapping text is left at the bottom of the corresponding tab.
- Windows hosts: only connecting from Linux has been verified; the ARM64 Windows worker has not been compiled yet; PowerShell
  sessions started before 0.5.5 have no command blocks; the problem of old output being shown repeatedly after reconnecting
  to the same session several times should be solved, but has not been specifically retested.
- Clients before 0.5.9 do not report an identity, so they do not appear in the visitor records.
