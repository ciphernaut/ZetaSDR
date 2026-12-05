#!/usr/bin/env python3
"""Generate leases.svg: one source's capture window and what holds it (left), and how the
node decides a request for a band (right).

Checked against crates/zeta-core/src/lease.rs (`rigid_decision`, `conflict_options`,
`widen_locked`, `capture_for`), node/scan.rs (`scan_yields`) and the `source_ensure`,
`source_pin` and `job_start` notes in ops.rs.

Run `python3 docs/diagrams/leases.py`, or build.py for every figure.
"""
from __future__ import annotations
import pathlib, sys

from style import Fig, out_dir, wrap

HERE = pathlib.Path(__file__).parent
W, H = 1240, 740

TITLE = ("Leases. Left: one source's capture window, with two rigid jobs and a pin holding "
         "bands in it and the page's elastic spectrum following it; a request inside is "
         "granted without a tune, a request outside is decided. Right: the decision. With a "
         "rigid job or a pin on the source, a band inside the window is granted and any other "
         "band is a conflict; without one, the source tunes. The operator answers a conflict "
         "with widen, replace or another option.")
f = Fig(W, H, TITLE)

f.text(30, 40, "Leases: who can keep a source on a band", size=22, bold=True)
f.text(30, 64, "Left: one source and what holds it. Right: how the node decides a request for a band, "
       "under the source's gate.", size=12.5, op=0.8)

# --- left panel: the frequency strip ---------------------------------------------------
f.rect(20, 84, 540, 636, "panel", rx=10)
f.heading(36, 108, "ONE SOURCE, ITS CAPTURE WINDOW")

WX, WY, WW, WH = 70, 124, 360, 250
f.rect(WX, WY, WW, WH, "accent", rx=10)
f.text(WX + WW / 2, WY + 24, "capture window: centre ± width / 2", size=12.5, bold=True, anchor="middle")
f.box(86, 160, 104, 44, "job A: rigid")
f.box(202, 160, 76, 44, "pin")
f.box(290, 160, 124, 44, "job B: rigid")
f.text(WX + WW / 2, 224, "each holds its band; the window holds them all", size=10.5,
       anchor="middle", italic=True, op=0.85)
f.box(86, 238, 328, 44, "the page's spectrum: elastic, follows the window", size=11.5)
f.box(150, 298, 120, 40, "request C", style="dashed")
f.text(210, 360, "inside: granted, no tune", size=10.5, anchor="middle", italic=True, op=0.85)
f.box(446, 298, 100, 40, "request D", style="dashed")
f.text(496, 360, "outside: decided", size=10.5, anchor="middle", italic=True, op=0.85)

# the frequency axis
f.arrow([(40, 396), (540, 396)])
f.emit(f'<line x1="{WX + WW / 2}" y1="389" x2="{WX + WW / 2}" y2="403" stroke="currentColor" stroke-width="1.3"/>')
f.text(WX + WW / 2, 418, "centre", size=10.5, anchor="middle", op=0.85)
f.text(540, 418, "frequency", size=10.5, anchor="end", op=0.85)

f.heading(36, 452, "WHAT HOLDS A SOURCE")
notes = [
    "A rigid job holds its band: that is its lease.",
    "A pin is a lease that the operator holds. It is never one of the holders.",
    "An elastic job holds nothing. It follows the window, and relaunches when the source tunes.",
    "An attached job reads another job's stream. It holds no lease.",
    "A stepped scan at the source's own depth gives way to any request, then waits.",
    "A scan at another depth holds the whole source: every other request is a conflict.",
]
y = 474
for n in notes:
    for i, ln in enumerate(wrap(n, 500, 11.5, pad=16)):
        f.text(52 if i else 36, y, ("" if i else "· ") + ln, size=11.5)
        y += 15
    y += 6

# --- right panel: the decision ---------------------------------------------------------
f.rect(580, 84, 640, 636, "panel", rx=10)
f.heading(596, 108, "THE DECISION")

f.box(740, 120, 320, 40, "job_start or source_pin names a band", style="accent")
f.arrow([(900, 160), (900, 186)])
f.box(740, 186, 320, 46, "Does a rigid job or a pin hold the source?", style="ask", rx=18)

# no: only elastic jobs, or nothing
f.arrow([(740, 209), (700, 209), (700, 262)], "no", lx=720, ly=202)
f.box(596, 262, 208, 56, "Do elastic jobs follow a window that holds the band?", style="ask", rx=18)
# yes: the band against the window
f.arrow([(1060, 209), (1100, 209), (1100, 262)], "yes", lx=1080, ly=202)
f.box(996, 262, 208, 56, "Is the band inside the capture window?", style="ask", rx=18)

f.arrow([(700, 318), (700, 350)], "no", lx=710, ly=338, anchor="start")
f.box(596, 350, 208, 70, "Tune the source to the band. Elastic jobs relaunch on the new window.")
f.box(814, 350, 178, 56, "Granted: a lease, no tune", style="accent")
f.arrow([(804, 290), (870, 290), (870, 350)], "yes", lx=837, ly=284)
f.arrow([(996, 290), (940, 290), (940, 350)], "yes", lx=968, ly=284)

f.arrow([(1100, 318), (1100, 350)], "no", lx=1110, ly=338, anchor="start")
f.box(996, 350, 208, 70, "Could one window hold the band and the current window?", style="ask", rx=18)
f.arrow([(1040, 420), (1040, 438), (960, 438), (960, 456)], "yes", lx=1000, ly=432)
f.arrow([(1150, 420), (1150, 456)], "no", lx=1160, ly=442, anchor="start")
f.box(880, 456, 160, 64, "conflict, with the option to widen")
f.box(1060, 456, 144, 64, "conflict, naming the holders")
f.arrow([(960, 520), (960, 548)])
f.arrow([(1132, 520), (1132, 548)])
f.box(880, 548, 324, 50, "Nothing changes yet.\nThe operator picks an option:", style="ask", rx=18)

f.arrow([(900, 598), (900, 612), (694, 612), (694, 630)])
f.arrow([(1000, 598), (1000, 630)])
f.arrow([(1112, 598), (1112, 630)])
f.box(596, 630, 196, 78, "source_ensure with widen: the source retunes, and each holder restarts under its id.", size=11.5)
f.box(808, 630, 196, 78, "replace: the named holders stop under the gate, then the node decides again.", size=11.5)
f.box(1020, 630, 184, 78, "Or: stop a holder, unpin, or choose a band inside the window.", size=11.5)

side = [
    "A pin tunes even inside the window that elastic jobs follow.",
    "A rigid job that tunes a free source gets the width of the capture policy: fit or widest.",
]
y = 448
for n in side:
    for ln in wrap(n, 210, 11, pad=12):
        f.text(600, y, ln, size=11, italic=True, op=0.85)
        y += 14
    y += 8

out = out_dir(sys.argv, HERE)
(out / "leases.svg").write_text(f.svg())
print("wrote", out / "leases.svg")
