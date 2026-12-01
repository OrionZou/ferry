#!/usr/bin/env python3
"""Programs the weak-network benchmark runs on the remote side of a terminal link.

Each one draws at fixed rows so the driver can read its state off the rendered screen. Row 1
is left free for mosh's "last contact" banner. Standard library only: it runs on the server.

    probe.py keyecho   echo each key at the cursor (row 4) and its count (row 6), like an editor
    probe.py ack       answer key number n with "ACK n" (row 5), which no client can predict
    probe.py ticker    "TICK id seq time" every 100 ms (row 3), keys received so far (row 4)
    probe.py idle      draw nothing, read and drop input
    probe.py flood     print lines as fast as possible until Ctrl-C, then "FLOODSTOP"
    probe.py lines N   print N numbered lines, then "LINES-DONE"
"""
import os
import random
import select
import signal
import sys
import termios
import time
import tty


def out(text):
    data = text.encode()
    while data:
        written = os.write(1, data)
        data = data[written:]


def at(row, col=1):
    return f"\x1b[{row};{col}H"


def raw_mode():
    tty.setraw(0)


def read_keys(timeout=None):
    ready, _, _ = select.select([0], [], [], timeout)
    if not ready:
        return ""
    data = os.read(0, 4096)
    if not data:
        sys.exit(0)
    return data.decode(errors="replace")


def keyecho():
    raw_mode()
    out("\x1b[2J" + at(3) + "READY keyecho" + at(4))
    count = 0
    while True:
        for key in read_keys():
            if count % 60 == 0:
                out(at(4) + "\x1b[K")
            count += 1
            # Echo at the cursor, as an editor would, then the count elsewhere.
            out(key + "\x1b7" + at(6) + f"N={count:06d}" + "\x1b8")


def ack():
    raw_mode()
    out("\x1b[2J" + at(3) + "READY ack")
    count = 0
    while True:
        for _ in read_keys():
            count += 1
            out(at(5) + f"ACK {count:06d}")


def ticker():
    raw_mode()
    ident = f"{random.getrandbits(32):08x}"
    out("\x1b[2J" + at(2) + "READY ticker")
    received = ""
    seq = 0
    next_tick = time.monotonic()
    while True:
        now = time.monotonic()
        if now >= next_tick:
            seq += 1
            stamp = time.monotonic_ns() // 1000
            out(at(3) + f"TICK {ident} {seq:07d} {stamp}\x1b[K")
            next_tick += 0.1
            if next_tick < now:
                next_tick = now + 0.1
        keys = read_keys(max(0.0, next_tick - time.monotonic()))
        if keys:
            received += keys
            out(at(4) + f"RX {len(received):05d} {received[-40:]}\x1b[K")


def idle():
    raw_mode()
    out("\x1b[2J" + at(3) + "READY idle")
    while True:
        read_keys()


def flood():
    stop = []
    signal.signal(signal.SIGINT, lambda *_: stop.append(True))
    filler = "x" * 60
    count = 0
    while not stop:
        chunk = "".join(f"F{count + i:09d} {filler}\n" for i in range(100))
        count += 100
        try:
            out(chunk)
        except InterruptedError:
            pass
    out(f"\nFLOODSTOP-{count}\n")
    while True:
        time.sleep(3600)


def lines(total):
    filler = "y" * 40
    for start in range(0, total, 100):
        out("".join(f"L{n:05d} {filler}\r\n" for n in range(start + 1, min(total, start + 100) + 1)))
    out("LINES-DONE\r\n")
    while True:
        time.sleep(3600)


def main():
    mode = sys.argv[1]
    if mode == "keyecho":
        keyecho()
    elif mode == "ack":
        ack()
    elif mode == "ticker":
        ticker()
    elif mode == "idle":
        idle()
    elif mode == "flood":
        flood()
    elif mode == "lines":
        lines(int(sys.argv[2]))
    else:
        sys.exit(f"unknown mode {mode}")


if __name__ == "__main__":
    try:
        main()
    finally:
        try:
            termios.tcsetattr(0, termios.TCSANOW, termios.tcgetattr(0))
        except termios.error:
            pass
