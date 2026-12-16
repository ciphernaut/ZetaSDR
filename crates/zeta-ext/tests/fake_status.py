"""Test stand-in for a program that answers a status poll over HTTP (SatDump-shaped).

Takes `--http_server host:port` (the address its row's `$status_port` was substituted
into), binds it, and serves GET requests with the bodies its other arguments name, in
order, each body served at the next request until the list runs out, when the last is
served again:

  no-lock     the 72k body with `deframer_lock` false (carrier, no frames)
  locked      the 72k body with `deframer_lock` true
  finishing   the body answered while the pictures were being written
  wrong-type  the body with `freq` null (input read in the wrong sample format)
  80k         the 80k body, whose parent key is `meteor_lrpt_decoder`
  apt         the noaa_apt body, `unsynced_lines` only

Beside the bodies, these say what the server does instead:

  hold        accepts the connection and never answers
  http500     answers 500
  notjson     a body that is not JSON
  big         a JSON object over 1 MB
  nobind      never binds (the program's own port may have been taken)

`GET` is served only at `/api`, the path every row's `decoder.status` block
polls: any other is answered 404. `--port-file` names a file the bound port is
written to, where a test reads it. `--bind-after MS` waits that long before it
binds, so the node's first polls are refused: a program slow to open its port,
as SatDump is while it starts.

The bodies are SatDump 1.2.2's own answers from the Task 27 trial, copied under
`data/status/`. Standard library only; run under `python3 -I`.
"""

import json
import os
import socket
import sys
import threading
import time

DATA = os.path.join(os.path.dirname(os.path.abspath(__file__)), "data", "status")

BODIES = {
    "no-lock": "satdump-1.2.2-status-lrpt-no-lock.json",
    "locked": "satdump-1.2.2-status-lrpt-locked.json",
    "finishing": "satdump-1.2.2-status-lrpt-finishing-after-timeout.json",
    "wrong-type": "satdump-1.2.2-status-lrpt-wrong-format-null-freq.json",
    "80k": "satdump-1.2.2-status-lrpt-80k-no-signal.json",
    "apt": "satdump-1.2.2-status-noaa_apt-running.json",
}

BIG = b'{"padding": "' + b"x" * (1024 * 1024) + b'"}'
NOTJSON = b"not json at all"
# The path every row's `decoder.status` block polls.
PATH = "/api"


def parse(argv):
    bind, order, portfile, bind_after = ("127.0.0.1", 0), [], None, 0
    i = 0
    while i < len(argv):
        a = argv[i]
        if a == "--http_server":
            host, _, port = argv[i + 1].rpartition(":")
            bind = (host or "127.0.0.1", int(port))
            i += 2
            continue
        if a == "--bind-after":
            # A program slow to bind its port: the node's first polls are refused,
            # and the failure they note must not outlive the first good answer.
            bind_after = float(argv[i + 1]) / 1000.0
            i += 2
            continue
        if a == "--pcap-port":
            # A port the row hands its program that this fake never opens: the
            # run then reads it past the program's exit.
            i += 2
            continue
        if a == "--port-file":
            # The port the row's placeholder was replaced with, written where
            # the test reads it.
            portfile = argv[i + 1]
            i += 2
            continue
        if a == "--ignore-eof":
            # A program that goes on serving past the end of its input: the run
            # gives it its exit grace, then kills it at its deadline. Its feed's
            # end is not its own end.
            i += 1
            continue
        order.append(a)
        i += 1
    return bind, order, portfile, bind_after


class State:
    def __init__(self, order):
        self.i = 0
        self.lock = threading.Lock()
        self.order = order

    def next(self):
        with self.lock:
            i = min(self.i, len(self.order) - 1)
            self.i += 1
            return self.order[i]


def serve(bind, order, portfile, bind_after=0):
    state = State(order)
    mode = order[-1] if order else "no-lock"
    if bind_after:
        time.sleep(bind_after)

    # The listening socket is bound before `http.server` is imported — the
    # import takes longer than the bind does, several times over — so a poll
    # that arrives while the interpreter is still starting waits in the
    # listen queue rather than meeting a refused connection it would note
    # as a failure of the program it polls.
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(bind)
    listener.listen(16)
    if portfile:
        # The port handed to the program, noted where the test reads it.
        with open(portfile, "w") as h:
            h.write(str(listener.getsockname()[1]))
    import http.server

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *a):
            pass

        def do_GET(self):
            # The poll asks for the path its row named: any other is a wrong
            # turn, answered 404 rather than a body that would confuse the
            # test reading it.
            if self.path != PATH:
                self.send_response(404)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            m = state.next()
            if m == "hold":
                # Accepts the connection and never answers: the poll's own
                # deadline is the only way out.
                threading.Event().wait()
                return
            if m == "http500":
                self.send_response(500)
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            if m == "notjson":
                self.send_response(200)
                self.send_header("Content-Type", "text/plain")
                self.send_header("Content-Length", str(len(NOTJSON)))
                self.end_headers()
                self.wfile.write(NOTJSON)
                return
            if m == "big":
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(BIG)))
                self.end_headers()
                self.wfile.write(BIG)
                return
            if m == "overlong":
                # The whole body arrives (a complete JSON object), but the
                # Content-Length names more than is sent and the connection
                # then closes: a body read error, not a failed parse. The
                # pauses let the poll take each piece as it is sent, so the
                # body has been read before the close is seen.
                with open(os.path.join(DATA, BODIES["no-lock"]), "rb") as h:
                    body = h.read()
                self.send_response(200)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Content-Length", str(len(body) + 1024))
                self.end_headers()
                time.sleep(0.3)
                self.wfile.write(body)
                time.sleep(0.3)
                self.close_connection = True
                return
            if m == "unchunked":
                # A chunked response that never sends its final chunk: the
                # body arrives whole, then the connection closes mid-message.
                with open(os.path.join(DATA, BODIES["locked"]), "rb") as h:
                    body = h.read()
                self.send_response(200)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Transfer-Encoding", "chunked")
                self.end_headers()
                time.sleep(0.3)
                self.wfile.write(b"%x\r\n" % len(body) + body + b"\r\n")
                time.sleep(0.3)
                self.close_connection = True
                return
            with open(os.path.join(DATA, BODIES[m]), "rb") as h:
                body = h.read()
            self.send_response(200)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    # The socket bound above is the one served: the server's own, never
    # bound, is closed.
    server = http.server.ThreadingHTTPServer(bind, Handler, bind_and_activate=False)
    server.socket.close()
    server.server_name = bind[0]
    server.server_port = listener.getsockname()[1]
    server.socket = listener
    server.serve_forever()


def main(argv):
    bind, order, portfile, bind_after = parse(argv)
    if "nobind" in order:
        # Binds nothing: the node's poll meets a refused connection.
        threading.Event().wait()
        return 0
    if "--ignore-eof" not in argv:
        # A program reads its input to the end, then finishes: the feed closing is its
        # exit, the status server going with it.
        threading.Thread(target=finish, daemon=True).start()
    serve(bind, order, portfile, bind_after)
    return 0


def finish():
    # Reads until the feed's end, then exits cleanly.
    while len(sys.stdin.buffer.read(65536)):
        pass
    os._exit(0)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
