"""A stand-in for ffmpeg, for the trial's tests: see fake_ffmpeg.

Usage: fake_ffmpeg.py ME [ARGS...], ME being the path the shell script was run as.

- The listings (-version, -decoders, -encoders, -filters, -hwaccels, -muxers, -demuxers)
  answer from fixed lists, in ffmpeg's own shapes; a line `<flag> fail` in ME.behaviour
  (`-encoders fail`) makes that listing fail instead.
- A run with `-f lavfi` makes a source: it writes a few bytes to its last argument.
- Any other run is a picture run, its arguments appended to ME.runs as one line. Every
  argument naming /dev/dri/ is appended to ME.opened, one device path a line. Its behaviour is the first line of ME.behaviour
  whose first word is `*` or the encoder (the argument after the first -c:v):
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
  No behaviour file is `ok 8`.
"""

import os
import struct
import sys
import threading
import time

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


def behaviour(me, encoder, any_line=True):
    try:
        with open(me + ".behaviour") as f:
            lines = [l.split() for l in f if l.strip()]
    except FileNotFoundError:
        return ["ok", "8"]
    for words in lines:
        if words[0] == encoder or (any_line and words[0] == "*"):
            return words[1:]
    return ["ok", "8"]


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
    with open(me + ".runs", "a") as f:
        f.write(" ".join(args) + "\n")
    opened = [a[a.index("/dev/"):] for a in args if "/dev/dri/" in a]
    if opened:
        with open(me + ".opened", "a") as f:
            f.write("".join(d + "\n" for d in opened))
    encoder = args[args.index("-c:v") + 1] if "-c:v" in args else ""
    what = behaviour(me, encoder)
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
    speed = 1.0 if what[0] == "slow" else float(what[1])
    cpu = float(what[2]) if len(what) > 2 else 0.01
    ended = threading.Event()

    def read_away():
        sys.stdin.buffer.read()
        ended.set()

    threading.Thread(target=read_away, daemon=True).start()
    kind = {"libvpx-vp9": "vp9", "mjpeg": "mjpeg"}.get(encoder, "h264")
    here = os.path.dirname(os.path.abspath(__file__))
    init, frags = segments(os.path.join(here, "data", f"fake-{kind}.mp4"))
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
