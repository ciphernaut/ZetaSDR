#!/usr/bin/env python3
"""Generate state-dir.svg: the files and folders of a node's state directory (left), and what
`zeta serve` does with them, in order, when it starts (right).

Checked against crates/zeta-core/src/node/mod.rs (`open_with_handle`: the stores it opens and
the restore order), node/persist.rs (the job records, policies and set instances),
node/recover.rs (`resume_records`: the relaunch order), node/jsonlog.rs (the logs),
bursts.rs, packets.rs, signatures.rs, sessions.rs, station.rs, zeta/src/serve_lock.rs and
zeta/src/main.rs (the lock and the run directory).

Run `python3 docs/diagrams/state-dir.py`, or build.py for every figure.
"""
from __future__ import annotations
import pathlib, sys

from style import Fig, out_dir, wrap

HERE = pathlib.Path(__file__).parent
W, H = 1240, 780

TITLE = ("The state directory and a restart. Left: the files and folders of a node's state "
         "directory, grouped as the node's own state, the stores that expire by themselves, the "
         "logs and the working files. Right: what zeta serve does when it starts, in order: take "
         "serve.lock and load the modes, read the job records, open the stores, restore each source's capture "
         "policy, input, gain and pin, retune each unpinned source for its rigid jobs, then "
         "relaunch the jobs: rigid widest first, elastic, scans, jobs on no source, attached "
         "jobs last.")
f = Fig(W, H, TITLE)

f.text(30, 40, "The state directory, and what a restart does with it", size=22, bold=True)
f.text(30, 64, "Left: what the directory holds. Right: what zeta serve does with it when it starts, "
       "in order.", size=12.5, op=0.8)

# --- left panel: the tree ----------------------------------------------------------------
PANELS_AT = len(f.parts)  # the two panels go in here, under everything, once sized
f.heading(36, 108, "<STATE-DIR>/, BY DEFAULT ~/.local/state/zetasdr")

NAME_X, WHAT_X, WHAT_W = 52, 236, 356


def group(y, label, rows, style):
    """A group box at `y`, sized to its label and its `name | what` lines; returns its bottom."""
    wrapped = [(name, wrap(what, WHAT_W, 11.5, pad=0)) for name, what in rows]
    h = 34 + sum(15 * len(ls) + 7 for _, ls in wrapped) + 6
    f.rect(36, y, 568, h, style, rx=8)
    f.text(48, y + 20, label, size=11, bold=True, op=0.8)
    yy = y + 42
    for name, ls in wrapped:
        f.text(NAME_X, yy, name, size=12, bold=True)
        for i, ln in enumerate(ls):
            f.text(WHAT_X, yy + i * 15, ln, size=11.5)
        yy += 15 * len(ls) + 7
    return y + h


y = group(122, "The node's own state: back it up", [
    ("jobs/<id>.json", "one record per job: its kind, band, state and context"),
    ("sources/<id>.json", "pin, gain, input, capture policy and the measured figures"),
    ("station.json", "the station's position"),
    ("handler-policy.json", "the handler policy"),
    ("choice-policy.json", "the choice policy"),
    ("set-instances/", "one file per running set"),
    ("modes-checked.json", "when each program row last passed zeta modes check"),
], "accent")

y = group(y + 12, "Stores that expire by themselves", [
    ("bursts/", "stored captures: SigMF pairs and index.json (256 MiB, 7 days)"),
    ("packets/", "packet files: pcapng and index.json (4 GiB)"),
    ("signatures/", "learned signatures, one file each"),
    ("sessions/", "what each exploration job saw; goes with its captures"),
], "plain")

y = group(y + 12, "Logs: JSON lines, each rotated once to <name>.1", [
    ("ops.log", "every applied operation (8 MiB)"),
    ("events.log", "every event of every source (32 MiB)"),
    ("transcripts.log", "every transcript (8 MiB)"),
], "plain")

y = group(y + 12, "Working files: never back them up", [
    ("serve.lock", "the pid of the zeta serve that owns the directory"),
    ("run/", "a private folder per program run, for its fifo"),
    ("stt/", "audio handed to the speech daemon"),
    ("av-trial.json, av-trial/", "the video trials' cached record and sources"),
], "dashed")
LEFT_BOTTOM = y

# --- right panel: the restart ------------------------------------------------------------
f.heading(656, 108, "WHEN ZETA SERVE STARTS, IN ORDER")

steps = [
    "Take serve.lock, or exit if a live serve holds it. Check run/. "
    "Load the modes, with modes-checked.json.",
    "Read jobs/. Remove leftover temp files and transient records. "
    "Mark a running packets, replay or choose job stopped: it never resumes.",
    "Read the station, the policies and sources/. Open bursts/, packets/, "
    "signatures/ and sessions/. Load the sets and set-instances/.",
    "Attach each source. Restore its capture policy, then its input, its gain and its pin.",
    "Tune each source with no pin to one capture window that holds its rigid jobs.",
    "Relaunch the jobs: rigid ones widest first, then elastic jobs, scans, "
    "jobs on no source, and attached jobs last.",
    "Start watching each radio's worker: a source that heals relaunches the jobs that failed with it.",
]
y = 124
BX, BW = 700, 500
for i, s in enumerate(steps, 1):
    lines = wrap(s, BW, 12, pad=24)
    h = max(44, int(len(lines) * 15.6 + 18))
    style = "accent" if i in (4, 6) else "plain"
    f.rect(BX, y, BW, h, style, rx=8)
    f.lines(BX + 14, y, h, lines, size=12, anchor="start")
    f.rect(662, y + h / 2 - 14, 28, 28, "plain", rx=14)
    f.text(676, round(y + h / 2 + 4.5, 1), str(i), size=13, bold=True, anchor="middle")
    if i < len(steps):
        f.arrow([(676, y + h / 2 + 14), (676, y + h + 14 + 8)])
    y += h + 14

notes = [
    "A one-shot command reads the same directory and resumes nothing. While serve.lock is live, "
    "a one-shot that would change the state exits 2.",
    "A job that fails to relaunch keeps its record, failed, with the reason.",
]
y += 8
for n in notes:
    for ln in wrap(n, 540, 11, pad=12):
        f.text(660, y, ln, size=11, italic=True, op=0.85)
        y += 14
    y += 6

for x, w in ((20, 600), (640, 580)):
    f.rect(x, 84, w, LEFT_BOTTOM + 16 - 84, "panel", rx=10)
    f.parts.insert(PANELS_AT, f.parts.pop())
f.h = LEFT_BOTTOM + 36
out = out_dir(sys.argv, HERE)
(out / "state-dir.svg").write_text(f.svg())
print("wrote", out / "state-dir.svg")
