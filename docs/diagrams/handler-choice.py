#!/usr/bin/env python3
"""Generate handler-choice.svg: how a start of a mode picks the handler that decodes it.

Checked against crates/zeta-core/src/modes/policy.rs (`pick`, `choose`, `reported`,
`passed_over`, `unready`), modes/handler_file.rs (`own_handler_id`, `BUILTIN`,
`NO_DECODER`), modes/handlers.rs (the program lookup and the version floor), modes/mod.rs
(`NO_DECODER_REASON`) and the `handler`, `needs` and `beside` notes of `job_start` in
ops.rs.

Run `python3 docs/diagrams/handler-choice.py`, or build.py for every figure.
"""
from __future__ import annotations
import pathlib, sys

from style import Fig, out_dir, wrap

HERE = pathlib.Path(__file__).parent
W, H = 1240, 600

TITLE = ("How a handler is chosen. A mode has the mode row's own handler and one per handler "
         "file entry that lists it. A handler that is not ready is passed over with its reason, "
         "and so is one without an output the start needs. The policy ranks the rest: the "
         "mode's ranking, the node-wide ranking, in-process before a program, then list order. "
         "job_start runs the first. A start that names a handler skips the ranking, and Send to "
         "starts a named handler beside a running job.")
f = Fig(W, H, TITLE)

f.text(30, 40, "How a handler is chosen", size=22, bold=True)
f.text(30, 64, "A start of a mode with no handler named. The node asks the same questions "
       "of every handler of the mode.", size=12.5, op=0.8)

# --- the main flow ----------------------------------------------------------------------
Y, BH = 110, 150
f.box(20, Y, 190, BH, "job_start of a mode\nhandler: null\nneeds: the outputs the job must give", style="accent", size=11.5, bold_first=True)
f.box(240, Y, 220, BH, "The mode's handlers\nThe row's own: builtin, or its program (dump1090). "
      "Then one for each handler file entry that lists the mode.", size=11.5, bold_first=True)
f.box(490, Y, 190, BH, "Is it ready?\nIt is not broken, and the programs it needs are found, "
      "at the least version its block names.", style="ask", size=11.5, bold_first=True, rx=18)
f.box(710, Y, 190, BH, "Outputs it needs?\nDoes it give each kind in needs: event, packet or audio?", style="ask",
      size=11.5, bold_first=True, rx=18)
f.box(930, Y, 290, BH, "Rank the handlers left\n1. the mode's own ranking\n2. the node-wide ranking\n"
      "3. in-process before a program\n4. list order: the row's own first", size=11.5, bold_first=True)

mid = Y + BH / 2
f.arrow([(210, mid), (240, mid)])
f.arrow([(460, mid), (490, mid)])
f.arrow([(680, mid), (710, mid)], "yes", lx=695, ly=mid - 8)
f.arrow([(900, mid), (930, mid)], "yes", lx=915, ly=mid - 8)

# passed over
f.arrow([(585, Y + BH), (585, 300)], "no", lx=595, ly=Y + BH + 22, anchor="start")
f.arrow([(805, Y + BH), (805, 300)], "no", lx=815, ly=Y + BH + 22, anchor="start")
f.box(490, 300, 410, 56, "Passed over, with why: its reason (unavailable or broken), or outputs no <kind>",
      size=11.5)

# the outcome
f.arrow([(1075, Y + BH), (1075, 300)])
f.box(930, 300, 290, 56, "job_start runs the first. The job's record names its handler.",
      style="accent", size=11.5)
f.box(930, 386, 290, 74, "None left: the start fails with no_handler, naming each handler and why.",
      size=11.5)
f.arrow([(695, 356), (695, 423), (930, 423)], "when every handler is passed over", lx=704, ly=446,
        anchor="start")

# --- the two other ways in --------------------------------------------------------------
f.rect(20, 300, 440, 160, "panel", rx=10)
f.heading(36, 324, "TWO STARTS THAT SKIP THE RANKING")
other = [
    ("A named handler.", "handler: <id> runs that handler. The start is refused if it is not ready "
     "or lacks an output in needs."),
    ("Send to.", "beside: <job> with a named handler starts a second job on the running job's "
     "band. It tunes nothing, and both share a group."),
]
y = 348
for head, body in other:
    f.text(36, y, head, size=11.5, bold=True)
    y += 16
    for ln in wrap(body, 420, 11.5, pad=0):
        f.text(36, y, ln, size=11.5)
        y += 15
    y += 10

# --- notes ---------------------------------------------------------------------------------
notes = [
    "The node-wide ranking counts only for a handler that gives every output the row's own handler gives. "
    "An events-only handler cannot take the speech away from every voice job.",
    "A mode is ready while any of its handlers is ready. modes_list shows the handler a start with "
    "nothing named runs now.",
    "A row with no decoder of its own has no handler of its own. It runs only through a handler file's entry.",
]
y = 500
for n in notes:
    for ln in wrap(n, 1200, 11.5, pad=0):
        f.text(30, y, ln, size=11.5, op=0.9)
        y += 18

out = out_dir(sys.argv, HERE)
(out / "handler-choice.svg").write_text(f.svg())
print("wrote", out / "handler-choice.svg")
