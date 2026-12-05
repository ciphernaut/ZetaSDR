#!/usr/bin/env python3
"""Generate channel-bank.svg, for contributors: one polyphase bank per source, its bins,
the channel stages that read them, and the direct path for what the bank cannot serve.

Checked against crates/zeta-core/src/bank.rs (`PFB_MIN_RATE_HZ`, `ChannelBank`),
node/mod.rs (`sync_bank`), crates/zeta-dsp/src/pfb.rs (`bins_for`, `BIN_MIN_HZ`),
crates/zeta-dsp/src/bank.rs (`bin_for`, `PfbBankFactory`) and the channel stage in
crates/zeta-dsp/src/channel.rs.

Run `python3 docs/diagrams/channel-bank.py`, or build.py for every figure.
"""
from __future__ import annotations
import pathlib, sys

from style import Fig, out_dir, wrap

HERE = pathlib.Path(__file__).parent
W, H = 1200, 550

TITLE = ("The channel bank. A source's IQ blocks feed one polyphase bank on its own thread, "
         "which splits the capture window into equally spaced bins. Each job's channel stage "
         "reads the bin nearest its band, and several jobs can share a bin. A job whose band is "
         "wider than a bin, or that the bank cannot serve for another reason, filters the "
         "job's IQ stream directly.")
f = Fig(W, H, TITLE)

f.text(30, 40, "The channel bank", size=22, bold=True)
f.text(30, 64, "One polyphase bank per source, made for its current capture window. Channel stages "
       "read its bins; what it cannot serve is filtered directly.", size=12.5, op=0.8)

# --- the feed and the bins ---------------------------------------------------------------
f.box(20, 104, 150, 62, "source\nIQ blocks", bold_first=True)
f.arrow([(170, 135), (200, 135)])
f.box(200, 96, 190, 78, "channel bank\nPfbBank, a thread per source", style="accent", bold_first=True)
f.arrow([(390, 135), (432, 135)])

f.heading(432, 92, "THE CAPTURE WINDOW IN BINS (8 SHOWN)")
BX0, BWID, NB = 432, 93, 8
for k in range(NB):
    f.box(BX0 + k * BWID, 104, BWID, 62, f"bin {k}", rx=4)

def bin_mid(k):
    return BX0 + k * BWID + BWID / 2

# --- the channel stages --------------------------------------------------------------------
f.text(20, 236, "A to D: the channel stages of four jobs.", size=11.5, italic=True, op=0.85)
f.text(20, 252, "Each picks its path when it starts.", size=11.5, italic=True, op=0.85)

A, B, C = bin_mid(2) - 22, bin_mid(2) + 24, bin_mid(4)
f.box(A - 20, 222, 40, 40, "A", style="dashed")
f.box(B - 20, 222, 40, 40, "B", style="dashed")
f.box(C - 20, 222, 40, 40, "C", style="dashed")
for x in (A, B, C):
    f.arrow([(x, 166), (x, 222)])
f.text(B + 32, 198, "A and B share bin 2", size=10.5, italic=True, op=0.85)
f.box(1000, 222, 180, 40, "D: wider than a bin", style="dashed")

for x in (A, B, C):
    f.arrow([(x, 262), (x, 300)], dashed=True)
f.arrow([(1090, 262), (1090, 300)], dashed=True)

# --- the two paths and the numbers ---------------------------------------------------------------
def listbox(x, y, w, h, title, items, style="plain", lead=None):
    f.rect(x, y, w, h, style, rx=10)
    f.text(x + 16, y + 24, title, size=13, bold=True)
    ty = y + 48
    if lead:
        for ln in wrap(lead, w - 8, 11.5, pad=24):
            f.text(x + 16, ty, ln, size=11.5)
            ty += 16
        ty += 4
    for it in items:
        for i, ln in enumerate(wrap(it, w - 20, 11.5, pad=24)):
            f.text(x + (28 if i else 16), ty, ("" if i else "· ") + ln, size=11.5)
            ty += 16
        ty += 3
    if ty - 16 > y + h - 8:
        print(f"warning: '{title}' runs to {ty - 16:.0f}, box ends {y + h}", file=sys.stderr)

listbox(20, 300, 380, 190, "The numbers", [
    "Bins: the largest power of two that keeps a bin at least 750 kHz wide, from 8 to 256.",
    "Bin spacing: the rate divided by the bins. A 16 Msps window has 16 bins of 1 MHz.",
    "Each bin's stream runs at twice the spacing: the bins overlap.",
    "A new capture window gets a new bank.",
])
listbox(432, 300, 468, 190, "Bank path", [
    "The channel stage subscribes to the bin nearest the centre of its band.",
    "It runs its fine filter on that bin's stream, at the bin rate, not the full rate.",
    "Several jobs can share one bin. Stopping a job leaves the bank and the other jobs running.",
    "job_context: channel.path is bank, with bin_hz.",
], style="accent")
listbox(920, 300, 260, 190, "Direct path", [
    "No bank: the window is under 2 Msps, or a scan holds the source.",
    "The band is wider than a bin.",
    "The band leaves the bank's band.",
    "out_rate_hz does not divide the bin rate.",
], lead="It filters the job's IQ stream at the full rate, when:")

f.text(30, 522, "source_list shows each bank's bin_hz, consumers and dropped blocks. "
       "job_context names a direct path's reason.", size=11.5, op=0.9)

out = out_dir(sys.argv, HERE)
(out / "channel-bank.svg").write_text(f.svg())
print("wrote", out / "channel-bank.svg")
