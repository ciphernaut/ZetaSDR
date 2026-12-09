"""Test stand-in for a program with a binary KISS port, driven by external_decode's tests.

Takes `--port PORT`, the TCP port it listens on for one connection. It sends the frames
`FAKE_KISS_FRAMES` names, comma-separated hex (each frame as it is on the wire, FENDs
included), then either exits at once (`--exit-at-once`: the connection closed, exit 0
before its input has ended) or reads its input to the end and exits 0.
"""

import os
import socket
import sys


def main(argv):
    port = int(argv[argv.index("--port") + 1])
    frames = [bytes.fromhex(h) for h in os.environ.get("FAKE_KISS_FRAMES", "").split(",") if h]
    srv = socket.socket()
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", port))
    srv.listen(1)
    conn, _ = srv.accept()
    for f in frames:
        conn.sendall(f)
    if "--exit-at-once" in argv:
        conn.close()
        srv.close()
        return 0
    stream = sys.stdin.buffer
    while stream.read(4096):
        pass
    conn.close()
    srv.close()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
