"""Test stand-in for a DVB-T handler with a transport output (OnAir's `dvbt_decode` entry).

Usage: fake_ts --ts-port PORT [--ts-file PATH] [--burst-ms N] [--flag-every N]

Prints the `locked` status line OnAir's DVB-T receiver prints, at once and again every 2 s,
and serves the transport stream file (default `modes/fixtures/tv-test.ts`) in a loop on
127.0.0.1 at PORT: each connection from the file's start, packet-aligned, unmarked (the reader
times the packets by their arrival). The file goes at its own bit rate, the bytes between its
first and last PCR over the time between them, so each loop of it takes its own duration;
a loop starts again from the file's first packet, so its timestamps jump back there. With
`--burst-ms N` the packets due go every N ms at once (default 0: every 5 ms, as good as even);
with `--flag-every N` every Nth packet sent has its transport error indicator set (default 0:
none). One connection is served at a time, until a write to it fails; the next one starts the
file and the counts again. Its IQ input on stdin is read and dropped; at its end the program
exits 0.
"""

import json
import os
import socket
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


def serve(conn, data, rate, burst_s, flag_every):
    """Write `data` to `conn` in a loop, each packet when it is due at `rate` bytes a second."""
    packets = len(data) // PACKET
    sent = 0
    start = time.monotonic()
    tick = burst_s or EVEN_TICK_S
    with conn:
        while True:
            due = int((time.monotonic() - start) * rate / PACKET)
            out = bytearray()
            while sent < due:
                i = sent % packets
                p = bytearray(data[i * PACKET:(i + 1) * PACKET])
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


def transport(port, data, rate, burst_s, flag_every):
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("127.0.0.1", port))
        listener.listen(1)
        while True:
            conn, _ = listener.accept()
            serve(conn, data, rate, burst_s, flag_every)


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
    with open(arg(args, "--ts-file", FIXTURE), "rb") as f:
        data = f.read()
    data = data[:len(data) - len(data) % PACKET]
    rate = byte_rate(data)
    burst_s = int(arg(args, "--burst-ms", "0")) / 1000
    flag_every = int(arg(args, "--flag-every", "0"))
    sys.stderr.write(f"fake_ts: {len(data)} bytes at {rate:.0f} B/s, "
                     f"a loop every {len(data) / rate:.3f} s\n")
    threading.Thread(target=transport, args=(int(port), data, rate, burst_s, flag_every),
                     daemon=True).start()
    threading.Thread(target=status, daemon=True).start()
    src = sys.stdin.buffer
    while src.read1(1 << 20):
        pass
    sys.stderr.write("fake_ts: input closed\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
