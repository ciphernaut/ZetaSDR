"""Test stand-in for a program with a binary KISS port, driven by external_decode's tests.

Takes `--port PORT`, the TCP port it listens on for one connection. It sends the frames
`FAKE_KISS_FRAMES` names, comma-separated hex (each frame as it is on the wire, FENDs
included), then either exits at once (`--exit-at-once`: the connection closed, exit 0
before its input has ended), or `--hand-off`: it exits 0 at once while a child it forked
holds the connection, and that child sends the frames after a short wait and closes. Or it
reads its input to the end and exits 0.
"""

import os
import socket
import sys
import time


def main(argv):
    port = int(argv[argv.index("--port") + 1])
    frames = [bytes.fromhex(h) for h in os.environ.get("FAKE_KISS_FRAMES", "").split(",") if h]
    srv = socket.socket()
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", port))
    srv.listen(1)
    conn, _ = srv.accept()
    if "--hand-off" in argv:
        if os.fork() == 0:
            # The helper: its stdio goes nowhere, so only the connection marks it.
            devnull = os.open(os.devnull, os.O_RDWR)
            for fd in (0, 1, 2):
                os.dup2(devnull, fd)
            srv.close()
            time.sleep(0.2)
            for f in frames:
                conn.sendall(f)
            conn.close()
            os._exit(0)
        conn.close()
        srv.close()
        return 0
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
