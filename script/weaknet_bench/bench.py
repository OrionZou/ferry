#!/usr/bin/env python3
"""Weak-network benchmark: ferry-remote against mosh.

Run it through ./run, which puts it in a rootless user + network namespace. Every job gets its
own pair of network namespaces (client, server) joined by a veth pair shaped with tc netem, its
own unprivileged sshd and its own remote HOME, so jobs can run in parallel without touching the
host's network, sshd or home directory.

    bench.py orchestrate --plan reduced --out DIR --work DIR
    bench.py job SPEC_JSON          (started by orchestrate)
"""
import argparse
import fcntl
import getpass
import json
import os
import pty
import random
import re
import select
import shutil
import signal
import struct
import subprocess
import sys
import termios
import time
import traceback
from pathlib import Path

import pyte

HERE = Path(__file__).resolve().parent
SERVER_IP = "10.9.0.2"
CLIENT_IPS = ["10.9.0.1", "10.9.0.3"]
SSH_PORT = 2222
COLS, ROWS = 100, 30
# How long a single key may wait for its answer before the test gives up.
STALL_LIMIT = 180
USER = getpass.getuser()
NESTED_USER = ["unshare", "--user", "--map-user=1000", "--map-group=1000", "--"]
# The clients compared: ferry-remote over UDP (F) and kept on SSH with --no-udp (FS), mosh
# with its default prediction (M) and without prediction (M0, key echo only).
FERRY_GROUPS = ("F", "FS")
GROUPS = ["F", "FS", "M"]

# netem settings, applied to each direction (so delay is half the round trip, and loss and
# rate apply both ways). `rate` keeps netem from reordering packets when there is jitter.
PROFILES = {
    "P0": {"desc": "LAN: 1 ms RTT", "delay": "delay 0.5ms", "loss": "", "rate": "", "rtt": 0.001},
    "P3": {
        "desc": "weak 4G: 300 ms RTT, ±50 ms jitter, 2% loss each way, 1 Mbit/s",
        "delay": "delay 150ms 25ms distribution normal",
        "loss": "loss 2%",
        "rate": "rate 1mbit",
        "rtt": 0.3,
    },
    "P4": {
        "desc": "bad Wi-Fi: 100 ms RTT, ±30 ms jitter, ~11% bursty loss each way, 5 Mbit/s",
        "delay": "delay 50ms 15ms distribution normal",
        # Gilbert model: 5% chance to enter the bad state, 40% to leave it; the bad state
        # drops everything. About 11% loss in bursts of 2.5 packets on average.
        "loss": "loss gemodel 5% 40%",
        "rate": "rate 5mbit",
        "rtt": 0.1,
    },
}


def netem_args(profile, loss=None):
    parts = [profile["delay"], profile["loss"] if loss is None else loss, profile["rate"]]
    return " ".join(part for part in parts if part).split()


def run(cmd, check=True, **kwargs):
    return subprocess.run(cmd, check=check, capture_output=True, text=True, **kwargs)


def now_us():
    return time.monotonic_ns() // 1000


# ---------------------------------------------------------------------------------------------
# Network and server setup


class Link:
    """A client namespace and a server namespace joined by a shaped veth pair."""

    def __init__(self, name, profile):
        self.client_ns = f"{name}c"
        self.server_ns = f"{name}s"
        self.profile = profile
        self.client_ip = CLIENT_IPS[0]
        run(["ip", "netns", "add", self.client_ns])
        run(["ip", "netns", "add", self.server_ns])
        run(["ip", "link", "add", "va", "netns", self.client_ns, "type", "veth",
             "peer", "name", "vb", "netns", self.server_ns])
        for ns, dev, ip in [(self.client_ns, "va", self.client_ip), (self.server_ns, "vb", SERVER_IP)]:
            run(["ip", "-n", ns, "addr", "add", f"{ip}/24", "dev", dev])
            run(["ip", "-n", ns, "link", "set", dev, "up"])
            run(["ip", "-n", ns, "link", "set", "lo", "up"])
            run(["tc", "-n", ns, "qdisc", "add", "dev", dev, "root", "netem", *netem_args(profile)])
        # Otherwise deleting the client's old address also deletes the new one beside it.
        run(["ip", "netns", "exec", self.client_ns, "sysctl", "-qw",
             "net.ipv4.conf.va.promote_secondaries=1"])

    def set_loss(self, loss=None):
        for ns, dev in [(self.client_ns, "va"), (self.server_ns, "vb")]:
            run(["tc", "-n", ns, "qdisc", "change", "dev", dev, "root", "netem",
                 *netem_args(self.profile, loss)])

    def outage(self, down):
        self.set_loss("loss 100%" if down else None)

    def move_client(self):
        """Gives the client a new address and drops the old one, as when changing networks."""
        old = self.client_ip
        new = CLIENT_IPS[1] if old == CLIENT_IPS[0] else CLIENT_IPS[0]
        run(["ip", "-n", self.client_ns, "addr", "add", f"{new}/24", "dev", "va"])
        run(["ip", "-n", self.client_ns, "addr", "del", f"{old}/24", "dev", "va"])
        self.client_ip = new

    def wire_bytes(self):
        """Bytes the client sent and received on the link."""
        stats = json.loads(run(["ip", "-n", self.client_ns, "-j", "-s", "link", "show", "va"]).stdout)
        s = stats[0]["stats64"]
        return s["tx"]["bytes"], s["rx"]["bytes"]

    def teardown(self):
        for ns in [self.client_ns, self.server_ns]:
            pids = run(["ip", "netns", "pids", ns], check=False).stdout.split()
            for pid in pids:
                try:
                    os.kill(int(pid), signal.SIGKILL)
                except (ProcessLookupError, ValueError):
                    pass
        time.sleep(0.2)
        for ns in [self.client_ns, self.server_ns]:
            run(["ip", "netns", "del", ns], check=False)


def start_sshd(link, job_dir, work):
    home = job_dir / "home"
    (home / ".ssh").mkdir(parents=True)
    shutil.copy(work / "clientkey.pub", home / ".ssh" / "authorized_keys")
    worker_dir = home / ".ferry-remote" / "bin"
    worker_dir.mkdir(parents=True)
    if os.environ.get("WEAKNET_TRACE"):
        run_dir = home / ".ferry-remote" / "run-v3"
        run_dir.mkdir(parents=True)
        (run_dir / "trace").touch()
    shutil.copy(work / "ferry-remote", worker_dir / "ferry-remote")
    config = job_dir / "sshd_config"
    config.write_text(
        f"Port {SSH_PORT}\nListenAddress {SERVER_IP}\nHostKey {work}/hostkey\n"
        "PasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\n"
        f"AuthorizedKeysFile {home}/.ssh/authorized_keys\nStrictModes no\n"
        f"PidFile {job_dir}/sshd.pid\nPrintMotd no\nPrintLastLog no\n"
    )
    log = job_dir / "sshd.log"
    # Unprivileged sshd (no privilege separation) as the mapped user, with the job's HOME
    # mounted over the user's home in a mount namespace of its own.
    inner = " ".join(NESTED_USER) + f" /usr/sbin/sshd -D -f {config} -E {log}"
    proc = subprocess.Popen(
        ["ip", "netns", "exec", link.server_ns, "unshare", "-m", "sh", "-c",
         f"mount --bind {home} /home/{USER} && exec {inner}"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if log.exists() and "Server listening" in log.read_text():
            return proc
        time.sleep(0.05)
    raise RuntimeError(f"sshd did not start: {log.read_text() if log.exists() else 'no log'}")


def write_ssh_wrapper(job_dir, work):
    wrapper = job_dir / "ssh"
    wrapper.write_text(
        "#!/bin/bash\n"
        "# ssh for the test link. sshd here cannot allocate a pty, so -t/-tt are dropped: both\n"
        "# clients only run a startup command through ssh, never an interactive pty.\n"
        "args=()\n"
        'for a in "$@"; do [[ "$a" == -t || "$a" == -tt ]] || args+=("$a"); done\n'
        f"exec ssh -F /dev/null -i {work}/clientkey -o IdentitiesOnly=yes "
        "-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR "
        f'-o BatchMode=yes -p {SSH_PORT} -T "${{args[@]}}"\n'
    )
    wrapper.chmod(0o755)
    return wrapper


# ---------------------------------------------------------------------------------------------
# A client in a pty, with its screen rendered by pyte


class Term:
    def __init__(self, argv, link, job_dir, render=True, history=0):
        self.render = render
        # The client's raw output, kept for checking what happened (not for floods).
        self.capture = open(job_dir / f"term-{time.monotonic_ns()}.raw", "wb") if render else None
        if history:
            self.screen = pyte.HistoryScreen(COLS, ROWS, history=history)
        else:
            self.screen = pyte.Screen(COLS, ROWS)
        self.stream = pyte.ByteStream(self.screen)
        self.raw_tail = b""
        self.raw_total = 0
        self.dead = False
        master, slave = pty.openpty()
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
        env = {
            "PATH": "/usr/local/bin:/usr/bin:/bin",
            "HOME": str(job_dir / "client-home"),
            "LANG": "C.UTF-8",
            "TERM": "xterm-256color",
        }
        Path(env["HOME"]).mkdir(exist_ok=True)
        if os.environ.get("WEAKNET_TRACE"):
            # ferry-remote's packet traces, client and daemon (see its trace module).
            env["FERRY_REMOTE_TRACE"] = str(job_dir / f"client-trace-{time.monotonic_ns()}.log")

        def make_controlling():
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.proc = subprocess.Popen(
            ["ip", "netns", "exec", link.client_ns, *NESTED_USER, *argv],
            stdin=slave, stdout=slave, stderr=slave, env=env,
            start_new_session=True, preexec_fn=make_controlling,
        )
        os.close(slave)
        self.master = master

    def pump(self, timeout):
        if self.dead:
            time.sleep(timeout)
            return
        ready, _, _ = select.select([self.master], [], [], max(0.0, timeout))
        if not ready:
            return
        try:
            data = os.read(self.master, 1 << 16)
        except OSError:
            data = b""
        if not data:
            self.dead = True
            return
        self.raw_total += len(data)
        if self.capture is not None and self.render:
            self.capture.write(data)
        self.raw_tail = (self.raw_tail + data)[-4096:]
        if self.render:
            self.stream.feed(data)

    def wait_for(self, predicate, timeout):
        """Returns the time `predicate` became true, or None after `timeout` seconds."""
        deadline = time.monotonic() + timeout
        while True:
            if predicate():
                return time.monotonic()
            remaining = deadline - time.monotonic()
            if remaining <= 0 or self.dead:
                return None
            self.pump(min(remaining, 0.05))

    def idle(self, seconds):
        deadline = time.monotonic() + seconds
        while (remaining := deadline - time.monotonic()) > 0:
            self.pump(min(remaining, 0.05))

    def send(self, data):
        if isinstance(data, str):
            data = data.encode()
        os.write(self.master, data)
        return time.monotonic()

    def row(self, index):
        return self.screen.display[index]

    def has_text(self, text):
        return any(text in line for line in self.screen.display)

    def has_prompt(self):
        return any(line.rstrip().endswith("$") for line in self.screen.display)

    def all_lines(self):
        lines = []
        if isinstance(self.screen, pyte.HistoryScreen):
            for line in self.screen.history.top:
                lines.append("".join(line[x].data for x in range(COLS)))
        return lines + list(self.screen.display)

    def kill(self):
        try:
            os.killpg(self.proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        self.proc.wait()
        if self.capture is not None:
            self.capture.close()
        try:
            os.close(self.master)
        except OSError:
            pass
        self.dead = True


# ---------------------------------------------------------------------------------------------
# Tests


class Job:
    def __init__(self, spec, work, out):
        self.spec = spec
        self.work = Path(work)
        self.out = Path(out)
        self.profile = PROFILES[spec["profile"]]
        self.group = spec["group"]
        self.job_dir = self.work / "jobs" / spec["id"]
        self.job_dir.mkdir(parents=True)
        self.link = Link(f"j{spec['index']}", self.profile)
        self.sshd = start_sshd(self.link, self.job_dir, self.work)
        self.ssh = write_ssh_wrapper(self.job_dir, self.work)
        self.sessions = 0
        self.pcap = None
        if os.environ.get("WEAKNET_PCAP"):
            # Packets on the client's side of the link, for looking into a run.
            self.pcap = subprocess.Popen(
                ["ip", "netns", "exec", self.link.client_ns, "tcpdump", "-Z", "root", "-i", "va", "-n", "-U",
                 "-w", str(self.job_dir / "client.pcap")],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.probe = self.work / "probe.py"
        self.events = []
        self.connect_failures = 0

    def log(self, message):
        self.events.append(f"{time.monotonic():.3f} {message}")

    def client_argv(self, session=None):
        target = f"{USER}@{SERVER_IP}"
        if self.group in FERRY_GROUPS:
            if session is None:
                self.sessions += 1
                session = f"s{self.sessions}"
            udp = ["--no-udp"] if self.group == "FS" else []
            return [str(self.work / "ferry-remote"), "--ssh", str(self.ssh), *udp, target, session]
        predict = "never" if self.group == "M0" else "adaptive"
        return ["mosh", "--experimental-remote-ip=local", f"--ssh={self.ssh}",
                f"--predict={predict}", target]

    def spawn(self, session=None, render=True, history=0):
        return Term(self.client_argv(session), self.link, self.job_dir, render, history)

    def connect(self, session=None, render=True, history=0, attempts=3):
        """Starts a client and waits for the shell prompt, trying again when the connection
        fails. Failed attempts are counted in `self.connect_failures`."""
        for attempt in range(attempts):
            term = self.spawn(session, render, history)
            if term.wait_for(term.has_prompt, 120) is not None:
                return term
            self.connect_failures += 1
            self.log(f"connection attempt {attempt + 1} failed: {term.screen.display[:3]}")
            term.kill()
            time.sleep(2)
        raise RuntimeError(f"could not connect in {attempts} attempts")

    def start_probe(self, term, mode, ready: str | None = "READY", timeout=90):
        if term.wait_for(term.has_prompt, timeout) is None:
            raise RuntimeError(f"no shell prompt: {term.screen.display}")
        term.send(f"exec python3 {self.probe} {mode}\r")
        if ready and term.wait_for(lambda: term.has_text(ready), 60) is None:
            raise RuntimeError(f"probe {mode} not ready: {term.screen.display}")

    def gap(self):
        base = max(0.2, 2 * self.profile["rtt"])
        return random.uniform(0.5, 1.5) * base

    # T0: connection time
    def t0(self, n):
        trials = []
        for _ in range(n):
            start = time.monotonic()
            term = self.spawn()
            seen = term.wait_for(term.has_prompt, 120)
            trials.append({"connect_s": None if seen is None else seen - start})
            term.kill()
            time.sleep(1)
        return trials

    # T1: key echo latency in an editor-like program
    def t1(self, n):
        term = self.connect()
        self.start_probe(term, "keyecho")
        trials = []
        letters = "abcdefghijklmnopqrstuvwxyz"
        for k in range(n):
            key = letters[k % 26]
            col = k % 60
            sent = term.send(key)
            def is_confirmed():
                return term.row(5).startswith(f"N={k + 1:06d}")

            # A client notice (such as ferry-remote's "connection lost") can move the
            # echo off the expected cell; it was still shown once the server confirmed it.
            shown = term.wait_for(
                lambda: term.screen.buffer[3][col].data == key or is_confirmed(), STALL_LIMIT)
            confirmed = term.wait_for(is_confirmed, STALL_LIMIT)
            trials.append({
                "shown_s": None if shown is None else shown - sent,
                "confirmed_s": None if confirmed is None else confirmed - sent,
            })
            if confirmed is None:
                self.log(f"key {k} not confirmed; giving up")
                break
            term.idle(self.gap())
        term.kill()
        return trials

    # T2: round trip of an answer that cannot be predicted
    def t2(self, n):
        term = self.connect()
        self.start_probe(term, "ack")
        trials = []
        for k in range(n):
            sent = term.send("x")
            seen = term.wait_for(lambda: term.row(4).startswith(f"ACK {k + 1:06d}"), STALL_LIMIT)
            trials.append({"rtt_s": None if seen is None else seen - sent})
            if seen is None:
                self.log(f"ack {k} not seen; giving up")
                break
            term.idle(self.gap())
        term.kill()
        return trials

    def latest_tick(self, term):
        match = re.search(r"TICK (\w+) (\d+) (\d+)", term.row(2))
        return (match.group(1), int(match.group(3))) if match else (None, 0)

    def fresh_tick_after(self, term, stamp_us):
        return lambda: self.latest_tick(term)[1] > stamp_us

    def received(self, term):
        match = re.search(r"RX (\d+) (\S*)", term.row(3))
        return (int(match.group(1)), match.group(2)) if match else (0, "")

    # T3: recovery after an outage of `seconds`; keys typed meanwhile must arrive exactly once
    def t3(self, n, seconds):
        term = self.connect()
        self.start_probe(term, "ticker")
        trials = []
        typed = ""
        for trial in range(n):
            if term.wait_for(self.fresh_tick_after(term, now_us() - 1_000_000), 60) is None:
                self.log(f"trial {trial}: ticker not live before the outage")
            self.link.outage(True)
            down = time.monotonic()
            keys = 5
            for j in range(keys):
                term.idle(max(0.0, down + seconds * (j + 1) / (keys + 1) - time.monotonic()))
                key = "0123456789"[len(typed) % 10]
                typed += key
                term.send(key)
            term.idle(max(0.0, down + seconds - time.monotonic()))
            self.link.outage(False)
            up = time.monotonic()
            self.log(f"link up at wall ms {int(time.time() * 1000) % 100_000_000}")
            up_us = now_us()
            seen = term.wait_for(self.fresh_tick_after(term, up_us), 180)
            got = term.wait_for(lambda: self.received(term)[0] >= len(typed), 60)
            # The count and the keys are on one line, which a client that passes output on
            # as it comes (ferry-remote) may show half redrawn for a moment while it catches
            # up after a long outage: give the line time to settle before judging the keys.
            if got is not None:
                term.wait_for(lambda: typed.endswith(self.received(term)[1]), 5)
            count, tail = self.received(term)
            trials.append({
                "recovery_s": None if seen is None else seen - up,
                "keys_sent": len(typed),
                "keys_received": count,
                "keys_ok": got is not None and count == len(typed) and typed.endswith(tail),
            })
            term.idle(3)
        term.kill()
        return trials

    # T4: recovery after the client's address changes
    def t4(self, n):
        term = self.connect()
        self.start_probe(term, "ticker")
        trials = []
        for trial in range(n):
            if term.wait_for(self.fresh_tick_after(term, now_us() - 1_000_000), 120) is None:
                self.log(f"trial {trial}: ticker not live before the move")
            self.link.move_client()
            moved = time.monotonic()
            self.log(f"moved at wall ms {int(time.time() * 1000) % 100_000_000}")
            seen = term.wait_for(self.fresh_tick_after(term, now_us()), 180)
            trials.append({"recovery_s": None if seen is None else seen - moved})
            term.idle(5)
        term.kill()
        return trials

    # T5: Ctrl-C during an output flood
    def t5(self, n):
        trials = []
        render = self.group not in FERRY_GROUPS
        flood_line = re.compile(r"F\d{9} x")
        for _ in range(n):
            term = self.connect()
            self.start_probe(term, "flood", ready=None)
            # ferry-remote passes every byte on: rendering them all would slow the reader
            # down, so look for the markers in the raw output instead.
            term.render = render
            if render:
                started = term.wait_for(
                    lambda: any(flood_line.search(line) for line in term.screen.display), 60)
            else:
                started = term.wait_for(lambda: flood_line.search(term.raw_tail.decode(errors="replace")), 60)
            if started is None:
                raise RuntimeError("flood did not start")
            term.idle(2)
            _, rx0 = self.link.wire_bytes()
            sent = term.send(b"\x03")
            self.log(f"ctrl-c at wall ms {int(time.time() * 1000) % 100_000_000}")
            if render:
                stopped = term.wait_for(lambda: term.has_text("FLOODSTOP"), 120)
            else:
                stopped = term.wait_for(lambda: b"FLOODSTOP" in term.raw_tail, 120)
            _, rx1 = self.link.wire_bytes()
            trials.append({
                "interrupt_s": None if stopped is None else stopped - sent,
                "rx_bytes_after_ctrl_c": rx1 - rx0,
                "client_output_bytes": term.raw_total,
            })
            term.kill()
            time.sleep(1)
        return trials

    # T6: bytes on the wire while idle and while typing
    def t6(self, n):
        trials = []
        for _ in range(n):
            term = self.connect()
            self.start_probe(term, "keyecho")
            term.idle(5)
            tx0, rx0 = self.link.wire_bytes()
            term.idle(60)
            tx1, rx1 = self.link.wire_bytes()
            for k in range(100):
                term.send("abcdefghijklmnopqrstuvwxyz"[k % 26])
                term.idle(0.3)
            term.idle(5)
            tx2, rx2 = self.link.wire_bytes()
            trials.append({
                "idle_60s_bytes": (tx1 - tx0) + (rx1 - rx0),
                "typing_100_keys_bytes": (tx2 - tx1) + (rx2 - rx1),
            })
            term.kill()
        return trials

    # T7: does the session survive the client being killed?
    def t7(self, n):
        trials = []
        for _ in range(n):
            self.sessions += 1
            session = f"keep{self.sessions}"
            term = self.connect(session)
            self.start_probe(term, "ticker")
            term.wait_for(lambda: self.latest_tick(term)[0] is not None, 30)
            ident = self.latest_tick(term)[0]
            term.kill()
            start = time.monotonic()
            again = self.spawn(session)
            back = again.wait_for(lambda: self.latest_tick(again)[0] == ident, 30)
            trials.append({"survived": back is not None,
                           "restore_s": None if back is None else back - start})
            again.kill()
        return trials

    # T8: how much of a 5000-line output the client ends up with
    def t8(self, n):
        trials = []
        total = 5000
        for _ in range(n):
            term = self.connect(history=20000)
            self.start_probe(term, f"lines {total}", ready=None)
            done = term.wait_for(lambda: term.has_text("LINES-DONE"), 180)
            term.idle(2)
            numbers = set()
            for line in term.all_lines():
                match = re.match(r"L(\d{5}) y{40}", line)
                if match:
                    numbers.add(int(match.group(1)))
            trials.append({"done": done is not None, "lines_kept": len(numbers),
                           "lines_total": total})
            term.kill()
        return trials

    def run(self):
        test = self.spec["test"]
        n = self.spec["n"]
        if test == "T3":
            return self.t3(n, self.spec["outage_s"])
        return getattr(self, test.lower())(n)

    def close(self):
        if self.pcap is not None:
            self.pcap.terminate()
            self.pcap.wait()
        self.sshd.kill()
        self.link.teardown()


def job_main(spec_json):
    spec = json.loads(spec_json)
    result = dict(spec)
    result["started"] = time.time()
    job = None
    try:
        job = Job(spec, spec["work"], spec["out"])
        result["trials"] = job.run()
        result["connect_failures"] = job.connect_failures
    except Exception:
        result["error"] = traceback.format_exc()
    finally:
        if job is not None:
            result["events"] = job.events
            try:
                job.close()
            except Exception:
                result.setdefault("error", traceback.format_exc())
    result["finished"] = time.time()
    path = Path(spec["out"]) / "jobs" / f"{spec['id']}.json"
    path.write_text(json.dumps(result, indent=1))


# ---------------------------------------------------------------------------------------------
# Plans and orchestration


def plan_reduced():
    """P0, P3 and P4 with half the design's trial counts."""
    phase_a, phase_b = [], []
    for profile in ["P0", "P3", "P4"]:
        for group in GROUPS:
            phase_a.append({"profile": profile, "group": group, "test": "T0", "n": 10})
            phase_a.append({"profile": profile, "group": group, "test": "T2", "n": 150})
            for seconds in [5, 30, 120]:
                phase_a.append({"profile": profile, "group": group, "test": "T3", "n": 8,
                                "outage_s": seconds})
            phase_a.append({"profile": profile, "group": group, "test": "T4", "n": 8})
            phase_a.append({"profile": profile, "group": group, "test": "T6", "n": 3})
            phase_a.append({"profile": profile, "group": group, "test": "T7", "n": 3})
            # Output floods load the CPU, so they run after the latency measurements.
            phase_b.append({"profile": profile, "group": group, "test": "T5", "n": 5})
            phase_b.append({"profile": profile, "group": group, "test": "T8", "n": 3})
        for group in [*GROUPS, "M0"]:
            phase_a.append({"profile": profile, "group": group, "test": "T1", "n": 150})
    # Run alone at the end, to check that running in parallel did not skew the latencies.
    calibration = [{"profile": "P0", "group": group, "test": "T2", "n": 50, "calibration": True}
                   for group in GROUPS]
    return [phase_a, phase_b, calibration]


def plan_smoke():
    """Every test once or twice, to check the harness before a real run."""
    phase = []
    for group in GROUPS:
        for test, n in [("T0", 2), ("T1", 5), ("T2", 5), ("T4", 1), ("T6", 1), ("T7", 1),
                        ("T5", 1), ("T8", 1)]:
            phase.append({"profile": "P4", "group": group, "test": test, "n": n})
        phase.append({"profile": "P4", "group": group, "test": "T3", "n": 1, "outage_s": 15})
    phase.append({"profile": "P4", "group": "M0", "test": "T1", "n": 5})
    return [phase]


def plan_retry():
    """Smoke tests filtered by WEAKNET_TESTS / WEAKNET_GROUPS, on WEAKNET_PROFILE (default P4)."""
    tests = os.environ.get("WEAKNET_TESTS", "T4,T5").split(",")
    profile = os.environ.get("WEAKNET_PROFILE", "P4")
    groups = os.environ.get("WEAKNET_GROUPS", "F,FS,M,M0").split(",")
    outage = int(os.environ.get("WEAKNET_OUTAGE", "15"))
    n = os.environ.get("WEAKNET_N")
    return [[dict(spec, profile=profile, **({"outage_s": outage} if spec["test"] == "T3" else {}),
                  **({"n": int(n)} if n else {}))
             for spec in plan_smoke()[0]
             if spec["test"] in tests and spec["group"] in groups]]


def plan_rerun_p4_f():
    """ferry-remote's P4 jobs of the reduced plan that an earlier harness cut short."""
    return [[{"profile": "P4", "group": "F", "test": "T1", "n": 150},
             {"profile": "P4", "group": "F", "test": "T2", "n": 150},
             {"profile": "P4", "group": "F", "test": "T8", "n": 3}]]


PLANS = {"reduced": plan_reduced, "smoke": plan_smoke, "retry": plan_retry,
         "rerun-p4-f": plan_rerun_p4_f}


def orchestrate(args):
    out = Path(args.out)
    work = Path(args.work)
    (out / "jobs").mkdir(parents=True, exist_ok=True)
    work.mkdir(parents=True, exist_ok=True)
    # /run belongs to the real root; ip netns needs a writable /run/netns.
    run(["mount", "-t", "tmpfs", "-o", "mode=755", "none", "/run"])
    run(["mkdir", "-p", "/run/netns"])
    run(["ip", "netns", "add", "warmup"])
    run(["ip", "netns", "del", "warmup"])
    for name in ["hostkey", "clientkey"]:
        if not (work / name).exists():
            run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(work / name)])
    shutil.copy(args.worker, work / "ferry-remote")
    shutil.copy(HERE / "probe.py", work / "probe.py")

    versions = {
        "mosh": run(["mosh", "--version"]).stdout.splitlines()[0],
        "ferry-remote": run([str(work / "ferry-remote"), "--version"]).stdout.strip(),
        "kernel": os.uname().release,
        "tcp_congestion": Path("/proc/sys/net/ipv4/tcp_congestion_control").read_text().strip(),
        "commit": args.commit,
        "plan": args.plan,
        "profiles": {name: {"desc": p["desc"], "netem": " ".join(netem_args(p))}
                     for name, p in PROFILES.items()},
    }
    (out / "meta.json").write_text(json.dumps(versions, indent=1))

    phases = PLANS[args.plan]()
    index = 0
    for number, phase in enumerate(phases):
        print(f"phase {number}: {len(phase)} jobs", flush=True)
        procs = []
        for spec in phase:
            index += 1
            spec = dict(spec, index=index, work=str(work), out=str(out))
            extra = f"-{spec['outage_s']}s" if "outage_s" in spec else ""
            extra += "-calib" if spec.get("calibration") else ""
            spec["id"] = f"{spec['test']}{extra}-{spec['profile']}-{spec['group']}"
            log = open(out / "jobs" / f"{spec['id']}.log", "w")
            procs.append((spec["id"], subprocess.Popen(
                [sys.executable, __file__, "job", json.dumps(spec)], stdout=log, stderr=log)))
            # Calibration jobs run one at a time.
            if spec.get("calibration"):
                procs[-1][1].wait()
        for job_id, proc in procs:
            proc.wait()
            print(f"  done {job_id}", flush=True)


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="command", required=True)
    orch = sub.add_parser("orchestrate")
    orch.add_argument("--out", required=True)
    orch.add_argument("--work", required=True)
    orch.add_argument("--worker", required=True)
    orch.add_argument("--commit", default="")
    orch.add_argument("--plan", choices=sorted(PLANS), default="reduced")
    job = sub.add_parser("job")
    job.add_argument("spec")
    args = parser.parse_args()
    if args.command == "orchestrate":
        orchestrate(args)
    else:
        job_main(args.spec)


if __name__ == "__main__":
    main()
