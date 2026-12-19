"""Test stand-in for a program that reads its IQ from the node's rtl_tcp bridge.

Connects to 127.0.0.1 at the port after `--port` (waiting `--connect-after`
seconds first), reads the 12-byte rtl_tcp greeting (`RTL0`, a tuner type, a
gain count), sends the rtl_tcp commands `--retune HZ` (set frequency) and
`--rate HZ` (set sample rate) when given — each twice, so a repeated command
is one request — and `--alternate A B N` alternates set-rate between `A` and
`B` `N` times, `--slow-ab A B MS` sends `A` then `B`, waiting `MS` after each,
tries a second connection to the same port when `--second` is
given (the bridge serves one client, so the attempt is refused), sleeps 600 s
after the greeting when `--sleep-after-greet` is given (a client that has
stopped reading), reads exactly N bytes of the IQ stream after `--read N`
(default 0), to its EOF after `--read-to-eof` (a real rtl_tcp client reads the
bridge's close as a reset and exits non-zero, so that mode's status defaults to 3
unless `--exit` names one), or a slow `--read-slowly CHUNK MS`
(a reader that only sips, so the socket stays full), then either closes its socket
and keeps running (`--hold-open`: a program that stopped reading and does not
exit), or sends its lines — the port and the process id, the greeting, then
{"bytes": B, "head_hex": ..., "second_refused": true/false/null} — over
`--answer-on PORT` (a TCP output row: the port is opened only there, after the
IQ was read, and the program then waits for its IQ to close before it exits) or
on stdout, and exits with `--exit`'s status (default 0), holding its command
socket open for `--hold-after-answer` seconds first; `--half-close-before-answer`
closes its write side before it opens that output, and `--answer-delay MS` waits
that long before opening it. `--lines-file PATH`, after that line on stdout, writes
PATH's lines to stdout (a program's decoded output, as a mode row's test gives it) and
reads its IQ to the bridge's close, as a decoder does. Each command is sent
`--pace-ms N` milliseconds after the last (default 0), and the socket is made
with `--recv-buffer N` bytes before connecting when given (a small window, so
the bridge's writes press back sooner).
"""

import json
import os
import socket
import sys
import time


def opt(args, name, default=None):
    return args[args.index(name) + 1] if name in args else default


def exit_code(args):
    # A real client treats the bridge closing its socket as an error: rtl_433 prints
    # "rtl_tcp: Connection reset by peer" and exits 3. Reading to the EOF is that
    # close, so this fake exits 3 there unless `--exit` names another status.
    return "3" if "--read-to-eof" in args else "0"


def recv_exact(conn, n):
    data = b""
    while len(data) < n:
        chunk = conn.recv(n - len(data))
        if not chunk:
            break
        data += chunk
    return data


def main() -> int:
    args = sys.argv[1:]
    answer_on = opt(args, "--answer-on")
    port = int(opt(args, "--port"))
    lines = []

    def say(line):
        lines.append(line)
        if answer_on is None:
            print(line, flush=True)

    say(json.dumps({"port": port, "pid": os.getpid()}))
    if "--connect-after" in args:
        time.sleep(float(opt(args, "--connect-after")))
    s = socket.socket()
    if "--recv-buffer" in args:
        s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, int(opt(args, "--recv-buffer")))
    s.connect(("127.0.0.1", port))
    with s:
        s.settimeout(60)
        greeting = recv_exact(s, 12)
        say(json.dumps({"greeting_hex": greeting.hex()}))
        pace = float(opt(args, "--pace-ms", "0")) / 1000.0

        def cmd(code, value):
            if pace:
                time.sleep(pace)
            s.sendall(bytes([code]) + int(value).to_bytes(4, "big"))

        if "--retune" in args:
            cmd(0x01, opt(args, "--retune"))
            cmd(0x01, opt(args, "--retune"))
        if "--rate" in args:
            cmd(0x02, opt(args, "--rate"))
            cmd(0x02, opt(args, "--rate"))
        if "--alternate" in args:
            i = args.index("--alternate")
            lo, hi, times = int(args[i + 1]), int(args[i + 2]), int(args[i + 3])
            for _ in range(times):
                cmd(0x02, lo)
                cmd(0x02, hi)
        if "--slow-ab" in args:
            # A, B, each followed by a dwell long enough for the bridge to note it.
            i = args.index("--slow-ab")
            a, b, ms = int(args[i + 1]), int(args[i + 2]), float(args[i + 3])
            cmd(0x02, a)
            time.sleep(ms / 1000.0)
            cmd(0x02, b)
            time.sleep(ms / 1000.0)
        if "--end-rate" in args:
            cmd(0x02, opt(args, "--end-rate"))
            cmd(0x02, opt(args, "--end-rate"))
        refused = None
        if "--second" in args:
            try:
                socket.create_connection(("127.0.0.1", port), timeout=5).close()
                refused = False
            except OSError:
                refused = True
        if "--sleep-after-greet" in args:
            time.sleep(600)
        if "--read-slowly" in args:
            # A reader that only sips: CHUNK bytes every MS milliseconds, discarding
            # them, until the bridge closes. The socket fills and stays full between
            # sips, so the bridge's writes press back the way a slow program's do.
            i = args.index("--read-slowly")
            chunk, wait = int(args[i + 1]), float(args[i + 2]) / 1000.0
            data = b""
            while True:
                time.sleep(wait)
                if not s.recv(chunk):
                    break
        elif "--read-to-eof" in args:
            data = b""
            while True:
                chunk = s.recv(65536)
                if not chunk:
                    break
                data += chunk
        else:
            data = recv_exact(s, int(opt(args, "--read", "0")))
        if "--half-close-before-answer" in args:
            # The command socket's write side closes before the output opens: the
            # bridge's `gone` and its output connect race, as they do when a child
            # writes its report and exits at once.
            s.shutdown(socket.SHUT_WR)
        peek = int(opt(args, "--peek", "0"))
        say(
            json.dumps(
                {
                    "port": port,
                    "pid": os.getpid(),
                    "greeting_hex": greeting.hex(),
                    "bytes": len(data),
                    "head_hex": data[:16].hex(),
                    "peek_hex": data[peek : peek + 16].hex(),
                    "second_refused": refused,
                }
            )
        )
        if "--lines-file" in args:
            # A decoder's output: its recorded lines, then its IQ read on to the end.
            with open(opt(args, "--lines-file")) as f:
                for line in f.read().splitlines():
                    print(line, flush=True)
            while s.recv(65536):
                pass
            return int(opt(args, "--exit", "0"))
        if "--hold-open" in args:
            # A program that stopped reading and does not exit: its socket closed.
            s.close()
            time.sleep(600)
        if answer_on is not None:
            # A TCP output row: its port opens only here, after the IQ was read.
            time.sleep(float(opt(args, "--answer-delay", "0")) / 1000.0)
            with socket.create_server(("127.0.0.1", int(answer_on))) as srv:
                conn, _ = srv.accept()
                conn.sendall(("\n".join(lines) + "\n").encode())
                conn.close()
            # A well-behaved program ends when its input does: await the IQ's close.
            while s.recv(4096):
                pass
            # A child whose input has already closed keeps its command socket open
            # while the node takes its last lines, as a program that ends after its
            # report does, then exits.
            time.sleep(float(opt(args, "--hold-after-answer", "0")))
            return int(opt(args, "--exit", exit_code(args)))
    return int(opt(args, "--exit", exit_code(args)))


if __name__ == "__main__":
    sys.exit(main())
