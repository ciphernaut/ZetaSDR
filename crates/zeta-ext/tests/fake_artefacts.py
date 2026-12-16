"""Test stand-in for a program that writes files external_decode's artefact sweep keeps.

Takes `--out DIR` (its run's output directory, `$out_dir`), `--settle-ms N` (its row's
`artefacts.settle_ms`, so its timing follows the row's) and a mode that picks what it
does:

  slow       `picture.png` in two halves half a settle apart, then a line naming it
  mixed      an oversized `picture.png`, a `notes.txt` no pattern matches and a
             symbolic link `link.png`
  linefirst  the line naming `picture.png`, then the file half a settle later
  filefirst  `picture.png`, then the line naming it a second after it settles
  absolute   `picture.png`, then the line naming its full path under `out`, as the
             wrapper prints it
  abstrailing  the same, the line's path written with a trailing slash on the output
             directory (`<out>/picture.png` with `out` + `/`)
  absdot     the same, the line's path with a `.` part (`<out>/./picture.png`)
  absroot    the line naming the output directory itself: no file under it
  named      three lines naming `page.png` — a start, a progress and the final line —
             then the file, as the SSTV and WeFax wrappers print it
  slowpart   the start line naming `picture.png` while only its `picture.png.part`
             exists, the part written for longer than the settle and the grace,
             a progress line naming it, then the rename and the done line, as a
             wrapper prints a picture it is receiving
  latepart   the start line naming `picture.png`, two progress lines naming no
             file, then its `picture.png.part` only after the settle and the grace
             and two more seconds, the rename and the done line: a picture whose
             phasing takes longer than a held line's deadline
  wefax      two lines naming one `page.png`, with the `--ioc` and `--lpm` the call
             gave, then the file, then its input to its end
  absparent  the line naming `<out>/../x.png`: a `..` inside the output's path
  abssibling the line naming `out` + `2/picture.png`: a sibling directory whose name
             shares the output directory's prefix
  abselsewhere  the line naming `/elsewhere/x.png`: an absolute path outside the run
  never      a line naming a `missing.png` that is never written
  vanished   `disappears.png` kept changing until the sweep has seen it, then removed
             before its line's deadline, then `second.png` and the line naming it: a
             seen file that vanished must not hold the lines behind it
  progress   a start line, three progress lines, then `picture.png` and the line
             naming it
  progressnever  the same start and progress lines, then a line naming a
             `missing.png` that is never written
  legacy     a line whose own `artefact` field names an id no store holds
  flood      bursts of progress lines for two seconds, then `picture.png` and
              the line naming it
  holdline   `picture.png`, then the line naming it three settles after writing it
  killed     `picture.png` and `picture.png.part`, then sleeps
  plain      `picture.png`, then sleeps
  subdirs    `top.json`, `a/one.png`, `a (b)/two.png`, `a/notes.txt`, `a/deep/three.png`
             and `link`, a symbolic link to a directory holding `four.png`
  exitread   `a/one.png`, read back two settles later (exit 3 if it was moved), then
             reads its input to its end and exits 0
  exitkill   half of `a/one.png`, then sleeps
  exit3      `a/one.png`, then exits 3
  exitopen   `a/one.png`, then exits 0 without reading its input
  end        `a/one.png`, then sleeps a second and exits 0 without reading its
             input: a program that ends its own run (`ends`)
  endhold    `a/one.png`, then reads its input for a second, stops reading for
             eight — the feed counts what it drops — and exits 0 without reading
             again
  exithold   the line naming `a/one.png`, then the file, then sleeps past the
             settle and the grace before it exits 0
  exit3line  the line naming `a/one.png`, then the file, then sleeps past the
             settle and the grace before it exits 3
  rootlink   `picture.png` in a directory beside the output one, then the output
             directory itself replaced by a link to it
  burst      `--files N` files `00000.png` …, then sleeps
  page       `pic/one.png`, a whole 2x2 PNG, then `pic/two.png` (4x2) fifteen
             seconds later, then reads its input to its end and exits 0: the web page's
             rows, thumbnails and per-job newest picture. A subdirectory, so the
             records' `file` keeps its prefix (the row shows the path whole; the
             download takes its last part)
  sstv       `picture.png`, a whole 320x240 PNG, and the one JSON line an SSTV
             decoder prints: Robot36, the picture and its size. The mode the
             intercept-rx stand-in of the jobs tests runs, its args the wrapper's
             (`--mode sstv --rate N --out-dir D`, the rate ignored), read the same as
             the modes above: one line, then its input. `--ioc` and `--lpm` are taken
             and ignored the same way, so a WeFax-shaped call parses too
  satdump    the LRPT row's shape: `MSU-MR/MSU-MR-1.png` and `dataset.json`, then its
             input to its end and exit 0
  satdump-end  the same files, then exit 0 a second in without reading its input: a
             program that ends its own run (`ends`)
  satdump-exit3  the same files, then exit 3
  satdump-apt  the APT row's shape: `APT-A.png`, `product.cbor` and `dataset.json`,
             then its input to its end and exit 0
  satdump-apt-end  the same files, then exit 0 a second in without reading its input
  satdump-stop  the LRPT row's files, then sleeps; it takes the row's SIGINT and goes
             on sleeping ten more seconds, so a stop's 2 s grace runs out and kills it

A line is one JSON object on stdout, as a program row's parser takes. The modes that
read their input use only its end, as the run's end.
"""

import json
import os
import select
import signal
import struct
import sys
import time
import zlib


def line(name):
    print(json.dumps({"text": "written", "file": name}), flush=True)


def write(path, body):
    with open(path, "wb") as h:
        h.write(body)


def sleep_settles(n, settle_ms):
    time.sleep(n * settle_ms / 1000.0)


def png_bytes(width, height, rgb):
    """A whole PNG of `width` by `height` pixels of one colour, with no library
    beyond the interpreter's own (a browser decodes it for a thumbnail)."""
    def chunk(tag, body):
        return (struct.pack(">I", len(body)) + tag + body
                + struct.pack(">I", zlib.crc32(tag + body) & 0xFFFFFFFF))

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    scan = b"".join(b"\x00" + bytes(rgb) * width for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(scan, 9)) + chunk(b"IEND", b""))


def main(argv):
    out, settle_ms, files, mode = None, 400, "3000", None
    ioc, lpm = "576", "120"
    i = 0
    while i < len(argv):
        a = argv[i]
        if a in ("--out", "--out-dir"):
            out = argv[i + 1]
            i += 2
        elif a == "--settle-ms":
            settle_ms = int(argv[i + 1])
            i += 2
        elif a == "--files":
            files = argv[i + 1]
            i += 2
        elif a == "--mode":
            mode = argv[i + 1]
            i += 2
        elif a == "--rate":
            # The wrapper's numeric arg, taken and ignored: the stand-in decodes
            # whatever audio it is given the same way.
            i += 2
        elif a in ("--ioc", "--lpm"):
            # The page's shape, echoed in the `wefax` mode's lines as the wrapper
            # echoes it.
            if a == "--ioc":
                ioc = argv[i + 1]
            else:
                lpm = argv[i + 1]
            i += 2
        else:
            mode = a
            i += 1
    if mode == "slow":
        write(f"{out}/picture.png", b"1" * 64)
        sleep_settles(0.5, settle_ms)
        with open(f"{out}/picture.png", "ab") as h:
            h.write(b"2" * 64)
        line("picture.png")
        sys.stdin.buffer.read()
        return 0
    if mode == "mixed":
        write(f"{out}/picture.png", b"x" * 150)
        write(f"{out}/notes.txt", b"notes\n")
        os.symlink("notes.txt", f"{out}/link.png")
        sys.stdin.buffer.read()
        return 0
    if mode == "linefirst":
        line("picture.png")
        sleep_settles(0.5, settle_ms)
        write(f"{out}/picture.png", b"y" * 64)
        sys.stdin.buffer.read()
        return 0
    if mode == "filefirst":
        write(f"{out}/picture.png", b"y" * 64)
        sleep_settles(1.0, settle_ms)
        time.sleep(1.0)
        line("picture.png")
        sys.stdin.buffer.read()
        return 0
    if mode == "absolute":
        # The wrapper's habit: the line names the full path of the file it wrote,
        # inside the run's own output directory.
        write(f"{out}/picture.png", b"y" * 64)
        print(json.dumps({"text": "written", "n": 7,
                          "file": os.path.join(out, "picture.png")}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode in ("abstrailing", "absdot"):
        # The same file, its path written with a trailing slash on the output
        # directory or a `.` part: both are the label `picture.png`.
        write(f"{out}/picture.png", b"y" * 64)
        path = out + "/picture.png" if mode == "abstrailing" else out + "/./picture.png"
        print(json.dumps({"text": "written", "file": path}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "absroot":
        # The output directory itself is no file under it.
        print(json.dumps({"text": "written", "file": out}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "named":
        # Three lines naming one file before it settles, as the wrappers print a
        # picture's start, progress and final lines.
        for text in ("start", "progress"):
            print(json.dumps({"text": text, "file": "page.png"}), flush=True)
        sleep_settles(0.5, settle_ms)
        write(f"{out}/page.png", b"p" * 64)
        print(json.dumps({"text": "done", "file": "page.png"}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "wefax":
        # The wrapper's WeFax lines: the page's shape from the call's options, a
        # start line and the final line naming the same picture.
        pic = png_bytes(16, 4, (200, 210, 220))
        name = "page.png"
        start = {"ioc": int(ioc), "lpm": int(lpm), "file": name, "width": 16}
        print(json.dumps({"event": "start", **start}), flush=True)
        write(f"{out}/{name}", pic)
        print(json.dumps({"event": "done", **start, "height": 4,
                          "bytes": len(pic)}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "slowpart":
        # A wrapper's picture: the start line names the file while only its
        # `.part` exists, and the part is written for longer than one settle and
        # the grace before the whole file is renamed into place.
        name = "picture.png"
        with open(f"{out}/{name}.part", "ab") as h:
            h.write(b"p" * 8)
            h.flush()
            print(json.dumps({"event": "start", "file": name}), flush=True)
            for i in range(8):
                h.write(b"p" * 8)
                h.flush()
                time.sleep(0.6)
                if i == 3:
                    print(json.dumps({"event": "progress", "file": name}),
                          flush=True)
        os.rename(f"{out}/{name}.part", f"{out}/{name}")
        print(json.dumps({"event": "done", "file": name}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "latepart":
        # The wrapper's phasing takes longer than a held line's deadline: the start
        # names the picture, progress lines name no file, and only later is the
        # `.part` written and renamed into place.
        name = "picture.png"
        print(json.dumps({"event": "start", "file": name}), flush=True)
        for i in (1, 2):
            print(json.dumps({"event": f"progress {i}"}), flush=True)
        time.sleep(settle_ms / 1000.0 + 0.5 + 2.0)
        with open(f"{out}/{name}.part", "ab") as h:
            h.write(b"p" * 64)
            h.flush()
        time.sleep(settle_ms / 1000.0)
        os.rename(f"{out}/{name}.part", f"{out}/{name}")
        print(json.dumps({"event": "done", "file": name}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "absparent":
        # A `..` inside the output's path: a file chosen beside it, not under it.
        print(json.dumps({"text": "written",
                          "file": os.path.join(out, "..", "x.png")}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "abssibling":
        # A sibling directory whose name shares the output directory's prefix: a
        # string prefix calls it inside, a path component does not.
        print(json.dumps({"text": "written",
                          "file": f"{out}2/picture.png"}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "abselsewhere":
        print(json.dumps({"text": "written", "file": "/elsewhere/x.png"}),
              flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "never":
        line("missing.png")
        sys.stdin.buffer.read()
        return 0
    if mode == "vanished":
        # The line names a file the sweep sees, but never takes: it keeps changing
        # past the settle, then is removed before the line's deadline. The second
        # picture and its done line must not be held behind it.
        name = "disappears.png"
        write(f"{out}/{name}", b"d" * 8)
        print(json.dumps({"text": "start", "file": name}), flush=True)
        for _ in range(8):
            with open(f"{out}/{name}", "ab") as h:
                h.write(b"d")
                h.flush()
            time.sleep(settle_ms / 4000.0)
        os.remove(f"{out}/{name}")
        write(f"{out}/second.png", png_bytes(2, 2, (1, 2, 3)))
        print(json.dumps({"text": "done", "file": "second.png"}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "progress":
        print(json.dumps({"text": "start"}), flush=True)
        for i in (1, 2, 3):
            print(json.dumps({"text": f"progress {i}"}), flush=True)
        write(f"{out}/picture.png", b"p" * 64)
        line("picture.png")
        sys.stdin.buffer.read()
        return 0
    if mode == "progressnever":
        print(json.dumps({"text": "start"}), flush=True)
        for i in (1, 2, 3):
            print(json.dumps({"text": f"progress {i}"}), flush=True)
        line("missing.png")
        sys.stdin.buffer.read()
        return 0
    if mode == "legacy":
        # A line carrying an `artefact` field of its own: a row whose test
        # does not wait for one takes the field as any other value.
        print(json.dumps({"text": "ready", "artefact": "decoder-local"}), flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode == "flood":
        # A busy stream: bursts of progress lines for two seconds (past a
        # row's small `within_ms`), then the picture and the line naming it.
        end = time.monotonic() + 2.0
        while time.monotonic() < end:
            for _ in range(100):
                print(json.dumps({"text": "progress"}), flush=True)
            time.sleep(0.02)
        write(f"{out}/picture.png", b"p" * 64)
        line("picture.png")
        sys.stdin.buffer.read()
        return 0
    if mode == "holdline":
        write(f"{out}/picture.png", b"y" * 64)
        sleep_settles(3.0, settle_ms)
        line("picture.png")
        sys.stdin.buffer.read()
        return 0
    if mode == "killed":
        write(f"{out}/picture.png", b"y" * 64)
        write(f"{out}/picture.png.part", b"y" * 16)
        time.sleep(60)
        return 0
    if mode == "plain":
        write(f"{out}/picture.png", b"y" * 64)
        time.sleep(60)
        return 0
    if mode == "subdirs":
        write(f"{out}/top.json", b"{}")
        os.makedirs(f"{out}/a")
        write(f"{out}/a/one.png", b"z" * 64)
        os.makedirs(f"{out}/a (b)")
        write(f"{out}/a (b)/two.png", b"z" * 64)
        write(f"{out}/a/notes.txt", b"notes\n")
        os.makedirs(f"{out}/a/deep")
        write(f"{out}/a/deep/three.png", b"z" * 64)
        # A directory outside the output directory, linked into it: following
        # the link would store a file the program never wrote under `out`.
        linked = os.path.join(os.path.dirname(out), "linked")
        os.makedirs(linked)
        write(f"{linked}/four.png", b"z" * 64)
        os.symlink(linked, f"{out}/link")
        time.sleep(60)
        return 0
    if mode == "exitread":
        os.makedirs(f"{out}/a")
        write(f"{out}/a/one.png", b"z" * 64)
        sleep_settles(2.0, settle_ms)
        if not os.path.exists(f"{out}/a/one.png"):
            return 3
        sys.stdin.buffer.read()
        return 0
    if mode == "exitkill":
        os.makedirs(f"{out}/a")
        write(f"{out}/a/one.png", b"z" * 32)
        time.sleep(60)
        return 0
    if mode == "exitopen":
        # Exits 0 at once, without reading its input: its files are as whole
        # as they will be, whatever its output's state.
        os.makedirs(f"{out}/a")
        write(f"{out}/a/one.png", b"z" * 64)
        return 0
    if mode == "end":
        # A program that ends its own run (its row's `ends`): its file written
        # and slept on a second, then exit 0 without ever reading its input.
        os.makedirs(f"{out}/a")
        write(f"{out}/a/one.png", b"e" * 64)
        time.sleep(1.0)
        return 0
    if mode == "endhold":
        # The same end, held: its input read for a second, then left eight more
        # with none read of it — the feed behind it counts what it drops —
        # before the exit 0 that ends the run.
        os.makedirs(f"{out}/a")
        write(f"{out}/a/one.png", b"e" * 64)
        fd = sys.stdin.fileno()
        read_until = time.monotonic() + 1.0
        while time.monotonic() < read_until:
            ready, _, _ = select.select([fd], [], [], 0.1)
            if ready and not os.read(fd, 65536):
                break
        time.sleep(8.0)
        return 0
    if mode == "exit3":
        os.makedirs(f"{out}/a")
        write(f"{out}/a/one.png", b"z" * 64)
        return 3
    if mode == "exithold":
        # Its line's event must wait for its exit's sweep, not publish itself
        # with a null artefact while it runs: the sleep is past the settle and
        # the grace, so an expiring line would.
        os.makedirs(f"{out}/a")
        line("a/one.png")
        write(f"{out}/a/one.png", b"z" * 64)
        sleep_settles(4.0, settle_ms)
        return 0
    if mode == "exit3line":
        os.makedirs(f"{out}/a")
        line("a/one.png")
        write(f"{out}/a/one.png", b"z" * 64)
        sleep_settles(4.0, settle_ms)
        return 3
    if mode == "rootlink":
        # A file written beside the output directory, never inside it: following
        # the swapped root would store a file the program never wrote under `out`.
        elsewhere = os.path.join(os.path.dirname(out), "elsewhere")
        os.makedirs(elsewhere)
        write(f"{elsewhere}/picture.png", b"z" * 64)
        os.rename(out, f"{out}.old")
        os.symlink(elsewhere, out)
        time.sleep(60)
        return 0
    if mode == "burst":
        n = int(files)
        for i in range(n):
            write(f"{out}/{i:05}.png", b"b" * 8)
        time.sleep(60)
        return 0
    if mode == "sstv":
        # The wrapper's SSTV decode: one Robot36 picture and the one line naming
        # it, a whole PNG so a thumbnail renders it, then its input to its end.
        pic = png_bytes(320, 240, (17, 34, 51))
        write(f"{out}/picture.png", pic)
        print(json.dumps({"mode": "Robot36", "file": "picture.png",
                          "width": 320, "height": 240, "bytes": len(pic)}),
              flush=True)
        sys.stdin.buffer.read()
        return 0
    if mode in ("satdump", "satdump-end", "satdump-exit3", "satdump-stop"):
        # The LRPT row's products under its output directory, as SatDump writes them
        # when its automatic product processing is off: the channel pictures and the
        # dataset. The timing is the mode's.
        os.makedirs(f"{out}/MSU-MR", exist_ok=True)
        write(f"{out}/MSU-MR/MSU-MR-1.png", png_bytes(2, 2, (17, 34, 51)))
        write(f"{out}/MSU-MR/MSU-MR-2.png", png_bytes(2, 2, (51, 34, 17)))
        write(f"{out}/dataset.json", b"{}")
        if mode == "satdump-exit3":
            print("\x1b[31mexiting 3\x1b[0m", file=sys.stderr, flush=True)
            return 3
        if mode.endswith("-end"):
            time.sleep(1.0)
            return 0
        if mode == "satdump-stop":
            # The row's finish ask reaches it, and its finishing is longer than a
            # stop's grace: the stop kills it, and what it left is not stored.
            signal.signal(signal.SIGINT, lambda *_: time.sleep(10))
            signal.signal(signal.SIGTERM, lambda *_: time.sleep(10))
            time.sleep(60)
            return 0
        sys.stdin.buffer.read()
        return 0
    if mode in ("satdump-apt", "satdump-apt-end"):
        # The APT row's shape: the two channel pictures, the product and the dataset.
        write(f"{out}/APT-A.png", png_bytes(2, 2, (200, 210, 220)))
        write(f"{out}/APT-B.png", png_bytes(2, 2, (220, 210, 200)))
        write(f"{out}/product.cbor", b"cbor")
        write(f"{out}/dataset.json", b"{}")
        if mode.endswith("-end"):
            time.sleep(1.0)
            return 0
        sys.stdin.buffer.read()
        return 0
    if mode == "page":
        # Two whole pictures far enough apart that a slow poll still sees the
        # first on its own: the row's newest picture changes when the second is
        # stored, and each file downloads as the bytes written here. They sit in
        # a subdirectory, so their records' `file` keeps the prefix.
        os.makedirs(f"{out}/pic")
        write(f"{out}/pic/one.png", png_bytes(2, 2, (255, 255, 255)))
        time.sleep(15.0)
        write(f"{out}/pic/two.png", png_bytes(4, 2, (17, 34, 51)))
        sys.stdin.buffer.read()
        return 0
    print(f"fake_artefacts: unknown mode {mode}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
