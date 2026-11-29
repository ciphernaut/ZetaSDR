"""A stand-in for ffmpeg, for the trial's tests: see fake_ffmpeg.

Usage: fake_ffmpeg.py ME [ARGS...], ME being the path the shell script was run as.

- The listings (-version, -decoders, -encoders, -filters, -hwaccels, -muxers, -demuxers)
  answer from fixed lists, in ffmpeg's own shapes; a line `<flag> fail` in ME.behaviour
  (`-encoders fail`) makes that listing fail instead.
- A run with `-f lavfi` makes a source: it writes a few bytes to its last argument.
- A run with `-c:a` and a `tcp://` output is a sound run (a service's sound program): it
  connects there and writes fragmented QuickTime PCM, 48 kHz, one channel, a tone in 20 ms
  fragments at real time, their decode times on the wall clock ([`EPOCH`] on), until its
  stdin ends, and exits 0. Its arguments are appended to ME.sound-runs.
- Any other run is a picture run, its arguments appended to ME.runs as one line. Every
  argument naming /dev/dri/ is appended to   ME.opened, one device path a line. Its behaviour is the first line of ME.behaviour
  whose first word is `<encoder>@<n>` for this, the n-th, run of the encoder (counted in
  ME.count-<encoder>), else, for a service's run (one not run at a lower priority than the
  program that started it, as the trial's are, under `nice`), the first whose first word is
  `<encoder>:service`, else the first whose first word is `*` or the encoder (the
  argument after the first -c:v):
    ok SPEED [CPU]   reads its stdin away, writes the canned fragments of its encoder
                     (data/fake-<h264|vp9|mjpeg>.mp4) paced at SPEED times their 25 a
                     second, burning CPU seconds of its own for each second of picture
                     (default 0.01), and exits 0; with -frames:v 1, the init and one
                     fragment only.
    slow             ok at 1.0.
    live SPEED [CPU] as ok, then goes on until its stdin ends, as a program fed a
                     broadcast does, and exits 0.
    refuse-device    says its device's node may not be opened, and exits 1.
    hang             reads nothing, writes nothing, never exits.
    fail WORDS       says WORDS on stderr, and exits 1.
    clock            reads its stdin away and writes the canned fragments over and over at
                     25 a second, each with its decode time on the wall clock (as the
                     sound's, so they keep time with it), until its stdin ends; exits 0.
    mute             reads its stdin away and writes nothing at all until it ends: a program
                     that runs and shows nothing.
    fed PID          as clock, but it writes pictures only while packets of PID reach its
                     stdin in clear (none for LULL ms, 500 unless given after PID: it stops,
                     and goes on, its decode times on the wall clock again, when they come;
                     a scrambled packet is none): a program that shows what it is fed, as a
                     real one does.
    start-late MS    as clock, but its init and first fragment only MS ms after it starts: a
                     program slow to start (a loaded host, a long probe).
    crawl-then MS SPEED  crawl at SPEED for MS ms, then as clock from there (its decode
                     times on the wall clock again): a program that catches up.
    lurch EVERY MS   as clock, but before every EVERY-th fragment it stalls MS ms more, then
                     catches up: a program that falls behind now and then.
    crawl SPEED [CPU]  as clock, but SPEED times as fast as real time (0.5: a picture every
                     80 ms, each for 40 ms of media), as a program the host cannot keep up
                     with; burning CPU seconds of its own for each second written (default 0).
    die-after MS WORDS  as clock, then MS ms after it began writes 1500 lines (40 kB) of chatter
                     and WORDS on stderr and exits 134 at once, as a program whose device
                     failed it.
    die-then-say MS WORDS  as die-after, but WORDS reach stderr 100 ms after it exits,
                     from a child left holding stderr: its reader is behind its exit.
    die-holding MS HOLD WORDS  as die-then-say, the child holding stderr HOLD ms before it
                     writes WORDS and ends.
  No behaviour file is `ok 8`.
"""

import math
import os
import socket
import struct
import sys
import threading
import time
import warnings

# A fork in a threaded program is warned of; the child here only sleeps and writes.
warnings.simplefilter("ignore", DeprecationWarning)

# The wall time the stand-ins' decode times count from, so a picture's and a sound's agree.
EPOCH = 1_700_000_000.0

ENCODERS = ["mjpeg", "pcm_s16le", "libx264", "libvpx-vp9", "mpeg2video", "h264_vaapi",
            "h264_nvenc", "h264_qsv"]
DECODERS = ["h264", "mpeg2video", "mp2", "ac3", "aac"]
FILTERS = ["yadif", "scale", "setsar", "select", "fps", "format", "hwdownload", "hwupload",
           "deinterlace_vaapi", "scale_vaapi", "testsrc2"]
HWACCELS = ["vaapi", "cuda", "qsv"]
MUXERS = ["mp4", "mov", "mpjpeg", "mpegts"]
DEMUXERS = ["mpegts", "lavfi"]
RATE = 25.0


def listing(heading, flags, names):
    lines = [heading, " " + "." * len(flags) + " = a heading line", " ------"]
    lines += [f" {flags} {n:20} the fake {n}" for n in names]
    return "\n".join(lines) + "\n"


def boxes(data):
    """The top-level boxes of an MP4 file, as byte strings."""
    out, at = [], 0
    while at + 8 <= len(data):
        size = struct.unpack(">I", data[at:at + 4])[0]
        out.append((data[at + 4:at + 8], data[at:at + size]))
        at += size
    return out


def segments(path):
    """The init (ftyp + moov) and each moof + mdat pair of a fragmented MP4 file."""
    init, frags, moof = b"", [], None
    with open(path, "rb") as f:
        data = f.read()
    for kind, box in boxes(data):
        if kind in (b"ftyp", b"moov"):
            init += box
        elif kind == b"moof":
            moof = box
        elif kind == b"mdat" and moof is not None:
            frags.append(moof + box)
            moof = None
    return init, frags


def burn_until(cpu_s):
    while time.process_time() < cpu_s:
        pass


def behaviour(me, encoder, any_line=True, run=None, service=False):
    try:
        with open(me + ".behaviour") as f:
            lines = [l.split() for l in f if l.strip()]
    except FileNotFoundError:
        return ["ok", "8"]
    for words in lines:
        if run is not None and words[0] == f"{encoder}@{run}":
            return words[1:]
    for words in lines:
        if service and words[0] == f"{encoder}:service":
            return words[1:]
    for words in lines:
        if words[0] == encoder or (any_line and words[0] == "*"):
            return words[1:]
    return ["ok", "8"]


def run_number(me, encoder):
    """This run's number among the encoder's runs, from 1."""
    path = f"{me}.count-{encoder or 'none'}"
    try:
        with open(path) as f:
            n = int(f.read() or 0) + 1
    except FileNotFoundError:
        n = 1
    with open(path, "w") as f:
        f.write(str(n))
    return n


def mov_box(kind, payload):
    return struct.pack(">I", 8 + len(payload)) + kind + payload


def full_box(kind, version, payload):
    return mov_box(kind, struct.pack(">I", version << 24) + payload)


def with_decode_time(frag, ticks):
    """`frag` (a moof + mdat) with its tfdt (version 1) set to `ticks`."""
    at = frag.index(b"tfdt")
    assert frag[at + 4] == 1, "a version 1 tfdt"
    return frag[:at + 8] + struct.pack(">Q", ticks) + frag[at + 16:]


def timescale_of(init):
    at = init.index(b"mdhd")
    version = init[at + 4]
    field = at + 8 + (16 if version == 1 else 8)
    return struct.unpack(">I", init[field:field + 4])[0]


def stdin_ends():
    ended = threading.Event()

    def read_away():
        sys.stdin.buffer.read()
        ended.set()

    threading.Thread(target=read_away, daemon=True).start()
    return ended


def sound(args):
    """A service's sound program: see the module's text."""
    host, port = args[-1][len("tcp://"):].rsplit(":", 1)
    ended = stdin_ends()
    out = socket.create_connection((host, int(port)))
    rate, block = 48000, 960
    mdhd = full_box(b"mdhd", 0, struct.pack(">IIIIHH", 0, 0, rate, 0, 0, 0))
    init = mov_box(b"ftyp", b"qt  \0\0\0\0qt  ") + mov_box(
        b"moov", mov_box(b"trak", mov_box(b"mdia", mdhd)))
    out.sendall(init)
    start = time.time()
    base = round((start - EPOCH) * rate)
    n = 0
    while not ended.is_set():
        pcm = b"".join(
            struct.pack("<h", int(8000 * math.sin(2 * math.pi * 440 * (n * block + i) / rate)))
            for i in range(block))
        tfhd = full_box(b"tfhd", 0, struct.pack(">I", 1))
        tfdt = full_box(b"tfdt", 1, struct.pack(">Q", base + n * block))
        # Data offset, then one sample's duration and size.
        trun_len = 8 + 4 + 4 + 4 + 8
        traf_len = 8 + len(tfhd) + len(tfdt) + trun_len
        moof_len = 8 + traf_len
        trun = mov_box(b"trun", struct.pack(">I", 0x000301) + struct.pack(">I", 1)
                       + struct.pack(">i", moof_len + 8) + struct.pack(">II", block, len(pcm)))
        moof = mov_box(b"moof", mov_box(b"traf", tfhd + tfdt + trun))
        assert len(moof) == moof_len
        try:
            out.sendall(moof + mov_box(b"mdat", pcm))
        except OSError:
            break
        n += 1
        wait = start + n * block / rate - time.time()
        if wait > 0:
            time.sleep(wait)
    out.close()
    os._exit(0)


def fed_by(pid, lull=0.5):
    """Reads stdin away in transport packets: (an event set when it ends, whether a clear
    packet of `pid` came within the last `lull` seconds)."""
    ended = threading.Event()
    last = [0.0]

    def read():
        buf = b""
        while True:
            data = os.read(0, 65536)
            if not data:
                break
            buf += data
            whole = len(buf) // 188 * 188
            for at in range(0, whole, 188):
                if ((buf[at + 1] & 0x1f) << 8 | buf[at + 2]) == pid and not buf[at + 3] & 0xc0:
                    last[0] = time.time()
            buf = buf[whole:]
        ended.set()

    threading.Thread(target=read, daemon=True).start()
    return ended, lambda: time.time() - last[0] < lull


def clock(init, frags, die_after=None, words="", late=None, speed=1.0, cpu=0.0, lurch=None,
          crawl_for=None, fed=None):
    """The canned fragments over and over at 25 a second, their decode times on the wall
    clock, until stdin ends, or until `die_after` seconds when given; with `late` (seconds),
    the words come from a child left holding stderr that long after this program exited.
    `speed` times as fast as that (under 1: falling behind), burning `cpu` seconds a second."""
    ended, is_fed = fed if fed else (stdin_ends(), None)
    cpu0 = time.process_time()
    out = sys.stdout.buffer
    out.write(init)
    out.flush()
    ticks = timescale_of(init) // 25
    start = time.time()
    base = round((start - EPOCH) * timescale_of(init))
    i = 0
    while not ended.is_set():
        if die_after is not None and time.time() - start >= die_after:
            # As a program that aborts: a burst of chatter, its last words, and gone in the
            # same instant, so its reader has the most still to read when it exits.
            sys.stderr.write("".join(f"[fake] frame {n} queued\n" for n in range(1500)))
            sys.stderr.flush()
            if late is not None and os.fork() == 0:
                time.sleep(late)
                os.write(2, (words + "\n").encode())
                os._exit(0)
            if late is None:
                sys.stderr.write(words + "\n")
                sys.stderr.flush()
            os._exit(134)
        if crawl_for is not None and time.time() - start >= crawl_for:
            # Caught up: from here at real time, on the wall clock.
            crawl_for, speed = None, 1.0
            start = time.time()
            base = round((start - EPOCH) * timescale_of(init))
            i = 0
        if is_fed is not None and not is_fed():
            # Not fed: nothing to show. Fed again: on from there, on the wall clock.
            while not is_fed() and not ended.is_set():
                time.sleep(0.02)
            start = time.time()
            base = round((start - EPOCH) * timescale_of(init))
            i = 0
            continue
        if lurch is not None and i % lurch[0] == lurch[0] - 1:
            time.sleep(lurch[1])
        try:
            out.write(with_decode_time(frags[i % len(frags)], base + i * ticks))
            out.flush()
        except BrokenPipeError:
            os._exit(1)
        i += 1
        burn_until(cpu0 + cpu * i / (RATE * speed))
        wait = start + i / (RATE * speed) - time.time()
        if wait > 0:
            time.sleep(wait)
    os._exit(0)


def device_in(args):
    for a in args:
        if "/dev/dri/" in a:
            return a[a.index("/dev/"):]
    return None


def main():
    me, args = sys.argv[1], sys.argv[2:]
    for flag, text in [
        ("-version", "ffmpeg version 6.1-fake Copyright (c) the fake\n"),
        ("-decoders", listing("Decoders:", "V.....", DECODERS)),
        ("-encoders", listing("Encoders:", "V.....", ENCODERS)),
        ("-filters", listing("Filters:", "...", FILTERS)),
        ("-hwaccels", "Hardware acceleration methods:\n" + "\n".join(HWACCELS) + "\n\n"),
        ("-muxers", listing("File formats:", " E", MUXERS)),
        ("-demuxers", listing("File formats:", "D ", DEMUXERS)),
    ]:
        if flag in args:
            if behaviour(me, flag, any_line=False)[0] == "fail":
                sys.stderr.write(f"{flag}: the fake fails\n")
                return 1
            sys.stdout.write(text)
            return 0
    if "lavfi" in args:
        with open(args[-1], "wb") as f:
            f.write(b"G" * 188 * 4)
        return 0
    if "-c:a" in args and args[-1].startswith("tcp://"):
        with open(me + ".sound-runs", "a") as f:
            f.write(" ".join(args) + "\n")
        sound(args)
    with open(me + ".runs", "a") as f:
        f.write(" ".join(args) + "\n")
    opened = [a[a.index("/dev/"):] for a in args if "/dev/dri/" in a]
    if opened:
        with open(me + ".opened", "a") as f:
            f.write("".join(d + "\n" for d in opened))
    encoder = args[args.index("-c:v") + 1] if "-c:v" in args else ""
    # The trial runs its programs under `nice`; a service's run keeps its parent's priority.
    service = os.nice(0) <= os.getpriority(os.PRIO_PROCESS, os.getppid())
    what = behaviour(me, encoder, run=run_number(me, encoder), service=service)
    if what[0] == "hang":
        while True:
            time.sleep(3600)
    if what[0] == "refuse-device":
        device = device_in(args) or "/dev/dri/renderD128"
        sys.stderr.write(f"[AVHWDeviceContext @ 0x0] Failed to open {device}: Permission denied\n")
        sys.stderr.write("Device creation failed: -13.\n")
        return 1
    if what[0] == "fail":
        sys.stderr.write(" ".join(what[1:]) + "\n")
        return 1
    kind = {"libvpx-vp9": "vp9", "mjpeg": "mjpeg"}.get(encoder, "h264")
    here = os.path.dirname(os.path.abspath(__file__))
    init, frags = segments(os.path.join(here, "data", f"fake-{kind}.mp4"))
    if what[0] == "fed":
        # Before anything else reads its stdin.
        lull = int(what[2]) / 1000 if len(what) > 2 else 0.5
        clock(init, frags, fed=fed_by(int(what[1]), lull))
    timed = ("slow", "clock", "mute", "start-late", "crawl", "crawl-then", "lurch", "die-after", "die-then-say", "die-holding")
    speed = 1.0 if what[0] in timed else float(what[1])
    cpu = float(what[2]) if len(what) > 2 and what[0] not in timed else 0.01
    ended = threading.Event()

    def read_away():
        sys.stdin.buffer.read()
        ended.set()

    threading.Thread(target=read_away, daemon=True).start()
    if what[0] == "clock":
        clock(init, frags)
    if what[0] == "mute":
        stdin_ends().wait()
        os._exit(0)
    if what[0] == "start-late":
        time.sleep(int(what[1]) / 1000)
        clock(init, frags)
    if what[0] == "crawl-then":
        clock(init, frags, speed=float(what[2]), crawl_for=int(what[1]) / 1000)
    if what[0] == "lurch":
        clock(init, frags, lurch=(int(what[1]), int(what[2]) / 1000))
    if what[0] == "crawl":
        clock(init, frags, speed=float(what[1]), cpu=float(what[2]) if len(what) > 2 else 0.0)
    if what[0] == "die-after":
        clock(init, frags, int(what[1]) / 1000, " ".join(what[2:]))
    if what[0] == "die-then-say":
        clock(init, frags, int(what[1]) / 1000, " ".join(what[2:]), 0.1)
    if what[0] == "die-holding":
        clock(init, frags, int(what[1]) / 1000, " ".join(what[3:]), int(what[2]) / 1000)
    if "-frames:v" in args:
        frags = frags[:1]
    out = sys.stdout.buffer
    out.write(init)
    out.flush()
    start, cpu0 = time.monotonic(), time.process_time()
    for i, frag in enumerate(frags):
        media = i / RATE
        burn_until(cpu0 + cpu * media)
        wait = start + media / speed - time.monotonic()
        if wait > 0:
            time.sleep(wait)
        out.write(frag)
        out.flush()
    if what[0] == "live":
        ended.wait()
    # At once: the thread still reading stdin would trouble the interpreter's shutdown.
    os._exit(0)


if __name__ == "__main__":
    sys.exit(main())
