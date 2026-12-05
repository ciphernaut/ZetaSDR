#!/usr/bin/env python3
"""Generate job-graph.svg: three jobs as graphs of stages, the StreamBus between them, and
an attached job reading one job's audio.

Checked against `JobKind::expand_voiced`, `demod_graph` and `expand_attached` in
crates/zeta-core/src/ops.rs, modes/pocsag_decode.json, node/launch.rs (one stream per
edge, the job's IQ stream), node/mod.rs (`sync_bank`), stream.rs and stage.rs.

Run `python3 docs/diagrams/job-graph.py`, or build.py for every figure.
"""
from __future__ import annotations
import pathlib, sys

from style import Fig, out_dir, wrap

HERE = pathlib.Path(__file__).parent
W, H = 1240, 640

TITLE = ("A job as a graph of stages. A source's capture window feeds the channel bank and "
         "each job's IQ stream. A pocsag_decode job runs a channel stage and a pocsag_decode "
         "stage; an fm_demod job runs a channel stage and an nbfm_demod stage; the elastic "
         "spectrum job runs one fft stage over the whole window. Their outputs are streams on "
         "the StreamBus. An attached transcribe job reads the audio stream and writes "
         "transcripts back to the bus, where the page and the logs read them.")
f = Fig(W, H, TITLE)

f.text(30, 40, "A job is a graph of stages", size=22, bold=True)
f.text(30, 64, "A job kind expands into a graph of stage kinds. Stages pass frames on the StreamBus. "
       "An attached job reads another job's stream.", size=12.5, op=0.8)

# --- the source and its window ---------------------------------------------------------
f.box(20, 262, 120, 56, "source", bold_first=True)
f.box(162, 236, 132, 108, "capture window\ncentre ± width/2\nset by the leases", style="accent", bold_first=True)
f.arrow([(140, 290), (162, 290)])

f.box(322, 110, 150, 112, "channel bank\none per source, for the current window, from 2 Msps", bold_first=True)
f.box(322, 420, 150, 76, "each job's IQ stream\nthe whole window", bold_first=True)
f.arrow([(294, 266), (308, 266), (308, 166), (322, 166)])
f.arrow([(294, 316), (308, 316), (308, 458), (322, 458)])

# --- three jobs --------------------------------------------------------------------------
def job(y, label):
    f.rect(500, y, 362, 100, "dashed", rx=10)
    f.text(514, y + 18, label, size=11, bold=True, op=0.85)

job(96, "job kind pocsag_decode (a mode row)")
f.box(516, 130, 112, 46, "channel")
f.box(676, 130, 168, 46, "pocsag_decode")
f.arrow([(628, 153), (676, 153)], "iq", ly=147)

job(214, "job kind fm_demod")
f.box(516, 248, 112, 46, "channel")
f.box(676, 248, 168, 46, "nbfm_demod")
f.arrow([(628, 271), (676, 271)], "iq", ly=265)

job(404, "job kind spectrum (elastic)")
f.box(676, 436, 168, 46, "fft")

f.arrow([(472, 153), (516, 153)], "a bin", lx=486, ly=145)
f.arrow([(472, 200), (488, 200), (488, 262), (516, 262)], "a bin", lx=480, ly=240, anchor="end")
f.arrow([(410, 420), (410, 352), (560, 352), (560, 294)], "direct, when no bin serves it",
        lx=574, ly=372, anchor="start", dashed=True)
f.arrow([(472, 459), (676, 459)], "the whole window", lx=574, ly=453)

# --- the bus -------------------------------------------------------------------------------
BX, BW = 892, 140
f.rect(BX, 96, BW, 432, "accent", rx=10)
f.text(BX + BW / 2, 118, "StreamBus", size=13, bold=True, anchor="middle")
pills = {"events": 153, "audio": 271, "transcripts": 362, "spectrum rows": 459}
for name, cy in pills.items():
    f.box(BX + 12, cy - 17, BW - 24, 34, name, size=11.5)
f.arrow([(844, 153), (BX + 12, 153)])
f.arrow([(844, 271), (BX + 12, 271)])
f.arrow([(844, 459), (BX + 12, 459)])

# --- the attached job and the readers ----------------------------------------------------------
AX = 1062
f.rect(AX, 96, 160, 318, "dashed", rx=10)
f.text(AX + 80, 114, "attached job", size=11, bold=True, anchor="middle", op=0.85)
f.text(AX + 80, 128, "transcribe, by job_attach", size=10.5, anchor="middle", op=0.85)
stages = ["stream_in", "denoise", "vad", "transcribe"]
for i, s in enumerate(stages):
    y = 142 + i * 66
    f.box(AX + 16, y, 128, 40, s)
    if i:
        f.arrow([(AX + 80, y - 26), (AX + 80, y)])
f.arrow([(BX + BW - 12, 271), (1048, 271), (1048, 162), (AX + 16, 162)])
f.arrow([(AX + 16, 360), (BX + BW - 12, 360)])
f.box(AX, 446, 160, 82, "readers: the page, stream_tail and the event logs")
f.arrow([(BX + BW, 487), (AX, 487)])

# --- notes -----------------------------------------------------------------------------------
notes = [
    "Every edge between two stages is a stream on the bus too, IQ included; the figure draws only each job's outputs.",
    "A channel stage reads a bin of the bank, or the job's IQ stream when no bin serves it. A bank bin is not a bus stream.",
    "A mode row's graph is data: pocsag_decode is a channel stage and one decoder stage. A transcribe job holds no lease.",
]
y = 566
for n in notes:
    for ln in wrap(n, 1200, 11.5, pad=0):
        f.text(30, y, ln, size=11.5, op=0.9)
        y += 18

out = out_dir(sys.argv, HERE)
(out / "job-graph.svg").write_text(f.svg())
print("wrote", out / "job-graph.svg")
