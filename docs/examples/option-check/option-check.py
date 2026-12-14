#!/usr/bin/env python3
"""The option check row's program: print a JSON line naming its mark each second.

Read this beside `option_check.json`, the row it serves: the row is started with
`--mark <a|b|c>` and its events carry the mark back, so a job start's options can
be checked on a live node. Stdin is drained while the lines are printed.
"""
import argparse
import json
import select
import sys
import time

MARKS = ("a", "b", "c")
LINE_S = 1.0

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--mark", choices=MARKS, required=True)
parser.add_argument("--version", action="version", version="option-check 1.0")
args = parser.parse_args()

stdin = sys.stdin.buffer
next_line = time.monotonic()
while True:
    # Wait for the next line's time, waking on stdin's coming bytes to drain them.
    wait = max(0.0, next_line - time.monotonic())
    ready, _, _ = select.select([stdin], [], [], wait)
    if not ready and wait > 0.0:
        continue
    chunk = stdin.read(65536)
    if not chunk:
        break
    now = time.monotonic()
    if now >= next_line:
        print(json.dumps({"mark": args.mark}), flush=True)
        next_line = now + LINE_S
