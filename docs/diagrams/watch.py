#!/usr/bin/env python3
"""Generate watch.svg: a watch job and its children, from a new signal to its decoder's
end, as a sequence of messages between four lifelines.

Checked against crates/zeta-core/src/node/watch.rs (the module docs; `run`, `signals`,
`verdict`, `place_decoder`, `start_free`, `decoders`; `RETRY_MS`, `RETRY_MAX`,
`dwell_scale`), crates/zeta-core/src/node/identify.rs (the module docs; the `candidate`
events, a proof leaving its child running), `IDENTIFY_MEASURE_MS`,
`IDENTIFY_DWELL_SCALES` and `WATCH_HOLD_MS_DEFAULT` in ops.rs, and `Proof` in modes/row.rs.

Run `python3 docs/diagrams/watch.py`, or build.py for every figure.
"""
from __future__ import annotations
import pathlib, sys

from style import Fig, out_dir, wrap

HERE = pathlib.Path(__file__).parent
W, H = 1240, 820

TITLE = ("A watch and its children. The watch's detect stage reports a new signal. The watch "
         "starts an identify job it owns on the signal, one at a time. Identify measures the "
         "band and tries each fitting mode row as a child job in score order. A row that proves "
         "keeps its child running, and identify ends with the verdict. The watch keeps that "
         "decoder in its capture, or starts the mode on a free source and stops the child. A "
         "signal no row proves is unknown and tried again after a minute, three times at most. "
         "When the signal has gone and the decoder stays silent for hold_ms, the watch stops it.")
f = Fig(W, H, TITLE)

f.text(30, 40, "A watch and its children", size=22, bold=True)
f.text(30, 64, "The default watch, which runs identify on each new signal. Time runs down the page.",
       size=12.5, op=0.8)

# --- the lifelines ---------------------------------------------------------------------------
LANES = {
    "detect": (130, "detect stage\nin the watch's graph"),
    "watch": (430, "watch job\nholds its band"),
    "identify": (730, "identify job\nowned by the watch"),
    "child": (1060, "row trials and\nthe kept decoder"),
}
TOP, BOTTOM = 92, 740
# The two frames below (y 516-656) span the right three lanes; their lifelines break there.
FRAMES = (516, 656)
for x, label in LANES.values():
    f.box(x - 100, TOP, 200, 50, label, style="accent", size=11.5, bold_first=True)
    spans = [(TOP + 50, BOTTOM)] if x < 330 else [(TOP + 50, FRAMES[0]), (FRAMES[1], BOTTOM)]
    for y1, y2 in spans:
        f.emit(f'<line x1="{x}" y1="{y1}" x2="{x}" y2="{y2}" stroke="currentColor" '
               f'stroke-width="1" stroke-dasharray="4 4" opacity="0.6"/>')

def msg(a, b, y, label, dashed=False, side=None):
    """An arrow from lane `a` to lane `b` at `y`, its label above it."""
    xa, xb = LANES[a][0], LANES[b][0]
    d = 8 if xb > xa else -8
    f.arrow([(xa + (4 if d > 0 else -4), y), (xb - d / 2, y)], dashed=dashed)
    lx = (xa + xb) / 2 if side is None else side
    f.text(lx, y - 7, label, size=11, anchor="middle", italic=True, op=0.9)

def self_note(lane, y, text, w=210, h=40):
    x = LANES[lane][0]
    f.box(x - w / 2, y, w, h, text, size=11)

def event(lane, y, text):
    """The event a lane publishes, as a note to the right of its line."""
    f.text(LANES[lane][0] + 10, y, text, size=10.5, op=0.85)

y = 176
msg("detect", "watch", y, "signal: new")
event("watch", y + 16, "a run of bins over the median persists")

y = 226
msg("watch", "identify", y, "start on the signal's centre")
event("watch", y + 16, "event identifying; one identify at a time")

y = 262
self_note("identify", y, "measure the band for 1 s, score the rows that fit")

y = 334
msg("identify", "child", y, "try each row as a child job, in score order")
event("identify", y + 16, "a candidate event per row")

y = 384
msg("child", "identify", y, "a row proves: its own proof event", dashed=True)

y = 434
msg("identify", "watch", y, "verdict: the mode and its job", dashed=True)
event("identify", y + 16, "identify ends; the proving child runs on")

# the placement
y = 484
msg("watch", "child", y, "keep it: in the capture, or on a free source", side=745)
event("watch", y + 16, "event decoding, placed: capture | free")

f.rect(330, 516, 880, 64, "dashed", rx=8)
f.text(342, 534, "decode_on: free", size=11, bold=True, op=0.85)
for i, ln in enumerate(wrap("The watch starts the mode on a free source, then stops the proving child. "
                            "When no source takes it, the child stays in the capture and the summary says why.",
                            860, 11, pad=0)):
    f.text(342, 552 + i * 15, ln, size=11)

f.rect(330, 592, 880, 64, "dashed", rx=8)
f.text(342, 610, "no row proves", size=11, bold=True, op=0.85)
for i, ln in enumerate(wrap("The verdict has no mode. The watch publishes unknown with the layer-1 features, "
                            "and tries the signal again after 60 s, three times at most, each run dwelling longer.",
                            860, 11, pad=0)):
    f.text(342, 628 + i * 15, ln, size=11)

y = 690
msg("detect", "watch", y, "signal: gone")
y = 724
msg("watch", "child", y, "stop it once it stays silent for hold_ms", side=745)
event("watch", y + 14, "event lost")

notes = [
    "The watch holds a rigid lease on its band. Its identify runs and their trials share that capture. "
    "A job_stop on the watch stops everything it started.",
    "hold_ms defaults to 120 s. A restart re-adopts the kept decoders instead of stopping them.",
]
y = 770
for n in notes:
    for ln in wrap(n, 1200, 11.5, pad=0):
        f.text(30, y, ln, size=11.5, op=0.9)
        y += 18

out = out_dir(sys.argv, HERE)
(out / "watch.svg").write_text(f.svg())
print("wrote", out / "watch.svg")
