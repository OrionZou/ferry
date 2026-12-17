# ferry-remote — Tech spec

Chinese version: [tech.zh.md](tech.zh.md)

(A spec written after the fact, matching `crates/ferry_remote` 0.5.10, protocol number 3. Invariant numbers refer to `product.md`.)

## Current state

### Components

| Part | Location | Role |
|---|---|---|
| Command line | `crates/ferry_remote/src/main.rs` (`cli::run`) | Parses arguments and dispatches to the client, `proxy`, `daemon`, `list`/`status`/`config set`/`restart-daemon`/`kill`/`history`/`clipboard`/`clipboard-sync`/`send`/`devices`/`outbox`/`outbox-fetch`/`protocol-version`/`open-udp`/`install` |
| Client | `client.rs` (`Client`, `attach`) | Connecting, reconnecting, input resend, output resume, UDP switch-over, notices, clipboard sync; the `Transport`/`Frontend` interfaces let the iPhone client (`ios/FerryCore`) reuse the same logic |
| Local terminal | `local.rs` (`SshTransport`, `TerminalFrontend`), `terminal.rs` | Opens connections with the system `ssh`; raw mode, size, Windows console reads/writes; `link_state_sequence` reports the connection state to Ferry |
| Remote check and install | `remote.rs` (`bootstrap_command`, `probe`, `parse_probe`, `ensure_worker`, `install`, `worker_command`, `run_to_completion`) | One ssh does the check + starts the proxy; the Windows check uses `powershell -EncodedCommand` |
| proxy | `proxy.rs` (`connect_or_start_daemon`, `replace_outdated_daemon`, `detach`) | Run on the remote by ssh; starts the daemon (replacing an old version if needed) and forwards in both directions between the ssh channel and the daemon's socket |
| Daemon | `daemon.rs` (`run`, `serve_connection`, `session_for`, `serve_attach`, `send_stream`, `pump_output`, `wait_for_exit`, `kill_session`, `reclaim_detached`, `exit_when_idle`, `ClientSizes`) | Holds the sessions' PTYs and output logs; serves attach, list, history and end-session |
| Local IPC | `ipc.rs` | Unix: `run-v3/daemon.sock` (0700 directory); Windows: a TCP port listening on loopback only, with the port and a random key written to `run-v3/daemon.port`; a connection sends the key first and the daemon replies with a 1-byte acknowledgement |
| PTY | `pty.rs` (Unix, login shell), `pty_windows.rs` + `conpty.rs` (ConPTY, job object, bundled Windows Terminal build of conpty) | Starts the shell; `FERRY_REMOTE_SESSION` is written into the session environment |
| Output log | `output_log.rs` (`OutputLog`) | Ring buffer keeping the most recent N MB, read by absolute byte offset; remembers state sequences from the discarded part; masks secrets when storing (`secret_redact`, 4 KB look-back) |
| History cleaning | `history.rs` (`clean`, `render_drawn`) | Used by `ferry-remote history` |
| Shell integration | `integration.rs` (`Shell`, `write_startup`, `Tracker`) | Embeds the scripts from `app/assets/bundled/bootstrap/` and writes them to the runtime directory per version; tracks integration messages for takeover |
| UDP | `datagram.rs` (packet format, encryption, `RttEstimator`), `udp_server.rs` (`UdpServer`, `Channel`), `udp_client.rs` (`UdpLink`) | See "Transport" |
| Ctrl-C skip | `skip.rs` (`plan`, `is_interrupt`) | See invariant 19 |
| Predictive echo | `screen.rs` (screen model), `predict.rs` (`Predictor`) | See invariant 21 |
| Firewall | `firewall.rs` | `udp-blocked` record, `open-udp` scripts (ufw/firewalld/iptables/macOS/Windows) |
| Clipboard | `clipboard.rs` (`take_requests`, `sync_to_host`, `run_sync_server`, `host_paths`) | See invariants 40–42 |
| Identity and visitors | `identity.rs` (`client_identity`, `hash_machine_id`), `visitors.rs` (`record`) | See invariant 43 |
| Host settings | `config.rs` (`Config`, `load`, `parse`, `to_toml`) | A hand-written simple TOML parser (the worker does not pull in a toml library) |
| Packet tracing | `trace.rs` | Client: `FERRY_REMOTE_TRACE=file`; remote: create a `trace` file under `run-v3/` and the daemon writes `trace.log` |

On the Ferry side:

- `crates/remote_hosts/src/command.rs`: `validate_session_name`, `worker_list_args` (`--list --json --batch [--install]`),
  `worker_kill_args`, `worker_attach_command`, `remote_history_command`; `probe.rs`: parses the output of `--list --json` and classifies ssh errors.
- `app/src/remote_hosts/mod.rs`: the `RemoteHosts` model, `check_host` (60-second timeout), `session_attach` (decides between "take over/initialise" and
  "ordinary terminal", and whether to run history afterwards), `worker_path` (the `ferry-remote` in the package, in the same directory as the app); `view.rs` is the panel.
- `is_ferry_remote_attach` in `app/src/terminal/warpify/settings.rs`: recognises that the command running in the terminal is an "attach to session" command (excluding
  `--list`, `install`, `history`, etc.), and accordingly treats it as a subshell (in `app/src/terminal/view.rs`: initialise after the link is up,
  clear the ssh block on takeover, don't show the Warpify banner).
- `app/src/terminal/model/ansi`: parses `OSC 6973` (`link=up|down|off`, `adopt=ID[;running]`), which drives the status bar at the top of the pane and takeover.
- `app/src/terminal/view.rs`: `reattach_remote_session` / `try_remote_reattach` (invariant 32), `is_attached_or_attaching_to`
  (invariant 27), `paste_files_into_remote_session`; snapshot field `terminal_panes.remote_session` (`app/src/persistence/sqlite.rs`).
- `app/src/terminal/remote_clipboard.rs`, `remote_clipboard_sync.rs`: the local clipboard folder and syncing between accounts.
- `app/src/settings/remote_sessions.rs` (client settings), `app/src/settings_view/remote_sessions_page.rs` (settings page; host settings are read and written through the local
  `ferry-remote status` / `config set` / `restart-daemon`).
- Shells started by Ferry carry `FERRY_TERMINAL=1` and `FERRY_DEVICE_ID` (`app/src/terminal/local_tty/`).

## Design

### Data flow

```mermaid
sequenceDiagram
    participant C as Client (ferry-remote)
    participant S as ssh / sshd
    participant P as proxy (remote)
    participant D as Daemon (remote)
    C->>S: ssh DEST '<bootstrap script>'
    S->>P: Same-version worker found: echo FSW-PROXY; exec proxy
    P->>D: Connect to run-v3 (start/replace the daemon if needed)
    C->>D: Hello{version:3, Attach{session, client_id, resume_output_offset, features, client}}
    D-->>C: Attached{output_offset, input_received, features, udp?, integration?}
    D-->>C: Output{offset, data} ...
    C->>D: Input{offset, data} / Resize / Ping / OutputAck
    Note over C,D: When udp is offered: ssh is closed once UDP gets a reply
```

When no same-version worker is found, bootstrap prints the check results and exits (`FSW-PROBE … FSW-SESSIONS … FSW-END`); the client
runs `ensure_worker` (install/upgrade) based on the result of `parse_probe`, then opens a second ssh to run the proxy. When there is no output at all and ssh did not exit with 255,
the host is not POSIX, and the Windows check is run instead. The remote command is spelled for sshd's shell (`worker_command`: for cmd `"path" proxy`,
for PowerShell `& 'path' proxy`).

### Frames and messages (`protocol.rs`)

- Frame: 4-byte little-endian length + 1-byte type + payload; at most 4 MB, with output split into 64 KB chunks. The `Input`/`Output` payload is an 8-byte little-endian offset + raw bytes;
  the rest are JSON (`OutputAck`, `Skipped` and `EchoAck` are fixed-length binary).
- Requests: `Attach`, `List`, `History{session, max_bytes, before_attach}`, `Kill`, `Info` (old daemons don't know `Info` and simply disconnect).
- Offsets: output uses the session's absolute byte offset; input uses "byte count per client_id". The daemon's `Session::write_input` drops the part already received,
  and writes under the `input_received` lock, so the same piece of input arriving over both ssh and UDP is written only once (invariant 12). `client_id` is generated randomly once per client process.
- Capability negotiation: `AttachRequest.features` ⊆ {`flow`, `skip`, `echo`, `udp`, `integration`, `focus`}; the daemon answers with the supported subset per `agreed_features`;
  `udp` is removed when there is no UDP server. The protocol number is still 3, and all new fields carry `#[serde(default)]`, so old peers can parse them.
- `flow`: the client sends `OutputAck` every 50 ms or every 16 KB; on ssh, the window of unacknowledged output is the amount that can be delivered in 0.5 seconds, at least 32 KB.
- Resume: when `resume_output_offset` is set, output resumes from there; otherwise it replays per `history_bytes` (or from the start point of an integration takeover), and `fresh_attach_offset`
  records where the new attach happened, for `history --before-attach`. When the requested position has been discarded from the log, `truncated = true` and it starts from the earliest point still available.

### Transport

**ssh**: `SshTransport` in `local.rs` uses `ServerAliveInterval=3`, `ServerAliveCountMax=3`; `ConnectTimeout=5` for the first connection,
10 after that. The client pings every 3 seconds, 10 seconds of silence counts as disconnected, and the reconnect interval starts at 0.5 seconds and doubles up to 10 seconds; an attempt in progress is abandoned if it hasn't connected within 20 seconds.

**UDP** (`datagram.rs`):

- Packet: `channel id u32 LE | sequence 48-bit LE | ChaCha20-Poly1305(body) + 16-byte tag`; the 10-byte header is also authenticated; nonce = direction + sequence,
  each side numbers its own packets, and nonces are never reused. Packets are at most 1200 bytes, segment payloads at most 1080 bytes, and input at most 1000 bytes per packet.
- Setup: the daemon gives the port, channel id and a 32-byte key (base64, sent over ssh) in `Attached.udp`. The port defaults to the first free one in 60001–61000
  (`UdpServer::start`). If the client receives no valid reply within 5 seconds it gives up on UDP (`UDP_SETUP_LIMIT`) and records it as blocked (`firewall::note_blocked`).
- Address migration: the daemon only lets a valid packet with a sequence number greater than any seen before change the reply address; the client checks its outbound address every 100 ms and switches socket when it changes,
  and while there is no response it switches socket every 10 seconds (in case the NAT has forgotten the mapping).
- Reliability: output is sent as `[start, end)` segments, which the client reassembles out of order and deduplicates, with at most 16 SACK ranges; segments are deflated first (only used if smaller).
  RTO = srtt + 4·rttvar, clamped to 40 ms–1 s, with no exponential backoff. Congestion window 4–4096 packets (initially 16), with queueing judged from the minimum of the last few RTTs,
  and sending paced by RTT/window.
- Outage recovery: while silent, the client probes every 100 ms for the first 10 minutes and every second after that; during the first 2 seconds of client silence the daemon proactively resends every 100 ms, and after that only replies to
  the client (so ARP retries don't drag recovery out to seconds); after 700 ms or more of silence, as soon as it hears from the client it immediately resends all unacknowledged output.
- Silence (`UdpLink::silence`, which the notice after 1.5 seconds, the socket switch after 10 and the ssh fallback after 15 all go by): it starts when the client asked and
  got no answer within the RTO, or with the last packet of output that was arriving steadily (less than 0.5 seconds apart) and stopped for several of its intervals; it
  lasts until any packet arrives. The client asks with every packet that wants a reply or carries input; when it has heard nothing for 3 seconds and has asked
  nothing, it sends a heartbeat. Silence is not counted from the last packet heard on an idle link: that made the wait for the next heartbeat count, so the notice showed
  as soon as a heartbeat's answer was a few tens of milliseconds late.
- Repeats under loss: when the estimated loss rate > 1% or there was a loss within 60 seconds, each keystroke packet is sent once more after 15 ms; interrupt keys are always repeated. Packets the other side deliberately repeated are not acknowledged.
- When the daemon doesn't recognise a channel (it has restarted) it replies with a special plaintext packet (sequence = maximum value), and the client immediately reconnects over ssh. At most 256 channels;
  ones never connected are reclaimed after 2 minutes, silent ones after 7 days; after a session ends this is still reported for 30 seconds.
- Fallback: once UDP is established, if it is silent for 15 seconds the client starts an ssh connection in parallel (`SSH_FALLBACK_AFTER`, doubling up to 120 seconds).

### Daemon and sessions

- Startup: the proxy takes the `run-v3/daemon.lock` file lock, so only one proxy starts the daemon; on Unix `setsid` detaches it from ssh, on Windows
  `DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB` (no new process group), and the daemon calls `SetConsoleCtrlHandler(NULL, FALSE)` to restore Ctrl-C.
  If it isn't listening within 5 seconds an error is reported (pointing to `daemon.log`).
- Output: `pump_output` reads the PTY → `OutputLog::push` → wakes each subscriber; while there is an online `flow` client more than 1 MB behind, reading the PTY is paused,
  except for 2 seconds after an interrupt key (invariant 20).
- Size: `ClientSizes` records the size each client_id last reported; `resize` takes effect immediately, and `write_input` changes the size back to the typist's before writing
  (invariant 24). An increase in the `focus` counter on UDP is treated as a size report (invariant 25). When a new client attaches to a busy session, the row count is first decreased by one and then restored, triggering a redraw (invariant 26).
- Ending: `wait_for_exit` waits for the shell to exit, closes the terminal after 200 ms, and moves the log into "ended sessions" (32, 7 days). `kill_session` first hangs up
  (on Windows, ends the job), waits 3 seconds per round, and reports an error after two rounds. `reclaim_detached` checks sessions with nobody connected every 5 seconds.
- Integration takeover: `integration::Tracker` watches the output for `InitShell`/`Bootstrapped`/`Precmd`/`Preexec` (DCS for bash/zsh/fish, OSC for PowerShell,
  because ConPTY drops DCS). On a new Ferry attach it replies with `IntegrationReplay{session_id, replay, running}`; the client first writes
  `OSC 6973;adopt=ID[;running]` and then the replay, and output starts from the start of the running command or from the end.
- Version replacement: the proxy asks the daemon its version with `Info`; if it is older than itself and has no running sessions, it ends it and starts a new one (`replace_outdated_daemon`);
  old daemons with sessions are kept.

### Remote storage locations (`~` is `%USERPROFILE%` on Windows)

| Path | Contents |
|---|---|
| `~/.ferry-remote/` (0700) | The worker's root directory |
| `~/.ferry-remote/bin/ferry-remote[.exe]` | The installed worker; uploads are written to `.upload.<pid>` first and then renamed. On Windows the old version is renamed to `*.<pid>.old` and deleted later |
| `~/.ferry-remote/bin/conpty-<version>/` | Windows: the bundled `conpty.dll` and `<arch>/OpenConsole.exe`, written once per version |
| `~/.ferry-remote/run-v3/` (0700) | The daemon for this protocol version: `daemon.sock` or `daemon.port`, `daemon.lock`, `daemon.log`, `trace`/`trace.log`, `integration-{bash,fish,pwsh}-<version>.*` and `integration-zsh-<version>/` |
| `~/.ferry-remote/config.toml` | Host settings (invariant 48), via `config set` or edited by hand |
| `~/.ferry-remote/clients.json` | Visitor records (invariant 43) |
| `~/.ferry-remote/clipboard/` | Clipboard mirror (invariants 40–42) |
| `~/.ferry-remote/outbox/` | Files sent to Ferry with `send`, waiting to be fetched (see [the inbox spec](../inbox/tech.md)) |
| `~/.ferry-remote/udp-blocked` on the client machine | Hosts where UDP is blocked, and the "already asked" marker (invariant 22) |

### Versions and upgrades

- `ferry-remote protocol-version` outputs `<protocol> <version>`. The check script looks in turn for `~/.ferry-remote/bin/ferry-remote`, PATH,
  `/opt/ferry/ferry-remote` and macOS's `Ferry.app`, and takes the first one with the same protocol number.
- `bootstrap_command` runs `exec proxy` directly only when `"<protocol> <version>"` is exactly the same; otherwise `ensure_worker`: if there is a compatible worker and it is not
  "older, with a binary for that platform available locally", it is used directly; otherwise it installs. `is_older_version` compares `major.minor.patch` numerically.
- Order for finding each platform's worker locally (`local_binary_for`): when the platform is the same, itself; otherwise `$FERRY_REMOTE_BINARIES`, `ferry-remote-binaries/<os>-<arch>/`
  in the same directory, and on macOS `../Resources/ferry-remote-binaries/`. Packaging is generated by `script/build_ferry_remote_binaries`;
  macOS and Windows workers can only be compiled on their own systems, and are passed in through `FERRY_REMOTE_EXTRA_BINARIES` when packaging for other platforms.
- Windows upload: PowerShell reads redirected stdin by itself (binary reads get stuck at about 132 KB), so base64 is sent in 76-character lines and read in through `$input`;
  the install script ends with `exit 0`, so that failing to delete the `.old` file is not falsely reported as a failure.
- Whether the Ferry panel passes `--install` when checking is decided by the setting `AutoInstallRemoteWorker`; the attach path (`SshTransport::prepare_worker`) always runs
  `ensure_worker`.

## Testing and validation

Unit tests: `cargo nextest run -p ferry_remote -p remote_hosts`; app-side ones with `-p warp` plus a filter. Manual validation uses a disposable Docker SSH host
(the fixture of the `ferry-remote-e2e` skill in the repo), and weak networks use `script/weaknet_bench/run` (T0–T8, see `docs/ferry-remote-weaknet.md`).
In the table below, `fr::` is short for `ferry_remote::`.

| Invariant | How it is validated |
|---|---|
| 1 | `remote_hosts::command::tests::session_names`; manual: create a session with a new name, reattach with an existing name |
| 2 | Weak-network benchmark T7 (reattach after killing the client); manual: reattach after disconnecting ssh / killing the client, and the program is still running |
| 3 | `fr::remote::tests::reads_the_configured_remote_command`, `fr::remote::tests::ssh_commands_leave_out_the_configured_remote_command`; manual: `--cwd` with a nonexistent directory |
| 4 | Manual: `Ctrl-^ .` to disconnect, `Ctrl-^ Ctrl-^` |
| 5 | Manual: after `exit` the list shows it as ended; reattaching shows the old output and `session started again` |
| 6 | Manual: after attaching, `kill` the session from another end, drop the network and restore it, and the client reports the session has ended |
| 7 | `remote_hosts::command::tests::kill_args`; manual: “结束会话” (End session) in the panel, ending a nonexistent session |
| 8 | Manual: start the daemon with `FERRY_REMOTE_RECLAIM_AFTER_SECS=30`, disconnect and wait; with no sessions the daemon exits after 60 seconds |
| 9 | `fr::remote::tests::reads_a_probe_with_a_worker_and_sessions`, `fr::remote::tests::reads_a_probe_without_a_worker`, `fr::remote::tests::probe_script_has_no_single_quotes`; `FERRY_REMOTE_TRACE` confirms there is only one ssh when versions match |
| 10 | Weak-network benchmark T0; manual: wrong key (fails immediately), connecting with the network cable unplugged (retry notice) |
| 11 | `remote_hosts::command::tests::worker_commands_for_an_alias` (`--no-udp`), `fr::config::tests::ports_off_turns_udp_off`; manual: stays on ssh when the remote blocks UDP |
| 12 | `fr::udp_client::tests::puts_segments_back_in_order`, `fr::udp_client::tests::drops_what_it_already_has`, `fr::datagram::tests::bodies_round_trip`, `fr::protocol::tests::messages_round_trip`; weak-network benchmark T3 (keystrokes during an outage arrive exactly once) |
| 13 | Weak-network benchmark T3 (UDP group) |
| 14 | `fr::datagram::tests::sealed_packets_open_only_with_the_key_and_direction`; weak-network benchmark T4 |
| 15 | `fr::datagram::tests::unknown_channel_replies_are_recognised`; manual: `restart-daemon`/kill the daemon while connected |
| 16 | Weak-network benchmark T3/T4 (SSH-only group) |
| 17 | `fr::terminal::tests::link_state_sequences_are_private_oscs`, `warp::terminal::model::ansi::tests::parse_ferry_remote_link_state`; `fr::udp_client::tests` (`a_heartbeat_answered_a_little_late_is_not_silence`, `silence_counts_from_the_question_that_got_no_answer`, `silence_lasts_until_something_arrives`, `output_that_stops_short_is_silence_from_its_last_packet`); manual: drop the network in Ferry and watch the status bar, watch the notice lines in an ordinary terminal (idle and while output streams, on the Docker host with `netem loss 100%`), and leave a session idle for minutes on a Mac client and on a poor link: no notice |
| 18 | `fr::udp_client::tests::a_repeat_just_after_the_ack_is_not_acknowledged_again`; weak-network benchmark T1/T2 (P3/P4) |
| 19 | `fr::skip::tests::little_output_is_not_skipped`, `fr::skip::tests::skips_to_a_line_near_the_end`, `fr::skip::tests::keeps_state_but_not_drawing`, `fr::skip::tests::notices_the_alternate_screen`, `fr::skip::tests::never_cuts_inside_a_sequence`, `fr::skip::tests::interrupt_keys`, `fr::skip::tests::skips_what_the_log_dropped_keeping_its_state`, `fr::udp_server::tests::small_skips_are_one_segment`, `fr::udp_server::tests::large_skips_are_split_in_order`, `fr::udp_client::tests::skips_count_as_one_piece`; weak-network benchmark T5 |
| 20 | Weak-network benchmark T8 (all 5000 lines complete); manual: Ctrl-C stops `yes` flooding the screen |
| 21 | `fr::predict::tests::shows_predictions_once_one_was_right`, `fr::predict::tests::takes_back_wrong_predictions`, `fr::predict::tests::does_not_predict_without_reason`, `fr::screen::tests::*`; weak-network benchmark T1 |
| 22 | `fr::firewall::tests::reads_the_result_line`, `fr::firewall::tests::the_relay_shows_prompts_and_keeps_results_back`, `fr::firewall::tests::the_scripts_have_no_single_quotes_where_the_shell_would_see_them`; manual: enable ufw on the Docker host |
| 23 | Manual: two terminals attach to the same session and see each other's input and output; the connected count in the list |
| 24 | `fr::daemon::tests::reported_size_is_taken`, `fr::daemon::tests::typing_client_gets_its_size_back`, `fr::daemon::tests::client_without_a_size_changes_nothing` |
| 25 | Manual: bring the iPhone client to the foreground |
| 26 | Manual: open `htop`/`vim` in the session and attach anew from another end |
| 27 | Manual: click the same session twice in a row in the panel |
| 28 | `fr::output_log::tests::keeps_the_most_recent_bytes`, `fr::output_log::tests::reads_ranges`, `fr::output_log::tests::remembers_state_changes_of_dropped_output`, `fr::config::tests::reads_every_setting` |
| 29 | Manual: compare `--history 0` with the default; attach anew after the output exceeds the retained amount |
| 30 | `fr::history::tests::*` (e.g. `drops_shell_integration_hooks`, `drops_full_screen_programs`, `drops_earlier_history_and_setup_lines`, `drops_questions_to_the_terminal`, `output_drawn_from_the_top_after_each_reset_is_put_together`), `fr::screen::tests::output_drawn_by_position_renders_as_text`, `remote_hosts::command::tests::history_command` |
| 31 | `fr::output_log::tests::masks_secrets_as_output_is_kept`, `fr::output_log::tests::masks_secrets_split_between_reads`, `fr::output_log::tests::keeps_offsets_when_masking_after_eviction`, `fr::output_log::tests::keeps_secrets_without_a_redactor`, `fr::config::tests::redacts_output_unless_turned_off` |
| 32 | `warp::persistence::sqlite::tests::test_sqlite_round_trips_tab_groups` (`remote_session` snapshot); manual: restart Ferry (host online/offline/session deleted/tab has input) |
| 33 | `fr::remote::tests::platform_keys`, `fr::remote::tests::windows_platform_keys`, `fr::remote::tests::platforms`, `fr::remote::tests::binaries_for_other_platforms_come_from_the_binaries_dir`; manual: attach to a fresh Docker host |
| 34 | `fr::protocol::tests::versions`, `remote_hosts::probe::tests::a_host_without_a_usable_worker_cannot_connect`; manual: attach after placing an older/newer worker on the remote |
| 35 | `remote_hosts::command::tests::worker_commands_for_an_alias` (`--install`); manual: check the host with the setting turned off |
| 36 | `fr::protocol::tests::attach_messages_from_older_peers_still_parse`; manual: attach with the new version while an old daemon has sessions, and the sessions are kept; with no sessions it is replaced (`ferry-remote status`) |
| 37 | `fr::integration::tests::bash_zsh_and_fish_are_supported`, `fr::integration::tests::the_script_is_put_together_as_ferry_does`, `fr::integration::tests::the_zsh_and_fish_scripts_are_put_together_as_ferry_does`, `fr::integration::tests::the_powershell_startup_says_who_it_is_then_loads_the_integration`, `fr::integration::tests::startup_files_are_written_once_per_version` |
| 38 | `fr::integration::tests::follows_the_shell_through_its_messages`, `fr::integration::tests::messages_split_across_reads_are_found`, `fr::integration::tests::powershell_messages_are_followed_too`, `fr::integration::tests::an_idle_shell_is_replayed_with_its_prompt`, `fr::integration::tests::other_terminals_get_the_output_without_the_messages`, `warp::terminal::warpify::settings::tests::ferry_remote_attach_opens_a_subshell`; manual: Ferry attaches while a program such as `claude` is running |
| 39 | `fr::history::tests::drops_the_echoed_setup_script`, `fr::history::tests::drops_what_the_setup_printed_until_it_is_complete`; manual: create a session in an ordinary terminal (not Ferry), then attach from Ferry (shell idle / program running) |
| 40 | `warp::terminal::remote_clipboard::tests::text_pastes_as_text`, `warp::terminal::remote_clipboard::tests::an_image_goes_into_the_folder_once`, `warp::terminal::remote_clipboard::tests::names_can_be_typed_unquoted`, `fr::clipboard::tests::types_the_paths_on_the_host`, `fr::clipboard::tests::takes_ferry_requests_out_of_the_input` |
| 41 | Manual: paste an image once while the shell is idle and once while `cat` is running |
| 42 | `warp::terminal::remote_clipboard::tests::too_large_files_are_refused`, `warp::terminal::remote_clipboard::tests::the_least_recently_used_go_first`, `fr::clipboard::tests::mirrors_the_folder_and_sends_only_what_changed`, `fr::clipboard::tests::only_plain_names_are_clipboard_files` |
| 43 | `fr::visitors::tests::the_same_visitor_is_updated_not_added_again`, `fr::visitors::tests::visitors_are_told_apart_by_installation_machine_or_host`, `fr::visitors::tests::old_visitors_are_forgotten`, `fr::identity::tests::hashes_are_stable_short_and_hide_the_id`, `warp::remote_hosts::tests::visitors_become_rows_of_this_device` |
| 44 | `fr::remote::tests::reads_a_windows_probe`, `fr::remote::tests::worker_commands_for_each_remote_shell`, `fr::remote::tests::powershell_commands_show_no_progress`, `remote_hosts::command::tests::powershell_commands_run_quoted_programs_with_the_call_operator`; manual: Windows host |
| 45 | Manual (Windows host): reattach after disconnecting, Ctrl-C stops `ping -t`, command block order, no leftover processes after ending the session |
| 46 | Manual (Windows host): upgrade the worker while the daemon has sessions; the install succeeds and new connections use the new version |
| 47 | Manual: create a second session after setting `max_sessions = 1` |
| 48 | `fr::config::tests::defaults_when_empty`, `fr::config::tests::reads_every_setting`, `fr::config::tests::round_trips_its_own_text`, `fr::config::tests::bad_values_keep_their_defaults`, `fr::config::tests::ports_off_turns_udp_off`, `fr::cli::tests::sessions_table_lines_up` (in the binary) |
| 49 | `remote_hosts::probe::tests::ssh_errors_are_classified`, `remote_hosts::probe::tests::output_that_is_not_a_listing_is_unexpected`; manual: connect to a nonexistent host |
| 50 | `fr::client::tests::*` (`OutputHold`: `releases_once_output_pauses`, `releases_after_the_limit_while_output_keeps_coming`); manual: in headless Ferry, attach from a terminal of another size to a session whose program reprints ~1 MB of wide, colored text on SIGWINCH, over a 50 ms / 8 Mbit/s link: screenshots show nothing, then the end, with no scrolling in between |

Note: when testing new code against a Windows host, a same-version worker is not replaced, so first end the remote daemon and confirm the old `ferry-remote.exe` has been deleted; Ctrl-C clears the console
input buffer, so in tests wait for the prompt after pressing Ctrl-C before typing; strip CSI/OSC and `\r` before parsing ConPTY output. Win32-OpenSSH's `ssh.exe` does not exit when stdout is a pipe and there is no
console, so all one-shot ssh calls must go through `remote::run_to_completion` (on Windows stdout is written to a temporary file).

## Risks and follow-ups

- **Slice underflow in the UDP send thread**: when `Channel` in `udp_server.rs` takes the next segment, it slices `data` with `frontier - start`; when `start` is greater than `frontier`
  (e.g. after a skip or a log discard) this underflows and panics, which has appeared in logs (`range start index 18446744073709547419`). It should use saturating subtraction or not look
  when `start >= frontier`, and a test should be added.
- **Recovery after a long outage about 1 second slower**, **ssh-only network switch 10–15 seconds**: see the open questions in product.md; the former could abandon the in-progress ssh fallback when UDP recovers,
  the latter could have the ssh transport watch the outbound address as well.
- **Protocol evolution**: the protocol number is fixed at 3, with compatibility through `features` and `serde(default)`. Incompatible changes must bump the protocol number; the new daemon will use a new `run-v<N>`
  directory, and old sessions stay on the old daemon until they end. In that case Ferry cannot see the old sessions, and the list needs to point this out.
- **Old daemons with sessions are not upgraded**: sessions that never end keep running an old daemon indefinitely, and new features (such as redaction and visitor records) do not apply to them; `ferry-remote status`
  shows the version, and the settings page could point this out.
- **Worker version number**: any change to the worker code must bump the version in `crates/ferry_remote/Cargo.toml`, otherwise hosts that already have the same version installed won't be updated.
- **`open-udp` uses the default ports**: it can't read the host's custom ports; it could read `config.toml` on the remote first.
- **The auto-install setting only governs checks**: to make "turning off auto-install" also prevent installing on attach, `ensure_worker` needs a switch, passed through in `worker_attach_command`.
- **Reconnect after restart treats ended sessions as existing**: `was_set_up_before` in `session_attach` comes from the list, and the list includes ended sessions; it could look only at sessions that haven't ended.
- **Windows**: the ARM64 worker is not compiled (`platform_key` already supports `windows-aarch64`); Mac/Windows as clients connecting to a Windows host have not been tested.
