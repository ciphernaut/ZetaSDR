"""Test stand-in for an external decoder program, driven by external_decode's tests.

Reads its input from stdin, or from the file after `--in` (a fifo). Once
$FAKE_AFTER_BYTES bytes (default 1024; 0 for at once) have arrived it writes
the lines of $FAKE_LINES (newline-separated), `{bytes}` in them replaced by the
byte count so far, `{head}` by the first 8 input bytes in hex, `{in}` by the
input path (`-` for stdin) and `{pid}` by its process id, then keeps
reading until EOF and exits 0. $FAKE_VIA is `stdout` (the default) or
`tcp:<flag>`: listen on 127.0.0.1 at the port after <flag> in the arguments,
accept one connection and write the lines there. FAKE_EXIT_AFTER=1 makes it
exit 3 right after writing the lines. FAKE_PRINT_ENV=1 writes, instead of
$FAKE_LINES, one JSON line `{"text": <the sorted names of its environment,
space-separated>, "n": <how many>}`. FAKE_WAV=1 makes it read a 44-byte WAV
header first (exiting 3 unless it starts `RIFF....WAVE`), print
`{"wav": {"rate_hz": R, "bits": B, "channels": C}}` as its first line, then count
only the bytes after the header and exit 3 should a second `RIFF` follow.
$FAKE_REPEAT_BYTES (default 0: never) writes the lines again each time that many
more input bytes have arrived after the last write; `--repeat-bytes N` does the same for
one row (the variable is node-wide when a node runs this) and wins over it.
`--lines-file PATH` takes the lines from that file instead of $FAKE_LINES, which is
node-wide when a node runs this as a mode row: two rows differ by their `args`.
`--pcap-port PORT --pcap-file PATH` gives a packet output beside the lines: listen
on 127.0.0.1 at PORT and, once connected, write the file's bytes in 5-byte chunks
1 ms apart, then keep the socket open. With `--pcap-interval-ms N` the file is a
little-endian pcap whose 24-byte header goes first, then one record every N ms.
`--pcap-close-after N` closes the connection after the header and N records (the
program goes on), first writing `--pcap-cut-bytes K` (default 0) bytes of the next.
`--pcap-after-eof` writes nothing on the connection until stdin's EOF; the program
then exits 0 at once and a forked child (keeping no stdout) writes the pieces 100 ms
later and closes the connection, as a program whose last packets leave as it ends.
`--pcap-refuse` never listens. `--pcap-stdout` writes the packet output to stdout
instead of a port (the lines then go by $FAKE_VIA=tcp:...), with SIGPIPE at its
default as a C program has it, so a write to a pipe nobody reads kills it; with
`--pcap-again-ms N` the file's bytes are written again every 100 ms for N ms after.
`--gate PATH` stops it reading stdin, once its first chunk and the lines are in, until the
file PATH exists: a reader that is blocked for certain, however fast the host.
`--measure F1,F2,...` reads raw s16le mono samples from stdin to EOF and prints one JSON
line {"levels_db": {"F": dB}, "n": <samples>}: each named tone's level, dB below s16 full
scale, over the samples after the first half second (--rate R, default 48000).
"""

import array
import json
import math
import os
import signal
import socket
import struct
import sys
import threading
import time
import warnings

WAV_HEADER_LEN = 44
PCAP_HEADER_LEN = 24
PCAP_RECORD_HEADER_LEN = 16


def measure(args) -> int:
    """--measure F1,F2,...: a program row's audio-measuring mode. Read raw s16le mono
    samples from stdin to EOF, skip the first half second (the AGC settling), measure
    each named tone's level with one Goertzel filter, and print one JSON line
    {"levels_db": {"F": dB}, "n": <samples measured>} (dB below s16 full scale)."""
    freqs = [float(f) for f in args[args.index("--measure") + 1].split(",")]
    rate = int(args[args.index("--rate") + 1]) if "--rate" in args else 48_000
    pcm = sys.stdin.buffer.read()
    skip = 2 * (rate // 2)
    samples = array.array("h", pcm[skip:])
    if sys.byteorder == "big":
        samples.byteswap()
    n = len(samples)
    levels = {}
    for f in freqs:
        w = 2.0 * math.pi * f / rate
        coeff = 2.0 * math.cos(w)
        s1 = s2 = 0.0
        for x in samples:
            s0 = x + coeff * s1 - s2
            s2, s1 = s1, s0
        power = s1 * s1 + s2 * s2 - coeff * s1 * s2
        amp = 2.0 * math.sqrt(max(power, 1.0)) / max(n, 1)
        levels[f"{f:g}"] = 20.0 * math.log10(max(amp, 1e-9) / 32768.0)
    line = json.dumps({"levels_db": levels, "n": n})
    sys.stdout.buffer.write((line + "\n").encode())
    sys.stdout.buffer.flush()
    return 0


def write_chunked(conn, data: bytes) -> None:
    """Write `data` in 5-byte chunks, 1 ms apart."""
    for i in range(0, len(data), 5):
        conn.sendall(data[i : i + 5])
        time.sleep(0.001)


class StdoutConn:
    """Stdout with a socket's `sendall`, flushed each write."""

    def sendall(self, data: bytes) -> None:
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()


def write_stdout_pcap(data: bytes, again_ms: int) -> None:
    """Write the file to stdout, then again every 100 ms for `again_ms`; stay open."""
    conn = StdoutConn()
    write_chunked(conn, data)
    end = time.monotonic() + again_ms / 1000
    while time.monotonic() < end:
        time.sleep(0.1)
        write_chunked(conn, data)
    while True:
        time.sleep(3600)


def pcap_pieces(data: bytes, interval: bool) -> list:
    """The file whole, or with an interval its header and then each record."""
    if not interval:
        return [data]
    pieces = [data[:PCAP_HEADER_LEN]]
    at = PCAP_HEADER_LEN
    while at + PCAP_RECORD_HEADER_LEN <= len(data):
        (incl,) = struct.unpack_from("<I", data, at + 8)
        end = at + PCAP_RECORD_HEADER_LEN + incl
        pieces.append(data[at:end])
        at = end
    return pieces


class AfterEof:
    """The connection `--pcap-after-eof` holds back, and what to write on it at EOF."""

    conn = None
    pieces = []
    interval_ms = 0
    accepted = threading.Event()


def write_pieces(conn, pieces: list, interval_ms: int) -> None:
    """Write the header, then each record `interval_ms` after the last."""
    for i, piece in enumerate(pieces):
        if i > 1:
            time.sleep(interval_ms / 1000)
        write_chunked(conn, piece)


def finish_after_eof() -> None:
    """At stdin's EOF: fork a child that writes the held-back pieces 100 ms later and
    closes the connection; the program goes on to exit."""
    if not AfterEof.accepted.wait(5):
        return
    warnings.simplefilter("ignore", DeprecationWarning)
    if os.fork() != 0:
        return
    # The child: no stdout, so the program's output ends with the program.
    os.close(1)
    time.sleep(0.1)
    write_pieces(AfterEof.conn, AfterEof.pieces, AfterEof.interval_ms)
    AfterEof.conn.shutdown(socket.SHUT_RDWR)
    AfterEof.conn.close()
    os._exit(0)


def serve_pcap(srv, data: bytes, interval_ms: int, close_after, cut: int, after_eof: bool) -> None:
    """Accept one connection, write the pieces and keep the socket open, or with
    `close_after` close it after that many records and `cut` bytes of the next, or with
    `after_eof` hold it for `finish_after_eof`."""
    conn, _ = srv.accept()
    pieces = pcap_pieces(data, interval_ms > 0 or close_after is not None)
    if after_eof:
        AfterEof.conn, AfterEof.pieces, AfterEof.interval_ms = conn, pieces, interval_ms
        AfterEof.accepted.set()
        return
    for i, piece in enumerate(pieces):
        if close_after is not None and i == close_after + 1:
            write_chunked(conn, piece[:cut])
            break
        if i > 1:
            time.sleep(interval_ms / 1000)
        write_chunked(conn, piece)
    if close_after is not None:
        conn.shutdown(socket.SHUT_RDWR)
        conn.close()
        return
    while True:
        time.sleep(3600)


def start_pcap(args) -> None:
    """Start the packet output `--pcap-port` or `--pcap-stdout` asks for, unless
    `--pcap-refuse`."""
    if "--pcap-stdout" in args:
        signal.signal(signal.SIGPIPE, signal.SIG_DFL)
        with open(args[args.index("--pcap-file") + 1], "rb") as f:
            data = f.read()
        again = 0
        if "--pcap-again-ms" in args:
            again = int(args[args.index("--pcap-again-ms") + 1])
        threading.Thread(target=write_stdout_pcap, args=(data, again), daemon=True).start()
        return
    if "--pcap-port" not in args or "--pcap-refuse" in args:
        return
    port = int(args[args.index("--pcap-port") + 1])
    with open(args[args.index("--pcap-file") + 1], "rb") as f:
        data = f.read()
    interval = 0
    if "--pcap-interval-ms" in args:
        interval = int(args[args.index("--pcap-interval-ms") + 1])
    close_after = None
    if "--pcap-close-after" in args:
        close_after = int(args[args.index("--pcap-close-after") + 1])
    cut = 0
    if "--pcap-cut-bytes" in args:
        cut = int(args[args.index("--pcap-cut-bytes") + 1])
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", port))
    srv.listen(1)
    after_eof = "--pcap-after-eof" in args
    threading.Thread(
        target=serve_pcap, args=(srv, data, interval, close_after, cut, after_eof), daemon=True
    ).start()


def read_wav_header(src, out) -> bool:
    """Read the 44-byte header and print its line; False when it is no WAV header."""
    hdr = b""
    while len(hdr) < WAV_HEADER_LEN:
        chunk = src.read(WAV_HEADER_LEN - len(hdr))
        if not chunk:
            break
        hdr += chunk
    if len(hdr) < WAV_HEADER_LEN or hdr[0:4] != b"RIFF" or hdr[8:12] != b"WAVE":
        sys.stderr.write(f"fake_lines: error: wav header (got {hdr[:12].hex()})\n")
        return False
    channels, rate = struct.unpack_from("<HI", hdr, 22)
    (bits,) = struct.unpack_from("<H", hdr, 34)
    line = json.dumps({"wav": {"rate_hz": rate, "bits": bits, "channels": channels}})
    out.write((line + "\n").encode())
    out.flush()
    return True


def transport(port, path, serves):
    """Split the synthetic multiplex across unaligned TCP writes, `serves` times, each to
    a new connection: each but the last is closed once sent, the last kept open."""
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", port))
        listener.listen(1)
        for serve in range(serves):
            client, _ = listener.accept()
            with client, open(path, "rb") as fixture:
                while block := fixture.read(1901):
                    client.sendall(block)
                    time.sleep(.002)
                if serve + 1 < serves:
                    continue
                while client.recv(1):
                    pass


def main() -> int:
    args = sys.argv[1:]
    if "--measure" in args:
        return measure(args)
    lines = os.environ.get("FAKE_LINES", "")
    if "--lines-file" in args:
        with open(args[args.index("--lines-file") + 1]) as f:
            lines = f.read().rstrip("\n")
    if os.environ.get("FAKE_PRINT_ENV") == "1":
        names = sorted(os.environ)
        lines = json.dumps({"text": " ".join(names), "n": len(names)})
    after = int(os.environ.get("FAKE_AFTER_BYTES", "1024"))
    via = os.environ.get("FAKE_VIA", "stdout")
    exit_after = os.environ.get("FAKE_EXIT_AFTER") == "1"
    repeat = int(os.environ.get("FAKE_REPEAT_BYTES", "0"))
    if "--repeat-bytes" in args:
        repeat = int(args[args.index("--repeat-bytes") + 1])
    next_at = 0

    if "--ts-port" in args:
        port = int(args[args.index("--ts-port") + 1])
        path = args[args.index("--ts-file") + 1]
        serves = int(args[args.index("--ts-serves") + 1]) if "--ts-serves" in args else 1
        threading.Thread(target=transport, args=(port, path, serves), daemon=True).start()
    start_pcap(args)
    out = sys.stdout.buffer
    if via.startswith("tcp:"):
        port = int(args[args.index(via[4:]) + 1])
        srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        srv.bind(("127.0.0.1", port))
        srv.listen(1)
        conn, _ = srv.accept()
        out = conn.makefile("wb")

    in_path = args[args.index("--in") + 1] if "--in" in args else "-"
    src = open(in_path, "rb") if in_path != "-" else sys.stdin.buffer
    wav = os.environ.get("FAKE_WAV") == "1"
    if wav and not read_wav_header(src, out):
        return 3
    total = 0
    head = b""
    sent = False
    tail = b""

    def send() -> None:
        text = lines.replace("{bytes}", str(total)).replace("{head}", head.hex()).replace("{in}", in_path).replace("{argv}", " ".join(args)).replace("{pid}", str(os.getpid()))
        out.write((text + "\n").encode())
        out.flush()
        sys.stderr.write(f"fake_lines: sent lines after {total} bytes\n")
        sys.stderr.flush()

    if after == 0:
        send()
        sent = True
        next_at = repeat
        if exit_after:
            return 3
    gate = args[args.index("--gate") + 1] if "--gate" in args else None
    while True:
        chunk = src.read1(65536)
        if not chunk:
            break
        if gate is not None and sent:
            while not os.path.exists(gate):
                time.sleep(0.01)
            gate = None
        if wav:
            if b"RIFF" in tail + chunk:
                sys.stderr.write("fake_lines: error: a second wav header\n")
                return 3
            tail = (tail + chunk)[-3:]
        if len(head) < 8:
            head = (head + chunk)[:8]
        total += len(chunk)
        if not sent and total >= after:
            send()
            sent = True
            next_at = total + repeat
            if exit_after:
                return 3
        elif sent and repeat and total >= next_at:
            send()
            next_at = total + repeat
    sys.stderr.write(f"fake_lines: input closed after {total} bytes\n")
    if "--pcap-after-eof" in args:
        finish_after_eof()
    return 0


if __name__ == "__main__":
    sys.exit(main())
