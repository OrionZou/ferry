---
name: ferry-remote-e2e
description: Test ferry-remote and Ferry's remote hosts end to end against a disposable Docker SSH host - sessions, reconnects, worker install/upgrade, weak networks, firewalls - plus the pitfalls of Windows hosts. Use when changing crates/ferry_remote, crates/remote_hosts or app/src/remote_hosts, or verifying a remote-session bug fix.
---

# ferry-remote end-to-end tests

Unit tests (`cargo test -p ferry_remote -p remote_hosts`) cover protocol and command building.
Anything about real SSH, daemons, reconnecting or installing needs a real host. Use the
disposable Docker host below, never the user's own machines, unless they ask.
Behaviour to check is listed in `specs/ferry/ferry-remote/product.md`.

## A disposable host

```bash
F=.agents/skills/ferry-remote-e2e/fixture
$F/start "$T" demo-host 2222 60001     # T: a short scratch path; ssh port; first of 10 UDP ports
H=$T/home
HOME=$H ssh -F $H/.ssh/config demo-host true   # always pass -F (see below)
docker rm -f demo-host                 # when done
```

`start` builds the image `ferry-test-host` (Ubuntu 24.04, sshd, sudo, ufw/firewalld/iptables;
the first build takes a few minutes), makes a key, and writes `Host demo-host` into
`$T/home/.ferry/ssh_config` (what Ferry's remote hosts panel reads) and `$T/home/.ssh/config`.

- ssh finds `~/.ssh/config` through the passwd entry, not `$HOME`, so `HOME=$H ssh demo-host`
  alone fails to resolve the name: pass `-F $H/.ssh/config` to ssh and to ferry-remote.
- Logins use the key. The user `tester` also has the password `ferry-test-pw`, for sudo and for
  testing password logins.
- Ports are bound to 127.0.0.1 only. The 10 UDP ports are published under the same numbers and
  the host's ferry-remote is configured to use only them, so the UDP transport really works.
  Fixtures running at the same time need different ssh ports and UDP ranges.

## Without the UI: the ferry-remote CLI

Use a worker binary: `cargo build -p ferry_remote` for code you are changing, or an already built
static one (`target/ferry-release/<version>/workers/linux-x86_64/ferry-remote` after a release
build, or `script/build_ferry_remote_binaries DIR`). `install` copies the binary that runs it to
`~/.ferry-remote/bin/ferry-remote` on the host.

```bash
FR=target/debug/ferry-remote
HOME=$H $FR install -F $H/.ssh/config demo-host                  # puts the worker on the host
HOME=$H $FR --list --json -F $H/.ssh/config demo-host
HOME=$H $F/attach 4 'make test\r' 10 -- $FR -F $H/.ssh/config demo-host work
HOME=$H $FR --kill work -F $H/.ssh/config demo-host
```

- Attaching needs a terminal. `fixture/attach WAIT INPUT HOLD -- COMMAND...` runs it in a pty:
  reads for WAIT seconds, types INPUT (`\r` for Return), reads for HOLD seconds, detaches
  (Ctrl-^ then `.`, i.e. bytes `\x1e` `.`) and prints what the session showed. There is no other
  way to start a command in a session: attach, type, detach.
- On the host, `ferry-remote status`, `list --json` and `history --session NAME` show the daemon's
  view: `docker exec -i demo-host su - tester -c '~/.ferry-remote/bin/ferry-remote history --session work'`.
  History is raw terminal output with escape sequences and Ferry's OSC markers; use `grep -a`.
- `--kill` prints the session as JSON (`"exited":true`, exit code 129 for the hang-up) and the
  session stays listed as exited: ended sessions are remembered (spec invariants 5 and 7).

## The inbox (`ferry-remote send`)

`fixture/inbox-check [SCRATCH]` runs the inbox's end-to-end checks (specs/ferry/inbox) on a
host of its own (ports 2241, 60101–60110): sending inside and outside sessions, queueing until a
device attaches, two devices and `--to`, the size limits, a fetch cut halfway, expiry, and being
kept from the daemon and the outbox as in an agent's sandbox. It uses
`target/debug/ferry-remote` and plays Ferry by setting `FERRY_DEVICE_ID` and `FERRY_INBOX_DIR`.
It prints `passed: N, failed: M`.

## With the UI

Run Ferry headlessly with `HOME=$H` (see the `ferry-headless-ui` skill; keep it offline,
remote hosts in ssh_config don't need the account). The remote hosts panel lists `demo-host`;
connect, type, close the window, start again: the tab should reconnect to the same session.

## Network conditions

The container has `NET_ADMIN`:

```bash
docker exec demo-host tc qdisc add dev eth0 root netem delay 150ms loss 5%   # weak network
docker exec demo-host tc qdisc add dev eth0 root netem loss 100%             # outage, host alive
docker exec demo-host tc qdisc del dev eth0 root                             # back to normal
docker exec demo-host iptables -A INPUT -p udp -j DROP                        # UDP blocked
docker pause demo-host; sleep 40; docker unpause demo-host                    # host frozen
```

`docker pause` freezes every process, the session's programs too: it tests surviving a frozen host
(like a sleeping laptop as server), not a network outage. For "output produced during the outage
arrives once", use `netem loss 100%` while attached, then check the output for gaps and duplicates:
`grep -a -o 'tick [0-9]*' out | sort | uniq -d`.

For loss in the other direction too, add `iptables -m statistic --mode random --probability 0.05
-j DROP` on INPUT. Things to check: the session survives, output missed during the outage arrives
once, typing during reconnect isn't lost or doubled, SSH-only fallback when UDP is blocked.
Compare numbers with `docs/ferry-remote-weaknet.md` when changing the transport.

## Worker install and upgrade

- The app installs the worker it bundles when the host has none or an older **version**. Code
  changes without a version bump in `crates/ferry_remote/Cargo.toml` are not installed on hosts
  that already have that version.
- To test new worker code on a host that has the same version: end its sessions, stop the
  daemon, delete `~/.ferry-remote/bin/ferry-remote`, then connect again.
- Hosts that only had the old `ferry-ssh-worker` keep its sessions in `~/.ferry-ssh-worker/`;
  the new daemon doesn't see them.
- Unix socket paths have a length limit (`SUN_LEN`): use short scratch paths for fake HOMEs.

## Windows hosts

There is no disposable Windows host; test on a Windows machine only with the user's go-ahead.
Look first at what is there (`tasklist`, `ferry-remote.exe list --json`): with sessions of the
user's running, do not replace the worker. Afterwards put back what was there: the worker
(rename the old `ferry-remote.exe` aside before installing the test one, and remove the
`conpty-<version>` folder the test one wrote next to it), and the test visitors in
`clients.json`.

- Stop the daemon with `taskkill /F /IM ferry-remote.exe`, then make sure
  `~/.ferry-remote/bin/ferry-remote.exe` is really gone before installing again (the exe stays
  locked briefly after the process exits; otherwise the old version keeps running).
- The worker brings its own conpty.dll / OpenConsole.exe; the system ConPTY reorders output
  around OSC/DCS sequences.
- Ctrl-C clears the console's input buffer: wait for the prompt before typing again.
- Win32-OpenSSH's ssh.exe never exits while its stdout is a pipe and there's no console; one-shot
  ssh calls from Ferry must go through `ferry_remote::remote::run_to_completion`.
- PowerShell reads redirected stdin itself and stalls on large binary input; installs send
  base64 lines read through `$input`.

## Windows as the client

To attach from a Windows machine to the Docker host here (with the Windows `ferry-remote.exe` in
a console, or from Ferry there: see the Windows section of the `ferry-headless-ui` skill), give
the Windows machine a way in over SSH:

```bash
ssh -f -N -o ExitOnForwardFailure=yes -R 2222:127.0.0.1:2222 <windows>   # the fixture's port, on Windows' own 127.0.0.1
scp $T/id_test <windows>:<folder>/id_test
ssh <windows> 'icacls %USERPROFILE%\<folder>\id_test /inheritance:r /grant:r <user>:F'   # ssh refuses a key others can read
```

and write a `Host` entry on Windows with `HostName 127.0.0.1`, the port, `User tester`,
`IdentityFile C:/Users/<user>/<folder>/id_test`, `IdentitiesOnly yes`, `StrictHostKeyChecking no`
and `UserKnownHostsFile NUL`. The tunnel carries TCP only: add `udp = false` to the host's
`~/.ferry-remote/config.toml` before its first session, or the client waits for UDP that cannot
arrive and then says it is blocked.

- The Windows client needs a real console. Started from SSH it has none; start it on the desktop
  (a scheduled task with `/IT` running a `.cmd` file) or in Ferry.
- A `ferry-remote.exe` started inside a ferry-remote session on the same Windows machine hangs
  while checking the host: not a way around the missing console.

