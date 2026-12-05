"""Shared style for the diagram generators: palette, font, text helpers, SVG frame.

Every generator imports this module, so every figure carries the same colours, the same
font stack and its own light and dark rules (an `@media (prefers-color-scheme: dark)`
block inside the SVG, so it reads in both GitHub themes).

Colours are CSS custom properties on the root `<svg class="zs">`; generators write
`INK`, `PAPER`, `ACCENT`, ... (the `var(...)` strings) where they need a colour, or
`currentColor` for ink.
"""
from __future__ import annotations
import html
import pathlib

FONT = "Inter, 'Segoe UI', Helvetica, Arial, sans-serif"

# The date stamp names a date and a release, never a commit hash.
AS_OF = "2026-12-01, v0.2.0 plus unreleased work"

PALETTE = {
    "light": {
        "ink": "#1b1f24", "paper": "#fbfbf9", "muted": "#5a6270",
        "accent": "#0f766e",   # teal
        "planned": "#b7791f",  # amber, planned work
        "local": "#0f766e", "remote": "#1d4ed8", "either": "#7c3aed",
    },
    "dark": {
        "ink": "#e6e8ec", "paper": "#14171c", "muted": "#9aa3b2",
        "accent": "#2dd4bf",
        "planned": "#e0a84a",
        "local": "#2dd4bf", "remote": "#7aa2ff", "either": "#b794f6",
    },
}

def var(name: str) -> str:
    return f"var(--zs-{name})"

INK, PAPER, MUTED = var("ink"), var("paper"), var("muted")
ACCENT, PLANNED = var("accent"), var("planned")
WHERE = {"LOCAL": var("local"), "REMOTE": var("remote"), "EITHER": var("either")}

def esc(s: str) -> str:
    return html.escape(s, quote=False)

def wrap(text: str, width_px: float, size: float, pad: float = 16) -> list[str]:
    """Greedy word wrap by an average glyph width of 0.53 em; a newline forces a break."""
    maxc = max(8, int((width_px - pad) / (size * 0.53)))
    out: list[str] = []
    for para in text.split("\n"):
        line = ""
        for w in para.split():
            cand = (line + " " + w).strip()
            if len(cand) > maxc and line:
                out.append(line); line = w
            else:
                line = cand
        out.append(line)
    return out

def _vars(mode: str) -> str:
    return "".join(f"--zs-{k}:{v};" for k, v in PALETTE[mode].items())

def svg_open(w, h, title: str) -> str:
    """The opening `<svg>`, its `<title>`, the light and dark rules and the paper background."""
    return (f'<svg xmlns="http://www.w3.org/2000/svg" class="zs" viewBox="0 0 {w} {h}" width="{w}" height="{h}" '
            f'role="img" aria-label="{html.escape(title, quote=True)}">\n'
            f'<title>{esc(title)}</title>\n'
            f'<style>svg.zs{{{_vars("light")}color:{INK};fill:currentColor;font-family:{FONT}}}'
            f'@media (prefers-color-scheme: dark){{svg.zs{{{_vars("dark")}}}}}</style>\n'
            f'<rect x="0" y="0" width="{w}" height="{h}" fill="{PAPER}"/>')

def markers(size: int = 7) -> str:
    """Arrow heads, `arrow` and `arrow-start`, in the current ink."""
    return ('<defs>'
            f'<marker id="arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="{size}" markerHeight="{size}" orient="auto-start-reverse"><path d="M 0 0 L 10 5 L 0 10 z" fill="currentColor"/></marker>'
            f'<marker id="arrow-start" viewBox="0 0 10 10" refX="1" refY="5" markerWidth="{size}" markerHeight="{size}" orient="auto-start-reverse"><path d="M 10 0 L 0 5 L 10 10 z" fill="currentColor"/></marker>'
            '</defs>')

def svg_close() -> str:
    return "</svg>"

def page_css() -> str:
    """The notes pages' custom properties, light and dark, from the same palette."""
    l, d = PALETTE["light"], PALETTE["dark"]
    return (f":root {{ color-scheme: light dark; --fg: {l['ink']}; --bg: {l['paper']}; --muted: {l['muted']}; --amber: {l['planned']}; {_vars('light')} }}\n"
            f"@media (prefers-color-scheme: dark) {{ :root {{ --fg: {d['ink']}; --bg: {d['paper']}; --muted: {d['muted']}; --amber: {d['planned']}; {_vars('dark')} }} }}")

def out_dir(argv: list[str], default: pathlib.Path) -> pathlib.Path:
    """`--out DIR` from argv, else `default`."""
    if "--out" in argv:
        p = pathlib.Path(argv[argv.index("--out") + 1])
        p.mkdir(parents=True, exist_ok=True)
        return p
    return default
