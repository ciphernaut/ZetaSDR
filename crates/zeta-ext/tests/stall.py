"""Run a program that stalls now and then: see stall_ffmpeg.

Usage: stall.py --hold|--stop PROGRAM [ARGS...]

Starts PROGRAM with ARGS, stdin and stderr its own. The stall runs to the end of each period
from the start:

--hold  1.5 s in every 3 s. Copies the program's stdout to its own as it comes, except in the stall, when it is
        kept and then written as fast as the reader takes it (bytes unchanged, only their
        time). It is written in small pieces, and the hold is checked before each, so a slow
        reader does not carry one write past the start of a hold. The program's stdout is
        read all the time, so the program itself is never held.
--stop  3 s in every 4 s. Stops the program itself (SIGSTOP) in the stall and lets it
        go on (SIGCONT) after, so it reads nothing and writes nothing meanwhile; its stdout
        is its own. 3 s, not 1.5: the program's input pipe (64 KiB, about 0.9 s of a
        70 kB/s service) and a node's inbox (64 frames, about 0.3 s of 5 ms frames) take
        nearly 1.5 s between them, so a 1.5 s stop lost only a few frames; and a stop that
        held a node's feed must outlast the second or so of sound its pacer holds ahead.

Exits with the program's status (128 + the signal when it was killed); a SIGTERM or SIGINT
is passed on to the program (after a SIGCONT, so a stopped program can take it).
"""

import signal
import subprocess
import sys
import threading
import time

PERIOD_S = 3.0
HOLD_S = 1.5
STOP_PERIOD_S = 4.0
STOP_S = 3.0
# The most written at once.
PIECE = 4096


def stalled_for(start, period=PERIOD_S, stall=HOLD_S):
    """Seconds until the stall that is on ends; 0 while there is none."""
    phase = (time.monotonic() - start) % period
    return 0 if phase < period - stall else period - phase


def until_stall(start, period, stall):
    """Seconds until the next stall begins; 0 while one is on."""
    phase = (time.monotonic() - start) % period
    return max(0.0, period - stall - phase)


def forward(child):
    def on(sig, _frame):
        child.send_signal(signal.SIGCONT)
        child.send_signal(sig)

    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, on)


def hold(argv):
    child = subprocess.Popen(argv, stdout=subprocess.PIPE)
    forward(child)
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

    threading.Thread(target=read, daemon=True).start()
    out = sys.stdout.buffer
    while True:
        with cond:
            while True:
                wait = stalled_for(start)
                if wait:
                    cond.wait(wait)
                elif held or done:
                    break
                else:
                    cond.wait()
            # A piece at a time, so a reader that takes it slowly (a pacer) does not keep
            # this write going past the start of the next hold.
            chunk = bytes(held[:PIECE])
            del held[:PIECE]
            finished = done and not held
        if chunk:
            try:
                out.write(chunk)
                out.flush()
            except BrokenPipeError:
                child.kill()
                break
        if finished:
            break
    return child.wait()


def stop(argv):
    child = subprocess.Popen(argv)
    forward(child)
    start = time.monotonic()
    stopped = False
    while True:
        wait = stalled_for(start, STOP_PERIOD_S, STOP_S)
        if bool(wait) != stopped:
            stopped = bool(wait)
            child.send_signal(signal.SIGSTOP if stopped else signal.SIGCONT)
        try:
            return child.wait(
                timeout=wait or until_stall(start, STOP_PERIOD_S, STOP_S) or 0.01
            )
        except subprocess.TimeoutExpired:
            pass


def main():
    if len(sys.argv) < 3 or sys.argv[1] not in ("--hold", "--stop"):
        sys.stderr.write("stall.py: usage: stall.py --hold|--stop PROGRAM [ARGS...]\n")
        return 2
    code = (hold if sys.argv[1] == "--hold" else stop)(sys.argv[2:])
    return 128 - code if code < 0 else code


if __name__ == "__main__":
    sys.exit(main())
