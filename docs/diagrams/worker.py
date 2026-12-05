#!/usr/bin/env python3
"""Generate worker.svg: the life of the child process that owns a SoapySDR radio, and what
the node does when a worker says hello after a fault.

Checked against crates/zeta-source-worker/src/supervisor.rs (`State`: `Starting`, `Live`,
`Waiting`; `start`, `live`, `ended`, `remeasure_from_here`), port.rs (`HELLO_TIMEOUT`,
`BACKOFF_FIRST`, `BACKOFF_MAX`, `ALIVE_RESET`, `STATUS_SILENCE`), serve.rs (the exit codes
3, 4 and 5), zeta-source-soapy's source.rs (`no samples for 1000 ms`) and
crates/zeta-core/src/node/recover.rs (`recover_source`, `resume_records`, the episode).

Run `python3 docs/diagrams/worker.py`, or build.py for every figure.
"""
from __future__ import annotations
import pathlib, sys

from style import Fig, out_dir, wrap

HERE = pathlib.Path(__file__).parent
W, H = 1240, 640

TITLE = ("The radio worker's life. The node spawns a zeta soapy-worker child for each "
         "SoapySDR radio. Its supervisor has three states: Starting (the child opens the device, "
         "measures its link when it has no figures, and says hello), Live (it streams), and "
         "Waiting (the source is faulted and the next spawn waits out a backoff). source_measure "
         "ends a live worker and starts one with no figures. A hello after a fault heals the "
         "source: the node restores the input, gain and pin and relaunches the jobs that failed.")
f = Fig(W, H, TITLE)

f.text(30, 40, "The radio worker's life", size=22, bold=True)
f.text(30, 64, "A SoapySDR radio runs in a child process. A crash in its driver ends the child, "
       "never the node.", size=12.5, op=0.8)

# --- left panel: the supervisor's states ---------------------------------------------------
f.rect(20, 84, 880, 420, "panel", rx=10)
f.heading(36, 108, "THE SUPERVISOR'S STATES, ONE PER RADIO")

f.box(40, 196, 130, 70, "the node attaches the source", size=11.5)
SX, SY, SW, SH = 214, 150, 250, 162
f.rect(SX, SY, SW, SH, "accent", rx=10)
f.text(SX + SW / 2, SY + 26, "Starting", size=15, bold=True, anchor="middle")
f.lines(SX + SW / 2, SY + 34, SH - 40,
        wrap("Spawn zeta soapy-worker. It opens the device, measures its link if it has no "
             "figures, then says hello within 150 s.", SW, 11.5), size=11.5)

LX, LY, LW, LH = 624, 150, 250, 162
f.rect(LX, LY, LW, LH, "accent", rx=10)
f.text(LX + LW / 2, LY + 26, "Live", size=15, bold=True, anchor="middle")
f.lines(LX + LW / 2, LY + 34, LH - 40,
        wrap("The worker streams IQ blocks to the node and writes a status every second. "
             "Jobs on the source run.", LW, 11.5), size=11.5)

WX, WY, WW, WH = 419, 370, 250, 118
f.rect(WX, WY, WW, WH, "plain", rx=10)
f.text(WX + WW / 2, WY + 24, "Waiting", size=15, bold=True, anchor="middle")
f.lines(WX + WW / 2, WY + 30, WH - 34,
        wrap("The source is faulted. The next spawn waits 1 s, doubling to 5 s, and every "
             "5 s while the device is absent.", WW, 11.5), size=11.5)

f.arrow([(170, 231), (SX, 231)])
f.arrow([(SX + SW, 231), (LX, 231)], "hello", lx=(SX + SW + LX) / 2, ly=224)
# Live -> Starting on source_measure (over the top)
f.arrow([(LX + 60, LY), (LX + 60, 124), (SX + SW - 60, 124), (SX + SW - 60, SY)])
f.text((SX + SW + LX) / 2, 140, "source_measure: end it, spawn one with no figures",
       size=10.5, anchor="middle", italic=True, op=0.85)
# Starting -> Waiting: ended before its hello
f.arrow([(SX + 60, SY + SH), (SX + 60, WY + 40), (WX, WY + 40)])
f.text(40, 344, "Ended before its hello:", size=10.5, italic=True, op=0.85)
for i, ln in enumerate(["no device (exit 3), open failed", "(exit 4), a crash, no hello in 150 s"]):
    f.text(40, 360 + i * 14, ln, size=10.5, italic=True, op=0.85)
# Live -> Waiting: the worker ended
f.arrow([(LX + 70, LY + LH), (LX + 70, WY + 40), (WX + WW, WY + 40)])
f.text(712, 344, "The worker ended:", size=10.5, italic=True, op=0.85)
for i, ln in enumerate(["device lost (exit 5), a crash,", "no status for 10 s"]):
    f.text(712, 360 + i * 14, ln, size=10.5, italic=True, op=0.85)
# Waiting -> Starting: the backoff is over
f.arrow([(WX + 70, WY), (WX + 70, 336), (SX + 150, 336), (SX + 150, SY + SH)])
f.text(WX + 80, 356, "the wait is over: spawn again", size=10.5, italic=True, op=0.85)

# --- right panel: the node on a hello after a fault ---------------------------------------------
RX = 920
f.rect(RX, 84, 300, 420, "panel", rx=10)
f.heading(RX + 16, 108, "WHEN A HELLO ENDS A FAULT")
steps = [
    "The fault ends. The source heals.",
    "The node sets the input, then the gain, from the source's record.",
    "It restores the pin.",
    "It relaunches the jobs that failed of this fault, each under its own id.",
    "Order: widest first, elastic after rigid, scans after both, attached jobs last.",
    "It logs: recovered: pin, gain, n jobs relaunched.",
]
y = 130
for i, s in enumerate(steps):
    lines = wrap(s, 252, 11.5, pad=0)
    f.text(RX + 18, y, f"{i + 1}.", size=11.5, bold=True)
    for ln in lines:
        f.text(RX + 38, y, ln, size=11.5)
        y += 15
    y += 10
f.box(RX + 16, 404, 268, 84, "Jobs you stopped, jobs that failed for their own reason and "
      "jobs from an earlier fault stay as they are.", size=11)

# --- notes ---------------------------------------------------------------------------------------
notes = [
    "The backoff starts again from 1 s after a worker that lived 60 s. A worker that keeps dying young keeps backing off.",
    "The figures a probe measured are cached. A respawn skips the probe unless the link now runs at another speed.",
    "While the source is faulted, every job on it fails with the fault and job_start is refused with it.",
]
y = 536
for n in notes:
    for ln in wrap(n, 1200, 11.5, pad=0):
        f.text(30, y, ln, size=11.5, op=0.9)
        y += 18

out = out_dir(sys.argv, HERE)
(out / "worker.svg").write_text(f.svg())
print("wrote", out / "worker.svg")
