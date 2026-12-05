#!/usr/bin/env python3
"""Generate federation.svg: node B uses a source of node A through `--source-node`, as a
sequence of the calls between them.

Checked against crates/zeta-source-node/src/port.rs (`NodePort::open`: one `source_list`
round trip, `proxy_capabilities`; `tune`: the cap check, a `passthrough` `job_start`, the IQ
subscription and the first packet's band within `TUNE_TIMEOUT`; `idle`: the `IDLE_GRACE`
before `job_stop`; `op_error`), crates/zeta-client (the bearer secret) and
crates/zeta-core/src/node/mod.rs (`NodeError::of_lease`: a refused tune reads
`source <id>: <error>`).

Run `python3 docs/diagrams/federation.py`, or build.py for every figure.
"""
from __future__ import annotations
import pathlib, sys

from style import Fig, out_dir

HERE = pathlib.Path(__file__).parent
W, H = 1240, 800

TITLE = ("Two nodes, one source. Node B names a source of node A with --source-node. At its "
         "start B asks A's source_list with A's secret and copies the source's capabilities, "
         "capped at 250 kHz. A job on B that needs the source makes B start a passthrough job "
         "on A's source, which A decides as any job_start. If the band fits, B subscribes to "
         "the job's IQ stream and receives VITA 49.2 packets; if not, B's request fails with "
         "A's refusal. A stream wider than the cap is stopped. When the last job on B's source stops, B stops the passthrough job "
         "after 2 s.")
f = Fig(W, H, TITLE)

f.text(30, 40, "Two nodes, one source", size=22, bold=True)
f.text(30, 64, "Node B uses source tone of node A as its own source a: "
       "--source-node a=tone@http://field-host:7979", size=12.5, op=0.8)

BX, AX = 330, 910          # the two lifelines
f.box(BX - 170, 86, 340, 52, "node B\nits source a: remote, push", style="accent", bold_first=True)
f.box(AX - 170, 86, 340, 52, "node A\nowns the source tone", style="accent", bold_first=True)
for x in (BX, AX):
    f.emit(f'<line x1="{x}" y1="138" x2="{x}" y2="770" stroke="currentColor" '
           f'stroke-width="1.1" stroke-dasharray="4 4" opacity="0.6"/>')


def call(y, frm, to, label, sub=None):
    """An arrow from lifeline `frm` to `to` at `y`, its label above it."""
    f.arrow([(frm, y), (to - 6 if to > frm else to + 6, y)])
    mid = (BX + AX) / 2
    f.text(mid, y - 8 - (15 if sub else 0), label, size=12, anchor="middle", bold=True)
    if sub:
        f.text(mid, y - 8, sub, size=11, anchor="middle", op=0.85)


def note(x, y, w, h, text, style="plain"):
    f.box(x, y, w, h, text, style=style, size=11.5)


# opening the source
f.heading(40, 166, "WHEN B STARTS")
call(196, BX, AX, "source_list", "with A's secret, from ZETA_NODE_SECRET_A")
call(240, AX, BX, "A's sources", "B copies tone's capabilities; max_bandwidth_hz is capped at 250 kHz")

# a job asks for a band
f.heading(40, 284, "A JOB ON B NEEDS A BAND")
note(40, 294, 270, 62, "A band wider than the cap fails out_of_range on B. Nothing is sent.")
call(346, BX, AX, "job_start: passthrough on tone", "centred and as wide as the request")
note(930, 362, 280, 50, "A decides it as any job_start, under its own leases.", style="ask")

# the two outcomes
f.rect(60, 424, 1140, 236, "dashed", rx=6)
f.text(76, 446, "the band fits", size=11.5, bold=True, op=0.8)
call(478, AX, BX, "the passthrough job's id", "the job holds A's lease: A's source_list names it")
call(522, BX, AX, "subscribe to its IQ stream", "GET /stream/{id}?format=binary, with credit")
call(566, AX, BX, "VITA 49.2 packets", "a context packet first, then IQ, one websocket message each")
note(76, 494, 236, 78, "B waits up to 10 s for the first packet. A rate above the cap stops the job: out_of_range.")
f.emit('<line x1="60" y1="590" x2="1200" y2="590" stroke="currentColor" stroke-width="1.1" '
       'stroke-dasharray="5 4"/>')
f.text(76, 610, "it does not fit", size=11.5, bold=True, op=0.8)
call(640, AX, BX, "conflict, naming A's holders", "B's request fails: source a: remote node <url>: <A's error>")

# the end
f.heading(40, 690, "THE LAST JOB ON B'S SOURCE STOPS")
note(40, 700, 270, 50, "B waits 2 s, so a job that restarts keeps the stream.")
call(740, BX, AX, "job_stop", "the passthrough job")

out = out_dir(sys.argv, HERE)
(out / "federation.svg").write_text(f.svg())
print("wrote", out / "federation.svg")
