#!/usr/bin/env python3
"""The finish check row's program: finish only when it is asked to.

Read this beside `finish_check.json`, the row it serves: the row is started with no
arguments, never reads its input, and prints a line each second. On SIGTERM (the
row's ask) it prints one last line and exits 0, so the row's `finish` block can be
checked on a live node: a job's stop asks it, and the job's last event says it
finished cleanly.
"""
import json
import signal
import sys
import time

if "--version" in sys.argv[1:]:
    print("finish-check 1.0")
    sys.exit(0)

DONE = False


def finish(_signum, _frame):
    global DONE
    DONE = True


signal.signal(signal.SIGTERM, finish)
signal.signal(signal.SIGINT, finish)

while not DONE:
    print(json.dumps({"state": "running"}), flush=True)
    time.sleep(1.0)
print(json.dumps({"state": "finished"}), flush=True)
