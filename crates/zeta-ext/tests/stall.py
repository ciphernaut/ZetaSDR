"""Run a program with its stdout held back for 1.5 s in every 3 s: see stall_ffmpeg.

Usage: stall.py PROGRAM [ARGS...]

Starts PROGRAM with ARGS, stdin and stderr its own, and copies the program's stdout to its
own as it comes, except in the second half of every 3 s from the start, when it is kept and
then written at once (bytes unchanged, only their time). The program's stdout is read all the
time, so the program itself is never held. Exits with the program's status (128 + the signal
when it was killed); a SIGTERM or SIGINT is passed on to the program.
"""

import signal
import subprocess
import sys
import threading
import time

PERIOD_S = 3.0
HOLD_S = 1.5


def main():
    if len(sys.argv) < 2:
        sys.stderr.write("stall.py: usage: stall.py PROGRAM [ARGS...]\n")
        return 2
    child = subprocess.Popen(sys.argv[1:], stdout=subprocess.PIPE)
    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, lambda s, _f: child.send_signal(s))
    start = time.monotonic()
    held = bytearray()
    cond = threading.Condition()
    done = False

    def read():
        nonlocal done
        while chunk := child.stdout.read1(1 << 16):
            with cond:
                held.extend(chunk)
                cond.notify()
        with cond:
            done = True
            cond.notify()

    def closed_for():
        """Seconds until the output may go again; 0 while it may."""
        phase = (time.monotonic() - start) % PERIOD_S
        return 0 if phase < PERIOD_S - HOLD_S else PERIOD_S - phase

    threading.Thread(target=read, daemon=True).start()
    out = sys.stdout.buffer
    while True:
        with cond:
            while True:
                wait = closed_for()
                if wait:
                    cond.wait(wait)
                elif held or done:
                    break
                else:
                    cond.wait()
            chunk, finished = bytes(held), done
            held.clear()
        if chunk:
            try:
                out.write(chunk)
                out.flush()
            except BrokenPipeError:
                child.kill()
                break
        if finished:
            break
    code = child.wait()
    return 128 - code if code < 0 else code


if __name__ == "__main__":
    sys.exit(main())
