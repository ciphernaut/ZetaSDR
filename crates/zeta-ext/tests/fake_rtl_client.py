"""Test stand-in for a program that reads its IQ from the node's rtl_tcp bridge.

Connects to 127.0.0.1 at the port after `--port` (waiting `--connect-after`
seconds first), reads the 12-byte rtl_tcp greeting (`RTL0`, a tuner type, a
gain count), sends the rtl_tcp commands `--retune HZ` (set frequency) and
`--rate HZ` (set sample rate) when given, tries a second connection to the
same port when `--second` is given (the bridge serves one client, so the
attempt is refused), reads exactly N bytes of the IQ stream after `--read N`
(default 0), sleeps 600 s after the greeting when `--sleep-after-greet` is
given (a client that has stopped reading), then prints one JSON line
{"port": P, "greeting_hex": ..., "bytes": B, "head_hex": ...,
"second_refused": true/false/null} and exits with `--exit`'s status (default
0). One line naming the port goes out before anything else, and one naming
the greeting once it has been read.
"""

import json
import socket
import sys
import time


def opt(args, name, default=None):
    return args[args.index(name) + 1] if name in args else default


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
    port = int(opt(args, "--port"))
    print(json.dumps({"port": port}), flush=True)
    if "--connect-after" in args:
        time.sleep(float(opt(args, "--connect-after")))
    with socket.create_connection(("127.0.0.1", port)) as s:
        s.settimeout(60)
        greeting = recv_exact(s, 12)
        print(json.dumps({"greeting_hex": greeting.hex()}), flush=True)

        def cmd(code, value):
            s.sendall(bytes([code]) + int(value).to_bytes(4, "big"))

        if "--retune" in args:
            cmd(0x01, opt(args, "--retune"))
        if "--rate" in args:
            cmd(0x02, opt(args, "--rate"))
        refused = None
        if "--second" in args:
            try:
                socket.create_connection(("127.0.0.1", port), timeout=5).close()
                refused = False
            except OSError:
                refused = True
        if "--sleep-after-greet" in args:
            time.sleep(600)
        data = recv_exact(s, int(opt(args, "--read", "0")))
        print(
            json.dumps(
                {
                    "port": port,
                    "greeting_hex": greeting.hex(),
                    "bytes": len(data),
                    "head_hex": data[:16].hex(),
                    "second_refused": refused,
                }
            ),
            flush=True,
        )
    return int(opt(args, "--exit", "0"))


if __name__ == "__main__":
    sys.exit(main())
