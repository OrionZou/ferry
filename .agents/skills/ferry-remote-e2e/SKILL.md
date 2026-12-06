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
.agents/skills/ferry-remote-e2e/fixture/start "$T" demo-host 2222   # T: a scratch directory
export HOME_T="$T/home"
HOME=$HOME_T ssh demo-host true        # works: key auth as `tester` (password ferry-test-pw)
docker rm -f demo-host                 # when done
```

`start` builds the image `ferry-test-host` (Ubuntu 24.04, sshd, sudo, ufw/firewalld/iptables),
makes a key, and writes `Host demo-host` into `$T/home/.ferry/ssh_config` (what Ferry's remote
hosts panel reads) and `$T/home/.ssh/config`. Ports are bound to 127.0.0.1 only.

## Without the UI: the ferry-remote CLI

Build the worker (`cargo build -p ferry_remote`, or `script/build_ferry_remote_binaries DIR` for
the static Linux builds that get installed on hosts) and drive it directly:

```bash
FR=target/debug/ferry-remote
HOME=$HOME_T $FR install -F $HOME_T/.ssh/config demo-host        # puts the worker on the host
HOME=$HOME_T $FR --list --json -F $HOME_T/.ssh/config demo-host
HOME=$HOME_T $FR -F $HOME_T/.ssh/config demo-host work           # attach (Ctrl-^ . detaches)
HOME=$HOME_T $FR --kill work -F $HOME_T/.ssh/config demo-host
```

Attaching needs a terminal; script it with `script -qfc '...' /dev/null` or from a pty in a test.
On the host, `ferry-remote status`, `list --json` and `history --session NAME` show the daemon's
view (`docker exec -i demo-host su - tester -c '~/.ferry-remote/bin/ferry-remote status'`).

## With the UI

Run Ferry headlessly with `HOME=$HOME_T` (see the `ferry-headless-ui` skill; keep it offline,
remote hosts in ssh_config don't need the account). The remote hosts panel lists `demo-host`;
connect, type, close the window, start again: the tab should reconnect to the same session.

## Network conditions

The container has `NET_ADMIN`:

```bash
docker exec demo-host tc qdisc add dev eth0 root netem delay 150ms loss 5%   # weak network
docker exec demo-host tc qdisc del dev eth0 root
docker pause demo-host; sleep 40; docker unpause demo-host                    # outage
docker exec demo-host iptables -A INPUT -p udp -j DROP                        # UDP blocked
```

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
