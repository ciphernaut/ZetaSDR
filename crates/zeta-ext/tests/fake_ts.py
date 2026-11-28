"""Test stand-in for a DVB-T handler with a transport output (OnAir's `dvbt_decode` entry).

Usage: fake_ts --ts-port PORT [--ts-file PATH] [--burst-ms N] [--flag-every N] [--loop-step]

Prints the `locked` status line OnAir's DVB-T receiver prints, at once and again every 2 s,
and serves the transport stream file (default `modes/fixtures/tv-test.ts`) in a loop on
127.0.0.1 at PORT: each connection from the file's start, packet-aligned, unmarked (the reader
times the packets by their arrival).

Time runs on across the loops, as a broadcast's does. A loop lasts the file's duration as
ffprobe reads it (its streams' earliest start to their latest end: 4.010 s for the fixture,
whose picture is 4.000 s and sound 4.008 s), and pass n of the file has n of those added to
every PCR (adaptation field) and every PTS and DTS (PES header), modulo 2^33 as the fields
wrap; the continuity counters run on per PID across the loop point. Each pass goes out in that
duration, its bytes evenly. Without ffprobe a loop lasts the file's bytes at its PCR rate (the
bytes between its first and last PCR over the time between them: 4.055 s for the fixture,
which leaves a gap in its pictures and sound at each loop point).

With `--loop-step` a loop is the file again as it is, so its timestamps step back and its
counters jump there (a test of the receiver's restart), each pass at the file's PCR rate. With
`--burst-ms N` the packets due go every N ms at once (default 0: every 5 ms, as good as even);
with `--flag-every N` every Nth packet sent has its transport error indicator set (default 0:
none). One connection is served at a time, until a write to it fails; the next one starts the
file and the counts again. Its IQ input on stdin is read and dropped; at its end the program
exits 0.
"""

import json
import os
import socket
import subprocess
import sys
import threading
import time

PACKET = 188
FIXTURE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..",
                       "modes", "fixtures", "tv-test.ts")
EVEN_TICK_S = 0.005
STATUS_EVERY_S = 2.0
LOCKED = {"event": "dvbt.status", "locked": True, "lock": "locked", "bandwidth_hz": 8000000,
          "mode": "8K", "guard": "1/8", "constellation": "64-QAM", "code_rate": "3/4",
          "snr_db": 30.0}


def arg(args, flag, default=None):
    return args[args.index(flag) + 1] if flag in args else default


def pcr(packet):
    """The packet's PCR in 27 MHz ticks, or None."""
    if not packet[3] & 0x20 or packet[4] < 7 or not packet[5] & 0x10:
        return None
    b = packet[6:12]
    base = (b[0] << 25) | (b[1] << 17) | (b[2] << 9) | (b[3] << 1) | (b[4] >> 7)
    return base * 300 + (((b[4] & 1) << 8) | b[5])


PTS_WRAP = 1 << 33
NO_PES_HEADER = {0xBC, 0xBE, 0xBF, 0xF0, 0xF1, 0xFF, 0xF2, 0xF8}


def set_pcr(packet, offset_90k):
    """Adds `offset_90k` to the packet's PCR base, if it has a PCR."""
    if not packet[3] & 0x20 or packet[4] < 7 or not packet[5] & 0x10:
        return
    b = packet[6:12]
    base = (b[0] << 25) | (b[1] << 17) | (b[2] << 9) | (b[3] << 1) | (b[4] >> 7)
    base = (base + offset_90k) % PTS_WRAP
    packet[6] = (base >> 25) & 0xFF
    packet[7] = (base >> 17) & 0xFF
    packet[8] = (base >> 9) & 0xFF
    packet[9] = (base >> 1) & 0xFF
    packet[10] = ((base & 1) << 7) | (packet[10] & 0x7F)


def add_time(packet, at, offset_90k):
    """Adds `offset_90k` to the 33-bit time stamp of 5 bytes at `at`, keeping its prefix."""
    b = packet[at:at + 5]
    v = (((b[0] >> 1) & 7) << 30) | (b[1] << 22) | ((b[2] >> 1) << 15) | (b[3] << 7) | (b[4] >> 1)
    v = (v + offset_90k) % PTS_WRAP
    packet[at] = (b[0] & 0xF0) | (((v >> 30) & 7) << 1) | 1
    packet[at + 1] = (v >> 22) & 0xFF
    packet[at + 2] = (((v >> 15) & 0x7F) << 1) | 1
    packet[at + 3] = (v >> 7) & 0xFF
    packet[at + 4] = ((v & 0x7F) << 1) | 1


def set_pes_times(packet, offset_90k):
    """Adds `offset_90k` to the PTS and DTS of a PES header starting in the packet."""
    if not packet[1] & 0x40 or not packet[3] & 0x10:
        return
    at = 4 + (1 + packet[4] if packet[3] & 0x20 else 0)
    if at + 14 > PACKET or packet[at:at + 3] != b"\x00\x00\x01":
        return
    if packet[at + 3] in NO_PES_HEADER:
        return
    flags = packet[at + 7] >> 6
    if flags & 2:
        add_time(packet, at + 9, offset_90k)
    if flags == 3 and at + 19 <= PACKET:
        add_time(packet, at + 14, offset_90k)


class Continuity:
    """Rewrites the continuity counters, so that each PID's counter runs on across the loop."""

    def __init__(self):
        self.last = {}

    def __call__(self, packet):
        pid = ((packet[1] & 31) << 8) | packet[2]
        if pid == 0x1FFF:
            return
        payload = packet[3] & 0x10
        if pid not in self.last:
            self.last[pid] = packet[3] & 15
            return
        cc = (self.last[pid] + 1) & 15 if payload else self.last[pid]
        packet[3] = (packet[3] & 0xF0) | cc
        self.last[pid] = cc


def loop_90k(path, data):
    """One loop's duration in 90 kHz ticks: the file's as ffprobe reads it, else the file's
    bytes at its PCR rate."""
    try:
        probe = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration",
                                "-of", "csv=p=0", path], capture_output=True, text=True,
                               timeout=30)
        return round(float(probe.stdout.strip()) * 90000)
    except (OSError, ValueError, subprocess.SubprocessError):
        sys.stderr.write("fake_ts: no duration from ffprobe, a loop lasts the PCR's time\n")
    first = last = None
    pid = None
    for i in range(0, len(data) - PACKET + 1, PACKET):
        p = data[i:i + PACKET]
        this = ((p[1] & 31) << 8) | p[2]
        value = pcr(p)
        if value is None or (pid is not None and this != pid):
            continue
        pid = this
        if first is None:
            first = (i, value)
        last = (i, value)
    return round(len(data) * (last[1] - first[1]) / (last[0] - first[0]) / 300)


def byte_rate(data):
    """Bytes a second: the bytes between the first and last PCR of the first PCR PID over the
    time between them."""
    first = last = None
    pid = None
    for i in range(0, len(data) - PACKET + 1, PACKET):
        p = data[i:i + PACKET]
        this = ((p[1] & 31) << 8) | p[2]
        value = pcr(p)
        if value is None or (pid is not None and this != pid):
            continue
        pid = this
        if first is None:
            first = (i, value)
        last = (i, value)
    if first is None or last[1] <= first[1]:
        raise SystemExit("fake_ts: the transport file has no two PCRs to pace it by")
    return (last[0] - first[0]) * 27_000_000 / (last[1] - first[1])


def serve(conn, data, rate, burst_s, flag_every, step_90k):
    """Write `data` to `conn` in a loop, each packet when it is due at `rate` bytes a second;
    pass n with n * `step_90k` added to its times and its counters run on (None: as it is)."""
    packets = len(data) // PACKET
    sent = 0
    continuity = Continuity()
    start = time.monotonic()
    tick = burst_s or EVEN_TICK_S
    with conn:
        while True:
            due = int((time.monotonic() - start) * rate / PACKET)
            out = bytearray()
            while sent < due:
                i = sent % packets
                p = bytearray(data[i * PACKET:(i + 1) * PACKET])
                if step_90k is not None:
                    offset = (sent // packets) * step_90k
                    if offset:
                        set_pcr(p, offset)
                        set_pes_times(p, offset)
                    continuity(p)
                sent += 1
                if flag_every and sent % flag_every == 0:
                    p[1] |= 0x80
                out += p
            if out:
                try:
                    conn.sendall(out)
                except OSError:
                    return
            time.sleep(tick - (time.monotonic() - start) % tick)


def transport(port, data, rate, burst_s, flag_every, step_90k):
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("127.0.0.1", port))
        listener.listen(1)
        while True:
            conn, _ = listener.accept()
            serve(conn, data, rate, burst_s, flag_every, step_90k)


def status():
    out = sys.stdout
    while True:
        try:
            out.write(json.dumps(LOCKED) + "\n")
            out.flush()
        except (BrokenPipeError, ValueError):
            os._exit(0)
        time.sleep(STATUS_EVERY_S)


def main():
    args = sys.argv[1:]
    port = arg(args, "--ts-port")
    if port is None:
        sys.stderr.write("fake_ts: --ts-port is required\n")
        return 2
    path = arg(args, "--ts-file", FIXTURE)
    with open(path, "rb") as f:
        data = f.read()
    data = data[:len(data) - len(data) % PACKET]
    burst_s = int(arg(args, "--burst-ms", "0")) / 1000
    flag_every = int(arg(args, "--flag-every", "0"))
    step_90k = None if "--loop-step" in args else loop_90k(path, data)
    # A continuous pass goes out in the loop's duration, so the stream keeps time with its
    # stamps; a stepping one at the file's PCR rate.
    rate = byte_rate(data) if step_90k is None else len(data) * 90000 / step_90k
    sys.stderr.write(f"fake_ts: {len(data)} bytes at {rate:.0f} B/s, "
                     f"a loop every {len(data) / rate:.3f} s, "
                     f"{'stepping back' if step_90k is None else 'continuous'}\n")
    threading.Thread(target=transport,
                     args=(int(port), data, rate, burst_s, flag_every, step_90k),
                     daemon=True).start()
    threading.Thread(target=status, daemon=True).start()
    src = sys.stdin.buffer
    while src.read1(1 << 20):
        pass
    sys.stderr.write("fake_ts: input closed\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
