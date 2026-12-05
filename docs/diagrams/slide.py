#!/usr/bin/env python3
"""Generate the ZetaSDR slide: the whole system in five boxes, for a projector (SVG, 16:9).

overview.py is the figure for a reader; this is the one for a room. Large type, one idea a
box, three verbs on the arrows.

Edit the data below, run `python3 docs/architecture/slide.py`, commit the output.
"""
from __future__ import annotations
import html, pathlib

HERE = pathlib.Path(__file__).parent
FONT = "Inter, 'Segoe UI', Helvetica, Arial, sans-serif"
W, H = 1600, 900
INK, ACCENT, MUTED, PAPER = "#1b1f24", "#0f766e", "#5a6270", "#fbfbf9"

parts: list[str] = []
def emit(s: str): parts.append(s)
def esc(s: str) -> str: return html.escape(s, quote=False)

def box(x, y, w, h, title, items, strong=False):
    emit(f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="18" fill="{ACCENT if strong else INK}" '
         f'fill-opacity="{0.13 if strong else 0.045}" stroke="{ACCENT if strong else INK}" stroke-width="{4 if strong else 2}"/>')
    cx = x + w / 2
    emit(f'<text x="{cx}" y="{y + (74 if strong else 56)}" font-size="{50 if strong else 34}" font-weight="800" text-anchor="middle" '
         f'fill="{ACCENT if strong else INK}">{esc(title)}</text>')
    top = y + (132 if strong else 104)
    step = 44 if strong else 40
    for i, item in enumerate(items):
        emit(f'<text x="{cx}" y="{top + i * step}" font-size="{30 if strong else 27}" text-anchor="middle" fill="{INK}">{esc(item)}</text>')

def arrow(x1, y1, x2, y2, verb, lx, ly, both=False):
    emit(f'<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" stroke="{INK}" stroke-width="4" marker-end="url(#arrow)"'
         f'{" marker-start=\"url(#arrow-start)\"" if both else ""}/>')
    emit(f'<text x="{lx}" y="{ly}" font-size="27" font-style="italic" text-anchor="middle" fill="{MUTED}">{esc(verb)}</text>')

# --- title ---------------------------------------------------------------------
emit(f'<text x="{W / 2}" y="86" font-size="56" font-weight="800" text-anchor="middle" fill="{INK}">ZetaSDR</text>')
emit(f'<text x="{W / 2}" y="134" font-size="30" text-anchor="middle" fill="{MUTED}">A radio node that people and AI agents can ask: what is on the air, what is it, decode it</text>')

# --- the five boxes ----------------------------------------------------------------
NX, NY, NW, NH = 540, 250, 520, 300
box(NX, NY, NW, NH, "ZetaSDR node", ["finds signals", "identifies them", "decodes and transcribes"], strong=True)

SW, SH = 400, 230
box(50, NY + 35, SW, SH, "People and agents", ["web page", "command line", "AI agents (MCP)"])
box(W - 50 - SW, NY + 35, SW, SH, "AI and services", ["language model (LLM)", "speech to text (Whisper)", "licence register"])

RW_, RH_ = 1060, 190
RX_, RY_ = (W - RW_) / 2, 670
emit(f'<rect x="{RX_}" y="{RY_}" width="{RW_}" height="{RH_}" rx="18" fill="{INK}" fill-opacity="0.045" stroke="{INK}" stroke-width="2"/>')
emit(f'<text x="{W / 2}" y="{RY_ + 56}" font-size="34" font-weight="800" text-anchor="middle" fill="{INK}">Radios</text>')
third = RW_ / 3
for i, (name, what) in enumerate((("USB radio", "at the node"), ("Remote LimeSDR", "on another host"), ("KiwiSDR", "over the internet"))):
    cx = RX_ + third * (i + 0.5)
    emit(f'<text x="{cx}" y="{RY_ + 112}" font-size="30" font-weight="700" text-anchor="middle" fill="{INK}">{esc(name)}</text>')
    emit(f'<text x="{cx}" y="{RY_ + 150}" font-size="25" text-anchor="middle" fill="{MUTED}">{esc(what)}</text>')

# --- three verbs ---------------------------------------------------------------------
MY = NY + NH / 2
arrow(50 + SW + 8, MY, NX - 8, MY, "ask", (50 + SW + NX) / 2, MY - 18)
arrow(NX + NW + 8, MY, W - 50 - SW - 8, MY, "calls", (NX + NW + W - 50 - SW) / 2, MY - 18)
arrow(W / 2, RY_ - 26, W / 2, NY + NH + 14, "listens and tunes", W / 2 + 150, (RY_ + NY + NH) / 2 + 9, both=True)

svg = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" role="img" '
       f'aria-label="ZetaSDR in five boxes: people and agents ask the node; the node calls a language model, speech to text and a licence register; it listens to and tunes a USB radio, a remote LimeSDR or a KiwiSDR." '
       f'font-family="{FONT}">',
       '<defs>',
       f'<marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 0 L 10 5 L 0 10 z" fill="{INK}"/></marker>',
       f'<marker id="arrow-start" viewBox="0 0 10 10" refX="1" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 10 0 L 0 5 L 10 10 z" fill="{INK}"/></marker>',
       '</defs>',
       f'<rect x="0" y="0" width="{W}" height="{H}" fill="{PAPER}"/>'] + parts + ['</svg>']
(HERE / "slide.svg").write_text("\n".join(svg))
print("wrote", HERE / "slide.svg")
