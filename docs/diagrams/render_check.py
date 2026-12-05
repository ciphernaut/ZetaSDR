#!/usr/bin/env -S uv run --script
# /// script
# dependencies = ["playwright"]
# ///
"""Render each SVG in Chromium and fail when text leaves its box or the canvas.

    uv run docs/diagrams/render_check.py docs/diagrams/*.svg

Each SVG is drawn at 1x, light and dark, in three font stacks: the file's own, the same
without Inter, and the generic sans-serif alone. A `<text>` fails when its bounding box
leaves the canvas, or leaves the smallest outlined `<rect>` (or opaque chip) that holds its centre; the
unoutlined layer bands are backdrops that arrow labels may straddle. It needs one
Chromium: `uv run --with playwright python -m playwright install chromium`.
"""
from __future__ import annotations
import pathlib, sys
from playwright.sync_api import sync_playwright

STACKS = {
    "default stack": "",
    "Inter blocked": "svg.zs{font-family:'Segoe UI',Helvetica,Arial,sans-serif !important}",
    "sans-serif only": "svg.zs{font-family:sans-serif !important}",
}
TOL = 0.75

JS = r"""
(tol) => {
  const svg = document.documentElement;
  const vb = svg.viewBox.baseVal;
  const rects = [...svg.querySelectorAll('rect[stroke], rect[fill^="var(--zs-"]:not([fill-opacity])')].map(r => ({
    x: +r.getAttribute('x'), y: +r.getAttribute('y'), w: +r.getAttribute('width'), h: +r.getAttribute('height'),
    solid: !r.hasAttribute('fill-opacity') && !r.hasAttribute('stroke') ? getComputedStyle(r).fill : null}))
    .filter(r => r.w < vb.width - 1 || r.h < vb.height - 1);
  const bad = [];
  const rgb = c => (c.match(/[\d.]+/g) || [0, 0, 0]).slice(0, 3).map(Number);
  const lum = c => { const [r, g, b] = rgb(c).map(v => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; });
                     return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
  const contrast = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
  const paper = getComputedStyle(svg.querySelector('rect')).fill;
  for (const t of svg.querySelectorAll('text')) {
    const s = t.textContent.trim();
    if (!s) continue;
    const b = t.getBBox();
    const cx = b.x + b.width / 2, cy = b.y + b.height / 2;
    if (b.x < -tol || b.y < -tol || b.x + b.width > vb.width + tol || b.y + b.height > vb.height + tol)
      bad.push(`leaves the canvas: "${s.slice(0, 50)}"`);
    const inside = rects.filter(r => cx >= r.x && cx <= r.x + r.w && cy >= r.y && cy <= r.y + r.h)
      .sort((a, c) => a.w * a.h - c.w * c.h)[0];
    const disc = [...svg.querySelectorAll('circle')].find(c => Math.hypot(cx - +c.getAttribute('cx'), cy - +c.getAttribute('cy')) < +c.getAttribute('r'));
    const ink = getComputedStyle(t).fill, bg = disc ? getComputedStyle(disc).fill : inside && inside.solid || paper;
    if (contrast(ink, bg) < 3) bad.push(`unreadable ${ink} on ${bg}: "${s.slice(0, 50)}"`);
    if (inside && (b.x < inside.x - tol || b.x + b.width > inside.x + inside.w + tol ||
                   b.y < inside.y - tol || b.y + b.height > inside.y + inside.h + tol))
      bad.push(`leaves its box (${Math.round(inside.x)},${Math.round(inside.y)} ${Math.round(inside.w)}x${Math.round(inside.h)}): "${s.slice(0, 50)}"`);
  }
  return bad;
}
"""

STYLE_JS = """(css) => {
  const st = document.createElementNS('http://www.w3.org/2000/svg', 'style');
  st.textContent = css;
  document.documentElement.appendChild(st);
}"""

def main(paths: list[str]) -> int:
    if not paths:
        print(__doc__)
        return 2
    failures = 0
    with sync_playwright() as p:
        browser = p.chromium.launch()
        for path in map(pathlib.Path, paths):
            for scheme in ("light", "dark"):
                ctx = browser.new_context(color_scheme=scheme, device_scale_factor=1)
                page = ctx.new_page()
                for stack, css in STACKS.items():
                    page.goto(path.resolve().as_uri())
                    if css:
                        page.evaluate(STYLE_JS, css)
                    page.evaluate("document.fonts.ready")
                    for msg in sorted(set(page.evaluate(JS, TOL))):
                        failures += 1
                        print(f"{path} [{scheme}, {stack}]: {msg}")
                ctx.close()
        browser.close()
    if failures:
        print(f"{failures} text problem(s)", file=sys.stderr)
        return 1
    print(f"ok: {len(paths)} svg(s), light and dark, {len(STACKS)} font stacks")
    return 0

if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
