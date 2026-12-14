"""Test stand-in for a program that finishes only when it is asked to (task 25b).

A recorder or muxer's shape: the end of its input is not the end of its work, so it
never reads stdin, runs until it is signalled, and finishes then. Takes

  --out DIR         its run's output directory (`$out_dir`), where it writes its
                    picture `a/done.png` once it has finished
  --finish-ms N     how long its finishing takes, once signalled

and a mode that picks what it does:

  (none)     on SIGTERM or SIGINT sleeps `--finish-ms`, writes `a/done.png` and
             exits 0
  ignore     both signals ignored: only a kill ends it
  child      the same, beside a child of its own (holding the output directory
             open) that writes `a/child.png` on the signal and exits 0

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
out = sys.argv[1]
def finish(signum, frame):
    path = os.path.join(out, "a", "child.png")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as h:
        h.write(b"c" * 64)
    sys.exit(0)
signal.signal(signal.SIGTERM, finish)
signal.signal(signal.SIGINT, finish)
print(json.dumps({"text": "pid", "n": os.getpid()}), flush=True)
while True:
    time.sleep(60)
"""


def main(argv):
    out, ms, mode = None, 20000, None
    i = 0
    while i < len(argv):
        a = argv[i]
        if a == "--out":
            out = argv[i + 1]
        elif a == "--finish-ms":
            ms = int(argv[i + 1])
        else:
            mode = a
        i += 2

    def finish(signum, frame):
        time.sleep(ms / 1000.0)
        if out:
            path = os.path.join(out, "a", "done.png")
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as h:
                h.write(b"d" * 64)
        sys.exit(0)

    for sig in (signal.SIGTERM, signal.SIGINT):
        if mode == "ignore":
            signal.signal(sig, signal.SIG_IGN)
        else:
            signal.signal(sig, finish)
    if mode == "child":
        if not out:
            print("fake_finish: child needs --out", file=sys.stderr)
            return 2
        subprocess.Popen([sys.executable, "-c", CHILD, out])
    print(json.dumps({"text": "pid", "n": os.getpid()}), flush=True)
    while True:
        time.sleep(60)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
