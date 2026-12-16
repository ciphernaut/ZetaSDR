"""Test stand-in for a program that finishes only when it is asked to (task 25b).

A recorder or muxer's shape: the end of its input is not the end of its work, so it
never reads stdin, runs until it is signalled, and finishes then. Takes

  --out DIR         its run's output directory (`$out_dir`), where it writes its
                    picture `a/done.png` once it has finished
  --finish-ms N     how long its finishing takes, once signalled
  --child-ms N      how long the child of `--mode child` takes to finish, once
                    signalled (the parent's `--finish-ms` by default)
  --chunk-ms N      how long the child of `--mode child` waits between the eight
                    chunks of its picture, so a kill between two of them leaves it
                    half-written (written whole at once without it)

and a mode that picks what it does:

  (none)     on SIGINT sleeps `--finish-ms`, writes `a/done.png` and exits 0; on
             SIGTERM it crashes (SIGSEGV), as SatDump 1.2.2 was seen to when an
             LRPT run was stopped mid-run, so a row whose ask is `term` cannot
             complete its work
  ignore     both signals ignored: only a kill ends it
  child      the same, beside a child of its own (holding the output directory
             open) that writes `a/child.png` on the signal after `--child-ms`
             and exits 0
  busy       keeps a line a second on stdout while it finishes, so its output
             is still being published when its grace runs out
  eof        reads its stdin to the end and sleeps `--finish-ms` past it, then
             prints one last line ("late") and writes its picture: the shape of
             a program without an ask, whose work outlives its input's grace
  close0     closes its stdin before its first line and runs as the default mode
             does: a program that stops reading what it has while it goes on
             running, so a write to its input fails while the run feeds it
  twice      takes a second signal past a first as none should come: writes a
             half-written picture and exits 0 at once, the shape of what a
             re-sent ask makes of a finisher
  flood      prints on stdout in as tight a loop as it can, taking no time to
             sleep: a program whose output alone can starve the run's ends

Its pid, and its child's, is each one line on stdout, as a program row's parser
takes (`{"text": "pid", "n": <pid>}`).
"""

import json
import os
import signal
import subprocess
import sys
import time

CHILD = """
import json, os, signal, sys, time
out, ms, chunk_ms = sys.argv[1], float(sys.argv[2]) / 1000.0, float(sys.argv[3]) / 1000.0
def finish(_signum, _frame):
    time.sleep(ms)
    path = os.path.join(out, "a", "child.png")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as h:
        if chunk_ms > 0:
            # Eight chunks with a wait between each, so a kill that lands between
            # two of them leaves the picture half-written.
            for _ in range(8):
                time.sleep(chunk_ms)
                h.write(b"c" * 8)
                h.flush()
        else:
            h.write(b"c" * 64)
    sys.exit(0)
def crash(_signum, _frame):
    os.kill(os.getpid(), signal.SIGSEGV)
signal.signal(signal.SIGTERM, crash)
signal.signal(signal.SIGINT, finish)
print(json.dumps({"text": "pid", "n": os.getpid()}), flush=True)
while True:
    time.sleep(60)
"""


def main(argv):
    out, ms, mode, child_ms, chunk_ms = None, 20000, None, None, 0
    i = 0
    while i < len(argv):
        a = argv[i]
        if a == "--out":
            out = argv[i + 1]
        elif a == "--finish-ms":
            ms = int(argv[i + 1])
        elif a == "--child-ms":
            child_ms = int(argv[i + 1])
        elif a == "--chunk-ms":
            chunk_ms = int(argv[i + 1])
        else:
            mode = a
        i += 2

    state = {"asked": False, "child_ms": child_ms if child_ms is not None else ms}

    def finish(signum, _frame):
        if state["asked"]:
            # A second ask, past a first the program is already taking its time
            # over, ends it at once with a half-written picture: what a re-sent
            # ask makes of a finisher. No run should send one.
            if out:
                path = os.path.join(out, "a", "done.png")
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, "wb") as h:
                    h.write(b"p" * 16)
            sys.exit(0)
        state["asked"] = True

    def crash(_signum, _frame):
        # The one measurement of SatDump 1.2.2 on SIGTERM: an LRPT run stopped
        # mid-run segfaulted. At the input's end a real run through the shipped
        # launcher with --finish_processing did not crash here. The row asks SIGINT,
        # the measured path; this fake keeps the crash to hold the `term` case.
        os.kill(os.getpid(), signal.SIGSEGV)

    for sig in (signal.SIGTERM, signal.SIGINT):
        if mode == "ignore":
            signal.signal(sig, signal.SIG_IGN)
        elif sig == signal.SIGTERM:
            signal.signal(sig, crash)
        else:
            signal.signal(sig, finish)
    if mode == "close0":
        # Closed before its first line, so it is already shut by the time the
        # run reads that line: its next write to the input fails while it goes
        # on running.
        os.close(0)
    if mode == "child":
        if not out:
            print("fake_finish: child needs --out", file=sys.stderr)
            return 2
        subprocess.Popen(
            [sys.executable, "-c", CHILD, out, str(state["child_ms"]), str(chunk_ms)]
        )
    print(json.dumps({"text": "pid", "n": os.getpid()}), flush=True)
    if mode == "eof":
        sys.stdin.buffer.read()
        time.sleep(ms / 1000.0)
        print(json.dumps({"text": "late", "n": 1}), flush=True)
        if out:
            path = os.path.join(out, "a", "done.png")
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as h:
                h.write(b"d" * 64)
        sys.exit(0)
    end = None
    while True:
        if state["asked"]:
            if end is None:
                end = time.time() + ms / 1000.0
            if time.time() >= end:
                break
        if mode == "busy":
            print(json.dumps({"text": "busy", "n": 1}), flush=True)
            time.sleep(0.05)
        elif mode == "flood":
            print(json.dumps({"text": "flood", "n": 1}), flush=True)
        else:
            time.sleep(0.1)
    if out:
        path = os.path.join(out, "a", "done.png")
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as h:
            h.write(b"d" * 64)
    sys.exit(0)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
