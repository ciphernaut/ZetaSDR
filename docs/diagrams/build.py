#!/usr/bin/env python3
"""Run every diagram generator in this directory.

    python3 docs/diagrams/build.py            write the figures and pages here
    python3 docs/diagrams/build.py --check    write them to a temp dir; exit 1 naming any
                                              committed file that differs, and any
                                              committed SVG that no generator makes

Every `*.py` here is a generator except style.py (the shared style), build.py and
render_check.py. A generator takes `--out DIR`. With `uv` on the PATH, a normal run also
renders slide.svg to slide.png in Chromium (Playwright, through uv's inline dependencies);
without uv the PNG is left as it is. The check does not compare the PNG, which depends
on the machine's fonts.
"""
from __future__ import annotations
import filecmp, pathlib, shutil, subprocess, sys, tempfile

HERE = pathlib.Path(__file__).resolve().parent
NOT_GENERATORS = {"style.py", "build.py", "render_check.py"}
PNG_SCRIPT = """
import pathlib, sys
from playwright.sync_api import sync_playwright
svg, png = map(pathlib.Path, sys.argv[1:3])
with sync_playwright() as p:
    b = p.chromium.launch()
    pg = b.new_page(viewport={"width": 1600, "height": 900})
    pg.goto(svg.as_uri())
    pg.screenshot(path=str(png))
    b.close()
"""

def generators() -> list[pathlib.Path]:
    return sorted(p for p in HERE.glob("*.py") if p.name not in NOT_GENERATORS)

def run_all(out: pathlib.Path) -> None:
    for g in generators():
        r = subprocess.run([sys.executable, str(g), "--out", str(out)], capture_output=True, text=True)
        sys.stderr.write(r.stderr)
        if r.returncode:
            sys.exit(f"{g.name} failed")

def slide_png(svg: pathlib.Path, png: pathlib.Path) -> str:
    if not shutil.which("uv"):
        png.unlink(missing_ok=True)
        return "uv not found: slide.png removed"
    r = subprocess.run(["uv", "run", "--quiet", "--with", "playwright", "python", "-I", "-c", PNG_SCRIPT, str(svg), str(png)],
                       capture_output=True, text=True)
    if r.returncode:
        sys.stderr.write(r.stderr)
        sys.exit("slide.png: the Playwright render failed (is Chromium installed? "
                 "uv run --with playwright python -m playwright install chromium)")
    return "slide.png rendered"

def main() -> int:
    if "--check" in sys.argv:
        with tempfile.TemporaryDirectory() as t:
            tmp = pathlib.Path(t)
            run_all(tmp)
            bad = sorted(f.name for f in tmp.iterdir()
                         if not (HERE / f.name).exists() or not filecmp.cmp(f, HERE / f.name, shallow=False))
            orphans = sorted(f.name for f in HERE.glob("*.svg") if not (tmp / f.name).exists())
        for name in bad:
            print(f"differs from its generator's output: docs/diagrams/{name}", file=sys.stderr)
        for name in orphans:
            print(f"no generator makes it: docs/diagrams/{name}", file=sys.stderr)
        if bad:
            print("run: python3 docs/diagrams/build.py", file=sys.stderr)
        if orphans:
            print("add a generator that draws it, or remove it", file=sys.stderr)
        if bad or orphans:
            return 1
        print("clean")
        return 0
    run_all(HERE)
    print(slide_png(HERE / "slide.svg", HERE / "slide.png"))
    return 0

if __name__ == "__main__":
    sys.exit(main())
