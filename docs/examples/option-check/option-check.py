#!/usr/bin/env python3
"""The option check row's program: print a JSON line naming its mark each second.

Read this beside `option_check.json`, the row it serves: the row is started with
`--mark <a|b|c>` and its events carry the mark back, so a job start's options can
be checked on a live node. Stdin is drained while the lines are printed.

Its second option, `--stop-after-s`, checks `decoder.ends` on a live node: after
that many seconds the program exits 0 with its input still open, and the row
takes that exit as the run's own normal end. The default, 0, runs on forever.
"""
import argparse
import json
import os
import select
import sys
import time

MARKS = ("a", "b", "c")
LINE_S = 1.0

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--mark", choices=MARKS, required=True)
parser.add_argument("--stop-after-s", type=int, default=0)
parser.add_argument("--version", action="version", version="option-check 1.0")
args = parser.parse_args()

fd = sys.stdin.fileno()
started = time.monotonic()
next_line = started
while True:
    # Wait for the next line's time, waking on stdin's coming bytes to drain them.
    # `os.read` returns what is there, so a quiet stdin never holds the line back.
    wait = max(0.0, next_line - time.monotonic())
    ready, _, _ = select.select([fd], [], [], wait)
    now = time.monotonic()
    if now >= next_line:
        print(json.dumps({"mark": args.mark}), flush=True)
        next_line = now + LINE_S
    if args.stop_after_s and now - started >= args.stop_after_s:
        sys.exit(0)
    if ready and not os.read(fd, 65536):
        break
