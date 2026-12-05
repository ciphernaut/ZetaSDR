#!/usr/bin/env python3
"""Generate the ZetaSDR overview: one node and what connects to it, at a glance (SVG).

The mudmap (mudmap.py) carries every flag and wire, and gen.py every crate. This figure
carries neither: a dozen boxes, one line each, for a reader meeting the project.

Edit the data below, run `python3 docs/architecture/overview.py`, commit the output.
"""
from __future__ import annotations
import html, pathlib, sys

HERE = pathlib.Path(__file__).parent
FONT = "Inter, 'Segoe UI', Helvetica, Arial, sans-serif"
W, H = 1200, 690
ACCENT = "#0f766e"

parts: list[str] = []
def emit(s: str): parts.append(s)
def esc(s: str) -> str: return html.escape(s, quote=False)

def wrap(text: str, width_px: float, size: float) -> list[str]:
    maxc = max(8, int((width_px - 24) / (size * 0.53)))
    out, line = [], ""
    for w in text.split():
        cand = (line + " " + w).strip()
        if len(cand) > maxc and line:
            out.append(line); line = w
        else:
            line = cand
    out.append(line)
    return out

def box(x, y, w, h, title, body, strong=False):
    size = 12.5 if strong else 11.5
    emit(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="9" fill="{ACCENT if strong else "currentColor"}" '
         f'fill-opacity="{0.12 if strong else 0.045}" stroke="{ACCENT if strong else "currentColor"}" stroke-width="{2.2 if strong else 1.2}"/>')
    emit(f'<text x="{x + w / 2}" y="{y + (30 if strong else 23)}" font-size="{19 if strong else 14}" font-weight="700" text-anchor="middle">{esc(title)}</text>')
    lines = wrap(body, w, size)
    top = y + (54 if strong else 42)
    need = (top - y) + len(lines) * (size + 3.5)
    if need > h + 2:
        print(f"warning: '{title}' needs {need:.0f} px, has {h}", file=sys.stderr)
    for i, ln in enumerate(lines):
        emit(f'<text x="{x + w / 2}" y="{top + i * (size + 3.5)}" font-size="{size}" text-anchor="middle" opacity="0.85">{esc(ln)}</text>')

def wire(x1, y1, x2, y2, label, both=False, lx=None, ly=None, anchor="middle"):
    emit(f'<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" stroke="currentColor" stroke-width="1.5" marker-end="url(#arrow)"'
         f'{" marker-start=\"url(#arrow-start)\"" if both else ""}/>')
    lx = (x1 + x2) / 2 if lx is None else lx
    ly = (y1 + y2) / 2 - 7 if ly is None else ly
    emit(f'<text x="{lx}" y="{ly}" font-size="10.5" text-anchor="{anchor}" opacity="0.8" font-style="italic">{esc(label)}</text>')

def heading(x, y, s, anchor="start"):
    emit(f'<text x="{x}" y="{y}" font-size="10.5" font-weight="700" letter-spacing="0.07em" text-anchor="{anchor}" opacity="0.6">{esc(s)}</text>')

# --- title ---------------------------------------------------------------------
emit('<text x="30" y="40" font-size="24" font-weight="800">ZetaSDR at a glance</text>')
emit('<text x="30" y="62" font-size="12.5" opacity="0.8">One node owns the radios. People and agents ask it for operations; it calls out for a model, for speech and for the licence register.</text>')

# --- the node --------------------------------------------------------------------
NX, NY, NW, NH = 400, 190, 400, 190
box(NX, NY, NW, NH, "ZetaSDR node",
    "zeta serve: one process that leases each radio's tuning to jobs. A job is a graph of stages: "
    "channelise, demodulate, decode, measure, classify, transcribe. It serves the page and one typed "
    "operation set over HTTP and websocket, and keeps its jobs across restarts.", strong=True)

# --- who asks (left) ---------------------------------------------------------------
LX, LW, BH = 30, 260, 96
heading(LX, 104, "WHO ASKS")
asks = [
    (116, "The web page", "A browser on any machine: waterfall, jobs, map, transcripts, and a pane to ask the node's agent."),
    (236, "CLI and scripts", "zeta on the command line, curl, Python: the same operations as the page."),
    (356, "An MCP agent", "A coding agent or chat client using zeta-mcp: one tool per operation."),
]
for y, t, b in asks:
    box(LX, y, LW, BH, t, b)
wire(LX + LW, 116 + BH / 2, NX, NY + 40, "HTTP + websocket", lx=352, ly=180, anchor="start")
wire(LX + LW, 236 + BH / 2, NX, NY + NH / 2, "HTTP", lx=345, ly=274)
wire(LX + LW, 356 + BH / 2, NX, NY + NH - 40, "MCP, then HTTP", lx=352, ly=396, anchor="start")

# --- what the node calls (right) -----------------------------------------------------
RX, RW = 910, 260
heading(RX, 104, "WHAT THE NODE CALLS")
calls = [
    (116, "LLM server", "Any OpenAI-compatible model, local or hosted. The node's agent turns a request into operations."),
    (236, "Speech to text", "A Whisper server over HTTP, a local speech daemon, or another node: voice channels become transcripts."),
    (356, "Licence register", "Who is licensed to transmit on a band, asked over MCP. Optional, and regional."),
]
for y, t, b in calls:
    box(RX, y, RW, BH, t, b)
wire(NX + NW, NY + 40, RX, 116 + BH / 2, "chat with tool calls", lx=848, ly=180, anchor="end")
wire(NX + NW, NY + NH / 2, RX, 236 + BH / 2, "audio in, text out", lx=855, ly=274)
wire(NX + NW, NY + NH - 40, RX, 356 + BH / 2, "MCP over HTTP", lx=848, ly=396, anchor="end")

# --- radios and programs (bottom) -------------------------------------------------------
BY, BW, BBH = 540, 205, 122
heading(30, 520, "WHERE THE SIGNAL COMES FROM")
heading(W - 30, 520, "WHAT DECODES IT", anchor="end")
below = [
    (160, "USB radio", "A HackRF, USRP B210 or LimeSDR on the node's host, through SoapySDR, in a worker process the node restarts.", "USB"),
    (385, "Radio on another host", "A second node at the antenna, a Pi with a LimeSDR say, lends its radio over the LAN.", "node to node"),
    (610, "KiwiSDR", "A shared HF receiver somewhere on the internet: 0 to 30 MHz, 12 kHz at a time.", "internet"),
    (835, "Decoder programs", "dump1090, the sonde decoders, OnAir and others run as child processes beside the built-in decoders.", "stdio"),
]
for x, t, b, _ in below:
    box(x, BY, BW, BBH, t, b)
for (x, _, _, lab), tx in zip(below, (470, 560, 640, 730)):
    cx = x + BW / 2
    left = cx < 600
    my = (BY + NY + NH) / 2
    mx = (cx + tx) / 2
    wire(cx, BY, tx, NY + NH, lab, both=(lab != "stdio"), lx=mx + (-12 if left else 12), ly=my + 4,
         anchor="end" if left else "start")

svg = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" role="img" '
       f'aria-label="ZetaSDR at a glance: a node in the middle; the web page, the CLI and an MCP agent ask it for operations; it calls an LLM server, a speech-to-text service and a licence register; its signal comes from a USB radio, a radio on another node or a KiwiSDR, and decoder programs run beside it." '
       f'font-family="{FONT}" fill="currentColor" style="color:#1b1f24">',
       '<defs>',
       '<marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M 0 0 L 10 5 L 0 10 z" fill="currentColor"/></marker>',
       '<marker id="arrow-start" viewBox="0 0 10 10" refX="1" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M 10 0 L 0 5 L 10 10 z" fill="currentColor"/></marker>',
       '</defs>',
       f'<rect x="0" y="0" width="{W}" height="{H}" fill="#fbfbf9"/>'] + parts + ['</svg>']
(HERE / "overview.svg").write_text("\n".join(svg))
print("wrote", HERE / "overview.svg")
