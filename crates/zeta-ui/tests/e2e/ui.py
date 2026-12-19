"""End-to-end scenarios for the ZetaSDR web app, driven by Playwright (headless Chromium).

Usage: python3 ui.py <node-url> <secret> [scenario]

Runs every `scenario_*` function (or only those named, comma-separated, with or without the
`scenario_` prefix) against a running `zeta serve`, each in a fresh browser context. Prints `PASS <name>`
or `FAIL <name>: <reason>` (plus the browser console errors) and exits 1 on the first failure.
Run by `cargo test -p zeta --test ui`, which starts the node with the `tone`, `aprs`, `wfm`
(wideband FM, 1 kHz tone with pilot, 240 kHz at 104.9 MHz) and `pocsag` (a 1200-baud page
`HELLO ZETA` to address 1234567, 48 kHz at 148.6375 MHz) and `speech` (speech-like bursts,
wideband FM, 240 kHz at 104.7 MHz) fixtures, `retune` (the tone recording at 250 MHz,
tunable over 200-300 MHz: a tune moves its capture's centre), `scanner` (the tone recording
tunable over 50-150 MHz: the source automatic scans around `tone` pick), `cb` (the tone
recording at 476.9 MHz), `quiet` (low complex noise at 20 MHz, which `measure` labels `noise`:
a fitted demodulator finds no signal there), and a fake speech daemon (`--stt-socket`,
answering `what sources are there`), passes the node's
state directory in ZETA_UI_STATE_DIR, and the URL of a second node started without a speech
daemon (with the `speech` source) in ZETA_UI_URL_NOSTT (for the "no daemon" scenarios), and
the URL of a third node with the `cb` source whose `--llm-url` is a request-keyed fake model in
ZETA_UI_URL_LLM (for the `/ask` scenarios), and a node whose ring is a few seconds
(`--ring-budget-mb 1`) in ZETA_UI_URL_SHORTRING.
"""

import base64
import itertools
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
import zlib

from playwright.sync_api import expect, sync_playwright

expect.set_options(timeout=10_000)

TIMEOUT_MS = 10_000
CHROMIUM_ARGS = [
    "--autoplay-policy=no-user-gesture-required",
    "--use-fake-device-for-media-stream",
    "--use-fake-ui-for-media-stream",
]
WIDE = {"width": 1280, "height": 800}
NARROW = {"width": 390, "height": 844}


# ---- helpers ---------------------------------------------------------------------------

def http_json(url, secret, path, body=None):
    """GET (or POST `body` as JSON to) `url + path` with the bearer; the decoded reply."""
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(url + path, data=data,
                                 headers={"Authorization": "Bearer " + secret,
                                          "Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=10) as resp:
        return json.loads(resp.read())


# The demo station, Brisbane Airport: ui.rs `station_set`s the node to it at start, and a
# scenario that clears or moves the station puts it back.
DEMO_STATION = {"lat": -27.3842, "lon": 153.1175, "alt_m": 4.0}


def set_demo_station(url, secret):
    http_json(url, secret, "/op", {"op": "station_set", **DEMO_STATION, "region": "AU",
                                   "antennas": None})


def login(page, url, secret):
    page.goto(url + "/ui/")
    expect(page.locator("#login")).to_be_visible()
    page.fill("#secret", secret)
    page.click("#connect")
    expect(page.locator("#login")).to_be_hidden()


def footprint(page):
    return page.evaluate("document.documentElement.dataset.footprint")


# ---- scenarios -------------------------------------------------------------------------

# Must run first: it asserts the node has no websocket open at all, and the later scenarios
# open the ops stream. `scenarios()` keeps definition order, so keep this one at the top.
def scenario_wrong_secret_shows_error_and_starts_nothing(page, url, secret):
    page.goto(url + "/ui/")
    expect(page.locator("#login")).to_be_visible()
    page.fill("#secret", "nope")
    page.click("#connect")
    expect(page.locator("#login-error")).to_contain_text("secret rejected")
    expect(page.locator("#login")).to_be_visible()
    stored = page.evaluate("sessionStorage.getItem('zeta.secret')")
    assert stored is None, f"wrong secret was stored: {stored!r}"
    page.wait_for_timeout(500)
    health = http_json(url, secret, "/health")
    assert health["ws_connections"] == 0, f"websocket opened: {health}"
    jobs = http_json(url, secret, "/op", {"op": "job_list"})
    running = [j for j in jobs["value"] if j["state"]["status"] == "running"]
    assert running == [], f"jobs started: {running}"


def scenario_login_and_tabs(page, url, secret):
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    expect(page.locator('.src-tab[data-id="aprs"]')).to_be_visible()
    assert footprint(page) == "wide", f"footprint {footprint(page)!r}"
    expect(page.locator("#side")).to_be_visible()
    expect(page.locator("#cmd")).to_be_visible()
    # Selecting a tab marks it and survives a reload (secret and selection in sessionStorage).
    page.click('.src-tab[data-id="aprs"]')
    expect(page.locator('.src-tab[data-id="aprs"]')).to_have_attribute("aria-selected", "true")
    page.reload()
    expect(page.locator("#login")).to_be_hidden()
    expect(page.locator('.src-tab[data-id="aprs"]')).to_have_attribute("aria-selected", "true")
    # The secret is not left in the (hidden) login field.
    assert page.input_value("#secret") == "", "secret left in #secret"
    # Wide tabs show the tune range, not the compact centre.
    expect(page.locator('.src-tab[data-id="aprs"] .range')).to_be_visible()
    expect(page.locator('.src-tab[data-id="aprs"] .centre')).to_be_hidden()


def scenario_command_line_applies_op(page, url, secret):
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    page.keyboard.press("Control+k")
    expect(page.locator("#cmd")).to_be_focused()
    page.keyboard.type('{"op":"source_list"}')
    page.keyboard.press("Enter")
    expect(page.locator("#transcript")).to_contain_text(SOURCE_LIST_OK)
    # An op error shows its name and field, marked as an error.
    page.fill("#cmd", json.dumps({"op": "job_start", "kind": "measure", "source": "tone",
                                  "center_hz": 1, "bandwidth_hz": 10000,
                                  "deviation_hz": None, "sideband": None,
                                  "elastic": False, "replace": []}))
    page.press("#cmd", "Enter")
    err = page.locator("#transcript .line.error", has_text="out_of_range")
    expect(err).to_contain_text("center_hz")
    # Free text goes to /ask; this node has no LLM, so its 503 message shows.
    page.fill("#cmd", "what is on 100 MHz?")
    page.press("#cmd", "Enter")
    expect(page.locator("#transcript .line.user", has_text="what is on 100 MHz?")).to_be_visible()
    expect(page.locator("#transcript .line.assistant.error")).to_contain_text("--llm-url")
    # A job started from the command line appears in the jobs list and can be stopped there.
    page.fill("#cmd", json.dumps({"op": "job_start", "kind": "measure", "source": "tone",
                                  "center_hz": 100_000_000, "bandwidth_hz": 10_000,
                                  "deviation_hz": None, "sideband": None,
                                  "elastic": False, "replace": []}))
    page.press("#cmd", "Enter")
    expect(page.locator("#transcript")).to_contain_text("job_start kind=measure source=tone")
    row = page.locator('#jobs .job[data-state="running"]', has_text="measure")
    expect(row).to_have_count(1)
    job = row.get_attribute("data-id")
    row.locator("button.stop").click()
    expect(page.locator("#transcript")).to_contain_text("job_stop")
    # The finished row stays listed (finished_rows_s), stopped and without a Stop button.
    row = page.locator(f'#jobs .job[data-id="{job}"]')
    expect(row.locator(".state")).to_have_text("stopped")
    expect(row.locator("button.stop")).to_have_count(0)


def scenario_a_stopped_row_restarts_under_its_id(page, url, secret):
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    run_cmd(page, json.dumps({"op": "job_start", "kind": "measure", "source": "tone",
                              "center_hz": 100_000_000, "bandwidth_hz": 10_000,
                              "deviation_hz": None, "sideband": None,
                              "elastic": False, "replace": []}))
    row = page.locator('#jobs .job[data-state="running"]', has_text="measure")
    expect(row).to_have_count(1)
    job = row.get_attribute("data-id")
    # A running row has no Restart.
    expect(row.locator("button.restart")).to_have_count(0)
    row.locator("button.stop").click()
    row = page.locator(f'#jobs .job[data-id="{job}"]')
    expect(row.locator(".state")).to_have_text("stopped")
    # The finished row offers Restart before its graph button; it runs the job again under
    # the same id, and the row is running again with Stop back.
    restart = row.locator("button.restart")
    expect(restart).to_have_text("Restart")
    expect(row.locator(".actions button").first).to_have_class("restart")
    restart.click()
    expect(page.locator("#transcript")).to_contain_text(f"job_restart job={job}")
    expect(row.locator(".state")).to_have_text("running")
    expect(row.locator("button.restart")).to_have_count(0)
    expect(row.locator("button.stop")).to_have_count(1)
    expect(page.locator("#jobs .job", has_text="measure")).to_have_count(1)
    row.locator("button.stop").click()
    expect(row.locator(".state")).to_have_text("stopped")


def scenario_narrow_hides_pane(page, url, secret):
    page.set_viewport_size(NARROW)
    login(page, url, secret)
    assert page.input_value("#secret") == "", "secret left in #secret"
    assert footprint(page) == "narrow", f"footprint {footprint(page)!r}"
    expect(page.locator("#side")).to_be_hidden()
    # Narrow tabs carry a compact centre instead of the range.
    expect(page.locator('.src-tab[data-id="aprs"] .centre')).to_have_text("144.8")
    expect(page.locator('.src-tab[data-id="aprs"] .range')).to_be_hidden()
    expect(page.locator("#drawer-toggle")).to_be_visible()
    page.click("#drawer-toggle")
    expect(page.locator("#side")).to_be_visible()
    # The drawer shows both panes, so their header bars are inert and read expanded.
    for name in ("transcript", "jobs"):
        head = page.locator(f"#side .pane.{name} .pane-head")
        expect(head).to_be_disabled()
        expect(head).to_have_attribute("aria-expanded", "true")
        expect(head).to_have_attribute("aria-controls", f"pane-{name}")
        expect(page.locator(f"section#pane-{name}.pane.{name}")).to_have_count(1)
    # Widening re-evaluates the footprint.
    page.set_viewport_size(WIDE)
    # (a function predicate polls without a string eval, which the page's CSP refuses)
    page.wait_for_function("() => document.documentElement.dataset.footprint === 'wide'")
    page.wait_for_function("document.documentElement.dataset.footprint == 'wide'")
    expect(page.locator("#drawer-toggle")).to_be_hidden()
    expect(page.locator("#side .pane.jobs .pane-head")).to_be_enabled()


def scenario_401_after_login_returns_to_login(page, url, secret):
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    # The node now rejects the secret the page holds (as after a restart with a new one).
    page.evaluate("window.zetaTest.setSecret('wrong'); window.zetaTest.poll()")
    expect(page.locator("#login")).to_be_visible()
    expect(page.locator("#login-error")).to_contain_text("secret rejected")
    stored = page.evaluate("sessionStorage.getItem('zeta.secret')")
    assert stored is None, f"rejected secret still stored: {stored!r}"
    # Logging in again works and starts one shell, not two.
    page.fill("#secret", secret)
    page.click("#connect")
    expect(page.locator("#login")).to_be_hidden()
    page.fill("#cmd", '{"op":"source_list"}')
    page.press("#cmd", "Enter")
    expect(page.locator("#transcript .line.user")).to_have_count(1)


def scenario_double_connect_starts_one_shell(page, url, secret):
    page.set_viewport_size(WIDE)
    page.goto(url + "/ui/")
    page.fill("#secret", secret)
    page.press("#secret", "Enter")
    page.press("#secret", "Enter")
    expect(page.locator("#login")).to_be_hidden()
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    page.wait_for_timeout(500)
    health = http_json(url, secret, "/health")
    # ops + waterfall + feed + the replay feed (plan 44).
    assert health["ws_connections"] <= 4, f"duplicate sockets: {health}"
    page.fill("#cmd", '{"op":"source_list"}')
    page.press("#cmd", "Enter")
    expect(page.locator("#transcript")).to_contain_text(SOURCE_LIST_OK)
    page.wait_for_timeout(300)
    expect(page.locator("#transcript .line", has_text="source_list → ok")).to_have_count(1)
    expect(page.locator("#transcript .line.user")).to_have_count(1)


# The transcript's line for a `source_list` answer, whatever the number of sources.
SOURCE_LIST_OK = re.compile(r"source_list → ok \(\d+ sources\)")


def running_spectrum_jobs(url, secret, source):
    """The running spectrum jobs on `source` (an id, or a tuple of them), from one job_list."""
    sources = (source,) if isinstance(source, str) else source
    jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
    return [j for j in jobs if j["kind"] == "spectrum" and j["source"] in sources
            and j["state"]["status"] == "running"]


# Whether the right-most 10 columns of the waterfall canvas hold a pixel with G > 200.
BRIGHT_AT_RIGHT_JS = """() => {
  const c = document.querySelector('#waterfall canvas.wf-canvas');
  if (!c || c.width < 10 || c.height < 1) return false;
  const d = c.getContext('2d').getImageData(c.width - 10, 0, 10, c.height).data;
  for (let i = 0; i < d.length; i += 4) if (d[i + 1] > 200) return true;
  return false;
}"""


def fresh_spectrum_jobs(url, secret):
    """Start a waterfall scenario with no spectrum job left over from an earlier one, so the
    page starts (and owns) its own."""
    stop_spectrum_jobs(url, secret, ("tone", "aprs", "wfm", "speech", "retune", "scanner", "cb",
                                     "quiet", "video", "video2", "ism", "dmr", "cbvoice", "rds",
                                     "kiwi"))


def show_tone_waterfall(page, url, secret):
    fresh_spectrum_jobs(url, secret)
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    page.click('.src-tab[data-id="tone"]')
    expect(page.locator('.src-tab[data-id="tone"]')).to_have_attribute("aria-selected", "true")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)


def wait_one_spectrum_job(url, secret, source, within_s=3.0):
    deadline = time.monotonic() + within_s
    while True:
        jobs = running_spectrum_jobs(url, secret, source)
        if len(jobs) == 1 or time.monotonic() > deadline:
            return jobs
        time.sleep(0.2)


def scenario_waterfall_paints(page, url, secret):
    show_tone_waterfall(page, url, secret)
    jobs = wait_one_spectrum_job(url, secret, "tone")
    assert len(jobs) == 1, f"spectrum jobs on tone: {jobs}"
    # The frequency axis: 5 ticks in MHz with 3 decimals, inside the tone's band.
    ticks = page.locator("#waterfall .wf-axis .tick").all_text_contents()
    assert len(ticks) == 5, f"ticks {ticks}"
    for t in ticks:
        v = float(t)
        assert 99.976 <= v <= 100.024 and t == f"{v:.3f}", f"tick {t!r} in {ticks}"


def scenario_waterfall_decodes_quantised_rows(page, url, secret):
    # The node sends spectrum event v2 (`q`, `floor_db`, `step_db`); the waterfall paints
    # them straight from the u8 levels, and still decodes an older node's `db` rows.
    show_tone_waterfall(page, url, secret)
    page.wait_for_function("() => window.zetaTest.lastRowFormat !== null", timeout=5_000)
    fmt = page.evaluate("window.zetaTest.lastRowFormat")
    assert fmt == "q", f"lastRowFormat {fmt!r}"
    rows = page.evaluate("""async () => {
      const m = await import('./waterfall.js');
      const q = m.decodeRow({size: 4, q: [0, 2, 255, 7], floor_db: -120, step_db: 0.5});
      const db = m.decodeRow({size: 2, db: [-90.5, -30]});
      return {qType: q.q.constructor.name, q: Array.from(q.q), floor: q.floorDb,
              step: q.stepDb, dbType: db.db.constructor.name, db: Array.from(db.db),
              none: m.decodeRow({label: {name: 'x'}})};
    }""")
    assert rows == {"qType": "Uint8Array", "q": [0, 2, 255, 7], "floor": -120, "step": 0.5,
                    "dbType": "Float32Array", "db": [-90.5, -30], "none": None}, rows


def stop_spectrum_jobs(url, secret, source):
    """Stop every running spectrum job on `source` (an id, or a tuple of them) through the API."""
    for j in running_spectrum_jobs(url, secret, source):
        http_json(url, secret, "/op", {"op": "job_stop", "job": j["id"]})
    assert running_spectrum_jobs(url, secret, source) == [], "spectrum jobs survive job_stop"


def wait_spectrum_jobs(url, secret, source, ok, within_s):
    """Poll the running spectrum jobs on `source` until `ok(jobs)` or `within_s` passes."""
    deadline = time.monotonic() + within_s
    while True:
        jobs = running_spectrum_jobs(url, secret, source)
        if ok(jobs) or time.monotonic() > deadline:
            return jobs
        time.sleep(0.2)


def scenario_ui_spectrum_job_is_reused_not_duplicated(page, url, secret):
    # A reload stops the page's own job on pagehide and starts exactly one fresh one: no
    # duplicate, and the stopped job is not picked up again.
    stop_spectrum_jobs(url, secret, "tone")
    show_tone_waterfall(page, url, secret)
    jobs = wait_one_spectrum_job(url, secret, "tone")
    assert len(jobs) == 1, f"spectrum jobs on tone before reload: {jobs}"
    old = jobs[0]["id"]
    page.reload()
    expect(page.locator("#login")).to_be_hidden()
    jobs = wait_spectrum_jobs(url, secret, "tone",
                              lambda js: len(js) == 1 and js[0]["id"] != old, 5.0)
    assert len(jobs) == 1 and jobs[0]["id"] != old, \
        f"spectrum jobs on tone after reload (old {old}): {jobs}"
    page.wait_for_timeout(1_000)
    jobs = running_spectrum_jobs(url, secret, "tone")
    assert len(jobs) == 1 and jobs[0]["id"] != old, f"spectrum jobs settle to: {jobs}"
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)


# Records on window.__badgeSeen whether #wf-badge was ever shown from now on.
WATCH_BADGE_JS = """() => {
  const b = document.querySelector('#wf-badge');
  window.__badgeSeen = !b.hidden;
  new MutationObserver(() => { if (!b.hidden) window.__badgeSeen = true; })
    .observe(b, {attributes: true, attributeFilter: ['hidden']});
}"""

WF_STATE_JS = "() => window.zetaTest.wf()"


def wait_waterfall_follows(page, pred_js, what):
    """Wait until the waterfall's job satisfies `pred_js` (a JS expression over `w`), then
    until it paints 3 more columns, the right edge is bright and #wf-badge is hidden."""
    page.wait_for_function(
        f"() => {{ const w = window.zetaTest.wf(); return !!w && ({pred_js}); }}", timeout=10_000)
    p1 = page.evaluate(WF_STATE_JS)["painted"]
    try:
        page.wait_for_function(
            f"""() => {{
              const w = window.zetaTest.wf();
              return w.painted > {p1} + 3 && !w.badge && ({BRIGHT_AT_RIGHT_JS})();
            }}""", timeout=10_000)
    except Exception as e:
        state = page.evaluate(WF_STATE_JS)
        raise AssertionError(f"{what}: waterfall not repainting: {state}") from e


def scenario_waterfall_reconnects_after_socket_close(page, url, secret):
    show_tone_waterfall(page, url, secret)
    page.wait_for_function("() => window.zetaTest.wf() && window.zetaTest.wf().jobId")
    old = page.evaluate(WF_STATE_JS)["jobId"]
    page.evaluate(WATCH_BADGE_JS)
    # Another client replaces the job: the waterfall follows the new one.
    http_json(url, secret, "/op", {"op": "job_stop", "job": old})
    new = http_json(url, secret, "/op", {"op": "job_start", "kind": "spectrum", "source": "tone",
                                         "center_hz": 100_000_000, "bandwidth_hz": 48_000,
                                         "deviation_hz": None, "sideband": None,
                                         "elastic": False, "replace": []})["value"]
    wait_waterfall_follows(page, f"w.jobId === {json.dumps(new)}", "after job_start")
    assert page.evaluate("window.__badgeSeen"), "#wf-badge never shown while down"
    jobs = running_spectrum_jobs(url, secret, "tone")
    assert [j["id"] for j in jobs] == [new], f"spectrum jobs on tone: {jobs}"
    # Nobody replaces it: the waterfall starts its own job within 10 s.
    page.evaluate(WATCH_BADGE_JS)
    http_json(url, secret, "/op", {"op": "job_stop", "job": new})
    wait_waterfall_follows(page, f"w.jobId && w.jobId !== {json.dumps(new)}", "own job")
    assert page.evaluate("window.__badgeSeen"), "#wf-badge never shown while down"
    own = page.evaluate(WF_STATE_JS)["jobId"]
    jobs = running_spectrum_jobs(url, secret, "tone")
    assert [j["id"] for j in jobs] == [own], f"spectrum jobs on tone (own {own}): {jobs}"
    ui_jobs = page.evaluate("JSON.parse(sessionStorage.getItem('zeta.uiJobs') || '[]')")
    assert ui_jobs == [own], f"zeta.uiJobs {ui_jobs} (own {own})"


def scenario_pagehide_stops_ui_jobs(page, url, secret):
    # Its own context, so the page closing is the only thing that can stop the job.
    stop_spectrum_jobs(url, secret, "tone")
    ctx = page.context.browser.new_context(viewport=WIDE)
    try:
        tab = ctx.new_page()
        show_tone_waterfall(tab, url, secret)
        jobs = wait_one_spectrum_job(url, secret, "tone")
        assert len(jobs) == 1, f"spectrum jobs on tone: {jobs}"
        # page.close(run_before_unload=True) runs the unload steps, so `pagehide` fires;
        # a plain ctx.close() in headless Chromium does not.
        tab.close(run_before_unload=True)
        jobs = wait_spectrum_jobs(url, secret, "tone", lambda js: js == [], 5.0)
        assert jobs == [], f"spectrum jobs on tone 5 s after the page closed: {jobs}"
    finally:
        ctx.close()


def scenario_source_switch_stops_own_spectrum_job(page, url, secret):
    show_tone_waterfall(page, url, secret)
    jobs = wait_one_spectrum_job(url, secret, "tone")
    assert len(jobs) == 1, f"spectrum jobs on tone: {jobs}"
    page.click('.src-tab[data-id="aprs"]')
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)
    jobs = wait_spectrum_jobs(url, secret, "tone", lambda js: js == [], 5.0)
    assert jobs == [], f"the page's own tone job survives the switch to aprs: {jobs}"
    ui_jobs = page.evaluate("JSON.parse(sessionStorage.getItem('zeta.uiJobs') || '[]')")
    aprs = running_spectrum_jobs(url, secret, "aprs")
    assert [j["id"] for j in aprs] == ui_jobs, f"zeta.uiJobs {ui_jobs}, aprs jobs {aprs}"


def scenario_selection_reports_band(page, url, secret):
    show_tone_waterfall(page, url, secret)
    box = page.locator("#waterfall canvas.wf-canvas").bounding_box()
    page.mouse.move(box["x"] + 300, box["y"] + 100)
    page.mouse.down()
    page.mouse.move(box["x"] + 350, box["y"] + 120, steps=4)
    page.mouse.move(box["x"] + 400, box["y"] + 140, steps=4)
    page.mouse.up()
    sel = page.evaluate("window.zetaLastSelection")
    assert sel, f"no selection: {sel!r}"
    for k in ("centerHz", "bandwidthHz", "startNs", "endNs"):
        assert isinstance(sel.get(k), int), f"{k} not an integer: {sel}"
    assert sel["bandwidthHz"] > 0, f"selection {sel}"
    assert 99_976_000 <= sel["centerHz"] <= 100_024_000, f"selection {sel}"
    assert sel["startNs"] <= sel["endNs"], f"selection {sel}"


POINTER_BURST_JS = """([n, up]) => {
  const el = document.querySelector('#waterfall .wf-overlay');
  const b = el.getBoundingClientRect();
  const z = window.zetaPerf;
  const before = {...z};
  const at = (i) => ({clientX: b.left + 300 + i * 2, clientY: b.top + 100 + i * 3, pointerId: 1,
                      button: 0, bubbles: true});
  for (let i = 1; i <= n; i++) el.dispatchEvent(new PointerEvent('pointermove', at(i)));
  const inFrame = {events: z.pointerEvents - before.pointerEvents,
                   work: z.pointerWork - before.pointerWork};
  if (up) el.dispatchEvent(new PointerEvent('pointerup', at(n)));
  return inFrame;
}"""


def scenario_a_drags_pointer_moves_cost_one_piece_of_work_per_frame(page, url, secret):
    show_tone_waterfall(page, url, secret)
    box = page.locator("#waterfall canvas.wf-canvas").bounding_box()
    # 50 moves in one task: all seen, none worked on until the frame, then one piece of work.
    page.mouse.move(box["x"] + 300, box["y"] + 100)
    page.mouse.down()
    sync = page.evaluate(POINTER_BURST_JS, [50, False])
    assert sync == {"events": 50, "work": 0}, f"work done inside the task: {sync}"
    page.wait_for_function(
        "() => window.zetaPerf.pointerWork >= 1", timeout=3_000)
    page.wait_for_timeout(300)
    perf = page.evaluate("window.zetaPerf")
    assert perf["pointerWork"] == 1, f"50 moves in one frame did {perf['pointerWork']} pieces of work"
    # A drag whose last moves and release share a frame ends on the release's position.
    page.evaluate("window.zetaLastSelection = null")
    page.evaluate(POINTER_BURST_JS, [20, True])
    sel = page.evaluate("window.zetaLastSelection")
    page.mouse.up()
    # The same end point reached by one move and a release is the same selection.
    page.evaluate("window.zetaLastSelection = null")
    page.mouse.move(box["x"] + 300, box["y"] + 100)
    page.mouse.down()
    page.mouse.move(box["x"] + 300 + 40, box["y"] + 100 + 60)
    page.mouse.up()
    ref = page.evaluate("window.zetaLastSelection")
    assert sel and ref, f"no selection: {sel!r} {ref!r}"
    for k in ("centerHz", "bandwidthHz"):
        assert abs(sel[k] - ref[k]) <= 1, f"{k}: burst {sel} vs single move {ref}"


# ---- overlays and transcript (Task 8) ----------------------------------------------------
# These run after the waterfall scenarios: they start decode jobs that the page watches (more
# websockets), and each stops its own jobs at the end so later runs start clean.

def start_job(url, secret, kind, source, center_hz, bandwidth_hz, deviation_hz=None):
    try:
        return http_json(url, secret, "/op", {"op": "job_start", "kind": kind, "source": source,
                                              "center_hz": center_hz, "bandwidth_hz": bandwidth_hz,
                                              "deviation_hz": deviation_hz, "sideband": None,
                                              "elastic": False, "replace": []})["value"]
    except urllib.error.HTTPError as e:
        raise AssertionError(f"start_job {kind}: {e.read().decode()}") from None


def stop_job(url, secret, job):
    try:
        http_json(url, secret, "/op", {"op": "job_stop", "job": job})
    except Exception:  # noqa: BLE001 - best-effort cleanup
        pass


def select_source(page, url, secret, source):
    fresh_spectrum_jobs(url, secret)
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    page.click(f'.src-tab[data-id="{source}"]')
    expect(page.locator(f'.src-tab[data-id="{source}"]')).to_have_attribute(
        "aria-selected", "true")


def scenario_aprs_ribbon_appears(page, url, secret):
    select_source(page, url, secret, "aprs")
    job = start_job(url, secret, "aprs_decode", "aprs", 144_800_000, 12_500)
    try:
        page.evaluate("window.zetaTest.poll()")
        ribbon = page.locator("#waterfall .ov-ribbon", has_text="VK3ABC")
        expect(ribbon.first).to_be_visible(timeout=15_000)
        expect(page.locator("#waterfall .ov-ribbon.aprs")).to_have_count(1)
        expect(ribbon.first).to_have_text("aprs 1 stations, last VK3ABC")
        counter = page.locator(f'#jobs .job[data-id="{job}"] .events')
        page.wait_for_function(
            """(id) => {
              const e = document.querySelector(`#jobs .job[data-id="${id}"] .events`);
              return !!e && parseInt(e.textContent, 10) >= 1;
            }""", arg=job, timeout=5_000)
        expect(counter).to_be_visible()
        if os.environ.get("ZETA_UI_SHOTS"):
            page.screenshot(path=os.path.join(os.environ["ZETA_UI_SHOTS"], "overlays.png"))
    finally:
        stop_job(url, secret, job)


def scenario_pocsag_ribbon_appears(page, url, secret):
    select_source(page, url, secret, "pocsag")
    job = start_job(url, secret, "pocsag_decode", "pocsag", 148_637_500, 12_500)
    try:
        page.evaluate("window.zetaTest.poll()")
        ribbon = page.locator("#waterfall .ov-ribbon.pocsag", has_text="1234567")
        expect(ribbon.first).to_be_visible(timeout=15_000)
        expect(ribbon.first).to_have_text("pocsag 1 addresses, last 1234567")
        page.wait_for_function(
            """(id) => {
              const e = document.querySelector(`#jobs .job[data-id="${id}"] .events`);
              return !!e && parseInt(e.textContent, 10) >= 1;
            }""", arg=job, timeout=5_000)
    finally:
        stop_job(url, secret, job)


def scenario_measure_label_appears(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_job(url, secret, "measure", "tone", 100_000_000, 10_000)
    try:
        page.evaluate("window.zetaTest.poll()")
        label = page.locator("#waterfall .ov-label", has_text="carrier")
        expect(label).to_be_visible(timeout=5_000)
        text = label.text_content()
        assert text.startswith("L1 carrier "), f"label text {text!r}"
        conf = text.split()[-1]
        assert len(conf.split(".")[-1]) == 2, f"confidence not 2 dp: {text!r}"
        # One label per job: later events replace it.
        page.wait_for_timeout(2_000)
        expect(page.locator("#waterfall .ov-label")).to_have_count(1)
    finally:
        stop_job(url, secret, job)


def scenario_narrow_answer_is_ribbon(page, url, secret):
    page.set_viewport_size(NARROW)
    login(page, url, secret)
    assert footprint(page) == "narrow", f"footprint {footprint(page)!r}"
    expect(page.locator(".src-tab").first).to_be_visible()
    page.evaluate("window.zetaTest.ribbon('x')")
    ribbon = page.locator("#waterfall .ov-ribbon.agent")
    expect(ribbon).to_be_visible()
    expect(ribbon).to_have_text("x")
    # Ribbons are capped (the oldest go first).
    page.evaluate("for (let i = 0; i < 205; i++) window.zetaTest.ribbon('r' + i)")
    n = page.locator("#waterfall .ov-ribbon").count()
    assert n == 200, f"{n} ribbons after 206"
    expect(page.locator("#waterfall .ov-ribbon", has_text=re.compile(r"^x$"))).to_have_count(0)
    # The drawer still carries the transcript.
    page.click("#drawer-toggle")
    page.fill("#cmd", '{"op":"source_list"}')
    page.press("#cmd", "Enter")
    expect(page.locator("#transcript")).to_contain_text(SOURCE_LIST_OK)
    expect(page.locator("#side")).to_be_visible()


def watch_job_list_records(page):
    """Count the `job_list` records the page's websockets receive (the ops stream's, one
    per poll) from now on; the list whose length is the count."""
    seen = []

    def on_ws(ws):
        ws.on("framereceived", lambda f: seen.append(1)
              if isinstance(f, str) and '"job_list"' in f else None)

    page.on("websocket", on_ws)
    return seen


def wait_job_list_records(page, seen, n, within_ms=10_000):
    """Wait until `seen` (watch_job_list_records) counts `n` records, then a beat for the
    page to draw the last."""
    waited = 0
    while len(seen) < n:
        assert waited < within_ms, f"{len(seen)} job_list records in {within_ms} ms, want {n}"
        page.wait_for_timeout(50)
        waited += 50
    page.wait_for_timeout(200)


def scenario_transcript_hides_polls(page, url, secret):
    page.set_viewport_size(WIDE)
    seen = watch_job_list_records(page)
    login(page, url, secret)
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    # The load's poll and the next (JOBS_POLL_MS) reached the page and drew nothing.
    wait_job_list_records(page, seen, 2)
    polls = page.locator("#transcript .line.op", has_text="job_list")
    expect(polls).to_have_count(0)
    page.fill("#cmd", '{"op":"job_list"}')
    page.press("#cmd", "Enter")
    typed = page.locator("#transcript .line.op", has_text="job_list → ok")
    expect(typed).to_have_count(1)
    # Later polls stay hidden and do not fold into the typed line (the typed op's own "ui"
    # record is hidden too: its one line comes from the /op reply).
    wait_job_list_records(page, seen, len(seen) + 2)
    expect(typed).to_have_count(1)
    expect(typed.locator(".count")).to_have_text("")
    # Another caller's poll shows, tagged with its transport (ruling R6).
    http_json(url, secret, "/op", {"op": "job_list"})
    other = page.locator("#transcript .line.op", has_text="[http] job_list → ok")
    expect(other).to_have_count(1)
    expect(typed).to_have_count(2)


# ---- context menu (Task 9) -----------------------------------------------------------------
# Each stops the jobs it starts.

# Whether the selection overlay canvas is fully transparent.
OVERLAY_BLANK_JS = """() => {
  const c = document.querySelector('#waterfall canvas.wf-overlay');
  const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
  for (let i = 3; i < d.length; i += 4) if (d[i] !== 0) return false;
  return true;
}"""


# Whether drag_menu's box (from 40 px to 20 px short of the canvas's right edge, the
# waterfall's own slotAt for each end) would span at least `s` seconds of signal. A fresh
# job's first rows can come faster than real time, so a count of painted columns does not
# say.
SPAN_AT_LEAST_JS = """(s) => {
  const w = window.zetaTest.waterfall();
  if (!w || !(w.columns > 0)) return false;
  const left = w.slotAt(40);
  const right = w.slotAt(w.canvas.clientWidth - 20);
  if (left === null || right === null || !w.ringStart[left]) return false;
  return w.ringEnd[right] - w.ringStart[left] >= s * 1e9;
}"""


def wait_span(page, s, timeout=15_000):
    """Wait until drag_menu's box would span `s` seconds of signal (SPAN_AT_LEAST_JS)."""
    page.wait_for_function(SPAN_AT_LEAST_JS, arg=s, timeout=timeout)


# The signal drag_menu's box spans before a menu that classifies or fits it opens, s:
# twice the second the layer-1 classifier needs (the 60 painted columns waited for before
# gave about 2.5 s).
MENU_SPAN_S = 2.0


# The span a menu scenario waits for when it never classifies or fits the box (drag_menu asks
# for 1 s).
MENU_SPAN_PLAIN_S = 1.2


def open_menu_on_tone(page, url, secret, span_s=MENU_SPAN_S):
    """Log in, show the tone and open the menu on a selection (see drag_menu). `span_s`: the
    signal waited for first; MENU_SPAN_PLAIN_S for a scenario that classifies nothing."""
    show_tone_waterfall(page, url, secret)
    # The layer-1 classifier needs about a second of a pure tone to call it a carrier
    # (shorter spans read the discriminator's edge transients as FM deviation).
    wait_span(page, span_s)
    return drag_menu(page)


def drag_menu(page, lo=0.40, hi=0.60):
    """Drag a selection over the band from fraction `lo` to `hi` of its height (by default
    the middle fifth: about 10 kHz around the tone, as the measure job uses) across every
    painted column; the menu opens at the pointer. Asserts the footer and a span of at least
    1 s. Returns the #ctx locator."""
    box = page.locator("#waterfall canvas.wf-canvas").bounding_box()
    x0, x1 = box["x"] + 40, box["x"] + box["width"] - 20
    y0, y1 = box["y"] + box["height"] * lo, box["y"] + box["height"] * hi
    page.mouse.move(x0, y0)
    page.mouse.down()
    page.mouse.move(x1, y1, steps=6)
    page.mouse.up()
    menu = page.locator("#ctx")
    expect(menu).to_be_visible()
    # A menu clamped to the viewport can open under the pointer, and a hovered SSB entry shows
    # its dial in the footer: leave the menu so the footer reads the selection.
    page.mouse.move(2, 2)
    footer = page.locator("#ctx-footer").text_content()
    m = re.search(r"center_hz=\d+ bandwidth_hz=\d+ start_ns=(\d+) end_ns=(\d+)", footer)
    assert m, f"footer {footer!r}"
    assert int(m.group(2)) - int(m.group(1)) >= 1_000_000_000, f"span under 1 s: {footer!r}"
    return menu


# The openers, outermost first, of the submenus that hold the element (a `.ctx-sub` panel is a
# direct child of its menu, its opener a `.ctx-item[data-group]` for a group's panel or the
# `.ctx-item[data-action]` its `data-for` names).
MENU_PATH_JS = """(el) => {
  const root = el.closest('#ctx, #ctx-outline');
  // Drawn again under us (the menu repaints when modes_list first answers): try again.
  if (!root) return null;
  const path = [];
  for (let p = el.closest('.ctx-sub'); p; ) {
    const sel = p.dataset.group ? `.ctx-item[data-group="${p.dataset.group}"]`
                                : `.ctx-item[data-action="${p.dataset.for}"]`;
    path.unshift(sel);
    const opener = root.querySelector(sel);
    p = opener ? opener.closest('.ctx-sub') : null;
  }
  return path;
}"""


def menu_item(page, action, menu="#ctx", force=False):
    """The `.ctx-item[data-action=<action>]` of the open `menu` (#ctx, the box menu, or
    #ctx-outline, a job's), with the group and submenus holding it opened by a click on each
    opener, outermost first (`force`: clicked although aria-disabled, as during a fit). The one
    way the scenarios reach a menu entry."""
    root = page.locator(menu)
    expect(root).to_be_visible()
    item = root.locator(f'.ctx-item[data-action="{action}"]')
    # The menu is drawn again once modes_list answers (its choose's answers revise only its
    # first entry): open the path, then resolve the entry, and open it again if a repaint
    # closed it meanwhile.
    for _ in range(3):
        expect(item).to_have_count(1)
        path = item.evaluate(MENU_PATH_JS)
        if path is None:
            continue
        for sel in path:
            root.locator(sel).click(force=force)
        if item.is_visible():
            break
    return item


def still_menu(menu):
    """Wait until the open box `menu`'s choose has given its last answer: an answer that widens
    the first entry widens the menu, clamps it to the viewport again and places its open
    submenus again, which a scenario measuring the menu's geometry (or placing it by hand)
    must not race."""
    expect(menu.locator('.ctx-item[data-action="choice_start"]')).not_to_have_class(
        re.compile("revising"), timeout=20_000)


def menu_click(page, action, menu="#ctx", force=False):
    """Opens the group (and submenus) holding `action` in the open `menu` and clicks it."""
    menu_item(page, action, menu, force).click(force=force)


def scenario_what_is_this_classifies(page, url, secret):
    menu = open_menu_on_tone(page, url, secret)
    assert not page.evaluate(OVERLAY_BLANK_JS), "no selection rectangle drawn"
    # Escape closes it and erases the selection; a new drag opens it again.
    page.keyboard.press("Escape")
    expect(menu).to_be_hidden()
    assert page.evaluate(OVERLAY_BLANK_JS), "selection rectangle left after the menu closed"
    menu = drag_menu(page)
    menu_click(page, "classify")
    expect(menu).to_be_hidden()
    expect(page.locator("#transcript .line.note", has_text="classify: running…")).to_be_visible()
    line = page.locator("#transcript .line.op", has_text=re.compile(r"^classify .*→ ok"))
    expect(line.first).to_be_visible(timeout=15_000)
    label = page.locator("#waterfall .ov-label", has_text="carrier")
    expect(label.first).to_be_visible()
    expect(page.locator("#transcript .line", has_text="carrier").first).to_be_visible()


def scenario_decode_starts_job_and_logs_op(page, url, secret):
    menu = open_menu_on_tone(page, url, secret)
    if os.environ.get("ZETA_UI_SHOTS"):
        page.screenshot(path=os.path.join(os.environ["ZETA_UI_SHOTS"], "menu.png"))
    menu_click(page, "fm_demod")
    expect(menu).to_be_hidden()
    jobs = []
    try:
        expect(page.locator("#transcript .line.op", has_text="job_start kind=fm_demod")
               .first).to_be_visible()
        jobs = [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
                if j["kind"] == "fm_demod" and j["source"] == "tone"
                and j["state"]["status"] == "running"]
        assert len(jobs) == 1, f"fm_demod jobs on tone: {jobs}"
    finally:
        for j in jobs:
            stop_job(url, secret, j["id"])


def running_jobs(url, secret, kind, source):
    return [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
            if j["kind"] == kind and j["source"] == source
            and j["state"]["status"] == "running"]


def scenario_fit_first_lands_on_the_tone(page, url, secret):
    # The box is about 99.9952-100.0048 MHz (9.6 kHz); the tone is at 100.001 MHz. The NBFM
    # entry measures the box first (the menu stays open, its footer reading `measuring…`),
    # then starts on the measured centre, 1.25x the occupied width floored at 5 kHz and
    # capped at the box. The noise-free tone's occupied width is the window's leakage skirt
    # (measured 4781 Hz in a fresh measure job's first window, 7359 Hz after), so the width
    # is checked as fitted (at least the floor, under the box), not pinned. A second click
    # during the fit is ignored; Escape during a fit cancels its start.
    menu = open_menu_on_tone(page, url, secret)
    menu_click(page, "fm_demod")
    # The entries are aria-disabled during the fit (Playwright would wait): force the click
    # a browser still delivers.
    expect(page.locator('#ctx .ctx-item[data-action="fm_demod"]')).to_have_attribute(
        "aria-disabled", "true")
    menu_click(page, "fm_demod", force=True)
    jobs = []
    fitted = page.locator("#transcript .line.note", has_text=re.compile(r"^fitted fm_demod "))
    try:
        expect(page.locator("#ctx-footer")).to_have_text("measuring…")
        expect(menu).to_be_hidden(timeout=10_000)
        note = page.locator("#transcript .line.note", has_text=re.compile(
            r"^fitted fm_demod to 100\.00\d\d MHz, \d+\.\d kHz \(carrier, occupied\)$"))
        expect(note).to_have_count(1)
        jobs = running_jobs(url, secret, "fm_demod", "tone")
        assert len(jobs) == 1, f"fm_demod jobs on tone: {jobs}"
        t = jobs[0]["tuning"]
        assert abs(t["center_hz"] - 100_001_000) <= 100, f"tuning {t}"
        assert 5000 <= t["bandwidth_hz"] < 9600, f"tuning {t}"
        khz = re.search(r", (\d+\.\d) kHz", note.text_content()).group(1)
        assert khz == f"{t['bandwidth_hz'] / 1e3:.1f}", f"note {khz} kHz for tuning {t}"
        left = running_jobs(url, secret, "measure", "tone")
        assert not left, f"measure jobs left on tone: {left}"
        # A second box (dragged here, not with drag_menu: the menu may open with an SSB
        # entry under the pointer, whose hover rewrites the footer), then Escape mid-fit.
        box = page.locator("#waterfall canvas.wf-canvas").bounding_box()
        page.mouse.move(box["x"] + 40, box["y"] + box["height"] * 0.40)
        page.mouse.down()
        page.mouse.move(box["x"] + box["width"] - 20, box["y"] + box["height"] * 0.60, steps=6)
        page.mouse.up()
        expect(menu).to_be_visible()
        menu_click(page, "fm_demod")
        expect(page.locator("#ctx-footer")).to_have_text("measuring…")
        page.keyboard.press("Escape")
        expect(menu).to_be_hidden()
        cancelled = page.locator("#transcript .line.note", has_text=re.compile(
            r"^fm_demod: fit cancelled$"))
        expect(cancelled).to_have_count(1, timeout=10_000)
        wait_until(lambda: not running_jobs(url, secret, "measure", "tone"), 5.0,
                   "the cancelled fit's measure job stopped")
        # By now a second fit from the double click would have started its job too.
        after = running_jobs(url, secret, "fm_demod", "tone")
        assert [j["id"] for j in after] == [jobs[0]["id"]], f"fm_demod jobs on tone: {after}"
        expect(fitted).to_have_count(1)
        expect(cancelled).to_have_count(1)
    finally:
        for j in running_jobs(url, secret, "fm_demod", "tone"):
            stop_job(url, secret, j["id"])


def scenario_fit_start_conflict_offers_replace(page, url, secret):
    # The fit's measure start goes through applyOp: a conflict gets the usual stop-and-retry
    # line (the node's answer is stubbed: a measure job shares what it can), and nothing
    # starts. The retry runs the whole fit again with the holder `replace`d (the stub lets that
    # second start through with no holder, as the node has none to stop): the measure job is
    # stopped again and the demodulator starts.
    holder = "j-fitconflict"
    sent = []
    starts = []

    def route(r):
        body = r.request.post_data or ""
        if '"job_start"' in body:
            op = json.loads(body)
            if op.get("kind") == "measure":
                sent.append(op)
                if len(sent) == 1:
                    return r.fulfill(status=422, content_type="application/json",
                                     body=json.dumps({
                        "error": "conflict", "source": "tone", "holders": [holder],
                        "current": {"center_hz": 100_000_000, "bandwidth_hz": 48_000},
                        "options": []}))
                return r.continue_(post_data=json.dumps(dict(op, replace=[])))
            # The page's own spectrum jobs, and the box menu's transient choose (started as
            # the menu opens).
            if op.get("kind") not in ("spectrum", "choose"):
                starts.append(op)
        return r.continue_()

    page.route("**/op", route)
    try:
        menu = open_menu_on_tone(page, url, secret)
        menu_click(page, "fm_demod")
        expect(menu).to_be_hidden(timeout=10_000)
        line = page.locator("#transcript .line.error",
                            has_text=re.compile(rf"conflict: source tone held by .*{holder}"))
        expect(line).to_have_count(1, timeout=10_000)
        retry = line.locator("button", has_text=re.compile(r"and retry$"))
        expect(retry).to_have_count(1)
        assert len(sent) == 1 and sent[0]["replace"] == [], sent
        assert not running_jobs(url, secret, "fm_demod", "tone")
        assert not starts, starts
        retry.click()
        # Poll through the page (not time.sleep): the route stub only runs while Playwright does.
        for _ in range(75):
            if running_jobs(url, secret, "fm_demod", "tone"):
                break
            page.wait_for_timeout(200)
        else:
            raise AssertionError(f"the retry did not start the demodulator: {sent} {starts}")
        assert len(sent) == 2 and sent[1]["replace"] == [holder], sent
        assert len(starts) == 1 and starts[0]["kind"] == "fm_demod", starts
        for _ in range(25):
            if not running_jobs(url, secret, "measure", "tone"):
                break
            page.wait_for_timeout(200)
        else:
            raise AssertionError("a measure job is left after the retry")
    finally:
        page.unroute("**/op", route)
        for j in running_jobs(url, secret, "fm_demod", "tone"):
            stop_job(url, secret, j["id"])


def scenario_fit_first_without_a_signal_starts_at_the_box(page, url, secret):
    # Noise only: the fit finds no signal and the job starts at the box as drawn.
    select_source(page, url, secret, "quiet")
    wait_span(page, MENU_SPAN_S)
    menu = drag_menu(page, 0.40, 0.60)
    footer = page.locator("#ctx-footer").text_content()
    m = re.search(r"center_hz=(\d+) bandwidth_hz=(\d+)", footer)
    c, bw = int(m.group(1)), int(m.group(2))
    menu_click(page, "fm_demod")
    jobs = []
    try:
        expect(menu).to_be_hidden(timeout=10_000)
        expect(page.locator("#transcript .line.note", has_text=re.compile(
            r"^no signal found in 19\.99\d\d-20\.00\d\d MHz; "
            r"started fm_demod at the box as drawn$"))).to_have_count(1)
        wait_until(lambda: running_jobs(url, secret, "fm_demod", "quiet"), 5.0,
                   "a running fm_demod on quiet")
        jobs = running_jobs(url, secret, "fm_demod", "quiet")
        assert len(jobs) == 1, f"fm_demod jobs on quiet: {jobs}"
        assert jobs[0]["tuning"] == {"center_hz": c, "bandwidth_hz": bw}, \
            f"tuning {jobs[0]['tuning']} for footer {footer!r}"
    finally:
        for j in jobs:
            stop_job(url, secret, j["id"])


def scenario_save_sigmf(page, url, secret):
    menu = open_menu_on_tone(page, url, secret, MENU_SPAN_PLAIN_S)
    # A click elsewhere closes it.
    page.mouse.click(5, 5)
    expect(menu).to_be_hidden()
    menu = drag_menu(page)
    menu_click(page, "iq_read")
    expect(menu).to_be_hidden()
    line = page.locator("#transcript .line", has_text=re.compile(r"\.sigmf-meta$"))
    expect(line.first).to_be_visible(timeout=15_000)
    path = re.search(r"(/\S+\.sigmf-meta)$", line.first.text_content()).group(1)
    assert os.path.isfile(path), f"{path} does not exist"
    state = os.environ.get("ZETA_UI_STATE_DIR")
    assert state, "ZETA_UI_STATE_DIR not set"
    assert os.path.realpath(path).startswith(os.path.realpath(state) + os.sep), \
        f"{path} not under {state}"
    assert os.path.isfile(path[:-len(".sigmf-meta")] + ".sigmf-data"), f"no data beside {path}"


def scenario_plan_menu_offers_the_plans_groups(page, url, secret):
    # A plan's named groups follow "Start plan…" in the box menu, by name, but for a group
    # whose channels are all data channels (the plan's `no_voice`: CB's Data), which a voice
    # demodulator has no business on; one puts its `plan start … group <id>` in the command
    # line, and Enter sends plan_start with the group in place of channels. No source of the
    # test node captures the CB channels, so the node's answer is its refusal of the band
    # and nothing starts.
    menu = open_menu_on_tone(page, url, secret, MENU_SPAN_PLAIN_S)
    menu_item(page, "plan")
    groups = menu.locator(".ctx-plan-groups .ctx-item")
    expect(groups).to_have_text([
        "Start plan › Lower 40, voice", "Start plan › Upper 40, voice", "Start plan › Voice",
        "Start plan › Repeater outputs"])
    menu.locator('.ctx-item[data-plan-group="voice"]').click()
    expect(menu).to_be_hidden()
    expect(page.locator("#cmd")).to_have_value(
        "plan start uhf_cb_au fm_demod transcribe group voice")
    with page.expect_request(lambda r: r.method == "POST" and r.url.endswith("/op")
                             and (r.post_data or "").find('"plan_start"') >= 0) as req:
        page.press("#cmd", "Enter")
    body = json.loads(req.value.post_data)
    want = {"plan": "uhf_cb_au", "channels": None, "group": "voice", "kind": "fm_demod",
            "source": "tone", "attach": "transcribe"}
    assert {k: body.get(k) for k in want} == want, f"plan_start {body}"
    expect(page.locator("#transcript .line.error", has_text="plan_start")).not_to_have_count(0)
    assert not running_kind(url, secret, "fm_demod", "tone"), "nothing started"


# ---- band control and scan view (plan 8, Task 6) -------------------------------------------
# Ruling R2: zoom/pan inside the capture only re-renders; leaving the capture checks the
# source's holders before any retune. Each stops the jobs it starts.

TICKS_JS = "() => [...document.querySelectorAll('#waterfall .wf-axis .tick')].map(t => t.textContent)"


def ticks(page):
    return page.evaluate(TICKS_JS)


def wait_ticks(page, top, bottom, what):
    """Wait until the axis' top and bottom ticks read `top` and `bottom` (MHz, 3 dp)."""
    try:
        page.wait_for_function(
            f"""() => {{
              const t = ({TICKS_JS})();
              return t.length === 5 && t[0] === {json.dumps(top)} && t[4] === {json.dumps(bottom)};
            }}""", timeout=10_000)
    except Exception as e:
        raise AssertionError(f"{what}: ticks {ticks(page)}, want {top}..{bottom}") from e


# The backing-pixel rows with G > 200 in the canvas column `arg` CSS px left of the right edge.
BRIGHT_ROWS_AT_JS = """(off) => {
  const c = document.querySelector('#waterfall canvas.wf-canvas');
  const dpr = c.width / c.clientWidth;
  const x = Math.max(0, c.width - 1 - Math.round(off * dpr));
  const d = c.getContext('2d').getImageData(x, 0, 1, c.height).data;
  const rows = [];
  for (let y = 0; y < c.height; y++) if (d[y * 4 + 1] > 200) rows.push(y);
  return rows;
}"""


def wheel_at_centre(page, delta_y):
    box = page.locator("#waterfall canvas.wf-canvas").bounding_box()
    page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
    page.mouse.wheel(0, delta_y)


def ensure_lines(page):
    return page.locator("#transcript .line", has_text="source_ensure").count()


def scenario_zoom_inside_capture_is_render_only(page, url, secret):
    show_tone_waterfall(page, url, secret)
    # Columns painted 40 px from the right edge before the zoom (one column a pixel).
    page.wait_for_function("() => window.zetaTest.wf().painted > 45", timeout=15_000)
    wait_ticks(page, "100.024", "99.976", "before zooming")
    job = page.evaluate(WF_STATE_JS)["jobId"]
    # Wheel up at the centre: x2 in, about the pointer (the band's centre).
    wheel_at_centre(page, -100)
    wait_ticks(page, "100.012", "99.988", "after zooming in")
    assert ticks(page)[2] == "100.000", f"ticks {ticks(page)}"
    # The stored columns are drawn again on the narrower band: the tone (+1 kHz) shows in
    # columns painted before the zoom, its row at the new scale.
    page.wait_for_timeout(100)
    rows = page.evaluate(BRIGHT_ROWS_AT_JS, 40)
    assert rows, "no bright pixel 40 px from the right edge after the zoom"
    h = page.evaluate("document.querySelector('#waterfall canvas.wf-canvas').height")
    tone_y = h * (100_012_000 - 100_001_000) / 24_000
    assert min(rows) <= tone_y <= max(rows), f"tone row {tone_y:.0f} not in bright rows {rows[:3]}..{rows[-3:]}"
    expect(page.locator("#band")).to_be_visible()
    # Painting continues on the same job, with no operation issued.
    wait_waterfall_follows(page, f"w.jobId === {json.dumps(job)}", "after zooming in")
    page.wait_for_timeout(1_000)
    assert ensure_lines(page) == 0, "a source_ensure was issued for a zoom inside the capture"
    jobs = running_spectrum_jobs(url, secret, "tone")
    assert [j["id"] for j in jobs] == [job], f"spectrum jobs on tone (followed {job}): {jobs}"
    if os.environ.get("ZETA_UI_SHOTS"):
        page.screenshot(path=os.path.join(os.environ["ZETA_UI_SHOTS"], "zoom.png"))
    # A drag down the axis by a quarter of its height pans a quarter of the view up.
    axis = page.locator("#waterfall .wf-axis").bounding_box()
    x, y = axis["x"] + axis["width"] / 2, axis["y"] + axis["height"] / 2
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x, y + axis["height"] / 4, steps=4)
    page.mouse.up()
    wait_ticks(page, "100.018", "99.994", "after panning")
    # The band control: centre and width typed in, Apply.
    page.fill('#band input[name="center"]', "100.001")
    page.fill('#band input[name="width"]', "4")
    page.click("#band button")
    wait_ticks(page, "100.003", "99.999", "after Apply")
    assert ensure_lines(page) == 0, "a source_ensure was issued for a pan inside the capture"
    # Wheel down: back to the whole capture, still without an operation.
    page.fill('#band input[name="center"]', "100")
    page.fill('#band input[name="width"]', "24")
    page.click("#band button")
    wait_ticks(page, "100.012", "99.988", "after Apply")
    wheel_at_centre(page, 100)
    wait_ticks(page, "100.024", "99.976", "after zooming back out")
    page.wait_for_timeout(500)
    assert ensure_lines(page) == 0, "a source_ensure was issued for the capture's own band"


def scenario_zoom_beyond_capture_on_a_file_source_shows_out_of_range(page, url, secret):
    # Without the coarse layer (zoom_out none) a view past the capture asks the source.
    show_tone_waterfall(page, url, secret)
    run_cmd(page, "view set zoom_out none")
    expect(view_line(page, "zoom_out = none")).to_be_visible()
    page.wait_for_function("() => window.zetaTest.wf().painted > 5")
    wait_ticks(page, "100.024", "99.976", "before zooming")
    wheel_at_centre(page, 100)
    line = page.locator("#transcript .line", has_text="out_of_range")
    expect(line.first).to_be_visible()
    wait_ticks(page, "100.024", "99.976", "view not reverted")
    wait_waterfall_follows(page, "!!w.jobId", "after the refused retune")
    jobs = wait_one_spectrum_job(url, secret, "tone")
    assert len(jobs) == 1, f"spectrum jobs on tone: {jobs}"


def scenario_zoom_on_held_source_shows_conflict(page, url, secret):
    # A rigid job holds the shown source: zooming out never retunes it, and under `scanner
    # auto` no other radio is borrowed for the view (a free `scanner` stays untouched): the
    # view stays inside the capture with a conflict line. With a scanner named, under zoom_out
    # scan, the view leaves the capture and the coarse layer scans it there; under none the
    # view stays inside the capture with a conflict line again.
    stop_scans(url, secret)
    fresh_spectrum_jobs(url, secret)
    job = start_job(url, secret, "measure", "wfm", 104_900_000, 10_000)
    try:
        select_source(page, url, secret, "wfm")
        page.wait_for_function("() => window.zetaTest.wf() && window.zetaTest.wf().painted > 5",
                               timeout=15_000)
        before = ticks(page)
        wheel_at_centre(page, 100)
        held = page.locator("#transcript .line", has_text="conflict: source wfm held by")
        expect(held.first).to_be_visible()
        wait_ticks(page, before[0], before[4], "the view stays at the held capture")
        page.wait_for_timeout(1_000)
        assert running_scan_jobs(url, secret, "scanner") == [], "auto borrowed another radio"
        said = held.count()
        run_cmd(page, "view set scanner scanner")
        expect(view_line(page, "scanner = scanner")).to_be_visible()
        wheel_at_centre(page, 100)
        wait_ticks(page, "105.140", "104.660", "the view leaves the held capture")
        scans = wait_until(lambda: running_scan_jobs(url, secret, "scanner"), 3.0,
                           "an automatic scan on scanner beside the held wfm")
        assert page.evaluate(AUTO_SCAN_JS) == scans[0]["id"], scans
        wheel_at_centre(page, -100)
        wait_ticks(page, before[0], before[4], "back inside the held capture")
        wait_until(lambda: not running_scan_jobs(url, secret, "scanner"), 3.0,
                   "the automatic scan stopped")
        assert held.count() == said, "a conflict line with a scanner named"
        run_cmd(page, "view set zoom_out none")
        expect(view_line(page, "zoom_out = none")).to_be_visible()
        wheel_at_centre(page, 100)
        expect(held).to_have_count(said + 1)
        expect(held.first).to_contain_text(job)
        wait_ticks(page, before[0], before[4], "view not reverted")
        page.wait_for_timeout(1_000)
        assert ensure_lines(page) == 0, "source_ensure issued on a source held by another job"
        assert running_scan_jobs(url, secret, "scanner") == [], "a scan under zoom_out none"
        jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
        mine = [j for j in jobs if j["id"] == job]
        assert mine and mine[0]["state"]["status"] == "running", f"measure job: {mine}"
    finally:
        stop_job(url, secret, job)
        stop_scans(url, secret)


def running_scan_jobs(url, secret, source):
    jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
    return [j for j in jobs if j["kind"] == "scan" and j["source"] == source
            and j["state"]["status"] == "running"]


def stop_scans(url, secret):
    """Stop every running scan job, on any source, through the API."""
    jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
    for j in jobs:
        if j["kind"] == "scan" and j["state"]["status"] == "running":
            stop_job(url, secret, j["id"])


# The id of the page's automatic scan (sessionStorage["zeta.autoScan"]), or null.
AUTO_SCAN_JS = "() => sessionStorage.getItem('zeta.autoScan')"


def scenario_scan_entry_starts_a_scan_job(page, url, secret):
    show_tone_waterfall(page, url, secret)
    wait_span(page, 1.5)  # drag_menu asserts at least 1 s
    # The whole height: the file source's own band, which a scan covers in one step.
    menu = drag_menu(page, 0.0, 1.05)
    expect(menu_item(page, "scan")).to_have_text("Scan this span")
    menu_click(page, "scan")
    expect(menu).to_be_hidden()
    scans = []
    try:
        deadline = time.monotonic() + 5.0
        while not scans and time.monotonic() < deadline:
            scans = running_scan_jobs(url, secret, "tone")
            time.sleep(0.2)
        assert len(scans) == 1, f"scan jobs on tone: {scans}"
        page.wait_for_function("() => window.zetaTest.waterfallMode === 'scan'", timeout=10_000)
        wait_waterfall_follows(page, f"w.jobId === {json.dumps(scans[0]['id'])}", "scan mode")
        assert running_spectrum_jobs(url, secret, "tone") == [], "a spectrum job runs beside the scan"
        if os.environ.get("ZETA_UI_SHOTS"):
            page.screenshot(path=os.path.join(os.environ["ZETA_UI_SHOTS"], "scan.png"))
    finally:
        for j in scans:
            stop_job(url, secret, j["id"])
    # The scan gone, the waterfall goes back to its own spectrum job.
    page.wait_for_function("() => window.zetaTest.waterfallMode === 'spectrum'", timeout=10_000)
    wait_waterfall_follows(page, "!!w.jobId", "back to spectrum")


def scenario_scan_entry_on_a_held_source_starts_a_scan_that_waits(page, url, secret):
    # A stepped scan blocks nothing and is never blocked: on a source a rigid job holds, "Scan
    # this span" posts the scan (the page does not refuse on its own), the node starts it
    # waiting, and its row says so in the note colour; no conflict line. The waterfall keeps
    # showing the capture meanwhile. Once the holder stops the scan takes the source and the
    # waterfall follows it.
    posted = []

    def route(r):
        body = r.request.post_data or ""
        if '"job_start"' in body and '"scan"' in body:
            posted.append(body)
        return r.continue_()

    stop_scans(url, secret)
    show_tone_waterfall(page, url, secret)
    wait_span(page, 1.5)  # drag_menu asserts at least 1 s
    job = start_job(url, secret, "measure", "tone", 100_000_000, 10_000)
    page.route("**/op", route)
    try:
        drag_menu(page, 0.0, 1.05)
        menu_click(page, "scan")
        scans = wait_until(lambda: running_scan_jobs(url, secret, "tone"), 10.0, "a scan job on tone")
        assert posted, "the page never posted a scan job_start"
        scan = scans[0]["id"]
        waiting = job_row(page, scan).locator(".waiting")
        expect(waiting).to_have_text(f"waiting: source tone is held by measure {job}", timeout=10_000)
        # Polled: the row is redrawn on every job poll, and a style read once from a node that
        # was just replaced comes back empty.
        expect(waiting).to_have_css("font-style", "italic", timeout=10_000)
        assert page.locator("#transcript .line", has_text="conflict: source tone").count() == 0, \
            "a conflict line for a scan that waits"
        page.wait_for_function("() => window.zetaTest.waterfallMode === 'spectrum'", timeout=10_000)
        stop_job(url, secret, job)
        expect(job_row(page, scan).locator(".waiting")).to_have_count(0, timeout=15_000)
        page.wait_for_function("() => window.zetaTest.waterfallMode === 'scan'", timeout=15_000)
    finally:
        page.unroute("**/op", route)
        for j in running_scan_jobs(url, secret, "tone"):
            stop_job(url, secret, j["id"])
        stop_job(url, secret, job)


def scenario_scan_looks_and_sweep_time(page, url, secret):
    show_tone_waterfall(page, url, secret)
    wait_span(page, 1.5)  # drag_menu asserts at least 1 s
    drag_menu(page, 0.0, 1.05)
    menu_click(page, "scan")
    scans = []
    try:
        scans = wait_until(lambda: running_scan_jobs(url, secret, "tone"), 5.0, "a scan job on tone")
        job = scans[0]["id"]
        row = page.locator(f'#jobs .job[data-job="{job}"]')
        select = row.locator("select.scan-look")
        expect(select).to_be_visible(timeout=10_000)
        # A file source lists no lossy depth: no coarse option.
        assert select.locator('option[value="coarse"]').count() == 0, "coarse offered on a file source"

        def scan_context():
            r = http_json(url, secret, "/op", {"op": "job_context", "job": job})["value"]
            return (r or {}).get("scan") or {}

        for look, dwell, average in (("averaged", 20, 16), ("long", 250, 1), ("fast", 20, 1)):
            select.select_option(look)

            def looks_like(dwell=dwell, average=average):
                c = scan_context()
                asked_avg = c.get("average_asked", c.get("average"))
                return c.get("dwell_ms_asked", c.get("dwell_ms")) == dwell and asked_avg == average and c

            wait_until(looks_like, 15.0, f"the scan's context shows {look} ({dwell} ms x {average})")
            # The row follows the stored node on the next refresh.
            expect(select).to_have_value(look, timeout=10_000)
            expect(row.locator(".sweep-ms")).to_have_text(
                re.compile(r"^\d+(\.\d)? (ms|s)$"), timeout=20_000)
        # The page's own per-poll reads stay out of the transcript (the test's own calls show as [http]).
        time.sleep(5.0)  # more than two polls
        noise = page.evaluate(
            "() => [...document.querySelectorAll('#transcript .line')].map((l) => l.textContent)"
            ".filter((t) => /job_context|graph_get/.test(t) && !t.startsWith('['))")
        assert not noise, f"the transcript shows the page's own reads: {noise}"
        # A focused select is not rebuilt under the pointer by the polls. The element is the
        # one that took the focus: a handle taken before it could be of a row a poll then
        # rebuilt, while the select is not yet focused (as it may be, on a loaded host).
        select.focus()
        handle = page.evaluate_handle("() => document.activeElement")
        assert page.evaluate("(el) => el.matches('select.scan-look')", handle), \
            "the look select did not take the focus"
        time.sleep(5.0)
        same = page.evaluate(
            "(el) => document.activeElement === el && el.isConnected", handle)
        assert same, "the focused look select was replaced or lost its focus"
    finally:
        for j in running_scan_jobs(url, secret, "tone") or scans:
            stop_job(url, secret, j["id"])


def scenario_scan_look_on_a_source_with_depths(page, url, secret):
    # The e2e nodes run file sources only: the page is told that `tone` has a lossless 16-bit
    # and a lossy 8-bit depth, and a scan's context is answered here with `bits: 16` (the depth
    # in force) while its stored node sets no bits, as on a source with depths.
    st = {"graph_get": 0, "context": 0}

    def route(r):
        body = r.request.post_data or ""
        if '"graph_get"' in body:
            st["graph_get"] += 1
            return r.continue_()
        if '"job_context"' in body:
            st["context"] += 1
            ctx = {"scan": {"dwell_ms": 85, "dwell_ms_asked": 20, "average": 1, "bits": 16,
                            "timing": {"sweep_ms": 100 + st["context"]}}}
            return r.fulfill(status=200, content_type="application/json",
                             body=json.dumps({"result": "context", "value": ctx}))
        if '"source_list"' not in body:
            return r.continue_()
        resp = r.fetch()
        data = resp.json()
        for src in data.get("value") or []:
            if src.get("id") == "tone":
                src.setdefault("capabilities", {})["depths"] = [
                    {"bits": 16, "lossless": True, "max_bandwidth_hz": {"measured": 20_480_000}},
                    {"bits": 8, "lossless": False, "max_bandwidth_hz": {"measured": 20_480_000}},
                ]
        return r.fulfill(response=resp, body=json.dumps(data))

    show_tone_waterfall(page, url, secret)
    page.route("**/op", route)
    wait_span(page, 1.5)
    drag_menu(page, 0.0, 1.05)
    menu_click(page, "scan")
    scans = []
    try:
        # Route handlers run only while Playwright waits: poll through the page.
        for _ in range(50):
            scans = running_scan_jobs(url, secret, "tone")
            if scans:
                break
            page.wait_for_timeout(100)
        assert scans, "a scan job on tone within 5 s"
        row = page.locator(f'#jobs .job[data-job="{scans[0]["id"]}"]')
        select = row.locator("select.scan-look")
        expect(select).to_be_visible(timeout=10_000)
        expect(select.locator('option[value="coarse"]')).to_have_count(1)
        expect(select.locator('option[value="coarse"]')).to_have_attribute("title", re.compile("^8-bit samples"))
        # Route handlers run while Playwright waits: wait in the page for several polls.
        page.wait_for_timeout(7_000)
        assert st["context"] >= 3, f"job_context polled {st['context']} times"
        assert st["graph_get"] <= 1, f"graph_get re-read {st['graph_get']} times in the steady state"
        # A focused select keeps its place and the row's sweep time still follows the polls.
        select.focus()
        sweep = row.locator(".sweep-ms")
        first = sweep.text_content()
        page.wait_for_function(
            "([id, t]) => document.querySelector(`#jobs .job[data-job=\"${id}\"] .sweep-ms`)"
            ".textContent !== t", arg=[scans[0]["id"], first], timeout=8_000)
        assert page.evaluate("() => document.activeElement.className") == "scan-look"
        # A choice blurs it.
        select.select_option("long")
        page.wait_for_timeout(500)
        assert page.evaluate("() => document.activeElement.className") != "scan-look", \
            "the select kept the focus after a choice"
    finally:
        page.unroute("**/op", route)
        for j in running_scan_jobs(url, secret, "tone") or scans:
            stop_job(url, secret, j["id"])


def scenario_scan_of_a_sub_band_scans_just_that_band(page, url, secret):
    show_tone_waterfall(page, url, secret)
    wait_span(page, 1.5)  # drag_menu asserts at least 1 s
    # The upper fifth of the capture, off centre: one step of that width, kept inside the
    # recording (a capture-wide step centred there would leave it and fail the scan).
    drag_menu(page, 0.10, 0.30)
    footer = page.locator("#ctx-footer").text_content()
    bw = int(re.search(r"bandwidth_hz=(\d+)", footer).group(1))
    menu_click(page, "scan")
    scans = []
    try:
        deadline = time.monotonic() + 5.0
        while not scans and time.monotonic() < deadline:
            scans = running_scan_jobs(url, secret, "tone")
            time.sleep(0.2)
        assert len(scans) == 1, f"scan jobs on tone: {scans}"
        assert scans[0]["tuning"]["bandwidth_hz"] == bw, f"scan tuning {scans[0]['tuning']}, drag {bw}"
        wait_waterfall_follows(page, f"w.jobId === {json.dumps(scans[0]['id'])}", "scan mode")
        before = page.evaluate("window.zetaTest.wf().painted")
        page.wait_for_function(f"() => window.zetaTest.wf().painted > {before + 3}", timeout=10_000)
        # Its rows cover the capture the file source answers with: the band widens to them.
        wait_ticks(page, "100.024", "99.976", "scan band widened to its rows")
        now = running_scan_jobs(url, secret, "tone")
        assert [j["id"] for j in now] == [scans[0]["id"]], f"the scan stopped: {now}"
    finally:
        for j in scans:
            stop_job(url, secret, j["id"])
    page.wait_for_function("() => window.zetaTest.waterfallMode === 'spectrum'", timeout=10_000)


def scenario_overlays_follow_a_zoom(page, url, secret):
    show_tone_waterfall(page, url, secret)
    page.wait_for_function("() => window.zetaTest.wf().painted > 5", timeout=15_000)
    wait_ticks(page, "100.024", "99.976", "before zooming")
    # A label 12 kHz above the centre: a quarter of the way down from the top.
    top = page.evaluate("""() => {
      const el = window.zetaTest.label(100012000, "probe");
      return parseFloat(el.style.top) + el.offsetHeight / 2;
    }""")
    h = page.evaluate("document.querySelector('#waterfall canvas.wf-canvas').clientHeight")
    assert abs(top - h / 4) < 2, f"label at {top}, want {h / 4}"
    # A wheel notch x2 in about the centre, and the label read in the same task: it is at the
    # top edge at once, not only when the next column scrolls the overlays.
    moved = page.evaluate("""() => {
      const o = document.querySelector('#waterfall canvas.wf-overlay');
      const r = o.getBoundingClientRect();
      o.dispatchEvent(new WheelEvent('wheel', {deltaY: -100, deltaMode: 0, bubbles: true,
        cancelable: true, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2}));
      const el = document.querySelector('.ov-label');
      return parseFloat(el.style.top) + el.offsetHeight / 2;
    }""")
    assert abs(moved) < 2, f"label at {moved} right after the zoom, want 0"
    wait_ticks(page, "100.012", "99.988", "after zooming in")


# ---- view policy: the page yields (plan 11 Task 5) ------------------------------------------
# `retune` is the tone recording at 250 MHz, tunable over 200-300 MHz: a tune moves its
# capture's centre.

def job_record(url, secret, job):
    jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
    return next((j for j in jobs if j["id"] == job), None)


def source_info(url, secret, source):
    sources = http_json(url, secret, "/op", {"op": "source_list"})["value"]
    return next(s for s in sources if s["id"] == source)


def run_cmd(page, text):
    page.fill("#cmd", text)
    page.press("#cmd", "Enter")


def view_line(page, text, error=False):
    """The newest note line containing `text` (`.error` ones with `error`); the ops stream
    keeps adding lines, so the newest line overall may be another."""
    cls = "#transcript .line.note.error" if error else "#transcript .line.note:not(.error)"
    return page.locator(cls, has_text=text).last


def view_show(page):
    """Run `view show` and return its text once a new answer line is there."""
    before = page.locator("#transcript .line.note", has_text="(allowed").count()
    run_cmd(page, "view show")
    lines = page.locator("#transcript .line.note", has_text="(allowed")
    expect(lines).to_have_count(before + 1)
    return lines.last.text_content()


def current_capture(url, secret, source, within_s=10.0):
    """`source`'s current capture (source_list's `current`), waiting for one: right after a
    source is shown, the page's spectrum job may not have tuned it yet."""
    return wait_until(lambda: source_info(url, secret, source)["current"], within_s,
                      f"a capture on {source}")


def wait_until(pred, within_s, what, step_s=0.2):
    """Poll `pred()` until it returns a truthy value or `within_s` passes; that value."""
    deadline = time.monotonic() + within_s
    while True:
        v = pred()
        if v or time.monotonic() > deadline:
            assert v, f"{what} within {within_s} s"
            return v
        time.sleep(step_s)


def scenario_page_job_is_elastic_and_a_rigid_start_needs_no_replace(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    page.wait_for_function("() => window.zetaTest.wf() && window.zetaTest.wf().jobId")
    own = page.evaluate(WF_STATE_JS)["jobId"]
    rec = job_record(url, secret, own)
    assert rec and rec["kind"] == "spectrum" and rec["elastic"] is True, f"page job {rec}"
    # Its row is listed, marked elastic, with nothing but Stop.
    row = job_row(page, own)
    expect(row.locator(".kind")).to_have_text("spectrum elastic")
    expect(row.locator("button")).to_have_count(1)
    expect(row.locator("button.stop")).to_have_count(1)
    cur = current_capture(url, secret, "retune")["center_hz"]
    band = cur + 1_000_000 if cur + 1_000_000 < 299_000_000 else cur - 1_000_000
    r = http_json(url, secret, "/op", {"op": "job_start", "kind": "passthrough",
                                       "source": "retune", "center_hz": band,
                                       "bandwidth_hz": 10_000, "deviation_hz": None,
                                       "sideband": None, "elastic": False, "replace": []})
    assert r["result"] == "job", f"rigid start over the page's job: {r}"
    rigid = r["value"]
    try:
        def followed():
            src = source_info(url, secret, "retune")
            rec = job_record(url, secret, own)
            ok = (src["current"]["center_hz"] == band and rec
                  and rec["state"]["status"] == "running" and rec["tuning"] == src["current"])
            return (src, rec) if ok else None
        src, rec = wait_until(followed, 5.0, "the page's job follows the retune")
        assert src["holders"] == [rigid], f"holders {src['holders']}"
        assert own in src["elastic"], f"elastic {src['elastic']}"
        assert page.evaluate(WF_STATE_JS)["jobId"] == own, page.evaluate(WF_STATE_JS)
        # It keeps painting the new capture under the same job id.
        wait_waterfall_follows(page, f"w.jobId === {json.dumps(own)}", "after the relaunch")
        mid = f"{band / 1e6:.3f}"
        page.wait_for_function(
            f"() => ({TICKS_JS})()[2] === {json.dumps(mid)}", timeout=10_000)
    finally:
        stop_job(url, secret, rigid)


def scenario_stopping_the_page_job_starts_a_fresh_elastic_one(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    own = page.evaluate(WF_STATE_JS)["jobId"]
    job_row(page, own).locator("button.stop").click()
    wait_waterfall_follows(page, f"w.jobId && w.jobId !== {json.dumps(own)}", "fresh own job")
    fresh = page.evaluate(WF_STATE_JS)["jobId"]
    rec = job_record(url, secret, fresh)
    assert rec["elastic"] is True and rec["state"]["status"] == "running", f"fresh job {rec}"
    jobs = running_spectrum_jobs(url, secret, "retune")
    assert [j["id"] for j in jobs] == [fresh], f"spectrum jobs on retune: {jobs}"


def scenario_waterfall_reuses_an_elastic_spectrum_job_first(page, url, secret):
    # A rigid spectrum job (an older page's, persisted before elastic jobs) listed first on the
    # source: the waterfall reuses the elastic one beside it.
    fresh_spectrum_jobs(url, secret)
    rigid = start_job(url, secret, "spectrum", "aprs", 144_800_000, 48_000)
    try:
        elastic = http_json(url, secret, "/op", {
            "op": "job_start", "kind": "spectrum", "source": "aprs", "center_hz": 144_800_000,
            "bandwidth_hz": 48_000, "deviation_hz": None, "sideband": None, "elastic": True,
            "replace": []})["value"]
        page.set_viewport_size(WIDE)
        login(page, url, secret)
        page.click('.src-tab[data-id="aprs"]')
        page.wait_for_function(
            f"() => window.zetaTest.wf().jobId === {json.dumps(elastic)}", timeout=5_000)
    finally:
        stop_job(url, secret, rigid)
        fresh_spectrum_jobs(url, secret)


def scenario_theme_switch(page, url, secret):
    select_source(page, url, secret, "tone")
    expect(page.locator("html")).to_have_attribute("data-theme", "console")
    run_cmd(page, "view set theme plain")
    expect(view_line(page, "theme = plain")).to_be_visible()
    expect(page.locator("html")).to_have_attribute("data-theme", "plain")
    stored = page.evaluate("localStorage.getItem('zeta.view_policies')")
    assert '"theme":"plain"' in stored, stored
    run_cmd(page, "view set theme neon")
    neon = view_line(page, "neon", error=True)
    for theme in ("console", "plain", "terminal", "fixture_theme"):
        expect(neon).to_contain_text(theme)
    run_cmd(page, "view reset")
    expect(page.locator("html")).to_have_attribute("data-theme", "console")
    # The mic ends the command bar with the elbow's cap; a finished row reads in the theme's text.
    radii = page.evaluate("(() => { const s = getComputedStyle(document.getElementById('mic'));"
                          " return [s.borderStartStartRadius, s.borderEndEndRadius]; })()")
    assert radii == ["14px", "22px"], radii
    colours = page.evaluate("(() => { const r = document.createElement('div');"
                            " r.className = 'job finished'; r.dataset.colour = '1';"
                            " document.getElementById('jobs').append(r);"
                            " const c = getComputedStyle(r).color; r.remove();"
                            " const t = document.createElement('span'); t.style.color = 'var(--text)';"
                            " document.body.append(t); const want = getComputedStyle(t).color;"
                            " t.remove(); return [c, want]; })()")
    assert colours[0] == colours[1], colours
    # Live jobs' tags move between the rail (console) and their outlines (plain), the squelch
    # dot with them, none left behind.
    job = start_job(url, secret, "passthrough", "tone", 100_000_000, 10_000)
    demod = None
    try:
        # Off the tone, so its squelch stays closed.
        demod = start_job(url, secret, "fm_demod", "tone", 100_015_000, 12_500, deviation_hz=5000)
        page.evaluate("window.zetaTest.poll()")
        in_outline = page.locator(f'#waterfall .outline[data-key="{job}"] .job-tag')
        in_rail = page.locator(f'#rail .job-tag[data-job="{job}"]')
        dot_rail = page.locator(f'#rail .job-tag[data-job="{demod}"] .dot.closed')
        dot_outline = page.locator(f'#waterfall .outline[data-key="{demod}"] .job-tag .dot.closed')
        expect(in_rail).to_have_count(1)
        expect(dot_rail).to_have_count(1, timeout=5_000)
        run_cmd(page, "view set theme plain")
        expect(page.locator("html")).to_have_attribute("data-theme", "plain")
        expect(in_outline).to_have_count(1)
        expect(in_outline.locator(".kind")).to_have_text("passthrough")
        expect(dot_outline).to_have_count(1)
        expect(page.locator("#rail")).to_be_hidden()
        expect(page.locator("#rail .job-tag")).to_have_count(0)
        run_cmd(page, "view set theme console")
        expect(page.locator("html")).to_have_attribute("data-theme", "console")
        expect(in_rail).to_have_count(1)
        expect(in_outline).to_have_count(0)
        expect(in_rail.locator(".kind")).to_have_text("passthrough")
        expect(dot_rail).to_have_count(1)
        expect(page.locator("#waterfall .outline .job-tag")).to_have_count(0)
        for j in (job, demod):
            expect(page.locator(f'#waterfall .job-tag[data-job="{j}"]')).to_have_count(1)
    finally:
        for j in (job, demod):
            if j:
                stop_job(url, secret, j)


# Job ids differ from run to run, and so does each job's colour (overlays.js channelColour
# sums the id): the shots write every id, and its 6-character short form, as one fixed id and
# give every coloured element colour 1, so two runs of the same stylesheet match. A
# MutationObserver keeps it so through the page's own re-renders (it runs before each paint).
SHOT_STEADY_JS = """() => {
  if (window.__shotSteady) return;
  const ULID = /01[0-9A-HJKMNP-TV-Z]{24}/g;
  const FIXED = "01AAAAAAAAAAAAAAAAAAAAAAAA";
  const app = document.getElementById("app");
  const ids = new Set();
  const steady = () => {
    for (const el of app.querySelectorAll("[data-job], [data-key], [data-id]")) {
      for (const v of [el.dataset.job, el.dataset.key, el.dataset.id]) {
        if (v && /^01[0-9A-HJKMNP-TV-Z]{24}$/.test(v)) ids.add(v);
      }
    }
    const walker = document.createTreeWalker(app, NodeFilter.SHOW_TEXT);
    const texts = [];
    while (walker.nextNode()) texts.push(walker.currentNode);
    for (const t of texts) for (const m of t.data.match(ULID) || []) ids.add(m);
    const shorts = [...ids].map((id) => id.slice(-6));
    for (const t of texts) {
      let s = t.data.replace(ULID, FIXED);
      for (const short of shorts) s = s.split(short).join(FIXED.slice(-6));
      if (s !== t.data) t.data = s;
    }
    for (const el of app.querySelectorAll("[data-colour]")) {
      if (el.dataset.colour !== "1") el.dataset.colour = "1";
    }
  };
  steady();
  window.__shotSteady = new MutationObserver(steady);
  window.__shotSteady.observe(app, {subtree: true, childList: true, characterData: true,
                                    attributes: true, attributeFilter: ["data-colour"]});
}"""


def scenario_theme_shots(page, url, secret):
    """Screenshots of console and plain, wide and narrow, into ZETA_UI_SHOTS (nothing without
    it), for shotdiff.py to compare across a stylesheet move. The waterfall canvas, the status
    line and the live source numbers are masked: they change from run to run."""
    shots = os.environ.get("ZETA_UI_SHOTS")
    if not shots:
        return
    select_source(page, url, secret, "tone")
    demod = None
    try:
        # Off the tone, so its squelch stays closed and the tag reads the same every run.
        demod = start_job(url, secret, "fm_demod", "tone", 100_015_000, 12_500, deviation_hz=5000)
        # The page's own spectrum job and the demodulator both listed, so every run shows the
        # same rows.
        spectrum = wait_one_spectrum_job(url, secret, "tone", within_s=10.0)
        assert len(spectrum) == 1, spectrum
        job_row(page, spectrum[0]["id"])
        job_row(page, demod)
        for theme in ("console", "plain"):
            for name, size in (("wide", WIDE), ("narrow", NARROW)):
                page.set_viewport_size(size)
                page.wait_for_function(
                    f"() => document.documentElement.dataset.footprint === '{name}'")
                run_cmd(page, f"view set theme {theme}")
                expect(page.locator("html")).to_have_attribute("data-theme", theme)
                expect(page.locator(f'#waterfall .job-tag[data-job="{demod}"] .dot.closed')
                       ).to_have_count(1, timeout=5_000)
                page.evaluate("document.activeElement && document.activeElement.blur()")
                page.wait_for_timeout(500)
                page.evaluate(SHOT_STEADY_JS)
                page.screenshot(
                    path=os.path.join(shots, f"{theme}-{name}.png"), animations="disabled",
                    mask=[page.locator(".wf-canvas"), page.locator("#status"),
                          page.locator(".src-tab .health")])
    finally:
        if demod:
            stop_job(url, secret, demod)


# The built-in themes added in plan 26 (Tasks 8-11), each checked by scenario_new_themes.
NEW_THEMES = ["cyberpunk", "terminal", "psytrance", "vibecoder"]

# The motion a theme may start, provoked and read in one synchronous step (a jobs poll would
# re-sync `.speaking` and cancel a hand-made glitch, and a short animation would finish while
# a test waited): the speaking state on a job tag, keyboard focus on a button and focus in the
# command line, reading document.getAnimations() after each (it flushes style, so transitions
# and animations have started). The names of what runs: CSS animations by animationName, CSS
# transitions as "transition:<property>", anything else by its constructor.
MOTION_PROBE_JS = """(job) => {
  const seen = new Set();
  const read = () => {
    for (const a of document.getAnimations()) {
      seen.add(a.animationName || (a.transitionProperty ? "transition:" + a.transitionProperty
                                                        : a.constructor.name));
    }
  };
  if (document.activeElement) document.activeElement.blur();
  getComputedStyle(document.body).color;
  const tag = document.querySelector(`#waterfall .job-tag[data-job="${job}"]`);
  tag.classList.add("speaking");
  read();
  document.getElementById("listen-all").focus({focusVisible: true});
  read();
  document.getElementById("cmd").focus();
  read();
  tag.classList.remove("speaking");
  document.activeElement.blur();
  return [...seen].sort();
}"""


# Colour helpers for the contrast checks. `rgba(c)` normalises any CSS colour the browser
# computes (rgb(), color(srgb ...) from a color-mix, ...) to [r, g, b, a] by painting it on a
# 1x1 canvas (a an alpha 0-1; a colour the canvas cannot parse reads as transparent).
# `ground(el)` is the [r, g, b] an element's text actually sits on: its own background colour
# and its ancestors', from the element up to the first opaque one, composited; a layer under
# 0.05 alpha counts as transparent. A stack that never reaches an opaque layer is composited
# over the canvas ground (the background of <html>, else <body>, else white), as the browser
# paints it. An element painted only with a background image (a gradient) has an unknown
# colour, so the walk goes on to the solid colour below it. `settle()` finishes the CSS
# transitions in flight, so a check reads the colours a state settles on, not a frame of a
# fade into them.
COLOUR_HELPERS_JS = """(() => {
  const x = document.createElement("canvas").getContext("2d", {willReadFrequently: true});
  const rgba = (c) => {
    x.clearRect(0, 0, 1, 1);
    x.fillStyle = "rgba(0, 0, 0, 0)";
    x.fillStyle = c;
    x.fillRect(0, 0, 1, 1);
    const d = x.getImageData(0, 0, 1, 1).data;
    return [d[0], d[1], d[2], Math.round(d[3] / 255 * 100) / 100];
  };
  const canvas = () => {
    for (const e of [document.documentElement, document.body]) {
      const c = rgba(getComputedStyle(e).backgroundColor);
      if (c[3] >= 0.95) return c.slice(0, 3);
    }
    return [255, 255, 255];
  };
  const ground = (el) => {
    const layers = [];
    for (let e = el; e; e = e.parentElement) {
      const c = rgba(getComputedStyle(e).backgroundColor);
      if (c[3] < 0.05) continue;
      layers.push(c);
      if (c[3] >= 0.95) break;
    }
    let out = layers.length && layers[layers.length - 1][3] >= 0.95
      ? layers.pop().slice(0, 3) : canvas();
    while (layers.length) {
      const [r, g, b, a] = layers.pop();
      out = [r, g, b].map((v, i) => Math.round(v * a + out[i] * (1 - a)));
    }
    return out;
  };
  const settle = () => {
    for (const a of document.getAnimations()) {
      if (a instanceof CSSTransition) a.finish();
    }
  };
  return {rgba, ground, settle};
})()"""

# A keyboard-focused unselected source tab: [its name's colour, the ground it sits on].
FOCUSED_TAB_JS = """() => {
  const {rgba, ground, settle} = """ + COLOUR_HELPERS_JS + """;
  const tab = document.querySelector('.src-tab:not([aria-selected="true"])');
  tab.focus({focusVisible: true});
  settle();
  const name = tab.querySelector(".name");
  const out = [rgba(getComputedStyle(name).color).slice(0, 3), ground(name)];
  tab.blur();
  return out;
}"""

# The hovered action button in a job's (hot) row: its text, the ground it sits on, its own
# background colour ([r, g, b, a]) and the row's ground.
HOT_ACTION_JS = """(job) => {
  const {rgba, ground, settle} = """ + COLOUR_HELPERS_JS + """;
  settle();
  const row = document.querySelector(`#jobs .job[data-id="${job}"]`);
  const button = row.querySelector(".actions button");
  return {text: rgba(getComputedStyle(button).color).slice(0, 3), ground: ground(button),
          own: rgba(getComputedStyle(button).backgroundColor), row: ground(row)};
}"""


def visible_controls(page, ids):
    """The ids among `ids` whose centre is not hit by the element itself or a child (covered
    or off screen)."""
    return page.evaluate("""(ids) => ids.filter((id) => {
      const el = document.getElementById(id);
      const r = el.getBoundingClientRect();
      if (!r.width || !r.height) return true;
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
      return !(hit && el.contains(hit));
    })""", ids)


def scenario_new_themes(page, url, secret):
    """Each new built-in theme applies; it starts motion for a reader who has not asked for
    less (the probe can see it) and none for one who has, transitions included; its Listen to
    all (wide) and drawer toggle (narrow) stay visible and clickable; and, with ZETA_UI_SHOTS,
    it is shot wide and narrow as scenario_theme_shots does, the waterfall left unmasked so
    its ramp can be judged."""
    shots = os.environ.get("ZETA_UI_SHOTS")
    select_source(page, url, secret, "tone")
    demod = None
    still = page.context.browser.new_context(viewport=WIDE, reduced_motion="reduce")
    try:
        # Off the tone, so its squelch stays closed and the tag reads the same every run.
        demod = start_job(url, secret, "fm_demod", "tone", 100_015_000, 12_500, deviation_hz=5000)
        job_row(page, demod)
        calm = still.new_page()
        login(calm, url, secret)
        calm.click('.src-tab[data-id="tone"]')
        for theme in NEW_THEMES:
            for p in (page, calm):
                run_cmd(p, f"view set theme {theme}")
                expect(p.locator("html")).to_have_attribute("data-theme", theme)
                p.evaluate("window.zetaTest.poll()")
                expect(p.locator(f'#waterfall .job-tag[data-job="{demod}"]')
                       ).to_have_count(1, timeout=5_000)
            moving = page.evaluate(MOTION_PROBE_JS, demod)
            assert moving, f"{theme}: the motion probe saw nothing on a normal-motion page"
            still_running = calm.evaluate(MOTION_PROBE_JS, demod)
            assert still_running == [], \
                f"{theme}: motion under reduced motion: {still_running} (normal: {moving})"
            # Focus and hover never draw text on its own colour: a keyboard-focused unselected
            # source tab's name and a hovered action in the hot job row, each against the
            # ground it actually sits on (its own and its ancestors' backgrounds, composited).
            # A hovered action with a ground of its own also stands out of the hot row's.
            focused = page.evaluate(FOCUSED_TAB_JS)
            assert focused[0] != focused[1], f"{theme}: focused tab's name on its own colour: {focused}"
            job_row(page, demod).locator(".actions button").first.hover()
            expect(job_row(page, demod)).to_have_class(re.compile(r"\bhot\b"))
            hovered = page.evaluate(HOT_ACTION_JS, demod)
            assert hovered["text"] != hovered["ground"], \
                f"{theme}: hovered action in the hot row: {hovered}"
            if hovered["own"][3] >= 0.05:
                assert hovered["own"][:3] != hovered["row"], \
                    f"{theme}: hovered action melts into the hot row: {hovered}"
            page.mouse.move(0, 0)
            for name, size in (("wide", WIDE), ("narrow", NARROW)):
                page.set_viewport_size(size)
                page.wait_for_function(
                    f"() => document.documentElement.dataset.footprint === '{name}'")
                controls = ["listen-all"] if name == "wide" else ["listen-all", "drawer-toggle"]
                expect(page.locator("#listen-all")).to_be_visible()
                hidden = visible_controls(page, controls)
                assert hidden == [], f"{theme} {name}: covered or off screen: {hidden}"
                if not shots:
                    continue
                expect(page.locator(f'#waterfall .job-tag[data-job="{demod}"] .dot.closed')
                       ).to_have_count(1, timeout=5_000)
                page.evaluate("document.activeElement && document.activeElement.blur()")
                # A ribbon in the job's colour, and time for the waterfall to fill a little.
                page.evaluate(f"window.zetaTest.ribbon(100015000, 'copy, signal clear', "
                              f"'transcript', null, '{demod}')")
                page.wait_for_timeout(2_500)
                page.evaluate(SHOT_STEADY_JS)
                page.screenshot(
                    path=os.path.join(shots, f"{theme}-{name}.png"), animations="disabled",
                    mask=[page.locator("#status"), page.locator(".src-tab .health")])
            page.set_viewport_size(WIDE)
    finally:
        still.close()
        run_cmd(page, "view reset")
        if demod:
            stop_job(url, secret, demod)


# The right-most 10 columns of the waterfall hold the fixture theme's ramp (black to magenta):
# no pixel greener than it is red, and the tone well on the red side.
MAGENTA_AT_RIGHT_JS = """() => {
  const c = document.querySelector('#waterfall canvas.wf-canvas');
  if (!c || c.width < 10 || c.height < 1) return false;
  const d = c.getContext('2d').getImageData(c.width - 10, 0, 10, c.height).data;
  let best = 0;
  for (let i = 0; i < d.length; i += 4) {
    if (d[i + 1] > d[i]) return false;
    best = Math.max(best, d[i] - d[i + 1]);
  }
  return best > 100;
}"""


# Whether the left-most backing-pixel column of the waterfall canvas (no data scrolled to it
# yet) holds the ground colour `arg` = [r, g, b].
GROUND_AT_LEFT_JS = """(want) => {
  const c = document.querySelector('#waterfall canvas.wf-canvas');
  const d = c.getContext('2d').getImageData(0, 0, 1, c.height).data;
  for (let i = 0; i < d.length; i += 4) {
    if (d[i] === want[0] && d[i + 1] === want[1] && d[i + 2] === want[2]) return true;
  }
  return false;
}"""


def scenario_operator_theme(page, url, secret):
    """An operator theme from --themes-dir (ui.rs fake_themes) applies its tokens, its layout
    (no rail) and its waterfall ramp; a broken folder's id is not offered."""
    select_source(page, url, secret, "tone")
    try:
        run_cmd(page, "view set theme fixture_theme")
        expect(view_line(page, "theme = fixture_theme")).to_be_visible()
        html = page.locator("html")
        expect(html).to_have_attribute("data-theme", "fixture_theme")
        expect(html).to_have_attribute("data-rail", "off")
        page.wait_for_function(
            "() => getComputedStyle(document.documentElement)"
            ".getPropertyValue('--accent').trim() === '#ff00ff'")
        page.wait_for_function(MAGENTA_AT_RIGHT_JS, timeout=5_000)
        # --wf-bg in any CSS colour paints the canvas ground; a value that is no colour falls
        # back to #000030, not to the previous theme's ground.
        run_cmd(page, "view set theme hsl_bg")
        expect(html).to_have_attribute("data-theme", "hsl_bg")
        page.wait_for_function(GROUND_AT_LEFT_JS, arg=[0, 128, 0], timeout=5_000)
        run_cmd(page, "view set theme bad_bg")
        expect(html).to_have_attribute("data-theme", "bad_bg")
        page.wait_for_function(GROUND_AT_LEFT_JS, arg=[0, 0, 48], timeout=5_000)
        run_cmd(page, "view set theme console@broken")
        expect(view_line(page, "console@broken", error=True)).to_be_visible()
        run_cmd(page, "view set theme neon")
        expect(view_line(page, "neon", error=True)).to_contain_text("fixture_theme")
        expect(html).to_have_attribute("data-theme", "bad_bg")
    finally:
        run_cmd(page, "view reset")


def scenario_view_policies_are_shared(page, url, secret):
    """Shared view policies live in localStorage (every tab of the browser), per-tab ones
    (navigation states) in sessionStorage; an older page's radio prefs are carried over."""
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    others = []
    try:
        run_cmd(page, "view set theme plain")
        expect(page.locator("html")).to_have_attribute("data-theme", "plain")
        run_cmd(page, "view set follow free")
        expect(view_line(page, "follow = free")).to_be_visible()
        stored = page.evaluate("JSON.parse(localStorage.getItem('zeta.view_policies'))")
        assert stored == {"theme": "plain"}, stored
        tab = page.evaluate("JSON.parse(sessionStorage.getItem('zeta.view'))")
        assert tab == {"follow": "free"}, tab
        # A new tab of the same browser starts from the shared choice, not the per-tab one.
        second = page.context.new_page()
        others.append(second)
        second.set_viewport_size(WIDE)
        login(second, url, secret)
        expect(second.locator("html")).to_have_attribute("data-theme", "plain")
        assert view_value(second, "follow") == "follow target"
        # A shared change in the second applies in the first without a reload, per-tab not.
        run_cmd(second, "view set theme terminal")
        expect(page.locator("html")).to_have_attribute("data-theme", "terminal")
        run_cmd(second, "view set follow free")
        expect(view_line(second, "follow = free")).to_be_visible()
        run_cmd(second, "view set follow target")
        expect(view_line(second, "follow = target")).to_be_visible()
        # A shared key set after it reaches the first tab; only then is `follow` known to have
        # had its chance to arrive too.
        run_cmd(second, "view set theme plain")
        expect(page.locator("html")).to_have_attribute("data-theme", "plain")
        assert view_value(page, "follow") == "follow free", "a per-tab policy is the tab's own"
        # `view reset` in one clears the shared store, and the other follows.
        run_cmd(second, "view reset")
        expect(page.locator("html")).to_have_attribute("data-theme", "console")
        assert second.evaluate("localStorage.getItem('zeta.view_policies')") == "{}"
        # An older page's radio prefs are read once and moved.
        page.evaluate("""() => {
          localStorage.setItem('zeta.radio_prefs',
            JSON.stringify({radio_policy: 'ask', radio_prefer: 'tone,cb'}));
        }""")
        third = page.context.new_page()
        others.append(third)
        third.set_viewport_size(WIDE)
        login(third, url, secret)
        assert view_value(third, "radio_policy") == "radio_policy ask"
        assert view_value(third, "radio_prefer") == "radio_prefer tone,cb"
        assert third.evaluate("localStorage.getItem('zeta.radio_prefs')") is None
        moved = third.evaluate("JSON.parse(localStorage.getItem('zeta.view_policies'))")
        assert moved == {"radio_policy": "ask", "radio_prefer": "tone,cb"}, moved
        # Only one of the two keys set: the other stays at its default, not "undefined".
        page.evaluate("""() => {
          localStorage.removeItem('zeta.view_policies');
          localStorage.setItem('zeta.radio_prefs', JSON.stringify({radio_policy: 'free-first'}));
        }""")
        fourth = page.context.new_page()
        others.append(fourth)
        fourth.set_viewport_size(WIDE)
        login(fourth, url, secret)
        assert view_value(fourth, "radio_policy") == "radio_policy free-first"
        assert view_value(fourth, "radio_prefer") == "radio_prefer none"
        only = fourth.evaluate("JSON.parse(localStorage.getItem('zeta.view_policies'))")
        assert only == {"radio_policy": "free-first"}, only

        # An older page kept every policy per tab. The first tab of this build to find no
        # shared store carries its tab's shared-kind values into one, leaving its tab store as
        # it was; a later tab, whatever its own old values, takes the store.
        def tab_with(stored):
            p = page.context.new_page()
            others.append(p)
            p.add_init_script(f"sessionStorage.setItem('zeta.view', {json.dumps(json.dumps(stored))})")
            p.set_viewport_size(WIDE)
            login(p, url, secret)
            return p

        page.evaluate("localStorage.removeItem('zeta.view_policies')")
        old = {"theme": "terminal", "side": "jobs", "follow": "free"}
        fifth = tab_with(old)
        expect(fifth.locator("html")).to_have_attribute("data-theme", "terminal")
        assert view_value(fifth, "side") == "side jobs"
        assert view_value(fifth, "follow") == "follow free"
        seeded = fifth.evaluate("JSON.parse(localStorage.getItem('zeta.view_policies'))")
        assert seeded == {"theme": "terminal", "side": "jobs"}, seeded
        assert fifth.evaluate("JSON.parse(sessionStorage.getItem('zeta.view'))") == old
        sixth = tab_with({"theme": "plain"})
        expect(sixth.locator("html")).to_have_attribute("data-theme", "terminal")
        # Once the store exists, a reset stays reset over a reload of an old tab.
        run_cmd(fifth, "view reset")
        expect(fifth.locator("html")).to_have_attribute("data-theme", "console")
        fifth.reload()
        expect(fifth.locator("#login")).to_be_hidden()
        expect(fifth.locator('.src-tab[data-id="tone"]')).to_be_visible()
        expect(fifth.locator("html")).to_have_attribute("data-theme", "console")
        assert view_value(fifth, "side") == "side both"

        # `dir` or `time_flow` changed in another tab closes this tab's menu and drops a drag
        # in progress (both were placed for the other direction).
        page.click('.src-tab[data-id="tone"]')
        wait_span(page, MENU_SPAN_S)
        menu = drag_menu(page)
        run_cmd(second, "view set time_flow left")
        expect(page.locator("#waterfall")).to_have_attribute("data-newest", "left")
        expect(menu).to_be_hidden()
        box = page.locator("#waterfall canvas.wf-canvas").bounding_box()
        page.mouse.move(box["x"] + 60, box["y"] + box["height"] * 0.4)
        page.mouse.down()
        page.mouse.move(box["x"] + box["width"] - 60, box["y"] + box["height"] * 0.6, steps=4)
        run_cmd(second, "view set dir rtl")
        expect(page.locator("html")).to_have_attribute("dir", "rtl")
        page.mouse.up()
        page.wait_for_timeout(300)
        expect(menu).to_be_hidden()
        # A logged-out page no longer answers another tab's change (it threw on the gone
        # waterfall), and nothing it left listening fails.
        errors = []
        second.on("pageerror", lambda e: errors.append(str(e)))
        second.evaluate("() => { window.zetaTest.setSecret('wrong'); window.zetaTest.poll(); }")
        expect(second.locator("#login")).to_be_visible()
        run_cmd(page, "view set time_flow left")  # (a change, whatever came before)
        expect(page.locator("#waterfall")).to_have_attribute("data-newest", "left")
        run_cmd(page, "view set time_flow right")
        expect(page.locator("#waterfall")).to_have_attribute("data-newest", "right")
        run_cmd(page, "view set dir ltr")
        expect(page.locator("html")).to_have_attribute("dir", "ltr")
        second.wait_for_timeout(300)
        assert not errors, errors
    finally:
        for p in others:
            p.close()
        run_cmd(page, "view reset")


def scenario_theme_gone_falls_back(page, url, secret):
    """A stored theme that is no longer there falls back to console, saying so once."""
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    page.evaluate("localStorage.setItem('zeta.view_policies', JSON.stringify({theme: 'gone'}))")
    page.reload()
    expect(page.locator("#login")).to_be_hidden()
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    line = page.locator("#transcript .line", has_text="theme gone is not available; using console")
    expect(line).to_have_count(1)
    html = page.locator("html")
    expect(html).to_have_attribute("data-theme", "console")
    expect(html).to_have_attribute("data-rail", "on")
    page.wait_for_function(
        "() => !(localStorage.getItem('zeta.view_policies') || '').includes('gone')")
    # The themes list has answered too (fixture_theme is offered), and said nothing more.
    page.wait_for_function("() => window.zetaTest.themeIds().includes('fixture_theme')")
    expect(line).to_have_count(1)
    run_cmd(page, "view set theme plain")
    expect(html).to_have_attribute("data-theme", "plain")
    run_cmd(page, "view reset")


def scenario_theme_switch_live(page, url, secret):
    """A switch console -> plain -> console moves live tags without losing their state, and
    an open graph view redraws in the new theme."""
    select_source(page, url, secret, "tone")
    demod = None
    try:
        # Off the tone, so its squelch stays closed.
        demod = start_job(url, secret, "fm_demod", "tone", 100_015_000, 12_500, deviation_hz=5000)
        row = job_row(page, demod)
        row.dispatch_event("pointerenter")
        in_rail = page.locator(f'#rail .job-tag[data-job="{demod}"]')
        in_outline = page.locator(f'#waterfall .outline[data-key="{demod}"] .job-tag')
        expect(in_rail.locator(".dot.closed")).to_have_count(1, timeout=5_000)
        expect(in_rail).to_have_class(re.compile(r"\bhot\b"))
        in_rail.evaluate("t => t.classList.add('speaking')")
        html = page.locator("html")
        for theme, tag in (("plain", in_outline), ("console", in_rail)):
            run_cmd(page, f"view set theme {theme}")
            expect(html).to_have_attribute("data-theme", theme)
            expect(tag).to_have_count(1)
            expect(tag).to_have_class(re.compile(r"\bhot\b"))
            expect(tag).to_have_class(re.compile(r"\bspeaking\b"))
            expect(tag.locator(".dot.closed")).to_have_count(1)
        modal = open_graph(page, demod)
        rect = modal.locator('svg .graph-node[data-kind="nbfm_demod"] rect')
        expect(rect).to_have_count(1)
        look = "r => [getComputedStyle(r).fill, r.getAttribute('rx')]"
        console_look = rect.evaluate(look)
        run_cmd(page, "view set theme plain")
        expect(html).to_have_attribute("data-theme", "plain")
        page.wait_for_function(
            "() => document.querySelector("
            "'#graph svg .graph-node[data-kind=\"nbfm_demod\"] rect')?.getAttribute('rx') === '3'")
        plain_look = rect.evaluate(look)
        assert plain_look[0] != console_look[0], (console_look, plain_look)
        run_cmd(page, "view set theme console")
        expect(html).to_have_attribute("data-theme", "console")
        page.wait_for_function(
            "() => document.querySelector("
            "'#graph svg .graph-node[data-kind=\"nbfm_demod\"] rect')?.getAttribute('rx') === '14'")
        assert rect.evaluate(look) == console_look, (console_look, rect.evaluate(look))
        page.keyboard.press("Escape")
    finally:
        run_cmd(page, "view reset")
        if demod:
            stop_job(url, secret, demod)


# The selectors docs/reference/themes.md promises a theme may target (spec 5). Each must match on a page
# with a running demodulator, a ribbon, a collapsed pane, a pane docked right, the map, the
# graph view and a job's menu open, and each must appear verbatim in the docs.
THEME_HOOKS = [
    "#top", ".brand", ".src-tab", '.src-tab[aria-selected="true"]', "#rail", ".wf-axis",
    "#waterfall", ".wf-canvas", "#side", "section.pane", ".pane-head",
    "section.pane[data-collapsed]", "#panes", "#bar", "#cmd", "#mic", "#map", "#graph",
    '[role="menu"]', ".ctx-item", ".ctx-sub", ".ctx-sep", ".job", ".job .kind", ".job .band", '.job[data-state="running"]',
    ".job-tag", ".job-tag .kind", ".job-tag .channel", ".job-tag .centre", ".ov-ribbon",
    ".outline", ".graph-node.selected", ".job-tag.hot", ".job-tag.speaking",
    ".job-tag .dot.closed", "html[data-theme]", "html[data-rail]", "html[data-footprint]",
    ".map-tab", "html[data-main]", "html[data-dock]", "section.pane.dock",
    ".src-tab.default", ".src-tab .default-mark",
    "html[data-map-tiles]", "#map .map-tile-note",
    ".mark-1", ".mark-differs", ".subject-legend",
    '.job-group[data-kind="siblings"]', ".job .rate", ".job .heard",
]


def scenario_theme_hooks(page, url, secret):
    """Every hook the theme docs list exists in the live page and is named in docs/reference/themes.md."""
    root = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(
        os.path.dirname(os.path.abspath(__file__))))))
    with open(os.path.join(root, "docs", "reference", "themes.md"), encoding="utf-8") as f:
        docs = f.read()
    missing = [h for h in THEME_HOOKS if f"`{h}`" not in docs]
    assert not missing, f"docs/reference/themes.md does not list: {missing}"
    page.set_viewport_size(WIDE)
    select_source(page, url, secret, "tone")
    demod = None
    pair_jobs = []
    try:
        # Off the tone, so its squelch stays closed (the idle state hook).
        demod = start_job(url, secret, "fm_demod", "tone", 100_015_000, 12_500, deviation_hz=5000)
        row = job_row(page, demod)
        # The handler marks (plan 43) need two handlers of one subject.
        own, sib = start_pair_siblings(page, url, secret)
        pair_jobs = [own, sib]
        expect(page.locator("#subjects .subject-legend")).to_have_count(1, timeout=20_000)
        page.evaluate("window.zetaTest.ribbon('hooks')")
        run_cmd(page, "view set main map")
        expect(page.locator("#map")).to_be_visible()
        run_cmd(page, "view set dock right")
        run_cmd(page, "view set pane explore")
        expect(page.locator("#side section.pane.dock")).to_have_count(1)
        page.click("#pane-transcript .pane-head")
        tag = page.locator(f'#rail .job-tag[data-job="{demod}"]')
        expect(tag.locator(".dot.closed")).to_have_count(1, timeout=5_000)
        open_graph(page, demod)
        page.locator("#graph .graph-node").first.click()
        row.dispatch_event("pointerenter")
        expect(tag).to_have_class(re.compile(r"\bhot\b"))
        tag.evaluate("t => t.classList.add('speaking')")
        # A menu's entries exist while it is open: the job's menu, from its row's ⋯ (under the
        # graph view, so dispatched).
        row.locator("button.more").dispatch_event("click")
        expect(page.locator("#ctx-outline")).to_be_visible()
        page.locator('#ctx-outline .ctx-item[data-group="next"]').dispatch_event("click")
        expect(page.locator('#ctx-outline .ctx-sub[data-group="next"] .ctx-sep')).to_be_visible()
        for hook in THEME_HOOKS:
            expect(page.locator(hook).first, hook).to_be_attached()
        page.keyboard.press("Escape")
    finally:
        run_cmd(page, "view reset")
        for job in [demod, *pair_jobs]:
            if job:
                stop_job(url, secret, job)


def scenario_source_bar_shows_live_numbers(page, url, secret):
    select_source(page, url, secret, "tone")
    tab = page.locator('.src-tab[aria-selected="true"]')
    health = tab.locator(".health")
    expect(health.locator('.v[data-field="hold"]')).to_have_text(re.compile(r"^\d+$"))
    expect(health.locator('.v[data-field="bank"]')).to_have_text(re.compile(r"^(direct|\d+)$"))
    expect(health.locator('.v[data-field="gain"]')).to_have_text(
        re.compile(r"^(auto|-?\d+(\.\d+)? dB|—)$"))
    assert "hold" in (tab.get_attribute("title") or "")
    run_cmd(page, "view set theme plain")
    expect(health).to_be_hidden()


def scenario_view_set_show_reset(page, url, secret):
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    run_cmd(page, "view set follow free")
    expect(view_line(page, "follow = free")).to_have_text("follow = free")
    shown = view_show(page)
    for text in ("follow free", "zoom_out scan", "auto_scan_stop inside",
                 "finished_rows_s 60", "scanner auto", "plan auto", "main rf", "map auto",
                 "home none",
                 "subjects auto", "subject_dim_s 60", "subject_drop_s 300",
                 "origin_fade_s 300", "pane none", "theme console", "side both", "dock auto",
                 "map_tiles auto", "radio_policy focus", "radio_prefer none", "video smooth", "dir auto", "time_flow right"):
        assert text in shown, f"{text!r} not in view show: {shown!r}"
    assert shown.count("\n") == 22, f"view show: {shown!r}"
    run_cmd(page, "view set follow sideways")
    expect(view_line(page, "sideways", error=True)).to_contain_text("target, free")
    run_cmd(page, "view set finished_rows_s 5")
    expect(view_line(page, "finished_rows_s = 5")).to_be_visible()
    run_cmd(page, "view set finished_rows_s -1")
    expect(view_line(page, '"-1"', error=True)).to_be_visible()
    run_cmd(page, "view set nosuch 1")
    expect(view_line(page, "nosuch", error=True)).to_contain_text(
        "follow, zoom_out, auto_scan_stop, finished_rows_s, scanner, plan, main, map, home, "
        "subjects, subject_dim_s, subject_drop_s")
    run_cmd(page, "view reset")
    expect(view_line(page, "view policies reset")).to_be_visible()
    shown = view_show(page)
    assert "follow target" in shown and "finished_rows_s 60" in shown, shown
    # Nothing went to /ask.
    expect(page.locator("#transcript .line.assistant")).to_have_count(0)
    # Ruling R24: other text starting "view " is a question for the agent, not a view command.
    run_cmd(page, "view the strongest signal")
    expect(page.locator("#transcript .line.assistant")).to_have_count(1)
    expect(page.locator("#transcript .line", has_text='view: expected')).to_have_count(0)
    # The values live in sessionStorage and survive a reload.
    run_cmd(page, "view set scanner aprs")
    expect(view_line(page, "scanner = aprs")).to_be_visible()
    page.reload()
    expect(page.locator("#login")).to_be_hidden()
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    assert "scanner aprs" in view_show(page)
    stored = page.evaluate("JSON.parse(sessionStorage.getItem('zeta.view'))")
    assert stored.get("scanner") == "aprs", f"zeta.view {stored}"


def scenario_finished_rows_age_out(page, url, secret):
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set finished_rows_s 1")
    expect(view_line(page, "finished_rows_s = 1")).to_be_visible()
    job = start_job(url, secret, "passthrough", "tone", 100_000_000, 10_000)
    job_row(page, job)
    stop_job(url, secret, job)
    page.evaluate("window.zetaTest.poll()")
    row = page.locator(f'#jobs > .job[data-id="{job}"]')
    expect(row.locator(".reason")).to_have_text("stopped")
    expect(row.locator("button.stop")).to_have_count(0)
    # Past finished_rows_s the row moves into the ended fold; it does not vanish.
    expect(row).to_have_count(0, timeout=3_000)
    expect(page.locator(f'#jobs details.jobs-ended .job[data-id="{job}"]')).to_have_count(1)
    # 0: a stopped job goes to the fold at once.
    run_cmd(page, "view set finished_rows_s 0")
    job = start_job(url, secret, "passthrough", "tone", 100_000_000, 10_000)
    stop_job(url, secret, job)
    for _ in range(5):
        page.evaluate("window.zetaTest.poll()")
        page.wait_for_timeout(300)
        expect(page.locator(f'#jobs > .job[data-id="{job}"]')).to_have_count(0)
    expect(page.locator(f'#jobs details.jobs-ended .job[data-id="{job}"]')).to_have_count(1)
    # view clear drops the finished rows at once, the fold's too.
    run_cmd(page, "view set finished_rows_s 60")
    job = start_job(url, secret, "passthrough", "tone", 100_000_000, 10_000)
    stop_job(url, secret, job)
    page.evaluate("window.zetaTest.poll()")
    expect(page.locator(f'#jobs > .job[data-id="{job}"] .reason')).to_have_text("stopped")
    run_cmd(page, "view clear")
    expect(page.locator(f'#jobs .job[data-id="{job}"]')).to_have_count(0)
    expect(page.locator("#jobs details.jobs-ended")).to_have_count(0)
    page.evaluate("window.zetaTest.poll()")
    page.wait_for_timeout(300)
    expect(page.locator(f'#jobs .job[data-id="{job}"]')).to_have_count(0)


def only_jobs(page, rewrite):
    """Answer the page's job_list with `rewrite(jobs)`: the node's own records, changed. The
    test node cannot cheaply fail a job, nor add a job's context notes, and an earlier
    scenario's ended jobs would also fill the ended fold, so a rewrite returns just the
    records the scenario means."""
    def route(r):
        if '"job_list"' not in (r.request.post_data or ""):
            return r.continue_()
        resp = r.fetch()
        data = resp.json()
        data["value"] = rewrite(data.get("value") or [])
        return r.fulfill(response=resp, body=json.dumps(data))

    page.route("**/op", route)


def scenario_a_failed_row_stays_until_dismissed(page, url, secret):
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set finished_rows_s 1")
    expect(view_line(page, "finished_rows_s = 1")).to_be_visible()
    job = start_job(url, secret, "passthrough", "tone", 100_000_000, 10_000)
    stop_job(url, secret, job)
    why = {"reason": "decoder crashed"}

    def fail(jobs):
        out = []
        for j in jobs:
            if j["id"] == job:
                j["state"] = {"status": "failed", "reason": why["reason"]}
                out.append(j)
        return out

    only_jobs(page, fail)
    row = job_row(page, job)
    expect(row.locator(".reason")).to_have_text("decoder crashed")
    expect(row.locator("button.restart")).to_have_count(1)
    # Past finished_rows_s, a failed row is still in the list, Restart and all.
    page.wait_for_timeout(3_000)
    page.evaluate("window.zetaTest.poll()")
    row = page.locator(f'#jobs > .job[data-id="{job}"]')
    expect(row).to_have_count(1)
    expect(row.locator("button.restart")).to_have_count(1)
    expect(page.locator("#jobs details.jobs-ended")).to_have_count(0)
    dismiss = row.locator("button.dismiss")
    expect(dismiss).to_have_text("\u00d7")
    expect(dismiss).to_have_attribute("title", "Dismiss this row; the job is not changed")
    dismiss.click()
    ended = page.locator("#jobs details.jobs-ended")
    expect(page.locator(f'#jobs > .job[data-id="{job}"]')).to_have_count(0)
    expect(ended).to_have_count(1)
    expect(ended.locator("summary")).to_have_text("ended: 1")
    page.evaluate("window.zetaTest.poll()")
    expect(page.locator(f'#jobs > .job[data-id="{job}"]')).to_have_count(0)
    # The same job failing for another reason is a new failure: back in the list.
    why["reason"] = "the device went away"
    page.evaluate("window.zetaTest.poll()")
    row = page.locator(f'#jobs > .job[data-id="{job}"]')
    expect(row).to_have_count(1)
    expect(row.locator(".reason")).to_have_text("the device went away")


def scenario_a_stopped_row_ages_into_the_ended_fold(page, url, secret):
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set finished_rows_s 1")
    expect(view_line(page, "finished_rows_s = 1")).to_be_visible()
    job = start_job(url, secret, "passthrough", "tone", 100_000_000, 10_000)
    def mine(jobs):
        ended = ("stopped", "failed")
        return [j for j in jobs if j["id"] == job or (j.get("state") or {}).get("status") not in ended]

    only_jobs(page, mine)
    job_row(page, job)
    stop_job(url, secret, job)
    page.evaluate("window.zetaTest.poll()")
    in_list = page.locator(f'#jobs > .job[data-id="{job}"]')
    expect(in_list).to_have_count(0, timeout=3_000)
    ended = page.locator("#jobs details.jobs-ended")
    expect(ended.locator("summary")).to_have_text("ended: 1")
    expect(ended).not_to_have_attribute("open", "")
    ended.locator("summary").click()
    row = ended.locator(f'.job[data-id="{job}"]')
    expect(row).to_be_visible()
    expect(row.locator(".reason")).to_have_text("stopped")
    expect(row.locator("button.restart")).to_have_count(1)
    run_cmd(page, "view clear")
    expect(page.locator("#jobs details.jobs-ended")).to_have_count(0)
    expect(page.locator(f'#jobs .job[data-id="{job}"]')).to_have_count(0)


def scenario_a_row_shows_its_context_notes(page, url, secret):
    select_source(page, url, secret, "tone")
    ended = start_job(url, secret, "passthrough", "tone", 100_000_000, 10_000)
    stop_job(url, secret, ended)
    running = start_job(url, secret, "passthrough", "tone", 100_010_000, 10_000)
    try:
        def notes(jobs):
            out = []
            for j in jobs:
                if j["id"] == ended:
                    j.setdefault("context", {}).update({
                        "stopped_after": "the device went away",
                        "forced": "a stage did not end within 5 s",
                        "released": {"from": "watch-abc123456789", "by": "job_restart", "t_ns": 1},
                        "kept_by": "watch-def987654321",
                        "input": {"skipped_frames": 12, "skipped_ms": 340, "last_skip_ns": 2},
                    })
                    out.append(j)
                elif j["id"] == running:
                    j.setdefault("context", {})["released"] = {
                        "from": "watch-abc111222333", "by": "job_restart", "t_ns": 1}
                    out.append(j)
            return out

        only_jobs(page, notes)
        row = job_row(page, ended)
        reason = row.locator(".reason")
        expect(reason).to_have_text("stopped after: the device went away")
        text = row.locator("span.notes")
        expect(text).to_have_count(1)
        for want in ["forced: a stage did not end within 5 s",
                     "released from watch 456789",
                     "kept by watch 654321",
                     "input skipped 12 frames (340 ms)"]:
            expect(text).to_contain_text(want)
        title = row.get_attribute("title")
        for want in ["stopped after: the device went away", "forced: a stage did not end within 5 s",
                     "released from watch 456789", "kept by watch 654321",
                     "input skipped 12 frames (340 ms)"]:
            assert want in title, f"title {title!r} lacks {want!r}"
        run_row = job_row(page, running)
        expect(run_row.locator("span.notes")).to_have_text("released from watch 222333")
        assert "released from watch 222333" in run_row.get_attribute("title")
    finally:
        stop_job(url, secret, running)


def scenario_conflict_offers_replace(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    a = start_job(url, secret, "passthrough", "retune", 250_000_000, 10_000)
    new = None
    try:
        op = {"op": "job_start", "kind": "passthrough", "source": "retune",
              "center_hz": 251_000_000, "bandwidth_hz": 10_000, "deviation_hz": None,
              "sideband": None, "elastic": False, "replace": []}
        run_cmd(page, json.dumps(op))
        line = page.locator("#transcript .line.error",
                            has_text=re.compile(rf"conflict.*held by passthrough {a} @ 250\.000"))
        expect(line).to_have_count(1)
        button = line.locator("button", has_text=f"stop passthrough {a[-6:]} and retry")
        expect(button).to_have_count(1)
        button.click()

        def handed_over():
            jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
            mine = next(j for j in jobs if j["id"] == a)
            news = [j for j in jobs if j["kind"] == "passthrough" and j["source"] == "retune"
                    and j["state"]["status"] == "running"
                    and j["tuning"]["center_hz"] == 251_000_000]
            return news[0]["id"] if mine["state"]["status"] == "stopped" and news else None
        new = wait_until(handed_over, 5.0, "A stopped and the new job running")
        cur = current_capture(url, secret, "retune")
        assert cur["center_hz"] == 251_000_000, f"current {cur}"
        expect(page.locator("#transcript .line.op",
                            has_text=re.compile(rf"replace=… → job {new}"))).to_have_count(1)
    finally:
        stop_job(url, secret, a)
        if new:
            stop_job(url, secret, new)


# ---- pins and gain from the command line (plan 12 Task 7) ------------------------------------

def try_op(url, secret, body):
    """POST `body` to /op; the decoded reply, or the decoded error JSON of a 4xx answer."""
    try:
        return http_json(url, secret, "/op", body)
    except urllib.error.HTTPError as e:
        return json.loads(e.read())


def scenario_source_pin_unpin_and_gain_commands(page, url, secret):
    select_source(page, url, secret, "retune")
    tab = page.locator('.src-tab[data-id="retune"]')
    cur = wait_until(lambda: source_info(url, secret, "retune")["current"], 5.0,
                     "retune has a capture")
    other = 260_000_000 if abs(cur["center_hz"] - 260_000_000) > 2_000_000 else 240_000_000
    job = None
    try:
        run_cmd(page, "source pin")
        expect(page.locator("#transcript .line.note:not(.error)", has_text=(
            f"pinned retune at {cur['center_hz']} Hz, {cur['bandwidth_hz']} Hz"))).to_have_count(1)
        assert source_info(url, secret, "retune")["pin"] is not None, "no pin after source pin"
        page.evaluate("window.zetaTest.poll()")
        expect(tab.locator(".tag.pin")).to_have_count(1)
        expect(page.locator('#waterfall .outline[data-key="pin"]')).to_be_visible()
        expect(page.locator('#waterfall .outline[data-key="pin"] .outline-label')
               ).to_have_text("pin")
        expect(page.locator('#waterfall .outline[data-key="pin"] .job-tag')).to_have_count(0)
        expect(page.locator('#waterfall .outline[data-key="pin"] .outline-handle')
               ).to_have_count(0)
        expect(page.locator('#waterfall .outline[data-key="capture"]')).to_have_count(0)
        # A rigid start elsewhere: the pin holds the source, and nobody else does.
        r = try_op(url, secret, {"op": "job_start", "kind": "passthrough", "source": "retune",
                                 "center_hz": other, "bandwidth_hz": 10_000,
                                 "deviation_hz": None, "sideband": None, "elastic": False,
                                 "replace": []})
        assert r.get("error") == "conflict", f"job_start on the pinned source: {r}"
        line = page.locator("#transcript .line.error", has_text="held by nobody").filter(
            has_text="unpin source retune (source_unpin)")
        expect(line).to_have_count(1)
        button = line.locator("button", has_text="unpin retune and retry")
        expect(button).to_have_count(1)
        button.click()

        def started():
            jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
            run = [j for j in jobs if j["kind"] == "passthrough" and j["source"] == "retune"
                   and j["state"]["status"] == "running" and j["tuning"]["center_hz"] == other]
            return run[0]["id"] if run else None
        job = wait_until(started, 3.0, "the retried job running")
        assert source_info(url, secret, "retune")["pin"] is None, "still pinned after unpin"
        expect(tab.locator(".tag.pin")).to_have_count(0, timeout=3_000)
        # A recording has no adjustable gain: the op's error text.
        run_cmd(page, "source gain 20")
        expect(page.locator("#transcript .line.note.error",
                            has_text="source has no adjustable gain")).to_have_count(1)
        run_cmd(page, "source pin 999")
        expect(page.locator("#transcript .line.note.error",
                            has_text="source pin: expected <center_hz> <bandwidth_hz>")
               ).to_have_count(1)
        # Any other text starting "source " is a question for the agent.
        run_cmd(page, "source of the noise")
        expect(page.locator("#transcript .line.assistant")).to_have_count(1)
    finally:
        if job:
            stop_job(url, secret, job)
        try_op(url, secret, {"op": "source_unpin", "source": "retune"})


# ---- automatic scans on the scanner source (plan 11 Task 6) ---------------------------------
# A view past the fine capture starts the page's own scan on the tab's scanner: the shown source
# under `scanner auto`, the source named otherwise (`scanner` here, whose range holds 100 MHz);
# a scan the page did not start is never touched.

def zoom_tone_out(page, url, secret):
    """Show `tone`, name `scanner` as the tab's scanner (auto never borrows another radio)
    and zoom x2 out past the capture (the caller stopped stray scans)."""
    show_tone_waterfall(page, url, secret)
    run_cmd(page, "view set scanner scanner")
    expect(view_line(page, "scanner = scanner")).to_be_visible()
    page.wait_for_function("() => window.zetaTest.wf().painted > 5")
    wait_ticks(page, "100.024", "99.976", "before zooming")
    wheel_at_centre(page, 100)
    wait_ticks(page, "100.048", "99.952", "the view leaves the capture")


def zoom_tone_in(page):
    wheel_at_centre(page, -100)
    wait_ticks(page, "100.024", "99.976", "back inside the capture")


def stopped(url, secret, job):
    rec = job_record(url, secret, job)
    return rec is not None and rec["state"]["status"] != "running"


def scenario_zoom_out_starts_and_stops_an_auto_scan(page, url, secret):
    stop_scans(url, secret)
    try:
        zoom_tone_out(page, url, secret)
        scans = wait_until(lambda: running_scan_jobs(url, secret, "scanner"), 3.0,
                           "an automatic scan on scanner")
        assert len(scans) == 1, f"scans on scanner: {scans}"
        own = scans[0]
        bw = own["tuning"]["bandwidth_hz"]
        assert abs(bw - 96_000) <= 96_000 * 0.05, f"scan tuning {own['tuning']}, view 96 kHz"
        assert abs(own["tuning"]["center_hz"] - 100_000_000) <= 2_000, own["tuning"]
        assert page.evaluate(AUTO_SCAN_JS) == own["id"], page.evaluate(AUTO_SCAN_JS)
        # The view left the capture without a retune: the shown source keeps its own job.
        assert ensure_lines(page) == 0, "a source_ensure was issued for the coarse view"
        assert running_scan_jobs(url, secret, "tone") == [], "a scan on the shown source"
        # The coarse layer follows the scan's frames.
        page.wait_for_function(
            f"() => window.zetaTest.coarse().scanJobId === {json.dumps(own['id'])}"
            " && window.zetaTest.coarse().rows > 0", timeout=5_000)
        zoom_tone_in(page)
        wait_until(lambda: stopped(url, secret, own["id"]), 3.0, "the automatic scan stopped")
        assert running_scan_jobs(url, secret, "scanner") == [], "a scan still runs on scanner"
    finally:
        stop_scans(url, secret)


def scenario_auto_scanner_never_borrows_another_radio(page, url, secret):
    # A tab's operations run on its own radio: under `scanner auto` a view past the capture of
    # a free shown source starts nothing on another radio, though `scanner` is free and its
    # range holds the view.
    stop_scans(url, secret)
    try:
        show_tone_waterfall(page, url, secret)
        page.wait_for_function("() => window.zetaTest.wf().painted > 5")
        assert "scanner auto" in view_show(page)
        wheel_at_centre(page, 100)
        page.wait_for_timeout(1_500)
        assert running_scan_jobs(url, secret, "scanner") == [], "auto borrowed another radio"
    finally:
        stop_scans(url, secret)


def scenario_manual_scan_is_left_alone(page, url, secret):
    stop_scans(url, secret)
    manual = start_job(url, secret, "scan", "scanner", 100_000_000, 96_000)
    try:
        zoom_tone_out(page, url, secret)
        # It is shown (followed read-only), and nothing else starts.
        page.wait_for_function(
            f"() => window.zetaTest.coarse().followed === {json.dumps(manual)}", timeout=5_000)
        page.wait_for_timeout(1_000)
        assert [j["id"] for j in running_scan_jobs(url, secret, "scanner")] == [manual]
        assert running_scan_jobs(url, secret, "tone") == [], "a scan on the shown source"
        assert page.evaluate(AUTO_SCAN_JS) is None, page.evaluate(AUTO_SCAN_JS)
        zoom_tone_in(page)
        page.wait_for_timeout(1_000)
        rec = job_record(url, secret, manual)
        assert rec["state"]["status"] == "running", f"manual scan after zooming in: {rec}"
    finally:
        stop_job(url, secret, manual)
        stop_scans(url, secret)


def scenario_scanner_policy_pins_source(page, url, secret):
    try:
        # Pinned to aprs (whose range is nowhere near the view): no scan, and auto's choice
        # (scanner) is not used instead.
        stop_scans(url, secret)
        show_tone_waterfall(page, url, secret)
        run_cmd(page, "view set scanner aprs")
        expect(view_line(page, "scanner = aprs")).to_be_visible()
        page.wait_for_function("() => window.zetaTest.wf().painted > 5")
        wheel_at_centre(page, 100)
        wait_ticks(page, "100.048", "99.952", "the view leaves the capture")
        expect(page.locator("#transcript .line", has_text="no free source can scan")).to_have_count(1)
        page.wait_for_timeout(700)
        assert running_scan_jobs(url, secret, "scanner") == [], "auto's scanner used under a pin"
        # Pinned to scanner: the view, still outside, is scanned there.
        run_cmd(page, "view set scanner scanner")
        scans = wait_until(lambda: running_scan_jobs(url, secret, "scanner"), 3.0,
                           "a scan on the pinned scanner")
        assert page.evaluate(AUTO_SCAN_JS) == scans[0]["id"]
        zoom_tone_in(page)
        wait_until(lambda: stopped(url, secret, scans[0]["id"]), 3.0, "the scan stopped")
        # zoom_out none: zooming out starts nothing.
        run_cmd(page, "view set zoom_out none")
        expect(view_line(page, "zoom_out = none")).to_be_visible()
        wheel_at_centre(page, 100)
        expect(page.locator("#transcript .line", has_text="out_of_range").first).to_be_visible()
        page.wait_for_timeout(1_000)
        assert running_scan_jobs(url, secret, "scanner") == [], "a scan under zoom_out none"
    finally:
        stop_scans(url, secret)


def scenario_own_scan_row_is_marked(page, url, secret):
    stop_scans(url, secret)
    manual = start_job(url, secret, "scan", "retune", 250_000_000, 96_000)
    try:
        zoom_tone_out(page, url, secret)
        own = wait_until(lambda: running_scan_jobs(url, secret, "scanner"), 3.0,
                         "an automatic scan on scanner")[0]["id"]
        expect(job_row(page, own).locator(".kind")).to_have_text("scan auto")
        manual_row = job_row(page, manual)
        expect(manual_row).to_have_attribute("data-state", "running")
        expect(manual_row.locator(".kind")).to_have_text("scan")
    finally:
        stop_job(url, secret, manual)
        stop_scans(url, secret)


def scenario_zoom_out_beyond_scanner_range_starts_nothing(page, url, secret):
    try:
        stop_scans(url, secret)
        show_tone_waterfall(page, url, secret)
        page.wait_for_function("() => window.zetaTest.wf().painted > 5")
        # 174-176 MHz: above scanner's 50-150 MHz, below retune's 200-300 MHz, far from tone.
        page.fill('#band input[name="center"]', "175")
        page.fill('#band input[name="width"]', "2000")
        page.click("#band button")
        wait_ticks(page, "176.000", "174.000", "the view far above the capture")
        line = page.locator("#transcript .line", has_text="no free source can scan")
        expect(line).to_have_count(1)
        expect(line).to_contain_text("174.000-176.000 MHz")
        page.wait_for_timeout(1_500)
        expect(line).to_have_count(1)
        jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
        scans = [j for j in jobs if j["kind"] == "scan" and j["state"]["status"] == "running"]
        assert scans == [], f"scans started: {scans}"
        assert page.evaluate(AUTO_SCAN_JS) is None
        assert ensure_lines(page) == 0, "a source_ensure was issued for the coarse view"
        # The coarse layer stays empty: nothing followed, no frame handed on.
        coarse = page.evaluate("window.zetaTest.coarse()")
        assert coarse["followed"] is None and coarse["rows"] == 0, f"coarse layer {coarse}"
    finally:
        stop_scans(url, secret)


# ---- the KiwiSDR's own waterfall (a source that sweeps for itself) -----------------------

# The fake Kiwi's carriers (ui.rs KIWI_CARRIERS), Hz: drawn where they sit in the view asked.
KIWI_CARRIERS = [int(x) for x in os.environ.get("ZETA_UI_KIWI_CARRIERS", "").split(",") if x]
# A frequency between the carriers, where the fake draws only its floor.
KIWI_QUIET_HZ = 8_000_000

# The brightest R+G+B of the newest column within 2 px of `hz`'s row (null before the band).
CARRIER_AT_JS = """(hz) => {
  const w = window.zetaTest.waterfall();
  const c = document.querySelector('#waterfall canvas.wf-canvas');
  const y = w && w.yForHz(hz);
  if (y === null || y === undefined || !c || c.width < 4) return null;
  const dpr = c.width / (c.clientWidth || 1);
  const py = Math.round(y * dpr);
  const d = c.getContext('2d').getImageData(c.width - 3, 0, 1, c.height).data;
  let best = 0;
  for (let k = py - 2; k <= py + 2; k++) {
    if (k < 0 || k >= c.height) continue;
    best = Math.max(best, d[4 * k] + d[4 * k + 1] + d[4 * k + 2]);
  }
  return best;
}"""
# The band the newest painted row covers, {lo, hi} Hz, or null.
NEWEST_ROW_JS = """() => {
  const w = window.zetaTest.waterfall();
  if (!w || !w.columns) return null;
  const r = w.rows[(w.columns - 1) % w.rows.length];
  return r && typeof r.lo === 'number' ? {lo: r.lo, hi: r.hi} : null;
}"""
# R+G+B at `hz`'s row of the newest column painted from a row under 3 MHz wide (null: none).
NARROW_COLUMN_AT_JS = """(hz) => {
  const w = window.zetaTest.waterfall();
  const c = document.querySelector('#waterfall canvas.wf-canvas');
  const dpr = c.width / (c.clientWidth || 1);
  const cw = Math.max(1, Math.min(w.column.width, c.width));
  const shown = Math.min(w.columns, w.rows.length, Math.floor(c.width / cw));
  for (let k = 0; k < shown; k++) {
    const r = w.rows[(w.columns - 1 - k) % w.rows.length];
    if (!r || typeof r.lo !== 'number' || r.hi - r.lo >= 3e6) continue;
    const x = c.width - (k + 1) * cw;
    const y = Math.round(w.yForHz(hz) * dpr);
    const d = c.getContext('2d').getImageData(x, y, 1, 1).data;
    return d[0] + d[1] + d[2];
  }
  return null;
}"""
BRIGHT = 500  # R+G+B of a carrier (the top of the ramp); the floor is well under it
DARK = 400


def shot(page, name):
    """A screenshot in ZETA_UI_SHOTS (when set) named `name`.png."""
    d = os.environ.get("ZETA_UI_SHOTS")
    if d:
        os.makedirs(d, exist_ok=True)
        page.screenshot(path=os.path.join(d, f"{name}.png"))


def stop_kiwi_jobs(url, secret):
    jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
    for j in jobs:
        if j["source"] == "kiwi" and j["state"]["status"] == "running":
            stop_job(url, secret, j["id"])


def scan_context(url, secret, job):
    r = http_json(url, secret, "/op", {"op": "job_context", "job": job})["value"]
    return (r or {}).get("scan") or {}


def show_kiwi(page, url, secret):
    """The kiwi tab shown and its own waterfall painting: the page's source scan's id."""
    select_source(page, url, secret, "kiwi")
    scans = wait_until(lambda: running_scan_jobs(url, secret, "kiwi"), 10.0, "a scan on kiwi")
    job = scans[0]["id"]
    page.wait_for_function(
        f"() => {{ const w = window.zetaTest.wf(); return !!w && w.jobId === {json.dumps(job)}"
        " && w.painted > 5; }", timeout=15_000)
    return job


def wait_view(page, lo, hi, what, tol=None):
    """Wait until the band shown is lo..hi Hz (within `tol`, default 0.5% of its width) and
    the capture (the scan's span) is the same band: the re-aim answered."""
    tol = tol if tol is not None else (hi - lo) * 0.005
    try:
        page.wait_for_function(
            """([lo, hi, tol]) => {
              const w = window.zetaTest.wf();
              const near = (b) => !!b && Math.abs(b.lo - lo) <= tol && Math.abs(b.hi - hi) <= tol;
              return near(w.view) && near(w.band);
            }""", arg=[lo, hi, tol], timeout=10_000)
    except Exception as e:
        raise AssertionError(f"{what}: view {page.evaluate(WF_STATE_JS)}, want {lo}..{hi}") from e


def wait_rows_of(page, what):
    """Wait until the newest painted row covers the band shown (to 0.2% of its width) and is
    no wider than twice it: a row of the view asked, not a stretched one of the view before.
    The band shown, {lo, hi}."""
    try:
        page.wait_for_function(
            f"""() => {{
              const v = window.zetaTest.wf().view;
              const r = ({NEWEST_ROW_JS})();
              const tol = (v.hi - v.lo) * 0.002;
              return !!r && r.lo <= v.lo + tol && r.hi >= v.hi - tol
                && r.hi - r.lo <= 2 * (v.hi - v.lo) + tol;
            }}""", timeout=10_000)
    except Exception as e:
        raise AssertionError(f"{what}: newest row {page.evaluate(NEWEST_ROW_JS)}, "
                             f"view {page.evaluate(WF_STATE_JS)['view']}") from e
    return page.evaluate(WF_STATE_JS)["view"]


def wait_carrier(page, hz, what):
    try:
        page.wait_for_function(f"(hz) => ({CARRIER_AT_JS})(hz) > {BRIGHT}", arg=hz, timeout=10_000)
    except Exception as e:
        raise AssertionError(f"{what}: {hz} Hz reads {page.evaluate(CARRIER_AT_JS, hz)}") from e


class OpLog:
    """Records the bodies of the page's POST /op (installed with `page.route`)."""

    def __init__(self):
        self.ops = []

    def route(self, r):
        body = r.request.post_data or ""
        try:
            self.ops.append(json.loads(body))
        except ValueError:
            pass
        r.continue_()

    def named(self, name):
        return [o for o in self.ops if o.get("op") == name]

    def scan_starts(self):
        return [o for o in self.named("job_start") if o.get("kind") == "scan"]


def wheel_at_hz(page, hz, delta_y):
    """One wheel event over the canvas at `hz`'s row; the pointer's CSS y in the canvas."""
    box = page.locator("#waterfall canvas.wf-canvas").bounding_box()
    y = page.evaluate("(hz) => window.zetaTest.waterfall().yForHz(hz)", hz)
    page.mouse.move(box["x"] + box["width"] / 2, box["y"] + y)
    page.mouse.wheel(0, delta_y)
    return y


def drag_axis(page, dy):
    """Drag the frequency axis by `dy` CSS px from its middle (down shows higher)."""
    axis = page.locator("#waterfall .wf-axis").bounding_box()
    x, y = axis["x"] + axis["width"] / 2, axis["y"] + axis["height"] / 2
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x, y + dy, steps=6)
    page.mouse.up()


def apply_band(page, centre_mhz, width_khz):
    page.fill('#band input[name="center"]', str(centre_mhz))
    page.fill('#band input[name="width"]', str(width_khz))
    page.click("#band button")


def canvas_height(page):
    return page.evaluate("() => document.querySelector('#waterfall canvas.wf-canvas').clientHeight")


def scenario_kiwi_tab_shows_the_kiwis_own_waterfall(page, url, secret):
    # The Kiwi sweeps 0-30 MHz for itself: its tab is fed by one scan the page starts with
    # method source over the whole range, one view streaming at the Kiwi's frame rate; no
    # 12 kHz spectrum job on its IQ channel.
    assert KIWI_CARRIERS, "ui.rs passes ZETA_UI_KIWI_CARRIERS"
    stop_kiwi_jobs(url, secret)
    try:
        job = show_kiwi(page, url, secret)
        scans = running_scan_jobs(url, secret, "kiwi")
        assert [j["id"] for j in scans] == [job], f"scans on kiwi: {scans}"
        t = scans[0]["tuning"]
        assert (t["center_hz"], t["bandwidth_hz"]) == (15_000_000, 30_000_000), t
        ctx = scan_context(url, secret, job)
        assert ctx.get("method") == "source", ctx
        assert ctx.get("steps") == 1, ctx
        assert ctx.get("alternate") is None, ctx
        assert running_spectrum_jobs(url, secret, "kiwi") == [], "a spectrum job on kiwi"
        assert page.evaluate("window.zetaTest.waterfallMode") == "sweep"
        wait_ticks(page, "30.000", "0.000", "the whole 0-30 MHz")
        # Rows stream: well over 5 a second (about 23 on the Kiwi).
        p0 = page.evaluate(WF_STATE_JS)["painted"]
        page.wait_for_timeout(3_000)
        p1 = page.evaluate(WF_STATE_JS)["painted"]
        assert (p1 - p0) / 3.0 > 10, f"{(p1 - p0) / 3.0:.1f} rows a second"
        for hz in KIWI_CARRIERS:
            wait_carrier(page, hz, "a carrier at its frequency")
        quiet = page.evaluate(CARRIER_AT_JS, KIWI_QUIET_HZ)
        assert quiet < DARK, f"between the carriers: {quiet}"
        shot(page, "kiwi_tab_shows_the_kiwis_own_waterfall-1-whole-band")
        # The jobs list shows the scan as the source's own sweep.
        tag = job_row(page, job).locator(".kind .tag.method")
        expect(tag).to_have_text("source")
        # Still one scan, no spectrum job, after the polls went round.
        page.wait_for_timeout(2_500)
        assert [j["id"] for j in running_scan_jobs(url, secret, "kiwi")] == [job]
        assert running_spectrum_jobs(url, secret, "kiwi") == []
    finally:
        stop_kiwi_jobs(url, secret)


def scenario_kiwi_zoom_drag_and_centre_reaim_the_scan(page, url, secret):
    # A wheel zoom, an axis drag and the #band form re-aim the page's scan (job_retune on the
    # same job id), and the shown span follows; the carrier under the pointer stays under it.
    stop_kiwi_jobs(url, secret)
    log = OpLog()
    try:
        job = show_kiwi(page, url, secret)
        wait_ticks(page, "30.000", "0.000", "the whole 0-30 MHz")
        wait_carrier(page, KIWI_CARRIERS[1], "the carrier before the zoom")
        page.wait_for_timeout(3_000)  # some history to stretch (and for the pictures)
        page.route("**/op", log.route)
        f = KIWI_CARRIERS[1]
        y0 = wheel_at_hz(page, f, -100)
        page.wait_for_timeout(60)
        wheel_at_hz(page, f, -100)
        # Two notches in about f: a quarter of the span, f where it was.
        lo, hi = f - f / 4, f + (30_000_000 - f) / 4
        wait_view(page, lo, hi, "after the zoom")
        v = wait_rows_of(page, "rows of the zoomed view")
        y1 = page.evaluate("(hz) => window.zetaTest.waterfall().yForHz(hz)", f)
        # (The pointer sits on a whole CSS pixel: half a pixel of the whole band, x4.)
        assert abs(y1 - y0) < 3, f"the carrier moved from y {y0} to {y1}"
        wait_carrier(page, f, "the carrier under the pointer after the zoom")
        page.wait_for_timeout(1_500)
        shot(page, "kiwi_zoom_drag_and_centre_reaim_the_scan-1-zoomed-in")
        retunes = log.named("job_retune")
        assert retunes and all(r["job"] == job for r in retunes), retunes
        last = retunes[-1]
        assert abs(last["center_hz"] - (v["lo"] + v["hi"]) / 2) < 2, (last, v)
        assert abs(last["bandwidth_hz"] - (v["hi"] - v["lo"])) < 4, (last, v)
        assert last["bin_hz"] and last["bin_hz"] * 1024 >= last["bandwidth_hz"], last
        ctx = scan_context(url, secret, job)
        assert ctx.get("steps") == 1, f"one view after the zoom: {ctx}"
        # A drag down the axis by a quarter of its height shows a quarter of a view higher.
        n = len(log.named("job_retune"))
        drag_axis(page, canvas_height(page) / 4)
        span = v["hi"] - v["lo"]
        lo, hi = v["lo"] + span / 4, v["hi"] + span / 4
        wait_view(page, lo, hi, "after the drag")
        wait_rows_of(page, "rows of the dragged view")
        assert len(log.named("job_retune")) > n, "the drag sent no job_retune"
        page.wait_for_timeout(1_500)
        shot(page, "kiwi_zoom_drag_and_centre_reaim_the_scan-2-dragged")
        # The #band form: centre and width typed in, Apply.
        n = len(log.named("job_retune"))
        apply_band(page, KIWI_CARRIERS[2] / 1e6, 1000)
        lo, hi = KIWI_CARRIERS[2] - 500_000, KIWI_CARRIERS[2] + 500_000
        wait_view(page, lo, hi, "after Apply")
        wait_rows_of(page, "rows of the applied view")
        wait_carrier(page, KIWI_CARRIERS[2], "the carrier at the applied centre")
        assert len(log.named("job_retune")) > n, "Apply sent no job_retune"
        page.wait_for_timeout(1_500)
        shot(page, "kiwi_zoom_drag_and_centre_reaim_the_scan-3-applied")
        # Back out to the whole range: a column of the 1 MHz view shows its own band only, so
        # the first carrier, far below it, is background there (not the column before it
        # repeated: a real Kiwi's history showed such streaks across the whole range).
        apply_band(page, 15, 30_000)
        wait_view(page, 0, 30_000_000, "back out to the whole range")
        page.wait_for_timeout(500)
        far = page.evaluate(NARROW_COLUMN_AT_JS, KIWI_CARRIERS[0])
        assert far is not None, "no column of the 1 MHz view on screen"
        assert far < 100, f"{KIWI_CARRIERS[0]} Hz in a column of the 1 MHz view reads {far}"
        shot(page, "kiwi_zoom_drag_and_centre_reaim_the_scan-4-zoomed-out")
        assert all(r["job"] == job for r in log.named("job_retune")), log.named("job_retune")
        assert log.scan_starts() == [], f"scans started: {log.scan_starts()}"
        assert [j["id"] for j in running_scan_jobs(url, secret, "kiwi")] == [job]
        # The page's re-aims are quiet: no job_retune line floods the transcript.
        assert page.locator("#transcript .line", has_text="job_retune").count() == 0
    finally:
        page.unroute("**/op", log.route)
        stop_kiwi_jobs(url, secret)


def scenario_kiwi_view_moves_with_a_demodulator_running(page, url, secret):
    # A rigid am_demod holds the Kiwi's IQ channel: the waterfall is the Kiwi's own sweep, which
    # takes no lease, so every gesture still moves the view and the demodulator runs on.
    stop_kiwi_jobs(url, secret)
    demod = start_job(url, secret, "am_demod", "kiwi", KIWI_CARRIERS[0], 6_000)
    log = OpLog()
    try:
        job = show_kiwi(page, url, secret)
        assert job != demod
        page.route("**/op", log.route)
        f = KIWI_CARRIERS[0]
        wheel_at_hz(page, f, -100)
        lo, hi = f / 2, f + (30_000_000 - f) / 2
        wait_view(page, lo, hi, "after the zoom beside the demodulator")
        drag_axis(page, -canvas_height(page) / 8)
        span = hi - lo
        lo, hi = max(0, lo - span / 8), max(0, lo - span / 8) + span
        wait_view(page, lo, hi, "after the drag beside the demodulator")
        apply_band(page, KIWI_CARRIERS[3] / 1e6, 2000)
        lo, hi = KIWI_CARRIERS[3] - 1_000_000, KIWI_CARRIERS[3] + 1_000_000
        wait_view(page, lo, hi, "after Apply beside the demodulator")
        wait_carrier(page, KIWI_CARRIERS[3], "the carrier at the applied centre")
        assert len(log.named("job_retune")) >= 3, log.named("job_retune")
        assert all(r["job"] == job for r in log.named("job_retune"))
        assert job_record(url, secret, demod)["state"]["status"] == "running"
        assert [j["id"] for j in running_scan_jobs(url, secret, "kiwi")] == [job]
        assert page.locator("#transcript .line", has_text="conflict: source kiwi").count() == 0
    finally:
        page.unroute("**/op", log.route)
        stop_job(url, secret, demod)
        stop_kiwi_jobs(url, secret)


def scenario_kiwi_view_stops_at_the_band_edge(page, url, secret):
    # A drag or a centre past 0 Hz or 30 MHz stops the view at the edge of the Kiwi's range,
    # and the re-aim asks only for what the Kiwi sweeps.
    stop_kiwi_jobs(url, secret)
    log = OpLog()
    try:
        job = show_kiwi(page, url, secret)
        page.route("**/op", log.route)
        apply_band(page, 1, 1000)
        wait_view(page, 500_000, 1_500_000, "a 1 MHz view at 1 MHz")
        # Up the axis by half its height: 1 MHz lower, past 0 Hz: stopped at 0.
        drag_axis(page, -canvas_height(page) / 2)
        wait_view(page, 0, 1_000_000, "dragged past 0 Hz")
        wait_ticks(page, "1.000", "0.000", "the view stops at 0 Hz")
        # A centre above 30 MHz: the view sits at the top edge.
        apply_band(page, 29.9, 1000)
        wait_view(page, 29_000_000, 30_000_000, "a centre past 30 MHz")
        drag_axis(page, canvas_height(page) / 2)
        page.wait_for_timeout(800)
        wait_view(page, 29_000_000, 30_000_000, "dragged past 30 MHz")
        wait_ticks(page, "30.000", "29.000", "the view stops at 30 MHz")
        # Wider than the whole range: the whole range.
        apply_band(page, 15, 90_000)
        wait_view(page, 0, 30_000_000, "wider than the range")
        for r in log.named("job_retune"):
            assert r["job"] == job, r
            assert r["center_hz"] - r["bandwidth_hz"] / 2 >= 0, r
            assert r["center_hz"] + r["bandwidth_hz"] / 2 <= 30_000_000, r
        assert page.locator("#transcript .line.error", has_text="job_retune").count() == 0
        assert [j["id"] for j in running_scan_jobs(url, secret, "kiwi")] == [job]
    finally:
        page.unroute("**/op", log.route)
        stop_kiwi_jobs(url, secret)


def start_scan_job(url, secret, source, center_hz, bandwidth_hz, method=None, bin_hz=None):
    """A `scan` started through the API with `method` and `bin_hz`; its id."""
    return http_json(url, secret, "/op", {
        "op": "job_start", "kind": "scan", "source": source, "center_hz": center_hz,
        "bandwidth_hz": bandwidth_hz, "deviation_hz": None, "sideband": None, "dwell_ms": None,
        "average": None, "bits": None, "method": method, "bin_hz": bin_hz, "elastic": False,
        "replace": []})["value"]


def source_scans(url, secret, source):
    """The ids of the running `method: source` scans on `source`."""
    return [j["id"] for j in running_scan_jobs(url, secret, source)
            if scan_context(url, secret, j["id"]).get("method") == "source"]


def show_kiwi_sweep(page, url, secret, not_job=None):
    """The kiwi tab shown in sweep mode, painting from a source scan (not `not_job`): its id."""
    select_source(page, url, secret, "kiwi")
    job = wait_until(lambda: next((j for j in source_scans(url, secret, "kiwi") if j != not_job),
                                  None), 10.0, "a source scan on kiwi")
    page.wait_for_function(
        """(job) => { const w = window.zetaTest.wf();
          return !!w && w.jobId === job && window.zetaTest.waterfallMode === "sweep"
            && w.painted > 5; }""",
        arg=job, timeout=15_000)
    return job


def scenario_kiwi_tab_keeps_its_sweep_beside_a_waiting_stepped_scan(page, url, secret):
    # A demodulator holds the Kiwi's IQ channel, so a stepped scan started there waits for it.
    # The tab neither follows that scan nor stops its own sweep for it: one page scan, the same
    # one, in sweep mode, painting, across several job polls.
    stop_kiwi_jobs(url, secret)
    demod = start_job(url, secret, "am_demod", "kiwi", KIWI_CARRIERS[0], 6_000)
    stepped = None
    log = OpLog()
    try:
        stepped = start_scan_job(url, secret, "kiwi", 7_000_000, 2_000_000, method="stepped")
        wait_until(lambda: scan_context(url, secret, stepped).get("waiting"), 10.0,
                   "the stepped scan waiting for the demodulator")
        job = show_kiwi_sweep(page, url, secret, not_job=stepped)
        page.route("**/op", log.route)
        painted = page.evaluate(WF_STATE_JS)["painted"]
        for _ in range(12):  # 6 s: several job polls
            page.wait_for_timeout(500)
            st = page.evaluate("""() => { const w = window.zetaTest.wf();
              return {job: w.jobId, mode: window.zetaTest.waterfallMode}; }""")
            assert st == {"job": job, "mode": "sweep"}, f"the tab moved: {st}"
        assert page.evaluate(WF_STATE_JS)["painted"] > painted + 20, "the sweep stopped painting"
        assert source_scans(url, secret, "kiwi") == [job]
        assert scan_context(url, secret, stepped).get("waiting"), "the stepped scan still waits"
        assert log.scan_starts() == [], f"scans started: {log.scan_starts()}"
        assert log.named("job_stop") == [], f"jobs stopped: {log.named('job_stop')}"
    finally:
        page.unroute("**/op", log.route)
        if stepped:
            stop_job(url, secret, stepped)
        stop_job(url, secret, demod)
        stop_kiwi_jobs(url, secret)


def scenario_kiwi_scan_this_span_re_aims_the_tabs_scan(page, url, secret):
    # The menu's "Scan this span" on the Kiwi's tab re-aims the tab's own scan to the boxed
    # span (job_retune): the Kiwi has one sweep, which that scan holds, so no second scan.
    stop_kiwi_jobs(url, secret)
    log = OpLog()
    try:
        job = show_kiwi(page, url, secret)
        wait_ticks(page, "30.000", "0.000", "the whole 0-30 MHz")
        page.wait_for_timeout(3_000)  # drag_menu asks for a span of at least 1 s
        page.route("**/op", log.route)
        menu = drag_menu(page, 0.40, 0.60)
        menu_click(page, "scan")
        expect(menu).to_be_hidden()
        # The route handler runs while Playwright waits (not in a time.sleep).
        for _ in range(25):
            if log.named("job_retune"):
                break
            page.wait_for_timeout(200)
        assert log.named("job_retune"), f"no job_retune from the menu: {log.ops}"
        r = log.named("job_retune")[-1]
        assert r["job"] == job, r
        # The middle fifth of 0-30 MHz: about 12-18 MHz.
        assert abs(r["center_hz"] - 15_000_000) < 300_000, r
        assert abs(r["bandwidth_hz"] - 6_000_000) < 600_000, r
        lo, hi = r["center_hz"] - r["bandwidth_hz"] / 2, r["center_hz"] + r["bandwidth_hz"] / 2
        wait_view(page, lo, hi, "the boxed span")
        wait_rows_of(page, "rows of the boxed span")
        assert log.scan_starts() == [], f"scans started: {log.scan_starts()}"
        assert [j["id"] for j in running_scan_jobs(url, secret, "kiwi")] == [job]
        assert page.evaluate("window.zetaTest.waterfallMode") == "sweep"
    finally:
        page.unroute("**/op", log.route)
        stop_kiwi_jobs(url, secret)


def scenario_kiwi_tab_adopts_a_source_scan_started_before_it(page, url, secret):
    # A source scan already running on the Kiwi (an API start here; a lost pagehide's leftover
    # on a live node) is adopted as the tab's scan: the gestures re-aim it, no second scan is
    # started, and leaving the tab leaves it running (the page did not start it).
    stop_kiwi_jobs(url, secret)
    log = OpLog()
    pre = None
    try:
        pre = start_scan_job(url, secret, "kiwi", 15_000_000, 30_000_000, method="source",
                             bin_hz=29_297)
        wait_until(lambda: pre in source_scans(url, secret, "kiwi"), 10.0, "the API's scan")
        page.route("**/op", log.route)
        job = show_kiwi_sweep(page, url, secret)
        assert job == pre, f"the tab follows {job}, not the scan already running {pre}"
        f = KIWI_CARRIERS[1]
        wheel_at_hz(page, f, -100)
        lo, hi = f / 2, f + (30_000_000 - f) / 2
        wait_view(page, lo, hi, "after the zoom on the adopted scan")
        wait_rows_of(page, "rows of the zoomed view")
        retunes = log.named("job_retune")
        assert retunes and all(r["job"] == pre for r in retunes), retunes
        assert log.scan_starts() == [], f"scans started: {log.scan_starts()}"
        assert source_scans(url, secret, "kiwi") == [pre]
        # Leaving the tab leaves the adopted scan running.
        page.click('.src-tab[data-id="tone"]')
        expect(page.locator('.src-tab[data-id="tone"]')).to_have_attribute("aria-selected", "true")
        page.wait_for_timeout(2_000)
        stops = [o for o in log.named("job_stop") if o.get("job") == pre]
        assert stops == [], stops
        assert job_record(url, secret, pre)["state"]["status"] == "running"
    finally:
        page.unroute("**/op", log.route)
        if pre:
            stop_job(url, secret, pre)
        stop_kiwi_jobs(url, secret)


# How many times the transcript said `t`: its lines, each with its ×N fold.
SAID_JS = """(t) => [...document.querySelectorAll('#transcript .line')]
  .filter((l) => l.textContent.includes(t))
  .reduce((n, l) => n + Number((l.textContent.match(/×(\\d+)\\s*$/) || [0, 1])[1]), 0)"""


def scenario_held_radio_says_who_holds_it(page, url, secret):
    # A plain radio held by a rigid job, with no scanner able to show the wider view: each zoom
    # out and each #band Apply past the capture says who holds it, at the gesture, and the
    # view eases back to the capture.
    stop_scans(url, secret)
    fresh_spectrum_jobs(url, secret)
    job = start_job(url, secret, "measure", "tone", 100_000_000, 10_000)
    try:
        show_tone_waterfall(page, url, secret)
        page.wait_for_function("() => window.zetaTest.wf().painted > 5")
        # No scanner can help: the one named tunes 200-300 MHz.
        run_cmd(page, "view set scanner retune")
        expect(view_line(page, "scanner = retune")).to_be_visible()
        wait_ticks(page, "100.024", "99.976", "the capture")
        text = f"conflict: source tone held by measure {job}; the view stays at its capture"
        wheel_at_centre(page, 100)
        page.wait_for_function(f"(t) => ({SAID_JS})(t) >= 1", arg=text, timeout=10_000)
        wait_ticks(page, "100.024", "99.976", "the view eased back to the capture")
        assert page.evaluate(SAID_JS, text) == 1, page.evaluate(SAID_JS, text)
        apply_band(page, 100.5, 2000)
        page.wait_for_function(f"(t) => ({SAID_JS})(t) >= 2", arg=text, timeout=10_000)
        wait_ticks(page, "100.024", "99.976", "Apply eased back to the capture")
        page.wait_for_function("() => !window.zetaTest.wf().easing", timeout=5_000)
        assert running_scan_jobs(url, secret, "scanner") == [], "a scan on scanner"
        assert running_scan_jobs(url, secret, "tone") == [], "a scan on tone"
        assert ensure_lines(page) == 0, "a source_ensure on a held source"
        assert job_record(url, secret, job)["state"]["status"] == "running"
    finally:
        run_cmd(page, "view set scanner auto")
        stop_job(url, secret, job)
        stop_scans(url, secret)

def scenario_held_radio_offers_to_move_its_capture(page, url, secret):
    # A tunable radio held by a rigid job: a view partly past its capture carries one button
    # on the conflict line; it moves the capture (`source_ensure` with `widen`), the job
    # restarting on it under its id, and the view asked for is then shown.
    stop_scans(url, secret)
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    cur = current_capture(url, secret, "retune")
    centre = cur["center_hz"]
    job = start_job(url, secret, "measure", "retune", centre, 10_000)
    try:
        run_cmd(page, "view set zoom_out none")
        expect(view_line(page, "zoom_out = none")).to_be_visible()
        # 40 kHz about a point 15 kHz up: 9 kHz of it lies past the 48 kHz capture.
        apply_band(page, (centre + 15_000) / 1e6, 40)
        line = page.locator("#transcript .line", has_text="conflict: source retune held by")
        expect(line.first).to_contain_text(job, timeout=10_000)
        button = line.first.locator("button.action")
        expect(button).to_have_count(1)
        expect(button).to_have_text(
            f"move capture to {(centre + 15_000) / 1e6:.3f} MHz (1 job restarts)")
        assert current_capture(url, secret, "retune") == cur, "nothing moved before the click"
        button.click()
        moved = {"center_hz": centre + 15_000, "bandwidth_hz": cur["bandwidth_hz"]}
        wait_until(lambda: source_info(url, secret, "retune")["current"] == moved, 10.0,
                   "the capture moved")
        wait_until(lambda: job_record(url, secret, job)["state"]["status"] == "running", 10.0,
                   "the holder runs on the new capture")
        assert source_info(url, secret, "retune")["holders"] == [job]
        top = f"{(centre + 15_000 + 20_000) / 1e6:.3f}"
        bottom = f"{(centre + 15_000 - 20_000) / 1e6:.3f}"
        wait_ticks(page, top, bottom, "the view asked for, on the moved capture")
        assert page.locator("#transcript .line", has_text="widen refused").count() == 0
    finally:
        run_cmd(page, "view set zoom_out scan")
        stop_job(url, secret, job)
        stop_scans(url, secret)


def scenario_failed_auto_scan_stop_is_retried(page, url, secret):
    # A job_stop of the page's own scan that fails keeps the scan the page's own: the id stays
    # in zeta.autoScan and the stop is retried until it lands.
    stop_scans(url, secret)
    failing = {"on": True, "seen": 0}

    def route(r):
        body = r.request.post_data or ""
        if failing["on"] and '"job_stop"' in body:
            failing["seen"] += 1
            r.abort()
        else:
            r.continue_()
    try:
        zoom_tone_out(page, url, secret)
        own = wait_until(lambda: running_scan_jobs(url, secret, "scanner"), 3.0,
                         "an automatic scan on scanner")[0]["id"]
        page.route("**/op", route)
        zoom_tone_in(page)
        # Waited on through the page: the sync API runs route handlers only inside its calls.
        for _ in range(30):
            if failing["seen"]:
                break
            page.wait_for_timeout(100)
        assert failing["seen"], "the page did not try to stop its scan within 3 s"
        page.wait_for_timeout(500)
        assert job_record(url, secret, own)["state"]["status"] == "running"
        assert page.evaluate(AUTO_SCAN_JS) == own, "the own scan's id was dropped on a failed stop"
        assert page.evaluate("window.zetaTest.coarse().scanJobId") == own
        tries = failing["seen"]
        failing["on"] = False
        page.wait_for_function("() => sessionStorage.getItem('zeta.autoScan') === null",
                               timeout=5_000)
        assert stopped(url, secret, own), f"own scan after the retried stop: {job_record(url, secret, own)}"
        assert tries >= 1, tries
        assert running_scan_jobs(url, secret, "scanner") == [], "a scan still runs on scanner"
    finally:
        failing["on"] = False
        stop_scans(url, secret)


def scenario_auto_scan_is_followed_after_failed_stream_lookups(page, url, secret):
    # While GET /streams fails the coarse layer cannot find its scan's stream: once its lookups
    # give up it follows nothing, and a later decision follows the scan when /streams answers.
    stop_scans(url, secret)
    try:
        show_tone_waterfall(page, url, secret)
        run_cmd(page, "view set scanner scanner")
        expect(view_line(page, "scanner = scanner")).to_be_visible()
        page.wait_for_function("() => window.zetaTest.wf().painted > 5")
        page.route("**/streams", lambda r: r.abort())
        wheel_at_centre(page, 100)
        own = wait_until(lambda: running_scan_jobs(url, secret, "scanner"), 3.0,
                         "an automatic scan on scanner")[0]["id"]
        page.wait_for_function(
            f"() => window.zetaTest.coarse().scanJobId === {json.dumps(own)}"
            " && window.zetaTest.coarse().followed === null", timeout=10_000)
        page.unroute("**/streams")
        page.wait_for_function(
            f"() => window.zetaTest.coarse().followed === {json.dumps(own)}"
            " && window.zetaTest.coarse().rows > 0", timeout=10_000)
    finally:
        page.unroute("**/streams")
        stop_scans(url, secret)


def scenario_capturable_view_on_unheld_source_retunes_under_zoom_out_scan(page, url, secret):
    # Ruling R6: under the default zoom_out scan, a view past the capture that the unheld shown
    # source can capture (no wider than max_bandwidth_hz, inside its tune range) retunes it
    # with source_ensure; the coarse layer starts nothing.
    stop_scans(url, secret)
    try:
        select_source(page, url, secret, "retune")
        page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
        cur = current_capture(url, secret, "retune")["center_hz"]
        want = cur + 100_000 if cur + 100_000 < 299_000_000 else cur - 100_000
        page.fill('#band input[name="center"]', f"{want / 1e6:.6f}")
        page.fill('#band input[name="width"]', "24")
        page.click("#band button")
        expect(page.locator("#transcript .line", has_text="source_ensure").first).to_be_visible()
        wait_until(lambda: source_info(url, secret, "retune")["current"]["center_hz"] == want,
                   5.0, f"retune's capture moved to {want}")
        mid = f"{want / 1e6:.3f}"
        page.wait_for_function(f"() => ({TICKS_JS})()[2] === {json.dumps(mid)}", timeout=10_000)
        page.wait_for_timeout(1_000)
        jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
        scans = [j for j in jobs if j["kind"] == "scan" and j["state"]["status"] == "running"]
        assert scans == [], f"scans started: {scans}"
        assert page.evaluate("window.zetaTest.coarse().scanJobId") is None
        assert page.evaluate(AUTO_SCAN_JS) is None
    finally:
        stop_scans(url, secret)


def set_band(page, center_hz, width_hz):
    page.fill('#band input[name="center"]', f"{center_hz / 1e6:.6f}")
    page.fill('#band input[name="width"]', f"{width_hz / 1e3:.3f}")
    page.click("#band button")


def scenario_zoom_in_stops_the_shown_source_scan(page, url, secret):
    # Ruling R23: `retune` is the only source whose range holds its view, so a view wider than
    # its 48 kHz max bandwidth is scanned on retune itself (the shown-source fallback). Zoomed
    # back in to a band it can capture, that scan stops and the page's elastic job returns.
    stop_scans(url, secret)
    try:
        select_source(page, url, secret, "retune")
        page.wait_for_function("() => window.zetaTest.wf().painted > 5", timeout=10_000)
        cur = current_capture(url, secret, "retune")["center_hz"]
        set_band(page, cur, 96_000)
        own = wait_until(lambda: running_scan_jobs(url, secret, "retune"), 3.0,
                         "the page's scan on retune")[0]["id"]
        assert page.evaluate(AUTO_SCAN_JS) == own, page.evaluate(AUTO_SCAN_JS)
        page.wait_for_function(
            f"() => window.zetaTest.waterfallMode === 'scan'"
            f" && window.zetaTest.wf().jobId === {json.dumps(own)}", timeout=5_000)
        set_band(page, cur, 40_000)
        wait_until(lambda: stopped(url, secret, own), 3.0, "the shown-source scan stopped")
        jobs = wait_until(lambda: [j for j in running_spectrum_jobs(url, secret, "retune")
                                   if j["elastic"]], 5.0, "an elastic spectrum job on retune")
        page.wait_for_function(
            f"() => window.zetaTest.waterfallMode === 'spectrum'"
            f" && window.zetaTest.wf().jobId === {json.dumps(jobs[0]['id'])}", timeout=5_000)
        w = page.evaluate("window.zetaTest.wf()")
        assert w["band"]["lo"] <= w["view"]["lo"] and w["view"]["hi"] <= w["band"]["hi"], w
        assert abs((w["view"]["lo"] + w["view"]["hi"]) / 2 - cur) <= 1_000, (w, cur)
        assert abs(w["view"]["hi"] - w["view"]["lo"] - 40_000) <= 1_000, w
        assert page.evaluate(AUTO_SCAN_JS) is None
    finally:
        stop_scans(url, secret)


# ---- a wide view on a free radio ----------------------------------------------------------
# `retune` (48 kHz captures over 200-300 MHz, nothing holding it) zoomed out past its widest
# capture: the view still moves with every gesture, clamped only to the tune range; what feeds
# it follows (a retune when the view fits one capture, the page's own scan otherwise).

# What the operator sees and what feeds it: the mode, the band shown, the axis, the coarse
# layer.
WV_STATE_JS = """() => {
  const t = window.zetaTest;
  const w = t.wf();
  const wf = t.waterfall();
  return {mode: t.waterfallMode, view: w && w.view, band: w && w.band, jobId: w && w.jobId,
    painted: w && w.painted, coarsePainted: w && w.coarsePainted, coarse: t.coarse(),
    outside: !!wf && wf.isOutside(), retuning: !!wf && wf.retuning,
    ticks: [...document.querySelectorAll('#waterfall .wf-axis .tick:not(.ch)')]
      .map((e) => e.textContent)};
}"""


class WideView:
    """Steps of a wide-view scenario: each `step` records what the page shows (axis, view,
    mode), the ops it sent, the jobs running and the new transcript lines, prints them, and
    with ZETA_UI_WV_SHOTS=<dir> saves a screenshot `<ZETA_UI_WV_TAG or after>-<name>.png`."""

    def __init__(self, page, url, secret, prefix):
        self.page, self.url, self.secret, self.prefix = page, url, secret, prefix
        # A request listener, not a route: a route holds the page's ops while the scenario
        # polls the node over HTTP without calling Playwright.
        self.ops = []
        self.seen_ops = 0
        self.seen_lines = 0
        page.on("request", self.on_request)

    def on_request(self, req):
        if req.method == "POST" and req.url.endswith("/op"):
            try:
                self.ops.append(json.loads(req.post_data or ""))
            except ValueError:
                pass

    def close(self):
        self.page.remove_listener("request", self.on_request)

    def state(self):
        return self.page.evaluate(WV_STATE_JS)

    def jobs(self):
        jobs = http_json(self.url, self.secret, "/op", {"op": "job_list"})["value"]
        out = []
        for j in jobs:
            if j["state"]["status"] != "running":
                continue
            scan = (j.get("context") or {}).get("scan") or {}
            out.append({"id": j["id"], "kind": j["kind"], "source": j["source"],
                        "tuning": j.get("tuning"), "elastic": j.get("elastic"),
                        "waiting": scan.get("waiting")})
        return out

    def step(self, name):
        st = self.state()
        ops = [o for o in self.ops[self.seen_ops:]
               if o.get("op") not in ("job_list", "source_list", "stream_list")]
        self.seen_ops = len(self.ops)
        lines = self.page.locator("#transcript .line").all_text_contents()
        new = lines[self.seen_lines:]
        self.seen_lines = len(lines)
        print(f"  [{self.prefix}:{name}] ticks {st['ticks']} mode {st['mode']} "
              f"view {st['view']} band {st['band']} outside {st['outside']} "
              f"coarse {st['coarse']} painted {st['painted']}/{st['coarsePainted']}")
        print(f"  [{self.prefix}:{name}] ops {ops}")
        print(f"  [{self.prefix}:{name}] jobs {self.jobs()}")
        print(f"  [{self.prefix}:{name}] lines {new}")
        shots = os.environ.get("ZETA_UI_WV_SHOTS")
        if shots:
            tag = os.environ.get("ZETA_UI_WV_TAG", "after")
            self.page.screenshot(path=os.path.join(shots, f"{tag}-{self.prefix}-{name}.png"))
        return st


def wait_shown(page, lo, hi, what, tol=None, timeout=5_000):
    """Wait until the band shown (wf().view) is lo..hi, to `tol` Hz (default 1% of its width)."""
    tol = tol if tol is not None else (hi - lo) * 0.01
    try:
        page.wait_for_function(
            """([lo, hi, tol]) => {
              const v = window.zetaTest.wf().view;
              return !!v && Math.abs(v.lo - lo) <= tol && Math.abs(v.hi - hi) <= tol;
            }""", arg=[lo, hi, tol], timeout=timeout)
    except Exception as e:
        raise AssertionError(f"{what}: shown {page.evaluate(WV_STATE_JS)}, want {lo}..{hi}") \
            from e
    return page.evaluate(WF_STATE_JS)["view"]


def wait_own_scan_over(page, url, secret, lo, hi, what, within_s=10.0, followed=True):
    """Wait until the page's own scan (sessionStorage) is the only scan running on `retune`,
    stepping (not waiting) over lo..hi (to 2% of its width), and, unless `followed` is False,
    the waterfall follows it; its job record."""
    tol = (hi - lo) * 0.02

    def ok():
        own = page.evaluate(AUTO_SCAN_JS)
        scans = running_scan_jobs(url, secret, "retune")
        if len(scans) != 1 or scans[0]["id"] != own:
            return None
        if ((scans[0].get("context") or {}).get("scan") or {}).get("waiting"):
            return None
        t = scans[0]["tuning"]
        a, z = t["center_hz"] - t["bandwidth_hz"] / 2, t["center_hz"] + t["bandwidth_hz"] / 2
        if abs(a - lo) > tol or abs(z - hi) > tol:
            return None
        if not followed:
            return scans[0]
        w = page.evaluate(WV_STATE_JS)
        return scans[0] if w["mode"] == "scan" and w["jobId"] == own else None

    try:
        return wait_until(ok, within_s, what)
    except AssertionError as e:
        raise AssertionError(f"{e}: scans {running_scan_jobs(url, secret, 'retune')}, own "
                             f"{page.evaluate(AUTO_SCAN_JS)}, page {page.evaluate(WV_STATE_JS)}"
                             ) from None


def wait_rows_in(page, lo, hi, what):
    """Wait for a column painted after now from a row inside lo..hi (a scan step may reach a
    step past the span's ends)."""
    p0 = page.evaluate(WF_STATE_JS)["painted"]
    try:
        page.wait_for_function(
            f"""([lo, hi, p0]) => {{
              const r = ({NEWEST_ROW_JS})();
              const w = window.zetaTest.wf();
              return w.painted > p0 + 2 && !!r && r.lo >= lo - (r.hi - r.lo)
                && r.hi <= hi + (r.hi - r.lo);
            }}""", arg=[lo, hi, p0], timeout=10_000)
    except Exception as e:
        raise AssertionError(f"{what}: newest row {page.evaluate(NEWEST_ROW_JS)}, want inside "
                             f"{lo}..{hi}") from e


def no_refusals(page, what):
    """Neither a conflict nor a refused-view line in the transcript."""
    for text in ("conflict:", "view reverted", "view: the waterfall follows"):
        lines = page.locator("#transcript .line", has_text=text).all_text_contents()
        assert not lines, f"{what}: {lines}"


def show_retune_zoomed_out(page, url, secret, centre_hz, width_hz):
    """Show `retune` with nothing else running, Apply centre_hz/width_hz (wider than its 48 kHz
    capture) and wait for the page's own scan over it; the view."""
    stop_scans(url, secret)
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    set_band(page, centre_hz, width_hz)
    lo, hi = centre_hz - width_hz / 2, centre_hz + width_hz / 2
    wait_shown(page, lo, hi, "the view after Apply")
    wait_own_scan_over(page, url, secret, lo, hi, "the page's scan over the view")
    return page.evaluate(WF_STATE_JS)["view"]


def scenario_wide_view_on_a_free_radio_moves_with_every_gesture(page, url, secret):
    # The operator's steps on a free radio: zoomed out past the widest capture (several wheel
    # notches), a drag on the axis and a typed band always move the view; what feeds it follows:
    # the page's own scan over a view wider than a capture, a retune for one that fits.
    stop_scans(url, secret)
    wv = None
    try:
        select_source(page, url, secret, "retune")
        page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
        wv = WideView(page, url, secret, "operator")
        start = wv.step("1-shown")["view"]
        centre = (start["lo"] + start["hi"]) / 2
        for i in range(6):
            wheel_at_centre(page, 100)
            page.wait_for_timeout(250)
            wv.step(f"2-wheel-out-{i + 1}")
        # Six notches out: 64 times the capture, about where the view was.
        width = 48_000 * 64
        v = wait_shown(page, centre - width / 2, centre + width / 2, "zoomed out six notches",
                       tol=width * 0.02)
        wait_own_scan_over(page, url, secret, v["lo"], v["hi"], "the page's scan, zoomed out")
        wait_rows_in(page, v["lo"], v["hi"], "rows of the zoomed-out view")
        wv.step("3-zoomed-out")
        no_refusals(page, "zoomed out")
        # (a) The axis dragged down a quarter of its height shows a quarter of the view higher,
        # then up half its height half the view lower; each time the scan moves with it.
        h = page.locator("#waterfall .wf-axis").bounding_box()["height"]
        for name, dy in (("4-drag-down", h / 4), ("5-drag-up", -h / 2)):
            before = page.evaluate(WF_STATE_JS)["view"]
            drag_axis(page, dy)
            off = dy / h * (before["hi"] - before["lo"])
            v = wait_shown(page, before["lo"] + off, before["hi"] + off, f"after {name}")
            wait_own_scan_over(page, url, secret, v["lo"], v["hi"], f"the scan after {name}")
            wait_rows_in(page, v["lo"], v["hi"], f"rows after {name}")
            page.wait_for_timeout(500)
            wait_shown(page, v["lo"], v["hi"], f"not clamped back after {name}", timeout=100)
            wv.step(name)
        if os.environ.get("ZETA_UI_WV_SHOTS"):
            # For the screenshots only: the scan's sweeps fill the view in.
            page.wait_for_timeout(4_000)
            wv.step("5b-filled")
        # (b) A band typed in, wider than a capture and well away: shown, and scanned there.
        apply_band(page, "280", "2000")
        wait_shown(page, 279_000_000, 281_000_000, "after Apply 280 MHz, 2 MHz wide")
        wait_own_scan_over(page, url, secret, 279_000_000, 281_000_000, "the scan at 280 MHz")
        wait_rows_in(page, 279_000_000, 281_000_000, "rows at 280 MHz")
        wv.step("6-apply-wide-280")
        no_refusals(page, "after the wide Apply")
        # A band one capture holds, far from the scan: the scan stops, the radio is tuned there.
        apply_band(page, "220", "24")
        wait_shown(page, 219_988_000, 220_012_000, "after Apply 220 MHz, 24 kHz wide")
        wait_until(lambda: source_info(url, secret, "retune")["current"]["center_hz"]
                   == 220_000_000, 10.0, "retune tuned to 220 MHz")
        wait_until(lambda: not running_scan_jobs(url, secret, "retune"), 5.0,
                   "the page's scan stopped")
        page.wait_for_function(
            "() => window.zetaTest.waterfallMode === 'spectrum'"
            " && window.zetaTest.coarse().scanJobId === null", timeout=10_000)
        wait_rows_in(page, 219_976_000, 220_024_000, "rows of the 220 MHz capture")
        page.wait_for_timeout(500)
        wait_shown(page, 219_988_000, 220_012_000, "still at 220 MHz", timeout=100)
        assert page.evaluate(AUTO_SCAN_JS) is None, page.evaluate(AUTO_SCAN_JS)
        wv.step("7-apply-narrow-220")
        no_refusals(page, "after the narrow Apply")
    finally:
        if wv:
            wv.close()
        stop_scans(url, secret)


def scenario_wide_view_keeps_the_view_while_its_scan_takes_the_radio(page, url, secret):
    # Zoomed out past the capture on a free radio, the page's own scan takes the radio and
    # steps it while the waterfall still follows its elastic job (it moves to the scan once
    # the job's stream is gone). A `source_list` read then shows the source at the scan's
    # step: that is no moved capture, and the view stays the operator's. The hand-over is held
    # (the page's stream lookups wait) and the jobs poll paused, so the read lands in that
    # window every time; it is delivered as the poll delivers it (wf.syncSources).
    stop_scans(url, secret)
    held, hold = [], [True]

    def streams(route):
        if hold[0]:
            held.append(route)
        else:
            route.continue_()

    def release():
        hold[0] = False
        for r in held:
            r.continue_()
        held.clear()

    sync_js = """async () => {
      const wf = window.zetaTest.waterfall();
      wf.syncSources((await wf.api.op({op: 'source_list'})).value || []);
    }"""
    routed = False
    try:
        select_source(page, url, secret, "retune")
        page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
        page.evaluate("window.zetaTest.pausePolling(true)")
        page.evaluate(sync_js)  # the capture as it is: nothing moves
        page.route("**/streams", streams)
        routed = True
        start = page.evaluate(WF_STATE_JS)["view"]
        centre = (start["lo"] + start["hi"]) / 2
        for _ in range(6):
            wheel_at_centre(page, 100)
            page.wait_for_timeout(250)
        width = 48_000 * 64
        v = wait_shown(page, centre - width / 2, centre + width / 2, "zoomed out six notches",
                       tol=width * 0.02)
        # The scan over the view shown: a pause between notches longer than the debounce
        # starts one over a narrower view first, which the last notch's decision replaces.
        own = wait_own_scan_over(page, url, secret, v["lo"], v["hi"],
                                 "the page's scan over the view", followed=False)["id"]
        wait_until(lambda: source_info(url, secret, "retune")["current"]["center_hz"]
                   != 250_000_000, 10.0, "the scan stepped the radio")
        assert page.evaluate("window.zetaTest.waterfallMode") == "spectrum", \
            "the hand-over to the scan was not held"
        page.evaluate(sync_js)
        page.wait_for_timeout(600)  # longer than an ease (EASE_MS)
        wait_shown(page, v["lo"], v["hi"], "the view after a source_list at the scan's step",
                   timeout=100)
        release()
        wait_own_scan_over(page, url, secret, v["lo"], v["hi"], "the page's scan, followed")
        page.wait_for_timeout(500)
        wait_shown(page, v["lo"], v["hi"], "the view once the scan is followed", timeout=100)
        assert page.evaluate(AUTO_SCAN_JS) == own, "the page's scan was replaced or stopped"
        no_refusals(page, "the scan taking the radio")
    finally:
        if routed:
            release()
            page.unroute("**/streams", streams)
        page.evaluate("window.zetaTest.pausePolling(false)")
        stop_scans(url, secret)


def scenario_wide_view_moves_on_every_drag(page, url, secret):
    # Several drags in a row, paced and back to back, each move the view at once; the page ends
    # with one scan of its own, over where the view stopped.
    wv = None
    try:
        v = show_retune_zoomed_out(page, url, secret, 250_000_000, 2_000_000)
        wv = WideView(page, url, secret, "drags")
        h = page.locator("#waterfall .wf-axis").bounding_box()["height"]
        for i, wait_ms in enumerate((400, 400, 0, 0, 0)):
            drag_axis(page, h / 8)
            v = wait_shown(page, v["lo"] + 250_000, v["hi"] + 250_000, f"drag {i + 1}")
            page.wait_for_timeout(wait_ms)
        wv.step("1-five-drags")
        v = wait_shown(page, 250_250_000, 252_250_000, "after five drags of 250 kHz")
        wait_own_scan_over(page, url, secret, v["lo"], v["hi"], "one scan over the last view")
        wait_rows_in(page, v["lo"], v["hi"], "rows of the last view")
        no_refusals(page, "after the drags")
        wv.step("2-settled")
    finally:
        if wv:
            wv.close()
        stop_scans(url, secret)


def scenario_wide_view_zoomed_back_in_tunes_where_the_view_is(page, url, secret):
    # Moved while zoomed out, then zoomed back in to a band one capture holds: the page's scan
    # stops and the radio is tuned where the view is.
    wv = None
    try:
        show_retune_zoomed_out(page, url, secret, 250_000_000, 2_000_000)
        wv = WideView(page, url, secret, "zoom-in")
        h = page.locator("#waterfall .wf-axis").bounding_box()["height"]
        drag_axis(page, h / 4)
        v = wait_shown(page, 249_500_000, 251_500_000, "dragged half a MHz up")
        wv.step("1-moved")
        centre = (v["lo"] + v["hi"]) / 2
        for _ in range(6):
            wheel_at_centre(page, -100)
            page.wait_for_timeout(60)
        v = page.evaluate(WF_STATE_JS)["view"]
        width = 2_000_000 / 64
        assert abs(v["hi"] - v["lo"] - width) <= width * 0.02, (v, width)
        centre = (v["lo"] + v["hi"]) / 2
        assert abs(centre - 250_500_000) <= 10_000, v
        wait_until(lambda: not running_scan_jobs(url, secret, "retune"), 5.0,
                   "the page's scan stopped")
        cur = wait_until(lambda: (lambda c: c if c and abs(c["center_hz"] - centre) <= 1_000
                                  else None)(source_info(url, secret, "retune")["current"]),
                         10.0, f"retune tuned to the view's centre {centre}")
        page.wait_for_function(
            "() => window.zetaTest.waterfallMode === 'spectrum'"
            " && window.zetaTest.coarse().scanJobId === null", timeout=10_000)
        wait_shown(page, v["lo"], v["hi"], "the zoomed-in view kept")
        wait_rows_in(page, cur["center_hz"] - 24_000, cur["center_hz"] + 24_000,
                     "rows of the new capture")
        no_refusals(page, "zoomed back in")
        wv.step("2-zoomed-in")
    finally:
        if wv:
            wv.close()
        stop_scans(url, secret)


def scenario_wide_view_stops_at_the_tune_range_edge(page, url, secret):
    # retune tunes 200-300 MHz: a view dragged or typed past an edge stops at it, and so does
    # the page's scan.
    wv = None
    try:
        show_retune_zoomed_out(page, url, secret, 202_000_000, 2_000_000)
        wv = WideView(page, url, secret, "edge")
        h = page.locator("#waterfall .wf-axis").bounding_box()["height"]
        drag_axis(page, -h * 3 / 4)  # would show 199.5-201.5 MHz
        wait_shown(page, 200_000_000, 202_000_000, "dragged down to the bottom edge")
        assert ticks(page)[4] == "200.000", ticks(page)
        wv.step("1-bottom-edge")
        apply_band(page, "299.5", "4000")  # would show 297.5-301.5 MHz
        wait_shown(page, 296_000_000, 300_000_000, "typed past the top edge")
        wait_own_scan_over(page, url, secret, 296_000_000, 300_000_000, "the scan at the top")
        assert ticks(page)[0] == "300.000", ticks(page)
        apply_band(page, "250", "400000")  # wider than the whole range
        wait_shown(page, 200_000_000, 300_000_000, "wider than the range: all of it")
        wait_own_scan_over(page, url, secret, 200_000_000, 300_000_000, "the scan over it all")
        no_refusals(page, "at the edges")
        wv.step("2-whole-range")
    finally:
        if wv:
            wv.close()
        stop_scans(url, secret)


def scenario_wide_view_follows_a_scan_it_did_not_start_read_only(page, url, secret):
    # A scan someone else started on the shown radio is followed as it is: a gesture past its
    # span is refused with a transcript line, and the scan is left running.
    stop_scans(url, secret)
    wait_until(lambda: not running_scan_jobs(url, secret, "retune"), 5.0, "no scan on retune")
    manual = start_job(url, secret, "scan", "retune", 250_000_000, 96_000)
    try:
        wait_until(lambda: (lambda r: r and not ((r.get("context") or {}).get("scan") or {})
                            .get("waiting"))(job_record(url, secret, manual)), 5.0,
                   "the manual scan stepping")
        select_source(page, url, secret, "retune")
        page.wait_for_function(
            f"() => window.zetaTest.waterfallMode === 'scan'"
            f" && window.zetaTest.wf().jobId === {json.dumps(manual)}"
            " && window.zetaTest.wf().painted > 3", timeout=10_000)
        page.wait_for_timeout(500)
        page.wait_for_function(
            f"() => window.zetaTest.waterfallMode === 'scan'"
            f" && window.zetaTest.wf().jobId === {json.dumps(manual)}", timeout=10_000)
        h = page.locator("#waterfall .wf-axis").bounding_box()["height"]
        drag_axis(page, h / 4)
        line = page.locator("#transcript .line", has_text="which this page did not start")
        expect(line.first).to_be_visible()
        expect(line.first).to_contain_text(manual)
        page.wait_for_timeout(1_000)
        w = page.evaluate(WF_STATE_JS)
        tol = (w["band"]["hi"] - w["band"]["lo"]) * 0.01
        assert w["view"]["lo"] >= w["band"]["lo"] - tol and w["view"]["hi"] <= w["band"]["hi"] + tol, \
            f"the view left the scan's span: {w}"
        rec = job_record(url, secret, manual)
        assert rec["state"]["status"] == "running", rec
        assert page.evaluate(AUTO_SCAN_JS) is None, page.evaluate(AUTO_SCAN_JS)
    finally:
        stop_job(url, secret, manual)
        stop_scans(url, secret)


# The band shown, the frequency at canvas CSS row `y`, one CSS pixel's worth of Hz, and what
# feeds the waterfall.
ZOOM_STATE_JS = """(y) => {
  const t = window.zetaTest;
  const wf = t.waterfall();
  const s = wf && wf.shown();
  return {mode: t.waterfallMode, lo: s ? s.lo : null, hi: s ? s.hi : null,
    at: s ? wf.hzForY(y) : null, px: s ? (s.hi - s.lo) / wf.cssHeight() : null,
    retuning: !!wf && wf.retuning, jobId: wf ? wf.jobId : null, band: wf ? wf.band : null};
}"""


# The page's job_stop requests answered `arg` ms late (a radio slow to stop a scan); 0 undoes it.
SLOW_STOP_JS = """(ms) => {
  if (!window.__zaFetch) window.__zaFetch = window.fetch;
  const f = window.__zaFetch;
  window.fetch = !ms ? f : async (u, o) => {
    if (o && typeof o.body === 'string' && o.body.includes('"job_stop"')) {
      await new Promise((r) => setTimeout(r, ms));
    }
    return f(u, o);
  };
}"""


class ZoomSteps:
    """Wheel notches at a chosen pointer row over the waterfall: each records the band shown
    before and after it, the frequency under the pointer, the ops sent, the scans running on
    `source`, and prints them. `slips` lists every notch that moved the frequency under the
    pointer by more than a pixel's worth of Hz away from `range`'s edges, and every move of the
    band shown between notches (nothing asked). With ZETA_UI_ZA_SHOTS=<dir>, `shot` saves a
    screenshot `<ZETA_UI_ZA_TAG or after>-<prefix>-<label>-<name>.png`."""

    def __init__(self, page, url, secret, prefix, source, range_hz):
        self.page, self.url, self.secret = page, url, secret
        self.prefix, self.source, self.range = prefix, source, range_hz
        self.ops, self.seen = [], 0
        self.slips, self.log, self.n = [], [], 0
        self.y = None
        self.last = None
        self.label = ""
        page.on("request", self.on_request)

    def on_request(self, req):
        if req.method == "POST" and req.url.endswith("/op"):
            try:
                self.ops.append(json.loads(req.post_data or ""))
            except ValueError:
                pass

    def close(self):
        self.page.remove_listener("request", self.on_request)

    def pointer(self, frac):
        """The pointer to `frac` of the canvas's height from its top."""
        box = self.page.locator("#waterfall canvas.wf-canvas").bounding_box()
        self.y = round(box["height"] * frac)
        self.page.mouse.move(box["x"] + box["width"] / 2, box["y"] + self.y)
        self.last = None

    def state(self):
        return self.page.evaluate(ZOOM_STATE_JS, self.y)

    def scans(self):
        out = []
        for j in running_scan_jobs(self.url, self.secret, self.source):
            t = j.get("tuning") or {}
            if t.get("bandwidth_hz"):
                a = t["center_hz"] - t["bandwidth_hz"] / 2
                out.append((j["id"][-6:], round(a), round(a + t["bandwidth_hz"])))
        return out

    def at_edge(self, st):
        """At an edge of the range, or (showing a capture: ruling R2's step out moved inside
        it) of the capture."""
        lo, hi = self.range
        if st["mode"] == "spectrum" and st["band"]:
            b = st["band"]
            if abs(st["lo"] - b["lo"]) <= st["px"] or abs(st["hi"] - b["hi"]) <= st["px"]:
                return True
        return st["lo"] <= lo + st["px"] or st["hi"] >= hi - st["px"]

    def still(self, st, what):
        """Records a slip when the band shown moved from the last one recorded (nothing asked)."""
        last = self.last
        if last and (abs(st["lo"] - last["lo"]) > last["px"]
                     or abs(st["hi"] - last["hi"]) > last["px"]):
            self.slips.append(f"{self.prefix}:{self.label} {what}: the view moved by itself from "
                              f"{last['lo']:.0f}..{last['hi']:.0f} to "
                              f"{st['lo']:.0f}..{st['hi']:.0f}")

    def notch(self, delta, settle_ms, what):
        """One wheel notch (`delta` px), recorded `settle_ms` later."""
        before = self.state()
        self.still(before, f"before {what}")
        self.page.mouse.wheel(0, delta)
        self.page.wait_for_timeout(settle_ms)
        after = self.state()
        self.n += 1
        ops = [o for o in self.ops[self.seen:]
               if o.get("op") not in ("job_list", "source_list", "stream_list", "job_context")]
        self.seen = len(self.ops)
        drift = after["at"] - before["at"]
        tol = max(before["px"], after["px"])
        rec = {"n": self.n, "seq": self.label, "what": what, "mode": after["mode"],
               "lo": round(after["lo"]), "hi": round(after["hi"]),
               "centre": round((after["lo"] + after["hi"]) / 2),
               "at_before": round(before["at"]), "at_after": round(after["at"]),
               "drift_hz": round(drift), "px_hz": round(tol, 1),
               "ops": [{k: o.get(k) for k in ("op", "kind", "center_hz", "bandwidth_hz", "job")
                        if o.get(k) is not None} for o in ops],
               "scans": self.scans()}
        self.log.append(rec)
        print(f"  [{self.prefix}:{self.label}] {rec}")
        if abs(drift) > tol and not self.at_edge(after):
            self.slips.append(f"{self.prefix}:{self.label} {what}: the pointer's "
                              f"{before['at']:.0f} Hz moved to {after['at']:.0f} Hz "
                              f"({drift:+.0f} Hz, a pixel is {tol:.0f} Hz); shown "
                              f"{after['lo']:.0f}..{after['hi']:.0f}")
        self.last = after
        return after

    def settle(self, ms, what):
        """Waits `ms`, then records a move of the band shown meanwhile as a slip."""
        self.page.wait_for_timeout(ms)
        st = self.state()
        self.still(st, what)
        print(f"  [{self.prefix}:{self.label}] {what}: shown {st['lo']:.0f}..{st['hi']:.0f} "
              f"mode {st['mode']} scans {self.scans()}")
        self.last = st
        return st

    def shot(self, name):
        shots = os.environ.get("ZETA_UI_ZA_SHOTS")
        if shots:
            os.makedirs(shots, exist_ok=True)
            tag = os.environ.get("ZETA_UI_ZA_TAG", "after")
            self.page.screenshot(
                path=os.path.join(shots, f"{tag}-{self.prefix}-{self.label}-{name}.png"))


def zoom_in_and_out(z, label, frac, n, pace_ms, out_frac=None, out_n=None, pause_ms=1_500):
    """Sequence `label`: `n` notches in with the pointer at `frac` of the height, a pause of
    `pause_ms`, then `out_n` (default `n`) out with it at `out_frac` (default where it was);
    `pace_ms` after each notch. The band shown after zooming in and after zooming out (once
    settled)."""
    z.label = label
    z.pointer(frac)
    for i in range(n):
        z.notch(-100, pace_ms, f"in {i + 1} at {frac}")
    z.shot("1-in")
    inside = z.settle(pause_ms, f"after {n} in")
    if out_frac is not None:
        z.pointer(out_frac)
    for i in range(out_n if out_n is not None else n):
        z.notch(100, pace_ms, f"out {i + 1} at {out_frac if out_frac is not None else frac}")
    out = z.settle(1_500, "settled after zooming out")
    z.shot("2-out")
    return inside, out


def centred_where_zoomed(z, inside, out):
    """Zoomed out with the pointer at the centre: the view's centre stays where the zoomed-in
    view's was (to 1% of the view), not an earlier view's (a tune range edge aside)."""
    c_in = (inside["lo"] + inside["hi"]) / 2
    c_out = (out["lo"] + out["hi"]) / 2
    print(f"  [{z.prefix}:{z.label}] zoomed-in centre {c_in:.0f}, zoomed out {c_out:.0f}")
    if abs(c_out - c_in) > (out["hi"] - out["lo"]) / 100 and not z.at_edge(out):
        z.slips.append(f"{z.prefix}:{z.label}: zoomed out at the centre, the view's centre is "
                       f"{c_out:.0f} Hz; it was zoomed in at {c_in:.0f} Hz")


def wide_again(page, url, secret, width):
    """The shown `retune` back to a `width` view at 250 MHz (#band) with the page's own scan
    over it."""
    set_band(page, 250_000_000, width)
    lo, hi = 250_000_000 - width / 2, 250_000_000 + width / 2
    wait_shown(page, lo, hi, "the wide view again")
    wait_own_scan_over(page, url, secret, lo, hi, "the page's scan over the wide view again")
    page.wait_for_timeout(500)


def scenario_wide_view_zoom_is_anchored_on_the_pointer(page, url, secret):
    # The operator's steps on a free radio zoomed out past its capture: wheel in with the
    # pointer near an end of the wide view (staying wider than a capture, or down to one, where
    # the radio retunes), then back out, with the pointer left there or at the centre, paced
    # or quick. Every notch keeps the frequency under the pointer where it is (the tune range's
    # edges aside), and nothing pulls the view back to an earlier one: the page's own scan of
    # an earlier view, not yet replaced, is no edge.
    z = None
    width = 48_000 * 64
    try:
        show_retune_zoomed_out(page, url, secret, 250_000_000, width)
        page.wait_for_timeout(1_000)
        z = ZoomSteps(page, url, secret, "retune", "retune", (200_000_000, 300_000_000))
        # (a) Near the top, paced (the scan moves between notches): three in, three out with
        # the pointer where it was, two more out at the centre.
        zoom_in_and_out(z, "a-top-paced", 0.08, 3, 700)
        z.pointer(0.5)
        for i in range(2):
            z.notch(100, 700, f"out {i + 1} more at the centre")
        z.settle(1_500, "settled")
        # (b) Near the bottom, quick: six in, down to a capture (the radio retunes there), out
        # six with the pointer where it was.
        wide_again(page, url, secret, width)
        zoom_in_and_out(z, "b-bottom-quick-capture", 0.92, 6, 120)
        # (f) Near the top, quick: three in, at once three out at the centre (the operator's
        # report: the view went back to the earlier wide view).
        wide_again(page, url, secret, width)
        centred_where_zoomed(z, *zoom_in_and_out(z, "f-top-quick-centre", 0.08, 3, 120,
                                                 out_frac=0.5, pause_ms=0))
        # (g) Near the bottom, quick, down to a capture, at once out at the centre.
        wide_again(page, url, secret, width)
        centred_where_zoomed(z, *zoom_in_and_out(z, "g-bottom-quick-capture-centre", 0.92, 6,
                                                 120, out_frac=0.5, pause_ms=0))
        # (h) A radio slow to stop a scan (the page's job_stop answered 1.5 s late), paced:
        # three in near the top, at once out at the centre.
        wide_again(page, url, secret, width)
        page.evaluate(SLOW_STOP_JS, 1_500)
        try:
            centred_where_zoomed(z, *zoom_in_and_out(z, "h-slow-stop-centre", 0.08, 3, 700,
                                                     out_frac=0.5, pause_ms=0))
        finally:
            page.evaluate(SLOW_STOP_JS, 0)
        # (j) The same slow radio: quick down to a capture near the bottom, at once out at the
        # centre (the scan's stop for the capture answered after the view widened again).
        wide_again(page, url, secret, width)
        page.evaluate(SLOW_STOP_JS, 1_500)
        try:
            centred_where_zoomed(z, *zoom_in_and_out(z, "j-slow-stop-capture-centre", 0.92, 6,
                                                     120, out_frac=0.5, pause_ms=400))
        finally:
            page.evaluate(SLOW_STOP_JS, 0)
        # (i) On the capture the radio retuned to: two in at the centre, then out with the
        # pointer near the capture's top until the view is wider than the capture.
        wide_again(page, url, secret, width)
        zoom_in_and_out(z, "i-to-capture", 0.92, 6, 400, out_n=0)
        wait_until(lambda: not running_scan_jobs(url, secret, "retune"), 5.0,
                   "the page's scan stopped on the capture")
        page.wait_for_function("() => window.zetaTest.waterfallMode === 'spectrum'",
                               timeout=10_000)
        z.settle(1_500, "on the capture")
        zoom_in_and_out(z, "i-in-capture-out-near-top", 0.5, 2, 400, out_frac=0.1, out_n=4)
        assert not z.slips, "\n".join(z.slips)
        no_refusals(page, "zooming")
    finally:
        if z:
            z.close()
        page.evaluate(SLOW_STOP_JS, 0)
        stop_scans(url, secret)


def scenario_kiwi_zoom_is_anchored_on_the_pointer(page, url, secret):
    # The same steps on the Kiwi's tab (its own sweep, re-aimed with the view): every notch
    # keeps the frequency under the pointer where it is (0 Hz and 30 MHz aside), and zoomed
    # out at the centre the view widens around where it is.
    stop_kiwi_jobs(url, secret)
    z = None
    try:
        show_kiwi(page, url, secret)
        apply_band(page, 10, 8000)
        wait_view(page, 6_000_000, 14_000_000, "an 8 MHz view at 10 MHz")
        page.wait_for_timeout(1_000)
        z = ZoomSteps(page, url, secret, "kiwi", "kiwi", (0, 30_000_000))
        zoom_in_and_out(z, "a-top-paced", 0.08, 3, 700)
        zoom_in_and_out(z, "b-bottom-quick", 0.92, 4, 120)
        centred_where_zoomed(z, *zoom_in_and_out(z, "c-top-paced-centre", 0.08, 3, 700,
                                                 out_frac=0.5))
        centred_where_zoomed(z, *zoom_in_and_out(z, "d-top-quick-centre", 0.08, 3, 120,
                                                 out_frac=0.5, pause_ms=0))
        # Near 30 MHz: in near the top end, out past the width the range allows there.
        apply_band(page, 28, 4000)
        wait_view(page, 26_000_000, 30_000_000, "a 4 MHz view at the top")
        z.last = None
        zoom_in_and_out(z, "e-range-top", 0.03, 3, 400, out_n=5)
        assert not z.slips, "\n".join(z.slips)
    finally:
        if z:
            z.close()
        stop_kiwi_jobs(url, secret)


# ---- two layers, outlines, easing (plan 11 Task 7)-----------------------------------------
# The coarse scan's rows are painted across the whole view under the fine capture; every rigid
# holder's band is outlined with its kind (the capture itself with none); under `follow
# target` the view eases to a new capture, under `free` it stays.

# Non-background pixels (BG #000030) in the top quarter of the canvas's right-most column.
TOP_QUARTER_LIT_JS = """() => {
  const c = document.querySelector('#waterfall canvas.wf-canvas');
  if (!c || c.width < 2 || c.height < 8) return 0;
  const d = c.getContext('2d').getImageData(c.width - 1, 0, 1, Math.floor(c.height / 4)).data;
  let n = 0;
  for (let i = 0; i < d.length; i += 4) if (d[i] !== 0 || d[i + 1] !== 0 || d[i + 2] !== 48) n++;
  return n;
}"""


# Paints the newest masked coarse row whose notch (the masked range holding the row's middle
# bin) lies inside the view alone into a blank buffer and counts the background pixel rows
# under its notch and the lit ones elsewhere in its band; then redraws and counts the
# background rows under that notch in the replayed coarse column (both parities fill it).
MASK_PROBE_JS = """() => {
  const wf = window.zetaTest.waterfall();
  const s = wf.shown();
  const notchOf = (r) => (r.masked || []).find(([lo, hi]) => lo <= r.q.length / 2 && r.q.length / 2 < hi);
  const inView = (r) => {
    const n = notchOf(r);
    if (!n) return false;
    const perBin = (r.hi - r.lo) / r.q.length;
    return r.lo + n[0] * perBin >= s.lo && r.lo + n[1] * perBin <= s.hi;
  };
  const rows = wf.coarseRows.map((r) => r.row);
  const row = [...rows].reverse().find(inView);
  if (!row) return null;
  const h = wf.coarseColumn.height;
  const cw = wf.coarseColumn.width;
  const yOf = (hz) => Math.round(((s.hi - hz) / (s.hi - s.lo)) * h);
  const isBg = (b, y) => b.data[y * cw * 4] === 0 && b.data[y * cw * 4 + 1] === 0 && b.data[y * cw * 4 + 2] === 48;
  const count = (b, y0, y1, bg) => {
    let n = 0;
    for (let y = Math.max(0, y0); y < Math.min(h, y1); y++) if (isBg(b, y) === bg) n++;
    return n;
  };
  const perBin = (row.hi - row.lo) / row.q.length;
  const [lo, hi] = notchOf(row);
  // One px inside each edge, and inside the canvas.
  const notchTop = Math.max(0, yOf(row.lo + hi * perBin) + 1);
  const notchBottom = Math.min(h, yOf(row.lo + lo * perBin) - 1);
  const buf = wf.ctx.createImageData(cw, h);
  wf.blankBuffer(buf);
  wf.fillColumn(row, false, buf);
  const notchRows = notchBottom - notchTop;
  const notchBgAlone = count(buf, notchTop, notchBottom, true);
  const restLit = count(buf, yOf(row.hi) + 1, notchTop - 1, false) + count(buf, notchBottom + 1, yOf(row.lo) - 1, false);
  wf.redraw();
  const notchBgRedraw = count(wf.coarseColumn, notchTop, notchBottom, true);
  return { masked: row.masked, notchRows, notchBgAlone, restLit, notchBgRedraw };
}"""


def scenario_coarse_layer_paints_outside_the_capture(page, url, secret):
    stop_scans(url, secret)
    try:
        zoom_tone_out(page, url, secret)
        # The view's top quarter (100.024-100.048 MHz) lies past the 48 kHz capture: only the
        # coarse layer paints there.
        page.wait_for_function("() => window.zetaTest.wf().coarsePainted > 0", timeout=5_000)
        p0 = page.evaluate(WF_STATE_JS)["painted"]
        page.wait_for_function(f"() => window.zetaTest.wf().painted > {p0} + 5", timeout=5_000)
        page.wait_for_function(f"() => ({TOP_QUARTER_LIT_JS})() > 0", timeout=5_000)
        # Still the coarse view: the axis spans it, not the capture.
        assert ticks(page)[0] == "100.048" and ticks(page)[-1] == "99.952", ticks(page)
    finally:
        stop_scans(url, secret)


def scenario_coarse_layer_moves_on_when_the_fine_stream_stops(page, url, secret):
    # The fine job stops and cannot be restarted (its job_start aborted): the coarse layer
    # goes on painting columns of its own across the zoomed-out view.
    stop_scans(url, secret)
    blocked = {"seen": 0}

    def route(r):
        body = r.request.post_data or ""
        if '"job_start"' in body and '"kind":"spectrum"' in body:
            blocked["seen"] += 1
            r.abort()
        else:
            r.continue_()
    try:
        zoom_tone_out(page, url, secret)
        page.wait_for_function("() => window.zetaTest.wf().coarsePainted > 0", timeout=5_000)
        page.route("**/op", route)
        stop_job(url, secret, page.evaluate(WF_STATE_JS)["jobId"])
        page.wait_for_function("() => window.zetaTest.wf().sourceId === null", timeout=10_000)
        assert blocked["seen"], "the waterfall did not try to restart its job"
        w0 = page.evaluate(WF_STATE_JS)
        page.wait_for_function(
            f"() => window.zetaTest.wf().coarsePainted > {w0['coarsePainted']} + 10",
            timeout=5_000)
        w1 = page.evaluate(WF_STATE_JS)
        assert w1["painted"] == w0["painted"], f"fine columns painted: {w0} -> {w1}"
        assert ticks(page)[0] == "100.048" and ticks(page)[-1] == "99.952", ticks(page)
        page.wait_for_function(f"() => ({TOP_QUARTER_LIT_JS})() > 0", timeout=5_000)
    finally:
        page.unroute("**/op")
        stop_scans(url, secret)


def scenario_coarse_layer_leaves_masked_bins_unpainted(page, url, secret):
    # A graph put of a 12 kHz notch and a 0.1 edge mask on the page's own scan (48 kHz steps:
    # four notches fit, so the notch is in force; the grid alternates, so the edge mask is):
    # the notch's pixel rows are not painted by the row that masks them, and a redraw,
    # replaying both parities, fills them from the sweep shifted by a quarter step.
    stop_scans(url, secret)
    try:
        zoom_tone_out(page, url, secret)
        own = wait_until(lambda: running_scan_jobs(url, secret, "scanner"), 3.0,
                         "an automatic scan on scanner")[0]["id"]
        page.wait_for_function("() => window.zetaTest.wf().coarsePainted > 0", timeout=5_000)
        graph = http_json(url, secret, "/op", {"op": "graph_get", "job": own})["value"]
        fft = [n for n in graph["nodes"] if n["kind"] == "fft"]
        assert len(fft) == 1, f"scan graph {graph}"
        fft[0]["params"]["notch_hz"] = 12_000
        fft[0]["params"]["edge_mask"] = 0.1
        http_json(url, secret, "/op", {"op": "graph_put", "job": own, "graph": graph})
        ctx = http_json(url, secret, "/op", {"op": "job_context", "job": own})["value"]["scan"]
        assert ctx["mask"] == {"notch_hz": 12_000, "edge_mask": 0.1}, ctx
        assert ctx["alternate"]["shift_hz"] == 12_000, ctx
        assert ctx["alternate"]["steps_shifted"] == ctx["steps"] + 1, ctx
        # Two sweeps of masked rows (about 5 rows per 250 ms step, 5 steps).
        page.wait_for_function("() => window.zetaTest.wf().coarseMasked >= 20", timeout=10_000)
        probe = page.evaluate(MASK_PROBE_JS)
        assert probe and probe["masked"] == [[0, 102], [384, 641], [922, 1024]], probe
        assert probe["notchRows"] > 10, probe
        assert probe["notchBgAlone"] == probe["notchRows"], probe
        assert probe["restLit"] > 0, probe
        assert probe["notchBgRedraw"] < probe["notchRows"] / 2, probe
    finally:
        stop_scans(url, secret)


def outlines(page):
    page.evaluate("window.zetaTest.poll()")
    return page.locator("#waterfall .outline")


def scenario_rigid_bands_are_outlined(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    # No rigid holder: the capture itself is outlined.
    expect(outlines(page)).to_have_count(1)
    expect(outlines(page).first).to_contain_text("capture")
    cur = current_capture(url, secret, "retune")["center_hz"]
    lo = start_job(url, secret, "passthrough", "retune", cur - 8_000, 4_000)
    hi = None
    try:
        hi = start_job(url, secret, "passthrough", "retune", cur + 8_000, 4_000)
        ol = outlines(page)
        expect(ol).to_have_count(2)
        for job in (lo, hi):
            el = page.locator(f'#waterfall .outline[data-key="{job}"]')
            expect(el).to_have_count(1)
            expect(page.locator(f'#waterfall .job-tag[data-job="{job}"] .kind')
                   ).to_have_text("passthrough")
        top = {j: page.locator(f'#waterfall .outline[data-key="{j}"]').bounding_box()["y"]
               for j in (lo, hi)}
        assert top[hi] < top[lo], f"the higher band is not drawn above the lower one: {top}"
        stop_job(url, secret, hi)
        expect(outlines(page)).to_have_count(1)
        expect(page.locator(f'#waterfall .outline[data-key="{lo}"]')).to_have_count(1)
    finally:
        stop_job(url, secret, lo)
        if hi:
            stop_job(url, secret, hi)


def scenario_view_dir_mirrors_the_frame_not_the_frequencies(page, url, secret):
    """`view set dir rtl` puts the side column on the other side and the rail and axis at the
    other edge; frequency is vertical, so a drag and a job's outline keep their frequencies."""
    cur, hzpp = show_retune(page, url, secret)
    job = start_job(url, secret, "passthrough", "retune", cur + 8_000, 4_000)
    html = page.locator("html")
    drag = lambda: (page.mouse.move(box["x"] + 300, box["y"] + 100), page.mouse.down(),
                    page.mouse.move(box["x"] + 340, box["y"] + 160, steps=4), page.mouse.up())
    try:
        expect(outlines(page).first).to_be_visible()
        expect(page.locator(f'#waterfall .outline[data-key="{job}"]')).to_have_count(1)
        assert html.get_attribute("dir") is None, "auto forces no dir"
        canvas = page.locator("#waterfall canvas.wf-canvas")
        box = canvas.bounding_box()
        drag()
        ltr_sel = page.evaluate("window.zetaLastSelection")
        ltr_out = outline_box(page, job)
        ltr_side = page.locator("#side").bounding_box()
        ltr_axis = page.locator("#waterfall .wf-axis").bounding_box()
        assert ltr_side["x"] > box["x"] and ltr_axis["x"] < box["x"], (ltr_side, ltr_axis, box)
        page.evaluate("window.zetaTest.ribbon(100000000, 'dir one', 'flow')")
        ltr_ribbon = page.evaluate(RIBBON_EDGE_JS)
        run_cmd(page, "view set dir rtl")
        expect(html).to_have_attribute("dir", "rtl")
        # Time is not mirrored by `dir`: a ribbon still enters from the right, clear of the strip.
        page.evaluate("window.zetaTest.ribbon(100001000, 'dir two', 'flow')")
        rtl_ribbon = page.evaluate(RIBBON_EDGE_JS)
        assert rtl_ribbon["style"]["left"] == "auto" == ltr_ribbon["style"]["left"], \
            (ltr_ribbon, rtl_ribbon)
        assert rtl_ribbon["strip"] - 1 <= rtl_ribbon["fromRight"] <= rtl_ribbon["strip"] + 60, \
            rtl_ribbon
        side = page.locator("#side").bounding_box()
        assert side["x"] < page.locator("#main").bounding_box()["x"], f"side column at {side}"
        box = canvas.bounding_box()
        axis = page.locator("#waterfall .wf-axis").bounding_box()
        assert axis["x"] > box["x"], f"the axis is at the other edge: {axis} vs {box}"
        # A drag at the same height selects the same frequencies; the outline lies over them.
        drag()
        sel = page.evaluate("window.zetaLastSelection")
        assert abs(sel["centerHz"] - ltr_sel["centerHz"]) <= 3 * hzpp, (sel, ltr_sel)
        out = outline_box(page, job)
        assert abs(out["y"] - ltr_out["y"]) <= 1 and abs(out["height"] - ltr_out["height"]) <= 1, \
            (out, ltr_out)
        assert page.evaluate("window.zetaLastSelection")["bandwidthHz"] > 0
        run_cmd(page, "view set dir ltr")
        expect(html).to_have_attribute("dir", "ltr")
        run_cmd(page, "view set dir auto")
        page.wait_for_function("() => !document.documentElement.hasAttribute('dir')")
        assert page.locator("#side").bounding_box()["x"] > box["x"]
    finally:
        run_cmd(page, "view reset")
        stop_job(url, secret, job)


RIBBON_EDGE_JS = """(text = null) => {
  const layer = document.querySelector("#waterfall .ov-layer");
  // The newest `flow` ribbon, or the one whose text holds `text`.
  const all = [...document.querySelectorAll('#waterfall .ov-ribbon.flow')];
  const r = text === null ? all.pop() : all.find((x) => x.textContent.includes(text));
  // The untilted box (offsetLeft/Width), as a theme leans ribbons about their centre.
  const w = layer.clientWidth;  // the clear strip at the newest edge (overlays.js NEWEST_STRIP_*)
  const strip = Math.min(Math.max(w * 0.15, 120), w * 0.4);
  return {fromLeft: r.offsetLeft, fromRight: w - r.offsetLeft - r.offsetWidth, strip, width: r.offsetWidth,
          style: {left: r.style.left, right: r.style.right}};
}"""


def scenario_view_time_flow_flips_the_newest_side(page, url, secret):
    """`view set time_flow left` puts the newest column on the left: the layout helper, a new
    ribbon's entering edge and the way it drifts, a drag's span; `right` is today's."""
    show_tone_waterfall(page, url, secret)
    wait_span(page, 1.0)
    wf = "window.zetaTest.wf()"
    far = "Date.now() * 1e6 + 1e12"
    assert page.evaluate(f"window.zetaTest.newestSide()") == "right", "default newest side"
    expect(page.locator("#waterfall")).to_have_attribute("data-newest", "right")
    width = page.evaluate(f"window.zetaTest.xForNs({far})")
    assert width > 100, width
    try:
        # Newest at the right: a ribbon enters at the right, clear of the newest strip, and
        # drifts left.
        page.evaluate("window.zetaTest.ribbon(100000000, 'flow one', 'flow')")
        edge = page.evaluate(RIBBON_EDGE_JS)
        assert edge["strip"] - 1 <= edge["fromRight"] <= edge["strip"] + 60 \
            and edge["style"]["left"] == "auto", edge
        page.wait_for_function(
            "(s) => parseFloat(document.querySelector('#waterfall .ov-ribbon.flow').style.right) > s",
            arg=edge["strip"], timeout=5_000)
        drifted = page.evaluate(RIBBON_EDGE_JS)
        assert drifted["fromRight"] >= drifted["strip"] + 1, drifted
        run_cmd(page, "view set time_flow left")
        expect(view_line(page, "time_flow = left")).to_be_visible()
        expect(page.locator("#waterfall")).to_have_attribute("data-newest", "left")
        assert page.evaluate(f"window.zetaTest.newestSide()") == "left", "left"
        assert page.evaluate(f"window.zetaTest.xForNs({far})") == 0, page.evaluate("window.zetaTest.xForNs(Date.now() * 1e6 + 1e12)")
        # Older is further from the newest edge: from the left now.
        old = page.evaluate(f"window.zetaTest.xForNs(window.zetaTest.oldestNs())")
        assert 5 < old < width / 2, f"the oldest column is at x={old} of {width}: a few columns in"
        # The ribbon already drawn moved with the flip (now placed from the left), and a new
        # one enters at the left edge and drifts right.
        first = page.evaluate(
            "() => { const r = document.querySelector('#waterfall .ov-ribbon.flow');"
            " return {left: r.style.left, right: r.style.right}; }")
        assert first["right"] == "auto" and first["left"] != "auto", first
        page.evaluate("window.zetaTest.ribbon(100001000, 'flow two', 'flow')")
        edge = page.evaluate(RIBBON_EDGE_JS)
        assert edge["strip"] - 1 <= edge["fromLeft"] <= edge["strip"] + 60 \
            and edge["style"]["right"] == "auto", edge
        page.wait_for_function(
            "(s) => parseFloat([...document.querySelectorAll('#waterfall .ov-ribbon.flow')]"
            ".pop().style.left) > s", arg=edge["strip"], timeout=5_000)
        assert page.evaluate(RIBBON_EDGE_JS)["fromLeft"] >= edge["strip"] + 1
        # A drag still reports the span the right way round, and a row's columns keep coming.
        painted = page.evaluate(f"{wf}.painted")
        box = page.locator("#waterfall canvas.wf-canvas").bounding_box()
        page.mouse.move(box["x"] + 40, box["y"] + 100)
        page.mouse.down()
        page.mouse.move(box["x"] + 200, box["y"] + 160, steps=4)
        page.mouse.up()
        sel = page.evaluate("window.zetaLastSelection")
        assert sel["startNs"] < sel["endNs"], sel
        page.wait_for_function(f"() => {wf}.painted > {painted}", timeout=5_000)
        run_cmd(page, "view set time_flow right")
        expect(page.locator("#waterfall")).to_have_attribute("data-newest", "right")
        assert page.evaluate(f"window.zetaTest.xForNs({far})") == width
        page.evaluate("window.zetaTest.ribbon(100002000, 'flow three', 'flow')")
        edge = page.evaluate(RIBBON_EDGE_JS)
        assert edge["strip"] - 1 <= edge["fromRight"] <= edge["strip"] + 60, edge
    finally:
        run_cmd(page, "view reset")


def scenario_ribbons_keep_the_newest_strip_clear(page, url, secret):
    """An event ribbon is laid out from the oldest side towards the newest and never enters
    the clear strip at the newest edge, a long line cut to fit; `time_flow left` mirrors it."""
    show_tone_waterfall(page, url, secret)
    wait_span(page, 1.0)
    long_text = "a long transcript line " * 30
    try:
        for flow in ("right", "left"):
            if flow == "left":
                run_cmd(page, "view set time_flow left")
                expect(page.locator("#waterfall")).to_have_attribute("data-newest", "left")
            page.evaluate("(t) => window.zetaTest.ribbon(100000000, t, 'flow')", f"{flow} " + long_text)
            e = page.evaluate(RIBBON_EDGE_JS)
            layer_w = page.evaluate(
                "document.querySelector('#waterfall .ov-layer').clientWidth")
            near, far = ("fromRight", "fromLeft") if flow == "right" else ("fromLeft", "fromRight")
            assert e["strip"] >= 120, e
            assert e[near] >= e["strip"] - 1, f"the ribbon covers the newest strip: {flow} {e}"
            assert e["width"] <= layer_w - e["strip"] + 1, f"a long line is cut to fit: {e}"
            assert e[far] >= -1, f"the ribbon runs off the oldest edge: {e}"
            # Cut with an ellipsis: the text is wider than the box.
            assert page.evaluate(
                "() => { const r = [...document.querySelectorAll('#waterfall .ov-ribbon.flow')]"
                ".pop(); return r.scrollWidth > r.clientWidth; }"), e
            # A short one starts right at the strip's boundary and runs to the oldest side.
            page.evaluate("(t) => window.zetaTest.ribbon(100001000, t, 'flow')", f"short {flow}")
            s = page.evaluate(RIBBON_EDGE_JS)
            # (it drifts a pixel a column, so read within a few columns of the strip)
            assert s["strip"] - 1 <= s[near] <= s["strip"] + 60, f"{flow} {s}"
        # A ribbon raised while the layer has no size is moved in by the strip and given its
        # width limit once the layer is sized again.
        run_cmd(page, "view set time_flow right")
        page.evaluate("() => { document.getElementById('waterfall').style.display = 'none';"
                      " return new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))); }")
        page.evaluate("window.zetaTest.ribbon(100003000, 'raised unsized ' + 'x'.repeat(400), 'flow')")
        page.evaluate("document.getElementById('waterfall').style.display = ''")
        # (by its text: a column arriving meanwhile can retire the newer ribbons)
        page.wait_for_function(
            "() => { const r = [...document.querySelectorAll('#waterfall .ov-ribbon.flow')]"
            ".find((x) => x.textContent.includes('raised unsized'));"
            " return !!r && r.style.maxWidth !== '' && parseFloat(r.style.maxWidth) > 0; }",
            timeout=5_000)
        e = page.evaluate(RIBBON_EDGE_JS, "raised unsized")
        assert e["fromRight"] >= e["strip"] - 1, f"raised unsized: {e}"
    finally:
        run_cmd(page, "view reset")


def scenario_tags_show_kind_id_and_link_rows(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    cur = current_capture(url, secret, "retune")["center_hz"]
    a = b = None
    hot = re.compile(r"\bhot\b")
    try:
        a = start_job(url, secret, "passthrough", "retune", cur, 10_000)
        # Off the tone, so its squelch stays closed.
        b = start_job(url, secret, "fm_demod", "retune", cur + 15_000, 12_500, deviation_hz=5000)
        page.evaluate("window.zetaTest.poll()")
        ta = page.locator(f'#waterfall .job-tag[data-job="{a}"]')
        tb = page.locator(f'#waterfall .job-tag[data-job="{b}"]')
        expect(ta.locator(".kind")).to_have_text("passthrough")
        expect(ta.locator(".short")).to_have_text(a[-6:])
        expect(ta.locator(".dot")).to_have_count(0)
        expect(tb.locator(".dot.closed")).to_have_count(1, timeout=5_000)
        row_a = job_row(page, a)
        expect(row_a.locator(".band")).to_have_text(f"{cur / 1e6:.4f} MHz, 10.0 kHz")
        ta.hover()
        expect(page.locator(f'#jobs .job[data-id="{a}"]')).to_have_class(hot)
        page.evaluate("window.zetaTest.poll()")
        page.wait_for_timeout(300)
        expect(page.locator(f'#jobs .job[data-id="{a}"]')).to_have_class(hot)  # survives a re-render
        page.mouse.move(5, 5)
        expect(page.locator(f'#jobs .job[data-id="{a}"]')).not_to_have_class(hot)
        job_row(page, b).hover()
        expect(tb).to_have_class(hot)
        expect(page.locator(f'#waterfall .outline[data-key="{b}"]')).to_have_class(hot)
    finally:
        for j in (a, b):
            if j:
                stop_job(url, secret, j)



# ---- the rail (plan 24 Task 3) ----------------------------------------------------------------
# In the console theme job tags sit in #rail beside the axis, at their outline's centre; where
# they crowd they collapse to thin segments and the hot or speaking one keeps the space.

def scenario_rail_tags_align(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    capture = current_capture(url, secret, "retune")
    cur = capture["center_hz"]
    a = start_job(url, secret, "passthrough", "retune", cur - 8_000, 4_000)
    b = start_job(url, secret, "passthrough", "retune", cur + 8_000, 4_000)
    c = None
    try:
        page.evaluate("window.zetaTest.poll()")
        rail = page.locator("#waterfall #rail")
        expect(rail).to_be_visible()
        for job in (a, b):
            tag = page.locator(f'#rail .job-tag[data-job="{job}"]')
            ol = page.locator(f'#waterfall .outline[data-key="{job}"]')
            expect(tag).to_have_count(1)
            tb, ob = tag.bounding_box(), ol.bounding_box()
            assert abs((tb["y"] + tb["height"] / 2) - (ob["y"] + ob["height"] / 2)) <= 2, (tb, ob)
            expect(tag.locator(".centre")).to_have_text(re.compile(r"^\d+\.\d{3}$"))
            assert tag.get_attribute("data-colour") == ol.get_attribute("data-colour")
        page.locator(f'#rail .job-tag[data-job="{a}"]').hover()
        expect(page.locator(f'#waterfall .outline[data-key="{a}"]')).to_have_class(re.compile(r"\bhot\b"))
        expect(job_row(page, a)).to_have_class(re.compile(r"\bhot\b"))
        # A job outside the shown band has a hidden tag, not one pinned at the rail's edge. It
        # sits inside the capture (a and b hold the source) but outside the 20 kHz shown.
        set_band(page, cur, 20_000)
        c_hz = cur + capture["bandwidth_hz"] // 2 - 4_000
        assert c_hz - 2_000 > cur + 10_000, f"no room outside the shown band: {capture}"
        c = start_job(url, secret, "passthrough", "retune", c_hz, 4_000)
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f'#rail .job-tag[data-job="{c}"]')).to_have_count(1)
        expect(page.locator(f'#rail .job-tag[data-job="{c}"]')).to_be_hidden()
    finally:
        for j in (a, b, c):
            if j:
                stop_job(url, secret, j)


def scenario_rail_collapses_crowd(page, url, secret):
    # `cb` plays its recording's own 48 kHz only (476.876-476.924 MHz). Six narrow jobs packed so
    # every centre lies within one full tag's height of the first (so each overlaps the one full
    # tag), yet over half a thin segment apart (so a thin one's middle is not under the next).
    select_source(page, url, secret, "cb")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    base = 476_895_000
    jobs = [start_job(url, secret, "passthrough", "cb", base, 100)]
    try:
        page.evaluate("window.zetaTest.poll()")
        first = page.locator(f'#rail .job-tag[data-job="{jobs[0]}"]')
        expect(first).to_be_visible()
        th = first.bounding_box()["height"]
        view = page.evaluate("window.zetaTest.wf().view")
        h = page.evaluate("document.querySelector('#waterfall canvas.wf-canvas').clientHeight")
        # Five steps under one tag height, each well over half a 5 px thin segment (the
        # pointer lands on whole pixels, so the next segment must clear the middle by more).
        step_px = 0.9 * th / 5
        assert step_px > 3.2, f"tags {th} px high leave no room for six thin segments"
        step_hz = round(step_px * (view["hi"] - view["lo"]) / h)
        for i in range(1, 6):
            jobs.append(start_job(url, secret, "passthrough", "cb", base + i * step_hz, 100))
        page.evaluate("window.zetaTest.poll()")
        tags = page.locator("#rail .job-tag")
        expect(tags).to_have_count(6)
        expect(page.locator("#rail .job-tag.thin")).to_have_count(5)
        for t in page.locator("#rail .job-tag.thin").all():  # named: channel or kind, centre
            title = t.get_attribute("title")
            assert title and title == t.get_attribute("aria-label"), (title, t.get_attribute("aria-label"))
            assert re.fullmatch(r"\S+ 476\.\d{3}", title), title
        full = page.locator("#rail .job-tag:not(.thin)")
        expect(full).to_have_count(1)
        boxes = [t.bounding_box() for t in tags.all()]
        mids = [bx["y"] + bx["height"] / 2 for bx in boxes]
        full_h = full.bounding_box()["height"]
        assert max(mids) - min(mids) < full_h, f"the crowd spans {max(mids) - min(mids)} px, a tag {full_h}"
        other = page.locator(f'#rail .job-tag[data-job="{jobs[3]}"]')
        other.hover()
        expect(other).not_to_have_class(re.compile(r"\bthin\b"))
        expect(page.locator("#rail .job-tag:not(.thin)")).to_have_count(1)
    finally:
        for j in jobs:
            stop_job(url, secret, j)



# ---- the side column (plan 24 Task 5) --------------------------------------------------------
# The chat log and the jobs pane fold on their header bars (view `side`), job rows sit on two
# lines with no sideways scroll, and idle plan channels fold into one group row.

def scenario_side_folds(page, url, secret):
    select_source(page, url, secret, "tone")
    before = page.locator("canvas.wf-canvas").bounding_box()["width"]
    page.locator(".pane.jobs .pane-head").click()
    expect(page.locator("section.pane.jobs")).to_have_attribute("data-collapsed", "")
    assert view_value(page, "side") == "side transcript"
    page.locator(".pane.transcript .pane-head").click()
    assert view_value(page, "side") == "side none"
    page.wait_for_function(  # the waterfall follows its resize
        "w => document.querySelector('canvas.wf-canvas').getBoundingClientRect().width - w >= 200",
        arg=before, timeout=3_000)
    after = page.locator("canvas.wf-canvas").bounding_box()["width"]
    assert after - before >= 200, (before, after)
    run_cmd(page, "view set side both")
    expect(page.locator("section.pane[data-collapsed]")).to_have_count(0)
    expect(page.locator(".pane.jobs h2 .count")).to_have_text(re.compile(r"^\d+$"))


def scenario_job_row_two_lines(page, url, secret):
    select_source(page, url, secret, "tone")
    cur = current_capture(url, secret, "tone")["center_hz"]
    job = start_job(url, secret, "fm_demod", "tone", cur, 12_500, deviation_hz=5000)
    try:
        page.evaluate("window.zetaTest.poll()")
        row = page.locator(f'#jobs .job[data-id="{job}"]')
        # A loaded host paints the row late: wait for it, filled in, before measuring it.
        expect(row.locator(".band")).to_have_text(f"{cur / 1e6:.4f} MHz, 12.5 kHz", timeout=15_000)

        def boxes():
            got = [row.locator(s).bounding_box() for s in (".kind", ".band", ".id")]
            return got if all(got) else None

        kind, band, ident = wait_until(boxes, 15.0, "the job row laid out")
        assert band["y"] > kind["y"] + kind["height"] / 2, (kind, band)
        assert ident["y"] > kind["y"] + kind["height"] / 2, (kind, ident)
        sw, cw = page.evaluate("el => [el.scrollWidth, el.clientWidth]", row.element_handle())
        assert sw == cw, (sw, cw)
        expect(row.locator(".band")).to_have_text(f"{cur / 1e6:.4f} MHz, 12.5 kHz")
        assert row.locator(".kind").get_attribute("dir") == "auto"
    finally:
        stop_job(url, secret, job)


def scenario_a_hung_job_list_does_not_hold_the_jobs_pane(page, url, secret):
    # The first job_list the page sends is never answered. The refresh gives up on it after
    # REFRESH_OP_TIMEOUT_MS (10 s), so a job started meanwhile still gets its row.
    held = []

    def route(r):
        body = r.request.post_data or ""
        if '"job_list"' in body and not held:
            held.append(body)
            return None  # neither continued nor fulfilled: it never answers
        return r.continue_()

    select_source(page, url, secret, "tone")
    cur = current_capture(url, secret, "tone")["center_hz"]
    page.route("**/op", route)
    job = None
    try:
        # Not awaited: the poll's promise is the hung refresh.
        page.evaluate("() => { window.zetaTest.poll(); }")
        # page.wait_for_timeout, not time.sleep: only Playwright calls run the route handler.
        for _ in range(50):
            if held:
                break
            page.wait_for_timeout(200)
        assert held, "the page never sent a job_list"
        job = start_job(url, secret, "fm_demod", "tone", cur, 12_500, deviation_hz=5000)
        row = page.locator(f'#jobs .job[data-id="{job}"]')
        expect(row).to_be_visible(timeout=10_000 + 6_000)
    finally:
        page.unroute("**/op", route)
        if job:
            stop_job(url, secret, job)


def scenario_job_rows_fold_idle_plan_channels(page, url, secret):
    # `cb` plays its own 48 kHz only (476.876-476.924 MHz), which holds three uhf_cb_au channels
    # (ch20, ch59, ch60): three passthrough jobs on each, told apart by their widths so no start
    # is a duplicate.
    select_source(page, url, secret, "cb")
    plans = http_json(url, secret, "/op", {"op": "channel_plans"})["value"]["plans"]
    plan = next(p for p in plans if p["id"] == "uhf_cb_au")
    inside = [ch for ch in plan["channels"] if 476_880_000 <= ch["center_hz"] <= 476_920_000]
    assert len(inside) == 3, inside
    jobs = []
    try:
        for i in range(9):
            ch = inside[i % 3]
            jobs.append(start_job(url, secret, "passthrough", "cb", ch["center_hz"],
                                  1_000 * (1 + i // 3)))
        page.evaluate("window.zetaTest.foldIdle(0)")  # idle threshold 0 ms for the test
        page.evaluate("window.zetaTest.poll()")
        group = page.locator('#jobs details.job-group[data-plan="uhf_cb_au"]')
        expect(group).to_have_count(1)
        expect(group.locator("summary")).to_have_text(re.compile(r"^9 idle passthrough on uhf_cb_au"))
        assert group.get_attribute("open") is not None
        for j in jobs:
            expect(group.locator(f'.job[data-id="{j}"]')).to_have_count(1)
        stop_job(url, secret, jobs[0])
        stop_job(url, secret, jobs[1])
        page.evaluate("window.zetaTest.poll()")
        expect(group).to_have_count(0)
    finally:
        for j in jobs[2:]:
            stop_job(url, secret, j)


def scenario_feed_lag_reseeds_squelch_dots(page, url, secret):
    # A quiet fm_demod (closed) is tagged. A lag forgets the dot at once (seed reads held so
    # the gap is observable) and the read brings it back; a reconnect re-seeds again; a read
    # in flight across a second reseed is discarded as stale.
    quiet = start_job(url, secret, "fm_demod", "tone", 100_015_000, 12_500)
    try:
        select_source(page, url, secret, "tone")
        page.evaluate("window.zetaTest.poll()")
        tag = job_row(page, quiet).locator(".kind .tag.squelch")
        expect(tag).to_be_visible(timeout=5_000)
        assert "closed" in (tag.get_attribute("title") or "")
        r0 = page.evaluate("window.zetaTest.reseeds()")
        page.evaluate("window.zetaTest.holdSeeds(true)")
        page.evaluate("window.zetaTest.feedLag()")
        assert page.evaluate("window.zetaTest.reseeds()") == r0 + 1
        expect(job_row(page, quiet).locator(".kind .tag.squelch")).to_have_count(0)
        page.evaluate("window.zetaTest.holdSeeds(false)")
        tag = job_row(page, quiet).locator(".kind .tag.squelch")
        expect(tag).to_be_visible(timeout=5_000)
        assert "closed" in (tag.get_attribute("title") or "")
        # A reconnect: the socket reopens and the feed re-seeds.
        before = stable_ws_connections(url, secret)[-1]
        page.evaluate("window.zetaTest.feedReconnect()")
        wait_until(lambda: page.evaluate("window.zetaTest.reseeds()") >= r0 + 2, 10.0,
                   "the reopened feed re-seeds")
        assert stable_ws_connections(url, secret)[-1] == before
        expect(job_row(page, quiet).locator(".kind .tag.squelch")).to_be_visible(timeout=5_000)
        # A read in flight across a second reseed answers into a hole: discarded.
        s0 = page.evaluate("window.zetaTest.staleSeedsDiscarded()")
        page.evaluate("window.zetaTest.holdSeeds(true)")
        page.evaluate("window.zetaTest.feedLag()")
        page.evaluate("window.zetaTest.feedLag()")
        page.evaluate("window.zetaTest.holdSeeds(false)")
        wait_until(lambda: page.evaluate("window.zetaTest.staleSeedsDiscarded()") > s0, 5.0,
                   "the pre-hole read is discarded")
        expect(job_row(page, quiet).locator(".kind .tag.squelch")).to_be_visible(timeout=5_000)
    finally:
        page.evaluate("window.zetaTest.holdSeeds(false)")
        stop_job(url, secret, quiet)


def scenario_job_rows_fold_only_on_evidence(page, url, secret):
    # Every job on the shown source is watched (the feed), so each fm_demod's own squelch is
    # the evidence: eighteen fm_demod on cb's three plan channels (six widths each), the tone
    # holds ch20 open and its guard keeps ch59 and ch60 closed. The twelve quiet rows fold
    # without a mix; a mix keeps them folded and ch20's talking rows out of the group.
    stop_mixes(url, secret)
    select_source(page, url, secret, "cb")
    plans = http_json(url, secret, "/op", {"op": "channel_plans"})["value"]["plans"]
    plan = next(p for p in plans if p["id"] == "uhf_cb_au")
    inside = [ch for ch in plan["channels"] if 476_880_000 <= ch["center_hz"] <= 476_920_000]
    assert len(inside) == 3, inside
    ch20 = next(ch["center_hz"] for ch in inside if ch["number"] == 20)
    jobs = []
    try:
        for i in range(18):
            ch = inside[i % 3]
            jobs.append((start_job(url, secret, "fm_demod", "cb", ch["center_hz"],
                                   5_000 + 1_000 * (i // 3), deviation_hz=2500),
                         ch["center_hz"]))
        page.evaluate("window.zetaTest.foldIdle(0)")
        group = page.locator('#jobs details.job-group[data-plan="uhf_cb_au"]')
        for _ in range(3):  # the watched ones' squelch states arrive
            page.evaluate("window.zetaTest.poll()")
            page.wait_for_timeout(700)
        quiet = [j for j, hz in jobs if hz != ch20]
        talking = [j for j, hz in jobs if hz == ch20]
        assert len(quiet) == 12, quiet

        def grouped():
            page.evaluate("window.zetaTest.poll()")
            if group.count() == 1:
                return True
            page.wait_for_timeout(500)
            return False

        # No mix: the quiet rows fold on their own squelch.
        wait_until(grouped, 10.0, "the quiet rows fold without a mix")
        for j in quiet:
            expect(group.locator(f'.job[data-id="{j}"]')).to_have_count(1)
        for j in talking:
            expect(group.locator(f'.job[data-id="{j}"]')).to_have_count(0)
        # A mix over every source: the group stays, ch20's speaking rows are not in it.
        http_mix_start(url, secret, None)
        for j in talking:
            expect(page.locator(f'#jobs .job[data-id="{j}"].speaking')).to_have_count(
                1, timeout=8_000)
        expect(group).to_have_count(1)
        for j in quiet:
            expect(group.locator(f'.job[data-id="{j}"]')).to_have_count(1)
        for j in talking:
            expect(group.locator(f'.job[data-id="{j}"]')).to_have_count(0)
        expect(group.locator("summary")).to_have_text(
            re.compile(r"^\d+ idle fm_demod on uhf_cb_au"))
        # A newer mix on another source is the one the page watches: the group stays, its
        # evidence is the rows' own squelch, not the mix.
        other = http_mix_start(url, secret, ["tone"])
        page.evaluate("window.zetaTest.poll()")
        wait_until(lambda: page.evaluate("window.zetaMix.job") == other, 5.0,
                   "the newest mix is the one watched")
        page.evaluate("window.zetaTest.poll()")
        expect(group).to_have_count(1)
        for j in quiet:
            expect(group.locator(f'.job[data-id="{j}"]')).to_have_count(1)
    finally:
        stop_mixes(url, secret)
        for j, _ in jobs:
            stop_job(url, secret, j)

# ---- draggable outlines (plan 18 Task 6) -----------------------------------------------------
# A running rigid job the node can retune is dragged by its outline: an edge handle resizes,
# the body moves, release sends `job_retune`. `retune` shows its 48 kHz capture.

def is_op(name, not_kind=None):
    """A POST /op of `name`; `not_kind` leaves out an op of that kind (the box menu starts a
    transient `choose` each time it opens, before the entry the scenario clicks)."""
    def pred(r):
        if r.method != "POST" or not r.url.endswith("/op"):
            return False
        try:
            body = json.loads(r.post_data or "")
        except ValueError:
            return False
        return body.get("op") == name and (not_kind is None or body.get("kind") != not_kind)
    return pred


def outline_box(page, job):
    return page.locator(f'#waterfall .outline[data-key="{job}"]').bounding_box()


def show_retune(page, url, secret):
    """Show `retune`; (its capture's centre, Hz per CSS pixel of the waterfall)."""
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    cur = current_capture(url, secret, "retune")["center_hz"]
    hzpp = 48_000 / page.locator("#waterfall canvas.wf-canvas").bounding_box()["height"]
    return cur, hzpp


def centre_of(box):
    return box["x"] + box["width"] / 2, box["y"] + box["height"] / 2


def scenario_drag_handle_narrows_the_band_and_clamps_at_1_khz(page, url, secret):
    cur, hzpp = show_retune(page, url, secret)
    job = start_job(url, secret, "passthrough", "retune", cur, 10_000)
    try:
        ol = page.locator(f'#waterfall .outline[data-key="{job}"]')
        page.evaluate("window.zetaTest.poll()")
        expect(ol.locator(".outline-handle")).to_have_count(2)
        ghost = page.locator("#waterfall .outline-ghost")
        readout = page.locator("#waterfall .outline-readout")
        x, y = centre_of(ol.locator('.outline-handle[data-edge="hi"]').bounding_box())
        with page.expect_request(is_op("job_retune")) as req:
            page.mouse.move(x, y)
            page.mouse.down()
            page.mouse.move(x, y + 20, steps=5)
            expect(ghost).to_have_count(1)
            expect(readout).to_contain_text("release to retune")
            top = ol.bounding_box()["y"]
            page.evaluate("window.zetaTest.poll()")
            page.wait_for_timeout(300)
            assert abs(ol.bounding_box()["y"] - top) < 1, "a poll mid-drag moved the outline"
            page.mouse.up()
        body = json.loads(req.value.post_data)
        assert body["job"] == job and body["replace"] == [], f"job_retune {body}"
        assert abs(body["bandwidth_hz"] - (10_000 - 20 * hzpp)) <= 1.5 * hzpp, f"{body}"
        assert abs(body["center_hz"] - (cur - 10 * hzpp)) <= 1.5 * hzpp, f"{body}"
        expect(ghost).to_have_count(0)
        expect(readout).to_have_count(0)
        want = {"center_hz": body["center_hz"], "bandwidth_hz": body["bandwidth_hz"]}
        wait_until(lambda: job_record(url, secret, job)["tuning"] == want, 5.0,
                   "the record follows")
        expect(page.locator("#transcript .line.op", has_text=re.compile(
            rf"^job_retune job={job} .*→ job {job}"))).to_have_count(1)
        # Clamp: drag the hi handle down past the lo edge.
        page.evaluate("window.zetaTest.poll()")
        h = ol.bounding_box()["height"]
        x, y = centre_of(ol.locator('.outline-handle[data-edge="hi"]').bounding_box())
        with page.expect_request(is_op("job_retune")) as req2:
            page.mouse.move(x, y)
            page.mouse.down()
            page.mouse.move(x, y + h + 40, steps=5)
            expect(readout).to_contain_text("1.0 kHz")
            page.mouse.up()
        body2 = json.loads(req2.value.post_data)
        assert body2["bandwidth_hz"] == 1000, f"clamped job_retune {body2}"
    finally:
        stop_job(url, secret, job)


def scenario_drag_body_moves_the_centre_and_a_short_drag_is_a_click(page, url, secret):
    cur, hzpp = show_retune(page, url, secret)
    job = start_job(url, secret, "passthrough", "retune", cur, 10_000)
    try:
        ol = page.locator(f'#waterfall .outline[data-key="{job}"]')
        page.evaluate("window.zetaTest.poll()")
        expect(ol.locator(".outline-handle")).to_have_count(2)
        ghost = page.locator("#waterfall .outline-ghost")
        x, y = centre_of(outline_box(page, job))
        with page.expect_request(is_op("job_retune")) as req:
            page.mouse.move(x, y)
            page.mouse.down()
            page.mouse.move(x, y + 30, steps=5)
            page.mouse.up()
        body = json.loads(req.value.post_data)
        assert body["bandwidth_hz"] == 10_000, f"job_retune {body}"
        assert abs(body["center_hz"] - (cur - 30 * hzpp)) <= 1.5 * hzpp, f"{body}"
        wait_until(lambda: job_record(url, secret, job)["tuning"]["center_hz"]
                   == body["center_hz"], 5.0, "the record follows")
        page.evaluate("window.zetaTest.poll()")
        # A 2 px drag sends nothing and leaves the outline where it is.
        seen = []
        page.on("request", lambda r: seen.append(r) if is_op("job_retune")(r) else None)
        top = outline_box(page, job)["y"]
        x, y = centre_of(outline_box(page, job))
        page.mouse.move(x, y)
        page.mouse.down()
        page.mouse.move(x, y + 2, steps=2)
        page.mouse.up()
        page.wait_for_timeout(500)
        assert seen == [], f"a 2 px drag sent {[r.post_data for r in seen]}"
        expect(ghost).to_have_count(0)
        assert abs(outline_box(page, job)["y"] - top) < 1, "a 2 px drag moved the outline"
        # A pointercancel mid-drag snaps back and sends nothing.
        page.mouse.move(x, y)
        page.mouse.down()
        page.mouse.move(x, y + 25, steps=5)
        expect(ghost).to_have_count(1)
        ol.dispatch_event("pointercancel")
        page.wait_for_timeout(300)
        assert seen == [], f"a cancelled drag sent {[r.post_data for r in seen]}"
        expect(ghost).to_have_count(0)
        assert abs(outline_box(page, job)["y"] - top) < 1, "a cancelled drag did not snap back"
        page.mouse.up()
        page.wait_for_timeout(200)
        assert seen == [], f"the release after a cancel sent {[r.post_data for r in seen]}"
        # An outline drag coalesces too: 30 moves in one task do no work until the frame,
        # one piece then, and a release in the same task as moves wins over them.
        x, y = centre_of(outline_box(page, job))
        before = job_record(url, secret, job)["tuning"]["center_hz"]
        page.mouse.move(x, y)
        page.mouse.down()
        burst = page.evaluate(
            """([x, y, n, id]) => {
              const el = document.querySelector('#waterfall .outline[data-key="' + id + '"]');
              const z = window.zetaPerf;
              const b = {...z};
              for (let i = 1; i <= n; i++)
                el.dispatchEvent(new PointerEvent('pointermove', {clientX: x, clientY: y + i * 2,
                                 pointerId: 1, button: 0, bubbles: true}));
              return {events: z.pointerEvents - b.pointerEvents, work: z.pointerWork - b.pointerWork};
            }""", [x, y, 30, job])
        assert burst == {"events": 30, "work": 0}, f"outline work done inside the task: {burst}"
        page.wait_for_function(
            "() => window.zetaPerf.pointerWork >= 1", timeout=3_000)
        page.wait_for_timeout(300)
        work = page.evaluate("window.zetaPerf.pointerWork")
        with page.expect_request(is_op("job_retune")) as req:
            page.evaluate(
                """([x, y, id]) => {
                  const el = document.querySelector('#waterfall .outline[data-key="' + id + '"]');
                  for (let i = 31; i <= 40; i++)
                    el.dispatchEvent(new PointerEvent('pointermove', {clientX: x, clientY: y + i * 2,
                                     pointerId: 1, button: 0, bubbles: true}));
                  el.dispatchEvent(new PointerEvent('pointerup', {clientX: x, clientY: y + 80,
                                   pointerId: 1, button: 0, bubbles: true}));
                }""", [x, y, job])
        body = json.loads(req.value.post_data)
        assert page.evaluate("window.zetaPerf.pointerWork") == work + 1, \
            "the release applies its own position once, the pending frame's work is dropped"
        assert abs(body["center_hz"] - (before - 80 * hzpp)) <= 1.5 * hzpp, \
            f"the retune is not the release's position: {body} from {before}"
        page.mouse.up()
        wait_until(lambda: job_record(url, secret, job)["tuning"]["center_hz"]
                   == body["center_hz"], 5.0, "the record follows")
        page.evaluate("window.zetaTest.poll()")
        # A band a few px tall: the handles sit outside it, so the body still moves it.
        small = start_job(url, secret, "passthrough", "retune", cur + 12_000, 1000)
        try:
            page.evaluate("window.zetaTest.poll()")
            sol = page.locator(f'#waterfall .outline[data-key="{small}"]')
            expect(sol.locator(".outline-handle")).to_have_count(2)
            expect(sol).to_have_class(re.compile(r"\bhandles-out\b"))
            sb = outline_box(page, small)
            hi = sol.locator('.outline-handle[data-edge="hi"]').bounding_box()
            lo = sol.locator('.outline-handle[data-edge="lo"]').bounding_box()
            assert hi["y"] + hi["height"] <= sb["y"] + 1, f"hi handle {hi} over the band {sb}"
            assert lo["y"] >= sb["y"] + sb["height"] - 1, f"lo handle {lo} over the band {sb}"
            x, y = centre_of(sb)
            with page.expect_request(is_op("job_retune")) as req:
                page.mouse.move(x, y)
                page.mouse.down()
                page.mouse.move(x, y + 20, steps=4)
                page.mouse.up()
            body = json.loads(req.value.post_data)
            assert body["job"] == small and body["bandwidth_hz"] == 1000, f"body drag {body}"
            assert body["center_hz"] < cur + 12_000, f"body drag {body}"
            # A passthrough's outline menu offers its next steps and Stop only (no fit, no
            # presets, no toggles).
            page.evaluate("window.zetaTest.poll()")
            sol.click(button="right")
            menu = page.locator("#ctx-outline")
            expect(menu).to_be_visible()
            got = menu.evaluate(FIRST_LEVEL_JS)
            assert got == ["group:next", "stop"], f"passthrough outline menu {got}"
            page.keyboard.press("Escape")
            expect(menu).to_be_hidden()
        finally:
            stop_job(url, secret, small)
    finally:
        stop_job(url, secret, job)


def scenario_drag_outside_the_capture_conflicts_snaps_back_and_the_retry_moves_it(
        page, url, secret):
    cur, _ = show_retune(page, url, secret)
    a = start_job(url, secret, "passthrough", "retune", cur, 10_000)
    b = None
    try:
        b = start_job(url, secret, "passthrough", "retune", cur + 8_000, 4_000)
        page.evaluate("window.zetaTest.poll()")
        ol = page.locator(f'#waterfall .outline[data-key="{b}"]')
        expect(ol.locator(".outline-handle")).to_have_count(2)
        ob = outline_box(page, b)
        top = ob["y"]
        h = page.locator("#waterfall canvas.wf-canvas").bounding_box()["height"]
        x, y = centre_of(ob)
        page.mouse.move(x, y)
        page.mouse.down()
        page.mouse.move(x, y - h - 20, steps=8)  # pointer capture keeps the drag
        page.mouse.up()
        at = re.escape(f"{cur / 1e6:.3f}")
        line = page.locator("#transcript .line.error",
                            has_text=re.compile(rf"conflict.*held by passthrough {a} @ {at}"))
        expect(line).to_have_count(1)
        wait_until(lambda: abs(outline_box(page, b)["y"] - top) < 1, 3.0, "snap back")
        assert job_record(url, secret, b)["tuning"]["center_hz"] == cur + 8_000
        button = line.locator("button", has_text=f"stop passthrough {a[-6:]} and retry")
        expect(button).to_have_count(1)
        with page.expect_request(is_op("job_retune")) as req:
            button.click()
        body = json.loads(req.value.post_data)
        assert body["replace"] == [a], f"retry {body}"

        def moved():
            ra, rb = job_record(url, secret, a), job_record(url, secret, b)
            return (ra["state"]["status"] == "stopped"
                    and rb["tuning"]["center_hz"] == body["center_hz"])
        wait_until(moved, 5.0, "A stopped, B moved")
        assert current_capture(url, secret, "retune")["center_hz"] == body["center_hz"]
        expect(page.locator("#transcript .line.op", has_text=re.compile(
            rf"^job_retune job={b} .*replace=… → job {b}"))).to_have_count(1)
    finally:
        stop_job(url, secret, a)
        if b:
            stop_job(url, secret, b)


def move_retune_capture(url, secret):
    """Hold `retune` with a rigid passthrough on its capture, then move the capture 1 MHz with
    a rigid start that replaces it; (the new job's id, the old centre, the new centre)."""
    cur = current_capture(url, secret, "retune")["center_hz"]
    held = start_job(url, secret, "passthrough", "retune", cur, 10_000)
    band = cur + 1_000_000 if cur + 1_000_000 < 299_000_000 else cur - 1_000_000
    r = http_json(url, secret, "/op", {"op": "job_start", "kind": "passthrough",
                                       "source": "retune", "center_hz": band,
                                       "bandwidth_hz": 10_000, "deviation_hz": None,
                                       "sideband": None, "elastic": False, "replace": [held]})
    assert r["result"] == "job", f"replacing start: {r}"
    return r["value"], cur, band


def capture_of(url, secret):
    c = current_capture(url, secret, "retune")
    return c["center_hz"] - c["bandwidth_hz"] / 2, c["center_hz"] + c["bandwidth_hz"] / 2


def near(a, b, width):
    return abs(a - b) <= width * 0.01


# ---- the outline menu (plan 18 Task 7) -------------------------------------------------------
# Right-click on a retunable outline (wide) or a long press on its label (narrow) opens
# #ctx-outline: Fit to signal, width presets about the centre, Stop.

def scenario_outline_menu_presets_fit_and_stop(page, url, secret):
    cur, _ = show_retune(page, url, secret)
    job = start_job(url, secret, "fm_demod", "retune", cur, 20_000, deviation_hz=5000)
    try:
        ol = page.locator(f'#waterfall .outline[data-key="{job}"]')
        page.evaluate("window.zetaTest.poll()")
        expect(ol.locator(".outline-handle")).to_have_count(2)
        ol.click(button="right")
        menu = page.locator("#ctx-outline")
        expect(menu).to_be_visible()
        # The first level: Fit, the Width group, Denoise, Stop; the presets in Width.
        got = menu.locator(".ctx-item").evaluate_all(
            "els => els.filter(e => e.offsetParent !== null)"
            ".map(e => [e.dataset.action || 'group:' + e.dataset.group, e.textContent])")
        assert got == [["fit", "Fit to signal"], ["group:width", "Width"],
                       ["denoise", "Denoise on"], ["group:next", "Next"], ["stop", "Stop"]], \
            f"entries {got}"
        widths = menu.locator('.ctx-sub[data-group="width"] .ctx-item').evaluate_all(
            "els => els.map(e => [e.dataset.action, e.textContent])")
        assert widths == [["w2500", "2.5 kHz"], ["w5000", "5 kHz"], ["w6250", "6.25 kHz"],
                          ["w12500", "12.5 kHz"], ["w25000", "25 kHz"]], f"widths {widths}"
        expect(page.locator("#ctx-outline-footer")).to_contain_text(
            f"job={job} center_hz={cur} bandwidth_hz=20000")
        with page.expect_request(is_op("job_retune")) as req:
            menu_click(page, "w12500", "#ctx-outline")
        assert json.loads(req.value.post_data) == {
            "op": "job_retune", "job": job, "center_hz": cur, "bandwidth_hz": 12500,
            "replace": []}, f"preset {req.value.post_data}"
        expect(menu).to_be_hidden()
        wait_until(lambda: job_record(url, secret, job)["tuning"]["bandwidth_hz"] == 12500,
                   5.0, "preset applied")
        page.evaluate("window.zetaTest.poll()")
        # Denoise: a graph_put of the job's own graph with `denoise: true` on its demodulator
        # (the node keeps the job re-expandable), the entry reading "Denoise off" afterwards.
        ol.click(button="right")
        with page.expect_request(is_op("graph_put")) as req:
            menu_click(page, "denoise", "#ctx-outline")
        body = json.loads(req.value.post_data)
        demod = [n for n in body["graph"]["nodes"] if n["kind"] == "nbfm_demod"]
        assert body["job"] == job and len(demod) == 1 and demod[0]["params"]["denoise"] is True, \
            f"denoise put {body}"
        expect(menu).to_be_hidden()
        expect(page.locator("#transcript .line.note", has_text="fm_demod: denoise on")).to_have_count(1)
        wait_until(lambda: [n for n in job_record(url, secret, job)["graph"]["nodes"]
                            if n["kind"] == "nbfm_demod"][0]["params"]["denoise"] is True,
                   5.0, "denoise applied")
        wait_until(lambda: job_record(url, secret, job)["state"]["status"] == "running",
                   5.0, "running again")
        assert job_record(url, secret, job)["operator_graph"] is False
        page.evaluate("window.zetaTest.poll()")
        ol.click(button="right")
        expect(menu.locator('.ctx-item[data-action="denoise"]')).to_have_text("Denoise off")
        page.keyboard.press("Escape")
        expect(menu).to_be_hidden()
        page.evaluate("window.zetaTest.poll()")
        # Fit: the tone sits at cur + 1000 Hz.
        ol.click(button="right")
        with page.expect_request(is_op("job_retune")) as req:
            menu_click(page, "fit", "#ctx-outline")
        body = json.loads(req.value.post_data)
        assert body["job"] == job and body["replace"] == [], f"fit {body}"
        assert abs(body["center_hz"] - (cur + 1000)) <= 100, f"fit centre {body}"
        # Measured on the retune fixture's tone through an fm_demod band of 12.5 kHz: a fresh
        # measure's occupied width x 1.25 gave 7090 Hz (labelled `fm`), not the 5000 Hz floor,
        # so the width is asserted as a range (floor 5000, at most the job's 12500: only a plan
        # channel's width may widen a running job) and the note must report the sent width.
        kHz = f"{body['bandwidth_hz'] / 1000:.1f}"
        mhz = f"{body['center_hz'] / 1e6:.4f}"
        note = page.locator("#transcript .line.note", has_text=re.compile(
            rf"^fitted fm_demod to {re.escape(mhz)} MHz, {re.escape(kHz)} kHz "
            rf"\((carrier|fm), (occupied|99 % power|kept|plan [a-z0-9_]+ ch \d+"
            rf"(, capped by the capture)?)\)$"))
        expect(note).to_have_count(1)
        widened_by_plan = ", plan " in note.text_content()
        assert 5000 <= body["bandwidth_hz"] and (body["bandwidth_hz"] <= 12500 or widened_by_plan), \
            f"fit width {body}: {note.text_content()}"
        wait_until(lambda: job_record(url, secret, job)["tuning"]["bandwidth_hz"]
                   == body["bandwidth_hz"], 5.0, "fit applied")
        page.evaluate("window.zetaTest.poll()")
        ol.click(button="right")
        menu_click(page, "stop", "#ctx-outline")
        wait_until(lambda: job_record(url, secret, job)["state"]["status"] == "stopped",
                   5.0, "stopped from the menu")
    finally:
        stop_job(url, secret, job)


def scenario_fit_width_rule_and_box_are_pure_functions(page, url, secret):
    # menu.js's fitBox / fitTuning / fitJob and plans.js's channelHolding, called on the page
    # with made-up measurements: occupied over the floor; under it (fm, fsk, unknown) the
    # plan channel's width with the measured centre, else a 99 % power width over the floor,
    # else kept; a trusted label under the floor is still occupied; always within floor and
    # cap. fitJob: a run inside the job's band comes from the wide box; a run past it (a wider
    # signal, a bridged neighbour) keeps the job's width and centre, on every fit, with no
    # second measure; the wide box is not used where it holds a local capture's centre off
    # its own (the DC mask) or where the job's source is not known, and a null from it falls
    # back to the band, where a run filling the band keeps. The plan rule is capped by the
    # capture of the job's source on every path, never by the measured box, and the line says
    # when a cap cut it.
    login(page, url, secret)
    got = page.evaluate(
        """async () => {
          const m = await import('./menu.js');
          const pl = await import('./plans.js');
          for (let i = 0; i < 50 && pl.planIds().length === 0; i++) {
            await new Promise((r) => setTimeout(r, 100));
          }
          const chan = (pl.channelsIn(470e6, 480e6, 'auto') || [])[0] || null;
          const held = chan && pl.channelHolding(chan.center_hz + 3000, 'auto');
          const heldNone = chan && pl.channelHolding(chan.center_hz + 3000, 'none');
          const heldId = chan && held && pl.channelHolding(chan.center_hz + 3000, held.plan);
          const far = chan && pl.channelHolding(chan.center_hz + 5e6, 'auto');
          const job = {kind: 'fm_demod'};
          const plan = () => ({plan: 'p1', number: 9, bandwidthHz: 12500});
          const none = () => null;
          const fit = (o) => ({centerHz: 477000700, bandwidthHz: 600, power99Hz: 9000,
                               label: 'fm', ...o});
          const t = (f, box, planAt) => m.fitTuning(job, f, box, planAt);
          const api = (events) => {
            const calls = [];
            return {calls, op: async (o) => {
              if (o.op === 'job_start') { calls.push(o.bandwidth_hz); return {value: 'j' + calls.length}; }
              if (o.op === 'stream_tail') return {value: {frames: [{payload: events(calls.at(-1))}]}};
              return {value: null};
            }, streams: async () => [{id: 's', kind: 'event',
                                      provenance: {job: 'j' + calls.length}}]};
          };
          const ev = (c, bw) => ({partial: false, center_hz: c, bandwidth_hz: bw, snr_db: 20,
                                  label: {name: 'fm', evidence: ''}});
          const noise = {partial: false, center_hz: 0, bandwidth_hz: 0, snr_db: 0,
                         label: {name: 'noise', evidence: ''}};
          const mine = {kind: 'fm_demod', source: 's', centerHz: 100_000_000, bandwidthHz: 8000};
          // A remote capture (no DC mask) wide enough for every box below.
          const far2 = {id: 's', capabilities: {remote: true, push: false},
                        current: {center_hz: 100_000_000, bandwidth_hz: 2_000_000}};
          // One fit as the outline menu runs it: fitJob, then fitTuning with fitJob's box.
          const step = async (events, j, rec, planAt = none) => {
            const a = api(events);
            const r = await m.fitJob(a, j, rec);
            if (!r) return {calls: a.calls, r};
            const t = m.fitTuning(j, r.fit, r.box, planAt);
            return {calls: a.calls, centerHz: t.centerHz, bandwidthHz: t.bandwidthHz,
                    rule: t.rule, keep: r.box.keep ?? null};
          };
          // Fits twice: the second on the job the first left.
          const twice = async (events, j, rec, planAt = none) => {
            const one = await step(events, j, rec, planAt);
            const two = await step(events, {...j, centerHz: one.centerHz,
                                            bandwidthHz: one.bandwidthHz}, rec, planAt);
            return [one, two];
          };
          // The same narrow signal, whatever the job's width: a narrow signal inside the job.
          const inside = await step(() => ev(100_000_500, 6000), mine, far2);
          // Two adjacent strong channels: the wide run bridges them (one 19.5 kHz run, centre
          // inside the job's band): the job keeps its width and centre.
          const bridged = await step((bw) => (bw > 8000 ? ev(100_000_800, 19500)
                                                        : ev(100_000_500, 7000)), mine, far2);
          // An 11 kHz signal under the 8 kHz job: a box narrower than the signal under-reads it
          // (the node's floor sits on the signal), so measuring the band would walk it down.
          const wider = (bw) => (bw > 11000 ? ev(100_000_000, 11000)
                                            : ev(100_000_000, Math.round(0.7 * bw)));
          const reach = await twice(wider, mine, far2);
          const reachPlan = await twice(wider, mine, far2, plan);
          // A local capture centred 150 kHz off a 200 kHz job: the wide box holds its centre.
          const rec = {id: 's', capabilities: {remote: false, push: false},
                       current: {center_hz: 100_150_000, bandwidth_hz: 2_000_000}};
          const wfm = {kind: 'wfm_demod', source: 's', centerHz: 100_000_000, bandwidthHz: 200_000};
          const dc = await step(() => ev(100_000_000, 150_000), wfm, rec);
          // The capture centre 6 kHz off an 8 kHz job (inside the band too, the boxes under
          // 50 kHz): the wide box holds it off its centre, so the band only.
          const local = (c) => ({id: 's', capabilities: {remote: false, push: false},
                                 current: {center_hz: c, bandwidth_hz: 2_000_000}});
          const dcNear = await step(() => ev(100_000_500, 6000), mine, local(100_006_000));
          // The capture centred on the job: the radio was tuned for it, measured whole.
          const dcOn = await step(() => ev(100_000_500, 6000), mine, local(100_000_000));
          const fallback = await step((bw) => (bw > 8000 ? noise : ev(100_000_500, 6000)), mine, far2);
          const fills = await step((bw) => (bw > 8000 ? noise : ev(100_000_000, 8000)), mine, far2);
          // A 5 kHz job on a 12.5 kHz plan channel, only the carrier line measured: the plan's
          // width on the first fit, on the wide path and on the DC-mask path alike.
          const five = {kind: 'fm_demod', source: 's', centerHz: 100_000_000, bandwidthHz: 5000};
          const line = () => ev(100_000_200, 600);
          const planWide = await step(line, five, far2, plan);
          const planDc = await step(line, five, local(100_004_000), plan);
          // A channel at the capture's edge (4 kHz inside it): capped, and the line says so.
          const edgeRec = {id: 's', capabilities: {remote: true, push: false},
                           current: {center_hz: 99_504_000, bandwidth_hz: 1_000_000}};
          const planEdge = await step(() => ev(100_000_000, 600), five, edgeRec, plan);
          // The job's source not known: the band only, and the plan cannot widen past it.
          const unknown = await step(line, five, null, plan);
          // A job on a second source, not the one shown: its record is found by id, so the box
          // is held to that source's capture (16 kHz here) and not twice the job.
          const shownRec = {...far2, id: 'a'};
          const kiwi = {id: 'b', capabilities: {remote: true, push: false},
                        current: {center_hz: 7_100_000, bandwidth_hz: 16_000}};
          const onB = {kind: 'am_demod', source: 'b', centerHz: 7_100_000, bandwidthHz: 10_000};
          const recB = m.sourceRecord('b', [shownRec, kiwi], shownRec);
          const recShown = m.sourceRecord('a', [], shownRec);
          const recNone = m.sourceRecord('c', [shownRec, kiwi], shownRec);
          const second = await step(() => ev(7_100_000, 4000), onB, recB);
          return {
            occupied: t(fit({bandwidthHz: 8000}), {bandwidthHz: 25000}, plan),
            carrier: t(fit({bandwidthHz: 600, label: 'carrier'}), {bandwidthHz: 25000}, plan),
            plan: t(fit({}), {bandwidthHz: 25000}, plan),
            planCapped: t(fit({}), {bandwidthHz: 8000, planCapHz: 16000}, plan),
            planUncapped: t(fit({}), {bandwidthHz: 8000, planCapHz: 10000}, plan),
            planBox: t(fit({}), {bandwidthHz: 8000}, plan),
            power: t(fit({}), {bandwidthHz: 25000}, none),
            capped: t(fit({power99Hz: 40000}), {bandwidthHz: 20000}, none),
            floored: t(fit({power99Hz: 1000}), {bandwidthHz: 20000, keptHz: 9000}, none),
            kept: t(fit({power99Hz: null}), {bandwidthHz: 25000, keptHz: 9000}, none),
            keptDefault: t(fit({power99Hz: undefined, label: 'unknown'}), {bandwidthHz: 40000}, none),
            fsk: t(fit({label: 'fsk'}), {bandwidthHz: 25000}, none),
            centreKept: t(fit({centerHz: 100_020_000, bandwidthHz: 8000, label: 'carrier'}),
                          {bandwidthHz: 8000, band: {centerHz: 100_000_000, bandwidthHz: 8000}},
                          none),
            ssb: m.fitTuning({kind: 'ssb_demod', sideband: 'usb'},
                             fit({dialHz: null}), {bandwidthHz: 6000}, plan),
            boxes: [m.fitBox({kind: 'fm_demod', centerHz: 1e8, bandwidthHz: 5000}, null),
                    m.fitBox({kind: 'fm_demod', centerHz: 1e8, bandwidthHz: 20000}, null),
                    m.fitBox({kind: 'wfm_demod', centerHz: 1e8, bandwidthHz: 163000}, null),
                    m.fitBox({kind: 'fm_demod', centerHz: 1e8, bandwidthHz: 20000},
                             {center_hz: 1e8 + 10000, bandwidth_hz: 48000}),
                    m.fitBox({kind: 'ssb_demod', centerHz: 1e8, bandwidthHz: 6000}, null)],
            held: held && {number: held.number, bw: held.bandwidthHz, ok: !!held.plan},
            heldNone, heldId: heldId && heldId.number, far, hasChan: !!chan,
            inside, bridged, reach, reachPlan, dc, dcNear, dcOn, fallback, fills,
            planWide, planDc, planEdge, unknown, second,
            recs: [recB && recB.id, recShown && recShown.id, recNone],
          };
        }"""
    )
    o = got["occupied"]
    assert (o["bandwidthHz"], o["rule"], o["centerHz"]) == (10000, "occupied", 477000700), o
    assert got["carrier"]["rule"] == "occupied" and got["carrier"]["bandwidthHz"] == 5000, got
    p = got["plan"]
    assert (p["bandwidthHz"], p["rule"], p["centerHz"]) == (12500, "plan p1 ch 9", 477000700), p
    # A plan's width (data) may pass the job's width, up to its cap; an occupied one may not.
    assert got["planCapped"]["bandwidthHz"] == 12500, got["planCapped"]
    assert got["planCapped"]["rule"] == "plan p1 ch 9", got["planCapped"]
    # A cap that cuts the plan's width is named (the box menu: the box drawn).
    pu = got["planUncapped"]
    assert (pu["bandwidthHz"], pu["rule"]) == (10000, "plan p1 ch 9, capped by the box"), pu
    pb = got["planBox"]
    assert (pb["bandwidthHz"], pb["rule"]) == (8000, "plan p1 ch 9, capped by the box"), pb
    pw = got["power"]
    assert (pw["bandwidthHz"], pw["rule"]) == (9000, "99 % power"), pw
    assert got["capped"]["bandwidthHz"] == 20000, got["capped"]
    # A 99 % width under the floor is only the carrier too: kept.
    fl = got["floored"]
    assert (fl["bandwidthHz"], fl["rule"]) == (9000, "kept"), fl
    assert (got["kept"]["bandwidthHz"], got["kept"]["rule"]) == (9000, "kept"), got["kept"]
    kd = got["keptDefault"]
    assert (kd["bandwidthHz"], kd["rule"]) == (40000, "kept"), kd
    assert got["fsk"]["rule"] == "99 % power", got["fsk"]
    # The centre never leaves the job's own band.
    assert got["centreKept"]["centerHz"] == 100_004_000, got["centreKept"]
    assert got["ssb"] == {"centerHz": 477000700 - 1500, "bandwidthHz": 6000, "rule": None}, got["ssb"]
    # Twice the job, within the capture, ssb its own.
    assert got["boxes"] == [10000, 40000, 326000, 28000, 6000], got["boxes"]
    # A plan in view holds a spot within half a channel of a centre; `none` holds nothing.
    assert got["hasChan"] and got["held"]["ok"] and got["held"]["bw"] > 0, got
    assert got["heldNone"] is None and got["heldId"] == got["held"]["number"], got
    assert got["far"] is None, got["far"]
    def tuned(r):
        return (r["calls"], r["centerHz"], r["bandwidthHz"], r["rule"])

    # A narrow signal inside the job: the wide box, the job's width caps it.
    assert tuned(got["inside"]) == ([16000], 100_000_500, 7500, "occupied"), got["inside"]
    # A run past the job's band (a bridged neighbour, a wider signal): kept, width and centre,
    # with no second measure, on the first fit and on the second.
    reach = "kept: the signal reaches past the job's band"
    assert tuned(got["bridged"]) == ([16000], 100_000_000, 8000, reach), got["bridged"]
    for n, r in enumerate(got["reach"]):
        assert tuned(r) == ([16000], 100_000_000, 8000, reach), (n, r)
    # ... and the plan rule still applies there (the second fit finds the run inside the
    # band the plan gave).
    one, two = got["reachPlan"]
    assert tuned(one) == ([16000], 100_000_000, 12500, "plan p1 ch 9"), one
    assert (two["centerHz"], two["bandwidthHz"]) == (100_000_000, 12500), two
    # The wide box would take in the DC mask where the band does not: the band only; the same
    # for a capture centre inside the job's band too, off its centre, under 50 kHz; a capture
    # centred on the job is measured whole, so the wide box.
    assert got["dc"]["calls"] == [200_000], got["dc"]
    assert got["dcNear"]["calls"] == [8000], got["dcNear"]
    assert got["dcOn"]["calls"] == [16000], got["dcOn"]
    # The wide box found nothing: the band is measured before giving up ...
    assert tuned(got["fallback"]) == ([16000, 8000], 100_000_500, 7500, "occupied"), got["fallback"]
    # ... and a run filling the band keeps it.
    assert tuned(got["fills"]) == ([16000, 8000], 100_000_000, 8000,
                                   "kept: the signal fills the band"), got["fills"]
    # The plan rule's cap is the capture, not the measured box: a 5 kHz job on a 12.5 kHz
    # channel takes the channel's width on the first fit, on the wide path and on the DC-mask
    # path; at the capture's edge it is cut to what the capture holds about the centre, and
    # the line says so; with the source not known the band only, and no widening.
    assert tuned(got["planWide"]) == ([10000], 100_000_200, 12500, "plan p1 ch 9"), got["planWide"]
    assert tuned(got["planDc"]) == ([5000], 100_000_200, 12500, "plan p1 ch 9"), got["planDc"]
    assert tuned(got["planEdge"]) == ([8000], 100_000_000, 8000,
                                      "plan p1 ch 9, capped by the capture"), got["planEdge"]
    assert tuned(got["unknown"]) == ([5000], 100_000_200, 5000,
                                     "plan p1 ch 9, capped by the job's band"), got["unknown"]
    # A job on another source than the one shown: its own record, its own capture's box.
    assert got["recs"] == ["b", "a", None], got["recs"]
    assert got["second"]["calls"] == [16000], got["second"]


def scenario_fit_twice_measures_the_same_wide_box(page, url, secret):
    # Fit to signal on a running demodulator twice: each fit measures a box of at least twice
    # the job's width (the job_start of its measure), not the width the last fit left, so the
    # second answer does not follow the first one down. The fixture's tone is narrow (no
    # fixture holds a wide FM signal), so the old walk cannot be told from the new by the
    # width alone: the widths are only required to agree within 40 %.
    cur, _ = show_retune(page, url, secret)
    job = start_job(url, secret, "fm_demod", "retune", cur, 20_000, deviation_hz=5000)
    boxes = []

    def spy(r):
        body = r.post_data or ""
        if '"job_start"' in body and '"measure"' in body:
            boxes.append(json.loads(body)["bandwidth_hz"])

    def fit_once(n):
        page.evaluate("window.zetaTest.poll()")
        ol = page.locator(f'#waterfall .outline[data-key="{job}"]')
        ol.click(button="right")
        with page.expect_request(is_op("job_retune")) as req:
            menu_click(page, "fit", "#ctx-outline")
        body = json.loads(req.value.post_data)
        wait_until(lambda: job_record(url, secret, job)["tuning"]["bandwidth_hz"]
                   == body["bandwidth_hz"], 5.0, f"fit {n} applied")
        return body["bandwidth_hz"]

    page.on("request", spy)
    try:
        before = job_record(url, secret, job)["tuning"]["bandwidth_hz"]
        w1 = fit_once(1)
        second = len(boxes)
        w2 = fit_once(2)
        assert len(boxes) > second >= 1, f"measure boxes {boxes}"
        assert boxes[0] >= 2 * before, f"first box {boxes[0]} for a {before} Hz job"
        assert boxes[second] >= 2 * w1, f"second box {boxes[second]}, job {w1} Hz"
        assert 5000 <= w2 <= w1, f"second width {w2} after {w1}"
        assert abs(w2 - w1) <= 0.4 * w1, f"fits {w1} then {w2} Hz"
    finally:
        page.remove_listener("request", spy)
        stop_job(url, secret, job)


def scenario_narrow_long_press_opens_the_outline_menu(page, url, secret):
    fresh_spectrum_jobs(url, secret)
    page.set_viewport_size(NARROW)
    login(page, url, secret)
    page.click('.src-tab[data-id="retune"]')
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    cur = current_capture(url, secret, "retune")["center_hz"]
    job = start_job(url, secret, "passthrough", "retune", cur, 10_000)
    try:
        page.evaluate("window.zetaTest.poll()")
        ol = page.locator(f'#waterfall .outline[data-key="{job}"]')
        expect(ol).to_have_count(1)
        expect(ol.locator(".outline-handle")).to_have_count(0)
        cx, cy = centre_of(page.locator(f'#waterfall .job-tag[data-job="{job}"]').bounding_box())
        page.mouse.move(cx, cy)
        page.mouse.down()
        page.wait_for_timeout(700)
        page.mouse.up()
        expect(page.locator("#ctx-outline")).to_be_visible()
        # A passthrough has no audio: its Next holds the band steps only, with no heading.
        seq = page.locator('#ctx-outline .ctx-sub[data-group="next"]').evaluate(NEXT_SEQ_JS)
        assert seq and not any(s.startswith("sep:") for s in seq), f"Next {seq}"
        page.keyboard.press("Escape")
        expect(page.locator("#ctx-outline")).to_be_hidden()
        # A tapped segment reads as the console tag does: the channel or the kind, the squelch
        # dot (one is put in here: this job has no squelch) and the centre, nothing else,
        # floated one rail width in.
        tag = page.locator(f'#rail .job-tag[data-job="{job}"]')
        page.evaluate("t => { t.classList.add('expanded');"
                      " const d = document.createElement('span'); d.className = 'dot closed';"
                      " t.prepend(d); }", tag.element_handle())
        expect(tag.locator(".short")).to_be_hidden()
        expect(tag.locator(".centre")).to_be_visible()
        named = page.evaluate("t => ['kind', 'channel'].filter(c =>"
                              " getComputedStyle(t.querySelector('.' + c)).display !== 'none')"
                              ".length", tag.element_handle())
        assert named == 1, f"{named} of kind and channel shown"
        dot = tag.locator(".dot").bounding_box()
        assert dot and dot["width"] >= 6 and dot["height"] >= 6, dot
        rail_x = page.locator("#rail").bounding_box()["x"]
        rail_w = page.evaluate("document.getElementById('rail').getBoundingClientRect().width")
        assert abs(tag.bounding_box()["x"] - rail_x - rail_w) < 1.5, (tag.bounding_box(), rail_x, rail_w)
    finally:
        stop_job(url, secret, job)


def scenario_follow_target_eases_on_a_capture_change(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    job, _, band = move_retune_capture(url, secret)
    try:
        page.wait_for_function("() => window.zetaTest.wf().easing", polling="raf", timeout=2_000)
        page.wait_for_function("() => !window.zetaTest.wf().easing", timeout=2_000)
        lo, hi = capture_of(url, secret)
        assert near((lo + hi) / 2, band, hi - lo), f"capture {lo}-{hi}, wanted {band}"
        v = page.evaluate(WF_STATE_JS)["view"]
        assert near(v["lo"], lo, hi - lo) and near(v["hi"], hi, hi - lo), \
            f"view {v} after easing, capture {lo}-{hi}"
    finally:
        stop_job(url, secret, job)


def scenario_follow_free_holds_the_view(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    run_cmd(page, "view set follow free")
    expect(view_line(page, "follow = free")).to_have_text("follow = free")
    before = page.evaluate(WF_STATE_JS)["view"]
    page.evaluate("window.__eased = false; setInterval(() => {"
                  " if (window.zetaTest.wf().easing) window.__eased = true; }, 10)")
    job, _, band = move_retune_capture(url, secret)
    try:
        # The fine layer follows the new capture; the view does not.
        page.wait_for_function(
            f"() => {{ const b = window.zetaTest.wf().band;"
            f" return !!b && Math.abs((b.lo + b.hi) / 2 - {band}) < 1000; }}", timeout=5_000)
        page.wait_for_timeout(2_000)
        after = page.evaluate(WF_STATE_JS)["view"]
        assert after == before, f"view moved under follow free: {before} -> {after}"
        assert page.evaluate("window.__eased") is False, "the view eased under follow free"
    finally:
        stop_job(url, secret, job)


# ---- graph view and audio (Task 10) --------------------------------------------------------
# Last: they open more websockets (the audio socket) and each stops the job it starts.

def job_row(page, job):
    """Force a jobs poll and return the job's row once it shows."""
    page.evaluate("window.zetaTest.poll()")
    row = page.locator(f'#jobs .job[data-id="{job}"]')
    expect(row).to_be_visible()
    return row


def open_graph(page, job):
    job_row(page, job).locator("button.graph").click()
    modal = page.locator("#graph")
    expect(modal).to_be_visible()
    return modal


def stream_of(url, secret, job, kind):
    for s in http_json(url, secret, "/streams"):
        if s["kind"] == kind and s["provenance"].get("job") == job:
            return s["id"]
    return None


def scenario_graph_headline(page, url, secret):
    select_source(page, url, secret, "tone")
    cur = current_capture(url, secret, "tone")["center_hz"]
    job = start_job(url, secret, "fm_demod", "tone", cur, 12_500, deviation_hz=5000)
    try:
        open_graph(page, job)
        node = page.locator('#graph svg .graph-node[data-kind="channel"]')
        expect(node.locator("text.graph-node-headline")).to_contain_text("center_hz")
        expect(node.locator("text.graph-node-headline")).to_contain_text(str(cur))
        rx = page.evaluate("el => el.querySelector('rect').getAttribute('rx')",
                           node.element_handle())
        assert rx not in (None, "0"), rx
    finally:
        page.keyboard.press("Escape")
        stop_job(url, secret, job)


def scenario_graph_view_renders_nodes(page, url, secret):
    select_source(page, url, secret, "aprs")
    job = start_job(url, secret, "aprs_decode", "aprs", 144_800_000, 12_500)
    try:
        modal = open_graph(page, job)
        nodes = modal.locator("svg .graph-node")
        page.wait_for_function(
            "() => document.querySelectorAll('#graph svg .graph-node').length >= 3")
        edges = modal.locator("svg .graph-edge")
        assert edges.count() >= 2, f"{edges.count()} edges"
        kinds = [nodes.nth(i).get_attribute("data-kind") for i in range(nodes.count())]
        assert "channel" in kinds, f"node kinds {kinds}"
        # Every edge is labelled with its stream kind.
        labels = modal.locator("svg .graph-edge text").all_text_contents()
        assert sorted(labels) == ["audio", "iq"], f"edge labels {labels}"
        # Columns follow the edges: channel left of nbfm_demod left of aprs_decode.
        xs = page.evaluate("""() => Object.fromEntries([...document.querySelectorAll(
            '#graph svg .graph-node')].map((g) => [g.dataset.kind,
            g.querySelector('rect').x.baseVal.value]))""")
        assert xs["channel"] < xs["nbfm_demod"] < xs["aprs_decode"], f"columns {xs}"
        if os.environ.get("ZETA_UI_SHOTS"):
            modal.locator('svg .graph-node[data-kind="channel"]').click()
            page.screenshot(path=os.path.join(os.environ["ZETA_UI_SHOTS"], "graph.png"))
        page.keyboard.press("Escape")
        expect(modal).to_be_hidden()
    finally:
        stop_job(url, secret, job)


def scenario_graph_edit_puts(page, url, secret):
    select_source(page, url, secret, "aprs")
    job = start_job(url, secret, "aprs_decode", "aprs", 144_800_000, 12_500)
    try:
        before = stream_of(url, secret, job, "audio")
        assert before, "no audio stream for the aprs_decode job"
        modal = open_graph(page, job)
        modal.locator('svg .graph-node[data-kind="channel"]').click()
        params = modal.locator("#graph-params")
        expect(params).to_be_visible()
        current = json.loads(params.input_value())
        assert "out_rate_hz" in current, f"channel params {current}"
        # A rejected edit shows the node's corrective message in the modal.
        params.fill(json.dumps({**current, "out_rate_hz": "x"}))
        modal.locator("#graph-apply").click()
        expect(modal.locator(".graph-error")).to_contain_text("integer")
        params.fill("{")
        modal.locator("#graph-apply").click()
        expect(modal.locator(".graph-error")).to_contain_text("not valid JSON")
        # A good one (a real change: bandwidth 12500 -> 12000) is put, restarts the job (new
        # stream ids) and re-renders.
        assert current.get("bandwidth_hz") == 12_500, f"channel params {current}"
        params.fill(json.dumps({**current, "bandwidth_hz": 12_000}, indent=2))
        modal.locator("#graph-apply").click()
        expect(modal.locator(".graph-status")).to_contain_text("applied")
        expect(modal.locator(".graph-error")).to_have_text("")
        expect(modal.locator("svg .graph-node")).to_have_count(3)
        graph = http_json(url, secret, "/op", {"op": "graph_get", "job": job})["value"]
        channel = [n for n in graph["nodes"] if n["kind"] == "channel"]
        assert channel and channel[0]["params"]["bandwidth_hz"] == 12_000, f"graph {graph}"
        after = stream_of(url, secret, job, "audio")
        assert after and after != before, f"audio stream {before} -> {after}: job not restarted"
        ok = page.locator("#transcript .line.op", has_text=re.compile(r"^graph_put .*→ ok"))
        expect(ok).to_have_count(1)
        page.keyboard.press("Escape")
        expect(modal).to_be_hidden()
    finally:
        stop_job(url, secret, job)


def ws_connections(url, secret):
    return http_json(url, secret, "/health")["ws_connections"]


def stable_ws_connections(url, secret, within_s=5.0, samples=5):
    """`ws_connections` read until `samples` consecutive reads 0.2 s apart agree (sockets
    of earlier contexts may still be closing), or `within_s` passes; the last reads."""
    deadline = time.monotonic() + within_s
    reads = []
    while True:
        reads = (reads + [ws_connections(url, secret)])[-samples:]
        if (len(reads) == samples and len(set(reads)) == 1) or time.monotonic() > deadline:
            return reads
        time.sleep(0.2)


def scenario_audio_play_opens_binary_socket(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_job(url, secret, "fm_demod", "tone", 100_000_000, 10_000, deviation_hz=5000)
    try:
        row = job_row(page, job)
        play = row.locator("button.play")
        expect(play).to_have_text("▶")
        page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)
        # Sockets of earlier contexts may still be closing: compare settled counts.
        idle = stable_ws_connections(url, secret)[-1]
        play.click()
        page.wait_for_function(
            "() => window.zetaAudio && window.zetaAudio.framesPlayed > 0", timeout=3_000)
        playing = stable_ws_connections(url, secret)[-1]
        assert playing >= 2 and playing > idle, f"ws_connections {idle} -> {playing}"
        # The ▶ survives the 2 s jobs re-render as ■ while playing.
        page.evaluate("window.zetaTest.poll()")
        expect(row.locator("button.play")).to_have_text("■")
        row.locator("button.play").click()
        expect(row.locator("button.play")).to_have_text("▶")
        after = stable_ws_connections(url, secret)
        assert after[-1] < playing, f"audio socket still open after ■: {playing} -> {after}"
        assert page.evaluate("window.zetaAudio.playing") is None, "still playing after ■"
    finally:
        stop_job(url, secret, job)


def scenario_fm_demod_does_not_poll_streams(page, url, secret):
    # An fm_demod job's event stream (its squelch events) is looked up once and watched, not
    # looked up on every poll.
    select_source(page, url, secret, "tone")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)
    page.wait_for_timeout(500)
    seen = []
    page.on("request", lambda r: seen.append(r.url)
            if r.method == "GET" and r.url.split("?")[0].endswith("/streams") else None)
    job = start_job(url, secret, "fm_demod", "tone", 100_000_000, 10_000, deviation_hz=5000)
    try:
        job_row(page, job)
        page.wait_for_timeout(6_000)
        assert len(seen) <= 3, f"{len(seen)} GET /streams in 6 s: {seen}"
    finally:
        stop_job(url, secret, job)


def frames_in(url, secret, stream, within_ms, max_frames=5):
    """The frames `stream_tail` returns from `stream` within `within_ms`."""
    r = http_json(url, secret, "/op", {"op": "stream_tail", "stream": stream,
                                       "max_frames": max_frames, "timeout_ms": within_ms})
    return r["value"]["frames"]


def scenario_quiet_channel_row_is_tagged_squelch(page, url, secret):
    # Inside the tone recording (99.976-100.024 MHz) but off the tone: the squelch closes, the
    # row is tagged and the audio stream is silent. On the tone: open, untagged, audio flows.
    # The page opens only after the quiet job's single `open: false` event: the tag comes
    # from the gate latched in its job_context, not the (missed) live event.
    quiet = start_job(url, secret, "fm_demod", "tone", 100_015_000, 12_500)
    loud = None
    try:
        loud = start_job(url, secret, "fm_demod", "tone", 100_000_000, 12_500)
        deadline = time.monotonic() + 5.0
        while True:
            ctx = http_json(url, secret, "/op", {"op": "job_context", "job": quiet})["value"]
            if (ctx.get("squelch") or {}).get("open") is False:
                break
            assert time.monotonic() < deadline, f"no latched squelch in {ctx}"
            time.sleep(0.1)
        select_source(page, url, secret, "tone")
        page.evaluate("window.zetaTest.poll()")
        tag = job_row(page, quiet).locator(".kind .tag.squelch")
        expect(tag).to_be_visible(timeout=3_000)
        expect(tag).to_have_text("squelch")
        assert "closed" in (tag.get_attribute("title") or ""), tag.get_attribute("title")
        audio = stream_of(url, secret, quiet, "audio")
        assert audio, "no audio stream for the quiet fm_demod job"
        got = frames_in(url, secret, audio, 1_000)
        assert got == [], f"{len(got)} audio frames from a squelched channel"
        audio = stream_of(url, secret, loud, "audio")
        assert audio, "no audio stream for the fm_demod job on the tone"
        assert len(frames_in(url, secret, audio, 1_000, max_frames=2)) == 2, \
            "no audio from the fm_demod job on the tone"
        expect(job_row(page, loud).locator(".tag.squelch")).to_have_count(0)
        # The squelch events are not decoded events: neither row counts them.
        for j in (quiet, loud):
            expect(job_row(page, j).locator(".events")).to_have_text("")
    finally:
        for j in (loud, quiet):
            if j:
                stop_job(url, secret, j)


def scenario_every_job_on_the_source_is_watched(page, url, secret):
    # Six measure jobs and four fm_demods on tone: every row counts or is tagged, no row
    # says "not watched", and the page holds ops + waterfall + feed + the replay feed (plan 44)
    # = 4 sockets throughout.
    select_source(page, url, secret, "tone")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)
    jobs = []
    try:
        for i in range(6):
            jobs.append(start_job(url, secret, "measure", "tone", 100_000_000, 10_000 + 100 * i))
        for i in range(4):
            jobs.append(start_job(url, secret, "fm_demod", "tone", 100_015_000, 12_500 + 100 * i))
        page.evaluate("window.zetaTest.poll()")
        # The page's own (elastic) spectrum job is listed too.
        expect(page.locator('#jobs .job[data-state="running"]').filter(
            has_not_text="spectrum")).to_have_count(10)
        for j in jobs[:6]:
            cell = page.locator(f'#jobs .job[data-id="{j}"] .events')
            expect(cell).not_to_have_text("—")
            page.wait_for_function(
                "(id) => { const e = document.querySelector(`#jobs .job[data-id=\"${id}\"] .events`);"
                " return !!e && parseInt(e.textContent, 10) > 0; }", arg=j, timeout=5_000)
        for j in jobs[6:]:
            expect(job_row(page, j).locator(".kind .tag.squelch")).to_be_visible(timeout=5_000)
        expect(page.locator('#jobs .job .events[title^="not watched"]')).to_have_count(0)
        counts = stable_ws_connections(url, secret)
        assert max(counts) <= 4, f"ws_connections {counts}"
    finally:
        for j in jobs:
            stop_job(url, secret, j)


def scenario_frame_before_poll_is_drawn_after_it(page, url, secret):
    # A measure job started between polls publishes its first event before the page knows
    # the job: the frame is held and counted once the poll lands, not lost.
    select_source(page, url, secret, "tone")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)
    page.evaluate("window.zetaTest.pausePolling(true)")
    job = None
    try:
        job = start_job(url, secret, "measure", "tone", 100_000_000, 10_000)
        # The first measure event lands within about a second; wait for two.
        page.wait_for_timeout(2_500)
        assert page.evaluate("window.zetaTest.pendingFrames()") >= 1
        # A poll that started before the job did lands: the frame survives it.
        page.evaluate("window.zetaTest.staleSync()")
        assert page.evaluate("window.zetaTest.pendingFrames()") >= 1
        page.evaluate("window.zetaTest.pausePolling(false)")
        page.evaluate("window.zetaTest.poll()")
        page.wait_for_function(
            "(id) => { const e = document.querySelector(`#jobs .job[data-id=\"${id}\"] .events`);"
            " return !!e && parseInt(e.textContent, 10) >= 1; }", arg=job, timeout=5_000)
        assert page.evaluate("window.zetaTest.pendingFrames()") == 0
    finally:
        page.evaluate("window.zetaTest.pausePolling(false)")
        if job:
            stop_job(url, secret, job)


MAX_WS = 64  # zeta-ws Limits::default().max_ws

HOG_JS = """async ([n, id, proto]) => {
  window.hog = [];
  const opened = [];
  for (let i = 0; i < n; i++) {
    const ws = new WebSocket(location.origin.replace(/^http/, 'ws') + '/stream/' + id,
                             ['zeta', proto]);
    window.hog.push(ws);
    opened.push(new Promise((ok) => { ws.onopen = () => ok(true); ws.onclose = () => ok(false); }));
  }
  return (await Promise.all(opened)).filter(Boolean).length;
}"""


def scenario_ws_busy_is_noted_once(page, url, secret):
    # With every stream slot taken (by another page), the shown source's feed is refused with
    # 503: one error line in the transcript, and the feed opens once a slot frees. The feed is
    # held back over the switch (zetaTest.hideFeeds) and let go once the pool is full: a
    # switch frees the old source's sockets first, so it would take a freed slot.
    select_source(page, url, secret, "tone")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)
    page.evaluate("window.zetaTest.hideFeeds(true)")
    page.click('.src-tab[data-id="retune"]')
    expect(page.locator('.src-tab[data-id="retune"]')).to_have_attribute("aria-selected", "true")
    ops = [s for s in http_json(url, secret, "/streams")
           if s["provenance"]["source"] == "node" and s["provenance"]["job"] is None][0]["id"]
    proto = "zeta.bearer." + base64.urlsafe_b64encode(secret.encode()).decode().rstrip("=")
    hog = page.context.new_page()
    try:
        hog.goto(url + "/ui/")
        # ops + waterfall + the replay feed here, no feed yet; plus whatever the hog page
        # holds.
        free = MAX_WS - stable_ws_connections(url, secret)[-1]
        assert hog.evaluate(HOG_JS, [free, ops, proto]) == free, "hog sockets did not open"
        page.evaluate("window.zetaTest.hideFeeds(false)")
        page.evaluate("window.zetaTest.poll()")
        busy = page.locator("#transcript .line.note.error", has_text="out of stream slots")
        expect(busy).to_have_count(1)
        # Retries keep the normal backoff and are not noted again.
        page.wait_for_timeout(3_000)
        expect(busy).to_have_count(1)
        expect(busy.locator(".count")).to_have_text("")
        hog.evaluate("window.hog.forEach((ws) => ws.close())")
        # ops + waterfall + the replay feed + the feed, once the hog's sockets are gone and
        # the backoff (at most 8 s) has run out.
        deadline = time.monotonic() + 15.0
        counts = []
        while time.monotonic() < deadline:
            counts = stable_ws_connections(url, secret)
            if counts[-1] == 4 and len(set(counts)) == 1:
                break
        assert counts and counts[-1] == 4, f"the refused feed never opened: {counts}"
    finally:
        hog.close()


def scenario_squelch_dots_are_not_starved_by_squelch_off_demods(page, url, secret):
    # Five fm_demods with their squelch off answer job_context with no gate; they must not
    # hold the seed slots (SEED_IN_FLIGHT, 4) poll after poll: the normal fm_demod started
    # last is tagged within a few seconds.
    jobs = []
    try:
        for i in range(5):
            j = start_job(url, secret, "fm_demod", "tone", 100_015_000, 13_000 + 100 * i)
            jobs.append(j)
            graph = http_json(url, secret, "/op", {"op": "graph_get", "job": j})["value"]
            demod = [n for n in graph["nodes"] if n["kind"] == "nbfm_demod"]
            assert len(demod) == 1, f"fm_demod graph {graph}"
            demod[0]["params"]["squelch"] = False
            http_json(url, secret, "/op", {"op": "graph_put", "job": j, "graph": graph})
        last = start_job(url, secret, "fm_demod", "tone", 100_015_000, 12_500)
        jobs.append(last)
        select_source(page, url, secret, "tone")
        page.evaluate("window.zetaTest.poll()")
        expect(job_row(page, last).locator(".kind .tag.squelch")).to_be_visible(timeout=5_000)
    finally:
        for j in jobs:
            stop_job(url, secret, j)


def scenario_no_feed_is_noted_once(page, url, secret):
    # A node without a feed for the shown source (an older node; stubbed here with
    # zetaTest.hideFeeds) is noted once; the outlines still draw, and once the feed is listed
    # the next sync opens it (no second note) and the page learns the job's squelch gate.
    select_source(page, url, secret, "tone")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)
    page.evaluate("window.zetaTest.hideFeeds(true)")
    page.click('.src-tab[data-id="retune"]')
    expect(page.locator('.src-tab[data-id="retune"]')).to_have_attribute("aria-selected", "true")
    note = page.locator("#transcript .line.note.error",
                        has_text="no event feed for retune; job events are not shown")
    expect(note).to_have_count(1)
    job = None
    try:
        job = start_job(url, secret, "fm_demod", "retune", 250_015_000, 12_500)
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f'#waterfall .outline[data-key="{job}"]')).to_be_visible()
        page.evaluate("window.zetaTest.poll()")
        page.wait_for_timeout(500)
        expect(note).to_have_count(1)
        page.evaluate("window.zetaTest.hideFeeds(false)")
        page.evaluate("window.zetaTest.poll()")
        page.evaluate("window.zetaTest.poll()")
        # The tag shows only while the gate is closed, and whether the recording holds a signal
        # in this band depends on where earlier scenarios left the source: the page knowing the
        # gate is the proof the feed was opened and the job seeded.
        page.wait_for_function(
            f"() => window.zetaTest.squelchJobs().includes('{job}')", timeout=5_000)
        expect(note).to_have_count(1)
    finally:
        if job:
            stop_job(url, secret, job)


def scenario_ssb_entry_tunes_the_dial(page, url, secret):
    # Ruling R6: SSB (USB) tunes the carrier 1.5 kHz below the selection's centre, 6 kHz wide,
    # and the footer shows that dial frequency while the entry is focused.
    open_menu_on_tone(page, url, secret)
    footer = page.locator("#ctx-footer").text_content()
    centre = int(re.search(r"center_hz=(\d+)", footer).group(1))
    menu_item(page, "ssb_usb").focus()
    expect(page.locator("#ctx-footer")).to_contain_text(
        f"center_hz={centre - 1500} bandwidth_hz=6000 sideband=usb")
    menu_item(page, "ssb_lsb").focus()
    expect(page.locator("#ctx-footer")).to_contain_text(
        f"center_hz={centre + 1500} bandwidth_hz=6000 sideband=lsb")
    menu_click(page, "ssb_usb")
    jobs = []
    try:
        # The fit moves the dial only: the band stays the entry's 6000 Hz (a 3000 Hz band
        # about the dial would cut the voice above 1.5 kHz).
        expect(page.locator("#transcript .line.op", has_text=re.compile(
            r"^job_start kind=ssb_demod source=tone center_hz=\d+ "
            r"bandwidth_hz=6000 sideband=usb → job ")).first).to_be_visible()
        jobs = [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
                if j["kind"] == "ssb_demod" and j["source"] == "tone"
                and j["state"]["status"] == "running"]
        assert len(jobs) == 1, f"ssb_demod jobs on tone: {jobs}"
        assert jobs[0]["tuning"]["bandwidth_hz"] == 6000, f"ssb_demod tuning {jobs[0]}"
        expect(job_row(page, jobs[0]["id"]).locator("button.play")).to_have_text("▶")
    finally:
        for j in jobs:
            stop_job(url, secret, j["id"])


TRANSCRIBE_ENTRIES = [
    ("fm_transcribe", "NBFM voice"),
    ("wfm_transcribe", "FM broadcast"),
    ("am_transcribe", "AM"),
    ("ssb_usb_transcribe", "SSB (USB)"),
    ("ssb_lsb_transcribe", "SSB (LSB)"),
]

# Every `data-action` the two menus had before they were drawn from one table (actions.js).
MENU_ACTION_IDS = [
    "choice_start", "classify", "capture", "identify", "watch", "decode_across", "aprs_decode", "pocsag_decode",
    "rds_decode", "adsb_decode", "acars_decode", "video", "fm_demod", "wfm_demod", "am_demod",
    "ssb_usb", "ssb_lsb", "wfm_transcribe", "fm_transcribe", "am_transcribe",
    "ssb_usb_transcribe", "ssb_lsb_transcribe", "measure", "plan", "set", "scan", "iq_read",
    "ask", "fit", "w2500", "w5000", "w6250", "w12500", "w25000", "denoise", "stereo", "mute",
    "send_to", "packets", "stop", "replay", "replay_elsewhere",
]


def scenario_menu_entry_table_is_whole(page, url, secret):
    # actions.js, imported on the page: every entry has a group on each surface it is offered
    # on and at least one surface, the ids are unique, and every old id is still there.
    login(page, url, secret)
    got = page.evaluate(
        """async () => {
          const a = await import('./actions.js');
          return a.ACTIONS.map((e) => ({
            id: e.id,
            on: e.on,
            groups: e.on.map((s) => a.groupOf(e, s)),
            known: e.on.map((s) => (a.GROUPS[s] || []).some((g) => g.id === a.groupOf(e, s))),
          }));
        }""")
    ids = [e["id"] for e in got]
    assert len(ids) == len(set(ids)), f"duplicate ids {ids}"
    missing = [i for i in MENU_ACTION_IDS if i not in ids]
    assert not missing, f"ids gone from the table: {missing}"
    for e in got:
        assert e["on"] and set(e["on"]) <= {"box", "job", "capture"}, f"surfaces {e}"
        assert all(isinstance(g, str) and g for g in e["groups"]), f"groups {e}"
        assert all(e["known"]), f"groups not in GROUPS {e}"
    # The capture surface (Explore's Send to, plan 44): its two entries only; `replay` stands
    # once per ready row that fits the recording (by name), plain with one ready handler and
    # no packets, else a submenu of the policy, every handler (a not ready one greyed with its
    # reason) and each packet-giving one `with packets`; the rest under `replay_elsewhere`,
    # greyed with why.
    assert sorted(e["id"] for e in got if "capture" in e["on"]) == ["replay", "replay_elsewhere"]
    assert all(e["on"] == ["capture"] for e in got if "capture" in e["on"]), got
    drawn = page.evaluate(
        """async () => {
          const a = await import('./actions.js');
          const h = (id, outputs = ['event'], state = 'ready') =>
            ({id, name: id.toUpperCase(), state, reason: state === 'ready' ? null : 'gone', outputs});
          const row = (id, name, band, handlers) =>
            ({id, name, state: 'ready', band, handlers, handler: handlers[0].id});
          const rows = [
            row('one', 'Zulu', {bandwidth_hz: 10000}, [h('builtin')]),
            row('two', 'Alpha', {bandwidth_hz: 12500, range_hz: [100e6, 200e6]},
                [h('builtin', ['event', 'packet'])]),
            row('three', 'Mike', {bandwidth_hz: 5000}, [h('builtin'), h('x'), h('y', [], 'unavailable')]),
            row('wide', 'Wide', {bandwidth_hz: 2e6, min_hz: 1e6}, [h('builtin')]),
            row('far', 'Far', {bandwidth_hz: 5000, range_hz: [[1e9, 1.1e9], [2e9, 2.1e9]]}, [h('builtin')]),
            {...row('off', 'Off', {bandwidth_hz: 5000}, [h('builtin', [], 'unavailable')]),
             state: 'unavailable', handler: null},
          ];
          const ctx = {host: null, capture: {id: 'c'}, rows,
                       sel: {centerHz: 144.8e6, bandwidthHz: 12500}};
          return a.offered('capture', ctx).map((e) => {
            const sub = a.subOf(e, {...ctx, surface: 'capture'});
            return [e.id, e.mode ?? null, e.label,
                    sub && sub.map((x) => [x.key, x.label, x.data?.handler ?? null,
                                           x.data?.packets ?? null, !!x.disabled, x.title ?? null])];
          });
        }""")
    assert drawn == [
        ["replay", "two", "Alpha", [
            ["policy", "BUILTIN (policy)", None, None, False, None],
            ["builtin", "BUILTIN", "builtin", None, False, None],
            ["builtin:packets", "BUILTIN with packets", "builtin", "1", False, None]]],
        ["replay", "three", "Mike", [
            ["policy", "BUILTIN (policy)", None, None, False, None],
            ["builtin", "BUILTIN", "builtin", None, False, None],
            ["x", "X", "x", None, False, None],
            ["y", "Y", "y", None, True, "gone"]]],
        ["replay", "one", "Zulu", None],
        ["replay_elsewhere", None, "elsewhere", [
            ["far", "Far", None, None, True,
             "works 1000.0000–1100.0000, 2000.0000–2100.0000 MHz"],
            ["wide", "Wide", None, None, True, "needs 1000.0 kHz, the recording is 12.5 kHz"]]],
    ], drawn


# The first level of an open menu: [action, or "group:<id>" for a group's opener] of each
# shown `.ctx-item` outside the submenu panels.
FIRST_LEVEL_JS = """(root) => [...root.querySelectorAll('.ctx-item')]
  .filter((e) => !e.closest('.ctx-sub') && e.closest('[hidden]') === null)
  .map((e) => e.dataset.action || 'group:' + e.dataset.group)"""


def focused_key(page):
    """The data-action (or `group:<id>`) of the focused element, or None."""
    return page.evaluate("""() => { const e = document.activeElement;
        return e && e.classList.contains('ctx-item')
          ? (e.dataset.action || 'group:' + e.dataset.group) : null; }""")


def scenario_box_menu_groups_open_by_hover_click_and_keys(page, url, secret):
    # The box menu's first level is short (at most 8 lines on the default box): the choice entry
    # (shown from the opening, pending until its choose answers), What is this?, the groups in
    # their order, Send to agent. A group opens as a submenu at its side on the
    # pointer reaching it, on a click, and by keyboard (the arrow towards the inline end or
    # Enter; Escape or the other arrow closes one level); its entries carry no `Decode ›` or
    # `Transcribe ›` prefix, the Transcribe twins under their own heading.
    menu = open_menu_on_tone(page, url, secret)
    still_menu(menu)
    first = menu.evaluate(FIRST_LEVEL_JS)
    assert len(first) <= 8, f"first level {first}"
    assert first[:2] == ["choice_start", "classify"] and first[-1] == "ask", f"first level {first}"
    order = ["group:listen", "group:decode", "group:measure", "group:plans", "group:capture"]
    groups = [g for g in first if g.startswith("group:")]
    assert groups == [g for g in order if g in groups] and "group:listen" in groups, first
    labels = menu.locator(".ctx-sub .ctx-item").all_text_contents()
    assert labels and not [x for x in labels if "›" in x and not x.startswith("Start plan")], \
        f"prefixed entries {labels}"
    listen = menu.locator('.ctx-sub[data-group="listen"]')
    expect(listen.locator(".ctx-sep")).to_have_text("Transcribe")
    # Hover: the panel stands at the menu's inline end (the right, ltr); another first-level
    # entry under the pointer closes it.
    expect(listen).to_be_hidden()
    page.evaluate("() => { const m = document.getElementById('ctx'); m.style.left = '100px';"
                  " m.style.top = '120px'; }")
    menu.locator('.ctx-item[data-group="listen"]').hover()
    expect(listen).to_be_visible()
    m, sb = menu.bounding_box(), listen.bounding_box()
    assert sb["x"] >= m["x"] + m["width"] - 2, f"submenu {sb} not right of the menu {m}"
    menu.locator('.ctx-item[data-action="classify"]').hover()
    expect(listen).to_be_hidden()
    # Click: opens and focuses the group's first entry.
    measure = menu.locator('.ctx-sub[data-group="measure"]')
    menu.locator('.ctx-item[data-group="measure"]').click()
    expect(measure).to_be_visible()
    assert focused_key(page) == "identify", focused_key(page)
    # Keyboard: Escape closes one level (back on the opener), the arrows move and open.
    page.mouse.move(2, 2)
    page.keyboard.press("Escape")
    expect(measure).to_be_hidden()
    expect(menu).to_be_visible()
    assert focused_key(page) == "group:measure", focused_key(page)
    page.keyboard.press("ArrowRight")
    expect(measure).to_be_visible()
    assert focused_key(page) == "identify", focused_key(page)
    page.keyboard.press("ArrowDown")
    assert focused_key(page) == "watch", focused_key(page)
    page.keyboard.press("ArrowLeft")
    expect(measure).to_be_hidden()
    assert focused_key(page) == "group:measure", focused_key(page)
    page.keyboard.press("ArrowUp")
    up = focused_key(page)
    assert up == first[first.index("group:measure") - 1], f"ArrowUp to {up} in {first}"
    # The choice settled first, so the Listen group's order is its last.
    entry = page.locator('#ctx > .ctx-item[data-action="choice_start"]')
    expect(entry).not_to_have_class(re.compile("revising"), timeout=20_000)
    menu.locator('.ctx-item[data-group="listen"]').focus()
    page.keyboard.press("Enter")
    expect(listen).to_be_visible()
    # Its first entry: the demodulator the choice entry names leads the group (on the tone's
    # channel the test register expects FM data and AM voice, so a carrier answers am_demod);
    # with no demodulator named, the table's first.
    text = entry.text_content() or ""
    named = re.match(r"^Start (\w+) here: ", text)
    kind = named.group(1) if named else None
    if kind == "ssb_demod":
        want = "ssb_lsb" if ", LSB" in text else "ssb_usb"
    else:
        want = kind if kind in ("fm_demod", "wfm_demod", "am_demod") else "fm_demod"
    lead = listen.locator(".ctx-item").first.get_attribute("data-action")
    assert lead == want and focused_key(page) == lead, \
        (lead, want, text, focused_key(page))
    page.keyboard.press("Escape")
    page.keyboard.press("Escape")
    expect(menu).to_be_hidden()


def mode_rows(url, secret):
    """modes_list's rows, by id."""
    r = http_json(url, secret, "/op", {"op": "modes_list", "family": None, "state": None})
    return {m["id"]: m for m in r["value"]["modes"]}


def in_ranges(row, lo, hi):
    """Whether lo..hi Hz meets one of a modes_list row's ranges (none: anywhere)."""
    r = row["band"].get("range_hz")
    if not r:
        return True
    spans = [r] if isinstance(r[0], (int, float)) else r
    return any(lo <= b and hi >= a for a, b in spans)


def box_of(page):
    """(center_hz, bandwidth_hz) of the open box menu's footer."""
    footer = page.locator("#ctx-footer").text_content()
    m = re.search(r"center_hz=(\d+) bandwidth_hz=(\d+)", footer)
    assert m, f"footer {footer!r}"
    return int(m.group(1)), int(m.group(2))


def close_menu(page, menu="#ctx"):
    """Escape, once per open level, until `menu` is hidden."""
    for _ in range(4):
        if not page.locator(menu).is_visible():
            break
        page.keyboard.press("Escape")
    expect(page.locator(menu)).to_be_hidden()


def drag_hz(page, hz, view_hz):
    """drag_menu over about `hz` about the middle of a view `view_hz` wide."""
    f = min(1.0, hz / view_hz)
    return drag_menu(page, 0.5 - f / 2, 0.5 + f / 2)


# Where `action` stands in the open box menu: "first" (the first level), "near" (in its group's
# submenu before the `elsewhere` heading), "elsewhere" (after it), or null (absent).
MENU_SIDE_JS = """(a) => {
  const root = document.getElementById('ctx');
  const item = root.querySelector(`.ctx-item[data-action="${a}"]`);
  if (!item) return null;
  const panel = item.closest('.ctx-sub');
  if (!panel) return 'first';
  const sep = [...panel.querySelectorAll('.ctx-sep')].find((x) => x.textContent === 'elsewhere');
  return sep && (sep.compareDocumentPosition(item) & Node.DOCUMENT_POSITION_FOLLOWING)
    ? 'elsewhere' : 'near';
}"""


def menu_side(page, action):
    return page.evaluate(MENU_SIDE_JS, action)


def scenario_box_menu_offers_only_what_fits(page, url, secret):
    # Every decoder is offered; one whose modes_list row says the box is not where it fits
    # (the width it asks for under the row's narrowest, or the box outside the row's ranges)
    # stands after the Decode submenu's `elsewhere` heading, fully usable. The widths and bands
    # come from the row and the sources.
    row = mode_rows(url, secret)["aprs_decode"]
    need = row["band"].get("min_hz") or row["band"]["bandwidth_hz"]
    select_source(page, url, secret, "aprs")
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.0, 1.0)
    view_hz = box_of(page)[1]
    close_menu(page)
    drag_hz(page, need * 0.6, view_hz)
    c, bw = box_of(page)
    assert bw < need and in_ranges(row, c - bw / 2, c + bw / 2), f"narrow box {c} {bw}"
    wait_until(lambda: menu_side(page, "aprs_decode") == "elsewhere", 5.0, "APRS elsewhere")
    close_menu(page)
    # Two made-up entries the data puts elsewhere, added to the page's own table: one in a
    # group of its own (its heading stands first: the word, no rule), one in a direct group
    # (drawn in the first level under the heading, not dropped).
    page.evaluate("""async () => { const a = await import('./actions.js');
        a.GROUPS.box.splice(a.GROUPS.box.findIndex((g) => g.id === 'agent'), 0,
                            {id: 'probe', label: 'Probe'});
        const far = (id, group) => ({id, label: id, group, on: ['box'], elsewhere: () => true,
                                     run: () => {}});
        a.ACTIONS.push(far('probe_far', 'probe'), far('probe_direct', 'agent')); }""")
    drag_hz(page, need * 0.6, view_hz)
    first = page.evaluate("""() => [...document.getElementById('ctx').children]
        .filter((e) => !e.classList.contains('ctx-sub') && e.id !== 'ctx-footer')
        .map((e) => e.classList.contains('ctx-sep') ? 'sep:' + e.textContent
                                                     : e.dataset.action || 'group:' + e.dataset.group)""")
    assert first[-3:] == ["ask", "sep:elsewhere", "probe_direct"], f"first level {first}"
    probe = page.locator('#ctx .ctx-sub[data-group="probe"]').evaluate(
        """(p) => { const s = p.firstElementChild;
          return [s.className, s.textContent, getComputedStyle(s).borderTopStyle,
                  p.children.length]; }""")
    assert probe == ["ctx-sep", "elsewhere", "none", 2], f"probe panel {probe}"
    decode = page.locator('#ctx .ctx-sub[data-group="decode"]').evaluate(
        """(p) => [...p.children].filter((e) => e.classList.contains('ctx-sep'))
          .map((s) => [s.previousElementSibling !== null, getComputedStyle(s).borderTopStyle])""")
    assert all((style != "none") == preceded for preceded, style in decode), f"decode {decode}"
    page.evaluate("""async () => { const a = await import('./actions.js');
        a.GROUPS.box.splice(a.GROUPS.box.findIndex((g) => g.id === 'probe'), 1);
        for (const id of ['probe_far', 'probe_direct']) {
          a.ACTIONS.splice(a.ACTIONS.findIndex((e) => e.id === id), 1);
        } }""")
    close_menu(page)
    drag_hz(page, need * 1.5, view_hz)
    c, bw = box_of(page)
    assert bw >= need and in_ranges(row, c - bw / 2, c + bw / 2), f"wide box {c} {bw}"
    wait_until(lambda: menu_side(page, "aprs_decode") == "near", 5.0, "APRS above the heading")
    expect(menu_item(page, "aprs_decode")).to_have_count(1)
    close_menu(page)
    # The same width on the tone, outside the row's ranges: under the heading, and it starts.
    page.click('.src-tab[data-id="tone"]')
    expect(page.locator('.src-tab[data-id="tone"]')).to_have_attribute("aria-selected", "true")
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.0, 1.0)
    view_hz = box_of(page)[1]
    close_menu(page)
    drag_hz(page, need * 1.5, view_hz)
    c, bw = box_of(page)
    assert bw >= need and not in_ranges(row, c - bw / 2, c + bw / 2), f"tone box {c} {bw}"
    wait_until(lambda: menu_side(page, "aprs_decode") == "elsewhere", 5.0, "APRS elsewhere")
    started = []
    try:
        # APRS has two ready handlers: its entry opens a panel, the policy's pick starts.
        menu_click(page, "aprs_decode")
        with page.expect_request(is_op("job_start", not_kind="choose")) as req:
            page.locator('#ctx .ctx-sub[data-for="aprs_decode"] .ctx-item[data-mode="policy"]').click()
        body = json.loads(req.value.post_data)
        assert (body["kind"], body["source"]) == ("aprs_decode", "tone"), f"start {body}"
        wait_until(lambda: running_jobs(url, secret, "aprs_decode", "tone"), 5.0, "APRS on tone")
        started = running_jobs(url, secret, "aprs_decode", "tone")
    finally:
        for j in started or running_jobs(url, secret, "aprs_decode", "tone"):
            stop_job(url, secret, j["id"])


def scenario_decode_menu_lists_new_kinds(page, url, secret):
    # The Decode submenu lists every decoder: on the pocsag source a box in POCSAG's range has
    # POCSAG above the `elsewhere` heading, ACARS (outside its range here) under it.
    rows = mode_rows(url, secret)
    select_source(page, url, secret, "pocsag")
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.25, 0.75)
    c, bw = box_of(page)
    assert in_ranges(rows["pocsag_decode"], c - bw / 2, c + bw / 2), f"box {c} {bw}"
    assert not in_ranges(rows["acars_decode"], c - bw / 2, c + bw / 2), f"box {c} {bw}"
    wait_until(lambda: menu_side(page, "pocsag_decode") == "near", 5.0, "POCSAG near")
    assert menu_side(page, "acars_decode") == "elsewhere", menu_side(page, "acars_decode")
    expect(menu_item(page, "pocsag_decode")).to_have_text("POCSAG")
    expect(menu_item(page, "acars_decode")).to_have_text("ACARS")
    close_menu(page)


# Plan 47's rows with no decoder of their own, which only a handler (OnAir) runs: each has a
# Decode entry, labelled as its row (`label`), shown only when modes_list lists the row.
NO_DECODER_ENTRIES = [
    ("ble_decode", "Bluetooth LE"), ("lorawan_decode", "LoRaWAN"), ("zigbee_decode", "Zigbee"),
    ("thread_decode", "Thread"), ("zwave_decode", "Z-Wave"), ("wifi_decode", "Wi-Fi"),
    ("wisun_decode", "Wi-SUN"), ("tetra_decode", "TETRA"), ("gsmr_decode", "GSM-R"),
    ("lte_decode", "LTE"), ("dvbs_ip_decode", "DVB-S IP"),
]

# The two devices `alt` prints for a `ble_decode` job (ui.rs ALT_BLE_LINES).
ALT_BLE_MACS = ["a1b2c3d4e5f6", "0a1b2c3d4e5f"]


def box_on(page, url, secret, source, hz):
    """Show `source` and open the box menu on a selection about `hz` wide about the middle
    of its view; the box's (center_hz, bandwidth_hz)."""
    select_source(page, url, secret, source)
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.0, 1.0)
    view_hz = box_of(page)[1]
    close_menu(page)
    drag_hz(page, hz, view_hz)
    return box_of(page)


# The `cbvoice` source loops voice on CB channel 20, 700 Hz above its centre (ui.rs
# `cbvoice_fixture`), keyed on for 2 s and off for 2 s. A box over it lands on either period,
# so the scenarios reopen the menu until its first entry reads the choice (R4).
CBVOICE_CENTER_HZ = 476_900_700


def choice_entry(page, url, secret, source, hz, prefix, within_s=90):
    """The box menu's `choice_start` item once it reads `prefix`, the box `hz` wide about the
    middle of `source`'s view. A box over keyed-on and keyed-off periods alike reads as AM or
    OOK to layer 1, and the box spans more of them the longer the waterfall has run: so the
    source is shown afresh (the box then spans about MENU_SPAN_S) until a box lands on a
    keyed-on period (R4)."""
    deadline = time.monotonic() + within_s
    select_source(page, url, secret, source)
    while True:
        wait_span(page, MENU_SPAN_S)
        drag_menu(page, 0.0, 1.0)
        view_hz = box_of(page)[1]
        close_menu(page)
        drag_hz(page, hz, view_hz)
        item = page.locator('#ctx .ctx-item[data-action="choice_start"]')
        try:
            expect(item).to_have_text(re.compile("^" + re.escape(prefix)), timeout=5_000)
            return item
        except AssertionError:
            if time.monotonic() > deadline:
                raise
        # The session holds: only the page and its waterfall start afresh.
        fresh_spectrum_jobs(url, secret)
        page.goto(url + "/ui/")
        page.click(f'.src-tab[data-id="{source}"]')


def choose_jobs(url, secret):
    return [j for j in http_json(url, secret, "/op", {"op": "job_list", "all": True})["value"]
            if j["kind"] == "choose"]


def scenario_the_first_box_entry_is_the_choice(page, url, secret):
    item = choice_entry(page, url, secret, "cbvoice", 12_500, "Start fm_demod here:")
    first = page.locator("#ctx .ctx-item").first
    expect(first).to_have_attribute("data-action", "choice_start")
    expect(item).to_have_text(
        re.compile(r"^Start fm_demod here: \d+\.\d kHz, \d+(\.\d+)? kHz deviation · \S"))
    # The Listen group leads with the chosen demodulator.
    listen = page.locator('#ctx .ctx-item[data-group="listen"]')
    listen.click()
    expect(page.locator('#ctx .ctx-sub[data-group="listen"] .ctx-item').first
           ).to_have_attribute("data-action", "fm_demod")
    close_menu(page)


def scenario_the_menus_choose_takes_the_box_span(page, url, secret):
    # Opening the box menu starts a transient choose over the box's own span (the node cuts it
    # to its newest slice), and the page classifies nothing of its own: the first entry waits,
    # greyed, for the choose's first answer.
    select_source(page, url, secret, "cbvoice")
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.0, 1.0)
    view_hz = box_of(page)[1]
    close_menu(page)
    ops = []
    on_request = lambda r: is_op("classify")(r) and ops.append(r.url)
    page.on("request", on_request)
    try:
        with page.expect_request(lambda r: is_op("job_start")(r)
                                 and json.loads(r.post_data)["kind"] == "choose") as req:
            drag_hz(page, 12_500, view_hz)
        footer = page.locator("#ctx-footer").text_content()
        m = re.search(r"start_ns=(\d+) end_ns=(\d+)", footer)
        span = json.loads(req.value.post_data)["choose"]["span"]
        assert span == {"start_ns": int(m.group(1)), "end_ns": int(m.group(2))}, (span, footer)
        item = page.locator('#ctx .ctx-item[data-action="choice_start"]')
        expect(item).to_have_text(re.compile(r"^(Start |Can't tell: )"), timeout=15_000)
        assert not ops, f"the page classified on its own: {ops}"
    finally:
        page.remove_listener("request", on_request)
    close_menu(page)


def scenario_the_choice_entry_starts_its_job(page, url, secret):
    item = choice_entry(page, url, secret, "cbvoice", 12_500, "Start fm_demod here:")
    job = None
    try:
        with page.expect_request(is_op("job_start")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        assert body["kind"] == "fm_demod" and body["source"] == "cbvoice", body
        assert body["deviation_hz"] == 2500, body
        assert abs(body["center_hz"] - CBVOICE_CENTER_HZ) <= 300, body
        jobs = wait_until(lambda: running_jobs(url, secret, "fm_demod", "cbvoice"), 15,
                          "a running fm_demod on cbvoice")
        job = jobs[0]["id"]
        expect(page.locator("#ctx")).to_be_hidden()
    finally:
        if job:
            stop_job(url, secret, job)


def scenario_the_choice_entry_revises_to_dmr(page, url, secret):
    # The `dmr` source loops a repeater (DMR_HZ): step 1 may read it as plain FM; the transient
    # choose job's proof revises the entry in place.
    select_source(page, url, secret, "dmr")
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.0, 1.0)
    view_hz = box_of(page)[1]
    close_menu(page)
    drag_hz(page, 12_500, view_hz)
    item = page.locator('#ctx .ctx-item[data-action="choice_start"]')
    expect(item).to_have_text(re.compile(r"^Start dmr_decode here:"), timeout=15_000)
    expect(item).not_to_have_class(re.compile("revising"), timeout=15_000)
    close_menu(page)


def scenario_closing_the_menu_stops_its_choose(page, url, secret):
    item = choice_entry(page, url, secret, "cbvoice", 12_500, "Start ")
    expect(item).to_be_visible()
    close_menu(page)
    wait_until(lambda: not choose_jobs(url, secret), 3, "no choose job after the menu closed")


def held_choose(page):
    """Holds the box menu's transient `choose` job_start (each one the page sends) until
    `release()`, so its first entry stays pending meanwhile; `release(stop=True)` also lifts
    the hold. Every other op goes through. Returns (held, release)."""
    held, state = [], {"holding": True, "routed": True}

    def hold(r):
        try:
            body = json.loads(r.request.post_data or "")
        except ValueError:
            body = {}
        if state["holding"] and body.get("op") == "job_start" and body.get("kind") == "choose":
            held.append(r)
        else:
            r.continue_()

    def release(stop=False):
        if stop:
            state["holding"] = False
        # The held ones first: an unroute would settle them itself.
        while held:
            held.pop(0).continue_()
        if stop and state["routed"]:
            state["routed"] = False
            page.unroute("**/op", hold)

    page.route("**/op", hold)
    return held, release


def rows_answered(page):
    """A predicate: whether every modes_list the page asked since this call has been answered
    (the box menu reads the rows once, at its mount, and draws itself again on their answer).
    Call it before the page loads."""
    asked, answered = [], []
    page.on("request", lambda r: is_op("modes_list")(r) and asked.append(r))
    page.on("requestfinished", lambda r: is_op("modes_list")(r) and answered.append(r))
    return lambda: asked and len(answered) >= len(asked)


def wait_on_page(page, pred, within_s, what, step_ms=100):
    """wait_until for a `pred` that reads what Playwright's event handlers collect (a route,
    a request or a websocket frame): it waits with `page.wait_for_timeout`, inside which
    Playwright delivers them (time.sleep does not)."""
    deadline = time.monotonic() + within_s
    while True:
        v = pred()
        if v or time.monotonic() > deadline:
            assert v, f"{what} within {within_s} s"
            return v
        page.wait_for_timeout(step_ms)


def open_decode_while_choosing(page, url, secret):
    """The tone shown with its rows read, a box menu opened while its choose's job_start is held
    (held_choose), its first entry pending, and its Decode submenu opened by a click. Returns
    (menu, entry, panel, release)."""
    rows = rows_answered(page)
    show_tone_waterfall(page, url, secret)
    wait_span(page, MENU_SPAN_S)
    wait_on_page(page, rows, 10, "the page's modes_list answered")
    held, release = held_choose(page)
    menu = drag_menu(page)
    entry = menu.locator('.ctx-item[data-action="choice_start"]')
    wait_on_page(page, lambda: held, 5, "the menu's choose asked")
    expect(entry).to_have_text("Choosing a job here…")
    expect(entry).to_have_class(re.compile("revising"))
    menu.locator('.ctx-item[data-group="decode"]').click()
    panel = menu.locator('.ctx-sub[data-group="decode"]')
    expect(panel).to_be_visible()
    return menu, entry, panel, release


def scenario_an_open_submenu_stays_open_when_the_choice_arrives(page, url, secret):
    # Acceptance 49.10: the Decode submenu opened before the first entry settles stays open when
    # the entry's answers arrive: the same panel, entries and focus (the entry is revised in
    # place, the menu is not drawn again).
    menu, entry, panel, release = open_decode_while_choosing(page, url, secret)
    try:
        panel.evaluate("""(p) => { p.dataset.kept = '1';
            for (const i of p.querySelectorAll('.ctx-item')) i.dataset.kept = '1'; }""")
        assert page.evaluate("() => document.activeElement?.dataset.kept === '1'"), \
            "the click did not focus the Decode panel's first entry"
        release(stop=True)
        expect(entry).to_have_text(re.compile(r"^(Start |Can't tell: )"), timeout=15_000)
        expect(entry).not_to_have_class(re.compile("revising"), timeout=20_000)
        expect(panel).to_be_visible()
        kept = panel.evaluate("""(p) => ({panel: p.dataset.kept === '1',
            items: [...p.querySelectorAll('.ctx-item')].every((i) => i.dataset.kept === '1'),
            focus: document.activeElement?.dataset.kept === '1'
              && p.contains(document.activeElement)})""")
        assert kept == {"panel": True, "items": True, "focus": True}, \
            f"the Decode submenu was drawn again under the answer: {kept}"
    finally:
        release(stop=True)
    close_menu(page)


def scenario_the_menu_does_not_move_when_its_choice_is_revised(page, url, secret):
    # Acceptance 49.10: nothing under the pointer moves when the first entry's answer arrives.
    # The menu keeps its place (its box only grows, by the entry's longer label); its Decode
    # submenu, opened and scrolled to its end in a short viewport with the pointer on its last
    # entry, keeps its scroll and its entries their height (shifted sideways by what the menu
    # grew, no more).
    menu, entry, panel, release = open_decode_while_choosing(page, url, secret)
    try:
        page.set_viewport_size({"width": WIDE["width"], "height": 300})
        page.evaluate("() => { const m = document.getElementById('ctx'); m.style.left = '40px';"
                      " m.style.top = '0px'; }")
        menu.locator('.ctx-item[data-group="decode"]').click()
        expect(panel).to_be_visible()
        assert panel.evaluate("p => p.scrollHeight > p.clientHeight"), "the panel does not scroll"
        panel.evaluate("p => { p.scrollTop = p.scrollHeight; }")
        last = panel.locator(".ctx-item").last
        lb = last.bounding_box()
        page.mouse.move(lb["x"] + lb["width"] / 2, lb["y"] + lb["height"] / 2)

        def geometry():
            return {"menu": menu.bounding_box(), "panel": panel.bounding_box(),
                    "last": last.bounding_box(), "scroll": panel.evaluate("p => p.scrollTop")}

        before = geometry()
        release(stop=True)
        expect(entry).to_have_text(re.compile(r"^(Start |Can't tell: )"), timeout=15_000)
        expect(entry).not_to_have_class(re.compile("revising"), timeout=20_000)
        expect(panel).to_be_visible()
        after = geometry()
        m0, m1 = before["menu"], after["menu"]
        grew = m1["width"] - m0["width"]
        assert abs(m1["x"] - m0["x"]) <= 0.5 and abs(m1["y"] - m0["y"]) <= 0.5 \
            and grew >= -0.5 and abs(m1["height"] - m0["height"]) <= 0.5, \
            f"the menu moved or shrank: {m0} -> {m1}"
        for k in ("panel", "last"):
            b0, b1 = before[k], after[k]
            assert abs(b1["y"] - b0["y"]) <= 0.5 and abs(b1["height"] - b0["height"]) <= 0.5 \
                and abs((b1["x"] - b0["x"]) - max(0.0, grew)) <= 1, \
                f"{k} moved: {b0} -> {b1} (the menu grew {grew})"
        assert abs(after["scroll"] - before["scroll"]) <= 1, \
            f"the panel's scroll {before['scroll']} -> {after['scroll']}"
    finally:
        release(stop=True)
        page.set_viewport_size(WIDE)
    close_menu(page)


def scenario_the_menus_choose_is_not_polled_once_its_events_flow(page, url, secret):
    # The menu's choose answers by its event stream: once its events flow the page reads the
    # job's record (job_list --all) at most twice in 3 s (when the stream attached, when it
    # closed), not every CHOOSE_POLL_MS.
    reads, heard = [], []

    def on_request(r):
        if is_op("job_list")(r) and json.loads(r.post_data).get("all") is True:
            reads.append(time.monotonic())

    def on_ws(ws):
        def on_frame(payload):
            try:
                p = json.loads(payload).get("payload")
            except (TypeError, ValueError, AttributeError):
                return
            if isinstance(p, dict) and p.get("protocol") in ("choice", "verdict"):
                heard.append(time.monotonic())
        ws.on("framereceived", on_frame)

    select_source(page, url, secret, "cbvoice")
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.0, 1.0)
    view_hz = box_of(page)[1]
    close_menu(page)
    page.on("request", on_request)
    page.on("websocket", on_ws)
    try:
        drag_hz(page, 12_500, view_hz)
        # Playwright delivers the page's events to these listeners only inside its own calls.
        deadline = time.monotonic() + 15
        while not heard:
            assert time.monotonic() < deadline, \
                "an answer on the menu's choose's event stream within 15 s"
            page.wait_for_timeout(100)
        page.wait_for_timeout(3_000)
        t0 = heard[0]
        got = [round(t - t0, 2) for t in reads if t0 <= t <= t0 + 3]
        assert len(got) <= 2, f"job_list --all {len(got)} times in the 3 s after its events " \
            f"flowed: {got}"
    finally:
        page.remove_listener("request", on_request)
        page.remove_listener("websocket", on_ws)
    close_menu(page)


def choice_answers(page):
    """The `choice` the menu's choose jobs answer, each as its event stream carries it (a
    `choice` frame, or a `verdict` one's), in the order heard: the list, appended to as
    Playwright delivers the frames (inside its own calls). Call it before the menu opens.
    Each answer is heard twice when both carry it: on the source's feed and on the job's own
    stream."""
    got = []

    def on_ws(ws):
        def on_frame(payload):
            try:
                p = json.loads(payload).get("payload")
            except (TypeError, ValueError, AttributeError):
                return
            if isinstance(p, dict) and p.get("protocol") in ("choice", "verdict"):
                got.append(p["choice"])
        ws.on("framereceived", on_frame)

    page.on("websocket", on_ws)
    return got


def settled_entry(page, answers, since=0, within_s=20):
    """The open box menu's first entry once its choose has ended (no `revising` class) and
    an answer past `answers[since]` has been heard; (item, the last answer)."""
    item = page.locator('#ctx > .ctx-item[data-action="choice_start"]')
    expect(item).not_to_have_class(re.compile("revising"), timeout=within_s * 1000)
    deadline = time.monotonic() + 5
    while len(answers) <= since:
        assert time.monotonic() < deadline, "no answer heard on the menu's choose's stream"
        page.wait_for_timeout(100)
    return item, answers[-1]


def khz1(hz):
    """khzText's kHz: one decimal."""
    return f"{hz / 1e3:.1f}"


def khz_short(hz):
    """kHz to at most two decimals, no trailing zeros (2500 -> 2.5, 5000 -> 5)."""
    return f"{hz / 1e3:.2f}".rstrip("0").rstrip(".")


def row_name(url, secret, row):
    return mode_rows(url, secret)[row]["name"]


def title_lines(item):
    return (item.get_attribute("title") or "").split("\n")


def step_two_rows(c):
    """The rows a step 2 that ran replayed in answer `c` (cli.rs step_two_rows):
    `could_prove` but those the budget left unstarted (`not tried: budget`); all of them when
    step 3 ran or every row has the note."""
    rows = c["could_prove"]
    if 3 in c["steps_run"]:
        return rows
    over = {n["row"] for n in c["not_tried"] if n["reason"] == "not tried: budget"}
    started = [r for r in rows if r not in over]
    return started or rows


def step_two_line(c):
    """The hover's step-2 line for answer `c`, as `zeta classify` words it (cli.rs
    step_two_line), or None."""
    if len(c["steps_run"]) < 2 and all(n["row"] is not None for n in c["not_tried"]):
        return None
    if 2 in c["steps_run"]:
        return f"step 2: {', '.join(step_two_rows(c))}, no frame" if c["step"] != 2 else None
    why = next((n["reason"] for n in c["not_tried"] if n["row"] is None), None)
    return None if why is None else f"step 2 did not run: {why.removeprefix('not tried: ')}"


def values_of(v, key):
    """Every value under `key` anywhere in JSON value `v`."""
    if isinstance(v, dict):
        return [x for k, x in v.items() if k == key] + \
            [y for x in v.values() for y in values_of(x, key)]
    if isinstance(v, list):
        return [y for x in v for y in values_of(x, key)]
    return []


def scenario_the_first_entry_names_the_deviation(page, url, secret):
    # Spec 49.6: the first entry names the parameters Start sends, read from the node's answer
    # (its job's params), here the CB plan's 2.5 kHz deviation (cbvoice is CB channel 20); the
    # job Start starts has the same deviation.
    answers = choice_answers(page)
    choice_entry(page, url, secret, "cbvoice", 12_500, "Start fm_demod here:")
    item, c = settled_entry(page, answers)
    j = c["job"]
    assert j and j["kind"] == "fm_demod", c
    dev = j["params"]["deviation_hz"]
    assert dev == 2500, f"not the plan's deviation: {c}"
    want = (f"Start fm_demod here: {khz1(j['bandwidth_hz'])} kHz, {khz_short(dev)} kHz "
            f"deviation · {row_name(url, secret, 'fm_demod')}")
    expect(item).to_have_text(want)
    job = None
    try:
        with page.expect_request(is_op("job_start")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        assert body["kind"] == "fm_demod" and body["deviation_hz"] == dev, body
        jobs = wait_until(lambda: running_jobs(url, secret, "fm_demod", "cbvoice"), 15,
                          "a running fm_demod on cbvoice")
        job = jobs[0]["id"]
        devs = set(values_of(jobs[0]["graph"], "deviation_hz"))
        assert devs == {dev}, f"the started job's deviation_hz: {devs}"
    finally:
        if job:
            stop_job(url, secret, job)


def box_on_source(page, url, secret, source, hz, answers):
    """Show `source` and open the box menu on about `hz` about the middle of its view (its
    span about MENU_SPAN_S); how many of `answers` (choice_answers) came before it. A page
    already logged in keeps its session: only the page and its waterfall start afresh."""
    if page.url.startswith(url):
        fresh_spectrum_jobs(url, secret)
        page.goto(url + "/ui/")
        page.click(f'.src-tab[data-id="{source}"]')
        expect(page.locator(f'.src-tab[data-id="{source}"]')).to_have_attribute(
            "aria-selected", "true")
    else:
        select_source(page, url, secret, source)
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.0, 1.0)
    view_hz = box_of(page)[1]
    close_menu(page)
    page.wait_for_timeout(200)
    since = len(answers)
    drag_hz(page, hz, view_hz)
    return since


def scenario_the_first_entrys_hover_says_what_step_two_did(page, url, secret):
    # Spec 49.6: the first entry's hover adds, beside the runner-up, what step 2 did, in the
    # words of `zeta classify`'s step-2 line.
    answers = choice_answers(page)
    # Framed 2-FSK: step 1 answers fm_demod, step 2 replays the decoder rows it could prove,
    # and none frames.
    since = box_on_source(page, url, secret, "fsk", 12_500, answers)
    item, c = settled_entry(page, answers, since)
    assert c["job"] and 2 in c["steps_run"] and c["step"] != 2 and c["could_prove"], c
    alt = c["runner_up"]["job"]
    assert title_lines(item) == [
        f"runner-up: {alt['kind']} {khz1(alt['bandwidth_hz'])} kHz",
        f"step 2: {', '.join(step_two_rows(c))}, no frame"], (item.get_attribute("title"), c)
    close_menu(page)
    # A DMR repeater: step 2 proves dmr_decode, so the hover says no "no frame".
    since = box_on_source(page, url, secret, "dmr", 12_500, answers)
    item, c = settled_entry(page, answers, since)
    expect(item).to_have_text(re.compile(r"^Start dmr_decode here: "))
    assert c["step"] == 2 and c["settled"] == "proved", c
    lines = title_lines(item)
    assert not any(x.startswith("step 2") for x in lines), (lines, c)
    close_menu(page)
    # A policy slice under 1 s: step 2 is skipped whole, and the hover says why. (No fixture
    # here is too wide for step 2; the node's own tests use this policy too.)
    held = http_json(url, secret, "/op", {"op": "choice_policy_get"})["value"]
    short = json.loads(json.dumps(held))
    short["budget"]["slice_s"] = 0.5
    http_json(url, secret, "/op", {"op": "choice_policy_set", "policy": short, "lease": None})
    try:
        # Such a choose ends within moments of its start; the menu keeps its answer
        # (the_menu_keeps_a_fast_chooses_answer).
        since = box_on_source(page, url, secret, "fsk", 12_500, answers)
        item, c = settled_entry(page, answers, since)
        assert step_two_line(c) == "step 2 did not run: the policy's slice_s is under 1 s", c
        lines = title_lines(item)
        assert "step 2 did not run: the policy's slice_s is under 1 s" in lines, (lines, c)
        assert not any(x.startswith("step 2:") for x in lines), (lines, c)
        close_menu(page)
    finally:
        http_json(url, secret, "/op", {"op": "choice_policy_set", "policy": held,
                                       "lease": None})


def short_slices(url, secret):
    """Sets the choice policy's `budget.slice_s` to 0.5 (step 2 is then skipped and a choose
    ends within moments); the policy it held, for choice_policy_set to put back."""
    held = http_json(url, secret, "/op", {"op": "choice_policy_get"})["value"]
    short = json.loads(json.dumps(held))
    short["budget"]["slice_s"] = 0.5
    http_json(url, secret, "/op", {"op": "choice_policy_set", "policy": short, "lease": None})
    return held


def fsk_view(page, url, secret):
    """Shows `fsk` with a span of MENU_SPAN_S and its feed open; its view's width in Hz."""
    select_source(page, url, secret, "fsk")
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.0, 1.0)
    view_hz = box_of(page)[1]
    close_menu(page)
    page.wait_for_function("""(s) => { const f = window.zetaTest.overlays?.feed;
        return !!f && f.opened && f.source === s; }""", arg="fsk")
    page.wait_for_timeout(200)
    return view_hz


def scenario_the_menu_keeps_a_fast_chooses_answer(page, url, secret):
    # A choose that skips step 2 (a policy slice under 1 s) ends within moments of its start:
    # the menu's own look-up of its stream (GET /streams) and its read of its record
    # (job_list --all) can come after the transient job is forgotten. Both are held here until
    # it has gone, then let through: the entry still has the node's answer, heard on the
    # source's feed (open before the job started), and never reads `the node did not choose`.
    answers = choice_answers(page)
    policy = short_slices(url, secret)
    state = {"holding": False, "routed": False}
    held = []

    def hold(route):
        r = route.request
        try:
            body = json.loads(r.post_data or "") if r.method == "POST" else {}
        except ValueError:
            body = {}
        menus = r.method == "GET" or (body.get("op") == "job_list" and body.get("all") is True)
        if state["holding"] and menus:
            held.append(route)
        else:
            route.fallback()

    def release():
        state["holding"] = False
        # The held ones first: an unroute would settle them itself.
        while held:
            held.pop(0).fallback()
        if state["routed"]:
            state["routed"] = False
            page.unroute("**/streams", hold)
            page.unroute("**/op", hold)

    try:
        view_hz = fsk_view(page, url, secret)
        page.route("**/streams", hold)
        page.route("**/op", hold)
        state.update(holding=True, routed=True)
        since = len(answers)
        with page.expect_response(lambda r: is_op("job_start")(r.request)
                                  and json.loads(r.request.post_data)["kind"] == "choose"):
            drag_hz(page, 12_500, view_hz)
        wait_on_page(page, lambda: held and not choose_jobs(url, secret), 10,
                     "the menu's look-ups held and the transient choose gone")
        release()
        item, c = settled_entry(page, answers, since)
        assert c["job"] and step_two_line(c) == \
            "step 2 did not run: the policy's slice_s is under 1 s", c
        expect(item).to_have_text(re.compile(r"^Start "))
        close_menu(page)
    finally:
        release()
        http_json(url, secret, "/op", {"op": "choice_policy_set", "policy": policy,
                                       "lease": None})


def scenario_a_hole_in_the_feed_hands_the_choose_to_its_own_stream(page, url, secret):
    # The menu hears its choose on the source's feed; when the feed loses frames while the
    # choose runs (a `lagged` message: on a busy radio the shared feed is the stream likelier
    # to lag), the job's own stream and record answer instead. Here the feed's choice and
    # verdict frames are dropped, the first replaced by `lagged`: the entry still settles on
    # the node's answer, never `the node did not choose`.
    feed = next(x["id"] for x in http_json(url, secret, "/streams")
                if x["kind"] == "event" and x["provenance"].get("job") is None
                and x["provenance"].get("source") == "fsk")
    state = {"drop": False, "dropped": 0}

    def on_ws(ws):
        server = ws.connect_to_server()

        def from_server(m):
            if state["drop"] and isinstance(m, str):
                try:
                    p = json.loads(m).get("payload")
                except (TypeError, ValueError, AttributeError):
                    p = None
                if isinstance(p, dict) and p.get("protocol") in ("choice", "verdict"):
                    if state["dropped"] == 0:
                        ws.send(json.dumps({"type": "lagged", "missed": 1}))
                    state["dropped"] += 1
                    return
            ws.send(m)

        server.on_message(from_server)

    page.route_web_socket(re.compile(rf"/stream/{feed}$"), on_ws)
    answers = choice_answers(page)
    try:
        view_hz = fsk_view(page, url, secret)
        state["drop"] = True
        since = len(answers)
        drag_hz(page, 12_500, view_hz)
        item, c = settled_entry(page, answers, since)
        assert state["dropped"], "no choice frame came on the feed to drop"
        line = step_two_line(c)
        assert c["job"] and line, c
        expect(item).to_have_text(re.compile(r"^Start "))
        # The last answer, not an earlier one: its step-2 line is in the hover.
        assert line in title_lines(item), (item.get_attribute("title"), c)
        close_menu(page)
    finally:
        state["drop"] = False


# menu.js NO_CHOICE: the entry's reason for a choose that ended with no answer.
NO_CHOICE = "the node did not choose"


# Records the open box menu's first entry each time it changes ({text, revising, title, t}),
# in window.__entrySeen.
ENTRY_SEEN_JS = """() => {
  const item = document.querySelector('#ctx > .ctx-item[data-action="choice_start"]');
  window.__entrySeen = [];
  const note = () => window.__entrySeen.push({text: item.textContent, title: item.title,
    revising: item.classList.contains('revising'), t: performance.now()});
  note();
  new MutationObserver(note).observe(item, {childList: true, characterData: true,
    subtree: true, attributes: true, attributeFilter: ['class', 'title']});
}"""


def scenario_an_unknown_box_says_what_it_is_trying(page, url, secret):
    # Spec 49.4: a box layer 1 reads `unknown` (the `quiet` noise read at about 6 kHz) answers
    # `cannot_tell` with the rows its width fits to be tried; while the menu's choose tries
    # them the entry says so, and once it has ended it says only why it cannot tell, its hover
    # what step 2 did. Review focus (C7, P3): the menu closed while it is trying stops the
    # choose and its replays, leaves no trial slice pinned, and starts no job.
    answers = choice_answers(page)
    select_source(page, url, secret, "quiet")
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.0, 1.0)
    view_hz = box_of(page)[1]
    close_menu(page)
    page.wait_for_timeout(200)
    since = len(answers)
    held, release = held_choose(page)
    try:
        drag_hz(page, 6_250, view_hz)
        wait_on_page(page, lambda: held, 5, "the menu's choose asked")
        page.evaluate(ENTRY_SEEN_JS)
        release(stop=True)
        item, c = settled_entry(page, answers, since)
    finally:
        release(stop=True)
    first = answers[since]
    assert first["job"] is None and first["reason"] == "no row serves unknown" \
        and first["could_prove"], f"not an unknown box with rows to try: {first}"
    seen = page.evaluate("() => window.__entrySeen")
    trying = f"Can't tell: no row serves unknown; trying {', '.join(first['could_prove'])}"
    assert any(s["text"] == trying and s["revising"] for s in seen), (trying, seen)
    assert c["job"] is None, c
    expect(item).to_have_text(f"Can't tell: {c['reason']}")
    expect(item).to_have_attribute("aria-disabled", "true")
    line = step_two_line(c)
    assert line and title_lines(item) == [c["reason"], line], (item.get_attribute("title"), c)
    close_menu(page)

    # Closed while trying: once the choose's trial slice is pinned (its step 2 under way).
    def pinned():
        return [x for x in capture_ops(url, secret, "capture_list", signal=None)
                if x.get("trial") and x.get("pinned")]

    wait_until(lambda: not pinned(), 5, "no trial slice pinned before the second box")
    others = {j["id"] for j in http_json(url, secret, "/op", {"op": "job_list", "all": True}
                                         )["value"]}
    stops = []
    on_request = lambda r: is_op("job_stop")(r) and stops.append(json.loads(r.post_data)["job"])
    page.on("request", on_request)
    try:
        wait_span(page, MENU_SPAN_S)
        drag_hz(page, 6_250, view_hz)
        expect(item).to_have_text(re.compile("; trying "), timeout=15_000)
        wait_until(pinned, 5, "the choose's trial slice pinned", step_s=0.05)
        page.keyboard.press("Escape")
        expect(page.locator("#ctx")).to_be_hidden()
        deadline = time.monotonic() + 5
        while not stops:
            assert time.monotonic() < deadline, \
                "no job_stop: the menu closed with its choose already ended"
            page.wait_for_timeout(100)
    finally:
        page.remove_listener("request", on_request)
    choose = stops[0]

    def left():
        jobs = http_json(url, secret, "/op", {"op": "job_list", "all": True})["value"]
        mine = [j for j in jobs if j["id"] == choose or j.get("owner") == choose
                or (j["id"] not in others and j["kind"] != "spectrum")]
        return mine, pinned()

    wait_until(lambda: left() == ([], []), 10, "the choose, its replays and its pin gone")
    page.wait_for_timeout(2_000)
    assert left() == ([], []), f"after the stop: {left()}"


# The `rds` source: a broadcast station with RDS (PI 2AB1) at its centre, 480 kHz wide (ui.rs
# `rds_fixture`).
RDS_CENTER_HZ = 106_100_000


def rider_summary(c, rider):
    """What answer `c`'s `decode <rider>: <summary>` evidence line says, or None."""
    lead = f"decode {rider}: "
    return next((e[len(lead):] for e in c["evidence"] if e.startswith(lead)), None)


def rider_name(url, secret, row):
    """A rider row's name on the page: its `label`, else its `name` (actions.js riderName)."""
    r = mode_rows(url, secret)[row]
    return r.get("label") or r["name"]


def riders_on(url, secret, demod, kind="rds_decode"):
    """The running `kind` jobs attached to job `demod`."""
    return [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
            if j["kind"] == kind and j.get("input") == demod
            and j["state"]["status"] == "running"]


# The ids of the Jobs pane's rows in their order, each with whether it is an attached row.
JOB_ROWS_JS = """() => [...document.querySelectorAll('#jobs .job')]
  .map((r) => [r.dataset.id, r.classList.contains('attached')])"""


def drawn_under(page, rider, demod):
    """Wait until the Jobs pane draws `rider` as an attached row right after `demod`'s."""
    page.evaluate("window.zetaTest.poll()")

    def under():
        rows = page.evaluate(JOB_ROWS_JS)
        ids = [r[0] for r in rows]
        return (demod in ids and rider in ids and ids.index(rider) == ids.index(demod) + 1
                and rows[ids.index(rider)][1])

    wait_on_page(page, under, 10, f"{rider} drawn under {demod}")


def scenario_the_first_entry_on_a_station_with_rds_starts_wfm_with_rds_attached(
        page, url, secret):
    # Spec 49.3: a box on a broadcast station with RDS answers wfm_demod, proved by its rider
    # rds_decode, its job attaching [rds_decode]; the first entry names the rider and what it
    # decoded (`... · <row> + <rider row> (<summary>)`). Start sends job_start, then
    # job_attach of the rider to the job it started; the rider rides on the demodulator (one
    # rds_decode on the station, no job of its own) and is drawn under it in the Jobs pane.
    answers = choice_answers(page)
    since = box_on_source(page, url, secret, "rds", 200_000, answers)
    item, c = settled_entry(page, answers, since, within_s=30)
    j = c["job"]
    assert c["row"] == "wfm_demod" and c["settled"] == "proved" and j \
        and j["attach"] == ["rds_decode"], c
    summary = rider_summary(c, "rds_decode")
    assert summary, c
    dev = j["params"].get("deviation_hz")
    params = f", {khz_short(dev)} kHz deviation" if dev is not None else ""
    want = (f"Start wfm_demod here: {khz1(j['bandwidth_hz'])} kHz{params} · "
            f"{row_name(url, secret, 'wfm_demod')} + {rider_name(url, secret, 'rds_decode')} "
            f"({summary})")
    assert " + RDS (" in want, want
    expect(item).to_have_text(want)
    ops = []

    def on_request(r):
        if is_op("job_start", not_kind="choose")(r) or is_op("job_attach")(r):
            ops.append(json.loads(r.post_data))

    page.on("request", on_request)
    demod = None
    try:
        item.click()
        wait_on_page(page, lambda: any(o["op"] == "job_attach" for o in ops), 15,
                     "Start's job_attach")
        # Long enough for a second attach, were one sent.
        page.wait_for_timeout(500)
        starts = [o for o in ops if o["op"] == "job_start"]
        assert len(starts) == 1 and starts[0]["kind"] == "wfm_demod" \
            and starts[0]["source"] == "rds" and starts[0]["center_hz"] == j["center_hz"] \
            and starts[0]["bandwidth_hz"] == j["bandwidth_hz"], ops
        jobs = wait_until(lambda: running_jobs(url, secret, "wfm_demod", "rds"), 15,
                          "a running wfm_demod on rds")
        demod = jobs[0]["id"]
        attach = [o for o in ops if o["op"] == "job_attach"]
        assert attach == [{"op": "job_attach", "kind": "rds_decode", "job": demod,
                           "language": None, "stream": None}], attach
        rider = wait_until(lambda: riders_on(url, secret, demod), 15,
                           "rds_decode riding on the wfm_demod")[0]["id"]
        assert [x["id"] for x in running_jobs(url, secret, "rds_decode", "rds")] == [rider], \
            running_jobs(url, secret, "rds_decode", "rds")
        drawn_under(page, rider, demod)
    finally:
        page.remove_listener("request", on_request)
        if demod:
            stop_job(url, secret, demod)


# actions.js's Send to elements ([key, label, the reason it is greyed or null] each). On a job
# of `wfm_wide`, a variant row of wfm_demod: with its row's `builtin` (`variant`), without (an
# older node: `no_builtin`), with an rds_decode attached to it still `created`, with one
# `stopped`, and as a watch's job (`owned`: its riders still). On an rds_decode job whose row
# has a second handler: running on its own (`alone`: the handler, then the demodulator its row
# rides with), with a wfm_demod running at its centre (`audio_there`) or elsewhere
# (`audio_elsewhere`), with no band (`no_band`), attached (`attached`), a replay (`replay`),
# and a watch's (`owned_alone`: no sibling, the demodulator still).
RIDE_VARIANTS_JS = """async () => {
  const a = await import('./actions.js');
  const handlers = [
    {id: 'builtin', name: 'Built in', state: 'ready', reason: null, outputs: ['event']},
    {id: 'other', name: 'Other', state: 'ready', reason: null, outputs: ['event']}];
  const rds = {id: 'rds_decode', name: 'RDS broadcast data', label: 'RDS', role: 'decoder',
    state: 'ready', reason: null, rides: {with: ['wfm_demod'], stream: 'iq'},
    band: {bandwidth_hz: 200000, min_hz: 150000}, handlers: []};
  const wide = {id: 'wfm_wide', name: 'Wide FM', label: 'wfm', role: 'demodulator',
    builtin: 'wfm_demod', state: 'ready', reason: null, rides: null,
    band: {bandwidth_hz: 200000, min_hz: null}, handlers: []};
  const tuning = {center_hz: 100e6, bandwidth_hz: 200000};
  const job = {id: 'j1', kind: 'wfm_wide', source: 's', state: {status: 'running'},
    tuning, graph: {nodes: [], edges: []}};
  const rider = (status) => ({id: 'r1', kind: 'rds_decode', input: 'j1', state: {status}});
  const sel = {sourceId: 's', centerHz: 100e6, bandwidthHz: 200000, startNs: null, endNs: null,
    clamped: false};
  const sent = (rows, jobs, j = job, s = null) => {
    const c = {surface: 'job', host: null, job: j, sel: s, mute: null, packets: null, jobs,
      rows, audio: false, running: true, playing: false, role: null};
    const e = a.offered('job', c).find((x) => x.id === 'send_to');
    return e ? a.subOf(e, c).map((x) => [x.key, x.label, x.disabled ? x.title : null]) : [];
  };
  const rows = [{...rds, handlers}, wide];
  const alone = {id: 'd1', kind: 'rds_decode', source: 's', state: {status: 'running'},
    tuning, graph: {nodes: [], edges: []}};
  const audio = (center_hz) => ({id: 'w1', kind: 'wfm_demod', source: 's',
    state: {status: 'running'}, tuning: {center_hz, bandwidth_hz: 200000}});
  return {
    variant: sent([rds, wide], []),
    no_builtin: sent([rds, {...wide, builtin: undefined}], []),
    created: sent([rds, wide], [rider('created')]),
    stopped: sent([rds, wide], [rider('stopped')]),
    owned: sent([rds, wide], [], {...job, owner: 'w0'}),
    alone: sent(rows, [alone], alone, sel),
    audio_there: sent(rows, [alone, audio(100e6)], alone, sel),
    audio_elsewhere: sent(rows, [alone, audio(101e6)], alone, sel),
    no_band: sent(rows, [alone], alone, null),
    attached: sent(rows, [alone], {...alone, input: 'w1'}, sel),
    replay: sent(rows, [alone], {...alone, replay: 'c1'}, sel),
    owned_alone: sent(rows, [alone], {...alone, owner: 'w0'}, sel),
  };
}"""


def sendto_item(page, mode):
    """The open job menu's Send to element `mode` (a handler, rider row or demodulator kind),
    its panel opened."""
    menu_click(page, "send_to", "#ctx-outline")
    return page.locator(f'#ctx-outline .ctx-sub[data-for="send_to"] .ctx-item[data-mode="{mode}"]')


def open_job_menu(page, job):
    """Right-click `job`'s outline on the shown source; the #ctx-outline locator."""
    ol = page.locator(f'#waterfall .outline[data-key="{job}"]')
    page.evaluate("window.zetaTest.poll()")
    expect(ol).to_have_count(1)
    ol.click(button="right")
    menu = page.locator("#ctx-outline")
    expect(menu).to_be_visible()
    return menu


def scenario_a_running_wfm_demod_offers_its_riders(page, url, secret):
    # Spec 49.3, moved by the send-to-riders design: a running demodulator's menu offers, in
    # Send to, each row that rides with its kind (modes_list's `rides`) and is not attached to
    # it, by the row's short name. Choosing it attaches the rider (job_attach, stream and
    # language null), drawn under its input; once it rides, Send to is gone (a demodulator has
    # no handlers to list). A rider that is not ready is offered greyed with its reason (here
    # modes_list's answer altered on its way to the page), and one under the job's band with
    # the widths. A variant row of wfm_demod (its `builtin`) is ridden as wfm_demod is, a
    # rider still being created counts as attached, and a watch's demodulator offers its
    # riders too (actions.js, on rows of its own: a variant demodulator row on the page test
    # node would take part in its every choose). The same table gives the other direction's
    # cases (scenario_a_decoder_on_its_own_sends_to_its_demodulator runs it on the page).
    name = rider_name(url, secret, "rds_decode")
    assert name == "RDS", name
    reason = "rds_stage: not built on this host"

    def unready(route):
        body = json.loads(route.request.post_data or "{}")
        if body.get("op") != "modes_list":
            route.fallback()
            return
        # The node's own answer, read here, with the row marked unavailable.
        v = http_json(url, secret, "/op", body)
        for r in v["value"]["modes"]:
            if r["id"] == "rds_decode":
                r["state"], r["reason"] = "unavailable", reason
        route.fulfill(status=200, json=v)

    demod = start_job(url, secret, "wfm_demod", "rds", RDS_CENTER_HZ, 200_000,
                      deviation_hz=75_000)
    narrow = None
    try:
        # Not ready: greyed with the row's reason, attaching nothing.
        page.route("**/op", unready)
        rows = rows_answered(page)
        select_source(page, url, secret, "rds")
        wait_on_page(page, rows, 10, "the page's modes_list answered")
        rides = page.evaluate(RIDE_VARIANTS_JS)
        fm = ["wfm_demod", "FM broadcast audio", None]
        assert rides == {
            "variant": [["rds_decode", "RDS", None]],
            "no_builtin": [],
            "created": [],
            "stopped": [["rds_decode", "RDS", None]],
            "owned": [["rds_decode", "RDS", None]],
            "alone": [["other", "Other", None], fm],
            "audio_there": [["other", "Other", None]],
            "audio_elsewhere": [["other", "Other", None], fm],
            "no_band": [["other", "Other", None]],
            "attached": [],
            "replay": [],
            "owned_alone": [fm],
        }, rides
        menu = open_job_menu(page, demod)
        expect(menu.locator('.ctx-item[data-action="ride"]')).to_have_count(0)
        item = sendto_item(page, "rds_decode")
        expect(item).to_have_text(name)
        expect(item).to_have_attribute("aria-disabled", "true")
        expect(item).to_have_attribute("title", reason)
        close_menu(page, "#ctx-outline")
        page.unroute("**/op", unready)
        # Ready: the page loaded afresh reads the rows as they are.
        rows = rows_answered(page)
        page.goto(url + "/ui/")
        page.click('.src-tab[data-id="rds"]')
        wait_on_page(page, rows, 10, "the page's modes_list answered")
        # Under the rider's narrowest: greyed with the widths.
        narrow = start_job(url, secret, "wfm_demod", "rds", RDS_CENTER_HZ, 120_000,
                           deviation_hz=75_000)
        # Its row's ⋯ (its outline lies inside the other's).
        job_row(page, narrow).locator("button.more").click()
        menu = page.locator("#ctx-outline")
        expect(menu).to_be_visible()
        item = sendto_item(page, "rds_decode")
        expect(item).to_have_attribute("aria-disabled", "true")
        expect(item).to_have_attribute("title", "needs 150.0 kHz, the job's band is 120.0 kHz")
        close_menu(page, "#ctx-outline")
        stop_job(url, secret, narrow)
        narrow = None
        menu = open_job_menu(page, demod)
        level = first_level(page)
        assert level.index("group:next") < level.index("send_to") < level.index("stop"), level
        item = sendto_item(page, "rds_decode")
        assert sendto_panel_labels(page) == [name], sendto_panel_labels(page)
        expect(item).not_to_have_attribute("aria-disabled", "true")
        with page.expect_request(is_op("job_attach")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        assert body == {"op": "job_attach", "kind": "rds_decode", "job": demod,
                        "language": None, "stream": None}, body
        expect(menu).to_be_hidden()
        rider = wait_until(lambda: riders_on(url, secret, demod), 15,
                           "rds_decode riding on the wfm_demod")[0]["id"]
        drawn_under(page, rider, demod)
        # It rides: Send to is gone.
        menu = open_job_menu(page, demod)
        menu_item(page, "transcribe", "#ctx-outline")
        assert "send_to" not in first_level(page), first_level(page)
        close_menu(page, "#ctx-outline")
    finally:
        page.unroute("**/op", unready)
        for j in (narrow, demod):
            if j:
                stop_job(url, secret, j)


def scenario_a_decoder_on_its_own_sends_to_its_demodulator(page, url, secret):
    # The send-to-riders design's other direction: an rds_decode job running on its own (not
    # attached) offers, in Send to, the demodulator its row rides with (`rides.with`), by the
    # box menu's name for it. Choosing it starts a wfm_demod on the job's source, centre and
    # band, as the box's Listen entry would (75 kHz deviation, nothing `beside`), and the
    # decoder runs on, on its own. With the audio running at its centre the element is gone.
    rows = rows_answered(page)
    select_source(page, url, secret, "rds")
    wait_on_page(page, rows, 10, "the page's modes_list answered")
    rds = start_job(url, secret, "rds_decode", "rds", RDS_CENTER_HZ, 200_000)
    menu = page.locator("#ctx-outline")

    def labels():
        if "send_to" not in first_level(page):
            return []
        menu_click(page, "send_to", "#ctx-outline")
        return sendto_panel_labels(page)

    try:
        job_row(page, rds).locator("button.more").click()
        expect(menu).to_be_visible()
        wait_until(lambda: "send_to" in first_level(page), 10, "the Send to group")
        item = sendto_item(page, "wfm_demod")
        expect(item).to_have_text("FM broadcast audio")
        assert sendto_panel_labels(page)[-1] == "FM broadcast audio", sendto_panel_labels(page)
        with page.expect_request(is_op("job_start")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        assert (body["kind"], body["source"], body["center_hz"], body["bandwidth_hz"],
                body["deviation_hz"]) == ("wfm_demod", "rds", RDS_CENTER_HZ, 200_000, 75_000) \
            and "beside" not in body and body["replace"] == [], body
        wait_until(lambda: running_jobs(url, secret, "wfm_demod", "rds"), 15,
                   "a running wfm_demod on rds")
        mine = [j for j in running_jobs(url, secret, "rds_decode", "rds") if j["id"] == rds]
        assert len(mine) == 1 and not mine[0].get("input"), mine
        close_menu(page, "#ctx-outline")
        job_row(page, rds).locator("button.more").click()
        expect(menu).to_be_visible()
        menu_item(page, "stop", "#ctx-outline")
        assert "FM broadcast audio" not in labels(), labels()
    finally:
        close_menu(page, "#ctx-outline")
        for j in running_jobs(url, secret, "wfm_demod", "rds"):
            stop_job(url, secret, j["id"])
        stop_job(url, secret, rds)


def start_choose_watch(url, secret, source):
    """A watch over `source`'s capture that starts the node's choice on each signal, with a
    transcriber attached: `on_signal: choose` and `attach` put on its `detect` node, the
    DC mask off (the `cbvoice` signal sits 700 Hz off the centre). The watch's id."""
    cur = current_capture(url, secret, source)
    watch = start_job(url, secret, "watch", source, cur["center_hz"], cur["bandwidth_hz"])
    graph = http_json(url, secret, "/op", {"op": "graph_get", "job": watch})["value"]
    detect = [n for n in graph["nodes"] if n["kind"] == "detect"][0]
    detect["params"].update({"on_signal": "choose", "attach": ["transcribe"], "dc_mask_hz": 0,
                             "persist_ms": 1000})
    http_json(url, secret, "/op", {"op": "graph_put", "job": watch, "graph": graph})
    return watch


def chosen_jobs(url, secret, source):
    """The running demodulators on `source` that no job owns: what a choosing watch started."""
    return [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
            if j["source"] == source and j["kind"].endswith("_demod")
            and j["state"]["status"] == "running" and not j.get("owner")]


def scenario_a_choose_watch_lists_held_then_live(page, url, secret):
    # The `cbvoice` source loops voice on CB channel 20: the watch's choice is fm_demod, held on
    # probation (its row reads `held`) while its own choose tries the digital voice rows, then
    # lifted (the row joins the mix) once the choose settles on the demodulator. A slice that
    # lands on a keyed-off period may read otherwise (R4): the watch is started afresh then.
    select_source(page, url, secret, "cbvoice")
    started = []
    try:
        job = None
        deadline = time.monotonic() + 120
        while job is None:
            assert time.monotonic() < deadline, "no held fm_demod from a choosing watch"
            started.append(start_choose_watch(url, secret, "cbvoice"))
            jobs = wait_until(lambda: chosen_jobs(url, secret, "cbvoice"), 30,
                              "a job the watch chose")
            if jobs[0]["kind"] == "fm_demod" and jobs[0].get("held"):
                job = jobs[0]
            else:
                stop_job(url, secret, started[-1])
                wait_until(lambda: not chosen_jobs(url, secret, "cbvoice"), 10,
                           "the watch's job stopped with it")
        assert job["held"]["reason"] == "probation", job
        row = page.locator(f'#jobs .job[data-id="{job["id"]}"]')
        expect(row.locator(".kind .tag.held")).to_have_text("held", timeout=10_000)
        expect(page.locator("#jobs .job.attached .kind", has_text="transcribe")
               ).not_to_have_count(0)
        # The choose settles on the demodulator: the hold lifts and the row joins the mix.
        expect(row.locator(".kind .tag.held")).to_have_count(0, timeout=90_000)
        expect(row).to_have_attribute("data-state", "running")
        live = [j for j in chosen_jobs(url, secret, "cbvoice") if j["id"] == job["id"]]
        assert live and not live[0].get("held"), live
    finally:
        for w in started:
            stop_job(url, secret, w)


def scenario_listen_puts_the_chosen_demodulator_first(page, url, secret):
    login(page, url, secret)
    got = page.evaluate(
        """async () => {
          const a = await import('./actions.js');
          // A demodulator is told by its row's role (modes_list's rows): the four built-in
          // ones, and an operator's variant, which has no Listen entry of its own.
          const rows = ['fm_demod', 'wfm_demod', 'am_demod', 'ssb_demod', 'fm_narrow']
            .map((id) => ({id, role: 'demodulator'}))
            .concat([{id: 'dmr_decode', role: 'decoder'}]);
          const ids = (job) => {
            const ctx = {host: null, rows, sets: [], plan: null, src: null,
                         sel: {sourceId: 'x', centerHz: 100e6, bandwidthHz: 12500},
                         choice: job && {job, row: job.kind, step: 1, settled: 'best_guess'}};
            return a.offered('box', ctx).filter((e) => a.groupOf(e, 'box') === 'listen')
              .map((e) => e.id);
          };
          const j = (kind, params = {}) => ({kind, center_hz: 100e6, bandwidth_hz: 6000, params});
          return {none: ids(null), am: ids(j('am_demod')), lsb: ids(j('ssb_demod', {sideband: 'lsb'})),
                  usb: ids(j('ssb_demod', {sideband: 'usb'})), dmr: ids(j('dmr_decode')),
                  narrow: ids(j('fm_narrow'))};
        }""")
    base = ["fm_demod", "wfm_demod", "am_demod", "ssb_usb", "ssb_lsb"]
    twins = [i for i in got["none"] if i not in base]
    assert got["none"][:5] == base and len(twins) == 5, got
    assert got["dmr"] == got["none"], got
    assert got["narrow"] == got["none"], got
    assert got["am"] == ["am_demod", "fm_demod", "wfm_demod", "ssb_usb", "ssb_lsb"] + twins, got
    assert got["lsb"] == ["ssb_lsb", "fm_demod", "wfm_demod", "am_demod", "ssb_usb"] + twins, got
    assert got["usb"] == ["ssb_usb", "fm_demod", "wfm_demod", "am_demod", "ssb_lsb"] + twins, got


def scenario_a_row_with_no_decoder_has_a_decode_entry(page, url, secret):
    # Bluetooth LE has no decoder of its own; on the suite's node `alt` is its only handler
    # (ui.rs fake_handlers). On a box at 2426 MHz at least the row's 2 MHz wide (the `ism`
    # source), the Decode group shows it above the `elsewhere` heading as a plain entry; it
    # starts a `ble_decode` job run by `alt`, whose two devices reach the Subjects pane.
    row = mode_rows(url, secret)["ble_decode"]
    need = row["band"].get("min_hz") or row["band"]["bandwidth_hz"]
    assert row["state"] == "ready" and row["decoder_kind"] is None, row
    assert [h["id"] for h in row["handlers"]] == ["alt"], row["handlers"]
    c, bw = box_on(page, url, secret, "ism", need * 1.1)
    assert need <= bw < need * 1.5 and in_ranges(row, c - bw / 2, c + bw / 2), f"box {c} {bw}"
    assert abs(c - 2_426_000_000) < 200_000, f"box {c} {bw}"
    wait_until(lambda: menu_side(page, "ble_decode") == "near", 5.0, "Bluetooth LE near")
    item = menu_item(page, "ble_decode")
    expect(item).to_have_text("Bluetooth LE")
    expect(item).not_to_have_attribute("aria-disabled", "true")
    expect(page.locator('#ctx .ctx-sub[data-for="ble_decode"]')).to_have_count(0)
    job = None
    try:
        with page.expect_request(is_op("job_start")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        got = (body["kind"], body["source"], body["bandwidth_hz"])
        assert got == ("ble_decode", "ism", bw), body
        assert "handler" not in body, body
        jobs = wait_until(lambda: running_jobs(url, secret, "ble_decode", "ism"), 15,
                          "a ble_decode job on ism")
        assert len(jobs) == 1, jobs
        job = jobs[0]["id"]
        assert jobs[0]["handler"] == "alt", jobs[0]
        job_row(page, job)
        open_subjects(page)
        sec = page.locator(f'#subjects section.subject-job[data-job="{job}"]')
        for mac in ALT_BLE_MACS:
            expect(sec.locator(f'tr.subject[data-key="{mac}"]')).to_have_count(1, timeout=20_000)
        expect(sec.locator("tr.subject")).to_have_count(len(ALT_BLE_MACS))
    finally:
        for j in running_jobs(url, secret, "ble_decode", "ism"):
            stop_job(url, secret, j["id"])


def scenario_a_decode_entry_for_a_row_with_no_ready_handler_is_greyed(page, url, secret):
    # Zigbee has no decoder of its own and no ready handler on the suite's node (OnAir is
    # pointed at a program that does not exist): on the same box its entry is greyed, titled
    # with the row's reason, and choosing it starts nothing. Each of the eleven entries stands
    # exactly when modes_list lists its row.
    rows = mode_rows(url, secret)
    row = rows["zigbee_decode"]
    assert row["state"] != "ready" and row["reason"], row
    assert row["reason"].startswith("no decoder of its own"), row["reason"]
    c, bw = box_on(page, url, secret, "ism", 2_200_000)
    assert in_ranges(row, c - bw / 2, c + bw / 2), f"box {c} {bw}"
    item = menu_item(page, "zigbee_decode")
    expect(item).to_have_text("Zigbee")
    expect(item).to_have_attribute("aria-disabled", "true", timeout=10_000)
    expect(item).to_have_attribute("title", row["reason"])
    root = page.locator("#ctx")
    for mode, label in NO_DECODER_ENTRIES:
        entry = root.locator(f'.ctx-item[data-action="{mode}"]')
        if mode in rows:
            expect(entry).to_have_count(1)
            expect(entry).to_have_text(label)
        else:
            expect(entry).to_have_count(0)
    sent = []
    page.on("request", lambda r: sent.append(r.post_data or "") if r.url.endswith("/op") else None)
    item.click(force=True)
    page.wait_for_timeout(500)
    assert not any('"job_start"' in b for b in sent), sent
    assert not running_jobs(url, secret, "zigbee_decode", "ism")
    close_menu(page)


def scenario_a_decode_entry_falls_elsewhere_off_its_band(page, url, secret):
    # Off its band (a box at 100 MHz, wide enough for the row), Bluetooth LE stands under the
    # Decode submenu's `elsewhere` heading, fully usable, as every decoder does off its ranges.
    row = mode_rows(url, secret)["ble_decode"]
    need = row["band"].get("min_hz") or row["band"]["bandwidth_hz"]
    c, bw = box_on(page, url, secret, "video", need * 1.1)
    assert bw >= need and not in_ranges(row, c - bw / 2, c + bw / 2), f"box {c} {bw}"
    wait_until(lambda: menu_side(page, "ble_decode") == "elsewhere", 5.0, "Bluetooth LE elsewhere")
    item = menu_item(page, "ble_decode")
    expect(item).to_have_text("Bluetooth LE")
    expect(item).not_to_have_attribute("aria-disabled", "true")
    close_menu(page)


def scenario_a_decode_entry_widens_a_narrow_box_to_its_row(page, url, secret):
    # A box narrower than the row's narrowest (1 MHz at 2426 MHz, Bluetooth LE's `min_hz` 2 MHz)
    # still offers the entry in the Decode group, not under `elsewhere`: like the older decoder
    # entries, its job is widened to the row's narrowest, read from the row, and starts 2 MHz wide.
    row = mode_rows(url, secret)["ble_decode"]
    need = row["band"].get("min_hz") or row["band"]["bandwidth_hz"]
    assert need == 2_000_000, row["band"]
    c, bw = box_on(page, url, secret, "ism", 1_000_000)
    assert bw < need and abs(c - 2_426_000_000) < 200_000, f"box {c} {bw}"
    wait_until(lambda: menu_side(page, "ble_decode") == "near", 5.0, "Bluetooth LE near")
    item = menu_item(page, "ble_decode")
    expect(item).to_have_text("Bluetooth LE")
    expect(item).not_to_have_attribute("aria-disabled", "true")
    try:
        with page.expect_request(is_op("job_start")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        got = (body["kind"], body["source"], body["center_hz"], body["bandwidth_hz"])
        assert got == ("ble_decode", "ism", c, need), body
        jobs = wait_until(lambda: running_jobs(url, secret, "ble_decode", "ism"), 15,
                          "a ble_decode job on ism")
        assert len(jobs) == 1 and jobs[0]["tuning"]["bandwidth_hz"] == need, jobs
    finally:
        for j in running_jobs(url, secret, "ble_decode", "ism"):
            stop_job(url, secret, j["id"])


def scenario_submenus_wait_for_the_pointer_to_rest(page, url, secret):
    # Hover intent: with Listen's submenu open, a pointer crossing Measure and Plans on its
    # way into Listen's panel leaves the panel open; resting on Measure past the dwell switches.
    # The crossing (the pointer entering and leaving Measure and Plans, then entering Listen's
    # last entry) is dispatched in one page task, so no dwell can fire between its steps however
    # slow the runner; one left pending would fire within the wait after it.
    menu = open_menu_on_tone(page, url, secret, MENU_SPAN_PLAIN_S)
    still_menu(menu)
    page.evaluate("() => { const m = document.getElementById('ctx'); m.style.left = '100px';"
                  " m.style.top = '120px'; }")
    listen = menu.locator('.ctx-sub[data-group="listen"]')
    measure = menu.locator('.ctx-sub[data-group="measure"]')

    def centre(loc):
        b = loc.bounding_box()
        return b["x"] + b["width"] / 2, b["y"] + b["height"] / 2

    at_measure = centre(menu.locator('.ctx-item[data-group="measure"]'))
    menu.locator('.ctx-item[data-group="listen"]').hover()
    expect(listen).to_be_visible()
    last = listen.locator(".ctx-item").last
    page.evaluate("""() => {
      const m = document.getElementById('ctx');
      const at = (s) => m.querySelector(s);
      const fire = (el, type) => el.dispatchEvent(new PointerEvent(type, {pointerType: 'mouse'}));
      fire(at('.ctx-item[data-group="listen"]'), 'pointerleave');
      for (const g of ['measure', 'plans']) {
        fire(at(`.ctx-item[data-group="${g}"]`), 'pointerenter');
        fire(at(`.ctx-item[data-group="${g}"]`), 'pointerleave');
      }
      const items = m.querySelectorAll('.ctx-sub[data-group="listen"] .ctx-item');
      fire(items[items.length - 1], 'pointerenter');
    }""")
    page.wait_for_timeout(400)
    expect(listen).to_be_visible()
    expect(measure).to_be_hidden()
    expect(last).to_be_visible()
    # Resting on Measure past the dwell switches.
    last.hover()
    page.mouse.move(*at_measure)
    expect(measure).to_be_visible()
    expect(listen).to_be_hidden()
    close_menu(page)


def scenario_submenus_beside_their_opener_in_every_theme(page, url, secret):
    # Under every built-in theme (one makes the menu a containing block): a submenu stands at
    # its opener's side with its top at the opener's, and at the right and bottom edges it
    # opens on the other side and stays inside the viewport. A short viewport scrolls it.
    themes = sorted(os.listdir(os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(
        os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))), "themes")))
    show_tone_waterfall(page, url, secret)
    wait_span(page, MENU_SPAN_S)
    menu = page.locator("#ctx")
    listen = menu.locator('.ctx-sub[data-group="listen"]')
    opener = menu.locator('.ctx-item[data-group="listen"]')
    vw, vh = page.evaluate("[innerWidth, innerHeight]")

    def place(left=None, right=None, bottom=False):
        page.evaluate("""([l, r, b]) => { const m = document.getElementById('ctx');
            if (l !== null) m.style.left = l + 'px';
            if (r !== null) m.style.left = (innerWidth - m.offsetWidth - r) + 'px';
            m.style.top = b ? (innerHeight - m.offsetHeight - 2) + 'px' : '120px'; }""",
                      [left, right, bottom])

    for theme in themes:
        run_cmd(page, f"view set theme {theme}")
        page.wait_for_function("""(t) => { const l = document.getElementById('theme-css');
            return document.documentElement.dataset.theme === t
              && (!l || ((l.getAttribute('href') || '').includes('/' + t + '/') && !!l.sheet)); }""",
                               arg=theme)
        drag_menu(page)
        still_menu(menu)
        place(left=40)
        opener.click()
        expect(listen).to_be_visible()
        m, o, sb = menu.bounding_box(), opener.bounding_box(), listen.bounding_box()
        assert abs(sb["x"] - (m["x"] + m["width"])) <= 3, f"{theme}: {sb} beside {m}"
        assert abs(sb["y"] - o["y"]) <= 12, f"{theme}: {sb} level with {o}"
        close_menu(page)
        drag_menu(page)
        still_menu(menu)
        place(right=2, bottom=True)
        opener.click()
        expect(listen).to_be_visible()
        m, sb = menu.bounding_box(), listen.bounding_box()
        assert sb["x"] >= 0 and sb["y"] >= 0 and sb["x"] + sb["width"] <= vw + 0.5 \
            and sb["y"] + sb["height"] <= vh + 0.5, f"{theme}: {sb} leaves the viewport"
        assert sb["x"] + sb["width"] <= m["x"] + 3, f"{theme}: {sb} not left of {m}"
        close_menu(page)
    # A viewport shorter than the panel: it scrolls, and the keys bring the focus into view.
    drag_menu(page)
    still_menu(menu)
    place(left=100)
    page.set_viewport_size({"width": WIDE["width"], "height": 240})
    opener.click()
    expect(listen).to_be_visible()
    sb = listen.bounding_box()
    assert sb["height"] <= 240, f"panel {sb} taller than the viewport"
    assert listen.evaluate("p => p.scrollHeight > p.clientHeight"), "the panel does not scroll"
    page.keyboard.press("ArrowUp")  # from the first entry to the last
    last = listen.locator(".ctx-item").last
    expect(last).to_be_focused()
    lb, sb = last.bounding_box(), listen.bounding_box()
    assert lb["y"] >= sb["y"] - 1 and lb["y"] + lb["height"] <= sb["y"] + sb["height"] + 1, \
        f"focused {lb} outside the panel {sb}"
    page.set_viewport_size(WIDE)
    close_menu(page)


# A submenu panel's children in order: an entry's data-action, or `sep:<heading>`.
NEXT_SEQ_JS = """(p) => [...p.children].map((e) =>
  e.classList.contains('ctx-sep') ? 'sep:' + e.textContent : e.dataset.action)"""


def scenario_job_menu_offers_next_steps_from_outline_and_row(page, url, secret):
    # A running demodulator's menu (its outline's right-click, or its row's ⋯) offers its
    # next steps under Next, from the same table as the box menu: Identify on the job's band
    # sends job_start with the job's centre and source. An fm_demod offers no Stereo.
    select_source(page, url, secret, "tone")
    page.wait_for_function("() => window.zetaTest.wf().painted > 30", timeout=15_000)
    job = start_job(url, secret, "fm_demod", "tone", 100_001_000, 12_500, deviation_hz=5000)
    ids = []
    try:
        ol = page.locator(f'#waterfall .outline[data-key="{job}"]')
        page.evaluate("window.zetaTest.poll()")
        expect(ol).to_have_count(1)
        ol.click(button="right")
        menu = page.locator("#ctx-outline")
        expect(menu).to_be_visible()
        expect(menu.locator('.ctx-item[data-action="stereo"]')).to_have_count(0)
        nxt = "els => els.map(e => e.dataset.action)"
        from_outline = menu.locator('.ctx-sub[data-group="next"] .ctx-item').evaluate_all(nxt)
        for want in ("listen", "transcribe", "classify", "identify", "measure", "watch"):
            assert want in from_outline, f"next steps {from_outline}"
        # Listen and Transcribe first, then the band steps under their heading.
        seq = menu.locator('.ctx-sub[data-group="next"]').evaluate(NEXT_SEQ_JS)
        assert seq[:3] == ["listen", "transcribe", "sep:On its band"] \
            and "sep:On its band" not in seq[3:], f"Next {seq}"
        with page.expect_request(is_op("job_start")) as req:
            menu_click(page, "identify", "#ctx-outline")
        body = json.loads(req.value.post_data)
        assert (body["kind"], body["source"], body["center_hz"]) == \
            ("identify", "tone", 100_001_000), f"identify {body}"
        expect(menu).to_be_hidden()
        wait_until(lambda: running_jobs(url, secret, "identify", "tone"), 5.0, "an identify")
        ids = [j["id"] for j in running_jobs(url, secret, "identify", "tone")]
        # The row's ⋯ opens the same menu for the job.
        page.evaluate("window.zetaTest.poll()")
        job_row(page, job).locator("button.more").click()
        expect(menu).to_be_visible()
        expect(page.locator("#ctx-outline-footer")).to_contain_text(f"job={job} ")
        assert menu.evaluate(FIRST_LEVEL_JS) == \
            ["fit", "group:width", "denoise", "group:next", "stop"], menu.evaluate(FIRST_LEVEL_JS)
        from_row = menu.locator('.ctx-sub[data-group="next"] .ctx-item').evaluate_all(nxt)
        assert from_row == from_outline, f"row {from_row} outline {from_outline}"
        close_menu(page, "#ctx-outline")
    finally:
        for j in ids:
            stop_job(url, secret, j)
        stop_job(url, secret, job)


def scenario_submenus_stay_inside_the_viewport(page, url, secret):
    # A submenu opens towards the inline end (right, ltr; left, rtl), on the other side when
    # there is no room there, shifted up when it would leave the bottom; the same in rtl
    # mirrored.
    def place_menu(left=None, right=None, bottom=False):
        page.evaluate("""([l, r, b]) => { const m = document.getElementById('ctx');
            if (l !== null) m.style.left = l + 'px';
            if (r !== null) m.style.left = (innerWidth - m.offsetWidth - r) + 'px';
            m.style.top = b ? (innerHeight - m.offsetHeight - 2) + 'px' : '120px'; }""",
                      [left, right, bottom])

    def inside(b):
        vw, vh = page.evaluate("[innerWidth, innerHeight]")
        return b["x"] >= 0 and b["y"] >= 0 and b["x"] + b["width"] <= vw + 0.5 \
            and b["y"] + b["height"] <= vh + 0.5

    # modes_list is held until a submenu is open in a menu standing past the bottom edge: the
    # repaint its answer brings keeps the menu inside the viewport and then places the open
    # submenu beside its opener (not where the menu stood before).
    held = []

    def hold(r):
        if '"modes_list"' in (r.request.post_data or ""):
            held.append(r)
        else:
            r.continue_()

    page.route("**/op", hold)
    try:
        menu = open_menu_on_tone(page, url, secret, MENU_SPAN_PLAIN_S)
        listen = menu.locator('.ctx-sub[data-group="listen"]')
        opener = menu.locator('.ctx-item[data-group="listen"]')
        assert held, "modes_list was not asked"
        place_menu(left=40)
        opener.click()
        expect(listen).to_be_visible()
        page.evaluate("""() => { document.getElementById('ctx').style.top = (innerHeight - 30) + 'px';
            document.querySelector('#ctx .ctx-sub[data-group="listen"]').dataset.stale = '1'; }""")
        for r in held:
            r.continue_()
        held.clear()
        page.wait_for_function("""() => { const p = document.querySelector(
            '#ctx .ctx-sub[data-group="listen"]'); return !!p && !p.dataset.stale && !p.hidden; }""")
    finally:
        page.unroute("**/op", hold)
        for r in held:
            r.continue_()
    still_menu(menu)
    vw, vh = page.evaluate("[innerWidth, innerHeight]")
    m, o, sb = menu.bounding_box(), opener.bounding_box(), listen.bounding_box()
    assert m["y"] + m["height"] <= vh + 0.5, f"menu {m} past the bottom {vh}"
    want = max(0, min(o["y"] - 5, vh - sb["height"]))
    assert abs(sb["y"] - want) <= 2 and inside(sb), f"submenu {sb} for opener {o} ({want})"
    # A panel is as wide as its widest entry's one line, with a long label, on the first open
    # and on opening it again after another group's.
    place_menu(left=40)
    listen.locator(".ctx-item").last.evaluate(
        "e => { e.textContent = 'Transcribe ' + 'a rather long entry label '.repeat(3); }")
    fit_js = """(p) => {
      const items = [...p.querySelectorAll('.ctx-item')];
      const one = items.map((i) => {
        const c = i.cloneNode(true);
        Object.assign(c.style, {width: 'max-content', position: 'absolute', visibility: 'hidden'});
        p.append(c);
        const r = c.getBoundingClientRect();
        c.remove();
        return {w: r.width, h: r.height, got: i.getBoundingClientRect().height};
      });
      const s = getComputedStyle(p);
      const inner = p.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight);
      return {inner, natural: Math.max(...one.map((x) => x.w)),
              wrapped: one.filter((x) => x.got > x.h + 1).length};
    }"""
    for n in range(2):
        opener.click()
        expect(listen).to_be_visible()
        got = listen.evaluate(fit_js)
        assert got["wrapped"] == 0 and abs(got["inner"] - got["natural"]) <= 1, (n, got)
        menu.locator('.ctx-item[data-group="measure"]').click()
        expect(menu.locator('.ctx-sub[data-group="measure"]')).to_be_visible()
        expect(listen).to_be_hidden()
    page.keyboard.press("Escape")
    place_menu(right=2, bottom=True)
    opener.hover()
    expect(listen).to_be_visible()
    m, sb = menu.bounding_box(), listen.bounding_box()
    assert inside(sb), f"submenu {sb} leaves the viewport"
    assert sb["x"] + sb["width"] <= m["x"] + 2, f"submenu {sb} not left of the menu {m}"
    page.keyboard.press("Escape")
    page.keyboard.press("Escape")
    expect(menu).to_be_hidden()
    run_cmd(page, "view set dir rtl")
    expect(page.locator("html")).to_have_attribute("dir", "rtl")
    menu = drag_menu(page)
    still_menu(menu)
    place_menu(left=500)
    opener.hover()
    expect(listen).to_be_visible()
    m, sb = menu.bounding_box(), listen.bounding_box()
    assert sb["x"] + sb["width"] <= m["x"] + 2, f"rtl: submenu {sb} not left of the menu {m}"
    page.mouse.move(2, 2)
    page.keyboard.press("Escape")
    place_menu(left=2)
    opener.hover()
    expect(listen).to_be_visible()
    m, sb = menu.bounding_box(), listen.bounding_box()
    assert inside(sb) and sb["x"] >= m["x"] + m["width"] - 2, f"rtl at the edge: {sb} {m}"
    page.keyboard.press("Escape")
    page.keyboard.press("Escape")


def scenario_identify_from_a_box_shows_candidates(page, url, secret):
    # Identify on the POCSAG page: the box (widened to 12.5 kHz) sits on a POCSAG centre, so
    # pocsag_decode is tried first and its proof shows as a candidate ribbon; the proved
    # child keeps running and is stopped here.
    select_source(page, url, secret, "pocsag")
    page.wait_for_function("() => window.zetaTest.wf().painted > 30", timeout=15_000)
    menu = drag_menu(page)
    try:
        menu_click(page, "identify")
        expect(menu).to_be_hidden()
        ribbon = page.locator("#waterfall .ov-ribbon.candidate", has_text="pocsag_decode: proved")
        expect(ribbon.first).to_be_visible(timeout=10_000)
        # The verdict event is kept as a transcript line, not only a passing ribbon.
        expect(page.locator("#transcript .line.note", has_text="identify ").filter(
            has_text=re.compile(r"POCSAG at 148\.\d{4} MHz: "))).to_have_count(1, timeout=10_000)
        # The suite's `fake_pos` row (ui.rs) is too wide for this box: never tried here.
        cands = page.locator("#waterfall .ov-ribbon.candidate").all_text_contents()
        tried = [c for c in cands if c.startswith("fake_pos:") and "skipped_band" not in c]
        assert not tried, f"fake_pos tried by identify: {cands}"
    finally:
        for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]:
            if (j["source"] == "pocsag" and j["kind"] in ("identify", "pocsag_decode")
                    and j["state"]["status"] == "running"):
                stop_job(url, secret, j["id"])


def running_watch_jobs(url, secret, source):
    jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
    return [j for j in jobs if j["kind"] == "watch" and j["source"] == source
            and j["state"]["status"] == "running"]


def scenario_watch_entry_starts_a_watch_and_outlines_its_band(page, url, secret):
    menu = open_menu_on_tone(page, url, secret)
    expect(menu_item(page, "watch")).to_have_text("Watch this band")
    footer = page.locator("#ctx-footer").text_content()
    m = re.search(r"center_hz=(\d+) bandwidth_hz=(\d+)", footer)
    menu_click(page, "watch")
    expect(menu).to_be_hidden()
    watches = []
    try:
        wait_until(lambda: running_watch_jobs(url, secret, "tone"), 5.0, "a running watch")
        watches = running_watch_jobs(url, secret, "tone")
        assert len(watches) == 1, f"watch jobs on tone: {watches}"
        t = watches[0]["tuning"]
        assert (t["center_hz"], t["bandwidth_hz"]) == (int(m.group(1)), int(m.group(2))), \
            f"tuning {t} for footer {footer!r}"
        el = page.locator(f'#waterfall .outline[data-key="{watches[0]["id"]}"]')
        page.evaluate("window.zetaTest.poll()")
        expect(el).to_have_count(1)
        expect(page.locator(f'#waterfall .job-tag[data-job="{watches[0]["id"]}"] .kind')
               ).to_have_text("watch")
        expect(el.locator(".outline-handle")).to_have_count(0)
        assert "retunable" not in (el.get_attribute("class") or "")
    finally:
        for j in watches:
            stop_job(url, secret, j["id"])


def scenario_owned_jobs_are_hidden_from_the_jobs_pane(page, url, secret):
    select_source(page, url, secret, "tone")
    page.wait_for_function("() => window.zetaTest.wf().painted > 30", timeout=15_000)
    cur = current_capture(url, secret, "tone")
    watch = start_job(url, secret, "watch", "tone", cur["center_hz"], cur["bandwidth_hz"])
    try:
        graph = http_json(url, secret, "/op", {"op": "graph_get", "job": watch})["value"]
        detect = [n for n in graph["nodes"] if n["kind"] == "detect"]
        assert len(detect) == 1, f"detect nodes: {graph['nodes']}"
        detect[0]["params"].update({"width_hz": [0, 48000], "persist_ms": 500, "gone_ms": 60000,
                                      "dc_mask_hz": 0})
        http_json(url, secret, "/op", {"op": "graph_put", "job": watch, "graph": graph})

        def owned():
            jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
            return [j for j in jobs if j.get("owner") == watch
                    and j["state"]["status"] == "running"]

        wait_until(owned, 20.0, "a running job owned by the watch")
        child = owned()[0]["id"]
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f'#jobs .job[data-id="{watch}"]')).to_have_count(1)
        expect(page.locator(f'#jobs .job[data-id="{child}"]')).to_have_count(0)
        expect(page.locator(f'#waterfall .outline[data-key="{child}"]')).to_have_count(0)
        expect(page.locator("#waterfall .ov-mark")).not_to_have_count(0)
    finally:
        stop_job(url, secret, watch)
        for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]:
            if j.get("owner") == watch and j["state"]["status"] == "running":
                stop_job(url, secret, j["id"])


def detect_params(url, secret, job):
    """The params of `job`'s `detect` node (graph_get)."""
    graph = http_json(url, secret, "/op", {"op": "graph_get", "job": job})["value"]
    detect = [n for n in graph["nodes"] if n["kind"] == "detect"]
    return detect[0]["params"] if len(detect) == 1 else None


def scenario_decode_across_entry_starts_a_watch_with_modes(page, url, secret):
    # Plan 31 spec 4.7, 7.3: the box menu's "Decode across this band…" lists the ready rows
    # that fit the box; one click starts a watch with `modes` on its `detect` node, whose
    # decoder folds under the watch's row and whose subjects merge into one table per watch.
    select_source(page, url, secret, "pocsag")
    wait_span(page, 1.2)
    menu = drag_menu(page, 0.25, 0.75)
    entry = menu_item(page, "decode_across")
    expect(entry).to_have_text("Decode across this band…")
    sub = page.locator('#ctx .ctx-sub[data-for="decode_across"]')
    expect(sub).to_be_hidden()
    entry.click()
    item = sub.locator('.ctx-item[data-mode="pocsag_decode"]')
    expect(item).to_have_text("Decode POCSAG pagers across this band")
    # A ready row wider than the box (RDS's 200 kHz) is not offered.
    expect(sub.locator('.ctx-item[data-mode="rds_decode"]')).to_have_count(0)
    item.click()
    expect(menu).to_be_hidden()
    watch = None
    try:
        def detected():
            ws = running_watch_jobs(url, secret, "pocsag")
            if len(ws) != 1:
                return None
            p = detect_params(url, secret, ws[0]["id"])
            return ws[0]["id"] if p and p.get("modes") == ["pocsag_decode"] else None

        watch = wait_until(detected, 10.0, "a watch on pocsag with modes [pocsag_decode]")
        p = detect_params(url, secret, watch)
        assert p["persist_ms"] == 500 and p["width_hz"] == [6250, 25000], p
        expect(page.locator("#transcript .line", has_text="graph_put")).not_to_have_count(0)
        # The fixture's page sits on the capture centre, which `detect` masks (a real radio's DC
        # spike), and its clean FSK reads as two sub-kHz tones under the 0.5x width floor: the
        # test seeds the row's known channel (148.6375 MHz) instead of waiting for a detection.
        graph = http_json(url, secret, "/op", {"op": "graph_get", "job": watch})["value"]
        next(n for n in graph["nodes"] if n["kind"] == "detect")["params"]["seed_known"] = True
        http_json(url, secret, "/op", {"op": "graph_put", "job": watch, "graph": graph})

        def decoder():
            jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
            w = next((j for j in jobs if j["id"] == watch), None)
            kept = [d["job"] for d in (((w or {}).get("context") or {}).get("watch") or {})
                    .get("decoding", [])]
            return next((j["id"] for j in jobs if j["kind"] == "pocsag_decode"
                         and j["source"] == "pocsag" and j["state"]["status"] == "running"
                         and j["id"] in kept), None)

        dec = wait_until(decoder, 20.0, "a pocsag_decode the watch keeps")
        page.evaluate("window.zetaTest.poll()")
        group = page.locator(f'#jobs .job-group[data-plan="{watch}"][data-kind="watch"]')
        expect(group).to_have_count(1)
        expect(group.locator(f'.job[data-id="{dec}"]')).to_have_count(1)
        expect(group.locator("> summary")).to_have_text(
            re.compile(r"pocsag_decode × 1 decoding, 0 waiting"))
        expect(group.locator(f'> summary .job[data-id="{watch}"]')).to_have_count(1)
        open_subjects(page)
        sec = page.locator(f'#subjects section.subject-job[data-job="{watch}"]')
        expect(sec).to_have_count(1)
        expect(sec.locator("h3")).to_have_text(f"watch {watch[-6:]} · addresses")
        expect(sec.locator('th[data-col="channel"]')).to_have_count(1)
        row = sec.locator('tr.subject[data-key="1234567"]')
        expect(row).to_have_count(1, timeout=20_000)
        expect(row.locator('td[data-col="channel"]')).to_have_text("148.6375")
        expect(page.locator(f'#subjects section.subject-job[data-job="{dec}"]')).to_have_count(0)
    finally:
        for w in running_watch_jobs(url, secret, "pocsag"):
            stop_job(url, secret, w["id"])
        wait_until(lambda: not running_jobs(url, secret, "pocsag_decode", "pocsag"), 10.0,
                   "no pocsag_decode left after the watch stopped")


def set_running(url, secret, set_id):
    """`set_id`'s running instance from `set_list` (null when it does not run)."""
    sets = http_json(url, secret, "/op", {"op": "set_list"})["value"]
    return next(s for s in sets if s["id"] == set_id)["running"]


def scenario_set_menu_starts_a_set_and_groups_its_jobs(page, url, secret):
    # Plan 31 spec 5.5, 7.3: "Start set…" opens a role → source picker and sends set_start;
    # the set's jobs fold under one group titled by the set's name, every member listed
    # whichever source is shown, counted per source in the summary; the group's Stop is
    # set_stop after a confirm.
    menu = open_menu_on_tone(page, url, secret)
    entry = menu_item(page, "set")
    expect(entry).to_have_text("Start set…")
    entry.click()
    expect(menu).to_be_hidden()
    form = page.locator("#ctx-set")
    expect(form).to_be_visible()
    form.locator("select.set-pick").select_option("two_sources")
    expect(form.locator('select[data-role="a"]')).to_have_value("tone")
    expect(form.locator('select[data-role="b"]')).to_have_value("")
    form.locator('select[data-role="b"]').select_option("cb")
    try:
        with page.expect_request(lambda r: r.method == "POST" and r.url.endswith("/op")
                                 and (r.post_data or "").find('"set_start"') >= 0) as req:
            form.locator("button.start").click()
        body = json.loads(req.value.post_data)
        assert body == {"op": "set_start", "set": "two_sources",
                        "radios": {"a": "tone", "b": "cb"}, "members": None,
                        "replace": []}, f"set_start {body}"
        expect(form).to_be_hidden()

        def running():
            r = set_running(url, secret, "two_sources")
            ms = (r or {}).get("members", [])
            return r if len(ms) == 2 and all(m["state"] == "running" for m in ms) else None

        inst = wait_until(running, 10.0, "two_sources running with 2 members")
        assert inst["radios"] == {"a": "tone", "b": "cb"}, inst
        job_of = {m["id"]: m["job"] for m in inst["members"]}
        line = page.locator("#transcript .line.op", has_text="set_start")
        expect(line.first).to_contain_text(
            "ok (2 started, 0 existing, 0 refused, 0 warnings)")
        page.evaluate("window.zetaTest.poll()")
        group = page.locator('#jobs .job-group[data-plan="two_sources"][data-kind="set"]')
        expect(group).to_have_count(1)
        expect(group.locator("> summary .group-text")).to_have_text(
            re.compile(r"Two sources \(UI tests\) · 1 on tone, \+1 on cb"))
        expect(group.locator(f'.job[data-id="{job_of["m"]}"]')).to_have_count(1)
        expect(group.locator(f'.job[data-id="{job_of["cb20"]}"]')).to_have_count(1)
        # On cb the same group lists both, counting the CB channel first.
        page.click('.src-tab[data-id="cb"]')
        expect(page.locator('.src-tab[data-id="cb"]')).to_have_attribute("aria-selected", "true")
        page.evaluate("window.zetaTest.poll()")
        group = page.locator('#jobs .job-group[data-plan="two_sources"][data-kind="set"]')
        expect(group.locator("> summary .group-text")).to_have_text(
            re.compile(r"Two sources \(UI tests\) · 1 on cb, \+1 on tone"))
        expect(group.locator(f'.job[data-id="{job_of["cb20"]}"]')).to_have_count(1)
        expect(group.locator(f'.job[data-id="{job_of["m"]}"]')).to_have_count(1)
        # The group's Stop asks first, then sends set_stop.
        stop = group.locator("> summary button.stop")
        expect(stop).to_have_text("Stop")
        stop.click()
        expect(stop).to_have_text("Stop set?")
        assert set_running(url, secret, "two_sources") is not None, "stopped on one click"
        stop.click()
        wait_until(lambda: set_running(url, secret, "two_sources") is None, 10.0,
                   "two_sources no longer running")
        wait_until(lambda: not running_jobs(url, secret, "measure", "tone")
                   and not running_jobs(url, secret, "fm_demod", "cb"), 10.0,
                   "no measure on tone and no fm_demod on cb after set_stop")
        expect(page.locator("#transcript .line.op", has_text="set_stop").first).to_contain_text(
            "ok (2 stopped, 0 ended, 0 failed)")
    finally:
        try:
            http_json(url, secret, "/op", {"op": "set_stop", "set": "two_sources"})
        except Exception:  # noqa: BLE001 - best-effort cleanup
            pass


def scenario_adsb_entry_asks_for_2400_khz(page, url, secret):
    # ADS-B always asks for 2.4 MHz, whatever was selected; the 48 kHz tone cannot serve it,
    # so the node refuses with out_of_range naming bandwidth_hz and the transcript says so.
    # The tone is outside the row's range: the entry stands under Decode's `elsewhere`.
    open_menu_on_tone(page, url, secret)
    wait_until(lambda: menu_side(page, "adsb_decode") == "elsewhere", 5.0, "ADS-B elsewhere")
    def is_adsb_start(r):
        if r.method != "POST" or not r.url.endswith("/op"):
            return False
        try:
            body = json.loads(r.post_data or "")
        except ValueError:
            return False
        return body.get("op") == "job_start" and body.get("kind") == "adsb_decode"
    try:
        with page.expect_request(is_adsb_start) as req:
            menu_click(page, "adsb_decode")
        body = json.loads(req.value.post_data)
        assert body["bandwidth_hz"] == 2_400_000, f"job_start {body}"
        # The op's own head says bandwidth_hz=2400000: match the error after the arrow.
        line = page.locator("#transcript .line", has_text="job_start kind=adsb_decode")
        expect(line.first).to_contain_text(
            re.compile(r"bandwidth_hz=2400000 .*→ out_of_range\b.*\bbandwidth_hz\b"))
        expect(line.first).to_have_class(re.compile(r"\berror\b"))
    finally:
        for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]:
            if j["kind"] == "adsb_decode" and j["state"]["status"] == "running":
                stop_job(url, secret, j["id"])


def open_menu_on_wfm(page, url, secret):
    """Show the `wfm` source and open the menu on a selection over most of its band (the
    middle 80 %, about 190 kHz) and every painted column: about 1.5 s, at least 1 s (a
    classification of 240 kHz IQ takes about 15 s a second of span in a debug build)."""
    select_source(page, url, secret, "wfm")
    page.wait_for_function("() => window.zetaTest.wf().painted > 55", timeout=15_000)
    return drag_menu(page, 0.10, 0.90)


def scenario_wfm_decode_plays_audio(page, url, secret):
    menu = open_menu_on_wfm(page, url, secret)
    menu_click(page, "wfm_demod")
    expect(menu).to_be_hidden()
    jobs = []
    try:
        expect(page.locator("#transcript .line.op",
                            has_text=re.compile(r"^job_start kind=wfm_demod source=wfm .*"
                                                r"deviation_hz=75000 → job ")).first).to_be_visible()
        jobs = [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
                if j["kind"] == "wfm_demod" and j["source"] == "wfm"
                and j["state"]["status"] == "running"]
        assert len(jobs) == 1, f"wfm_demod jobs on wfm: {jobs}"
        row = job_row(page, jobs[0]["id"])
        play = row.locator("button.play")
        expect(play).to_have_text("▶")
        play.click()
        # The first frames of a demod on this 240 kHz source take 4-7 s in a debug build.
        page.wait_for_function(
            "() => window.zetaAudio && window.zetaAudio.framesPlayed > 0", timeout=15_000)
        rate = page.evaluate("window.zetaAudio.lastRate")
        assert rate == 48_000, f"audio header sample_rate_hz {rate!r}"
        page.evaluate("window.zetaTest.poll()")
        expect(row.locator("button.play")).to_have_text("■")
        row.locator("button.play").click()
        expect(row.locator("button.play")).to_have_text("▶")
    finally:
        for j in jobs:
            stop_job(url, secret, j["id"])


def scenario_wfm_stereo_toggle_plays_two_channels(page, url, secret):
    # The outline menu's Stereo entry (wfm_demod only) is a graph_put of the job's own graph
    # with `stereo: true` on its wfm_demod node; the relaunched job's audio has two channels
    # and plays as two, and its context carries the pilot reading.
    select_source(page, url, secret, "wfm")
    job = start_job(url, secret, "wfm_demod", "wfm", 104_900_000, 200_000)
    try:
        ol = page.locator(f'#waterfall .outline[data-key="{job}"]')
        page.evaluate("window.zetaTest.poll()")
        expect(ol).to_have_count(1)
        ol.click(button="right")
        menu = page.locator("#ctx-outline")
        expect(menu).to_be_visible()
        expect(menu.locator('.ctx-item[data-action="denoise"]')).to_be_hidden()
        item = menu_item(page, "stereo", "#ctx-outline")
        expect(item).to_have_text("Stereo on")
        with page.expect_request(is_op("graph_put")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        demod = [n for n in body["graph"]["nodes"] if n["kind"] == "wfm_demod"]
        assert body["job"] == job and len(demod) == 1 and demod[0]["params"]["stereo"] is True, \
            f"stereo put {body}"
        expect(menu).to_be_hidden()
        expect(page.locator("#transcript .line.note", has_text="wfm_demod: stereo on")) \
            .to_have_count(1)

        def stereo_running():
            r = job_record(url, secret, job)
            return (r["state"]["status"] == "running"
                    and [n for n in r["graph"]["nodes"]
                         if n["kind"] == "wfm_demod"][0]["params"]["stereo"] is True)
        wait_until(stereo_running, 5.0, "stereo applied")
        # The fixture carries a pilot: the job's context reads it.
        wait_until(lambda: "pilot_db" in job_record(url, secret, job)["context"].get("wfm", {}),
                   15.0, "job_context.wfm")
        row = job_row(page, job)
        row.locator("button.play").click()
        # The first frames of a demod on this 240 kHz source take 4-7 s in a debug build.
        page.wait_for_function(
            "() => window.zetaAudio && window.zetaAudio.framesPlayed > 0", timeout=15_000)
        assert page.evaluate("window.zetaAudio.lastChannels") == 2, "audio header channels"
        assert page.evaluate("window.zetaAudio.lastRate") == 48_000
        page.evaluate("window.zetaTest.poll()")
        row.locator("button.play").click()
        expect(row.locator("button.play")).to_have_text("▶")
        ol.click(button="right")
        item = menu_item(page, "stereo", "#ctx-outline")
        expect(item).to_have_text("Stereo off")
        # Stereo off: the mono run clears the pilot reading the stereo run left.
        with page.expect_request(is_op("graph_put")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        assert [n for n in body["graph"]["nodes"]
                if n["kind"] == "wfm_demod"][0]["params"]["stereo"] is False, f"put {body}"
        expect(page.locator("#transcript .line.note", has_text="wfm_demod: stereo off")) \
            .to_have_count(1)
        wait_until(lambda: "wfm" not in job_record(url, secret, job)["context"], 10.0,
                   "job_context.wfm cleared")
    finally:
        stop_job(url, secret, job)


def scenario_what_is_this_names_fm_broadcast(page, url, secret):
    menu = open_menu_on_wfm(page, url, secret)
    menu_click(page, "classify")
    expect(menu).to_be_hidden()
    line = page.locator("#transcript .line.op", has_text=re.compile(r"^classify .*→ ok"))
    expect(line.first).to_be_visible(timeout=45_000)
    expect(line.first).to_contain_text("L1 wfm ")
    expect(line.first).to_contain_text("L2 FM Broadcast Radio ")
    l1 = page.locator("#waterfall .ov-label", has_text=re.compile(r"^L1 wfm "))
    l2 = page.locator("#waterfall .ov-label", has_text=re.compile(r"^L2 FM Broadcast Radio "))
    expect(l1).to_have_count(1)
    expect(l2).to_have_count(1)
    expect(l1).to_be_visible()
    expect(l2).to_be_visible()
    # Only the top layer-2 name is drawn, one line under the layer-1 label.
    expect(page.locator('#waterfall .ov-label[data-layer="2"]')).to_have_count(1)
    b1, b2 = l1.bounding_box(), l2.bounding_box()
    assert b1["y"] + b1["height"] <= b2["y"] + 1 and b2["y"] - b1["y"] < 2 * b1["height"] + 4, \
        f"L2 label not one line under L1: {b1} {b2}"
    expect(page.locator("#transcript .line.note", has_text=re.compile(r"^L1 wfm ")).first) \
        .to_be_visible()
    expect(page.locator("#transcript .line.note",
                        has_text=re.compile(r"^L2 FM Broadcast Radio \d\.\d\d")).first).to_be_visible()
    if os.environ.get("ZETA_UI_SHOTS"):
        page.screenshot(path=os.path.join(os.environ["ZETA_UI_SHOTS"], "wfm.png"))


# ---- transcription (speech Task 7) -------------------------------------------------------
# The `speech` source: speech-like bursts, wideband FM, 240 kHz at 104.7 MHz, looping with a
# 2 s pause. The fake daemon hears SPOKEN in every segment.

SPOKEN = "what sources are there"
SPEECH_HZ = 104_700_000
TRANSCRIPT_WITHIN_MS = 20_000


def attached_jobs(url, secret, demod):
    return [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
            if j.get("input") == demod]


def wait_attached(url, secret, demod, within_s=10.0):
    """The one job attached to `demod`, once job_list shows it."""
    deadline = time.monotonic() + within_s
    while True:
        got = attached_jobs(url, secret, demod)
        if got or time.monotonic() > deadline:
            assert len(got) == 1, f"jobs attached to {demod}: {got}"
            return got[0]
        time.sleep(0.2)


def assert_attached_row(page, demod, attached):
    """The attached job's row reads `↳ transcribe`, sits right under its input's row and
    has no play (or Transcribe) button."""
    row = job_row(page, attached)
    expect(row).to_have_class(re.compile(r"\battached\b"))
    expect(row.locator(".kind")).to_have_text("↳ transcribe")
    expect(row.locator("button.play")).to_have_count(0)
    expect(row.locator("button.transcribe")).to_have_count(0)
    under = page.evaluate(
        """(id) => { const r = document.querySelector(`#jobs .job[data-id="${id}"]`);
                     const p = r && r.previousElementSibling;
                     return p ? p.dataset.id : null; }""", attached)
    assert under == demod, f"attached row under {under!r}, want its input {demod!r}"
    return row


def scenario_transcript_ribbon_appears(page, url, secret):
    select_source(page, url, secret, "speech")
    page.wait_for_function("() => window.zetaTest.wf().painted > 55", timeout=15_000)
    menu = drag_menu(page, 0.10, 0.90)
    items = menu.locator(".ctx-item").evaluate_all(
        "els => els.map(e => [e.dataset.action, e.textContent])")
    for entry in TRANSCRIBE_ENTRIES:
        assert list(entry) in items, f"{entry} not in the menu: {items}"
    menu_click(page, "wfm_transcribe")
    clicked = time.monotonic()
    expect(menu).to_be_hidden()
    demod = None
    attached = None
    try:
        expect(page.locator("#transcript .line.op",
                            has_text=re.compile(r"^job_start kind=wfm_demod source=speech .*"
                                                r"deviation_hz=75000 → job ")).first).to_be_visible()
        demods = [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
                  if j["kind"] == "wfm_demod" and j["source"] == "speech"
                  and j["state"]["status"] == "running"]
        assert len(demods) == 1, f"wfm_demod jobs on speech: {demods}"
        demod = demods[0]["id"]
        job = wait_attached(url, secret, demod)
        attached = job["id"]
        assert job["kind"] == "transcribe", f"attached job {job}"
        assert job["tuning"] == demods[0]["tuning"], f"tuning {job['tuning']} vs {demods[0]}"
        expect(page.locator("#transcript .line.op",
                            has_text=re.compile(r"^job_attach kind=transcribe job=" + demod
                                                + r" .*→ job ")).first).to_be_visible()
        assert_attached_row(page, demod, attached)
        ribbon = page.locator("#waterfall .ov-ribbon.transcript", has_text=SPOKEN)
        left_ms = max(1, int(TRANSCRIPT_WITHIN_MS - (time.monotonic() - clicked) * 1000))
        expect(ribbon.first).to_be_visible(timeout=left_ms)
        expect(page.locator(f'#waterfall .job-tag[data-job="{demod}"] .snippet')
               ).to_contain_text(SPOKEN[:20])
        title = ribbon.first.get_attribute("title") or ""
        assert re.search(r"\ben\b", title) and re.search(r"\d+ ms", title), \
            f"ribbon title {title!r} lacks language and duration"
        # The vad transitions are counted in the attached row, never drawn: the count runs
        # ahead of the transcripts (an onset before each), and no ribbon carries one.
        page.wait_for_function(
            """(id) => {
              const e = document.querySelector(`#jobs .job[data-id="${id}"] .events`);
              const shown = document.querySelectorAll('#waterfall .ov-ribbon.transcript').length;
              return !!e && parseInt(e.textContent, 10) > shown;
            }""", arg=attached, timeout=5_000)
        expect(page.locator("#waterfall .ov-ribbon", has_text='"vad"')).to_have_count(0)
        if os.environ.get("ZETA_UI_SHOTS"):
            page.screenshot(path=os.path.join(os.environ["ZETA_UI_SHOTS"], "transcript.png"))
        # Stopping the demodulator ends the attached job: both rows finish.
        job_row(page, demod).locator("button.stop").click()
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f'#jobs .job[data-id="{demod}"] .state')).to_have_text("stopped")
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f'#jobs .job[data-id="{attached}"] .state')).to_have_text("stopped")
    finally:
        for j in (attached, demod):
            if j:
                stop_job(url, secret, j)


def scenario_job_row_transcribe_button(page, url, secret):
    select_source(page, url, secret, "speech")
    demod = start_job(url, secret, "wfm_demod", "speech", SPEECH_HZ, 200_000,
                      deviation_hz=75_000)
    attached = None
    try:
        row = job_row(page, demod)
        button = row.locator("button.transcribe")
        expect(button).to_have_text("Transcribe")
        button.click()
        attached = wait_attached(url, secret, demod)["id"]
        assert_attached_row(page, demod, attached)
        expect(page.locator("#transcript .line.op",
                            has_text=re.compile(r"^job_attach kind=transcribe job=" + demod
                                                + r" .*→ job ")).first).to_be_visible()
    finally:
        for j in (attached, demod):
            if j:
                stop_job(url, secret, j)


def scenario_transcribe_without_backend_fails_visibly(page, url, secret):
    nostt = os.environ.get("ZETA_UI_URL_NOSTT")
    assert nostt, "ZETA_UI_URL_NOSTT (a node without --stt-socket) is not set"
    nostt = nostt.rstrip("/")
    page.set_viewport_size(WIDE)
    login(page, nostt, secret)
    page.click('.src-tab[data-id="speech"]')
    demod = start_job(nostt, secret, "wfm_demod", "speech", SPEECH_HZ, 200_000,
                      deviation_hz=75_000)
    try:
        # job_attach checks the stage's readiness (7e08b62): refused at once, no job made.
        job_row(page, demod).locator("button.transcribe").click()
        expect(page.locator("#transcript .line.error", has_text="speech backend")
               ).not_to_have_count(0)
        assert attached_jobs(nostt, secret, demod) == [], "no attached job on a node without STT"
    finally:
        stop_job(nostt, secret, demod)


# The `dmr` source loops a synthesised repeater (ui.rs `dmr_fixture`): radio 9990001 on slot 1
# and 9990002 on slot 2. No vocoder is installed, so both calls are `silent` `no_vocoder`.
DMR_HZ = 450_000_000


def audio_streams_of(url, secret, job):
    """role (None: the main stream) -> id, for the job's audio streams."""
    return {s.get("role"): s["id"] for s in http_json(url, secret, "/streams")
            if s["kind"] == "audio" and s["provenance"].get("job") == job}


def scenario_voices_pick_a_stream(page, url, secret):
    """A job whose row lists voices has a stream picker: play and Transcribe use the pick."""
    select_source(page, url, secret, "dmr")
    dmr = start_job(url, secret, "dmr_decode", "dmr", DMR_HZ, 12_500)
    nbfm = start_job(url, secret, "fm_demod", "dmr", DMR_HZ + 15_000, 10_000, deviation_hz=2500)
    attached = None
    try:
        row = job_row(page, dmr)
        pick = row.locator("select.voice")
        expect(pick.locator("option")).to_have_text(["main", "slot1", "slot2"], timeout=10_000)
        expect(pick).to_have_value("")
        other = job_row(page, nbfm)
        expect(other.locator("button.play")).to_have_count(1)
        expect(other.locator("select.voice")).to_have_count(0)
        # Transcribe on slot 2 attaches to that voice, and the attached row names it.
        pick.select_option("slot2")
        page.evaluate("window.zetaTest.poll()")
        expect(job_row(page, dmr).locator("select.voice")).to_have_value("slot2")
        job_row(page, dmr).locator("button.transcribe").click()
        job = wait_attached(url, secret, dmr)
        attached = job["id"]
        assert job["stream"] == "slot2", f"attached job {job}"
        expect(page.locator("#transcript .line.op", has_text=re.compile(
            r"^job_attach kind=transcribe job=" + dmr + r" stream=slot2 .*→ job ")).first
        ).to_be_visible()
        expect(job_row(page, attached).locator(".kind")).to_have_text("↳ transcribe (slot2)")
        # Play on slot 1 subscribes to the stream whose role is slot1.
        streams = audio_streams_of(url, secret, dmr)
        assert set(streams) == {None, "slot1", "slot2"}, streams
        job_row(page, dmr).locator("select.voice").select_option("slot1")
        with page.expect_websocket(lambda ws: "format=binary" in ws.url) as audio:
            job_row(page, dmr).locator("button.play").click()
        played = re.search(r"/stream/([^/?]+)\?", audio.value.url).group(1)
        assert played == streams["slot1"], f"subscribed {played}, streams {streams}"
        assert page.evaluate("window.zetaAudio.playing") == dmr
        # A pick while it plays plays the picked stream at once.
        with page.expect_websocket(lambda ws: "format=binary" in ws.url) as audio:
            job_row(page, dmr).locator("select.voice").select_option("")
        played = re.search(r"/stream/([^/?]+)\?", audio.value.url).group(1)
        assert played == streams[None], f"subscribed {played}, streams {streams}"
        job_row(page, dmr).locator("button.play").click()
        wait_until(lambda: page.evaluate("window.zetaAudio.playing") is None, 3.0, "stopped")
        # Both radios are in the subjects table, silent for want of a vocoder.
        open_subjects(page)
        for key in ("9990001", "9990002"):
            expect(subject_row(page, key).locator('td[data-col="silent"]')).to_have_text(
                "no_vocoder", timeout=10_000)
    finally:
        for j in (attached, nbfm, dmr):
            if j:
                stop_job(url, secret, j)


def scenario_job_detail_shows_speech_level(page, url, secret):
    """A voice job's row names its speech level: the row's default (auto), or the one the
    job was started with (off), noted at launch with or without a vocoder."""
    select_source(page, url, secret, "dmr")
    auto = start_job(url, secret, "dmr_decode", "dmr", DMR_HZ, 12_500)
    off = None
    try:
        expect(job_row(page, auto).locator(".tag.level")).to_have_text(
            "speech_level auto", timeout=10_000)
        off = http_json(url, secret, "/op", {
            "op": "job_start", "kind": "dmr_decode", "source": "dmr",
            "center_hz": DMR_HZ + 15_000, "bandwidth_hz": 12_500, "deviation_hz": None,
            "sideband": None, "elastic": False, "replace": [],
            "speech_level": "off"})["value"]
        expect(job_row(page, off).locator(".tag.level")).to_have_text(
            "speech_level off", timeout=10_000)
    finally:
        for j in (off, auto):
            if j:
                stop_job(url, secret, j)


# ---- voice (Task 11) -----------------------------------------------------------------------


def record_and_stop(page, hold_ms):
    """Click #mic, check it records (red dot) for `hold_ms`, then click it again."""
    mic = page.locator("#mic")
    expect(mic).to_be_enabled()
    mic.click()
    expect(mic).to_have_class(re.compile(r"\brecording\b"))
    page.wait_for_timeout(hold_ms)
    mic.click()
    expect(mic).not_to_have_class(re.compile(r"\brecording\b"))


def start_node(build, state_dir, meta, secret, port=0, extra=()):
    """Start `zeta serve` (ZETA_BIN) on 127.0.0.1:`port` with build id `build`, the node's
    `extra` flags before `serve`; (proc, url)."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("ZETA_")}
    env["ZETA_BUILD_ID"] = build
    proc = subprocess.Popen(
        [os.environ["ZETA_BIN"], "--state-dir", state_dir, "--source-file", f"tone={meta}",
         *extra, "serve", "--listen", f"127.0.0.1:{port}", "--secret", secret],
        env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    deadline = time.monotonic() + 20
    while True:
        line = proc.stderr.readline()
        if not line or time.monotonic() > deadline:
            proc.kill()
            raise AssertionError(f"node with build {build!r} did not report a listen address")
        m = re.search(r"listening on 127\.0\.0\.1:(\d+)", line)
        if m:
            break
    threading.Thread(target=lambda: [None for _ in proc.stderr], daemon=True).start()
    return proc, f"http://127.0.0.1:{m.group(1)}"


def stop_node(proc):
    proc.terminate()
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait()


def scenario_page_reloads_when_the_node_is_rebuilt(page, url, secret):
    """A node restarted under an open page with another build id: the page reloads itself
    (a single-page app otherwise keeps the old code running against the new node)."""
    meta = os.environ["ZETA_UI_REBUILD_META"]
    state_dir = os.path.join(os.path.dirname(os.environ["ZETA_UI_STATE_DIR"]), "rebuild-state")
    proc, node = start_node("test-build-a", state_dir, meta, secret)
    try:
        login(page, node, secret)
        assert http_json(node, secret, "/health")["build"] == "test-build-a"
        page.evaluate("window.__beforeRebuild = 1")
        port = node.rsplit(":", 1)[1]
        stop_node(proc)
        proc, node2 = start_node("test-build-b", state_dir, meta, secret, port=port)
        assert node2 == node, f"restarted on {node2}, wanted {node}"
        # The page notices the new build on its next node check and reloads: the marker set on
        # the old document is gone, and the stored secret logs the new document in again.
        page.wait_for_function("() => window.__beforeRebuild === undefined", timeout=20_000)
        expect(page.locator("#login")).to_be_hidden(timeout=10_000)
        expect(page.locator("#app")).to_be_visible()
        assert page.evaluate("window.zetaTest.build()") == "test-build-b"
    finally:
        stop_node(proc)


def scenario_mic_round_trip(page, url, secret):
    page.set_viewport_size(WIDE)
    login(page, url, secret)
    expect(page.locator('.src-tab[data-id="tone"]')).to_be_visible()
    is_post = lambda path: lambda r: r.method == "POST" and r.url.endswith(path)  # noqa: E731
    with page.expect_request(is_post("/stt")) as stt_req, \
            page.expect_request(is_post("/ask")) as ask_req:
        record_and_stop(page, 1000)
    # The upload is a 16 kHz mono s16le WAV with a 44-byte header, about 1 s long.
    wav = stt_req.value.post_data_buffer
    assert stt_req.value.headers.get("content-type") == "audio/wav", stt_req.value.headers
    assert wav[:4] == b"RIFF" and wav[8:16] == b"WAVEfmt ", f"header {wav[:16]!r}"
    fmt, channels, rate, byte_rate, align, bits = struct.unpack("<HHIIHH", wav[20:36])
    assert (fmt, channels, rate, byte_rate, align, bits) == (1, 1, 16_000, 32_000, 2, 16), \
        f"fmt {(fmt, channels, rate, byte_rate, align, bits)}"
    assert wav[36:40] == b"data", f"data tag {wav[36:40]!r}"
    data_len = struct.unpack("<I", wav[40:44])[0]
    assert data_len == len(wav) - 44 and struct.unpack("<I", wav[4:8])[0] == 36 + data_len
    seconds = data_len / 32_000
    assert 0.5 <= seconds <= 3.0, f"recorded {seconds:.2f} s for a 1 s hold"
    samples = struct.unpack(f"<{data_len // 2}h", wav[44:44 + data_len - data_len % 2])
    peak = max((abs(x) for x in samples), default=0)
    assert peak > 1000, f"the fake microphone's tone recorded as silence (peak {peak})"
    # The transcript went through the command line (it is in its history) to /ask.
    assert json.loads(ask_req.value.post_data)["request"] == SPOKEN, ask_req.value.post_data
    expect(page.locator("#transcript .line.user", has_text=SPOKEN)).to_be_visible()
    expect(page.locator("#transcript .line.assistant.error")).to_contain_text("--llm-url")
    page.focus("#cmd")
    page.keyboard.press("ArrowUp")
    expect(page.locator("#cmd")).to_have_value(SPOKEN)
    expect(page.locator("#mic-status")).to_have_text("")
    expect(page.locator("#mic")).to_be_enabled()


def scenario_mic_without_daemon_shows_message(page, url, secret):
    nostt = os.environ.get("ZETA_UI_URL_NOSTT")
    assert nostt, "ZETA_UI_URL_NOSTT (a node without --stt-socket) is not set"
    page.set_viewport_size(WIDE)
    login(page, nostt.rstrip("/"), secret)
    asks = []
    page.on("request", lambda r: asks.append(r.url) if r.url.endswith("/ask") else None)
    with page.expect_response(lambda r: r.url.endswith("/stt")) as stt_resp:
        record_and_stop(page, 500)
    assert stt_resp.value.status == 503, f"/stt answered {stt_resp.value.status}"
    expect(page.locator("#mic-status")).to_have_text("no speech daemon on this node")
    # The button stays usable for a retry, and nothing went to /ask.
    expect(page.locator("#mic")).to_be_enabled()
    page.wait_for_timeout(300)
    assert not asks, f"/ask requested without a transcript: {asks}"
    record_and_stop(page, 300)
    expect(page.locator("#mic-status")).to_have_text("no speech daemon on this node")


# ---- bulk operations (plan 21 Task 8) --------------------------------------------------------
# The typed `plan start` and `allow stops`, and the duplicate error's text, on the main server
# (no model). `cb` holds ch20, ch59 and ch60 of uhf_cb_au in its 48 kHz capture.

def running_kind(url, secret, kind, source):
    jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
    return [j["id"] for j in jobs if j["kind"] == kind and j["source"] == source
            and j["state"]["status"] == "running"]


def scenario_plan_start_typed_renders_counts_and_refusals(page, url, secret):
    select_source(page, url, secret, "cb")
    started = []
    try:
        run_cmd(page, "plan start uhf_cb_au fm_demod ch 20,59")
        expect(page.locator("#transcript .line.op", has_text="plan_start").filter(
            has_text="ok (2 started, 0 existing, 0 refused)")).not_to_have_count(0)
        started = running_kind(url, secret, "fm_demod", "cb")
        assert len(started) == 2, f"two fm_demod jobs running: {started}"
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator('#jobs .job[data-state="running"]', has_text="fm_demod")
               ).to_have_count(2)
        run_cmd(page, "plan start uhf_cb_au fm_demod ch 20,59")
        expect(page.locator("#transcript .line.op", has_text="plan_start").filter(
            has_text="ok (0 started, 2 existing, 0 refused)")).not_to_have_count(0)
        run_cmd(page, "plan start uhf_cb_au fm_demod ch 1")
        expect(page.locator("#transcript .line.error", has_text="plan_start")).not_to_have_count(0)
        assert running_kind(url, secret, "fm_demod", "cb") == started, "nothing partial"
    finally:
        for j in running_kind(url, secret, "fm_demod", "cb"):
            stop_job(url, secret, j)


def scenario_allow_stops_toggle_is_noted(page, url, secret):
    select_source(page, url, secret, "cb")
    run_cmd(page, "allow stops on")
    expect(page.locator("#transcript .line.note:not(.error)", has_text="allow stops: on")
           ).to_have_count(1)
    run_cmd(page, "allow stops off")
    expect(page.locator("#transcript .line.note:not(.error)", has_text="allow stops: off")
           ).to_have_count(1)
    run_cmd(page, "allow deletes on")
    expect(page.locator("#transcript .line.note:not(.error)", has_text="allow deletes: on")
           ).to_have_count(1)
    run_cmd(page, "allow deletes off")
    expect(page.locator("#transcript .line.note:not(.error)", has_text="allow deletes: off")
           ).to_have_count(1)


def scenario_duplicate_start_renders_the_job(page, url, secret):
    select_source(page, url, secret, "tone")
    op = ('{"op":"job_start","kind":"measure","source":"tone","center_hz":100000000,'
          '"bandwidth_hz":20000,"deviation_hz":null,"sideband":null,"elastic":false,'
          '"replace":[]}')
    try:
        run_cmd(page, op)
        expect(page.locator("#transcript .line.op", has_text="measure").filter(
            has_text="→ job ")).not_to_have_count(0)
        run_cmd(page, op)
        expect(page.locator("#transcript .line.error", has_text="duplicate of job")
               ).not_to_have_count(0)
    finally:
        for j in running_kind(url, secret, "measure", "tone"):
            stop_job(url, secret, j)


# ---- the agent behind /ask (plan 21 Task 9) -------------------------------------------------
# Against ZETA_UI_URL_LLM: a node with only `tone` and `cb` whose `--llm-url` is ui.rs's
# `zeta-fake-llm`, answering by request: "think" lists the sources (with reasoning and content)
# then answers "one source"; "stop the measure" calls job_stop on 01NOPE then answers "I was not
# allowed to stop it."; "every CB channel" lists the sources, plan_starts fm_demod on ch20 and
# ch59 of uhf_cb_au on `cb`, then answers "Started 2 channels."; "switch to the plain theme"
# calls the page-only view_set {key: theme, value: plain}, then answers "Switched to plain.";
# "radio fallback probe" job_starts a measure on `tone` (center 100 MHz, 12.5 kHz), then
# answers "Started it on tone."; the box menu's "what is it?" answers "A tone.".

def llm_url():
    url = os.environ.get("ZETA_UI_URL_LLM")
    assert url, "ZETA_UI_URL_LLM (a node with --llm-url on the fake model) is not set"
    return url.rstrip("/")


NO_ALLOW = {"stop_jobs": False, "replace": False, "delete_captures": False,
            "accept_signatures": False}


def capture_asks(page):
    """The JSON bodies of the page's POST /ask requests, appended as they are sent."""
    bodies = []
    page.on("request", lambda r: bodies.append(json.loads(r.post_data))
            if r.url.endswith("/ask") and r.method == "POST" else None)
    return bodies


def scenario_ask_sends_32_turns_and_the_allowance(page, url, secret):
    url = llm_url()
    select_source(page, url, secret, "cb")
    asks = capture_asks(page)
    run_cmd(page, "think")
    answer = page.locator("#transcript .line.assistant", has_text="one source")
    expect(answer).to_have_count(1)
    assert len(asks) == 1, f"one /ask request: {asks}"
    assert asks[0]["max_turns"] == 32, asks[0]
    assert asks[0]["allow"] == NO_ALLOW, asks[0]
    assert asks[0]["context"] == {"focus": "cb", "main": "rf", "radio_policy": "focus",
                                  "radio_prefer": []}, asks[0]
    expect(answer).not_to_contain_text("[may stop jobs]")
    turn = page.locator("#transcript details.turn", has_text="turn 1 (1 call)")
    expect(turn).to_have_count(1)
    expect(turn.locator("summary")).to_have_text("turn 1 (1 call)")
    expect(turn).to_contain_text("I should list the sources first.")


def scenario_not_allowed_shows_the_unlock_and_reruns_with_the_allowance(page, url, secret):
    url = llm_url()
    select_source(page, url, secret, "cb")
    asks = capture_asks(page)
    run_cmd(page, "stop the measure")
    expect(page.locator("#transcript .line.assistant",
                        has_text="I was not allowed to stop it.")).to_have_count(1)
    # A turn with only a tool call (no reasoning or content: thinking off) still shows,
    # with the call and its refusal.
    turn = page.locator("#transcript details.turn", has_text="turn 1 (1 call)").first
    expect(turn).to_contain_text("→ job_stop")
    expect(turn).to_contain_text("error:")
    note = page.locator("#transcript .line.note",
                        has_text="the agent was not allowed to stop or replace jobs")
    expect(note).to_have_count(1)
    button = note.get_by_role("button", name="allow stops and ask again")
    expect(button).to_have_count(1)
    button.click()
    expect(page.locator("#transcript .line.assistant", has_text="[may stop jobs]")
           ).to_have_count(1)
    assert len(asks) == 2, f"two /ask requests: {asks}"
    assert asks[0]["allow"]["stop_jobs"] is False, asks[0]
    assert asks[1]["allow"]["stop_jobs"] is True, asks[1]
    assert asks[1]["request"] == "stop the measure", asks[1]
    assert asks[1]["allow"] == {"stop_jobs": True, "replace": True, "delete_captures": False,
                                "accept_signatures": False}, \
        asks[1]
    # The note's button disables once clicked, and the unlock was for that request only:
    # the session's `allow stops` switch is still off for the next plain ask.
    expect(button).to_be_disabled()
    run_cmd(page, "think")
    answer = page.locator("#transcript .line.assistant", has_text="one source")
    expect(answer).to_have_count(1)
    expect(answer).not_to_contain_text("[may stop jobs]")
    assert len(asks) == 3, f"three /ask requests: {asks}"
    assert asks[2]["allow"] == NO_ALLOW, asks[2]


def scenario_not_allowed_delete_offers_the_delete_unlock(page, url, secret):
    url = llm_url()
    select_source(page, url, secret, "cb")
    asks = capture_asks(page)
    run_cmd(page, "delete the capture")
    expect(page.locator("#transcript .line.assistant",
                        has_text="I was not allowed to delete it.")).to_have_count(1)
    note = page.locator("#transcript .line.note",
                        has_text="the agent was not allowed to delete captures")
    expect(note).to_have_count(1)
    button = note.get_by_role("button", name="allow deletes and ask again")
    expect(button).to_have_count(1)
    button.click()
    expect(page.locator("#transcript .line.assistant", has_text="[may delete captures]")
           ).to_have_count(1)
    assert len(asks) == 2, f"two /ask requests: {asks}"
    assert asks[0]["allow"] == NO_ALLOW, asks[0]
    assert asks[1]["allow"] == {"stop_jobs": False, "replace": False, "delete_captures": True,
                                "accept_signatures": False}, \
        asks[1]
    # The switch: every following ask carries delete_captures until turned off.
    run_cmd(page, "allow deletes on")
    run_cmd(page, "think")
    expect(page.locator("#transcript .line.assistant", has_text="one source")).to_have_count(1)
    assert len(asks) == 3, f"three /ask requests: {asks}"
    assert asks[2]["allow"] == {"stop_jobs": False, "replace": False, "delete_captures": True,
                                "accept_signatures": False}, \
        asks[2]


def scenario_ask_switches_the_theme_with_a_job_running(page, url, secret):
    url = llm_url()
    select_source(page, url, secret, "cb")
    # A running job on the source must not stand in the way of a view setting.
    job = start_job(url, secret, "measure", "cb", 476_900_000, 10_000)
    try:
        page.wait_for_function(
            "() => document.documentElement.dataset.theme === 'console'", timeout=5_000)
        asks = capture_asks(page)
        run_cmd(page, "switch to the plain theme")
        expect(page.locator("#transcript .line.assistant", has_text="Switched to plain.")
               ).to_have_count(1)
        page.wait_for_function(
            "() => document.documentElement.dataset.theme === 'plain'", timeout=5_000)
        expect(page.locator('html[data-theme="plain"]')).to_have_count(1)
        expect(view_line(page, "theme = plain")).to_be_visible()
        assert len(asks) == 1, f"one /ask request: {asks}"
        assert asks[0]["page_tools"] is True, asks[0]
        assert job_record(url, secret, job)["state"]["status"] == "running", "the job kept running"
    finally:
        stop_job(url, secret, job)


def scenario_ask_fans_out_through_plan_start(page, url, secret):
    url = llm_url()
    select_source(page, url, secret, "cb")
    try:
        run_cmd(page, "an FM decoder on every CB channel")
        expect(page.locator("#transcript .line.assistant", has_text="Started 2 channels.")
               ).to_have_count(1)
        expect(page.locator("#transcript .line", has_text="[agent] ").filter(
            has_text="plan_start").filter(has_text="ok (2 started")).not_to_have_count(0)
        started = running_kind(url, secret, "fm_demod", "cb")
        assert len(started) == 2, f"two fm_demod jobs running: {started}"
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator('#jobs .job[data-state="running"]', has_text="fm_demod")
               ).to_have_count(2)
    finally:
        for j in running_kind(url, secret, "fm_demod", "cb"):
            stop_job(url, secret, j)
    assert not running_kind(url, secret, "fm_demod", "cb"), "the fm_demod jobs stopped"


def scenario_stop_all_is_one_operation_and_keeps_the_spectrum(page, url, secret):
    url = llm_url()
    select_source(page, url, secret, "cb")
    measure = lambda: start_job(url, secret, "measure", "cb", 476_900_000, 10_000)
    jobs = lambda kind: running_kind(url, secret, kind, "cb")
    try:
        # Through the agent: refused until stops are allowed, then one call.
        measure()
        run_cmd(page, "stop all jobs")
        expect(page.locator("#transcript .line.note",
                            has_text="the agent was not allowed to stop or replace jobs")
               ).to_have_count(1)
        assert len(jobs("measure")) == 1, "a refused jobs_stop stopped nothing"
        run_cmd(page, "allow stops on")
        run_cmd(page, "stop all jobs")
        expect(page.locator("#transcript .line", has_text="[agent] ").filter(
            has_text="jobs_stop").filter(has_text="1 stopped, 0 failed")).to_have_count(1)
        assert not jobs("measure"), "the agent's jobs_stop stopped the job"
        # Typed: the exact words, no model.
        measure()
        run_cmd(page, "stop all")
        expect(page.locator("#transcript .line.op", has_text="jobs_stop").filter(
            has_text="1 stopped, 0 failed")).to_have_count(2)
        assert not jobs("measure"), "the typed stop all stopped the job"
        assert jobs("spectrum"), "the page's elastic spectrum keeps running"
    finally:
        for j in jobs("measure"):
            stop_job(url, secret, j)


# ---- channel plans (plan 13 Task 4) ---------------------------------------------------------
# `cb` is the tone recording labelled at 476.9 MHz, channel 20 of uhf_cb_au.

def scenario_view_dir_rtl_keeps_channel_ticks_off_the_frequency_labels(page, url, secret):
    """With a plan's channel ticks on the axis, `dir rtl` keeps them clear of the numeric
    frequency labels: the channel ticks at the axis's inline start, the labels at its inline
    end, in ltr and in rtl."""
    select_source(page, url, secret, "cb")
    set_band(page, 476_900_000, 40_000)
    ticks = page.locator("#waterfall .wf-axis .tick.ch")
    expect(ticks.first).to_be_visible()
    boxes = lambda sel: page.evaluate(
        "(s) => [...document.querySelectorAll(s)].map((e) => { const r = e.getBoundingClientRect();"
        " return {l: r.left, r: r.right, t: r.top, b: r.bottom}; })", sel)
    try:
        for mode in ("ltr", "rtl"):
            run_cmd(page, f"view set dir {mode}")
            expect(page.locator("html")).to_have_attribute("dir", mode)
            expect(ticks.first).to_be_visible()
            axis = boxes("#waterfall .wf-axis")[0]
            ch = boxes("#waterfall .wf-axis .tick.ch")
            nums = boxes("#waterfall .wf-axis .tick:not(.ch)")
            assert ch and nums, (ch, nums)
            # The distance from the axis's inline start (the left in ltr, the right in rtl) to a
            # box's start, and from a box's end to the axis's inline end.
            if mode == "ltr":
                start_in = lambda b: b["l"] - axis["l"]
                end_in = lambda b: axis["r"] - b["r"]
            else:
                start_in = lambda b: axis["r"] - b["r"]
                end_in = lambda b: b["l"] - axis["l"]
            bad = [c for c in ch if not (0 <= start_in(c) <= 4 and end_in(c) > 4)]
            assert not bad, f"channel ticks off the inline start in {mode}: {bad[:2]} {axis}"
            bad = [n for n in nums if not (0 <= end_in(n) <= 8 and start_in(n) > 4)]
            assert not bad, f"frequency labels off the inline end in {mode}: {bad[:2]} {axis}"
    finally:
        run_cmd(page, "view reset")


def scenario_channel_plan_labels(page, url, secret):
    select_source(page, url, secret, "cb")
    job = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
    try:
        row = job_row(page, job)
        expect(row.locator(".tag.ch")).to_have_text("ch20", timeout=3_000)
        label = page.locator(f'#waterfall .job-tag[data-job="{job}"] .channel')
        expect(label).to_have_text("ch20")
        set_band(page, 476_900_000, 40_000)
        ticks = page.locator("#waterfall .wf-axis .tick.ch")
        expect(ticks.first).to_be_visible()
        texts = ticks.all_text_contents()
        for n in ("20", "59", "60"):
            assert n in texts, f"channel {n} not on the axis: {texts}"
        run_cmd(page, "view set plan none")
        expect(view_line(page, "plan = none")).to_be_visible()
        expect(job_row(page, job).locator(".tag.ch")).to_have_count(0)
        expect(ticks).to_have_count(0)
        expect(label).to_have_text("")
        run_cmd(page, "view set plan bogus")
        expect(view_line(page, "auto, none, uhf_cb_au", error=True)).to_be_visible()
        run_cmd(page, "view reset")
        expect(job_row(page, job).locator(".tag.ch")).to_have_text("ch20")
        expect(label).to_have_text("ch20")
    finally:
        stop_job(url, secret, job)


# ---- the audio mix (plan 22 Task 5) -----------------------------------------------------
# `cb` is the tone at ch20, which holds a demodulator's squelch open. A mix is a job on the
# node's placeholder source ("node") with no band; Listen to all plays one.

def mix_jobs(url, secret):
    return running_jobs(url, secret, "mix", "node")


def stop_mixes(url, secret):
    for j in mix_jobs(url, secret):
        stop_job(url, secret, j["id"])


def http_mix_start(url, secret, sources):
    return http_json(url, secret, "/op", {"op": "mix_start", "sources": sources})["value"]


def scenario_listen_to_all_starts_one_mix_and_plays(page, url, secret):
    stop_mixes(url, secret)
    select_source(page, url, secret, "cb")
    demod = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
    try:
        button = page.locator("#listen-all")
        expect(button).to_have_attribute("aria-pressed", "false")
        button.click()
        page.wait_for_function(
            "() => window.zetaAudio && window.zetaAudio.framesPlayed > 0", timeout=5_000)
        mixes = mix_jobs(url, secret)
        assert len(mixes) == 1, f"one mix running: {mixes}"
        mix = mixes[0]["id"]
        assert page.evaluate("window.zetaAudio.playing") == mix, "the mix is what plays"
        expect(button).to_have_attribute("aria-pressed", "true")
        expect(button).to_have_text("Stop listening")
        row = job_row(page, mix)
        expect(row.locator(".band")).to_have_count(0)
        button.click()
        wait_until(lambda: page.evaluate("window.zetaAudio.playing") is None, 3.0, "stopped")
        expect(button).to_have_attribute("aria-pressed", "false")
        expect(button).to_have_text("Listen to all")
        assert [j["id"] for j in mix_jobs(url, secret)] == [mix], "the mix is still running"
        button.click()
        page.wait_for_function(
            "(m) => window.zetaAudio.playing === m && window.zetaAudio.framesPlayed > 0",
            arg=mix, timeout=5_000)
        assert [j["id"] for j in mix_jobs(url, secret)] == [mix], "the same mix, only one"
        # The ops feed is not the mix's stream: the node lists streams by id, the ops stream
        # first, so list the job's streams first (as a node that started the mix before its
        # ops stream would) and reload with the mix running: the ops subscription resolves
        # among them, and another caller's op must still show.
        def job_streams_first(route):
            listed = json.loads(route.fetch().body())
            listed.sort(key=lambda i: 0 if (i.get("provenance") or {}).get("job") else 1)
            route.fulfill(json=listed)

        page.route("**/streams", job_streams_first)
        page.reload()
        expect(page.locator("#login")).to_be_hidden()
        page.wait_for_timeout(1_000)
        probe = start_job(url, secret, "measure", "cb", 476_900_000, 10_000)
        stop_job(url, secret, probe)
        expect(page.locator("#transcript .line.op", has_text="[http] job_start kind=measure")
               .first).to_be_visible(timeout=5_000)
    finally:
        stop_job(url, secret, demod)
        stop_mixes(url, secret)


def scenario_the_players_lead_grows_on_a_starved_queue_and_falls_back(page, url, secret):
    login(page, url, secret)
    r = page.evaluate(
        """async () => {
          const a = await import('./audio.js');
          const NS = 1e9;
          // Frames of 20 ms, each starting where the last ended (a node that never paused).
          let st = a.newState();
          let t = 0;      // the context clock (s)
          let ns = 1e12;  // the frame's span on the node's clock
          const feed = (arriveAt, jump = 0) => {
            ns += jump;
            const p = a.planFrame(st, {now: arriveAt, startNs: ns, endNs: ns + 0.02 * NS,
                                       duration: 0.02});
            ns += 0.02 * NS;
            st = p.state;
            return p;
          };
          const out = {};
          // Steady: a frame every 20 ms from the first, nothing dry, the lead stays.
          for (let i = 0; i < 200; i++) { t = 1 + i * 0.02; feed(t); }
          out.steady = {gaps: st.gaps, lead: st.lead};
          // A stall: the next frame arrives 250 ms after the queue ran out.
          t = st.nextStart + 0.25;
          const stall = feed(t);
          out.stall = {dry: stall.dry, gaps: st.gaps, lead: st.lead, gapS: st.gapS,
                       start: stall.start - t};
          // Repeated stalls cap the lead at MAX_LEAD_S.
          for (let k = 0; k < 4; k++) { t += 0.02; feed(t); t += 1.0; feed(t); }
          out.capped = {lead: st.lead, gaps: st.gaps, max: a.MAX_LEAD_S};
          // A quiet minute: the lead falls back by half its excess, a minute at a time.
          const grown = st.lead;
          t += 61; feed(t, 5 * NS);
          const one = st.lead;
          t += 61; feed(t, 5 * NS);
          out.fall = {grown, one, two: st.lead, base: a.LEAD_S};
          for (let k = 0; k < 20; k++) { t += 61; feed(t, 5 * NS); }
          out.floor = st.lead;
          // Within the minute nothing falls back.
          st = {...st, lead: 0.3, calmSince: t}; t += 30; feed(t, 5 * NS);
          out.within = st.lead;
          // A gap in the span (the mix was silent) is not a starved page, and the first
          // frame after a start is not one either.
          const gaps = st.gaps;
          t += 10; const quiet = feed(t, 5 * NS);
          out.silent = {dry: quiet.dry, gaps: st.gaps - gaps};
          const fresh = a.planFrame(a.newState(), {now: 5, startNs: 1, endNs: 2, duration: 0.02});
          out.first = {dry: fresh.dry, gaps: fresh.state.gaps, start: fresh.start};
          // A context whose clock has not started (0, a context resumed late): the first frame
          // still takes the lead, so the next one, arriving 30 ms later, finds the queue full.
          const zero = a.planFrame(a.newState(), {now: 0, startNs: NS, endNs: NS + 0.02 * NS,
                                                  duration: 0.02});
          const next = a.planFrame(zero.state, {now: 0.03, startNs: NS + 0.02 * NS,
                                                endNs: NS + 0.04 * NS, duration: 0.02});
          out.zero = {start: zero.start, dry: next.dry, gaps: next.state.gaps};
          out.note = [a.audioNote({gaps: 0, leadMs: 100}), a.audioNote({gaps: 3, leadMs: 100}),
                      a.audioNote({gaps: 0, leadMs: 350}), a.audioNote({gaps: 3, leadMs: 350})];
          return out;
        }""")
    assert r["steady"] == {"gaps": 0, "lead": 0.1}, f"steady frames: {r['steady']}"
    s = r["stall"]
    assert abs(s["dry"] - 0.25) < 1e-6 and s["gaps"] == 1, f"a 250 ms stall counts once: {s}"
    assert abs(s["lead"] - 0.35) < 1e-6 and abs(s["gapS"] - 0.25) < 1e-6, f"lead covers it: {s}"
    assert abs(s["start"] - 0.35) < 1e-6, f"the frame restarts one lead ahead: {s}"
    assert r["capped"]["lead"] == r["capped"]["max"] == 0.5 and r["capped"]["gaps"] > 1, \
        f"the lead stops at its cap: {r['capped']}"
    f = r["fall"]
    assert abs(f["one"] - (0.1 + (f["grown"] - 0.1) / 2)) < 1e-9, f"half the excess: {f}"
    assert 0.1 < f["two"] < f["one"], f"and again a minute later: {f}"
    assert r["floor"] == 0.1, f"back to the base lead: {r['floor']}"
    assert r["within"] == 0.3, f"nothing falls back inside a minute: {r['within']}"
    assert r["silent"] == {"dry": 0, "gaps": 0}, f"silence is not starvation: {r['silent']}"
    assert r["first"]["dry"] == 0 and r["first"]["gaps"] == 0 and r["first"]["start"] == 5.1, \
        f"the first frame is not a gap: {r['first']}"
    assert r["zero"] == {"start": 0.1, "dry": 0, "gaps": 0}, f"the first frame's lead: {r['zero']}"
    assert r["note"] == ["", "page gaps 3", "lead 350 ms", "page gaps 3, lead 350 ms"], r["note"]


def scenario_the_mix_row_shows_the_pages_own_starvation_count(page, url, secret):
    stop_mixes(url, secret)
    select_source(page, url, secret, "cb")
    demod = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
    try:
        page.locator("#listen-all").click()
        page.wait_for_function(
            "() => window.zetaAudio && window.zetaAudio.framesPlayed > 0", timeout=5_000)
        mix = mix_jobs(url, secret)[0]["id"]
        now = page.locator(f'#jobs .job[data-id="{mix}"] .mix-now')
        expect(now).to_be_visible()
        # The player rewrites its fields on every frame, so stop the frames first: with its
        # only demodulator gone the mix sends nothing, and the page's counters stand still.
        stop_job(url, secret, demod)
        wait_until(lambda: page.evaluate("window.zetaAudio.playing") == mix, 3.0, "still playing")
        # Stopped: three reads 0.6 s apart agree (two equal pairs in a row).
        seen = {"reads": []}

        def quiet():
            seen["reads"] = (seen["reads"] + [page.evaluate("window.zetaAudio.framesPlayed")])[-3:]
            r = seen["reads"]
            return len(r) == 3 and r[0] == r[1] == r[2]
        wait_until(quiet, 10.0, "no more frames", step_s=0.6)
        # What the player records on a dry re-anchor (planFrame is tested apart): the row
        # says so, as the page's count and not the node's.
        page.evaluate("() => { window.zetaAudio.gaps = 7; window.zetaAudio.leadMs = 350; }")
        page.evaluate("window.zetaTest.poll()")
        expect(now).to_contain_text("page gaps 7", timeout=5_000)
        expect(now).to_contain_text("lead 350 ms")
        page.evaluate("() => { window.zetaAudio.gaps = 0; window.zetaAudio.leadMs = 100; }")
        page.evaluate("window.zetaTest.poll()")
        expect(now).not_to_contain_text("page gaps", timeout=5_000)
        expect(now).not_to_contain_text("lead")
    finally:
        stop_job(url, secret, demod)
        stop_mixes(url, secret)


def scenario_mix_lights_the_speaker_and_names_the_last_heard(page, url, secret):
    stop_mixes(url, secret)
    select_source(page, url, secret, "cb")
    demod = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
    try:
        row = job_row(page, demod)
        expect(row.locator(".tag.ch")).to_have_text("ch20", timeout=3_000)
        idle = stable_ws_connections(url, secret)[-1]
        first = http_mix_start(url, secret, None)
        page.evaluate("window.zetaTest.poll()")
        settled = stable_ws_connections(url, secret)[-1]
        assert settled == idle + 1, f"one socket on the mix: {idle} -> {settled}"
        newest = http_mix_start(url, secret, ["cb"])
        assert newest != first, "a different set is another mix"
        page.evaluate("window.zetaTest.poll()")
        wait_until(lambda: page.evaluate("window.zetaMix.job") == newest, 5.0,
                   "the newest mix is the one watched")
        again = stable_ws_connections(url, secret)[-1]
        assert again == idle + 1, f"still one socket with two mixes: {idle} -> {again}"
        speaking = page.locator(f'#jobs .job[data-id="{demod}"].speaking')
        expect(speaking).to_be_visible(timeout=5_000)
        expect(page.locator("#waterfall .outline.speaking")).to_have_count(1)
        assert "hot" not in (row.get_attribute("class") or "").split(), "speaking is not hot"
        now = page.locator(f'#jobs .job[data-id="{newest}"] .mix-now')
        expect(now).to_have_text("ch20 now", timeout=5_000)
        stop_job(url, secret, demod)
        wait_until(lambda: page.evaluate("window.zetaMix.active.length") == 0, 4.0,
                   "nothing active after the demodulator stopped")
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(".speaking")).to_have_count(0)
        expect(now).to_have_text(re.compile(r"^last ch20 \d+ s ago$"), timeout=3_000)
        page.reload()
        expect(page.locator("#login")).to_be_hidden()
        reseeded = page.locator(f'#jobs .job[data-id="{newest}"] .mix-now')
        expect(reseeded).to_have_text(re.compile(r"^last ch20 \d+ s ago$"), timeout=8_000)
    finally:
        stop_job(url, secret, demod)
        stop_mixes(url, secret)


def scenario_mix_active_before_the_socket_opens_still_lights(page, url, secret):
    # The mix says `active` only when it changes, so the seed must read after the node has
    # subscribed the socket: a change between an earlier read and the subscription reaches
    # neither. Sockets are held back here, so the demodulator starts talking in that gap.
    stop_mixes(url, secret)
    select_source(page, url, secret, "cb")
    demod = None
    page.evaluate("""() => {
      const Real = window.WebSocket;
      window.zetaHeldSockets = { Real, open: [] };
      window.WebSocket = function (url, protocols) {
        const held = { close() { if (held.real) held.real.close(); else held.closed = true; } };
        window.zetaHeldSockets.open.push(() => {
          if (held.closed) return;
          const ws = new Real(url, protocols);
          held.real = ws;
          for (const on of ["onopen", "onmessage", "onclose"]) {
            ws[on] = (ev) => held[on] && held[on](ev);
          }
        });
        return held;
      };
    }""")
    release = """() => {
      window.WebSocket = window.zetaHeldSockets.Real;
      for (const open of window.zetaHeldSockets.open) open();
      window.zetaHeldSockets.open = [];
    }"""
    try:
        mix = http_mix_start(url, secret, ["cb"])
        page.evaluate("window.zetaTest.poll()")
        wait_until(lambda: page.evaluate("window.zetaHeldSockets.open.length") > 0, 5.0,
                   "the mix's socket was asked for")
        page.wait_for_timeout(300)  # whatever the page reads now, it reads an idle mix
        demod = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
        wait_until(lambda: http_json(url, secret, "/op", {"op": "job_context", "job": mix})
                   ["value"]["mix"]["active"], 5.0, "the mix hears the demodulator")
        page.evaluate(release)
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f'#jobs .job[data-id="{demod}"].speaking')).to_be_visible(
            timeout=5_000)
    finally:
        page.evaluate(release)
        if demod:
            stop_job(url, secret, demod)
        stop_mixes(url, secret)


def scenario_stopping_the_mix_ends_playback_and_lights(page, url, secret):
    stop_mixes(url, secret)
    select_source(page, url, secret, "cb")
    demod = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
    try:
        job_row(page, demod)
        before = stable_ws_connections(url, secret)[-1]
        button = page.locator("#listen-all")
        button.click()
        page.wait_for_function(
            "() => window.zetaAudio && window.zetaAudio.framesPlayed > 0", timeout=5_000)
        mix = mix_jobs(url, secret)[0]["id"]
        expect(page.locator(f'#jobs .job[data-id="{demod}"].speaking')).to_be_visible(
            timeout=5_000)
        job_row(page, mix).locator("button.stop").click()
        wait_until(lambda: page.evaluate("window.zetaAudio.playing") is None, 4.0,
                   "playback ended")
        expect(button).to_have_attribute("aria-pressed", "false")
        expect(page.locator(".speaking")).to_have_count(0, timeout=4_000)
        after = stable_ws_connections(url, secret)[-1]
        assert after == before, f"sockets back to {before}: {after}"
        # A typed `mix cb` plays a mix of that source; other text starting `mix` is the agent's.
        run_cmd(page, "mix cb")
        page.wait_for_function(
            "() => window.zetaAudio.playing !== null && window.zetaAudio.framesPlayed > 0",
            timeout=5_000)
        typed = mix_jobs(url, secret)
        assert len(typed) == 1, f"one mix: {typed}"
        graph = http_json(url, secret, "/op", {"op": "graph_get", "job": typed[0]["id"]})["value"]
        assert graph["nodes"][0]["params"]["sources"] == ["cb"], f"graph {graph}"
        run_cmd(page, "mix the channels please")
        page.wait_for_timeout(1_500)
        assert [j["id"] for j in mix_jobs(url, secret)] == [typed[0]["id"]], "no new mix"
    finally:
        stop_job(url, secret, demod)
        stop_mixes(url, secret)



def mix_graph_muted(url, secret, mix):
    graph = http_json(url, secret, "/op", {"op": "graph_get", "job": mix})["value"]
    return [n for n in graph["nodes"] if n["kind"] == "mix"][0]["params"]["muted"]


def frames_played(page):
    return page.evaluate("window.zetaAudio.framesPlayed")


def transcribes_on(url, secret, job):
    return [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
            if j["kind"] == "transcribe" and j["input"] == job]


def job_status(url, secret, job):
    jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
    return [j for j in jobs if j["id"] == job][0]["state"]["status"]


def attached_stream(url, secret, job):
    """The stream an attached job's `stream_in` reads."""
    graph = http_json(url, secret, "/op", {"op": "graph_get", "job": job})["value"]
    return [n for n in graph["nodes"] if n["kind"] == "stream_in"][0]["params"]["stream"]


def scenario_mute_in_mix_from_row_and_outline(page, url, secret):
    stop_mixes(url, secret)
    select_source(page, url, secret, "cb")
    demod = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
    other = start_job(url, secret, "fm_demod", "tone", 100_000_000, 10_000, deviation_hz=5000)
    jobs = [demod, other]
    try:
        run_cmd(page, "mix cb")
        page.wait_for_function(
            "() => window.zetaAudio.playing !== null && window.zetaAudio.framesPlayed > 0",
            timeout=5_000)
        mix = mix_jobs(url, secret)[0]["id"]
        # A demodulator on a source the mix does not cover has no Mute.
        expect(job_row(page, other).locator("button.mute")).to_have_count(0)
        # The mix's row takes the ordinary Transcribe button, off until pressed.
        mrow = job_row(page, mix)
        assert not transcribes_on(url, secret, mix), "no transcript attached by default"
        mrow.locator("button.transcribe").click()
        attached = wait_until(lambda: transcribes_on(url, secret, mix), 5.0,
                              "a transcribe attached to the mix")[0]["id"]
        jobs.append(attached)
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f'#jobs .job.attached[data-id="{attached}"]')).to_be_visible()
        read_before = attached_stream(url, secret, attached)
        row = job_row(page, demod)
        expect(row).to_have_class(re.compile(r"\bspeaking\b"), timeout=5_000)
        mute = row.locator("button.mute")
        expect(mute).to_have_text("Mute in mix")
        mute.click()
        wait_until(lambda: mix_graph_muted(url, secret, mix) ==
                   [{"source": "cb", "center_hz": 476_900_000}], 5.0, "muted in the graph")
        assert [j["id"] for j in mix_jobs(url, secret)] == [mix], "the same mix"
        # The mute's restart gives the mix a new audio stream; the transcribe follows it under
        # its own id.
        wait_until(lambda: attached_stream(url, secret, attached) != read_before, 5.0,
                   "the transcribe relaunched on the mix's new stream")
        assert [j["id"] for j in transcribes_on(url, secret, mix)] == [attached], "the same one"
        assert job_status(url, secret, attached) == "running", "the transcribe runs"
        page.evaluate("window.zetaTest.poll()")
        expect(job_row(page, demod)).not_to_have_class(re.compile(r"\bspeaking\b"),
                                                       timeout=3_000)
        assert running_kind(url, secret, "fm_demod", "cb") == [demod], "the demodulator runs"
        expect(job_row(page, demod).locator("button.mute")).to_have_text("Unmute in mix")
        assert page.evaluate("window.zetaAudio.playing") == mix, "still playing the mix"
        page.wait_for_timeout(1_500)
        before = frames_played(page)
        page.wait_for_timeout(1_000)
        assert frames_played(page) == before, "no audio frames while the channel is muted"
        # The mute is the channel's: a demodulator restarted at the same band is still muted.
        stop_job(url, secret, demod)
        demod = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
        jobs.append(demod)
        row = job_row(page, demod)
        expect(row.locator("button.mute")).to_have_text("Unmute in mix", timeout=5_000)
        page.wait_for_timeout(1_500)
        assert page.evaluate("window.zetaMix.active.length") == 0, "still muted after restart"
        # From the outline menu.
        page.evaluate("window.zetaTest.poll()")
        page.locator(f'#waterfall .outline[data-key="{demod}"]').click(button="right")
        item = menu_item(page, "mute", "#ctx-outline")
        expect(item).to_have_text("Unmute in mix")
        item.click()
        wait_until(lambda: mix_graph_muted(url, secret, mix) == [], 5.0, "unmuted in the graph")
        expect(page.locator("#transcript .line.note", has_text="fm_demod: unmuted in mix")
               ).to_have_count(1)
        page.evaluate("window.zetaTest.poll()")
        expect(job_row(page, demod)).to_have_class(re.compile(r"\bspeaking\b"), timeout=5_000)
        before = frames_played(page)
        wait_until(lambda: frames_played(page) > before, 5.0, "audio frames again")
    finally:
        for j in jobs:
            stop_job(url, secret, j)
        stop_mixes(url, secret)


def scenario_mutes_in_quick_succession_keep_each_other(page, url, secret):
    """Each mute reads the mix's graph when it runs, one at a time: neither a second click before
    a poll nor another client's mute is undone by a list the page cached."""
    stop_mixes(url, secret)
    select_source(page, url, secret, "cb")
    a = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
    b = start_job(url, secret, "fm_demod", "tone", 100_000_000, 10_000, deviation_hz=5000)
    try:
        mix = http_json(url, secret, "/op", {"op": "mix_start", "sources": None})["value"]
        page.evaluate("window.zetaTest.poll()")
        expect(job_row(page, a).locator("button.mute")).to_have_text("Mute in mix")
        expect(job_row(page, b).locator("button.mute")).to_have_text("Mute in mix")
        # Another client's mute, which the page's list has not seen.
        theirs = {"source": "tone", "center_hz": 90_000_000}
        graph = http_json(url, secret, "/op", {"op": "graph_get", "job": mix})["value"]
        [n for n in graph["nodes"] if n["kind"] == "mix"][0]["params"]["muted"] = [theirs]
        http_json(url, secret, "/op", {"op": "graph_put", "job": mix, "graph": graph})
        page.evaluate(
            """(ids) => ids.forEach((id) =>
                 document.querySelector(`#jobs .job[data-id="${id}"] button.mute`).click())""",
            [a, b])
        want = [theirs, {"source": "cb", "center_hz": 476_900_000},
                {"source": "tone", "center_hz": 100_000_000}]
        wait_until(lambda: mix_graph_muted(url, secret, mix) == want, 5.0, "both in the graph")
        page.wait_for_timeout(500)
        assert mix_graph_muted(url, secret, mix) == want, "neither undone"
        page.evaluate("window.zetaTest.poll()")
        expect(job_row(page, a).locator("button.mute")).to_have_text("Unmute in mix")
        expect(job_row(page, b).locator("button.mute")).to_have_text("Unmute in mix")
    finally:
        stop_job(url, secret, a)
        stop_job(url, secret, b)
        stop_mixes(url, secret)


def scenario_audio_comes_back_from_a_suspended_context(page, url, secret):
    """As a phone's lock screen does: the context stops while frames keep arriving. Coming back
    it runs again, and the audio queued meanwhile is cut rather than heard late."""
    stop_mixes(url, secret)
    select_source(page, url, secret, "cb")
    demod = start_job(url, secret, "fm_demod", "cb", 476_900_000, 12_500)
    try:
        page.evaluate(
            """() => {
                 const Real = window.AudioContext;
                 window.AudioContext = class extends Real {
                   constructor(...a) { super(...a); window.__ctx = this; }
                 };
               }""")
        run_cmd(page, "mix cb")
        page.wait_for_function(
            "() => window.zetaAudio.playing !== null && window.zetaAudio.framesPlayed > 0",
            timeout=5_000)
        # The node's own statechange answer: a suspend is resumed.
        page.evaluate("window.__ctx.suspend()")
        page.wait_for_function("() => window.__ctx.state === 'running'", timeout=3_000)
        # Locked: a resume does nothing until the page is visible again.
        page.evaluate("window.__ctx.resume = async () => {}; window.__ctx.suspend()")
        page.wait_for_function("() => window.__ctx.state === 'suspended'", timeout=3_000)
        page.wait_for_function("() => window.zetaAudio.framesDropped > 0", timeout=10_000)
        page.evaluate(
            """() => {
                 delete window.__ctx.resume;
                 document.dispatchEvent(new Event("visibilitychange"));
               }""")
        page.wait_for_function("() => window.__ctx.state === 'running'", timeout=3_000)
        before = frames_played(page)
        wait_until(lambda: frames_played(page) > before, 5.0, "frames again")
        assert page.evaluate("window.zetaAudio.playing") is not None, "still playing"
    finally:
        stop_job(url, secret, demod)
        stop_mixes(url, secret)


# ---- the radio policy (plan 33 Task 4) ------------------------------------------------------
# Against ZETA_UI_URL_LLM (`tone` and `cb`): "radio fallback probe" job_starts a measure on
# `tone` while `cb` is shown. The shared view policies, `radio_policy` and `radio_prefer`
# among them, persist in `localStorage` (VIEW_PREFS_KEY) across the tabs of one browser; the
# shown radio stays per tab.

VIEW_PREFS_KEY = "zeta.view_policies"  # the shared view policies, in localStorage

# Every Storage throws (the page's init script): the page boots with the defaults.
THROWING_STORAGE_JS = """
Storage.prototype.getItem = function () { throw new Error('storage unavailable'); };
Storage.prototype.setItem = function () { throw new Error('storage unavailable'); };
"""


# Only the radio prefs' writes throw (reads work): a held value must not be re-read away.
THROWING_SET_JS = """
const realSet = Storage.prototype.setItem;
Storage.prototype.setItem = function (k, v) {
  if (k === 'zeta.view_policies') throw new Error('storage full');
  return realSet.call(this, k, v);
};
"""


def scenario_radio_default_mark_and_policy(page, url, secret):
    url = llm_url()
    select_source(page, url, secret, "cb")
    tone_measures = lambda: running_kind(url, secret, "measure", "tone")
    others = []
    try:
        asks = capture_asks(page)
        # The default radio's mark (spec 4.9): the shown radio's tab under `focus`.
        dflt = page.locator(".src-tab.default")
        expect(dflt).to_have_count(1)
        expect(dflt).to_have_attribute("data-id", "cb")
        expect(dflt).to_have_attribute(
            "title", re.compile(r"default radio for the agent \(policy focus\)"))
        expect(page.locator(".src-tab.default .default-mark")).to_be_visible()
        expect(page.locator('.src-tab[data-id="tone"] .default-mark')).to_be_hidden()
        # Another tab selected: the mark moves with it.
        page.click('.src-tab[data-id="tone"]')
        expect(page.locator('.src-tab[data-id="tone"]')).to_have_class(re.compile(r"\bdefault\b"))
        expect(dflt).to_have_count(1)
        page.click('.src-tab[data-id="cb"]')
        expect(dflt).to_have_attribute("data-id", "cb")
        # `free-first` and `ask` have no default radio; `focus-fallback` has the shown one.
        for pol, n in (("free-first", 0), ("ask", 0), ("focus-fallback", 1)):
            run_cmd(page, f"view set radio_policy {pol}")
            expect(view_line(page, f"radio_policy = {pol}")).to_be_visible()
            expect(dflt).to_have_count(n)
        expect(dflt).to_have_attribute(
            "title", re.compile(r"default radio for the agent \(policy focus-fallback\)"))
        run_cmd(page, "view set radio_policy focus")
        expect(view_line(page, "radio_policy = focus")).to_be_visible()
        expect(dflt).to_have_attribute(
            "title", re.compile(r"default radio for the agent \(policy focus\)"))
        # The Map tab keeps `cb` as the focus; the default `focus` refuses another radio,
        # as the call's result in its turn, with no unlock button and nothing started.
        page.locator("#tabs .src-tab.map-tab").click()
        page.wait_for_function("() => document.documentElement.dataset.main === 'map'",
                               timeout=5_000)
        kept = page.locator('.src-tab[data-id="cb"]')
        expect(kept).to_have_class(re.compile(r"\bkept\b"))
        expect(kept).to_have_class(re.compile(r"\bdefault\b"))
        run_cmd(page, "radio fallback probe")
        answer = page.locator("#transcript .line.assistant", has_text="Started it on tone.")
        expect(answer).to_have_count(1, timeout=10_000)
        assert len(asks) == 1, f"one /ask request: {asks}"
        assert asks[0]["context"] == {"focus": "cb", "main": "map", "radio_policy": "focus",
                                      "radio_prefer": []}, asks[0]
        turn = page.locator("#transcript details.turn", has_text="→ job_start").last
        expect(turn).to_contain_text("radio policy focus")
        # A refused run is not a run: no "ran on" note.
        expect(page.locator("#transcript .line.note", has_text="ran on tone")).to_have_count(0)
        expect(page.locator("#transcript button", has_text="allow")).to_have_count(0)
        for _ in range(5):
            assert not tone_measures(), "the focus policy started nothing on tone"
            time.sleep(0.2)
        # `focus-fallback`: the run on `tone` is noted after the answer, and the measure runs.
        run_cmd(page, "view set radio_policy focus-fallback")
        expect(view_line(page, "radio_policy = focus-fallback")).to_be_visible()
        run_cmd(page, "radio fallback probe")
        expect(answer).to_have_count(2, timeout=10_000)
        note = page.locator(
            "#transcript .line.note",
            has_text="ran on tone (job_start), not the default radio cb (focus-fallback)")
        expect(note).to_have_count(1)
        assert asks[1]["context"]["radio_policy"] == "focus-fallback", asks[1]
        started = wait_until(tone_measures, 5.0, "a measure on tone")
        assert len(started) == 1, f"one measure on tone: {started}"
        # The page's note helper: a dropped focus, and one line per off-default source.
        notes = page.evaluate("""() => window.zetaTest.selectionNotes({
            radio: null, policy: 'focus', note: 'focus gone is not a source',
            off_default: []})""")
        assert notes == ["focus gone is not a source; no default radio"], notes
        notes = page.evaluate("""() => window.zetaTest.selectionNotes({
            radio: null, policy: 'free-first', note: 'focus cb is faulted: usb gone',
            off_default: []})""")
        assert notes == [], notes
        notes = page.evaluate("""() => window.zetaTest.selectionNotes({
            radio: 'cb', policy: 'focus-fallback', note: null, off_default: [
              {tool: 'job_start', source: 'tone'}, {tool: 'source_pin', source: 'tone'},
              {tool: 'job_start', source: 'tone'}, {tool: 'job_start', source: 'hackrf'}]})""")
        assert notes == [
            "ran on tone (job_start, source_pin), not the default radio cb (focus-fallback)",
            "ran on hackrf (job_start), not the default radio cb (focus-fallback)"], notes
        # A focus that is not a source, posted without the page: the run's note says so.
        r = http_json(url, secret, "/ask", {"request": "think", "context": {"focus": "gone"}})
        assert r["selection"]["note"] == "focus gone is not a source", r["selection"]
        # The box menu's question names its radio.
        page.click('.src-tab[data-id="cb"]')
        page.wait_for_function("() => document.documentElement.dataset.main === 'rf'",
                               timeout=5_000)
        wait_span(page, MENU_SPAN_S)
        drag_menu(page)
        menu_click(page, "ask")
        expect(page.locator("#transcript .line.assistant", has_text="A tone.")
               ).to_have_count(1, timeout=10_000)
        expect(page.locator("#transcript .line.user", has_text="what is it?")
               ).to_contain_text("on cb,")
        # `radio_prefer`: no repeats; a list is posted as ids.
        run_cmd(page, "view set radio_prefer cb,cb")
        expect(view_line(page, '"cb,cb" is not allowed', error=True)).to_contain_text(
            "none, a comma-separated list of source ids")
        run_cmd(page, "view set radio_prefer tone,cb")
        expect(view_line(page, "radio_prefer = tone,cb")).to_be_visible()
        n = len(asks)
        # Waited for in Playwright: `asks` grows only while Playwright runs (a sleep does not
        # dispatch its request events), and on a loaded host the post can follow the key.
        with page.expect_request(lambda r: r.method == "POST" and r.url.endswith("/ask"),
                                 timeout=15_000):
            run_cmd(page, "think")
        assert len(asks) > n, f"an /ask request: {asks}"
        assert asks[n]["context"]["radio_prefer"] == ["tone", "cb"], asks[n]
        # Persistence: a second tab of the same browser reads both and posts them; its shown
        # radio is its own; a reload keeps them; `view reset` there clears both.
        second = page.context.new_page()
        others.append(second)
        second.set_viewport_size(WIDE)
        login(second, url, secret)
        second.click('.src-tab[data-id="tone"]')
        expect(second.locator('.src-tab[data-id="tone"]')).to_have_attribute(
            "aria-selected", "true")
        assert view_value(second, "radio_policy") == "radio_policy focus-fallback"
        assert view_value(second, "radio_prefer") == "radio_prefer tone,cb"
        # The first page hears the storage event: its default mark goes with the policy.
        expect(dflt).to_have_count(1)
        run_cmd(second, "view set radio_policy free-first")
        expect(view_line(second, "radio_policy = free-first")).to_be_visible()
        expect(dflt).to_have_count(0, timeout=5_000)
        run_cmd(second, "view set radio_policy focus-fallback")
        expect(view_line(second, "radio_policy = focus-fallback")).to_be_visible()
        expect(dflt).to_have_count(1, timeout=5_000)
        asks2 = capture_asks(second)
        run_cmd(second, "think")
        expect(second.locator("#transcript .line.assistant", has_text="one source")
               ).to_have_count(1, timeout=10_000)
        assert asks2[0]["context"] == {"focus": "tone", "main": "rf",
                                       "radio_policy": "focus-fallback",
                                       "radio_prefer": ["tone", "cb"]}, asks2[0]
        assert page.evaluate("window.zetaTest.shown()") == "cb", "the first tab still shows cb"
        second.reload()
        expect(second.locator('.src-tab[data-id="tone"]')).to_be_visible()
        assert view_value(second, "radio_policy") == "radio_policy focus-fallback"
        assert view_value(second, "radio_prefer") == "radio_prefer tone,cb"
        run_cmd(second, "view reset")
        expect(view_line(second, "view policies reset")).to_be_visible()
        assert view_value(second, "radio_policy") == "radio_policy focus"
        assert view_value(second, "radio_prefer") == "radio_prefer none"
        stored = second.evaluate(f"localStorage.getItem('{VIEW_PREFS_KEY}')")
        assert stored == "{}", f"view reset left {stored!r}"
        # Storage that throws: the defaults, and a set holds for the page load.
        run_cmd(page, "view set radio_policy free-first")
        expect(view_line(page, "radio_policy = free-first")).to_be_visible()
        third = page.context.new_page()
        others.append(third)
        third.add_init_script(THROWING_STORAGE_JS)
        third.set_viewport_size(WIDE)
        login(third, url, secret)
        expect(third.locator('.src-tab[data-id="cb"]')).to_be_visible()
        assert view_value(third, "radio_policy") == "radio_policy focus"
        run_cmd(third, "view set radio_policy ask")
        expect(view_line(third, "radio_policy = ask")).to_be_visible()
        assert view_value(third, "radio_policy") == "radio_policy ask"
        # Only a write that throws (reads work): the value still holds for the page load.
        fourth = page.context.new_page()
        others.append(fourth)
        fourth.add_init_script(THROWING_SET_JS)
        fourth.set_viewport_size(WIDE)
        login(fourth, url, secret)
        expect(fourth.locator('.src-tab[data-id="cb"]')).to_be_visible()
        run_cmd(fourth, "view set radio_policy ask")
        expect(view_line(fourth, "radio_policy = ask")).to_be_visible()
        assert view_value(fourth, "radio_policy") == "radio_policy ask"
    finally:
        for p in others:
            p.close()
        run_cmd(page, "view reset")
        page.evaluate(f"localStorage.removeItem('{VIEW_PREFS_KEY}')")
        for j in tone_measures():
            stop_job(url, secret, j)
    assert not tone_measures(), "the measure on tone stopped"


# ---- the map (plan 17 Task 9) -----------------------------------------------------------
# The node's `fake_pos` mode row (ui.rs) runs zeta-ext's `fake_lines`, which prints two fixes
# of sonde S1 (-27.40,153.10 then -27.41,153.11) 2 s into the job. The map's tiles come from
# the tile providers' hosts (map.js TILE_PROVIDERS), which every scenario aborts (main routes
# them for each context, and the map scenarios again): real tiles are never fetched, and the
# map must still draw.

TILE_HOSTS = re.compile(
    r"^https://([a-z0-9-]+\.)?(tile\.openstreetmap\.org"
    r"|tile\.opentopomap\.org|server\.arcgisonline\.com)/")


def page_errors(page):
    """Collects the page's console errors and uncaught exceptions from now on, except the
    load failures of the aborted map tiles (Chromium reports each as a console error)."""
    seen = []

    def on_console(m):
        if m.type != "error":
            return
        where = (m.location or {}).get("url", "")
        if TILE_HOSTS.search(where):
            return
        seen.append(f"{m.text} ({where})")

    page.on("console", on_console)
    page.on("pageerror", lambda e: seen.append(f"pageerror: {e}"))
    return seen


def start_fake_pos(page, url, secret):
    """Start `fake_pos` on the tone source at the row's own 40 kHz width (ui.rs shapes the row
    so no identify, watch or classify sweep tries it) and have the page watch it at once (its
    two fixes come 2 s in); the job id."""
    job = start_job(url, secret, "fake_pos", "tone", 100_000_000, 40_000)
    job_row(page, job)
    return job


def scenario_map_marker_draws_without_tiles(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    expect(page.locator("#map")).to_be_hidden()
    run_cmd(page, "view set main map")
    expect(view_line(page, "main = map")).to_be_visible()
    mp = page.locator("#map")
    expect(mp).to_be_visible()
    expect(mp.locator(".leaflet-control-attribution")).to_contain_text(
        "© OpenStreetMap contributors")
    job = start_fake_pos(page, url, secret)
    try:
        expect(mp.locator(".leaflet-interactive")).to_have_count(1, timeout=10_000)
        track = mp.locator("path.map-track")
        expect(track).to_have_count(1)
        # Both fixes drawn: the track's SVG path is a move and one line segment.
        page.wait_for_function(
            """() => {
              const d = document.querySelector('#map path.map-track')?.getAttribute('d') || '';
              return (d.match(/[ML]/g) || []).length === 2;
            }""", timeout=5_000)
        # The popup is the last summary and its age.
        mp.locator(".leaflet-interactive").click()
        popup = mp.locator(".leaflet-popup-content")
        expect(popup).to_contain_text("S1 -27.41,153.11")
        expect(popup).to_contain_text(re.compile(r"\d+ s ago"))
        # Off hides the pane; the job's marker goes with the job.
        stop_job(url, secret, job)
        page.evaluate("window.zetaTest.poll()")
        expect(mp.locator(".leaflet-interactive")).to_have_count(0)
        expect(track).to_have_count(0)
        run_cmd(page, "view set main rf")
        expect(mp).to_be_hidden()
        assert not errors, f"console errors: {errors}"
    finally:
        stop_job(url, secret, job)


# map.js TILE_PROVIDERS, as the brief tables them: id -> (label, url, attribution).
TILE_TABLE = {
    "osm": ("OpenStreetMap", "https://tile.openstreetmap.org/{z}/{x}/{y}.png",
            "© OpenStreetMap contributors"),
    "osm-dark": ("OpenStreetMap dark", "https://tile.openstreetmap.org/{z}/{x}/{y}.png",
                 "© OpenStreetMap contributors"),
    "opentopo": ("OpenTopoMap", "https://{s}.tile.opentopomap.org/{z}/{x}/{y}.png",
                 "© OpenStreetMap contributors, SRTM | © OpenTopoMap (CC-BY-SA)"),
}


def scenario_map_tiles(page, url, secret):
    """Plan 32 Task 11b: the tile layer follows the view's `map_tiles` (auto: OpenStreetMap
    darkened by a filter on its tile layer alone under the dark console theme), the layers
    control sets it, and tiles that fail say so."""
    page.route(TILE_HOSTS, lambda r: r.abort())
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    mp = page.locator("#map")
    layer = lambda: page.evaluate("() => window.zetaTest.tileLayer()")  # noqa: E731

    def expect_layer(tid):
        page.wait_for_function(
            f"() => window.zetaTest.tileLayer()?.id === {json.dumps(tid)}", timeout=5_000)
        got = layer()
        label, turl, attribution = TILE_TABLE[tid]
        assert got == {"id": tid, "url": turl, "attribution": attribution}, got
        expect(page.locator("html")).to_have_attribute("data-map-tiles", tid, timeout=2_000)
        expect(mp.locator(".leaflet-tile-pane > .leaflet-layer")).to_have_count(1, timeout=2_000)
        # The aborted tiles: a note naming the provider and another one to try.
        note = mp.locator(".map-tile-note")
        expect(note).to_be_visible(timeout=5_000)
        expect(note).to_contain_text(f"map tiles from {label} are not loading; try another "
                                     "(view set map_tiles ")
        return note

    def filters():
        # The tile layer's CSS filter, and those of the panes that must stay unfiltered.
        return page.evaluate("""() => {
          const f = (sel) => {
            const el = document.querySelector('#map ' + sel);
            return el ? getComputedStyle(el).filter : null;
          };
          return {layer: f('.leaflet-tile-pane > .leaflet-layer'), tilePane: f('.leaflet-tile-pane'),
                  overlay: f('.leaflet-overlay-pane'), marker: f('.leaflet-marker-pane'),
                  tooltip: f('.leaflet-tooltip-pane'), map: f('')};
        }""")

    try:
        run_cmd(page, "view set main map")
        expect(mp).to_be_visible(timeout=5_000)
        note = expect_layer("osm-dark")
        # The same tiles as osm, so the note offers a provider on another server.
        assert "view set map_tiles osm)" not in note.text_content(), note.text_content()
        expect(mp.locator(".leaflet-control-attribution")).to_contain_text(
            "© OpenStreetMap contributors")
        got = filters()
        assert "invert" in (got["layer"] or ""), got
        for pane in ("tilePane", "overlay", "marker", "tooltip", "map"):
            assert got[pane] == "none", got
        run_cmd(page, "view set map_tiles osm")
        expect(view_line(page, "map_tiles = osm")).to_be_visible(timeout=2_000)
        note = expect_layer("osm")
        assert "view set map_tiles osm)" not in note.text_content(), note.text_content()
        assert filters()["layer"] == "none", filters()
        # The layers control lists the providers by label; choosing one sets the policy.
        ctl = mp.locator(".leaflet-control-layers")
        ctl.hover(timeout=2_000)
        labels = ctl.locator(".leaflet-control-layers-base label")
        expect(labels).to_have_count(5, timeout=2_000)
        labels.filter(has_text="OpenTopoMap").click(timeout=2_000)
        expect_layer("opentopo")
        shown = view_show(page)
        assert "map_tiles opentopo" in shown, shown
        run_cmd(page, "view set map_tiles sideways")
        expect(view_line(page, "sideways", error=True)).to_contain_text(
            "auto, osm, osm-dark, opentopo, esri-street, esri-imagery", timeout=2_000)
        run_cmd(page, "view reset")
        expect(view_line(page, "view policies reset")).to_be_visible(timeout=2_000)
        shown = view_show(page)
        assert "map_tiles auto" in shown, shown
        run_cmd(page, "view set main map")
        page.wait_for_function(
            "() => window.zetaTest.tileLayer()?.id === 'osm-dark'", timeout=5_000)
        # Ruling M: `auto` under a light theme (vibecoder, color_scheme light) is OpenStreetMap.
        run_cmd(page, "view set theme vibecoder")
        expect(page.locator("html")).to_have_attribute("data-map-tiles", "osm", timeout=5_000)
        page.wait_for_function("() => window.zetaTest.tileLayer()?.id === 'osm'", timeout=5_000)
        assert not errors, f"console errors: {errors}"
    finally:
        run_cmd(page, "view reset")


def scenario_map_follows_a_positioned_job_on_another_source(page, url, secret):
    # Spec 7.2: every running positioned job gets a marker, not only the shown source's (the
    # two-radio form: the page shows the watching radio, the decoder runs on the other).
    page.route(TILE_HOSTS, lambda r: r.abort())
    errors = page_errors(page)
    select_source(page, url, secret, "aprs")
    run_cmd(page, "view set main map")
    mp = page.locator("#map")
    expect(mp).to_be_visible()
    job = start_fake_pos(page, url, secret)
    try:
        expect(mp.locator(".leaflet-interactive")).to_have_count(1, timeout=10_000)
        page.wait_for_function(
            """() => {
              const d = document.querySelector('#map path.map-track')?.getAttribute('d') || '';
              return (d.match(/[ML]/g) || []).length === 2;
            }""", timeout=5_000)
        # Map only: the other source's job draws no ribbon on the shown waterfall.
        expect(page.locator(".ov-ribbon.fake_pos")).to_have_count(0)
        stop_job(url, secret, job)
        page.evaluate("window.zetaTest.poll()")
        expect(mp.locator(".leaflet-interactive")).to_have_count(0)
        run_cmd(page, "view set main rf")
        assert not errors, f"console errors: {errors}"
    finally:
        stop_job(url, secret, job)


def scenario_map_is_a_source_tab(page, url, secret):
    # Spec 4.4: the Map is a tab of the sources strip; `main map` swaps it for the waterfall in
    # #main and keeps the shown source (its job and axis), `map on|off` is its alias.
    page.route(TILE_HOSTS, lambda r: r.abort())
    select_source(page, url, secret, "tone")
    page.set_viewport_size(WIDE)
    main_is = "() => document.documentElement.dataset.main === '%s'"
    try:
        tab = page.locator("#tabs .src-tab.map-tab")
        expect(tab).to_have_count(1)
        expect(page.locator("#map-toggle")).to_have_count(0)
        # The waterfall settled first: its spectrum job painting, the axis drawn.
        page.wait_for_function(
            """() => {
              const wf = window.zetaTest.wf();
              const t = document.querySelectorAll('#waterfall .wf-axis .tick');
              return !!wf && !!wf.jobId && wf.painted > 0 && t.length === 5;
            }""", timeout=10_000)
        before = ticks(page)
        job0 = page.evaluate("() => window.zetaTest.wf().jobId")
        tab.click()
        page.wait_for_function(main_is % "map", timeout=5_000)
        expect(page.locator("#map")).to_be_visible()
        expect(page.locator("#waterfall")).to_be_hidden()
        shown_id = page.evaluate("() => window.zetaTest.shown()")
        assert shown_id == "tone", shown_id
        expect(tab).to_have_attribute("aria-selected", "true")
        tone = page.locator('#tabs .src-tab[data-id="tone"]')
        expect(tone).to_have_class(re.compile(r"\bkept\b"))
        expect(tone).to_have_attribute("aria-selected", "false")
        shown = view_show(page)
        assert "main map" in shown and "map auto" in shown, shown
        # A jobs poll and the source_list after it (another source's jobs gone, syncTabs run)
        # keep the tab and the map shown.
        stop_spectrum_jobs(url, secret, "retune")
        with page.expect_response(
                lambda r: is_op("source_list")(r.request), timeout=10_000) as resp:
            page.evaluate("() => window.zetaTest.poll()")
        resp.value.finished()
        page.evaluate("() => new Promise((r) => requestAnimationFrame(() => r()))")
        expect(tab).to_have_count(1)
        expect(tab).to_have_attribute("aria-selected", "true")
        expect(tone).to_have_class(re.compile(r"\bkept\b"))
        main = page.evaluate("() => document.documentElement.dataset.main")
        assert main == "map", f"after a source_list: main {main}"
        assert "main map" in view_show(page)
        tone.click()
        page.wait_for_function(main_is % "rf", timeout=5_000)
        expect(tone).not_to_have_class(re.compile(r"\bkept\b"))
        after = ticks(page)
        assert after == before, f"ticks {before} then {after}"
        job1 = page.evaluate("() => window.zetaTest.wf().jobId")
        assert job1 == job0, f"spectrum job {job0} then {job1}"
        run_cmd(page, "view set map on")
        page.wait_for_function(main_is % "map", timeout=5_000)
        run_cmd(page, "view set map off")
        page.wait_for_function(main_is % "rf", timeout=5_000)
        # The box menu goes with the waterfall (as a source switch drops it). Switched from
        # the command line: a click on the Map tab would close it as any press outside does.
        page.wait_for_function("() => window.zetaTest.wf().painted > 40", timeout=10_000)
        menu = drag_menu(page)
        run_cmd(page, "view set main map")
        page.wait_for_function(main_is % "map", timeout=5_000)
        expect(menu).to_be_hidden()
        run_cmd(page, "view set main rf")
        page.wait_for_function(main_is % "rf", timeout=5_000)
        # A stored `map on` from before `main` still shows the map after a reload.
        page.evaluate("() => sessionStorage.setItem('zeta.view', JSON.stringify({map: 'on'}))")
        page.reload()
        page.wait_for_function(main_is % "map", timeout=10_000)
        expect(page.locator("#map")).to_be_visible()
        run_cmd(page, "view reset")
        page.wait_for_function(main_is % "rf", timeout=5_000)
        page.set_viewport_size(NARROW)
        tab.click()
        page.wait_for_function(main_is % "map", timeout=5_000)
        expect(page.locator("#map")).to_be_visible()
        # A logout with the map shown leaves no map box over the login.
        page.evaluate("() => { window.zetaTest.setSecret('wrong'); window.zetaTest.poll(); }")
        expect(page.locator("#login")).to_be_visible()
        page.wait_for_function(
            "() => getComputedStyle(document.getElementById('map')).display === 'none'",
            timeout=5_000)
        page.fill("#secret", secret)
        page.click("#connect")
        expect(page.locator("#login")).to_be_hidden()
    finally:
        run_cmd(page, "view reset")
        page.set_viewport_size(WIDE)


def scenario_home_gives_distance_and_bearing(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    errors = page_errors(page)
    # No station, so `home none` leaves the row without a distance (the page reads it at load).
    http_json(url, secret, "/op", {"op": "station_clear"})
    try:
        home_gives_distance_and_bearing(page, url, secret, errors)
    finally:
        set_demo_station(url, secret)


def home_gives_distance_and_bearing(page, url, secret, errors):
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set home -27.50,153.00")
    expect(view_line(page, "home = -27.5,153")).to_be_visible()
    run_cmd(page, "view set home 91,0")
    expect(view_line(page, '"91,0"', error=True)).to_be_visible()
    db = page.evaluate(
        """() => import('./map.js').then((m) =>
             m.distanceBearing({lat: -27.5, lon: 153.0}, {lat: -27.4, lon: 153.1}))""")
    assert abs(db["km"] - 15.0) <= 0.3, f"distanceBearing {db}"
    assert abs(db["deg"] - 42) <= 2, f"distanceBearing {db}"
    job = start_fake_pos(page, url, secret)
    try:
        pos = page.locator(f'#jobs .job[data-id="{job}"] .pos')
        expect(pos).to_have_text(re.compile(r"^\d+(\.\d+)? km, \d+°$"), timeout=10_000)
        # The last fix, -27.41,153.11 from -27.50,153.00: 14.8 km at 47°.
        expect(pos).to_have_text("14.8 km, 47°")
        run_cmd(page, "view set home none")
        expect(pos).to_have_count(0)
        assert not errors, f"console errors: {errors}"
    finally:
        stop_job(url, secret, job)


def scenario_station_is_the_default_home(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    errors = page_errors(page)
    http_json(url, secret, "/op", {"op": "station_set", "lat": -27.5, "lon": 153.0,
                                   "alt_m": 10.0, "region": "AU", "antennas": None})
    job = None
    try:
        # Read once at page load: no `view set home` needed.
        select_source(page, url, secret, "tone")
        page.wait_for_function(
            "() => { const h = window.zetaTest.home(); return !!h && h.lat === -27.5"
            " && h.lon === 153; }", timeout=10_000)
        assert view_value(page, "home") == "home none", view_value(page, "home")
        job = start_fake_pos(page, url, secret)
        pos = page.locator(f'#jobs .job[data-id="{job}"] .pos')
        expect(pos).to_have_text("14.8 km, 47°", timeout=10_000)
        # The view's home takes precedence.
        run_cmd(page, "view set home -27.41,153.11")
        assert page.evaluate("window.zetaTest.home()") == {"lat": -27.41, "lon": 153.11}
        run_cmd(page, "view set home none")
        assert not errors, f"console errors: {errors}"
    finally:
        if job:
            stop_job(url, secret, job)
        set_demo_station(url, secret)


# ---- lit sites (plan 32 Task 9) ---------------------------------------------------------
# The node's register stub (ui.rs fake_register_rows) answers two transmitters on the tone's
# band, 16K0F1D at Example Hill 9 km north-west of the demo station and 12K5A3E at Example
# Ridge 20 km east, and a receiver; the node's station is the demo station.

def lit_sites(page):
    """The lit sites on the map as (agree, confirmed) pairs."""
    return page.locator("#map path.map-site").evaluate_all(
        "els => els.map(e => [e.dataset.agree, e.dataset.confirmed !== undefined])")


def hover_site_of(page, licensee):
    """Hover each lit site until its tooltip names `licensee`; that site's locator."""
    site = page.locator("#map path.map-site")
    tip = page.locator("#map .leaflet-tooltip")
    for i in range(site.count()):
        site.nth(i).hover()
        if licensee in (tip.text_content() or ""):
            return site.nth(i)
    raise AssertionError(f"no lit site of {licensee}")


def origins_of(url, secret, job, source=None, center_hz=None, bandwidth_hz=None):
    """`origin_lookup` by `job` (or, with `job` None, the band of `source`), measured as FM
    (the fake_pos row states no modulation): the 16K0F1D row fits, the 12K5A3E row
    disagrees. The answer."""
    return http_json(url, secret, "/op", {"op": "origin_lookup", "job": job, "source": source,
                                          "center_hz": center_hz, "bandwidth_hz": bandwidth_hz,
                                          "modulation": ["fm"]})["value"]


def scenario_origins_light_sites(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    select_source(page, url, secret, "tone")
    page.set_viewport_size(WIDE)
    # At the tone's centre, the row's own 40 kHz (its `min_hz`; a narrower band is refused).
    job = start_fake_pos(page, url, secret)
    other = None
    badge = page.locator("#tabs .map-tab .count")
    try:
        # Lit while the map was never shown (no Leaflet map yet): the badge counts them and
        # the map draws them on its first show.
        job_row(page, job).locator("button.origins").click()   # the job form; the page follows the feed
        expect(badge).to_have_text("2", timeout=10_000)
        assert page.evaluate("() => window.zetaTest.litKeys()") == [job]
        # A node annotation, not a decode (ruling N): a transcript line, no ribbon.
        expect(page.locator("#transcript .line.note", has_text="2 sites on")).to_have_count(1)
        expect(page.locator("#waterfall .ov-ribbon", has_text="sites on")).to_have_count(0)
        page.locator("#tabs .src-tab.map-tab").click()
        expect(page.locator("#map path.map-site")).to_have_count(2, timeout=10_000)
        # The job form reads the job's own modulation (the fake_pos row states none): unknown.
        agree = sorted(a for a, _ in lit_sites(page))
        assert agree == ["unknown", "unknown"], agree
        expect(page.locator("#map path.map-bearing")).to_have_count(2)
        # Brightness is the score times the freshness, per site.
        bright = page.locator("#map path.map-site").evaluate_all(
            "els => els.map((e) => Number(e.style.getPropertyValue('--site-brightness')))")
        assert len(bright) == 2 and min(bright) > 0, bright
        tip = page.locator("#map .leaflet-tooltip")
        site = page.locator("#map path.map-site")
        hill = hover_site_of(page, "Example Water Authority")
        expect(tip).to_contain_text("Example Water Authority")
        expect(tip).to_contain_text("16K0F1D")
        expect(tip).to_contain_text(re.compile(r"0\.\d+ unknown"))
        hill.click()
        pop =page.locator("#map .leaflet-popup-content")
        expect(pop).to_contain_text("licence 0000001")
        # The register's power and what its estimate expects here, as the note words them.
        expect(pop).to_contain_text(re.compile(r"5 W.*expected about -?\d+ dBm"))
        expect(pop.locator("button")).to_have_count(0)
        run_cmd(page, "view set origin_fade_s 2")
        # fake_pos sent its last event 2 s in.
        expect(page.locator("#map path.map-site")).to_have_count(0, timeout=8_000)
        expect(badge).to_have_text("")
        # A long fade again, so what follows is the job's stop and not the fade.
        run_cmd(page, "view set origin_fade_s 300")
        job_row(page, job).locator("button.origins").click()
        expect(page.locator("#map path.map-site")).to_have_count(2, timeout=10_000)
        page.locator('#tabs .src-tab[data-id="tone"]').click()
        stop_job(url, secret, job)
        page.evaluate("() => window.zetaTest.poll()")
        # Review focus 3: the set goes with the job, at once.
        page.wait_for_function("() => window.zetaTest.litKeys().length === 0", timeout=3_000)
        expect(badge).to_have_text("", timeout=1_000)
        page.locator("#tabs .src-tab.map-tab").click()
        expect(page.locator("#map path.map-site")).to_have_count(0)
        # A job the overlays do not follow (an fm_demod on a source the page does not show,
        # not positioned): Origins lights its sites from the op's answer and notes them.
        other = start_job(url, secret, "fm_demod", "tone", 100_000_000, 12_500)
        page.locator('#tabs .src-tab[data-id="quiet"]').click()
        job_row(page, other).locator("button.origins").click()
        page.wait_for_function("(j) => window.zetaTest.litKeys().includes(j)", arg=other,
                               timeout=10_000)
        expect(page.locator("#transcript .line.note", has_text=re.compile(
            rf"fm_demod {other[-6:]}: \d+ sites? on 100 MHz"))).to_have_count(1, timeout=5_000)
    finally:
        run_cmd(page, "view reset")
        stop_job(url, secret, job)
        if other:
            stop_job(url, secret, other)


def scenario_origins_from_what_is_this_and_bits(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    clear_captures(url, secret)
    stop_bits_jobs(url, secret)
    try:
        # The box menu has no Origins entry (plan 37): What is this? on the box answers it,
        # lighting the classification's own origins, the box's measured label named.
        menu = open_menu_on_tone(page, url, secret)
        expect(menu.locator('.ctx-item[data-action="origins"]')).to_have_count(0)
        menu_click(page, "classify")
        expect(menu).to_be_hidden()
        expect(page.locator("#transcript .line.op", has_text=re.compile(r"^classify .*→ ok"))
               .first).to_be_visible(timeout=15_000)
        expect(page.locator("#tabs .map-tab .count")).to_have_text("2", timeout=10_000)
        keys = page.evaluate("() => window.zetaTest.litKeys()")
        assert len(keys) == 1 and keys[0].startswith("classify:"), keys
        # It says what it found in the transcript: the register's answer, its sites named.
        block = wait_until(lambda: register_block(page), 5, "the register's verdict line")
        assert sum(1 for line in block if line.startswith("Example ")) == 2, block
        page.locator("#tabs .src-tab.map-tab").click()
        expect(page.locator("#map path.map-site")).to_have_count(2, timeout=10_000)
        # The tone's label is `carrier`, which neither stub transmitter (FM, AM) fits: the
        # label reached the node (a null modulation would read `unknown`).
        agree = sorted(a for a, _ in lit_sites(page))
        assert agree == ["disagrees", "disagrees"], agree
        # The drawing of a fit, from the node's answer for FM (the fitting site is brighter,
        # the disagreeing one a dashed ring, one bearing).
        page.evaluate("() => window.zetaTest.lightOrigin(window.zetaTest.litKeys()[0], {origins: []})")
        fm = origins_of(url, secret, None, "tone", 100_000_000, 9_600)
        page.evaluate("(a) => window.zetaTest.lightOrigin('band:fm', a)", fm)
        expect(page.locator("#map path.map-site")).to_have_count(2)
        agree = sorted(a for a, _ in lit_sites(page))
        assert agree == ["disagrees", "fits"], agree
        expect(page.locator("#map path.map-bearing")).to_have_count(1)
        marks =page.locator("#map path.map-site").evaluate_all(
            """els => Object.fromEntries(els.map((e) => [e.dataset.agree,
                 [Number(e.style.getPropertyValue('--site-brightness')),
                  e.getAttribute('stroke-dasharray')]]))""")
        assert marks["fits"][0] > marks["disagrees"][0] > 0, marks
        assert marks["disagrees"][1] and not marks["fits"][1], marks
        # A confirmed origin (a heard callsign) wears the ring.
        page.evaluate("""() => window.zetaTest.lightOrigin('band:ring', {
            t_ns: Date.now() * 1e6, origins: [{score: 1, agree: 'fits',
              confirmed: {field: 'callsign', value: 'XX4EX'},
              allocation: {lat: -27.45, lon: 153.0, licensee: 'Example Water Authority',
                           site: 'Example Hill'}}]})""")
        expect(page.locator("#map path.map-site[data-confirmed]")).to_have_count(1)
        page.locator('#tabs .src-tab[data-id="tone"]').click()
        # The Bits header's button: a bits job on a tone capture asks by its job.
        cap = start_job(url, secret, "capture", "tone", 100_001_000, 6_000)
        two_windows(url, secret, cap)
        wait_until(lambda: len(capture_ops(url, secret, "capture_list", signal=None)) == 2,
                   30, "two captures")
        newest = capture_ops(url, secret, "capture_list", signal=None)[0]["id"]
        http_json(url, secret, "/op", {"op": "bits_start", "capture": newest,
                                       "modulation": "fsk", "symbol_rate_baud": 4800,
                                       "order": 2})
        page.evaluate("() => window.zetaTest.poll()")
        page.locator('#panes .pane-tab[data-pane="bits"]').click()
        page.locator('#bits button[data-action="origins"]').click()
        expect(page.locator("#transcript .line.note", has_text="bits ")).to_contain_text(
            "sites on", timeout=10_000)
        page.locator("#tabs .src-tab.map-tab").click()
        expect(page.locator("#map path.map-site")).not_to_have_count(0, timeout=10_000)
    finally:
        run_cmd(page, "view reset")
        stop_bits_jobs(url, secret)
        clear_captures(url, secret)
        # The capture job ended on its own, so the node may have proposed a signature of
        # it (plan 19.3): one left proposed keeps the Explore tab eligible after this.
        clear_signatures(url, secret)


def scenario_no_station_lights_without_bearings(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    http_json(url, secret, "/op", {"op": "station_clear"})
    job = None
    try:
        select_source(page, url, secret, "tone")
        job = start_fake_pos(page, url, secret)
        answer = origins_of(url, secret, job)
        assert answer["from"] is None and answer["from_note"] == "no station set", answer
        page.locator("#tabs .src-tab.map-tab").click()
        expect(page.locator("#map path.map-site")).to_have_count(2, timeout=10_000)
        expect(page.locator("#map path.map-bearing")).to_have_count(0)
        note = page.locator("#map .map-note")
        expect(note).to_be_visible()
        expect(note).to_contain_text("no station set")
        page.locator('#map path.map-site[data-agree="fits"]').hover()
        tip = page.locator("#map .leaflet-tooltip")
        expect(tip).to_contain_text("Example Water Authority")
        assert " km" not in tip.text_content(), tip.text_content()
    finally:
        run_cmd(page, "view reset")
        if job:
            stop_job(url, secret, job)
        set_demo_station(url, secret)


def scenario_classify_lights_sites(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    try:
        menu = open_menu_on_tone(page, url, secret)
        menu_click(page, "classify")
        expect(menu).to_be_hidden()
        line = page.locator("#transcript .line.op", has_text=re.compile(r"^classify .*→ ok"))
        expect(line.first).to_be_visible(timeout=15_000)
        expect(page.locator("#tabs .map-tab .count")).to_have_text("2", timeout=5_000)
        keys = page.evaluate("() => window.zetaTest.litKeys()")
        assert len(keys) == 1 and keys[0].startswith("classify:"), keys
        page.locator("#tabs .src-tab.map-tab").click()
        expect(page.locator("#map path.map-site")).to_have_count(2, timeout=10_000)
        expect(page.locator("#map path.map-bearing")).to_have_count(
            sum(1 for a, _ in lit_sites(page) if a != "disagrees"))
        run_cmd(page, "view set origin_fade_s 2")
        expect(page.locator("#map path.map-site")).to_have_count(0, timeout=6_000)
        assert page.evaluate("() => window.zetaTest.litKeys()") == []
    finally:
        run_cmd(page, "view reset")


# ---- the register's answer (plan 37 Task 8) -----------------------------------------------
# ui.rs serve_register: the rows above, a band plan segment about the tone (FIXED and MOBILE
# primary, RADIOLOCATION secondary) and the hill licence's `rx` 4.6 MHz below the tone; the
# stub's data date is 2026-01-01.
REGISTER_AS_OF = "(register data as of 2026-01-01)"
PAIRED_MHZ = "95.4000 MHz"
VERDICT_LINE = re.compile(
    r"^(register (agrees|disagrees|unreachable|could not list licences):|nothing licensed)")
# A candidate line: holder, site, distance and bearing, the emission in words, then what the
# register's estimate says (left out when it has none) and whether the observer is off the beam.
CANDIDATE_LINE = re.compile(
    r"^Example [A-Za-z ]+, Example [A-Za-z]+, \d+ km \d+°, [A-Za-z ,()-]+?"
    r"(, expected about -?\d+ dBm)?(, pointed away)?"
    r"(, polarisation [A-Z]+)?(, one of \d+ sites on this frequency)?$")


def register_block(page):
    """The transcript's notes from its last verdict line on, or None before one came."""
    notes = page.locator("#transcript .line.note").all_text_contents()
    at = [i for i, t in enumerate(notes) if VERDICT_LINE.match(t)]
    return notes[at[-1]:] if at else None


def scenario_what_is_this_shows_the_register_answer(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    try:
        menu = open_menu_on_tone(page, url, secret)
        # Origins left the box menu: What is this? answers it.
        expect(page.locator('#ctx [data-action="origins"]')).to_have_count(0)
        menu_click(page, "classify")
        expect(menu).to_be_hidden()
        block = wait_until(lambda: register_block(page), 15, "the register's verdict line")
        verdict, band, rest = block[0], block[1], block[2:]
        assert re.match(r"^register (agrees|disagrees): ", verdict), block
        assert verdict.endswith(f" {REGISTER_AS_OF}"), block
        assert band.startswith("band: FIXED, MOBILE"), block
        cands = [line for line in rest if CANDIDATE_LINE.match(line)]
        assert 1 <= len(cands) <= 3 and rest[:len(cands)] == cands, block
        assert cands[0].startswith("Example Water Authority, Example Hill, 9 km "), block
        assert "Frequency modulation" in cands[0], block
        assert any(", expected about " in c for c in cands), block
        after = rest[len(cands)]
        assert after.startswith("belongs to: ") and PAIRED_MHZ in after, block
        # The sites are on the map, as What is this? lit them before.
        expect(page.locator("#tabs .map-tab .count")).to_have_text("2", timeout=5_000)
        page.locator("#tabs .src-tab.map-tab").click()
        expect(page.locator("#map path.map-site")).to_have_count(2, timeout=10_000)
        # The wording the stub's data does not reach: a beam pointed away, a partial answer,
        # no expected level, no register at all.
        lines = page.evaluate(
            """async () => {
              const { registerLines } = await import('./units.js');
              const c = (name, geometry, expected, beamwidth_deg) => ({
                device: {center_hz: 1e8, emission: '16K0F3E', beamwidth_deg,
                         emission_decoded: {modulation_name: 'Frequency modulation',
                                            info_name: 'telephony'}},
                site: {id: 'S9', name: 'Example ' + name, lat: 0, lon: 0},
                licence: {number: '9'}, holder: {name: 'Example Holder'},
                geometry, expected, related: null});
              // One site of a same-frequency network: its polarisation is what may tell it
              // from the others.
              const net = c('Ridge', null, null, 60);
              net.network_sites = 3;
              net.device.polarisation = 'H';
              return registerLines({
                provider: 'acma', region: 'AU', as_of: null,
                status: {state: 'partial', reason: null,
                         failed: [{query: 'plan_span', reason: 'timed out'}]},
                plan: [],
                candidates: [
                  c('Mast', {distance_km: 12.4, bearing_deg: 359.7, off_beam_deg: 80,
                             horizon_km: 40, beyond_horizon: false},
                    {mode: 'line_of_sight', level_dbm: -71.6, in_range: 'yes', unknown: []}, 60),
                  c('Tower', {distance_km: 3, bearing_deg: 90, off_beam_deg: 10,
                              horizon_km: 40, beyond_horizon: false}, null, 60),
                  net,
                ],
                area_candidates: [], matched: 2, truncated: false, assumptions: {},
                verdict: {kind: 'agrees', weak: false, summary: 'register agrees: Example Holder'}});
            }""")
        assert lines == [
            "register agrees: Example Holder",
            "register partly answered: plan_span: timed out",
            "Example Holder, Example Mast, 12 km 0°, Frequency modulation, telephony, "
            "expected about -72 dBm, pointed away",
            "Example Holder, Example Tower, 3 km 90°, Frequency modulation, telephony",
            "Example Holder, Example Ridge, Frequency modulation, telephony, polarisation H, "
            "one of 3 sites on this frequency",
        ], lines
        assert page.evaluate(
            "async () => (await import('./units.js')).registerLines(null)") == [], "null register"
        # A register whose candidates query failed could not list licences: the verdict says
        # so (and an answer with no verdict reads the same), the band line still follows, and
        # nothing reads as "nothing licensed".
        listing = page.evaluate(
            """async () => {
              const { registerLines } = await import('./units.js');
              const a = (verdict) => ({
                provider: 'acma', region: 'AU', as_of: null,
                status: {state: 'partial', reason: null,
                         failed: [{query: 'candidates', reason: 'no column `x`'}]},
                plan: [{min_hz: 1, max_hz: 2, footnotes: [],
                        services: [{name: 'FIXED', primary: true, qualifier: null}]}],
                candidates: [], area_candidates: [], matched: 0, truncated: false,
                assumptions: {}, verdict});
              return [
                registerLines(a({kind: 'unknown', weak: false,
                                 summary: 'register could not list licences: no column `x`'})),
                registerLines(a(null)),
              ];
            }""")
        for got in listing:
            assert got == [
                "register could not list licences: no column `x`",
                "register partly answered: candidates: no column `x`",
                "band: FIXED",
            ], got
        # The origin summary words the register's status as the node's origin::summary does.
        summaries = page.evaluate(
            """async () => {
              const { originSummary } = await import('./units.js');
              const a = (register_rows, register_status) => ({
                origins: [], band: {center_hz: 403025000, bandwidth_hz: 12500},
                register_rows, register_status});
              return [
                originSummary(a(0, {state: 'unreachable', reason: 'timed out', failed: []})),
                originSummary(a(4, {state: 'partial', reason: null,
                  failed: [{query: 'candidates', reason: 'no column `x`'},
                           {query: 'area_devices', reason: 'timed out'}]})),
                originSummary(a(4, {state: 'partial', reason: null,
                  failed: [{query: 'area_devices', reason: 'timed out'}]})),
                originSummary(a(0, {state: 'ok', reason: null, failed: []})),
                originSummary(a(0, undefined)),
                originSummary(a(null, null)),
                // Lit sites: each with the level the register's estimate expects, when it
                // has one.
                originSummary({
                  band: {center_hz: 403025000, bandwidth_hz: 12500},
                  origins: [
                    {allocation: {licensee: 'Example Holder', site: 'Example Mast',
                                  distance_km: 12.4, expected_level_dbm: -71.6},
                     agree: 'fits', score: 1},
                    {allocation: {licensee: 'Example Holder', site: 'Example Tower'},
                     agree: 'unknown', score: 0.8},
                  ]}),
              ];
            }""")
        assert summaries == [
            "register unreachable: timed out",
            "register could not list licences: no column `x`; partial answer: candidates, "
            "area_devices failed",
            "no licensed transmitter on 403.025 MHz",
            "register gave no rows",
            "register gave no rows",
            "no register provider",
            "2 sites on 403.025 MHz: Example Holder, Example Mast 12 km fits 1.0, expected about "
            "-72 dBm; Example Holder, Example Tower unknown 0.8",
        ], summaries
        # A power as the node's note words it: the transmitter's, else the radiated power,
        # marked; a zero is no figure.
        powers = page.evaluate(
            """async () => {
              const { powerText, registerText } = await import('./units.js');
              return [
                powerText({power_w: 25, eirp_w: 50000}),
                powerText({power_w: null, eirp_w: 50000}),
                powerText({power_w: 0, eirp_w: 0.5}),
                powerText({power_w: 0, eirp_w: null}),
                registerText([{role: 'tx', licensee: 'Example Holder', site: 'Example Mast',
                               distance_km: 42, power_w: null, eirp_w: 50000,
                               emission: '6M70V7W'}]),
              ];
            }""")
        assert powers == [
            "25 W", "50 kW EIRP", "0.5 W EIRP", None,
            "register says 6M70V7W Example Holder, Example Mast, 42 km, 50 kW EIRP",
        ], powers
    finally:
        run_cmd(page, "view reset")


def scenario_an_unreachable_register_says_so(page, url, secret):
    """A node whose register is a closed port: What is this? says the register is unreachable,
    never that nothing is licensed."""
    here = os.path.dirname(os.environ["ZETA_UI_STATE_DIR"])
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        closed = s.getsockname()[1]
    proc, node = start_node("test-build-unreachable", os.path.join(here, "unreachable-state"),
                            os.path.join(here, "tone.sigmf-meta"), secret,
                            extra=["--knowledge-acma", f"http://127.0.0.1:{closed}"])
    try:
        set_demo_station(node, secret)
        menu = open_menu_on_tone(page, node, secret)
        menu_click(page, "classify")
        expect(menu).to_be_hidden()
        block = wait_until(lambda: register_block(page), 20, "the register's verdict line")
        assert block[0].startswith("register unreachable: "), block
        notes = page.locator("#transcript .line.note").all_text_contents()
        assert not any("nothing licensed" in t for t in notes), notes
    finally:
        stop_node(proc)


# ---- heard sites (plan 35 Task 4) -------------------------------------------------------
# The node's `fake_vdl2` row (ui.rs) names its ground stations (`subject.station`): its lines,
# 2 s into the job, are three aircraft frames addressed (`dst`) to the ground station 1A2B3C
# and 1A2B3C's own uplink, once (fake lines are written whole, never repeated here). On the
# tone's band, which the register stub answers, the job's origin answer lights both stub
# transmitters as heard, graded `from`.

def scenario_heard_sites(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    page.set_viewport_size(WIDE)
    job = start_subject_job(page, url, secret, "fake_vdl2", bandwidth_hz=42_000)
    # A row without `station` beside it, so the page's station gate is seen to hold.
    plain = start_subject_job(page, url, secret, "fake_subjects")
    sites = page.locator("#map path.map-site")
    heard = page.locator('#map path.map-site[data-heard="from"]')
    try:
        # The node's tally first, so the lookup answers `heard` already.
        def tallied():
            ctx = http_json(url, secret, "/op", {"op": "job_context", "job": job})["value"]
            s = (ctx.get("stations") or {}).get("1A2B3C")
            return s if s and s["from"] == 1 and s["to"] == 3 else None
        wait_until(tallied, 10, "1A2B3C heard once, addressed three times")
        # The page timed the station frames of the station row, and none of the other row,
        # whose events it saw too (each job's subjects all merged).
        for j in (job, plain):
            page.wait_for_function("(j) => window.zetaSubjects.size(j) === 3", arg=j,
                                   timeout=10_000)
        last = "(j) => window.zetaTest.lastStationEvent(j)"
        assert page.evaluate(last, job) is not None, "no station frame timed on fake_vdl2"
        assert page.evaluate(last, plain) is None, "a station frame timed on fake_subjects"
        job_row(page, job).locator("button.origins").click()
        expect(page.locator("#tabs .map-tab .count")).to_have_text("2", timeout=10_000)
        page.locator("#tabs .src-tab.map-tab").click()
        expect(sites).to_have_count(2, timeout=10_000)
        expect(heard).to_have_count(2)
        expect(page.locator("#map path.map-bearing")).to_have_count(2)
        # A heard site paints at freshness alone: brighter than its score.
        answer = http_json(url, secret, "/op", {"op": "job_context", "job": job})["value"]["origins"]
        scores = [o["score"] for o in answer["origins"]]
        assert all(o["heard"]["grade"] == "from" for o in answer["origins"]), answer
        assert max(scores) < 0.9, scores
        bright = sites.evaluate_all(
            "els => els.map((e) => Number(e.style.getPropertyValue('--site-brightness')))")
        assert min(bright) >= 0.9, bright
        # The hover names the grade, the popup each station's counts.
        tip = page.locator("#map .leaflet-tooltip")
        hill = hover_site_of(page, "Example Water Authority")
        hill_tip = page.locator("#map .leaflet-tooltip", has_text="Example Water Authority")
        expect(hill_tip).to_contain_text("ground station heard, 1 frame")
        # The frames' time is the tone recording's clock, no age on the page's: none given.
        expect(hill_tip).not_to_contain_text("min ago")
        hill.click()
        pop = page.locator("#map .leaflet-popup-content")
        expect(pop).to_contain_text("1A2B3C: heard 1, addressed by 3")
        page.keyboard.press("Escape")
        # The `to` grade on a disagreeing site: still filled, still a bearing, its own mark,
        # never the confirmed ring.
        page.evaluate("""() => window.zetaTest.lightOrigin('band:heard-to', {
            t_ns: Date.now() * 1e6, from: {kind: 'station', lat: -27.3842, lon: 153.1175},
            stations: {'1A2B3C': {from: 0, to: 2, first_ns: Date.now() * 1e6,
                                  last_ns: Date.now() * 1e6}},
            origins: [{score: 0.2, agree: 'disagrees', confirmed: null,
              heard: {last_ns: Date.now() * 1e6, grade: 'to'},
              allocation: {lat: -27.30, lon: 153.30, licensee: 'Example Airways',
                           site: 'Example Tower'}}]})""")
        to = page.locator('#map path.map-site[data-heard="to"]')
        expect(to).to_have_count(1)
        expect(page.locator("#map path.map-bearing")).to_have_count(3)
        assert to.get_attribute("data-confirmed") is None
        assert to.evaluate("(e) => getComputedStyle(e).fill") != "none"
        to.hover()
        expect(page.locator("#map .leaflet-tooltip", has_text="Example Airways")).to_contain_text(
            "ground station addressed by 2 frames, last 0 min ago")
        page.evaluate("() => window.zetaTest.lightOrigin('band:heard-to', {origins: []})")
        expect(to).to_have_count(0)
        # No station frame comes again: lit afresh, the site fades on the view's fade.
        run_cmd(page, "view set origin_fade_s 2")
        job_row(page, job).locator("button.origins").click()
        page.wait_for_function(
            """() => {
              const e = document.querySelector('#map path.map-site[data-heard="from"]');
              if (!e) return false;
              const b = Number(e.style.getPropertyValue('--site-brightness'));
              return b > 0 && b <= 0.5;
            }""", timeout=3_000)
        # The Subjects table marks the ground station's row and no aircraft's.
        open_subjects(page)
        expect(page.locator('#subjects tr.subject.station[data-key="1A2B3C"]')).to_have_count(
            1, timeout=10_000)
        expect(page.locator('#subjects tr.subject[data-key="7C0000"]')).to_have_count(1)
        expect(page.locator('#subjects tr.subject.station[data-key="7C0000"]')).to_have_count(0)
        expect(page.locator("#subjects tr.subject.station")).to_have_count(1)
        assert not errors, f"console errors: {errors}"
    finally:
        run_cmd(page, "view reset")
        stop_job(url, secret, job)
        stop_job(url, secret, plain)


# ---- one selection (plan 37 Task 9) -------------------------------------------------------
# The stub gives each of its rows a site id of its own: Example Hill's transmitter on the
# tone is one channel at its site (the licence's `rx` stands at another id).

def site_of(page, licensee):
    """The lit site whose tooltip names `licensee`, hovering each in turn and reading the newest
    tooltip (the one before may still be fading out)."""
    site = page.locator("#map path.map-site")
    for i in range(site.count()):
        site.nth(i).hover()
        tip = page.locator("#map .leaflet-tooltip").last
        expect(tip).to_be_visible()
        if licensee in (tip.text_content() or ""):
            return site.nth(i)
    raise AssertionError(f"no lit site of {licensee}")


def close_popup(page):
    """Close the map's open popup, if any, so it covers no marker the next click needs."""
    close = page.locator("#map .leaflet-popup-close-button")
    if close.count() > 0:
        # Clicked in the page in one step: a popup redrawn by a subject's next fix replaces the
        # button, and a locator click waiting for it to hold still then retries until it times
        # out on a slow runner.
        close.evaluate_all("(els) => els.forEach((e) => e.click())")
        expect(close).to_have_count(0)


def scenario_a_map_site_can_be_selected(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    errors = page_errors(page)
    job = None
    selected = page.locator("#map path.map-site.selected")
    row = page.locator("#subjects tr.site-selected")
    marks = page.locator("#waterfall .site-channel")
    try:
        menu = open_menu_on_tone(page, url, secret)
        menu_click(page, "classify")
        expect(menu).to_be_hidden()
        expect(page.locator("#tabs .map-tab .count")).to_have_text("2", timeout=15_000)
        # A subject with a fix, so a marker click can take the selection.
        job = start_subject_job(page, url, secret, "fake_subjects")
        page.locator("#tabs .src-tab.map-tab").click()
        expect(page.locator("#map .map-subject")).to_have_count(2, timeout=10_000)
        expect(page.locator("#map path.map-site")).to_have_count(2, timeout=10_000)
        hill = site_of(page, "Example Water Authority")
        hill.click()
        expect(hill).to_have_class(re.compile(r"\bselected\b"))
        expect(selected).to_have_count(1)
        # Its popup still opens on the same click.
        expect(page.locator("#map .leaflet-popup-content")).to_contain_text("licence 0000001")
        # The pane names it under its own heading, with the register's count of its channels.
        open_subjects(page)
        expect(row).to_have_count(1)
        expect(row).to_contain_text("Example Hill")
        expect(row).to_contain_text("Example Water Authority")
        expect(row).to_contain_text("1 channel", timeout=10_000)
        expect(page.locator("#subjects section.subject-site h3")).to_have_text("Site")
        # The waterfall marks the site's channel in view, under the pointer's way.
        expect(marks).to_have_count(1)
        expect(marks).to_have_attribute("data-role", "tx")
        expect(marks).to_have_attribute("title", "100.0000 MHz 16K0F1D")
        assert marks.evaluate("(e) => getComputedStyle(e).pointerEvents") == "none"
        # Only a channel inside the shown span is drawn, and a change of span redraws.
        r = page.evaluate(
            """async () => {
              const { state } = await import('./app.js');
              const ch = (hz, role) => ({channel: {center_hz: hz, bandwidth_hz: 16000, role,
                                                   emission: '16K0F3E'},
                                         licence_no: '9', licensee: 'Example Holder'});
              const s = state.wf.shown();
              const mid = (s.lo + s.hi) / 2;
              const n = () => document.querySelectorAll('#waterfall .site-channel').length;
              state.ov.siteChannels('test', [ch(mid, 'rx'), ch(s.hi + 1e6, 'tx')]);
              const one = n();
              const role = document.querySelector('#waterfall .site-channel').dataset.role;
              state.wf.setView(s.lo, mid - (s.hi - s.lo) / 8);
              const zoomed = n();
              state.wf.setView(s.lo, s.hi);
              const back = n();
              state.ov.clearSiteChannels();
              return {one, role, zoomed, back, cleared: n()};
            }""")
        assert r == {"one": 1, "role": "rx", "zoomed": 0, "back": 1, "cleared": 0}, r
        # A second click on the selected site clears it, a third selects it again.
        hill.click()
        expect(selected).to_have_count(0)
        expect(marks).to_have_count(0)
        hill.click()
        expect(selected).to_have_count(1)
        expect(marks).to_have_count(1, timeout=10_000)
        # Clicking a subject's marker moves the selection: the site and its marks go.
        close_popup(page)
        map_subject(page, "QFA1").click()
        expect(selected).to_have_count(0)
        expect(marks).to_have_count(0)
        expect(row).to_have_count(0)
        expect(page.locator("#subjects tr.subject.selected")).to_have_count(1)
        # Escape on the map clears a selection.
        close_popup(page)
        hill.click()
        expect(selected).to_have_count(1)
        page.locator("#map").focus()
        page.keyboard.press("Escape")
        expect(selected).to_have_count(0)
        expect(row).to_have_count(0)
        # The pane's Site row clears the selection itself: a site stays selected after its lit
        # set fades, when no marker may be left to click.
        close_popup(page)
        hill.click()
        expect(selected).to_have_count(1)
        expect(marks).to_have_count(1, timeout=10_000)
        clear = page.locator("#subjects tr.site-selected button.site-clear")
        expect(clear).to_have_attribute("aria-label", "Clear site selection")
        clear.click()
        expect(selected).to_have_count(0)
        expect(row).to_have_count(0)
        expect(marks).to_have_count(0)
        # A site whose provider gives no ids is selectable; nothing is asked, nothing marked.
        page.evaluate("""() => window.zetaTest.lightOrigin('band:noid', {
            t_ns: Date.now() * 1e6, origins: [{score: 1, agree: 'fits', confirmed: null,
              allocation: {lat: -27.30, lon: 153.30, licensee: 'Example Airways',
                           site: 'Example Tower', site_id: null, provider: 'other'}}]})""")
        close_popup(page)
        tower = site_of(page, "Example Airways")
        tower.click()
        expect(tower).to_have_class(re.compile(r"\bselected\b"))
        expect(row).to_contain_text("Example Tower")
        expect(row).to_contain_text("no channel list")
        expect(marks).to_have_count(0)
        assert not errors, f"console errors: {errors}"
        # A lookup that fails says so in the transcript and draws nothing (the browser logs
        # the refused op, the one error allowed from here on).
        page.evaluate("""() => window.zetaTest.lightOrigin('band:bad', {
            t_ns: Date.now() * 1e6, origins: [{score: 1, agree: 'fits', confirmed: null,
              allocation: {lat: -27.20, lon: 153.20, licensee: 'Example Rail',
                           site: 'Example Yard', site_id: 'not an id', provider: 'acma'}}]})""")
        close_popup(page)
        yard = site_of(page, "Example Rail")
        yard.click()
        expect(page.locator("#transcript .line.note", has_text="site Example Yard: ")).to_have_count(
            1, timeout=10_000)
        expect(row).to_contain_text("no channel list")
        expect(marks).to_have_count(0)
        others = [e for e in errors if not re.match(r"Failed to load resource: .* 422 .*/op\)$", e)]
        assert len(errors) - len(others) == 1 and not others, f"console errors: {errors}"
    finally:
        run_cmd(page, "view reset")
        if job:
            stop_job(url, secret, job)


def scenario_selecting_a_subject_lights_its_sites(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    page.set_viewport_size(WIDE)
    job = start_subject_job(page, url, secret, "fake_vdl2", bandwidth_hz=42_000)
    matched = page.locator("#map path.map-site.matched")
    try:
        page.wait_for_function("(j) => window.zetaSubjects.size(j) === 3", arg=job,
                               timeout=10_000)
        job_row(page, job).locator("button.origins").click()
        expect(page.locator("#tabs .map-tab .count")).to_have_text("2", timeout=10_000)
        page.locator("#tabs .src-tab.map-tab").click()
        expect(page.locator("#map path.map-site")).to_have_count(2, timeout=10_000)
        expect(matched).to_have_count(0)
        open_subjects(page)
        subject_row(page, "7C0000").click()
        expect(subject_row(page, "7C0000")).to_have_class(re.compile(r"\bselected\b"))
        # The sites of the subject's job's answer light; another set's do not.
        page.evaluate("""() => window.zetaTest.lightOrigin('band:other', {
            t_ns: Date.now() * 1e6, origins: [{score: 1, agree: 'fits', confirmed: null,
              allocation: {lat: -27.30, lon: 153.30, licensee: 'Example Airways',
                           site: 'Example Tower', site_id: null, provider: 'other'}}]})""")
        expect(page.locator("#map path.map-site")).to_have_count(3)
        expect(matched).to_have_count(2)
        expect(page.locator("#map path.map-site.selected")).to_have_count(0)
        # Escape in the pane clears the selection, and with it the match.
        subject_row(page, "7C0000").click()
        page.keyboard.press("Escape")
        expect(page.locator("#subjects tr.subject.selected")).to_have_count(0)
        expect(matched).to_have_count(0)
        assert not errors, f"console errors: {errors}"
    finally:
        run_cmd(page, "view reset")
        stop_job(url, secret, job)


# ---- subjects (plan 23 Task 2) ----------------------------------------------------------
# The node's `fake_subjects` row prints three aircraft in separate messages, `fake_fold` two
# sondes (ui.rs), each 2 s into the job.

def start_subject_job(page, url, secret, kind, source="tone", bandwidth_hz=40_000):
    """Start a subject fixture at a width of its own (identical bands are `duplicate`), its row
    waited for, so the page subscribes before the lines come; the job id."""
    job = start_job(url, secret, kind, source, 100_000_000, bandwidth_hz)
    job_row(page, job)
    return job


def subject_row(page, key):
    return page.locator(f'#subjects tr.subject[data-key="{key}"]')


def subject_keys(page):
    return page.locator("#subjects tr.subject").evaluate_all("els => els.map((e) => e.dataset.key)")


def subject_counts(page, job):
    return page.evaluate(
        "(job) => Object.fromEntries(window.zetaSubjects.list(job).map((s) => [s.key, s.count]))",
        job)


def scenario_subjects_store_merge_units_and_fill(page, url, secret):
    login(page, url, secret)
    r = page.evaluate(
        """async () => {
          const { mountSubjects, fillSummary, subjectLabel, subjectSummary, subjectValues } =
            await import('./subjects.js');
          const { metricText } = await import('./units.js');
          const fill = {
            aprs: fillSummary("{src} > {dst}: {n} {ok}",
                              {src: "VK3ABC", dst: "APRS", n: 7, ok: true}),
            nulls: fillSummary("{z} {absent} {o}", {z: null, o: {a: 1}}),
            rds1: fillSummary("{ps?pi} · {rt?}", {ps: "ZETA FM", pi: null, rt: null}),
            rds2: fillSummary("{ps?pi} · {rt?}", {pi: "2AB1", rt: "hello"}),
            adsb: fillSummary("{icao} {callsign?} {alt?} {lat?},{lon?}",
                              {icao: "7C6B2E", lat: -37.8}),
            keep: fillSummary("{a}{b?}", {a: "x:", b: null}),
            lat: fillSummary("{id} {lat?:.4}", {id: "S1", lat: -27.41234}),
            noLat: fillSummary("{id} {lat?:.4}", {id: "S1"}),
            plus: fillSummary("{n:+.2}", {n: 3}),
            text: fillSummary("{id:.1}", {id: "S1"}),
            notFormat: fillSummary("{a:x}", {a: 1}),
          };
          const metric = [
            [21000, "ft"], [421, "kt"], [245, "deg"], [5, "m_s"], [0, "ft"], [1200.4, "m"],
            [90, "km_h"], ["x", null], ["x", "ft"], [null, "ft"], [undefined, null],
            [-0.4, "m_s"], [-0.04, "m_s"], [359.6, "deg"], [0, "deg"],
          ].map(([v, u]) => metricText(v, u));
          const row = {
            protocol: "k",
            event: {summary: "{icao} {callsign?} {altitude_ft?}"},
            subject: {key: "icao", name: "aircraft", waterfall: "summary", heading: null,
                      label: "callsign",
                      columns: [{field: "callsign", label: "Callsign", unit: null},
                                {field: "altitude_ft", label: "Altitude", unit: "ft"}]},
          };
          const api = {op: async (o) => o.op === "modes_list"
            ? {value: {modes: [{id: "k"}, {id: "plain"}]}}
            : {value: {mode: {row: o.id === "k" ? row : {protocol: "p", subject: null}}}}};
          const view = {get: (k) => (k === "subject_dim_s" ? 60 : 300), onChange() {}};
          const store = mountSubjects(api, view);
          const before = store.rowOf("k") === undefined && store.rowOf("nosuch") === undefined;
          const learned = await store.lookup(["k", "plain", "nosuch"]);
          const job = {id: "J", kind: "k"};
          store.event(job, {icao: "A", callsign: "QFA1"});
          const s = store.event(job, {icao: "A", callsign: null, altitude_ft: 0});
          store.event(job, {icao: "A", callsign: "   "});
          store.event(job, {icao: "A", position: {lat: 1, lon: 2, alt_m: 100}});
          const fix = store.event(job, {icao: "A", position: {lat: 3, lon: 4, alt_m: null}});
          const proto = store.event(job, {icao: "__proto__", callsign: "P"});
          const out = {
            fill, metric, learned, before,
            noRow: store.rowOf("nosuch"), again: await store.lookup(["k"]),
            callsign: s.state.callsign, altitude: s.state.altitude_ft,
            nullProto: Object.getPrototypeOf(s.state) === null,
            count: fix.count, pos: fix.position,
            summary: subjectSummary(s), label: subjectLabel(s), values: subjectValues(s),
            labelOfKey: subjectLabel(store.event(job, {icao: "B"})),
            polluted: ({}).callsign !== undefined,
            protoKey: proto && proto.key, listed: store.list("J").length,
            lastHeard: store.lastHeard("J").key,
            blank: store.event(job, {icao: ""}),
            blanks: store.event(job, {icao: "  "}),
            absent: store.event(job, {callsign: "X"}),
            nullKey: store.event(job, {icao: null}),
            owned: store.event({id: "O", kind: "k", owner: "W"}, {icao: "A"}),
            unrowed: store.event({id: "P", kind: "plain"}, {icao: "A"}),
            looked: store.subjectOf(job, {icao: "A"}).count,
            lookedBlank: store.subjectOf(job, {icao: " "}),
            held: store.held("J", "A"), heldAny: store.held("J", null),
            heldNone: store.held("nosuch", null),
            selectedFirst: store.selected(),
          };
          const events = [];
          store.onSelect((sel) => events.push(sel));
          const drops = [];
          store.onDrop((j, k) => drops.push([j, k]));
          store.select("J", "A");
          out.selected = store.selected();
          store.sync([{id: "J", state: {status: "stopped"}}]);
          out.afterSync = store.list("J").length;
          out.lastAfterSync = store.lastHeard("J");
          out.dropped = drops.length;
          out.selectedAfter = store.selected();
          out.selectEvents = events;
          // A watch's merged section (plan 31 spec 4.7) goes with the watch, not its decoders.
          const { mountSubjectsPane } = await import('./subjects.js');
          const el = document.createElement("div");
          document.body.append(el);
          let jobsNow = [];
          const pane = mountSubjectsPane(el, store, view, {jobs: () => jobsNow});
          const watch = (decoding, status = "running") => ({
            id: "W0123456", kind: "watch", state: {status},
            context: {watch: {decoding: decoding.map((j) => ({job: j, mode: "k"}))}}});
          const dec = {id: "D", kind: "k", state: {status: "running"},
                       tuning: {center_hz: 148637500, bandwidth_hz: 12500}};
          const look = () => {
            pane.render();
            const sec = el.querySelector('section.subject-job[data-job="W0123456"]');
            return sec && {
              h3: sec.querySelector("h3").textContent,
              channel: sec.querySelector('tr.subject[data-key="Z"] td[data-col="channel"]')
                ?.textContent ?? null,
              decoderSection: !!el.querySelector('section.subject-job[data-job="D"]'),
            };
          };
          jobsNow = [watch(["D"]), dec];
          store.sync(jobsNow);
          store.event(dec, {icao: "Z", callsign: "Q"});
          out.watchLive = look();
          jobsNow = [watch([]), {...dec, state: {status: "stopped"}}];
          store.sync(jobsNow);
          out.decoderGone = look();
          out.decoderGoneEligible = pane.eligible();
          jobsNow = [watch([])];
          store.sync(jobsNow);
          out.decoderAged = look();
          jobsNow = [watch([], "stopped")];
          store.sync(jobsNow);
          out.watchStopped = look();
          out.watchStoppedSize = store.size("W0123456");
          pane.destroy();
          el.remove();
          store.destroy();
          out.windowStore = window.zetaSubjects;
          return out;
        }""")
    f = r["fill"]
    assert f["aprs"] == "VK3ABC > APRS: 7 true", f
    assert f["nulls"] == "null null {\"a\":1}", f
    assert f["rds1"] == "ZETA FM", f
    assert f["rds2"] == "2AB1 · hello", f
    assert f["adsb"] == "7C6B2E -37.8", f
    assert f["keep"] == "x:", f
    assert f["lat"] == "S1 -27.4123", f
    assert f["noLat"] == "S1", f
    assert f["plus"] == "+3.00", f
    assert f["text"] == "S1", f
    assert f["notFormat"] == "null", f
    assert r["metric"] == ["6401 m", "780 km/h", "245°", "+5.0 m/s", "0 m", "1200 m", "90 km/h",
                           "x", "x", "", "", "-0.4 m/s", "+0.0 m/s", "0°", "0°"], r["metric"]
    assert r["learned"] is True and r["again"] is False, r
    assert r["before"] is True, r  # undefined: not yet known
    assert r["noRow"] is None, r
    assert r["callsign"] == "QFA1", r  # a null never erases a value
    assert r["altitude"] == 0, r  # and 0 is a value
    assert r["nullProto"] is True, r
    assert r["count"] == 5, r
    assert r["pos"] == {"lat": 3, "lon": 4, "alt_m": 100}, r
    assert r["summary"] == "A QFA1 0", r
    assert r["label"] == "QFA1" and r["labelOfKey"] == "B", r
    assert r["values"][0]["label"] == "Callsign" and r["values"][0]["text"] == "QFA1", r
    assert r["values"][1]["text"] == "0 m", r
    assert r["polluted"] is False and r["protoKey"] == "__proto__", r
    assert r["listed"] == 3 and r["lastHeard"] == "B", r
    for name in ("blank", "blanks", "absent", "nullKey", "owned", "unrowed", "lookedBlank"):
        assert r[name] is None, f"{name}: {r[name]}"
    assert r["looked"] == 5, r  # subjectOf neither merges nor counts
    assert r["held"] is True and r["heldAny"] is True and r["heldNone"] is False, r
    assert r["selectedFirst"] is None, r
    # A job no watch keeps is its own group (plan 31 spec 4.7).
    assert r["selected"] == {"job": "J", "group": "J", "key": "A"}, r
    assert r["afterSync"] == 0 and r["lastAfterSync"] is None and r["dropped"] == 3, r
    assert r["selectedAfter"] is None, r
    assert r["selectEvents"][-1] is None, r
    assert r["windowStore"] is None, r
    live = {"h3": "watch 123456 · aircraft", "channel": "148.6375", "decoderSection": False}
    assert r["watchLive"] == live, r["watchLive"]
    # The decoder lost (stopped, then gone from the list) while the watch runs: the section
    # stays, its Channel the decoder's last centre, and the tab stays eligible.
    assert r["decoderGone"] == live, r["decoderGone"]
    assert r["decoderGoneEligible"] is True, r
    assert r["decoderAged"] == live, r["decoderAged"]
    # The watch stopped: its subjects and section go.
    assert r["watchStopped"] is None and r["watchStoppedSize"] == 0, r


def scenario_subject_store_keeps_each_sources_fields(page, url, secret):
    # Plan 43 calls 13-16, 29: a sibling group (the records' `group`) shares its subjects;
    # each subject keeps what each source (`<mode>@<handler>`) said, and `marksOf` turns that
    # into per-field marks.
    login(page, url, secret)
    r = page.evaluate(
        """async () => {
          const { mountSubjects, mountSubjectsPane, sourceKey, marksOf } =
            await import('./subjects.js');
          const handlers = [{id: "builtin", name: "built-in"}, {id: "alt", name: "Alt"}];
          const row = {
            protocol: "m",
            event: {summary: "{id} {name?}"},
            subject: {key: "id", name: "pairs", waterfall: "summary", heading: null,
                      label: null, merge: ["id"],
                      columns: [{field: "name", label: "Name", unit: null},
                                {field: "own_only", label: "Own", unit: null},
                                {field: "alt_only", label: "Alt", unit: null},
                                {field: "level", label: "Level", unit: null}]},
          };
          const other = {...row, protocol: "n"};
          const out = {
            keyNamed: sourceKey({kind: "m"}, {handler: "alt"}, {handlers}),
            keyOwn: sourceKey({kind: "m"}, {id: "K"}, {handlers}),
          };
          const api = {op: async (o) => o.op === "modes_list"
            ? {value: {modes: [{id: "m"}, {id: "n"}]}}
            : {value: {mode: {row: o.id === "m" ? row : other,
                              handlers: o.id === "m" ? handlers : [handlers[0]]}}}};
          const view = {get: (k) => (k === "subject_dim_s" ? 60 : 300), onChange() {}};
          const store = mountSubjects(api, view);
          await store.lookup(["m", "n"]);
          const run = {status: "running"};
          const stopped = {status: "stopped"};
          const j1 = {id: "J1", kind: "m", source: "tone", group: "G", handler: "builtin",
                      state: run};
          const j2 = {id: "J2", kind: "m", source: "tone", group: "G", handler: "alt",
                      state: run};
          store.sync([j1, j2]);
          const slotsOf = (g) => new Map(store.sources(g).map((x) => [x.key, x.slot]));
          const plain = (m) => [...m.values()].every((x) => x.mark === null && x.title === null);
          const first = store.event(j1, {id: "K", name: "Alpha", own_only: "x", level: 1,
                                         protocol: "m", handler: "builtin", summary: "K Alpha"});
          out.loneMarksPlain = plain(marksOf(first, slotsOf("G")));
          out.loneMarkCount = marksOf(first, slotsOf("G")).size;
          const s = store.event(j2, {id: "K", name: "Alfa", alt_only: "y", level: 2,
                                     protocol: "m", handler: "alt", summary: "K Alfa"});
          out.listed = store.list("G").length;
          out.listedViaJob = store.list("J2").length;
          out.level = s.state.level;
          out.bySize = s.by.size;
          out.byKeys = [...s.by.keys()];
          out.byAlt = s.by.get("m@alt") && {mode: s.by.get("m@alt").mode,
                                           handler: s.by.get("m@alt").handler,
                                           alt_only: s.by.get("m@alt").fields.alt_only.v,
                                           t: typeof s.by.get("m@alt").fields.alt_only.t};
          const marks = marksOf(s, slotsOf("G"));
          out.marks = Object.fromEntries(
            ["name", "own_only", "alt_only", "level", "id", "protocol", "summary"]
              .map((f) => [f, marks.get(f) ?? null]));
          out.sources = store.sources("G");
          let changes = 0;
          store.onChange(() => { changes += 1; });
          store.setHandlerSlots({alt: 4});
          out.changesOnPin = changes;
          out.pinnedSlots = store.sources("G").map((x) => [x.handler, x.slot]);
          out.pinnedMark = marksOf(s, slotsOf("G")).get("alt_only");
          // Two handlers a theme pins to one slot: the first in order keeps it, the other
          // takes the next free slot, so their marks still differ.
          store.setHandlerSlots({builtin: 2, alt: 2});
          out.samePinSlots = store.sources("G").map((x) => [x.handler, x.slot]);
          store.setHandlerSlots({builtin: 1, alt: 1});
          out.samePinOneSlots = store.sources("G").map((x) => [x.handler, x.slot]);
          store.setHandlerSlots({});
          out.heardBy1 = store.heardBy("J1");
          out.heardBy2 = store.heardBy("J2");
          out.groupIds = [store.groupId("J1"), store.groupId("J2"), store.groupId("X")];
          // The pane draws the group once: one section, one row (never a section per member,
          // nor a merge across rows of one row's siblings).
          const el = document.createElement("div");
          document.body.append(el);
          let jobsNow = [j1, j2];
          const pane = mountSubjectsPane(el, store, view, {jobs: () => jobsNow});
          pane.render();
          out.paneSections = [...el.querySelectorAll("section")].map(
            (x) => `${x.className}:${x.dataset.job ?? x.dataset.name}`);
          out.paneRows = el.querySelectorAll("tr.subject").length;
          out.paneGroupIds = pane.groupIds();
          // Another row's job on the same subject: the merged view's group carries every
          // member's `by` (call 29).
          const j5 = {id: "J5", kind: "n", source: "tone", handler: "builtin", state: run};
          jobsNow = [j1, j2, j5];
          store.sync(jobsNow);
          store.event(j5, {id: "K", name: "Alpha", protocol: "n", handler: "builtin"});
          const merged = pane.mergeGroups([j1, j5], {subject: {merge: ["id"]}});
          out.mergedGroups = merged.length;
          out.mergedBy = merged[0] && [...merged[0].by.keys()].sort();
          pane.render();
          out.mergedRows = el.querySelectorAll("tr.subject").length;
          out.mergedSections = el.querySelectorAll("section").length;
          pane.destroy();
          el.remove();
          // The first member stops: the sibling keeps the group and all it heard.
          store.sync([{...j1, state: stopped}, j2]);
          out.afterFirstStops = store.list("G").length;
          out.afterFirstStopsBy = store.list("G")[0]?.by.size ?? null;
          store.sync([{...j1, state: stopped}, {...j2, state: stopped}]);
          out.afterBothStop = store.list("G").length;
          // A sibling heard before a poll showed its `group`: its subject moves into the group
          // and joins the one already there, listed once with both sources.
          const j3 = {id: "J3", kind: "m", source: "tone", handler: "builtin", state: run};
          const j4 = {id: "J4", kind: "m", source: "tone", handler: "alt", state: run};
          store.sync([j3, j4]);
          store.event(j3, {id: "L", name: "Lima", handler: "builtin"});
          store.event(j4, {id: "L", name: "Lima", alt_only: "z", handler: "alt"});
          out.beforeGroup = [store.list("J3").length, store.list("J4").length];
          const drops = [];
          store.onDrop((j, k) => drops.push([j, k]));
          store.sync([{...j3, group: "J3"}, {...j4, group: "J3"}]);
          out.afterGroup = store.list("J3").map((x) => [x.key, x.job, x.by.size, x.count]);
          out.afterGroupViaSibling = store.list("J4").length;
          out.subjectsInStore = [...store.jobs.values()].reduce((n, m) => n + m.size, 0);
          out.lateDrops = [...drops];
          out.lateMarks = Object.fromEntries(marksOf(store.list("J3")[0], slotsOf("J3")));
          // A sibling sent from a watch's kept decoder (ruling R5): the group stays the
          // watch's while the watch runs, the decoder dropped or not.
          const watchOn = (decoding, status = "running") => ({
            id: "W", kind: "watch", state: {status},
            context: {watch: {decoding: decoding.map((j) => ({job: j, mode: "m"}))}}});
          const d = {id: "D", kind: "m", source: "tone", group: "D", handler: "builtin",
                     state: run};
          const js = {id: "JS", kind: "m", source: "tone", group: "D", handler: "alt",
                      state: run};
          const all = () => [...store.jobs.values()].flatMap((m) => [...m.keys()]);
          store.sync([watchOn(["D"]), d, js]);
          store.event(d, {id: "P", name: "Papa", own_only: "x", handler: "builtin"});
          store.event(js, {id: "P", name: "Papa", alt_only: "y", handler: "alt"});
          out.keptBoth = [store.groupId("D"), store.groupId("JS"), all()];
          store.sync([watchOn([]), {...d, state: stopped}, js]);
          out.keptDropped = [store.groupId("JS"), all(),
                             store.list("W").map((x) => [x.key, x.by.size])];
          const again = store.event(js, {id: "P", level: 3, handler: "alt"});
          out.keptAgain = [again === store.list("W")[0], all(), again.count];
          store.sync([watchOn([], "stopped"), {...d, state: stopped}, js]);
          out.watchGone = [store.groupId("JS"), all()];
          store.event(js, {id: "P", level: 4, handler: "alt"});
          out.watchGoneHeard = [store.list("D").length, all()];
          store.destroy();
          return out;
        }""")
    assert r["keyNamed"] == "m@alt" and r["keyOwn"] == "m@builtin", r
    assert r["loneMarksPlain"] is True and r["loneMarkCount"] > 0, r
    assert r["listed"] == 1 and r["listedViaJob"] == 1, r
    assert r["level"] == 2 and r["bySize"] == 2, r
    assert r["byKeys"] == ["m@builtin", "m@alt"], r
    assert r["byAlt"] == {"mode": "m", "handler": "alt", "alt_only": "y", "t": "number"}, r
    m = r["marks"]
    assert m["name"] == {"mark": "differs", "title": "built-in: Alpha · Alt: Alfa"}, m
    assert m["own_only"] == {"mark": 1, "title": "only built-in"}, m
    assert m["alt_only"] == {"mark": 2, "title": "only Alt"}, m
    for f in ("level", "id", "protocol", "summary"):
        assert m[f] == {"mark": None, "title": None}, (f, m)
    assert r["sources"] == [
        {"key": "m@builtin", "mode": "m", "handler": "builtin", "name": "built-in", "slot": 1},
        {"key": "m@alt", "mode": "m", "handler": "alt", "name": "Alt", "slot": 2},
    ], r["sources"]
    assert r["changesOnPin"] >= 1, r
    assert r["pinnedSlots"] == [["builtin", 1], ["alt", 4]], r
    assert r["pinnedMark"] == {"mark": 4, "title": "only Alt"}, r
    assert r["samePinSlots"] == [["builtin", 2], ["alt", 1]], r
    assert r["samePinOneSlots"] == [["builtin", 1], ["alt", 2]], r
    assert r["heardBy1"] == 1 and r["heardBy2"] == 1, r
    assert r["groupIds"] == ["G", "G", "X"], r
    assert r["paneSections"] == ["subject-job:G"], r["paneSections"]
    assert r["paneRows"] == 1 and r["paneGroupIds"] == ["G"], r
    assert r["mergedGroups"] == 1, r
    assert r["mergedBy"] == ["m@alt", "m@builtin", "n@builtin"], r
    assert r["mergedRows"] == 1 and r["mergedSections"] == 1, r
    assert r["afterFirstStops"] == 1 and r["afterFirstStopsBy"] == 2, r
    assert r["afterBothStop"] == 0, r
    assert r["beforeGroup"] == [1, 1], r
    assert r["afterGroup"] == [["L", "J3", 2, 2]], r
    assert r["afterGroupViaSibling"] == 1 and r["subjectsInStore"] == 1, r
    # The sibling's own copy is folded in: announced gone, so a map marker of it goes.
    assert r["lateDrops"] == [["J4", "L"]], r
    assert r["lateMarks"]["alt_only"] == {"mark": 2, "title": "only Alt"}, r["lateMarks"]
    assert r["lateMarks"]["name"] == {"mark": None, "title": None}, r["lateMarks"]
    # A kept decoder's sibling: under the watch while it runs, the decoder dropped or not,
    # one subject throughout; after the watch, the bare key D, once.
    assert r["keptBoth"] == ["W", "W", ["P"]], r["keptBoth"]
    assert r["keptDropped"] == ["W", ["P"], [["P", 2]]], r["keptDropped"]
    assert r["keptAgain"] == [True, ["P"], 3], r["keptAgain"]
    assert r["watchGone"] == ["D", []], r["watchGone"]
    assert r["watchGoneHeard"] == [1, ["P"]], r["watchGoneHeard"]


def scenario_subjects_table_merges_three_aircraft(page, url, secret):
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        open_subjects(page)
        rows = page.locator("#subjects tr.subject")
        expect(rows).to_have_count(3, timeout=10_000)
        section = page.locator("#subjects section.subject-job")
        expect(section).to_have_count(1)
        expect(section.locator("h3")).to_have_text("fake_subjects tone, 3 aircraft")
        # Every line in, never more than three rows.
        page.wait_for_function(
            "(job) => window.zetaSubjects.list(job).reduce((n, s) => n + s.count, 0) === 8",
            arg=job, timeout=5_000)
        expect(rows).to_have_count(3)
        a = subject_row(page, "7C0001")
        for text in ("QFA1", "6401 m", "780 km/h", "245°", "-27.41, 153.11"):
            expect(a).to_contain_text(text)
        expect(a.locator('td[data-col="count"]')).to_have_text("5")
        expect(a.locator('td[data-col="last_seen"]')).to_have_text(re.compile(r"^\d+ s$"))
        expect(subject_row(page, "7C0002")).to_contain_text("0 m")
        # Decoder text is shown as text.
        c = subject_row(page, "7C0003").locator('td[data-col="callsign"]')
        expect(c).to_have_text("<b>JST3</b>")
        expect(c).to_have_attribute("title", "<b>JST3</b>")
        expect(page.locator("#subjects b")).to_have_count(0)
        assert subject_keys(page)[0] == "7C0001", subject_keys(page)
        assert page.evaluate("(job) => window.zetaSubjects.list(job).length", job) == 3
        assert not errors, f"console errors: {errors}"
    finally:
        stop_job(url, secret, job)


def scenario_subjects_tab_appears_only_with_a_subject_job(page, url, secret):
    select_source(page, url, secret, "tone")
    toggle = pane_tab(page)
    pane = page.locator("#subjects")
    expect(toggle).to_be_hidden()
    expect(pane).to_be_hidden()
    pos = start_fake_pos(page, url, secret)
    try:
        page.evaluate("window.zetaTest.poll()")
        page.wait_for_function("() => window.zetaSubjects.rowOf('fake_pos') !== undefined")
        expect(toggle).to_be_hidden()
        expect(pane).to_be_hidden()
    finally:
        stop_job(url, secret, pos)
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        # Eligible: the tab shows; the pane waits for it to be chosen.
        expect(toggle).to_be_visible(timeout=10_000)
        expect(pane).to_be_hidden()
        toggle.click()
        expect(pane).to_be_visible()
        assert page.evaluate("document.documentElement.dataset.strip") == "subjects"
        wf = page.locator("#waterfall").bounding_box()
        box = page.locator("#pane").bounding_box()
        assert abs(box["y"] - (wf["y"] + wf["height"])) <= 2, f"{wf} {box}"
        run_cmd(page, "view set subjects off")
        expect(pane).to_be_hidden()
        expect(toggle).to_be_visible()
        assert page.evaluate("document.documentElement.dataset.strip") is None
        toggle.click()
        expect(pane).to_be_visible()
        assert "pane subjects" in view_show(page)
        # With the map shown too, the map takes the top and the table the bottom.
        page.route(TILE_HOSTS, lambda r: r.abort())
        run_cmd(page, "view set main map")
        expect(page.locator("#map")).to_be_visible()
        mp = page.locator("#map").bounding_box()
        box = pane.bounding_box()
        assert mp["y"] + mp["height"] <= box["y"] + 2, f"{mp} {box}"
        run_cmd(page, "view set main rf")
    finally:
        stop_job(url, secret, job)
    page.evaluate("window.zetaTest.poll()")
    run_cmd(page, "view set subjects auto")
    run_cmd(page, "view set pane none")
    expect(pane).to_be_hidden()
    expect(toggle).to_be_hidden()
    run_cmd(page, "view set subjects on")
    expect(pane).to_be_visible()
    expect(toggle).to_be_visible()
    expect(page.locator("#subjects section.subject-job")).to_have_count(0)


def scenario_subjects_table_has_padding_and_scrolls_sideways(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    select_source(page, url, secret, "tone")
    page.set_viewport_size(WIDE)
    run_cmd(page, "view set main map")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        open_subjects(page)
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
        pane = page.locator("#subjects").bounding_box()
        first = page.locator("#subjects tbody tr.subject td").first.bounding_box()
        assert first["x"] - pane["x"] >= 4, f"{first} {pane}"
        last = page.locator("#subjects thead th").last
        sec = page.locator("#subjects section.subject-job")
        assert sec.evaluate("(e) => e.scrollWidth >= e.clientWidth") is True
        last.scroll_into_view_if_needed()
        lb, pb = last.bounding_box(), page.locator("#subjects").bounding_box()
        assert lb["x"] >= pb["x"] and lb["x"] + lb["width"] <= pb["x"] + pb["width"] + 1, f"{lb} {pb}"
        # The key stays in view while the rest is scrolled in.
        fb = page.locator("#subjects thead th").first.bounding_box()
        assert fb["x"] - pb["x"] >= 4, f"{fb} {pb}"
        run_cmd(page, "view set main rf")
    finally:
        stop_job(url, secret, job)


def scenario_subjects_dim_and_drop(page, url, secret):
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set subject_dim_s 0")
    expect(view_line(page, "subject_dim_s", error=True)).to_contain_text(
        "a positive integer of seconds")
    run_cmd(page, "view set subject_dim_s 1")
    expect(view_line(page, "subject_dim_s = 1")).to_be_visible()
    run_cmd(page, "view set subject_drop_s 4")
    expect(view_line(page, "subject_drop_s = 4")).to_be_visible()
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        open_subjects(page)
        rows = page.locator("#subjects tr.subject")
        expect(rows).to_have_count(3, timeout=10_000)
        expect(page.locator("#subjects tr.subject.dim")).to_have_count(3, timeout=3_000)
        expect(rows).to_have_count(0, timeout=8_000)
    finally:
        stop_job(url, secret, job)


def scenario_subjects_distance_and_sort(page, url, secret):
    # No station, so the table has no distance column until `view set home` (the page reads
    # the station at load).
    http_json(url, secret, "/op", {"op": "station_clear"})
    try:
        subjects_distance_and_sort(page, url, secret)
    finally:
        set_demo_station(url, secret)


def subjects_distance_and_sort(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        open_subjects(page)
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
        expect(page.locator('#subjects th[data-col="distance"]')).to_have_count(0)
        run_cmd(page, "view set home -27.50,153.00")
        expect(page.locator('#subjects th[data-col="distance"]')).to_have_count(1)
        dist = lambda key: subject_row(page, key).locator('td[data-col="distance"]')
        expect(dist("7C0001")).to_have_text("14.8 km, 47°")
        expect(dist("7C0003")).to_have_text("")
        icao = page.locator('#subjects th[data-col="icao"]')
        icao.click()
        assert subject_keys(page) == ["7C0001", "7C0002", "7C0003"], subject_keys(page)
        icao.click()
        assert subject_keys(page) == ["7C0003", "7C0002", "7C0001"], subject_keys(page)
        # Only 7C0001 has a track: nulls last, whichever way it is sorted.
        track = page.locator('#subjects th[data-col="track_deg"]')
        track.click()
        assert subject_keys(page)[0] == "7C0001", subject_keys(page)
        track.click()
        assert subject_keys(page)[0] == "7C0001", subject_keys(page)
    finally:
        stop_job(url, secret, job)


def scenario_subjects_narrow_shows_three_columns(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    page.set_viewport_size(NARROW)  # its row is in the drawer from here
    try:
        toggle = pane_tab(page)
        expect(toggle).to_be_visible(timeout=10_000)
        pane = page.locator("#subjects")
        expect(pane).to_be_hidden()
        toggle.click()
        expect(pane).to_be_visible()
        assert page.evaluate("document.documentElement.dataset.pane") == "subjects"
        box = pane.bounding_box()
        assert box["x"] == 0 and box["width"] >= NARROW["width"] - 2, box
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
        ths = page.locator("#subjects th")
        expect(ths).to_have_count(3)
        assert ths.all_text_contents() == ["icao", "Altitude", "Last seen"], ths.all_text_contents()
        toggle.click()
        expect(pane).to_be_hidden()
        assert page.evaluate("document.documentElement.dataset.pane") is None
    finally:
        stop_job(url, secret, job)


def scenario_subjects_survive_a_source_switch(page, url, secret):
    select_source(page, url, secret, "tone")
    a = start_subject_job(page, url, secret, "fake_subjects", bandwidth_hz=40_000)
    b = start_subject_job(page, url, secret, "fake_fold", bandwidth_hz=41_000)
    c = None
    try:
        open_subjects(page)
        expect(page.locator("#subjects tr.subject")).to_have_count(5, timeout=10_000)
        page.wait_for_function(
            """([a, b]) => [a, b].every((j) => window.zetaSubjects.list(j)
                 .reduce((n, s) => n + s.count, 0) === (j === a ? 8 : 5))""",
            arg=[a, b], timeout=5_000)
        before = [subject_counts(page, a), subject_counts(page, b)]
        assert before[1] == {"S1": 2, "S2": 3}, before
        for source in ("aprs", "tone"):
            page.click(f'.src-tab[data-id="{source}"]')
            page.evaluate("window.zetaTest.poll()")
            page.wait_for_timeout(1500)
            expect(page.locator("#subjects tr.subject")).to_have_count(5)
            after = [subject_counts(page, a), subject_counts(page, b)]
            assert after == before, f"on {source}: {before} -> {after}"
        # A stopped job's section goes at the next poll; the other's stays.
        stop_job(url, secret, a)
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator("#subjects section.subject-job")).to_have_count(1)
        expect(page.locator("#subjects tr.subject")).to_have_count(2)
        stop_job(url, secret, b)
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator("#subjects section.subject-job")).to_have_count(0)
        # A keyed row with no `position` on a source the page does not show is followed too.
        page.click('.src-tab[data-id="aprs"]')
        expect(page.locator('.src-tab[data-id="aprs"]')).to_have_attribute(
            "aria-selected", "true")
        c = start_subject_job(page, url, secret, "fake_fold", bandwidth_hz=42_000)
        run_cmd(page, "view set subjects on")
        expect(subject_row(page, "S1")).to_have_count(1, timeout=10_000)
        expect(subject_row(page, "S2")).to_have_count(1)
    finally:
        for job in (a, b, c):
            if job:
                stop_job(url, secret, job)


def scenario_subjects_follow_every_job_on_another_source(page, url, secret):
    # Every job on the shown source is watched (its feed), and so is every subject job on
    # another source, on that source's feed: five decoders on `retune` cost one socket more
    # (ops + waterfall + feed + the replay feed + retune's feed), none is "not watched", all
    # fill their tables.
    select_source(page, url, secret, "tone")
    jobs = []
    try:
        for bw in (40_000, 41_000, 42_000, 43_000, 44_000):
            jobs.append(start_job(url, secret, "fake_subjects", "retune", 250_000_000, bw))
        job_row(page, jobs[-1])
        open_subjects(page)
        sections = page.locator("#subjects section.subject-job")
        expect(sections).to_have_count(5, timeout=10_000)
        for job in jobs:
            rows = page.locator(f'#subjects section.subject-job[data-job="{job}"] tr.subject')
            expect(rows).to_have_count(3, timeout=10_000)
        expect(page.locator("#subjects section.subject-job .not-watched")).to_have_count(0)
        counts = stable_ws_connections(url, secret)
        assert max(counts) <= 5, f"ws_connections {counts}"
        # A node that lists no feed for the other source: its jobs say so.
        page.evaluate("window.zetaTest.hideFeeds(true)")
        page.evaluate("window.zetaTest.dropOtherFeeds()")
        page.evaluate("window.zetaTest.poll()")
        marked = page.locator("#subjects section.subject-job .not-watched")
        expect(marked).to_have_count(5, timeout=10_000)
        expect(marked.first).to_have_text("not watched (its source has no event feed)")
    finally:
        page.evaluate("window.zetaTest.hideFeeds(false)")
        for job in jobs:
            stop_job(url, secret, job)


def scenario_subjects_merge_across_rows(page, url, secret):
    # Two links to the same aircraft (plan 30 spec 4.8): fake_acars keyed by `reg`, fake_vdl2
    # by `icao` with a `reg`, both `merge` and both `aircraft`, so one table. fake_vdl2's ground
    # station 1A2B3C carries VH-ZET's `reg` from its uplink but matches `merge_skip`: a row of
    # its own.
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    a = start_subject_job(page, url, secret, "fake_acars", bandwidth_hz=41_000)
    v = start_subject_job(page, url, secret, "fake_vdl2", bandwidth_hz=42_000)
    try:
        open_subjects(page)
        merged = page.locator("#subjects section.subject-merged")
        expect(merged).to_have_count(1, timeout=10_000)
        expect(page.locator("#subjects section.subject-job")).to_have_count(0)
        expect(merged.locator("h3")).to_contain_text("aircraft, 4", timeout=10_000)
        zet = merged.locator('tr.subject:has(td[data-col="reg"]:text-is("VH-ZET"))')
        expect(zet).to_have_count(1)
        expect(zet.locator('td[data-col="via"]')).to_have_text("fake_acars, fake_vdl2")
        expect(zet.locator('td[data-col="count"]')).to_have_text("4")
        # VH-ZET, VH-ABC, 7C0001 and the station 1A2B3C
        expect(merged.locator("tr.subject")).to_have_count(4)
        station = merged.locator('tr.subject[data-key="1A2B3C"]')
        expect(station).to_have_count(1)
        expect(station.locator('td[data-col="via"]')).to_have_text("fake_vdl2")
        expect(station.locator('td[data-col="reg"]')).to_have_text("1A2B3C")
        # A header sorts the merged table as any other: by count ascending, VH-ZET last.
        merged.locator('th[data-col="count"]').click()
        last = merged.locator("tr.subject").last.locator('td[data-col="reg"]')
        expect(last).to_have_text("VH-ZET")
        zet.dispatch_event("pointerdown", {"button": 0})
        expect(zet).to_have_class(re.compile(r"\bselected\b"))
        assert not errors, f"console errors: {errors}"
    finally:
        http_json(url, secret, "/op", {"op": "job_stop", "job": v})
    expect(page.locator("#subjects section.subject-merged")).to_have_count(0)
    expect(page.locator('#subjects section.subject-job[data-job="%s"]' % a)).to_have_count(1)
    http_json(url, secret, "/op", {"op": "job_stop", "job": a})


# ---- the waterfall's one line (plan 23 Task 3) -----------------------------------------

def scenario_summary_line_replaces_ribbons_per_aircraft(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        ribbons = page.locator("#waterfall .ov-ribbon.fake_subjects")
        expect(ribbons).to_have_text("fake_subjects 3 aircraft, last QFA1", timeout=15_000)
        page.wait_for_timeout(3_000)
        expect(ribbons).to_have_count(1)
        expect(ribbons).to_have_text("fake_subjects 3 aircraft, last QFA1")
        for icao in ("7C0001", "7C0003"):
            expect(page.locator("#waterfall .ov-ribbon", has_text=icao)).to_have_count(0)
        expect(page.locator("#waterfall b")).to_have_count(0)
        # Newest-edge ribbons sit in from the newest edge by the clear strip (at least 120 px).
        assert ribbons.evaluate("e => parseFloat(e.style.right)") >= 120
    finally:
        stop_job(url, secret, job)


def scenario_fold_gives_one_ribbon_per_subject(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_fold")
    try:
        ribbons = page.locator("#waterfall .ov-ribbon.fake_fold")
        expect(ribbons).to_have_count(2, timeout=15_000)
        s1 = ribbons.filter(has_text="S1")
        s2 = ribbons.filter(has_text="S2")
        expect(s1).to_contain_text("×2", timeout=5_000)
        expect(s2).to_contain_text("×3", timeout=5_000)
        expect(ribbons).to_have_count(2)
    finally:
        stop_job(url, secret, job)


def scenario_unkeyed_row_keeps_separate_ribbons(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_fake_pos(page, url, secret)
    try:
        ribbons = page.locator("#waterfall .ov-ribbon.fake_pos")
        expect(ribbons).to_have_count(2, timeout=15_000)
        expect(ribbons.filter(has_text="S1 -27.40,153.10")).to_have_count(1)
        expect(ribbons.filter(has_text="S1 -27.41,153.11")).to_have_count(1)
    finally:
        stop_job(url, secret, job)


def scenario_silent_ribbon_moves_off_the_edge(page, url, secret):
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set subject_dim_s 1")
    expect(view_line(page, "subject_dim_s = 1")).to_be_visible()
    job = start_subject_job(page, url, secret, "fake_fold")
    try:
        ribbons = page.locator("#waterfall .ov-ribbon.fake_fold")
        expect(ribbons).to_have_count(2, timeout=15_000)
        page.wait_for_function(
            """() => {
              const els = [...document.querySelectorAll('#waterfall .ov-ribbon.fake_fold')];
              return els.length > 0 && els.every((e) => parseFloat(e.style.right) > 0);
            }""", timeout=10_000)
    finally:
        stop_job(url, secret, job)


def scenario_slow_row_lookup_draws_no_ribbon_per_message(page, url, secret):
    def route(r):
        if "modes_show" in (r.request.post_data or ""):
            page.wait_for_timeout(500)
        r.continue_()
    page.route("**/op", route)
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        most = 0
        for _ in range(40):
            most = max(most, page.locator("#waterfall .ov-ribbon.fake_subjects").count())
            page.wait_for_timeout(100)
        assert most <= 1, f"{most} ribbons at once while the row was looked up"
        open_subjects(page)
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
    finally:
        stop_job(url, secret, job)


def scenario_keyed_ribbons_with_equal_text_stay_two(page, url, secret):
    select_source(page, url, secret, "tone")
    r = page.evaluate(
        """async () => {
          const t = window.zetaTest;
          t.keyedRibbon("a", 100e6, "same", "kr", 1);
          t.keyedRibbon("b", 100e6, "same", "kr", 1);
          t.keyedRibbon("b", 100e6, "same", "kr", 2);
          t.keyedRibbon("a", 100e6, "same", "kr", 3);
          await new Promise((done) => setTimeout(done, 700));
          return [...document.querySelectorAll('#waterfall .ov-ribbon.kr .count')]
            .map((e) => e.textContent.trim());
        }""")
    assert r == ["×3", "×2"], r


# ---- riding ribbons (plan 24 Task 4) -----------------------------------------------------

def scenario_ribbon_rides_band(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    cur = current_capture(url, secret, "retune")["center_hz"]
    job = start_job(url, secret, "passthrough", "retune", cur, 10_000)
    try:
        page.evaluate("window.zetaTest.poll()")
        ol = page.locator(f'#waterfall .outline[data-key="{job}"]').bounding_box()
        page.evaluate(f"window.zetaTest.ribbon({cur}, 'first chunk', 'transcript')")
        first = page.locator("#waterfall .ov-ribbon.transcript", has_text="first chunk")
        fb = first.bounding_box()
        assert abs((fb["y"] + fb["height"] / 2) - (ol["y"] + ol["height"] / 2)) <= 2, (fb, ol)
        tilt = page.evaluate("getComputedStyle(document.documentElement).getPropertyValue('--ribbon-tilt').trim()")
        assert tilt == "-15deg", tilt
        page.evaluate(f"window.zetaTest.ribbon({cur}, 'second chunk', 'transcript')")
        second = page.locator("#waterfall .ov-ribbon.transcript", has_text="second chunk")
        page.wait_for_timeout(300)
        top1 = page.evaluate("el => parseFloat(el.style.top)", first.element_handle())
        top2 = page.evaluate("el => parseFloat(el.style.top)", second.element_handle())
        h = page.evaluate("el => el.offsetHeight", second.element_handle())
        assert abs((top2 - top1) - (h + 2)) <= 1, (top1, top2, h)
        # The ribbons' z-index stays inside the overlay layer (menus, badge and drawer above).
        iso = page.evaluate("getComputedStyle(document.querySelector('#waterfall .ov-layer')).isolation")
        assert iso == "isolate", iso
        # A job's ribbon takes the job's colour wherever it sits: here outside the job's band.
        colour = page.locator(f'#waterfall .outline[data-key="{job}"]').get_attribute("data-colour")
        assert colour, "outline without a colour"
        page.evaluate(
            f"window.zetaTest.ribbon({cur + 20_000}, 'job chunk', 'transcript', null, {json.dumps(job)})")
        expect(page.locator("#waterfall .ov-ribbon.transcript", has_text="job chunk")
               ).to_have_attribute("data-colour", colour)
        # A keyed ribbon (a subject) never steps: a second one with the same key replaces in place.
        page.evaluate(f"window.zetaTest.ribbon({cur + 3_000}, 'VH-A 1', 'kr', 'VH-A')")
        page.evaluate(f"window.zetaTest.ribbon({cur + 3_000}, 'VH-A 2', 'kr', 'VH-A')")
        expect(page.locator("#waterfall .ov-ribbon.kr")).to_have_count(1)
    finally:
        stop_job(url, secret, job)


def scenario_ribbon_clips_at_other_band(page, url, secret):
    select_source(page, url, secret, "retune")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=10_000)
    cur = current_capture(url, secret, "retune")["center_hz"]
    set_band(page, cur, 40_000)
    lo = start_job(url, secret, "passthrough", "retune", cur - 2_000, 1_000)
    hi = start_job(url, secret, "passthrough", "retune", cur + 2_000, 1_000)
    try:
        page.evaluate("window.zetaTest.poll()")
        for i in range(4):
            page.evaluate(f"window.zetaTest.ribbon({cur - 2_000}, 'lo {i}', 'transcript')")
        page.wait_for_timeout(300)
        hi_y = page.locator(f'#waterfall .outline[data-key="{hi}"]').bounding_box()
        hi_c = hi_y["y"] + hi_y["height"] / 2
        for el in page.locator("#waterfall .ov-ribbon.transcript").element_handles():
            b = el.bounding_box()
            assert not (b["y"] <= hi_c <= b["y"] + b["height"]), f"ribbon crossed the other band: {b} {hi_c}"
    finally:
        stop_job(url, secret, lo)
        stop_job(url, secret, hi)


def scenario_dir_auto(page, url, secret):
    select_source(page, url, secret, "tone")
    cur = current_capture(url, secret, "tone")["center_hz"]
    page.evaluate(f"window.zetaTest.ribbon({cur}, 'مرحبا بالعالم', 'transcript')")
    rib = page.locator("#waterfall .ov-ribbon.transcript", has_text="مرحبا")
    assert rib.get_attribute("dir") == "auto"
    assert page.evaluate("el => getComputedStyle(el).direction", rib.element_handle()) == "rtl"
    run_cmd(page, "view get theme")
    line = page.locator("#transcript .line").last
    assert line.locator("span").first.get_attribute("dir") == "auto"


def scenario_protocol_text_has_no_adsb_case(page, url, secret):
    login(page, url, secret)
    r = page.evaluate(
        """async () => {
          const { protocolText } = await import('./overlays.js');
          return [protocolText({protocol: "adsb", icao: "X"}),
                  protocolText({protocol: "acars", reg: "R", label: "H1", text: "t"})];
        }""")
    assert r == [None, "R H1: t"], r


# ---- runner ----------------------------------------------------------------------------

# ---- the map, per subject (plan 23 Task 4) ----------------------------------------------

def map_with_subjects(page, url, secret):
    """The map on, its tiles aborted, and `fake_subjects` running on the tone source with both
    of its fixed aircraft drawn; the job id."""
    page.route(TILE_HOSTS, lambda r: r.abort())
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set main map")
    expect(page.locator("#map")).to_be_visible()
    job = start_subject_job(page, url, secret, "fake_subjects")
    expect(page.locator("#map .map-subject")).to_have_count(2, timeout=10_000)
    return job


def map_subject(page, text):
    return page.locator("#map .map-subject").filter(has_text=text)


def scenario_map_draws_one_marker_per_subject(page, url, secret):
    errors = page_errors(page)
    job = map_with_subjects(page, url, secret)
    try:
        expect(page.locator("#map path.map-track")).to_have_count(2)
        expect(page.locator("#map path.map-pos")).to_have_count(0)
        # Every line in: 7C0001's two fixes are a move and one line segment.
        page.wait_for_function(
            "(job) => window.zetaSubjects.list(job).reduce((n, s) => n + s.count, 0) === 8",
            arg=job, timeout=5_000)
        page.wait_for_function(
            """() => [...document.querySelectorAll('#map path.map-track')].some(
                 (e) => (e.getAttribute('d').match(/[ML]/g) || []).length === 2)""",
            timeout=5_000)
        # The heading and speed came in a message with no fix, after the last fix.
        qfa = map_subject(page, "QFA1")
        expect(qfa.locator(".label")).to_have_text("QFA1 6401 m")
        transform = qfa.locator(".arrow").evaluate("(e) => e.style.transform")
        assert "rotate(245deg)" in transform, transform
        voz = map_subject(page, "VOZ2")
        expect(voz.locator(".label")).to_have_text("VOZ2 0 m")
        assert voz.locator(".arrow").evaluate("(e) => e.style.transform") == ""
        expect(voz.locator(".arrow.dot")).to_have_count(1)
        # The popup names the subject and lists its values.
        qfa.click()
        popup = page.locator("#map .leaflet-popup-content")
        expect(popup).to_contain_text("QFA1")
        expect(popup).to_contain_text("780 km/h")
        # Two subjects: the table has them, the job's row has no distance.
        run_cmd(page, "view set home -27.50,153.00")
        expect(page.locator(f'#jobs .job[data-id="{job}"]')).to_be_visible()
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f'#jobs .job[data-id="{job}"] .pos')).to_have_count(0)
        # Decoder text stays text, in the marker and in its popup.
        page.evaluate(
            """async () => {
              const { state } = await import('./app.js');
              state.map.map.closePopup();
            }""")
        page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const job = {id, kind: 'fake_subjects'};
              const p = {icao: '7C0004', callsign: '<b>HOSTILE</b>',
                         position: {lat: -27.35, lon: 153.15, alt_m: null}};
              state.subjects.event(job, p);
              state.map.event(job, p);
            }""", job)
        hostile = map_subject(page, "HOSTILE")
        expect(hostile.locator(".label")).to_have_text("<b>HOSTILE</b>")
        hostile.click()
        # The fading popup of QFA1 may still be there.
        expect(popup.last).to_contain_text("<b>HOSTILE</b>")
        expect(page.locator("#map b")).to_have_count(0)
        # The job's markers and tracks go with it.
        stop_job(url, secret, job)
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator("#map .map-subject")).to_have_count(0)
        expect(page.locator("#map path.map-track")).to_have_count(0)
        assert not errors, f"console errors: {errors}"
    finally:
        stop_job(url, secret, job)


def scenario_map_tracks_an_aprs_station(page, url, secret):
    # Plan 29 Task 6: the APRS row maps a decoded position (the fixture's packet is
    # "!2723.05S/15307.05E>ZetaSDR", Brisbane Airport), so the station lands on the map and in
    # the Subjects table.
    page.route(TILE_HOSTS, lambda r: r.abort())
    errors = page_errors(page)
    select_source(page, url, secret, "aprs")
    run_cmd(page, "view set main map")
    mp = page.locator("#map")
    expect(mp).to_be_visible()
    job = start_job(url, secret, "aprs_decode", "aprs", 144_800_000, 12_500)
    try:
        job_row(page, job)
        station = map_subject(page, "VK3ABC")
        expect(station).to_have_count(1, timeout=15_000)
        station.click()
        expect(mp.locator(".leaflet-popup-content")).to_contain_text("VK3ABC")
        open_subjects(page)
        row = subject_row(page, "VK3ABC")
        expect(row).to_be_visible()
        expect(row.locator('td[data-col="position"]')).to_contain_text("-27.38, 153.12")
        # The audio-row rule (Task 4): a row whose outputs list audio counts as an audio job.
        audio = page.evaluate(
            """() => import('./agent.js').then((m) => [
                 m.isAudioJob({kind: 'm17_decode'}, () => ({outputs: ['event', 'audio']})),
                 m.isAudioJob({kind: 'aprs_decode'}, () => ({outputs: ['event']})),
                 m.isAudioJob({kind: 'fm_demod'}, () => null)])""")
        assert audio == [True, False, True], f"isAudioJob {audio}"
        # The store the jobs list asks (`audioKind`) carries the live row's outputs.
        live = page.evaluate(
            """async () => {
                 const { state } = await import('./app.js');
                 await state.subjects.lookup(['aprs_decode', 'm17_decode']);
                 const m = await import('./agent.js');
                 const rowOf = (k) => state.subjects.rowOf(k);
                 return [rowOf('aprs_decode')?.outputs ?? null,
                         m.isAudioJob({kind: 'aprs_decode'}, rowOf),
                         rowOf('m17_decode')?.outputs ?? null,
                         m.isAudioJob({kind: 'm17_decode'}, rowOf)];
               }""")
        assert live == [["event", "packet"], False, ["event", "audio"], True], f"live row outputs {live}"
        run_cmd(page, "view set main rf")
        assert not errors, f"console errors: {errors}"
    finally:
        stop_job(url, secret, job)
        page.evaluate("window.zetaTest.poll()")
        run_cmd(page, "view set subjects auto")
        run_cmd(page, "view set pane none")


def scenario_a_keyed_job_with_one_subject_keeps_its_row_distance(page, url, secret):
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set home -27.50,153.00")
    expect(view_line(page, "home = -27.5,153")).to_be_visible()
    r = page.evaluate(
        """async () => {
          const { state } = await import('./app.js');
          // lookup() returns at once while the page's own lookup is in flight: poll
          // until the row is known.
          for (let i = 0; !state.subjects.rows.has('fake_subjects'); i += 1) {
            if (i > 200) throw new Error('the fake_subjects row was never looked up');
            await state.subjects.lookup(['fake_subjects']);
            await new Promise((r) => setTimeout(r, 50));
          }
          // In one tick: a jobs poll drops the subjects of a job that is not running.
          const job = {id: 'stub', kind: 'fake_subjects'};
          const fix = (icao, lat, lon) => {
            const p = {icao, position: {lat, lon, alt_m: null}};
            state.subjects.event(job, p);
            state.map.event(job, p);
          };
          fix('AAAAAA', -27.41, 153.11);
          const one = state.map.rowText('stub');
          fix('BBBBBB', -27.30, 153.20);
          const two = state.map.rowText('stub');
          state.subjects.drop('stub', 'AAAAAA');
          const back = state.map.rowText('stub');
          state.subjects.drop('stub', 'BBBBBB');
          return {one, two, back, none: state.map.rowText('stub')};
        }""")
    assert r["one"] == "14.8 km, 47°", r
    assert r["two"] is None, r
    assert r["back"] is not None and r["back"] != r["one"], r
    assert r["none"] is None, r


def scenario_a_subject_track_thins_at_its_cap(page, url, secret):
    select_source(page, url, secret, "tone")
    r = page.evaluate(
        """async () => {
          const { state } = await import('./app.js');
          const { SUBJECT_TRACK_POINTS, TRACK_POINTS } = await import('./map.js');
          // lookup() returns at once while the page's own lookup is in flight: poll
          // until the row is known.
          for (let i = 0; !state.subjects.rows.has('fake_subjects'); i += 1) {
            if (i > 200) throw new Error('the fake_subjects row was never looked up');
            await state.subjects.lookup(['fake_subjects']);
            await new Promise((r) => setTimeout(r, 50));
          }
          const job = {id: 'stub', kind: 'fake_subjects'};
          let most = 0;
          const fix = (lat, lon) => {
            const p = {icao: 'AAAAAA', position: {lat, lon, alt_m: null}};
            state.subjects.event(job, p);
            state.map.event(job, p);
          };
          let t = null;
          for (let i = 0; i < 150; i += 1) {
            fix(-27 - i / 1000, 153);
            t = state.map.tracks.get('stub\\u0000AAAAAA');
            most = Math.max(most, t.points.length);
          }
          const out = {most, first: t.points[0], last: t.points[t.points.length - 1],
                       job: t.job, key: t.key, cap: SUBJECT_TRACK_POINTS, unkeyed: TRACK_POINTS,
                       entries: state.map.tracks.size};
          // An event with no fix touches no geometry.
          const points = t.points;
          state.subjects.event(job, {icao: 'AAAAAA', callsign: 'QFA1'});
          state.map.event(job, {icao: 'AAAAAA', callsign: 'QFA1'});
          out.untouched = t.points === points;
          state.subjects.drop('stub', 'AAAAAA');
          return out;
        }""")
    assert r["cap"] == 100 and r["unkeyed"] == 3600, r
    assert r["most"] <= 100, r
    assert r["first"] == [-27, 153], r
    assert r["last"] == [-27.149, 153], r
    assert r["untouched"] is True, r
    assert (r["job"], r["key"], r["entries"]) == ("stub", "AAAAAA", 1), r


def scenario_track_thinning_functions(page, url, secret):
    login(page, url, secret)
    r = page.evaluate(
        """async () => {
          const { addToTrack, distanceM, drawnPoints, thinTrack } = await import('./map.js');
          // 5000 moving fixes through a track capped at 100.
          let kept = [];
          let most = 0;
          const opts = {cap: 100, minM: 0};
          for (let i = 0; i < 5000; i += 1) {
            kept = addToTrack(kept, {lat: i / 1000, lon: 0, alt_m: null, heading: null, n: i}, opts);
            most = Math.max(most, kept.length);
          }
          const ns = kept.map((p) => p.n);
          let tail = 1;
          while (tail < ns.length && ns[ns.length - 1 - tail] === ns[ns.length - tail] - 1) tail += 1;
          // A stationary subject keeps one point, and the line still ends at the latest fix.
          let still = [];
          const here = {lat: -27, lon: 153, alt_m: 100, heading: null};
          for (let i = 0; i < 50; i += 1) still = addToTrack(still, {...here}, {cap: 100, minM: 500});
          // Distance counts altitude; an unknown altitude counts for nothing.
          const up = {lat: -27, lon: 153, alt_m: 1100, heading: null};
          const blind = {lat: -27, lon: 153, alt_m: null, heading: null};
          const climbed = addToTrack([here], up, {cap: 100, minM: 500}).length;
          const unknown = addToTrack([here], blind, {cap: 100, minM: 500}).length;
          // A turn past 10 degrees joins however near; across north counts the short way.
          const at = (heading) => ({lat: -27, lon: 153, alt_m: null, heading});
          const turn = (a, b) => addToTrack([at(a)], at(b), {cap: 100, minM: 500}).length;
          const latest = {lat: -27.1, lon: 153, alt_m: 100, heading: null};
          return {
            most, first: ns[0], last: ns[ns.length - 1], tail, count: ns.length,
            still: still.length,
            metres: distanceM(here, up), blindMetres: distanceM(up, blind),
            climbed, unknown,
            turns: [turn(350, 5), turn(350, 1), turn(10, 20), turn(10, 21), turn(null, 90),
                    turn(90, null)],
            drawn: drawnPoints(still, latest),
            drawnStill: drawnPoints(still, here),
            thin4: thinTrack([0, 1, 2, 3]),
            thin9: thinTrack([0, 1, 2, 3, 4, 5, 6, 7, 8]),
          };
        }""")
    assert r["most"] <= 100, r
    assert r["first"] == 0 and r["last"] == 4999, r
    assert r["tail"] >= 50, r
    assert r["count"] >= 50, r
    assert r["still"] == 1, r
    assert abs(r["metres"] - 1000) < 0.001 and r["blindMetres"] == 0, r
    assert r["climbed"] == 2 and r["unknown"] == 1, r
    assert r["turns"] == [2, 2, 1, 2, 1, 1], r  # 15, 11, not 10, 11; unknowns never
    assert r["drawn"] == [[-27, 153], [-27.1, 153]], r
    assert r["drawnStill"] == [[-27, 153]], r
    assert r["thin4"] == [0, 2, 3], r
    assert r["thin9"] == [0, 2, 4, 5, 6, 7, 8], r


def scenario_table_and_map_select_each_other(page, url, secret):
    errors = page_errors(page)
    job = map_with_subjects(page, url, secret)
    try:
        open_subjects(page)
        selected = page.locator("#map .map-subject.selected")
        expect(selected).to_have_count(0)
        subject_row(page, "7C0001").click()
        expect(subject_row(page, "7C0001")).to_have_class(re.compile(r"\bselected\b"))
        expect(selected).to_have_count(1)
        expect(selected).to_contain_text("QFA1")
        # A subject with no fix selects in the table and marks no marker.
        subject_row(page, "7C0003").click()
        expect(selected).to_have_count(0)
        subject_row(page, "7C0001").click()
        expect(selected).to_have_count(1)
        # A selection off-screen pans to it; one on-screen does not.
        moved = page.evaluate(
            """async () => {
              const { state } = await import('./app.js');
              const m = state.map.map;
              const at = () => { const c = m.getCenter(); return [c.lat, c.lng]; };
              const before = at();
              const job = state.subjects.selected().job;
              state.subjects.select(job, '7C0002');
              const on = at();
              m.setView([40, 0], 10, {animate: false});
              const away = m.getBounds().contains([-27.41, 153.11]);
              state.subjects.select(job, '7C0001');
              const shown = m.getBounds().contains([-27.41, 153.11]);
              return {same: on[0] === before[0] && on[1] === before[1], away, shown};
            }""")
        assert moved == {"same": True, "away": False, "shown": True}, moved
        page.evaluate(
            """async () => {
              const { state } = await import('./app.js');
              state.map.map.setView([-27.35, 153.15], 10, {animate: false});
            }""")
        # A marker click selects its row, in view, and only that marker.
        map_subject(page, "VOZ2").click()
        row = subject_row(page, "7C0002")
        expect(row).to_have_class(re.compile(r"\bselected\b"))
        expect(row).to_be_in_viewport()
        expect(selected).to_have_count(1)
        expect(selected).to_contain_text("VOZ2")
        expect(page.locator("#subjects tr.subject.selected")).to_have_count(1)
        assert not errors, f"console errors: {errors}"
    finally:
        stop_job(url, secret, job)


def scenario_selected_row_scrolls_into_view(page, url, secret):
    # A short pane, so the last row starts below its fold.
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        open_subjects(page)
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const pane = document.querySelector('#subjects');
              pane.style.height = '60px';
              pane.style.bottom = 'auto';
              pane.scrollTop = 0;
              const rows = [...pane.querySelectorAll('tr.subject')];
              const tr = rows[rows.length - 1];
              const before = tr.getBoundingClientRect().bottom > pane.getBoundingClientRect().bottom;
              state.subjects.select(id, tr.dataset.key);
              const b = tr.getBoundingClientRect();
              const p = pane.getBoundingClientRect();
              return {before, after: b.top >= p.top - 1 && b.bottom <= p.bottom + 1};
            }""", job)
        assert r == {"before": True, "after": True}, r
    finally:
        stop_job(url, secret, job)


def scenario_map_follows_dim_and_drop(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set subject_dim_s 1")
    expect(view_line(page, "subject_dim_s = 1")).to_be_visible()
    run_cmd(page, "view set subject_drop_s 4")
    expect(view_line(page, "subject_drop_s = 4")).to_be_visible()
    run_cmd(page, "view set main map")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        expect(page.locator("#map .map-subject")).to_have_count(2, timeout=10_000)
        page.evaluate("(job) => window.zetaSubjects.select(job, '7C0001')", job)
        assert page.evaluate("window.zetaSubjects.selected().key") == "7C0001"
        expect(page.locator("#map .map-subject.dim")).to_have_count(2, timeout=3_000)
        expect(page.locator("#map .map-subject")).to_have_count(0, timeout=8_000)
        expect(page.locator("#map path.map-track")).to_have_count(0)
        assert page.evaluate("window.zetaSubjects.selected()") is None
    finally:
        stop_job(url, secret, job)


def scenario_a_dimmed_subject_relights(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set subject_dim_s 1")
    expect(view_line(page, "subject_dim_s = 1")).to_be_visible()
    run_cmd(page, "view set main map")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        expect(page.locator("#map .map-subject.dim")).to_have_count(2, timeout=10_000)
        # Heard again: at once, not on the next tick.
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const job = {id, kind: 'fake_subjects'};
              const p = {icao: '7C0001', ground_speed_kt: 400};
              const s = state.subjects.event(job, p);
              state.map.event(job, p);
              const t = state.map.tracks.get(`${id}\\u0000${s.key}`);
              return {store: s.dim, marker: t.box.classList.contains('dim')};
            }""", job)
        assert r == {"store": False, "marker": False}, r
        # A longer dim time un-dims the rest on the next tick.
        expect(page.locator("#map .map-subject.dim")).to_have_count(2, timeout=3_000)
        run_cmd(page, "view set subject_dim_s 60")
        expect(page.locator("#map .map-subject.dim")).to_have_count(0, timeout=3_000)
        expect(page.locator("#subjects tr.subject.dim")).to_have_count(0)
    finally:
        stop_job(url, secret, job)


def scenario_mark_dim_runs_from_the_tick_only(page, url, secret):
    job = map_with_subjects(page, url, secret)
    try:
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              let calls = 0;
              const real = state.map.markDim;
              state.map.markDim = function () { calls += 1; return real.call(this); };
              const job = {id, kind: 'fake_subjects'};
              for (let i = 0; i < 5; i += 1) state.subjects.event(job, {icao: '7C0001'});
              const merged = calls;
              state.subjects.tick();
              delete state.map.markDim;
              return {merged, ticked: calls};
            }""", job)
        assert r == {"merged": 0, "ticked": 1}, r
    finally:
        stop_job(url, secret, job)


def scenario_identify_trials_do_not_flap_the_subjects_pane(page, url, secret):
    select_source(page, url, secret, "tone")
    pane = page.locator("#subjects")
    expect(pane).to_be_hidden()
    identify = start_job(url, secret, "identify", "tone", 100_000_000, 12_500)
    try:
        # A real trial of a row with a table: its identify names it, and it has no owner.
        seen = None
        for _ in range(240):
            page.evaluate("window.zetaTest.poll()")
            jobs = http_json(url, secret, "/op", {"op": "job_list"})["value"]
            me = next(j for j in jobs if j["id"] == identify)
            if me["state"]["status"] != "running":
                break
            current = me["context"].get("identify", {}).get("current")
            child = next((j for j in jobs if j["id"] == current
                          and j["state"]["status"] == "running"), None)
            has_table = child is not None and page.evaluate(
                "(k) => window.zetaSubjects.rowOf(k)?.subject?.columns.length > 0", child["kind"])
            if has_table:
                seen = child
                assert child.get("owner") is None, child
                page.evaluate("window.zetaTest.poll()")
                page.wait_for_timeout(300)
                assert pane.is_hidden(), child
                assert page.evaluate("document.documentElement.dataset.strip") is None
                expect(pane_tab(page)).to_be_hidden()
                break
            page.wait_for_timeout(250)
        assert seen is not None, "no trial of a row with a table ran"
    finally:
        stop_job(url, secret, identify)
    # The store: a trial's events are not a subject; once its identify ended the job is
    # ordinary (a proved decoder), and its events are.
    r = page.evaluate(
        """async () => {
          const { state } = await import('./app.js');
          const { mountSubjects, mountSubjectsPane } = await import('./subjects.js');
          // lookup() returns at once while the page's own lookup is in flight: poll
          // until the row is known.
          for (let i = 0; !state.subjects.rows.has('fake_subjects'); i += 1) {
            if (i > 200) throw new Error('the fake_subjects row was never looked up');
            await state.subjects.lookup(['fake_subjects']);
            await new Promise((r) => setTimeout(r, 50));
          }
          const api = {op: async () => ({value: {modes: []}})};
          const store = mountSubjects(api, state.view);
          store.rows.set('fake_subjects', state.subjects.rowOf('fake_subjects'));
          const child = {id: 'c', kind: 'fake_subjects', source: 't', state: {status: 'running'}};
          const parent = {id: 'p', kind: 'identify', state: {status: 'running'},
                          context: {identify: {current: 'c'}}};
          let jobs = [parent, child];
          const pane = mountSubjectsPane(document.createElement('div'), store, state.view,
                                         {jobs: () => jobs});
          store.sync(jobs);
          const out = {};
          out.trial = [store.event(child, {icao: 'A'}), store.list('c').length, pane.eligible()];
          parent.state = {status: 'stopped'};
          store.sync(jobs);
          out.proved = [!!store.event(child, {icao: 'A'}), store.list('c').length, pane.eligible()];
          pane.destroy();
          store.destroy();
          window.zetaSubjects = state.subjects;
          return out;
        }""")
    assert r == {"trial": [None, 0, False], "proved": [True, 1, True]}, r


def scenario_two_thousand_messages_cost_little(page, url, secret):
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        open_subjects(page)
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
        expect(page.locator("#waterfall .ov-ribbon.fake_subjects")).to_have_count(1)
        page.wait_for_function(
            "(job) => window.zetaSubjects.list(job).reduce((n, s) => n + s.count, 0) === 8",
            arg=job, timeout=5_000)
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const store = window.zetaSubjects;
              const job = {id, kind: 'fake_subjects'};
              let measured = 0, applied = 0, copied = 0, drawn = 0;
              const width = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetWidth');
              Object.defineProperty(HTMLElement.prototype, 'offsetWidth', {
                configurable: true,
                get() { measured += 1; return width.get.call(this); },
              });
              const list = store.list;
              store.list = function (j) { copied += 1; return list.call(this, j); };
              const render = state.subjectsPane.render;
              state.subjectsPane.render = function () { drawn += 1; return render.call(this); };
              const hidden = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'hidden');
              const pane = document.querySelector('#subjects');
              Object.defineProperty(pane, 'hidden', {
                configurable: true,
                get() { return hidden.get.call(this); },
                set(v) { applied += 1; hidden.set.call(this, v); },
              });
              const t0 = performance.now();
              for (let i = 0; i < 2000; i += 1) {
                const p = {icao: `B${i % 50}`, altitude_ft: i, summary: `B${i % 50} ${i}`};
                store.event(job, p);
                state.ov.subjectRibbon(job, p);
              }
              const ms = performance.now() - t0;
              const out = {ms, measured, copied, applied, drawn};
              Object.defineProperty(HTMLElement.prototype, 'offsetWidth', width);
              delete store.list;
              delete state.subjectsPane.render;
              delete pane.hidden;
              const b = store.jobs.get(id).get('B49');
              out.merged = [store.jobs.get(id).size, b.count, b.state.altitude_ft];
              return out;
            }""", job)
        assert r["merged"] == [53, 40, 1999], r
        assert r["measured"] == 0, r
        assert r["copied"] == 0, r
        assert r["applied"] == 0, r
        assert r["drawn"] == 0, r
        assert r["ms"] < 1000, r
        # Settled within a second: the ribbon says so and the table has them all.
        expect(page.locator("#waterfall .ov-ribbon.fake_subjects")).to_have_text(
            "fake_subjects 53 aircraft, last B49", timeout=1_000)
        expect(page.locator("#subjects tr.subject")).to_have_count(53, timeout=1_000)
        expect(subject_row(page, "B49").locator('td[data-col="count"]')).to_have_text(
            "40", timeout=1_000)
        assert not errors, f"console errors: {errors}"
    finally:
        stop_job(url, secret, job)


def scenario_a_hidden_subjects_pane_does_not_draw(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        open_subjects(page)
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
        run_cmd(page, "view set subjects off")
        expect(page.locator("#subjects")).to_be_hidden()
        # Hidden: nothing drawn. Shown: drawn at once, no timer waited for.
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const job = {id, kind: 'fake_subjects'};
              state.subjects.event(job, {icao: 'C1', altitude_ft: 1000});
              state.subjectsPane.render();
              const hidden = !!document.querySelector('#subjects tr.subject[data-key="C1"]');
              state.view.set('subjects', 'on');
              return {hidden, shown: !!document.querySelector('#subjects tr.subject[data-key="C1"]')};
            }""", job)
        assert r == {"hidden": False, "shown": True}, r
    finally:
        stop_job(url, secret, job)


def scenario_a_subjects_fix_redraws_the_map_at_most_twice_a_second(page, url, secret):
    job = map_with_subjects(page, url, secret)
    try:
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              let drawn = 0;
              const real = state.map.drawSubject;
              state.map.drawSubject = function (t) { drawn += 1; return real.call(this, t); };
              const job = {id, kind: 'fake_subjects'};
              for (let i = 0; i < 200; i += 1) {
                const p = {icao: '7C0001', position: {lat: -27 - i / 1000, lon: 153, alt_m: null}};
                state.subjects.event(job, p);
                state.map.event(job, p);
              }
              const burst = drawn;
              await new Promise((done) => setTimeout(done, 700));
              delete state.map.drawSubject;
              const t = state.map.tracks.get(`${id}\\u00007C0001`);
              const at = t.marker.getLatLng();
              return {burst, after: drawn, last: [at.lat, at.lng]};
            }""", job)
        assert r["burst"] <= 1 and r["after"] <= 3, r
        assert r["last"] == [-27.199, 153], r
    finally:
        stop_job(url, secret, job)


def scenario_a_row_holds_still_under_the_pointer(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        open_subjects(page)
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
        page.wait_for_function(
            "(job) => window.zetaSubjects.list(job).reduce((n, s) => n + s.count, 0) === 8",
            arg=job, timeout=5_000)
        # One 10 s step holds them, so the key orders them; across a step's edge a later key
        # could lead, so the step is made certain.
        page.evaluate(
            """(id) => {
              const store = window.zetaSubjects;
              const now = Date.now();
              for (const s of store.list(id)) s.last_seen = now;
              store.changed();
            }""", job)
        page.evaluate("async () => (await import('./app.js')).state.subjectsPane.render()")
        assert subject_keys(page) == ["7C0001", "7C0002", "7C0003"], subject_keys(page)
        later = """(id) => {
          const store = window.zetaSubjects;
          store.jobs.get(id).get('7C0003').last_seen = Date.now() + 30000;
          store.changed();
        }"""
        render = "async () => (await import('./app.js')).state.subjectsPane.render()"
        subject_row(page, "7C0002").hover()
        page.evaluate(later, job)
        page.evaluate(render)
        assert subject_keys(page) == ["7C0001", "7C0002", "7C0003"], subject_keys(page)
        # A press selects, on the row that was under it.
        box = subject_row(page, "7C0002").bounding_box()
        page.mouse.move(box["x"] + 5, box["y"] + box["height"] / 2)
        page.mouse.down()
        assert page.evaluate("window.zetaSubjects.selected().key") == "7C0002"
        page.mouse.up()
        # A header click sorts as asked, under the pointer, and then that order holds.
        page.locator('#subjects th[data-col="icao"]').click()
        page.locator('#subjects th[data-col="icao"]').click()
        assert subject_keys(page) == ["7C0003", "7C0002", "7C0001"], subject_keys(page)
        page.evaluate(
            """(id) => {
              window.zetaSubjects.event({id, kind: 'fake_subjects'}, {icao: '7C0000'});
            }""", job)
        page.evaluate(render)
        assert subject_keys(page) == ["7C0003", "7C0002", "7C0001", "7C0000"], subject_keys(page)
        # Off the table, the default order would have moved 7C0003 first anyway: the chosen
        # sort resumes and keeps the new row where the sort puts it.
        pane_tab(page).hover()
        page.wait_for_timeout(100)
        page.evaluate(render)
        assert subject_keys(page) == ["7C0003", "7C0002", "7C0001", "7C0000"], subject_keys(page)
        page.locator('#subjects th[data-col="icao"]').click()
        pane_tab(page).hover()
        page.evaluate(render)
        assert subject_keys(page) == ["7C0000", "7C0001", "7C0002", "7C0003"], subject_keys(page)
    finally:
        stop_job(url, secret, job)


def scenario_a_subject_key_is_trimmed_and_scalar(page, url, secret):
    select_source(page, url, secret, "tone")
    r = page.evaluate(
        """async () => {
          const { state } = await import('./app.js');
          const { metricText } = await import('./units.js');
          // lookup() returns at once while the page's own lookup is in flight: poll
          // until the row is known.
          for (let i = 0; !state.subjects.rows.has('fake_subjects'); i += 1) {
            if (i > 200) throw new Error('the fake_subjects row was never looked up');
            await state.subjects.lookup(['fake_subjects']);
            await new Promise((r) => setTimeout(r, 50));
          }
          const store = state.subjects;
          const job = {id: 'stub2', kind: 'fake_subjects'};
          const key = (icao) => store.event(job, {icao})?.key ?? null;
          const out = {
            trimmed: key('  AB12 '), number: key(7), blank: key('   '),
            object: key({a: 1}), array: key(['x']),
            text: metricText({a: 1}, null), list: metricText([1, 2], null),
          };
          store.drop('stub2', 'AB12');
          store.drop('stub2', '7');
          return out;
        }""")
    assert r == {"trimmed": "AB12", "number": "7", "blank": None, "object": None, "array": None,
                 "text": '{"a":1}', "list": "[1,2]"}, r


def scenario_selected_marker_rises(page, url, secret):
    job = map_with_subjects(page, url, secret)
    try:
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const t = state.map.tracks.get(`${id}\\u00007C0001`);
              const before = t.marker.options.zIndexOffset;
              state.subjects.select(id, '7C0001');
              const on = t.marker.options.zIndexOffset;
              state.subjects.select(id, '7C0002');
              return {before, on, off: t.marker.options.zIndexOffset};
            }""", job)
        assert r["before"] == 0 and r["on"] > 0 and r["off"] == 0, r
    finally:
        stop_job(url, secret, job)


def scenario_subjects_pane_scrolls_with_many_jobs(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_job(url, secret, "fake_subjects", "tone", 100_000_000, 40_000)
    try:
        open_subjects(page)
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const pane = state.subjectsPane;
              const store = pane.store;
              for (let i = 0; !state.subjects.rows.has('fake_subjects'); i += 1) {
                if (i > 200) throw new Error('the fake_subjects row was never looked up');
                await state.subjects.lookup(['fake_subjects']);
                await new Promise((r) => setTimeout(r, 50));
              }
              const base = state.subjects.rowOf('fake_subjects');
              // No merge, so each stub job keeps a section of its own.
              store.rows.set('stub_many', {...base, label: 'Many',
                subject: {...base.subject, merge: []}});
              const real = pane.jobs;
              const all = real();
              const stubs = [];
              for (let n = 0; n < 30; n += 1) {
                stubs.push({...all.find((j) => j.id === id), id: `stub-many-${n}`,
                            kind: 'stub_many'});
              }
              pane.jobs = () => [...all, ...stubs];
              stubs.forEach((j, n) => {
                for (const k of ['A', 'B', 'C']) {
                  store.event(j, {icao: `${k}${String(n).padStart(2, '0')}`});
                }
              });
              pane.render();
              const secs = [...document.querySelectorAll('#subjects section.subject-job')]
                .filter((s) => s.dataset.job.startsWith('stub-many-'));
              const short = secs.filter((s) => {
                const need = s.querySelector('h3').offsetHeight
                  + s.querySelector('thead').offsetHeight
                  + [...s.querySelectorAll('tbody tr')]
                    .reduce((a, tr) => a + tr.offsetHeight, 0);
                return s.clientHeight < need;
              }).map((s) => s.dataset.job);
              const box = document.querySelector('#subjects');
              const last = secs[secs.length - 1];
              last.scrollIntoView({block: 'end'});
              const lr = last.getBoundingClientRect();
              const pr = document.querySelector('#pane').getBoundingClientRect();
              const out = {count: secs.length, short,
                           scrolls: box.scrollHeight > box.clientHeight,
                           inside: lr.top >= pr.top - 1 && lr.bottom <= pr.bottom + 1};
              pane.jobs = real;
              store.rows.delete('stub_many');
              pane.render();
              return out;
            }""", job)
        assert r["count"] == 30 and r["short"] == [] and r["scrolls"] and r["inside"], r
    finally:
        stop_job(url, secret, job)


def scenario_quiet_subject_jobs_share_one_line(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_job(url, secret, "fake_subjects", "tone", 100_000_000, 40_000)
    try:
        open_subjects(page)
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const pane = state.subjectsPane;
              const store = pane.store;
              for (let i = 0; !state.subjects.rows.has('fake_subjects'); i += 1) {
                if (i > 200) throw new Error('the fake_subjects row was never looked up');
                await state.subjects.lookup(['fake_subjects']);
                await new Promise((r) => setTimeout(r, 50));
              }
              const base = state.subjects.rowOf('fake_subjects');
              const row = (label) => ({...base, label, subject: {...base.subject, merge: []}});
              store.rows.set('stub_ism', row('ISM'));
              store.rows.set('stub_zigbee', row('Zigbee'));
              const real = pane.jobs;
              const all = real().filter((j) => j.id === id);
              const stubs = [];
              for (let n = 0; n < 30; n += 1) {
                stubs.push({...all[0], id: `stub-quiet-${n}`,
                            kind: n < 24 ? 'stub_ism' : 'stub_zigbee',
                            tuning: {center_hz: 433_000_000 + n * 10_000, bandwidth_hz: 25_000}});
              }
              // The real job is left out of the list: only the stubs are counted.
              pane.jobs = () => stubs;
              pane.render();
              const q = () => document.querySelectorAll('#subjects details.subject-quiet');
              const mine = () => [...document.querySelectorAll('#subjects section.subject-job')]
                .filter((s) => s.dataset.job.startsWith('stub-quiet-')).length;
              const out = {};
              out.groups = q().length;
              out.summary = q()[0].querySelector('summary').textContent;
              out.sections = mine();
              const d = q()[0];
              out.closed = d.open === false;
              d.open = true;
              await new Promise((r) => setTimeout(r, 50));
              pane.render();
              out.lines = d.querySelectorAll('.quiet-job').length;
              out.first = d.querySelector('.quiet-job').textContent;
              d.open = false;
              // One subject for one ISM job gives it a section.
              store.event(stubs[0], {icao: 'Z00001'});
              pane.render();
              out.after = q()[0].querySelector('summary').textContent;
              out.sectionAfter = mine();
              out.afterGroups = q().length;
              pane.jobs = real;
              store.rows.delete('stub_ism');
              store.rows.delete('stub_zigbee');
              pane.render();
              out.gone = q().length;
              return out;
            }""", job)
        assert r["groups"] == 1 and r["sections"] == 0, r
        assert r["summary"] == "listening, nothing yet: 24 ISM, 6 Zigbee", r
        assert r["closed"] is True and r["lines"] == 30, r
        assert r["first"].startswith("stub_ism tone, 0 "), r
        assert "433.0000 MHz" in r["first"], r
        assert r["after"] == "listening, nothing yet: 23 ISM, 6 Zigbee", r
        assert r["sectionAfter"] == 1 and r["afterGroups"] == 1, r
        assert r["gone"] == 0, r
    finally:
        stop_job(url, secret, job)


def scenario_a_quiet_sibling_group_keeps_its_section(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_job(url, secret, "fake_subjects", "tone", 100_000_000, 40_000)
    try:
        open_subjects(page)
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const pane = state.subjectsPane;
              const store = pane.store;
              for (let i = 0; !state.subjects.rows.has('fake_subjects'); i += 1) {
                if (i > 200) throw new Error('the fake_subjects row was never looked up');
                await state.subjects.lookup(['fake_subjects']);
                await new Promise((r) => setTimeout(r, 50));
              }
              const base = state.subjects.rowOf('fake_subjects');
              store.rows.set('stub_sib', {...base, label: 'Sib',
                subject: {...base.subject, merge: []}});
              const real = pane.jobs;
              const all = real();
              const one = all.find((j) => j.id === id);
              // A Send-to group, its origin listed first, and a job on its own; none heard
              // anything.
              const stubs = [
                {...one, id: 'stub-sib-a', kind: 'stub_sib', group: 'stub-sib-a'},
                {...one, id: 'stub-sib-b', kind: 'stub_sib', group: 'stub-sib-a'},
                {...one, id: 'stub-sib-lone', kind: 'stub_sib'},
              ];
              pane.jobs = () => stubs;
              store.sync([...all, ...stubs]);
              pane.render();
              const sections = [...document.querySelectorAll('#subjects section.subject-job')]
                .map((s) => s.dataset.job).filter((j) => j.startsWith('stub-sib'));
              const quiet = document.querySelector('#subjects details.subject-quiet');
              const summary = quiet?.querySelector('summary').textContent ?? null;
              pane.jobs = real;
              store.rows.delete('stub_sib');
              store.sync(all);
              pane.render();
              return {sections, summary};
            }""", job)
        # The group is one section, and only the lone job is on the quiet line.
        assert r["sections"] == ["stub-sib-a"], r
        assert r["summary"] == "listening, nothing yet: 1 Sib", r
    finally:
        stop_job(url, secret, job)


def scenario_subject_jobs_show_with_no_subjects_yet(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_job(url, secret, "fake_subjects", "tone", 100_000_000, 40_000)
    try:
        open_subjects(page)
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const pane = state.subjectsPane;
              const real = pane.jobs;
              const all = real();
              // A job the store has nothing for goes on the quiet line, with no section.
              const stub = {...all.find((j) => j.id === id), id: 'stub-empty'};
              pane.jobs = () => [...all, stub];
              pane.render();
              const section = document.querySelector(
                '#subjects section.subject-job[data-job="stub-empty"]');
              const quiet = document.querySelector('#subjects details.subject-quiet');
              const summary = quiet.querySelector('summary').textContent;
              const lines = [...quiet.querySelectorAll('.quiet-job')].map((l) => l.textContent);
              // A not-watched job keeps a section, after the watched ones, though listed first.
              const watching = pane.watching;
              pane.watching = (j) => j !== id;
              pane.render();
              const order = [...document.querySelectorAll('#subjects section.subject-job')]
                .map((s) => s.dataset.job);
              const note = !!document.querySelector(
                `#subjects section.subject-job[data-job="${id}"] .not-watched`);
              pane.watching = watching;
              pane.jobs = real;
              pane.render();
              return {section: !!section, summary, lines, order, note};
            }""", job)
        assert r["section"] is False, r
        assert re.fullmatch(r"listening, nothing yet: \d+ FAKE", r["summary"]), r
        assert any(l.startswith("fake_subjects tone, 0 aircraft") for l in r["lines"]), r
        assert r["order"][-1] == job and r["note"], r
    finally:
        stop_job(url, secret, job)


def scenario_a_chosen_sort_survives_its_section_going(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        open_subjects(page)
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
        page.locator(f'#subjects section.subject-job[data-job="{job}"] th[data-col="count"]').click()
        r = page.evaluate(
            """async (id) => {
              const { state } = await import('./app.js');
              const pane = state.subjectsPane;
              const real = pane.jobs;
              const all = real();
              const listed = pane.sorts.get(id);
              pane.jobs = () => all.map((j) => (j.id === id
                ? {...j, state: {status: 'stopped'}} : j));
              pane.render();
              const gone = !document.querySelector(
                `#subjects section.subject-job[data-job="${id}"]`);
              pane.jobs = real;
              pane.render();
              return {listed, gone, after: pane.sorts.get(id)};
            }""", job)
        assert r["gone"] is True, r
        assert r["listed"] == {"col": "count", "dir": 1}, r
        assert r["after"] == r["listed"], r
    finally:
        stop_job(url, secret, job)


# ---- the pane tab strip (plan 19 Task 17) -----------------------------------------------

def pane_tab(page, pane="subjects"):
    return page.locator(f'#panes .pane-tab[data-pane="{pane}"]')


def open_subjects(page):
    """Select the Subjects tab once it shows (a subject job running), unless it is selected."""
    tab = pane_tab(page)
    expect(tab).to_be_visible(timeout=10_000)
    if tab.get_attribute("aria-selected") != "true":
        tab.click()
    expect(page.locator("#subjects")).to_be_visible()


def view_value(page, key):
    """The `<key> <value>` part of `view show`'s line for `key`."""
    for line in view_show(page).splitlines():
        if line.startswith(f"{key} "):
            return line.split(" (allowed")[0]
    raise AssertionError(f"no {key} in view show")


def scenario_panes_show_one_at_a_time(page, url, secret):
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    strip = page.locator('#top > nav#panes[role="tablist"][aria-label="Panes"]')
    expect(strip).to_have_count(1)
    assert page.evaluate(
        "document.querySelector('#tabs').nextElementSibling.id") == "panes"
    tab = pane_tab(page)
    pane = page.locator("#pane")
    expect(tab).to_be_hidden()
    expect(pane).to_be_hidden()
    expect(page.locator("#subjects-toggle")).to_have_count(0)
    run_cmd(page, "view set pane bits:x")
    expect(view_line(page, '"bits:x"', error=True)).to_contain_text("none, subjects, explore")
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        # Eligible: the tab shows, nothing is selected.
        expect(tab).to_be_visible(timeout=10_000)
        expect(tab).to_have_attribute("role", "tab")
        expect(tab).to_have_attribute("aria-selected", "false")
        expect(pane).to_be_hidden()
        tab.click()
        expect(pane).to_be_visible()
        expect(page.locator("#subjects")).to_be_visible()
        expect(tab).to_have_attribute("aria-selected", "true")
        assert view_value(page, "pane") == "pane subjects"
        expect(page.locator("#subjects tr.subject")).to_have_count(3, timeout=10_000)
        # Under the waterfall, the width of #main, at most 40 % of its height.
        main = page.locator("#main").bounding_box()
        wf = page.locator("#waterfall").bounding_box()
        box = pane.bounding_box()
        assert abs(box["x"] - main["x"]) <= 1 and abs(box["width"] - main["width"]) <= 1, box
        assert box["height"] <= 0.4 * main["height"] + 1, f"{box} {main}"
        assert abs(box["y"] + box["height"] - (main["y"] + main["height"])) <= 1, f"{box} {main}"
        assert wf["y"] + wf["height"] <= box["y"] + 1, f"{wf} {box}"
        assert abs(wf["width"] - main["width"]) <= 1, f"{wf} {main}"
        # A second click deselects.
        tab.click()
        expect(pane).to_be_hidden()
        expect(tab).to_have_attribute("aria-selected", "false")
        expect(tab).to_be_visible()
        assert view_value(page, "pane") == "pane none"
        wf = page.locator("#waterfall").bounding_box()
        assert abs(wf["height"] - main["height"]) <= 1, f"{wf} {main}"
        # `view set pane` and the `subjects` alias.
        run_cmd(page, "view set pane subjects")
        expect(pane).to_be_visible()
        run_cmd(page, "view set pane none")
        expect(pane).to_be_hidden()
        run_cmd(page, "view set subjects on")
        expect(pane).to_be_visible()
        assert view_value(page, "pane") == "pane subjects"
        run_cmd(page, "view set subjects off")
        expect(pane).to_be_hidden()
        assert view_value(page, "pane") == "pane none"
        run_cmd(page, "view set subjects auto")
        expect(pane).to_be_hidden()
        expect(tab).to_be_visible()
        # The map is the main area's: with the pane open it keeps the top.
        page.route(TILE_HOSTS, lambda r: r.abort())
        tab.click()
        run_cmd(page, "view set main map")
        expect(page.locator("#map")).to_be_visible()
        mp = page.locator("#map").bounding_box()
        box = pane.bounding_box()
        assert mp["y"] + mp["height"] <= box["y"] + 1, f"{mp} {box}"
        assert page.locator("#panes .pane-tab:visible").count() == 1
        run_cmd(page, "view set main rf")
        # The selection is the view's, kept over a reload.
        page.reload()
        expect(pane).to_be_visible(timeout=10_000)
        expect(pane_tab(page)).to_have_attribute("aria-selected", "true")
    finally:
        stop_job(url, secret, job)
    # Selected, the tab stays when its pane is no longer eligible.
    page.evaluate("window.zetaTest.poll()")
    expect(pane_tab(page)).to_be_visible()
    pane_tab(page).click()
    expect(pane_tab(page)).to_be_hidden()
    assert not errors, f"console errors: {errors}"


def wait_pane_parent(page, parent_id):
    """Wait until the pane host #pane is a child of the element `parent_id`."""
    page.wait_for_function(
        "(id) => document.querySelector('#pane')?.parentElement?.id === id",
        arg=parent_id, timeout=5_000)


def scenario_dock_right(page, url, secret):
    """`view set dock right` moves #pane into the side column as a third folding section above
    the Jobs pane, the waterfall keeping #main's height, whether the dock or the pane comes
    first; `bottom` moves it back and a return to `right` comes back unfolded; `auto` follows
    the theme's `layout.dock`; the narrow footprint ignores the dock."""
    select_source(page, url, secret, "tone")
    page.set_viewport_size(WIDE)
    job = start_subject_job(page, url, secret, "fake_subjects")
    try:
        run_cmd(page, "view set dock right")  # the dock first, the pane after
        open_subjects(page)
        sec = page.locator("#side section.pane.dock")
        expect(sec).to_have_count(1)
        expect(sec.locator(".pane-head")).to_contain_text("Subjects")
        wait_pane_parent(page, "pane-dock")
        order = page.evaluate(
            "() => [...document.querySelectorAll('#side > section')].map(s => s.className)")
        assert order[1].endswith("dock") and "jobs" in order[2], order
        wf, main = page.locator("#waterfall").bounding_box(), page.locator("#main").bounding_box()
        assert abs(wf["height"] - main["height"]) <= 2, (wf, main)
        # The table reads in the column: the section has room and its rows show.
        assert sec.bounding_box()["height"] >= 0.25 * main["height"], sec.bounding_box()
        expect(page.locator("#pane-dock #subjects tr.subject").first).to_be_visible(timeout=10_000)
        expect(sec.locator(".pane-head .count")).to_have_text(re.compile(r"^[1-9]\d*$"))
        head = sec.locator(".pane-head")
        head.click()
        expect(sec).to_have_attribute("data-collapsed", "")
        expect(head).to_have_attribute("aria-expanded", "false")
        head.click()
        page.wait_for_function(
            "() => !document.querySelector('#pane-dock').hasAttribute('data-collapsed')",
            timeout=5_000)
        # Folded, then bottom: #pane goes back under the main view and the section goes.
        head.click()
        expect(sec).to_have_attribute("data-collapsed", "")
        run_cmd(page, "view set dock bottom")
        wait_pane_parent(page, "main")
        expect(page.locator("#side section.pane.dock")).to_have_count(0)
        # The pane first, the dock after: the selected pane goes into the column, unfolded.
        run_cmd(page, "view set dock right")
        wait_pane_parent(page, "pane-dock")
        expect(sec).to_have_count(1)
        expect(sec).not_to_have_attribute("data-collapsed", "")
        expect(sec.locator(".pane-head")).to_have_attribute("aria-expanded", "true")
        expect(page.locator("#pane-dock #subjects")).to_be_visible()
        run_cmd(page, "view set dock bottom")
        wait_pane_parent(page, "main")
        expect(page.locator("#side section.pane.dock")).to_have_count(0)
        run_cmd(page, "view set dock auto")
        run_cmd(page, "view set theme fixture_dock_right")
        page.wait_for_function("() => document.documentElement.dataset.dock === 'right'",
                               timeout=5_000)
        wait_pane_parent(page, "pane-dock")
        run_cmd(page, "view set theme console")
        page.wait_for_function("() => document.documentElement.dataset.dock === 'bottom'",
                               timeout=5_000)
        wait_pane_parent(page, "main")
        page.set_viewport_size(NARROW)
        run_cmd(page, "view set dock right")
        page.wait_for_function("() => document.documentElement.dataset.dock === 'right'",
                               timeout=5_000)
        wait_pane_parent(page, "main")
        expect(page.locator("#side section.pane.dock")).to_have_count(0)
    finally:
        run_cmd(page, "view reset")
        page.set_viewport_size(WIDE)
        stop_job(url, secret, job)


def capture_ops(url, secret, op, **kw):
    return http_json(url, secret, "/op", {"op": op, **kw}).get("value")


def clear_captures(url, secret):
    for c in capture_ops(url, secret, "capture_list", signal=None):
        capture_ops(url, secret, "capture_delete", capture=c["id"])


# The windows two_windows writes, ms: long enough for a count, a bracket or the fsk
# fixture's frames (about 0.23 s each). A capture whose content is classified or measured
# for its keying asks for MEASURED_WINDOW_MS, the stage's default.
WINDOW_MS = 1_000
MEASURED_WINDOW_MS = 2_000


def two_windows(url, secret, job, window_ms=WINDOW_MS):
    """graph_put the capture job's burst_capture node to two whole windows of `window_ms`
    (the tone has no bursts, so the defaults would wait out their timeout)."""
    g = capture_ops(url, secret, "graph_get", job=job)
    for n in g["nodes"]:
        if n["kind"] == "burst_capture":
            n["params"].update({"bursts": 2, "whole": True, "window_ms": window_ms})
    http_json(url, secret, "/op", {"op": "graph_put", "job": job, "graph": g})


def scenario_capture_bursts_from_the_box_menu_and_explore_lists_it(page, url, secret):
    clear_captures(url, secret)
    menu = open_menu_on_tone(page, url, secret)
    menu_click(page, "capture")
    expect(page.locator("#transcript .line.note", has_text="fitted capture to").first).to_be_visible(timeout=20000)
    # The menu's job: the running one (job_list keeps earlier scenarios' ended jobs).
    job = next(j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
               if j["kind"] == "capture" and j["state"]["status"] == "running")["id"]
    two_windows(url, secret, job)
    expect(page.locator('#panes .pane-tab[data-pane="explore"]')).to_be_visible(timeout=30000)
    expect(page.locator("#explore tr.capture")).to_have_count(2, timeout=30000)
    # Ended, so no window of it lands in a later scenario.
    wait_until(lambda: job_status(url, secret, job) != "running", 10, "the capture job ended")


def scenario_explore_what_is_this_and_delete(page, url, secret):
    # Self-seeding: its own two windows on the tone, so it passes alone.
    clear_captures(url, secret)
    job = start_job(url, secret, "capture", "tone", 100_001_000, 6_000)
    # Classified below (a carrier).
    two_windows(url, secret, job, MEASURED_WINDOW_MS)
    wait_until(lambda: len(capture_ops(url, secret, "capture_list", signal=None)) == 2,
               30, "two captures")
    login(page, url, secret)
    tab = page.locator('#panes .pane-tab[data-pane="explore"]')
    expect(tab).to_be_visible(timeout=20000)
    # Captures written before this load never take the pane by themselves (spec 5.7: only
    # a capture that appears while the page runs selects it, once).
    page.wait_for_timeout(2500)
    assert view_value(page, "pane") != "pane explore", view_value(page, "pane")
    tab.click()
    expect(page.locator("#explore tr.capture")).to_have_count(2, timeout=20000)
    row = '#explore tr.capture >> nth=0 >> '
    page.click(row + 'button[data-action="classify"]')
    expect(page.locator("#transcript .line.note", has_text="carrier").first).to_be_visible(timeout=20000)
    page.click(row + 'button[data-action="delete"]')
    expect(page.locator(row + 'button[data-action="delete"]')).to_have_text("sure?")
    page.click(row + 'button[data-action="delete"]')
    expect(page.locator("#explore tr.capture")).to_have_count(1)
    # The stored pane survives a reload with captures present.
    run_cmd(page, "view set pane none")
    page.reload()
    expect(tab).to_be_visible(timeout=20000)
    page.wait_for_timeout(2500)
    assert view_value(page, "pane") == "pane none", view_value(page, "pane")
    clear_captures(url, secret)


def scenario_packet_capture(page, url, secret):
    # An APRS decoder's menu captures its packets: Explore lists the capture as it is
    # written (`recording`, a packet count), its link downloads a pcapng, Stop packet
    # capture ends the recording and Delete removes the file. Self-seeding on the `aprs`
    # source (its packet looping), so it passes alone.
    for j in running_jobs(url, secret, "packets", "aprs"):
        stop_job(url, secret, j["id"])
    wait_until(lambda: not any(c["writing"] for c in capture_ops(url, secret, "packets_list")),
               10, "old recordings ended")
    for c in capture_ops(url, secret, "packets_list"):
        capture_ops(url, secret, "packets_delete", capture=c["id"])
    select_source(page, url, secret, "aprs")
    job = start_job(url, secret, "aprs_decode", "aprs", 144_800_000, 12_500)
    # A job that is not a packet decoder offers neither entry.
    other = start_job(url, secret, "passthrough", "aprs", 144_800_000, 12_500)
    menu = page.locator("#ctx-outline")
    row = '#explore tr.packet-capture'
    try:
        job_row(page, other).locator("button.more").click()
        expect(menu).to_be_visible()
        expect(menu.locator('.ctx-item[data-action="packets"]')).to_have_count(0)
        close_menu(page, "#ctx-outline")
        job_row(page, job).locator("button.more").click()
        expect(menu).to_be_visible()
        item = menu_item(page, "packets", "#ctx-outline")
        expect(item).to_have_text("Capture packets")
        with page.expect_request(is_op("job_attach")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        assert (body["kind"], body["job"]) == ("packets", job), f"attach {body}"
        expect(menu).to_be_hidden()
        tab = page.locator('#panes .pane-tab[data-pane="explore"]')
        expect(tab).to_be_visible(timeout=20_000)
        tab.click()
        # Recording, with at least one packet.
        wait_until(lambda: [c for c in capture_ops(url, secret, "packets_list")
                            if c["writing"] and c["packets"] >= 1], 30, "a packet written")
        page.wait_for_function(
            "() => { const r = document.querySelector('#explore tr.packet-capture');"
            " return !!r && r.children[4].textContent === 'recording'"
            " && parseInt(r.children[3].textContent, 10) >= 1; }", timeout=20_000)
        expect(page.locator(row)).to_have_count(1)
        expect(page.locator(row)).to_contain_text("APRS 144.8000 MHz")
        # Delete is disabled while it records.
        expect(page.locator(row + ' button[data-action="delete"]')).to_be_disabled()
        link = page.locator(row + " a.packets-download")
        expect(link).to_have_attribute("href", re.compile(r"/captures/[^/]+\.pcapng$"))
        href = link.get_attribute("href")
        head = page.evaluate(
            "async ([href, secret]) => {"
            " const r = await fetch(href, {headers: {Authorization: 'Bearer ' + secret}});"
            " if (!r.ok) return 'HTTP ' + r.status;"
            " return Array.from(new Uint8Array(await r.arrayBuffer()).slice(0, 4));"
            " }", [href, secret])
        assert head == [0x0A, 0x0D, 0x0D, 0x0A], f"pcapng header {head}"
        # The link saves the file (a click is fetched with the bearer).
        with page.expect_download() as dl:
            link.click()
        assert dl.value.suggested_filename.endswith(".pcapng"), dl.value.suggested_filename
        # The same menu entry now stops the capture.
        job_row(page, job).locator("button.more").click()
        item = menu_item(page, "packets", "#ctx-outline")
        expect(item).to_have_text("Stop packet capture")
        with page.expect_request(is_op("job_stop")) as req:
            item.click()
        assert json.loads(req.value.post_data)["job"] != job
        expect(page.locator(row)).not_to_contain_text("recording", timeout=20_000)
        button = page.locator(row + ' button[data-action="delete"]')
        expect(button).to_be_enabled()
        button.click()
        expect(button).to_have_text("sure?")
        button.click()
        expect(page.locator(row)).to_have_count(0, timeout=20_000)
        assert capture_ops(url, secret, "packets_list") == []
    finally:
        for j in running_jobs(url, secret, "packets", "aprs"):
            stop_job(url, secret, j["id"])
        stop_job(url, secret, other)
        stop_job(url, secret, job)
        wait_until(lambda: not any(c["writing"] for c in capture_ops(url, secret, "packets_list")),
                   10, "recording ended")
        for c in capture_ops(url, secret, "packets_list"):
            capture_ops(url, secret, "packets_delete", capture=c["id"])


def artefacts_ops(url, secret, op, **kw):
    try:
        r = http_json(url, secret, "/op", {"op": op, **kw})
    except urllib.error.HTTPError as e:
        raise AssertionError(f"{op} {kw}: {e.read().decode()}") from None
    return r.get("value")


def clean_artefacts(url, secret):
    for a in artefacts_ops(url, secret, "artefacts_list"):
        artefacts_ops(url, secret, "artefacts_delete", artefact=a["id"])


def stop_fake_pictures_jobs(url, secret):
    for j in running_jobs(url, secret, "fake_pictures", "tone"):
        stop_job(url, secret, j["id"])


# A whole PNG of `width` by `height` pixels of one colour, as the suite's
# `fake_artefacts` writes it (its `page` mode): the same bytes, no library beyond
# the interpreter's own.
def fake_png(width, height, rgb):
    def chunk(tag, body):
        return (struct.pack(">I", len(body)) + tag + body
                + struct.pack(">I", zlib.crc32(tag + body) & 0xFFFFFFFF))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    scan = b"".join(b"\x00" + bytes(rgb) * width for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr)
            + chunk(b"IDAT", zlib.compress(scan, 9)) + chunk(b"IEND", b""))


def scenario_artefacts_are_listed_and_downloaded(page, url, secret):
    # The `fake_pictures` row's program writes whole PNGs under a subdirectory of
    # its run's output directory, which the artefact sweep stores (ui.rs
    # `fake_pictures`): Explore lists each with a thumbnail, the row shows the
    # record's `file` whole (its directory prefix with it), the link downloads its
    # bytes under the file's own last part, and Delete removes it. The pane opens
    # while the job runs, then the job stops before the fake writes its second
    # picture. Self-seeding on the `tone` source, so it passes alone.
    stop_fake_pictures_jobs(url, secret)
    clean_artefacts(url, secret)
    select_source(page, url, secret, "tone")
    job = start_job(url, secret, "fake_pictures", "tone", 100_000_000, 40_000)
    try:
        wait_until(lambda: len(artefacts_ops(url, secret, "artefacts_list")) == 1,
                   30, "one stored artefact")
        rec = artefacts_ops(url, secret, "artefacts_list")[0]
        assert rec["file"] == "pic/one.png", rec
        assert rec["mode"] == "fake_pictures", rec
        assert rec["media_type"] == "image/png", rec
        assert rec["bytes"] == len(fake_png(2, 2, (255, 255, 255))), rec
        # The tab appears while the job runs: a job that can store artefacts keeps
        # the pane polling the artefact list, so Explore opens without anything
        # else running (not the page's own spectrum job, which stores none).
        open_explore(page)
        # The one picture this scenario needs is stored: stop the job before the fake
        # writes its second (fifteen seconds after its first), so the row count below
        # stays one however long the pane takes.
        stop_job(url, secret, job)
        row = "#explore tr.artefact"
        expect(page.locator(row)).to_have_count(1, timeout=30_000)
        # The whole path, its directory prefix with it, not just the last part.
        expect(page.locator(row)).to_contain_text("pic/one.png")
        expect(page.locator(row)).to_contain_text("PIC 100.0000 MHz")
        # The thumbnail: the picture fetched with the bearer into a Blob URL the browser decodes.
        page.wait_for_function(
            "() => { const i = document.querySelector('#explore tr.artefact td.thumb img.picture');"
            " return !!i && i.complete && i.naturalWidth === 2; }", timeout=30_000)
        link = page.locator(row + " a.artefact-download")
        expect(link).to_have_attribute("href", re.compile(r"/artefacts/[0-9A-Z]+\.png$"))
        with page.expect_download() as dl:
            link.click()
        assert dl.value.suggested_filename == "one.png", dl.value.suggested_filename
        with open(dl.value.path(), "rb") as h:
            downloaded = h.read()
        assert downloaded == fake_png(2, 2, (255, 255, 255)), f"downloaded {downloaded!r}"
        # Delete is armed like the captures': a first click reads `sure?`, the second deletes.
        button = page.locator(row + ' button[data-action="delete"]')
        button.click()
        expect(button).to_have_text("sure?")
        button.click()
        expect(page.locator(row)).to_have_count(0, timeout=30_000)
        wait_until(lambda: artefacts_ops(url, secret, "artefacts_list") == [], 30, "no artefact")
    finally:
        stop_job(url, secret, job)
        stop_fake_pictures_jobs(url, secret)
        clean_artefacts(url, secret)


def scenario_a_jobs_pane_shows_its_newest_picture(page, url, secret):
    # A job that stores artefacts shows its newest picture in its Jobs pane row, drawn
    # from a Blob URL fetched with the bearer. The `fake_pictures` program writes a
    # second picture fifteen seconds after the first (ui.rs `fake_pictures`), so the
    # pane's picture changes when the second is stored. Explore is never opened: the
    # job itself keeps the artefact list polled. Self-seeding on the `tone` source, so
    # it passes alone.
    stop_fake_pictures_jobs(url, secret)
    clean_artefacts(url, secret)
    select_source(page, url, secret, "tone")
    job = start_job(url, secret, "fake_pictures", "tone", 100_000_000, 40_000)
    try:
        wait_until(lambda: len(artefacts_ops(url, secret, "artefacts_list")) == 1,
                   30, "one stored artefact")
        page.wait_for_function(
            """(id) => {
                  const i = document.querySelector(`#jobs .job[data-id="${id}"] img.picture`);
                  return !!i && i.complete && i.naturalWidth === 2;
                }""", arg=job, timeout=30_000)
        img = page.locator(f'#jobs .job[data-id="{job}"] img.picture')
        expect(img).to_be_visible()
        expect(img).to_have_attribute("title", "pic/one.png")
        # The second picture stored: the row now shows it.
        page.wait_for_function(
            """(id) => {
                  const i = document.querySelector(`#jobs .job[data-id="${id}"] img.picture`);
                  return !!i && i.complete && i.naturalWidth === 4;
                }""", arg=job, timeout=40_000)
        expect(img).to_have_attribute("title", "pic/two.png")
    finally:
        stop_job(url, secret, job)
        stop_fake_pictures_jobs(url, secret)
        clean_artefacts(url, secret)


def scenario_handler_named_on_job_row(page, url, secret):
    # `aprs_decode` has two handlers the scenario runs on the suite's node: its own
    # (`builtin`) and `alt`, a handler file running fake_lines with no packet output (ui.rs
    # `fake_handlers`). The node also lists the embedded handler files, so the two are
    # asserted present rather than the list's whole. A job of each on `aprs`: each row names
    # the handler it runs, and only the built-in job's menu offers Capture packets, though the
    # mode's `outputs` (the union) list `packet` for both.
    modes = http_json(url, secret, "/op", {"op": "modes_list", "family": None,
                                           "state": None})["value"]["modes"]
    aprs = next(m for m in modes if m["id"] == "aprs_decode")
    handlers = {h["id"]: h for h in aprs["handlers"]}
    assert "alt" in handlers and "builtin" in handlers, aprs["handlers"]
    assert "packet" in aprs["outputs"], aprs["outputs"]
    assert "packet" not in handlers["alt"]["outputs"], handlers["alt"]
    select_source(page, url, secret, "aprs")
    jobs = {}
    menu = page.locator("#ctx-outline")
    try:
        for h in ("builtin", "alt"):
            jobs[h] = http_json(url, secret, "/op", {
                "op": "job_start", "kind": "aprs_decode", "source": "aprs",
                "center_hz": 144_800_000, "bandwidth_hz": 12_500, "deviation_hz": None,
                "sideband": None, "elastic": False, "replace": [], "handler": h})["value"]
        for h, job in jobs.items():
            tag = job_row(page, job).locator(".kind .tag.handler")
            expect(tag).to_have_text(handlers[h]["name"], timeout=15_000)
            expect(job_row(page, job)).to_contain_text(handlers[h]["name"])
        # The built-in job first: its menu offers the capture once modes_list is read, so
        # the alt job's menu below is drawn from the same rows.
        job_row(page, jobs["builtin"]).locator("button.more").click()
        expect(menu_item(page, "packets", "#ctx-outline")).to_have_text("Capture packets")
        close_menu(page, "#ctx-outline")
        job_row(page, jobs["alt"]).locator("button.more").click()
        expect(menu).to_be_visible()
        expect(menu.locator('.ctx-item[data-action="stop"]')).to_have_count(1)
        expect(menu.locator('.ctx-item[data-action="packets"]')).to_have_count(0)
        close_menu(page, "#ctx-outline")
    finally:
        for job in jobs.values():
            stop_job(url, secret, job)


def start_aprs(url, secret, handler=None):
    """An `aprs_decode` job on the `aprs` source (by `handler`, or the policy's pick); its id."""
    body = {"op": "job_start", "kind": "aprs_decode", "source": "aprs",
            "center_hz": 144_800_000, "bandwidth_hz": 12_500, "deviation_hz": None,
            "sideband": None, "elastic": False, "replace": []}
    if handler:
        body["handler"] = handler
    return http_json(url, secret, "/op", body)["value"]


def stop_aprs(url, secret):
    """Every running aprs_decode and packets job on `aprs`, stopped, and its captures deleted."""
    for kind in ("packets", "aprs_decode"):
        for j in running_jobs(url, secret, kind, "aprs"):
            stop_job(url, secret, j["id"])
    wait_until(lambda: not any(c["writing"] for c in capture_ops(url, secret, "packets_list")),
               10, "recordings ended")
    for c in capture_ops(url, secret, "packets_list"):
        capture_ops(url, secret, "packets_delete", capture=c["id"])


def record_ops(page):
    """The bodies of the page's POST /op, appended to the returned list as they are sent."""
    sent = []

    def on_request(r):
        if r.method == "POST" and r.url.endswith("/op"):
            try:
                sent.append(json.loads(r.post_data or ""))
            except ValueError:
                pass

    page.on("request", on_request)
    return sent


def first_level(page):
    return page.evaluate(FIRST_LEVEL_JS, page.locator("#ctx-outline").element_handle())


def sendto_panel_labels(page):
    """The labels of the open job menu's Send to panel."""
    return page.evaluate("""() => [...document.querySelectorAll(
        '#ctx-outline .ctx-sub[data-for="send_to"] .ctx-item')].map((e) => e.textContent)""")


def scenario_send_to_starts_a_sibling_from_the_job_menu(page, url, secret):
    # A built-in APRS job's menu has a Send to group between Next and Stop listing the handler
    # the group does not run (`alt`, not `built-in`); choosing it sends a job_start beside the
    # job. With both handlers running, neither job's menu offers Send to.
    stop_aprs(url, secret)
    select_source(page, url, secret, "aprs")
    first = start_aprs(url, secret, "builtin")
    menu = page.locator("#ctx-outline")
    try:
        job_row(page, first).locator("button.more").click()
        expect(menu).to_be_visible()
        wait_until(lambda: "send_to" in first_level(page), 10, "the Send to group")
        level = first_level(page)
        assert level.index("group:next") < level.index("send_to") < level.index("stop"), level
        menu_click(page, "send_to", "#ctx-outline")
        assert sendto_panel_labels(page) == ["Alt lines (UI tests)"], sendto_panel_labels(page)
        with page.expect_request(is_op("job_start")) as req:
            menu.locator('.ctx-sub[data-for="send_to"] .ctx-item', has_text="Alt lines").click()
        body = json.loads(req.value.post_data)
        assert body["beside"] == first and body["handler"] == "alt", body
        wait_until(lambda: len(running_jobs(url, secret, "aprs_decode", "aprs")) == 2, 15,
                   "two aprs_decode jobs")
        sib = next(j["id"] for j in running_jobs(url, secret, "aprs_decode", "aprs")
                   if j["id"] != first)
        for job in (first, sib):
            close_menu(page, "#ctx-outline")
            job_row(page, job).locator("button.more").click()
            expect(menu).to_be_visible()
            expect(menu.locator('.ctx-item[data-action="stop"]')).to_have_count(1)
            assert "send_to" not in first_level(page), first_level(page)
    finally:
        close_menu(page, "#ctx-outline")
        stop_aprs(url, secret)


def scenario_send_to_shows_an_unavailable_handler_greyed(page, url, secret):
    # A handler the mode lists as not ready is drawn disabled in Send to with its reason as the
    # title, and a click sends nothing. No handler of the suite's node is unavailable (ADS-B
    # runs on 2.4 MHz, which no source here serves), so modes_list is answered with `alt`
    # marked unavailable.
    reason = "alt program is not installed (UI test)"

    def route(r):
        body = r.request.post_data or ""
        if '"modes_list"' not in body:
            return r.continue_()
        resp = r.fetch()
        data = resp.json()
        for m in data["value"]["modes"]:
            for h in m.get("handlers", []):
                if m["id"] == "aprs_decode" and h["id"] == "alt":
                    h["state"] = "unavailable"
                    h["reason"] = reason
        return r.fulfill(response=resp, json=data)

    stop_aprs(url, secret)
    page.route("**/op", route)
    try:
        select_source(page, url, secret, "aprs")
        job = start_aprs(url, secret, "builtin")
        sent = record_ops(page)
        menu = page.locator("#ctx-outline")
        job_row(page, job).locator("button.more").click()
        expect(menu).to_be_visible()
        wait_until(lambda: "send_to" in first_level(page), 10, "the Send to group")
        menu_click(page, "send_to", "#ctx-outline")
        item = menu.locator('.ctx-sub[data-for="send_to"] .ctx-item[data-mode="alt"]')
        expect(item).to_have_attribute("aria-disabled", "true")
        expect(item).to_have_attribute("title", reason)
        item.click(force=True)
        page.wait_for_timeout(500)
        assert not [b for b in sent if b.get("op") == "job_start"], sent
        assert len(running_jobs(url, secret, "aprs_decode", "aprs")) == 1
    finally:
        page.unroute("**/op", route)
        stop_aprs(url, secret)


def scenario_capture_packets_via_another_handler(page, url, secret):
    # An `alt` job gives no packets: its menu reads Capture packets via built-in, which starts
    # the built-in handler beside it (needs packet) and attaches the capture to that job. The
    # alt job's menu then follows that member's capture: Stop packet capture via built-in
    # stops the capture and starts nothing.
    stop_aprs(url, secret)
    select_source(page, url, secret, "aprs")
    alt = start_aprs(url, secret, "alt")
    menu = page.locator("#ctx-outline")
    try:
        sent = record_ops(page)
        job_row(page, alt).locator("button.more").click()
        item = menu_item(page, "packets", "#ctx-outline")
        expect(item).to_have_text("Capture packets via built-in")
        item.click()
        # Requests reach `sent` while the page is driven: pump it between looks.
        wait_until(lambda: page.wait_for_timeout(100) or any(b.get("op") == "job_attach" for b in sent),
                   15, "the attach")
        start = next(b for b in sent if b.get("op") == "job_start")
        assert start["beside"] == alt and start["handler"] == "builtin", start
        assert start["needs"] == ["packet"], start
        sib = next(j["id"] for j in running_jobs(url, secret, "aprs_decode", "aprs")
                   if j["id"] != alt)
        attach = next(b for b in sent if b.get("op") == "job_attach")
        assert (attach["kind"], attach["job"]) == ("packets", sib), attach
        wait_until(lambda: running_jobs(url, secret, "packets", "aprs"), 15, "a packets job")
        capture = running_jobs(url, secret, "packets", "aprs")[0]["id"]
        sent.clear()
        job_row(page, alt).locator("button.more").click()
        item = menu_item(page, "packets", "#ctx-outline")
        expect(item).to_have_text("Stop packet capture via built-in")
        with page.expect_request(is_op("job_stop")) as req:
            item.click()
        assert json.loads(req.value.post_data)["job"] == capture
        wait_until(lambda: not running_jobs(url, secret, "packets", "aprs"), 15, "capture stopped")
        page.wait_for_timeout(500)
        assert not [b for b in sent if b.get("op") == "job_start"], sent
        # Capture is offered again, attached to the member without starting a job.
        job_row(page, alt).locator("button.more").click()
        expect(menu_item(page, "packets", "#ctx-outline")).to_have_text(
            "Capture packets via built-in")
    finally:
        close_menu(page, "#ctx-outline")
        stop_aprs(url, secret)


def scenario_decode_menu_lists_a_modes_handlers(page, url, secret):
    # The APRS Decode entry opens a panel: the policy's pick (policy) first, then each ready
    # handler. The first sends no handler key; the third sends `alt`.
    stop_aprs(url, secret)
    select_source(page, url, secret, "aprs")
    wait_span(page, MENU_SPAN_S)
    drag_menu(page, 0.25, 0.75)
    try:
        wait_until(lambda: menu_side(page, "aprs_decode") == "near", 5.0, "APRS near")
        menu_item(page, "aprs_decode").click()
        labels = page.evaluate("""() => [...document.querySelectorAll(
            '#ctx .ctx-sub[data-for="aprs_decode"] .ctx-item')].map((e) => e.textContent)""")
        assert labels == ["built-in (policy)", "built-in", "Alt lines (UI tests)"], labels
        panel = page.locator('#ctx .ctx-sub[data-for="aprs_decode"]')
        with page.expect_request(is_op("job_start")) as req:
            panel.locator('.ctx-item[data-mode="alt"]').click()
        body = json.loads(req.value.post_data)
        assert body["kind"] == "aprs_decode" and body["handler"] == "alt", body
        wait_until(lambda: running_jobs(url, secret, "aprs_decode", "aprs"), 15, "the alt job")
        stop_aprs(url, secret)
        # The stopped job's outline leaves the waterfall (only the page's own spectrum job is
        # left drawn) before the next drag: a press on it would retune the stopped job.
        wait_until(lambda: outlines(page).count() <= 1, 15, "the stopped job's outline gone")
        wait_span(page, MENU_SPAN_S)
        drag_menu(page, 0.25, 0.75)
        menu_item(page, "aprs_decode").click()
        with page.expect_request(is_op("job_start")) as req:
            page.locator('#ctx .ctx-sub[data-for="aprs_decode"] .ctx-item[data-mode="policy"]').click()
        body = json.loads(req.value.post_data)
        assert "handler" not in body, body
    finally:
        stop_aprs(url, secret)


def scenario_fake_pair_has_three_ready_handlers(page, url, secret):
    # Plan 43's fixture (ui.rs `fake_modes`, `fake_handlers`): `fake_pair` runs by its own
    # program, by `alt` (the same subject, other fields) and by `quiet` (never prints).
    modes = http_json(url, secret, "/op", {"op": "modes_list", "family": None,
                                           "state": None})["value"]["modes"]
    pair = next(m for m in modes if m["id"] == "fake_pair")
    assert [h["id"] for h in pair["handlers"]] == ["fake_lines", "alt", "quiet"], pair["handlers"]
    for h in pair["handlers"]:
        assert h["state"] == "ready", h
    assert pair["state"] == "ready", pair


def start_pair_siblings(page, url, secret):
    """`fake_pair` by its own handler, its row's fields waited for, then `alt` beside it (plan
    43): (own job id, sibling job id). The own handler takes slot 1 by being heard first."""
    own = start_subject_job(page, url, secret, "fake_pair")
    open_subjects(page)
    expect(subject_row(page, "PAIR1").locator('td[data-col="own_only"]')).to_have_text(
        "x", timeout=15_000)
    sib = http_json(url, secret, "/op", {
        "op": "job_start", "kind": "fake_pair", "source": "tone", "center_hz": 100_000_000,
        "bandwidth_hz": 40_000, "deviation_hz": None, "sideband": None, "elastic": False,
        "replace": [], "handler": "alt", "beside": own})["value"]
    return own, sib


def sibling_by(url, secret, own, handler, kind="fake_pair", source="tone", centre=100_000_000,
               bandwidth_hz=40_000):
    """A sibling of job `own` run by `handler` (plan 43): its job id."""
    return http_json(url, secret, "/op", {
        "op": "job_start", "kind": kind, "source": source, "center_hz": centre,
        "bandwidth_hz": bandwidth_hz, "deviation_hz": None, "sideband": None, "elastic": False,
        "replace": [], "handler": handler, "beside": own})["value"]


def scenario_siblings_fold_as_one_group_in_the_job_list(page, url, secret):
    select_source(page, url, secret, "tone")
    own, sib = start_pair_siblings(page, url, secret)
    try:
        group = page.locator('#jobs details.job-group[data-kind="siblings"]')
        expect(group).to_have_count(1, timeout=10_000)
        assert group.get_attribute("data-plan") == own, group.get_attribute("data-plan")
        first = group.locator(f'> summary .job[data-id="{own}"]')
        expect(first).to_have_count(1)
        expect(group.locator(f'> summary .job[data-id="{sib}"]')).to_have_count(0)
        second = group.locator(f'> .job[data-id="{sib}"]')
        expect(second).to_have_count(1)
        expect(page.locator(f'#jobs .job[data-id="{own}"]')).to_have_count(1)
        expect(page.locator(f'#jobs .job[data-id="{sib}"]')).to_have_count(1)
        expect(first.locator(".kind .tag.handler")).to_have_count(1)
        expect(second.locator(".kind .tag.handler")).to_have_text("Alt lines (UI tests)")
        for row in (first, second):
            expect(row.locator(".rate")).to_have_text(re.compile(r"^[1-9]\d*/min$"), timeout=15_000)
            expect(row.locator(".heard")).to_have_text("1 pairs", timeout=15_000)
        assert first.locator(".rate").get_attribute("title") == "events in the last 60 s"
        stop_job(url, secret, own)
        expect(group).to_have_count(0, timeout=10_000)
        row = page.locator(f'#jobs > .job[data-id="{sib}"]')
        expect(row).to_have_count(1, timeout=10_000)
        expect(row.locator(".kind .tag.handler")).to_have_text("Alt lines (UI tests)")
    finally:
        stop_job(url, secret, sib)
        stop_job(url, secret, own)


def scenario_a_silent_sibling_shows_zero(page, url, secret):
    select_source(page, url, secret, "tone")
    own = start_subject_job(page, url, secret, "fake_pair")
    sib = sibling_by(url, secret, own, "quiet")
    try:
        first = page.locator(f'#jobs details.job-group[data-kind="siblings"] > summary '
                             f'.job[data-id="{own}"]')
        expect(first.locator(".rate")).to_have_text(re.compile(r"^[1-9]\d*/min$"), timeout=15_000)
        quiet = page.locator(f'#jobs details.job-group[data-kind="siblings"] > .job[data-id="{sib}"]')
        expect(quiet.locator(".rate")).to_have_text("0/min", timeout=15_000)
        expect(quiet.locator(".heard")).to_have_text("0 pairs", timeout=15_000)
        expect(first.locator(".heard")).to_have_text("1 pairs", timeout=15_000)
    finally:
        stop_job(url, secret, sib)
        stop_job(url, secret, own)


def scenario_a_sibling_ribbon_names_its_handler(page, url, secret):
    select_source(page, url, secret, "aprs")
    names = lambda: page.evaluate(
        "() => [...document.querySelectorAll('#waterfall .ov-ribbon')]"
        ".map((r) => `${r.textContent}\\n${r.title}`)")
    lone = start_job(url, secret, "aprs_decode", "aprs", 144_800_000, 12_500)
    sib = None
    try:
        wait_until(lambda: any("VK3ABC" in t for t in names()), 20.0, "the lone job's ribbon")
        modes = http_json(url, secret, "/op", {"op": "modes_list", "family": None,
                                               "state": None})["value"]["modes"]
        aprs = next(m for m in modes if m["id"] == "aprs_decode")
        for h in aprs["handlers"]:
            assert not any(h["name"] in t for t in names()), (h["name"], names())
        sib = sibling_by(url, secret, lone, "alt", kind="aprs_decode", source="aprs",
                         centre=144_800_000, bandwidth_hz=12_500)
        wait_until(lambda: any("Alt lines (UI tests)" in t for t in names()), 30.0,
                   "the sibling's ribbon names its handler")
    finally:
        if sib:
            stop_job(url, secret, sib)
        stop_job(url, secret, lone)


def scenario_the_event_rate_ring_stays_inside_its_window(page, url, secret):
    # An ungrouped job's event times are pruned as they come, not only when its rate is read.
    select_source(page, url, secret, "tone")
    r = page.evaluate(
        """() => {
          const ov = window.zetaTest.overlays;
          const job = {id: "ringtest", kind: "x", source: ov.sourceId, state: {status: "running"},
                       tuning: {center_hz: 100000000, bandwidth_hz: 12500}};
          const real = performance.now.bind(performance);
          let t = real();
          performance.now = () => t;
          try {
            const t0 = t;
            for (let i = 0; i < 3000; i++) {
              t = t0 + i * 100; // 300 s of events, ten a second
              ov.render(job, {protocol: "x", summary: "e" + i});
            }
            const held = ov.eventTimes.get("ringtest").length;
            const rate = ov.rateOf("ringtest");
            t += 120000; // silent for two minutes: counts down to nothing
            return {held, rate, later: ov.rateOf("ringtest")};
          } finally {
            performance.now = real;
            ov.forget("ringtest");
          }
        }""")
    assert r["held"] <= 601 and r["rate"] == r["held"] and r["later"] == 0, r


def scenario_a_sibling_fold_nests_inside_a_watch_fold(page, url, secret):
    # In-page (a live watch is costly): a watch keeps decoder D, a sibling S was sent from it
    # (node semantics: D.group = S.group = D). The pair folds as siblings inside the watch's.
    login(page, url, secret)
    r = page.evaluate(
        """async () => {
          const { startJobs } = await import('./agent.js');
          const run = {status: "running"};
          const W = "W0123456", D = "D0123456", S = "S0123456";
          const tune = {center_hz: 148637500, bandwidth_hz: 12500};
          const jobs = [
            {id: W, kind: "watch", source: "tone", state: run, created_ns: 1,
             context: {watch: {decoding: [{job: D, mode: "m"}]}}},
            {id: D, kind: "m", source: "tone", state: run, group: D, created_ns: 2, tuning: tune},
            {id: S, kind: "m", source: "tone", state: run, group: D, created_ns: 3, tuning: tune},
          ];
          const api = {op: async (o) => o.op === "job_list" ? {value: jobs}
                                       : o.op === "set_list" ? {value: []} : {value: null}};
          const el = document.createElement("div");
          document.body.append(el);
          const h = startJobs(api, el, {note() {}, op() {}}, {});
          await h.refresh();
          const w = el.querySelector('details[data-kind="watch"]');
          const sib = w && w.querySelector(':scope > details[data-kind="siblings"]');
          const out = {
            top: [...el.children].map((c) => c.tagName + (c.dataset.kind || "")),
            sib: !!sib, plan: sib && sib.dataset.plan,
            summary: sib && [...sib.querySelectorAll(':scope > summary .job')].map((j) => j.dataset.id),
            under: sib && [...sib.querySelectorAll(':scope > .job')].map((j) => j.dataset.id),
            watchRow: w && !!w.querySelector(':scope > summary > .job[data-id="' + W + '"]'),
            count: ["W0123456", D, S].map((id) => el.querySelectorAll('.job[data-id="' + id + '"]').length),
          };
          h.close();
          el.remove();
          return out;
        }""")
    assert r["sib"] and r["plan"] == "D0123456", r
    assert r["summary"] == ["D0123456"] and r["under"] == ["S0123456"], r
    assert r["watchRow"] and r["count"] == [1, 1, 1], r
    assert r["top"] == ["DETAILSwatch"], r


def scenario_sibling_fields_are_marked_in_the_table(page, url, secret):
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    own, sib = start_pair_siblings(page, url, secret)
    try:
        sec = page.locator("#subjects section.subject-job")
        expect(sec).to_have_count(1)
        row = subject_row(page, "PAIR1")
        expect(row).to_have_count(1)
        cell = lambda col: row.locator(f'td[data-col="{col}"]')
        expect(cell("alt_only")).to_have_text("y", timeout=15_000)
        expect(cell("own_only")).to_have_class(re.compile(r"\bmark-1\b"))
        assert "only" in cell("own_only").get_attribute("title")
        expect(cell("alt_only")).to_have_class(re.compile(r"\bmark-2\b"))
        expect(cell("name")).to_have_class(re.compile(r"\bmark-differs\b"))
        title = cell("name").get_attribute("title")
        assert "Alpha" in title and "Alfa" in title, title
        assert not re.search(r"\bmark-", cell("level").get_attribute("class") or "")
        legend = sec.locator("p.subject-legend")
        expect(legend).to_have_count(1)
        chips = legend.locator(".chip")
        expect(chips).to_have_count(3)
        assert chips.nth(0).text_content() != chips.nth(1).text_content()
        expect(chips.nth(0)).to_have_class(re.compile(r"\bmark-1\b"))
        expect(chips.nth(1)).to_have_class(re.compile(r"\bmark-2\b"))
        expect(chips.nth(2)).to_have_class(re.compile(r"\bmark-differs\b"))
        expect(chips.nth(2)).to_have_text("differs")
        assert "subject-legend" in sec.evaluate("e => e.querySelector('h3').nextElementSibling.className")
        assert cell("level").get_attribute("title") == cell("level").text_content()
        colour = lambda loc: loc.evaluate("e => getComputedStyle(e).color")
        assert colour(cell("own_only")) != colour(cell("level")), "a mark must show"
        assert not errors, f"console errors: {errors}"
    finally:
        stop_job(url, secret, sib)
        stop_job(url, secret, own)


def scenario_a_watch_section_marks_its_subjects(page, url, secret):
    # In-page (a live watch fixture is costly): a watch keeps decoder D (the row's own
    # handler) and a sibling S sent from it, heard on the same subject. As the node writes
    # them, both records' `group` is D; the store resolves it to the watch while the watch
    # runs (plan 43 R5), so the watch's section marks and has a legend like a job's.
    login(page, url, secret)
    r = page.evaluate(
        """async () => {
          const { mountSubjects, mountSubjectsPane } = await import('./subjects.js');
          const handlers = [{id: "builtin", name: "built-in"}, {id: "alt", name: "Alt"}];
          const row = {
            protocol: "m",
            event: {summary: "{id} {name?}"},
            subject: {key: "id", name: "pairs", waterfall: "summary", heading: null,
                      label: null,
                      columns: [{field: "name", label: "Name", unit: null},
                                {field: "own_only", label: "Own", unit: null},
                                {field: "alt_only", label: "Alt", unit: null},
                                {field: "level", label: "Level", unit: null}]},
          };
          const api = {op: async (o) => o.op === "modes_list"
            ? {value: {modes: [{id: "m"}]}}
            : {value: {mode: {row, handlers}}}};
          const view = {get: (k) => (k === "subject_dim_s" ? 60 : 300), onChange() {}};
          const store = mountSubjects(api, view);
          await store.lookup(["m"]);
          const run = {status: "running"};
          const W = "W0123456";
          const watch = {id: W, kind: "watch", source: "tone", state: run,
                         context: {watch: {decoding: [{job: "D", mode: "m"}]}}};
          const d = {id: "D", kind: "m", source: "tone", handler: "builtin", group: "D",
                     state: run, tuning: {center_hz: 148637500, bandwidth_hz: 12500}};
          const sib = {id: "S", kind: "m", source: "tone", handler: "alt", group: "D", state: run,
                       tuning: {center_hz: 148637500, bandwidth_hz: 12500}};
          const jobs = [watch, d, sib];
          store.sync(jobs);
          const el = document.createElement("div");
          document.body.append(el);
          const pane = mountSubjectsPane(el, store, view, {jobs: () => jobs});
          const tell = (job, f) => store.event(job, {id: "K", protocol: "m", ...f});
          tell(d, {name: "Alpha", own_only: "x", level: 1, handler: "builtin", summary: "K"});
          pane.render();
          const lone = {legend: el.querySelectorAll(".subject-legend").length,
                        marks: el.querySelectorAll('[class*="mark-"]').length};
          tell(sib, {name: "Alfa", alt_only: "y", level: 2, handler: "alt", summary: "K"});
          pane.render();
          const sec = el.querySelector(`section.subject-job[data-job="${W}"]`);
          const td = (c) => sec.querySelector(`tr.subject[data-key="K"] td[data-col="${c}"]`);
          const out = {
            lone, sections: el.querySelectorAll("section").length,
            legend: sec.querySelectorAll(".subject-legend .chip").length,
            afterH3: sec.querySelector("h3").nextElementSibling.className,
            own: td("own_only").className, alt: td("alt_only").className,
            name: td("name").className, nameTitle: td("name").title,
            level: td("level").className, levelTitle: td("level").title,
          };
          pane.destroy();
          el.remove();
          store.destroy();
          return out;
        }""")
    assert r["lone"] == {"legend": 0, "marks": 0}, r
    assert r["sections"] == 1, r
    assert r["legend"] == 3 and r["afterH3"] == "subject-legend", r
    assert r["own"] == "mark-1" and r["alt"] == "mark-2", r
    assert r["name"] == "mark-differs" and "Alpha" in r["nameTitle"] and "Alfa" in r["nameTitle"], r
    assert r["level"] == "" and r["levelTitle"] == "2", r


def scenario_marks_stay_when_a_member_stops(page, url, secret):
    select_source(page, url, secret, "tone")
    own, sib = start_pair_siblings(page, url, secret)
    try:
        row = subject_row(page, "PAIR1")
        expect(row.locator('td[data-col="alt_only"]')).to_have_text("y", timeout=15_000)
        stop_job(url, secret, own)
        expect(row).to_have_count(1)
        page.wait_for_timeout(1_500)
        expect(row).to_have_count(1)
        expect(row.locator('td[data-col="own_only"]')).to_have_class(re.compile(r"\bmark-1\b"))
        expect(row.locator('td[data-col="alt_only"]')).to_have_class(re.compile(r"\bmark-2\b"))
        expect(page.locator("#subjects .subject-legend .chip")).to_have_count(3)
        stop_job(url, secret, sib)
        expect(row).to_have_count(0, timeout=15_000)
    finally:
        stop_job(url, secret, sib)
        stop_job(url, secret, own)


def scenario_a_lone_decoder_draws_no_marks(page, url, secret):
    select_source(page, url, secret, "tone")
    job = start_subject_job(page, url, secret, "fake_pair")
    try:
        open_subjects(page)
        cell = subject_row(page, "PAIR1").locator('td[data-col="own_only"]')
        expect(cell).to_have_text("x", timeout=15_000)
        expect(page.locator('#subjects [class*="mark-"]')).to_have_count(0)
        expect(page.locator("#subjects .subject-legend")).to_have_count(0)
        assert cell.get_attribute("title") == "x", cell.get_attribute("title")
    finally:
        stop_job(url, secret, job)


def scenario_map_popup_marks_its_values(page, url, secret):
    page.route(TILE_HOSTS, lambda r: r.abort())
    select_source(page, url, secret, "tone")
    run_cmd(page, "view set main map")
    expect(page.locator("#map")).to_be_visible()
    own, sib = start_pair_siblings(page, url, secret)
    try:
        marker = page.locator("#map .map-subject")
        expect(marker).to_have_count(1, timeout=15_000)
        popup = page.locator("#map .leaflet-popup-content")

        def popup_marked():
            marker.click()
            return (popup.locator("span.mark-1").count() > 0
                    and popup.locator("span.mark-differs").count() > 0)

        wait_until(popup_marked, 20, "a popup with marked values")
        assert "only" in popup.locator("span.mark-1").first.get_attribute("title")
    finally:
        run_cmd(page, "view reset")
        stop_job(url, secret, sib)
        stop_job(url, secret, own)


def scenario_theme_pins_a_handler_to_a_slot(page, url, secret):
    select_source(page, url, secret, "tone")
    own, sib = start_pair_siblings(page, url, secret)
    try:
        alt = subject_row(page, "PAIR1").locator('td[data-col="alt_only"]')
        expect(alt).to_have_class(re.compile(r"\bmark-2\b"), timeout=15_000)
        run_cmd(page, "view set theme fixture_handlers")
        expect(page.locator("html")).to_have_attribute("data-theme", "fixture_handlers")
        expect(alt).to_have_class(re.compile(r"\bmark-4\b"), timeout=10_000)
        expect(alt).not_to_have_class(re.compile(r"\bmark-2\b"))
        run_cmd(page, "view set theme console")
        expect(alt).to_have_class(re.compile(r"\bmark-2\b"), timeout=10_000)
    finally:
        run_cmd(page, "view reset")
        stop_job(url, secret, sib)
        stop_job(url, secret, own)


# ---- replays of a stored capture (plan 44) ----------------------------------------------

# A replay's band on each source it is captured from: a mode row that fits it decodes there.
REPLAY_BANDS = {"aprs": (144_800_000, 12_500), "tone": (100_000_000, 40_000)}
# Each window of a replayed set: the fake handlers print only after 2 s of their 48 kHz input
# (ui.rs FAKE_POS_AFTER_BYTES), so a window is longer than that on its own (ruling R4).
REPLAY_WINDOW_MS = 3_000


def replay_set(url, secret, source):
    """A set of two whole REPLAY_WINDOW_MS windows captured on `source` at its REPLAY_BANDS
    band; its captures, newest first."""
    centre, width = REPLAY_BANDS[source]
    return two_captures_of(url, secret, source, centre, width, REPLAY_WINDOW_MS)


def set_first(captures):
    """The id of the first capture (by start time) of a set's `captures`: the capture a replay
    section of that recording is keyed on and titled from (ruling R17)."""
    return min(captures, key=lambda c: (c["start_ns"], c["id"]))["id"]


def decode_capture(url, secret, capture, kind, handler=None, packets=False):
    """`capture_decode` of the capture id `capture` as `kind` (by `handler`, else the
    policy's pick); the replay's job id."""
    return http_json(url, secret, "/op", {"op": "capture_decode", "capture": capture,
                                          "kind": kind, "handler": handler,
                                          "packets": packets})["value"]


def replay_capture(url, secret, source, kind, handler=None, packets=False):
    """A fresh set captured on `source` (replay_set) replayed as `kind`, naming the set's first
    capture: (that capture's id, the replay's job id)."""
    capture = set_first(replay_set(url, secret, source))
    return capture, decode_capture(url, secret, capture, kind, handler, packets)


def replay_section(page, capture):
    return page.locator(f'#subjects section.subject-replay[data-capture="{capture}"]')


def open_replay(page, capture):
    """The Subjects pane shown once a replay's subjects make it eligible; the section of the
    replays of the recording whose first capture is `capture`, waited for."""
    expect(pane_tab(page)).to_be_visible(timeout=30_000)
    open_subjects(page)
    sec = replay_section(page, capture)
    expect(sec).to_have_count(1, timeout=30_000)
    return sec


def map_tracks(page):
    """How many tracks (a job's, or a subject's) the map holds."""
    return page.evaluate("() => import('./app.js').then((m) => m.state.map.tracks.size)")


def scenario_a_replay_lists_its_subjects_as_a_group_of_its_own(page, url, secret):
    # An APRS set replayed as aprs_decode: its station is listed in a section of the capture's
    # own, titled from the capture; it draws no ribbon and no map track.
    clear_captures(url, secret)
    stop_aprs(url, secret)
    errors = page_errors(page)
    select_source(page, url, secret, "aprs")
    capture = set_first(replay_set(url, secret, "aprs"))
    ribbons = page.locator("#waterfall .ov-ribbon")
    before = ribbons.count()
    tracks = map_tracks(page)
    job = decode_capture(url, secret, capture, "aprs_decode")
    try:
        sec = open_replay(page, capture)
        expect(sec.locator('tr.subject[data-key="VK3ABC"]')).to_have_count(1, timeout=10_000)
        expect(sec.locator("h3")).to_have_text(
            re.compile(r"^replay of \d\d:\d\d:\d\d 144\.8000 MHz"), timeout=10_000)
        expect(page.locator("#subjects section.subject-job")).to_have_count(0)
        assert ribbons.count() <= before, (before, ribbons.count())
        expect(page.locator("#waterfall .ov-ribbon", has_text="VK3ABC")).to_have_count(0)
        assert map_tracks(page) == tracks, (tracks, map_tracks(page))
        assert not errors, errors
    finally:
        stop_job(url, secret, job)


def scenario_a_replay_group_outlives_its_job_and_closes_on_its_button(page, url, secret):
    clear_captures(url, secret)
    select_source(page, url, secret, "aprs")
    capture, job = replay_capture(url, secret, "aprs", "aprs_decode")
    try:
        sec = open_replay(page, capture)
        row = sec.locator('tr.subject[data-key="VK3ABC"]')
        expect(row).to_have_count(1, timeout=10_000)
        wait_until(lambda: job_status(url, secret, job) != "running", 30, "the replay ended")
        for _ in range(2):
            page.evaluate("window.zetaTest.poll()")
            page.wait_for_timeout(1_200)
        expect(sec).to_have_count(1)
        expect(row).to_have_count(1)
        sec.locator("button.close").click()
        expect(sec).to_have_count(0, timeout=5_000)
    finally:
        stop_job(url, secret, job)


def scenario_two_handlers_replaying_one_capture_merge_and_mark(page, url, secret):
    # fake_pair's own program and `alt` both print PAIR1 (ui.rs FAKE_PAIR_OWN_LINES and
    # FAKE_PAIR_ALT_LINES), each with a field the other lacks: one row, marked per handler.
    # The two name different captures of one set: one recording, one section, keyed on and
    # titled from the set's first capture (ruling R17).
    clear_captures(url, secret)
    select_source(page, url, secret, "tone")
    modes = http_json(url, secret, "/op", {"op": "modes_list", "family": None,
                                           "state": None})["value"]["modes"]
    names = {h["id"]: h["name"]
             for h in next(m for m in modes if m["id"] == "fake_pair")["handlers"]}
    captures = replay_set(url, secret, "tone")
    capture = set_first(captures)
    other = next(c["id"] for c in captures if c["id"] != capture)
    own = decode_capture(url, secret, capture, "fake_pair", "fake_lines")
    alt = decode_capture(url, secret, other, "fake_pair", "alt")
    menu = page.locator("#ctx-outline")
    try:
        # A replay is no one's sibling (ruling R9): its running row's menu has no Send to,
        # though fake_pair has three ready handlers.
        job_row(page, own).locator("button.more").click()
        expect(menu).to_be_visible()
        wait_until(lambda: "stop" in first_level(page), 10, "the replay's job menu")
        assert job_status(url, secret, own) == "running", "the replay ended before its menu"
        assert "send_to" not in first_level(page), first_level(page)
        expect(menu.locator('.ctx-item[data-action="send_to"]')).to_have_count(0)
        close_menu(page, "#ctx-outline")
        sec = open_replay(page, capture)
        expect(page.locator("#subjects section.subject-replay")).to_have_count(1)
        expect(sec.locator("h3")).to_have_text(
            re.compile(r"^replay of \d\d:\d\d:\d\d 100\.0000 MHz"), timeout=10_000)
        expect(sec.locator("tr.subject")).to_have_count(1, timeout=10_000)
        row = sec.locator('tr.subject[data-key="PAIR1"]')
        expect(row.locator('td[data-col="alt_only"]')).to_have_text("y", timeout=20_000)
        expect(row.locator('td[data-col="own_only"]')).to_have_text("x", timeout=20_000)
        expect(sec.locator(".mark-1").first).to_be_visible()
        expect(sec.locator(".mark-2").first).to_be_visible()
        legend = sec.locator(".subject-legend .chip")
        for h in ("fake_lines", "alt"):
            expect(legend.filter(has_text=names[h])).to_have_count(1)
    finally:
        close_menu(page, "#ctx-outline")
        stop_job(url, secret, alt)
        stop_job(url, secret, own)


def scenario_two_modes_replaying_one_capture_draw_a_table_each(page, url, secret):
    # fake_pair (four columns, PAIR1) and fake_fold (one column, S1 and S2) replayed from one
    # capture (ruling R12): one section, a table per mode under its own header. fake_fold has
    # one ready handler, and its replay's row still names it (ruling R11).
    clear_captures(url, secret)
    errors = page_errors(page)
    select_source(page, url, secret, "tone")
    modes = http_json(url, secret, "/op", {"op": "modes_list", "family": None,
                                           "state": None})["value"]["modes"]
    fold = next(m for m in modes if m["id"] == "fake_fold")
    ready = [h for h in fold["handlers"] if h["state"] == "ready"]
    assert len(ready) == 1, fold["handlers"]
    capture = set_first(replay_set(url, secret, "tone"))
    pair = decode_capture(url, secret, capture, "fake_pair")
    folded = decode_capture(url, secret, capture, "fake_fold")
    try:
        expect(job_row(page, folded).locator(".kind .tag.handler")).to_have_text(ready[0]["name"])
        sec = open_replay(page, capture)
        expect(page.locator("#subjects section.subject-replay")).to_have_count(1)
        tables = sec.locator("table[data-mode]")
        expect(tables).to_have_count(2, timeout=20_000)
        pt = sec.locator('table[data-mode="fake_pair"]')
        ft = sec.locator('table[data-mode="fake_fold"]')
        expect(pt.locator('tr.subject[data-key="PAIR1"]')).to_have_count(1, timeout=10_000)
        expect(ft.locator('tr.subject[data-key="S1"]')).to_have_count(1, timeout=10_000)
        expect(ft.locator('tr.subject[data-key="S2"]')).to_have_count(1)
        expect(ft.locator("tr.subject")).to_have_count(2)
        heads = lambda t: t.locator("thead th").evaluate_all("els => els.map((e) => e.dataset.col)")
        assert "own_only" in heads(pt) and "alt" not in heads(pt), heads(pt)
        assert "alt" in heads(ft) and "own_only" not in heads(ft), heads(ft)
        expect(pt.locator("caption")).to_have_text(re.compile(r"^fake_pair, 1 pairs"))
        expect(ft.locator("caption")).to_have_text(re.compile(r"^fake_fold, 2 sondes"))
        expect(ft.locator('tr.subject[data-key="S2"] td[data-col="alt"]')).not_to_have_text("")
        page.wait_for_timeout(1_500)  # a tick or two of the pane's redraw
        assert not errors, errors
    finally:
        stop_job(url, secret, folded)
        stop_job(url, secret, pair)


def scenario_a_finished_replay_row_shows_its_note(page, url, secret):
    clear_captures(url, secret)
    select_source(page, url, secret, "aprs")
    capture, job = replay_capture(url, secret, "aprs", "aprs_decode")
    try:
        expect(job_row(page, job).locator(".source")).to_have_text("replay")
        # Its handler, always named (ruling R11).
        expect(job_row(page, job).locator(".kind .tag.handler")).to_have_text("built-in")
        wait_until(lambda: job_status(url, secret, job) != "running", 30, "the replay ended")
        expect(job_row(page, job).locator(".state")).to_have_text(
            re.compile(r"^replayed "), timeout=10_000)
        expect(job_row(page, job).locator(".kind .tag.handler")).to_have_text("built-in")
    finally:
        stop_job(url, secret, job)


def scenario_a_replay_is_no_sibling_of_a_live_job(page, url, secret):
    # A live built-in aprs_decode job and an `alt` replay of a capture of its band: the live
    # job's Send to still offers `alt`, and the replay's station (alt prints N0CALL) is in the
    # replay's section only.
    clear_captures(url, secret)
    stop_aprs(url, secret)
    select_source(page, url, secret, "aprs")
    capture = set_first(replay_set(url, secret, "aprs"))
    live = start_aprs(url, secret, "builtin")
    replay = None
    menu = page.locator("#ctx-outline")
    try:
        mine = page.locator(f'#subjects section.subject-job[data-job="{live}"]')
        open_subjects(page)
        expect(mine.locator('tr.subject[data-key="VK3ABC"]')).to_have_count(1, timeout=20_000)
        job_row(page, live).locator("button.more").click()
        wait_until(lambda: "send_to" in first_level(page), 10, "the Send to group")
        menu_click(page, "send_to", "#ctx-outline")
        before = sendto_panel_labels(page)
        close_menu(page, "#ctx-outline")
        replay = decode_capture(url, secret, capture, "aprs_decode", "alt")
        sec = open_replay(page, capture)
        expect(sec.locator('tr.subject[data-key="N0CALL"]')).to_have_count(1, timeout=30_000)
        job_row(page, live).locator("button.more").click()
        expect(menu).to_be_visible()
        wait_until(lambda: "send_to" in first_level(page), 10, "the Send to group")
        menu_click(page, "send_to", "#ctx-outline")
        assert sendto_panel_labels(page) == before, (before, sendto_panel_labels(page))
        expect(mine.locator('tr.subject[data-key="N0CALL"]')).to_have_count(0)
        expect(mine.locator("tr.subject")).to_have_count(1)
    finally:
        close_menu(page, "#ctx-outline")
        if replay:
            stop_job(url, secret, replay)
        stop_aprs(url, secret)


def open_explore(page):
    """Select the Explore tab once it shows, unless it is selected."""
    tab = pane_tab(page, "explore")
    expect(tab).to_be_visible(timeout=20_000)
    if tab.get_attribute("aria-selected") != "true":
        tab.click()
    expect(page.locator("#explore")).to_be_visible()


def capture_send_to(page, capture):
    """Explore shown and the Send to popup of capture `capture`'s row open; the popup."""
    open_explore(page)
    row = page.locator(f'#explore tr.capture[data-id="{capture}"]')
    expect(row).to_have_count(1, timeout=20_000)
    button = row.locator('button[data-act="sendto"]')
    expect(button).to_have_text("Send to ›")
    button.click()
    menu = page.locator("#ctx-outline")
    expect(menu).to_be_visible()
    expect(menu.locator(".ctx-item").first).to_be_visible()
    return menu


def replay_item(menu, mode):
    return menu.locator(f'.ctx-item[data-action="replay"][data-mode="{mode}"]')


def replay_panel(menu, mode):
    """The submenu of mode `mode`'s entry in the open capture popup, opened."""
    replay_item(menu, mode).click()
    panel = menu.locator(f'.ctx-sub[data-for="replay"][data-mode="{mode}"]')
    expect(panel).to_be_visible()
    return panel


def replays_of(url, secret, capture):
    """The job_list records of the replays naming capture `capture`."""
    return [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
            if j.get("replay") == capture]


# The capture popup's first level: [action, mode, label, disabled] of each shown `.ctx-item`
# outside its submenus.
CAPTURE_LEVEL_JS = """(root) => [...root.querySelectorAll('.ctx-item')]
  .filter((e) => !e.closest('.ctx-sub') && e.closest('[hidden]') === null)
  .map((e) => [e.dataset.action, e.dataset.mode ?? null, e.textContent,
               e.getAttribute('aria-disabled') === 'true'])"""


def scenario_explore_send_to_lists_the_modes_that_fit(page, url, secret):
    # A capture of the APRS band: Send to › opens a popup whose first level is every ready
    # mode row that fits the recording (its width at least the row's narrowest, its band in
    # the row's ranges), by name, then one `elsewhere` entry whose submenu holds the others,
    # greyed, each titled with why (spec 2026-11-22 call 16). Escape closes it.
    clear_captures(url, secret)
    stop_aprs(url, secret)
    errors = page_errors(page)
    select_source(page, url, secret, "aprs")
    centre, width = REPLAY_BANDS["aprs"]
    capture = two_captures_of(url, secret, "aprs", centre, width)[0]
    assert (capture["center_hz"], capture["bandwidth_hz"]) == (centre, width), capture
    rows = mode_rows(url, secret)
    # A demodulator row is no decoder: a replay (capture_decode) refuses it, so Send to omits it.
    ready = {i: r for i, r in rows.items() if r["state"] == "ready" and r["role"] != "demodulator"}
    narrow = {i for i, r in ready.items()
              if width < (r["band"].get("min_hz") or r["band"]["bandwidth_hz"])}
    away = {i for i, r in ready.items()
            if i not in narrow and not in_ranges(r, centre - width / 2, centre + width / 2)}
    fit = sorted((r["name"], i) for i, r in ready.items() if i not in narrow | away)
    assert "aprs_decode" in [i for _, i in fit] and "adsb_decode" in narrow, (fit, narrow)
    menu = capture_send_to(page, capture["id"])
    try:
        level = menu.evaluate(CAPTURE_LEVEL_JS)
        replays = [x for x in level if x[0] == "replay"]
        assert [(x[2], x[1]) for x in replays] == fit, (replays, fit)
        assert not any(x[3] for x in replays), replays
        assert level[-1][0] == "replay_elsewhere" and level[-1][2] == "elsewhere", level
        menu.locator('.ctx-item[data-action="replay_elsewhere"]').click()
        panel = menu.locator('.ctx-sub[data-for="replay_elsewhere"]')
        expect(panel).to_be_visible()
        far = panel.locator(".ctx-item")
        assert sorted(far.evaluate_all("els => els.map((e) => e.dataset.mode)")) == \
            sorted(narrow | away), far.all_text_contents()
        for mode in narrow | away:
            item = panel.locator(f'.ctx-item[data-mode="{mode}"]')
            expect(item).to_have_attribute("aria-disabled", "true")
            expect(item).to_have_attribute(
                "title", re.compile("^needs " if mode in narrow else "^works "))
        expect(panel.locator('.ctx-item[data-mode="adsb_decode"]')).to_have_attribute(
            "title", re.compile(r"^needs \d+\.\d kHz, the recording is 12\.5 kHz$"))
        close_menu(page, "#ctx-outline")
        assert not errors, errors
    finally:
        close_menu(page, "#ctx-outline")


def scenario_explore_send_to_replays_through_the_chosen_handler(page, url, secret):
    # APRS has two ready handlers: its entry opens `<pick> (policy)` and each handler; choosing
    # `alt` sends capture_decode for the capture by that handler without packets, notes the
    # replay, and the Subjects pane (the mode has a subject) comes up.
    clear_captures(url, secret)
    stop_aprs(url, secret)
    select_source(page, url, secret, "aprs")
    capture = two_captures_of(url, secret, "aprs", *REPLAY_BANDS["aprs"])[0]["id"]
    menu = capture_send_to(page, capture)
    try:
        panel = replay_panel(menu, "aprs_decode")
        labels = panel.locator(".ctx-item").all_text_contents()
        assert labels[0].endswith(" (policy)"), labels
        alt = panel.locator('.ctx-item[data-handler="alt"]:not([data-packets])')
        expect(alt).to_have_count(1)
        with page.expect_request(is_op("capture_decode")) as req:
            alt.click()
        body = json.loads(req.value.post_data)
        assert body["capture"] == capture and body["kind"] == "aprs_decode", body
        assert body["handler"] == "alt" and body["packets"] is False, body
        expect(menu).to_be_hidden()
        expect(page.locator("#transcript .line.note",
                            has_text="replaying aprs_decode from the capture")).to_have_count(1)
        wait_until(lambda: [j for j in replays_of(url, secret, capture)
                            if j.get("handler") == "alt"], 10, "the alt replay")
        expect(pane_tab(page)).to_have_attribute("aria-selected", "true", timeout=5_000)
    finally:
        close_menu(page, "#ctx-outline")
        for j in replays_of(url, secret, capture):
            stop_job(url, secret, j["id"])


def scenario_explore_send_to_with_packets_lists_a_packet_capture(page, url, secret):
    # The built-in APRS decoder gives packets: its `with packets` entry sends packets: true,
    # and the replay's packet capture shows in Explore as any does (spec call 17).
    clear_captures(url, secret)
    stop_aprs(url, secret)
    select_source(page, url, secret, "aprs")
    capture = replay_set(url, secret, "aprs")[0]["id"]
    menu = capture_send_to(page, capture)
    try:
        panel = replay_panel(menu, "aprs_decode")
        item = panel.locator('.ctx-item[data-packets="1"]')
        expect(item).to_have_count(1)
        expect(item).to_have_text("built-in with packets")
        with page.expect_request(is_op("capture_decode")) as req:
            item.click()
        body = json.loads(req.value.post_data)
        assert body["handler"] == "builtin" and body["packets"] is True, body
        job = wait_until(lambda: replays_of(url, secret, capture), 10, "the replay")[0]["id"]
        rec = wait_until(
            lambda: next((c for c in capture_ops(url, secret, "packets_list")
                          if c["job"] == job), None), 30, "the replay's packet capture")
        open_explore(page)
        expect(page.locator(f'#explore tr.packet-capture[data-id="{rec["id"]}"]')) \
            .to_have_count(1, timeout=20_000)
    finally:
        close_menu(page, "#ctx-outline")
        for j in replays_of(url, secret, capture):
            stop_job(url, secret, j["id"])
        stop_aprs(url, secret)


def scenario_explore_send_to_shows_a_refusal(page, url, secret):
    # The capture deleted by an op after its popup opened: choosing a mode shows the node's
    # refusal in the transcript, notes no replay, and starts no job.
    clear_captures(url, secret)
    stop_aprs(url, secret)
    select_source(page, url, secret, "aprs")
    capture = two_captures_of(url, secret, "aprs", *REPLAY_BANDS["aprs"])[0]["id"]
    menu = capture_send_to(page, capture)
    try:
        panel = replay_panel(menu, "aprs_decode")
        clear_captures(url, secret)
        with page.expect_request(is_op("capture_decode")):
            panel.locator('.ctx-item[data-mode="policy"]').click()
        line = page.locator("#transcript .line.error",
                            has_text=re.compile(rf"^capture_decode .*→ unknown field=capture value={capture}"))
        expect(line).to_have_count(1, timeout=10_000)
        page.wait_for_timeout(500)
        expect(page.locator("#transcript .line.note", has_text="replaying ")).to_have_count(0)
        assert replays_of(url, secret, capture) == []
    finally:
        close_menu(page, "#ctx-outline")
        for j in replays_of(url, secret, capture):
            stop_job(url, secret, j["id"])


def scenario_explore_delete_all_removes_every_capture(page, url, secret):
    clear_captures(url, secret)
    job = start_job(url, secret, "capture", "tone", 100_001_000, 6_000)
    two_windows(url, secret, job)
    wait_until(lambda: len(capture_ops(url, secret, "capture_list", signal=None)) == 2,
               30, "two captures")
    login(page, url, secret)
    page.locator('#panes .pane-tab[data-pane="explore"]').click()
    expect(page.locator("#explore tr.capture")).to_have_count(2, timeout=20000)
    all_btn = page.locator('#explore button[data-action="delete-all"]')
    all_btn.click()
    expect(all_btn).to_have_text("sure?")
    assert len(capture_ops(url, secret, "capture_list", signal=None)) == 2, "one click deletes nothing"
    all_btn.click()
    expect(page.locator("#transcript .line.note", has_text="deleted 2 captures")).to_have_count(1)
    expect(page.locator("#explore tr.capture")).to_have_count(0)
    assert capture_ops(url, secret, "capture_list", signal=None) == [], "the store is empty"


def scenario_jobs_clear_all_stops_and_drops_the_rows(page, url, secret):
    url = llm_url()
    select_source(page, url, secret, "cb")
    jobs = lambda kind: running_kind(url, secret, kind, "cb")
    job = start_job(url, secret, "measure", "cb", 476_900_000, 10_000)
    try:
        row = page.locator(f'#jobs .job[data-job="{job}"]')
        expect(row).to_have_count(1, timeout=10000)
        btn = page.locator("#jobs-clear")
        btn.click()
        expect(btn).to_have_text("sure?")
        assert jobs("measure") == [job], "one click stops nothing"
        btn.click()
        expect(page.locator("#transcript .line.op", has_text="jobs_stop").filter(
            has_text="1 stopped, 0 failed")).to_have_count(1)
        assert not jobs("measure"), "Clear all stopped the job"
        assert jobs("spectrum"), "the page's elastic spectrum keeps running"
        # Its finished row is dropped at once, not after finished_rows_s.
        expect(row).to_have_count(0)
        expect(btn).to_have_text("Clear all")
    finally:
        for j in jobs("measure"):
            stop_job(url, secret, j)


def scenario_jobs_clear_stale_drops_finished_rows_and_stops_nothing(page, url, secret):
    url = llm_url()
    select_source(page, url, secret, "cb")
    jobs = lambda kind: running_kind(url, secret, kind, "cb")
    # Both inside the cb fixture's 48 kHz.
    done = start_job(url, secret, "measure", "cb", 476_890_000, 10_000)
    live = start_job(url, secret, "measure", "cb", 476_910_000, 10_000)
    try:
        stop_job(url, secret, done)
        page.evaluate("window.zetaTest.poll()")
        gone = page.locator(f'#jobs .job[data-job="{done}"]')
        kept = page.locator(f'#jobs .job[data-job="{live}"]')
        # The stopped job's row stays for finished_rows_s; Clear stale drops it at once.
        expect(gone).to_have_count(1, timeout=10000)
        expect(kept).to_have_count(1)
        page.locator("#jobs-clear-stale").click()
        expect(gone).to_have_count(0)
        expect(kept).to_have_count(1)
        assert jobs("measure") == [live], "Clear stale stopped nothing"
        assert page.locator("#transcript .line.op", has_text="jobs_stop").count() == 0, \
            "Clear stale sent no jobs_stop"
    finally:
        for j in jobs("measure"):
            stop_job(url, secret, j)


def scenario_a_capture_draws_a_bracket_while_on_screen(page, url, secret):
    clear_captures(url, secret)
    # The page first, so its columns cover the capture's time.
    show_tone_waterfall(page, url, secret)
    job = start_job(url, secret, "capture", "tone", 100_001_000, 6_000)
    two_windows(url, secret, job)
    wait_until(lambda: len(capture_ops(url, secret, "capture_list", signal=None)) == 2,
               30, "two captures")
    span = page.locator("#waterfall .ov-span")
    expect(span.first).to_be_visible(timeout=20000)
    ids = {c["id"][-6:] for c in capture_ops(url, secret, "capture_list", signal=None)}
    assert span.first.text_content() in ids, (span.first.text_content(), ids)
    box = span.first.bounding_box()
    canvas = page.locator("#waterfall canvas.wf-canvas").bounding_box()
    assert box["width"] >= 2 and box["height"] >= 2, box
    assert box["x"] + box["width"] <= canvas["x"] + canvas["width"] + 1, (box, canvas)
    clear_captures(url, secret)
    expect(page.locator("#waterfall .ov-span")).to_have_count(0, timeout=20000)


def scenario_too_old_classify_reissues_on_the_latest_span(page, url, secret):
    short = os.environ.get("ZETA_UI_URL_SHORTRING")
    assert short, "ZETA_UI_URL_SHORTRING (a node with a short ring) is not set"
    fresh_spectrum_jobs(short, secret)
    page.set_viewport_size(WIDE)
    login(page, short, secret)
    page.click('.src-tab[data-id="tone"]')
    expect(page.locator('.src-tab[data-id="tone"]')).to_have_attribute("aria-selected", "true")
    page.wait_for_function(BRIGHT_AT_RIGHT_JS, timeout=5_000)
    # The ring holds a few seconds (at most 4); the page keeps more columns than that.
    wait_span(page, 6.5, timeout=30_000)
    drag_menu(page)
    footer = page.locator("#ctx-footer").text_content()
    m = re.search(r" ring (\d+\.\d) s", footer)
    assert m, f"no ring depth in the footer {footer!r}"
    assert 1.0 <= float(m.group(1)) <= 4.0, footer
    # The box starts well before the ring's earliest sample.
    span = re.search(r"start_ns=(\d+) end_ns=(\d+)", footer)
    span_s = (int(span.group(2)) - int(span.group(1))) / 1e9
    assert span_s >= float(m.group(1)) + 2.0, f"box of {span_s:.1f} s on a ring of {footer!r}"
    menu_click(page, "classify")
    expect(page.locator("#transcript .line.note", has_text="buffer moved on; classified the last")
           .first).to_be_visible(timeout=20000)
    expect(page.locator("#transcript .line.note", has_text="tried ").first).to_be_visible(timeout=20000)


def stop_bits_jobs(url, secret):
    for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]:
        if j["kind"] == "bits" and j["state"]["status"] == "running":
            stop_job(url, secret, j["id"])


def scenario_work_the_bits_shows_a_stream_and_a_sync_hit(page, url, secret):
    # Self-seeding: two windows of the fsk fixture's framed 2-FSK (sync 0x2dd4, 1120 bits).
    clear_captures(url, secret)
    stop_bits_jobs(url, secret)
    job = start_job(url, secret, "capture", "fsk", 433_920_000, 12_000)
    two_windows(url, secret, job)
    wait_until(lambda: len(capture_ops(url, secret, "capture_list", signal=None)) == 2,
               30, "two captures")
    # `measure` finds no keying line on this whole-window capture (its features carry no
    # symbol rate), so the row's rate is typed; a measured one is prefilled.
    newest = capture_ops(url, secret, "capture_list", signal=None)[0]
    login(page, url, secret)
    page.locator('#panes .pane-tab[data-pane="explore"]').click()
    expect(page.locator("#explore tr.capture")).to_have_count(2, timeout=20000)
    row = '#explore tr.capture >> nth=0 >> '
    rate = newest["features"].get("symbol_rate_baud")
    if rate:
        expect(page.locator(row + "input.bits-rate")).to_have_value(str(round(rate)))
    else:
        page.fill(row + "input.bits-rate", "4800")
    page.click(row + 'button[data-action="bits"]')
    expect(page.locator("#transcript .line.note", has_text="started bits").first).to_be_visible(timeout=20000)
    expect(page.locator('#panes .pane-tab[data-pane="bits"]')).to_have_attribute(
        "aria-selected", "true", timeout=20000)
    expect(page.locator("#bits .bits-row").first).to_be_visible(timeout=20000)
    # The byte under the pointer reads in binary.
    page.locator("#bits .bits-row .byte").first.hover()
    expect(page.locator("#bits-binary")).to_have_text(re.compile(r"^[01]{8}"), timeout=5000)
    expect(page.locator("#bits-clock")).to_contain_text("Bd", timeout=20000)
    expect(page.locator("#bits-hyps li", has_text="2dd4").first).to_be_visible(timeout=40000)
    page.click('#bits-hyps li:has-text("2dd4") button[data-action="try"]')
    expect(page.locator("#bits .sync").first).to_be_visible(timeout=30000)
    # The correlator sits before bit_view: the hypotheses keep coming after the relaunch.
    expect(page.locator("#bits-hyps")).to_have_attribute("data-events", re.compile(r"^[1-9]"),
                                                         timeout=20000)
    expect(page.locator("#bits-hyps li", has_text="2dd4").first).to_be_visible()
    graph = capture_ops(url, secret, "graph_get", job=[
        j["id"] for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
        if j["kind"] == "bits" and j["state"]["status"] == "running"][0])
    edges = {(e["from"], e["to"]) for e in graph["edges"]}
    assert ("slicer", "correlate") in edges and ("correlate", "bit_view") in edges, edges
    # The job's row offers the pane.
    expect(page.locator("#jobs .job button.bits").first).to_be_visible(timeout=10000)
    stop_bits_jobs(url, secret)
    clear_captures(url, secret)


# The fsk fixture's framing (`crates/zeta/tests/ui.rs`'s `fsk_fixture`): the sync FSK_SYNC
# 0x2dd4, then FSK_BODY_BYTES (136) bytes of body and the body's 2-byte CRC-16-CCITT, so
# (136 + 2) × 8 = 1104 bits after the sync.
FSK_FRAMING = {"sync": {"hex": "2dd4", "bits": 16}, "length": {"fixed_bits": 1104},
               "crc": "crc16-ccitt"}
# A framing with a CRC for the `pocsag` capture: its sync codeword, then one batch (16
# codewords). The node checks a hand framing's shape only (the `frame_decode` params), not
# against the capture, and POCSAG's BCH is not a `frame_decode` CRC: CRC-16-CCITT stands in.
POCSAG_FRAMING = {"sync": {"hex": "7cd215d8", "bits": 32}, "length": {"fixed_bits": 512},
                  "crc": "crc16-ccitt"}


def propose(url, secret, capture, framing=None, name=None):
    """`signature_propose` by hand from `capture`; the record."""
    return capture_ops(url, secret, "signature_propose", capture=capture, name=name,
                       framing=framing)


def clear_signatures(url, secret):
    """Reject every proposed signature (an accepted one stays)."""
    for s in capture_ops(url, secret, "signature_list", state="proposed"):
        capture_ops(url, secret, "signature_reject", id=s["id"])


def two_captures_of(url, secret, source, center_hz, bandwidth_hz, window_ms=WINDOW_MS):
    """A capture job's two whole windows (of `window_ms`) on `source`; its captures, newest
    first."""
    job = start_job(url, secret, "capture", source, center_hz, bandwidth_hz)
    two_windows(url, secret, job, window_ms)
    mine = lambda: [c for c in capture_ops(url, secret, "capture_list", signal=None)
                    if c["job"] == job]
    wait_until(lambda: len(mine()) == 2, 30, f"two captures on {source}")
    return mine()


# Whether the input `sel` matched when `window.__field` was taken is gone from the page
# (the pane's poll redrew it) and the one there now has the focus.
FIELD_REDRAWN_JS = """(sel) => {
  const now = document.querySelector(sel);
  return !!now && !document.contains(window.__field) && document.activeElement === now;
}"""


def type_across_a_poll(page, sel, keys):
    """Type `keys` into `sel` (already focused) slowly enough that the pane's poll redraws
    the row at least once meanwhile (checked)."""
    page.evaluate("(sel) => { window.__field = document.querySelector(sel); }", sel)
    page.locator(sel).press_sequentially(keys, delay=EXPLORE_TYPE_DELAY_MS)
    page.wait_for_function(FIELD_REDRAWN_JS, arg=sel, timeout=5000)


# The delay between keystrokes: sixteen of them (2.4 s) outlast EXPLORE_POLL_MS (2 s).
EXPLORE_TYPE_DELAY_MS = 150


def scenario_typing_survives_the_explore_poll(page, url, secret):
    clear_captures(url, secret)
    clear_signatures(url, secret)
    capture = two_captures_of(url, secret, "fsk", 433_920_000, 12_000)[0]
    sig = propose(url, secret, capture["id"])
    login(page, url, secret)
    page.locator('#panes .pane-tab[data-pane="explore"]').click()
    name = f'#explore tr.signature[data-id="{sig["id"]}"] input.sig-name'
    expect(page.locator(name)).to_have_count(1, timeout=20000)
    # A name typed into the middle: the focus and the caret come back after each redraw.
    page.fill(name, "abcdef")
    page.press(name, "End")
    for _ in range(3):
        page.press(name, "ArrowLeft")
    type_across_a_poll(page, name, "0123456789012345")
    expect(page.locator(name)).to_have_value("abc0123456789012345def")
    # The rate field keeps the focus too.
    rate = f'#explore tr.capture[data-id="{capture["id"]}"] input.bits-rate'
    page.fill(rate, "")
    page.focus(rate)
    type_across_a_poll(page, rate, "1234567890123456")
    expect(page.locator(rate)).to_have_value("1234567890123456")
    clear_signatures(url, secret)
    clear_captures(url, secret)


# Defined after every scenario that counts captures: its accepts pin their captures, which
# `clear_captures` cannot delete, and `scenarios()` runs them in definition order.
def scenario_proposal_accepted_from_the_page(page, url, secret):
    clear_captures(url, secret)
    clear_signatures(url, secret)
    newest = two_captures_of(url, secret, "fsk", 433_920_000, 12_000)[0]
    sig = propose(url, secret, newest["id"], framing=FSK_FRAMING)
    other = propose(url, secret, newest["id"])
    login(page, url, secret)
    page.locator('#panes .pane-tab[data-pane="explore"]').click()
    # The capture job ended on its own, so the node may add its own features-only proposal
    # at any moment: the rows counted are the ones proposed here, by id.
    rows = page.locator(f'#explore tr.signature[data-id="{sig["id"]}"], '
                        f'#explore tr.signature[data-id="{other["id"]}"]')
    expect(rows).to_have_count(2, timeout=20000)
    row = f'#explore tr.signature[data-id="{sig["id"]}"] >> '
    expect(page.locator(row + "td.confidence")).to_have_text("0.60")
    expect(page.locator(row + "td.state")).to_have_text("proposed")
    expect(page.locator(row + "td.evidence")).to_contain_text("framing given by hand")
    page.fill(row + "input.sig-name", "fsk test link")
    page.click(row + 'button[data-action="accept"]')
    expect(page.locator("#transcript .line.note",
                        has_text=f"accepted fsk test link ({sig['id'][-6:]})")).to_have_count(1)
    # `measure` reads no symbol rate off direct 2-FSK today, so this one writes no learned
    # row (`accepted`); one that read a rate would add ` · learned <row>`.
    expect(page.locator(row + "td.state")).to_have_text(re.compile(r"^accepted"))
    expect(page.locator(row + "input.sig-name")).to_have_attribute("readonly", "")
    expect(page.locator(row + 'button[data-action="accept"]')).to_have_count(0)
    accepted = capture_ops(url, secret, "signature_show", id=sig["id"])
    assert accepted["state"] == "accepted" and accepted["name"] == "fsk test link", accepted
    assert all(c["pinned"] for c in capture_ops(url, secret, "capture_list", signal=None)), \
        "captures pinned"
    other_row = f'#explore tr.signature[data-id="{other["id"]}"] >> '
    page.click(other_row + 'button[data-action="reject"]')
    expect(page.locator(other_row + 'button[data-action="reject"]')).to_have_text("sure?")
    page.click(other_row + 'button[data-action="reject"]')
    expect(rows).to_have_count(1, timeout=20000)
    assert capture_ops(url, secret, "signature_show", id=other["id"])["state"] == "rejected"
    # A framing with a CRC and a measured symbol rate (the pocsag capture's keying line,
    # 1200 Bd) writes `learned_<id>.json` to the node's modes directory on Accept. Its
    # classify proves pocsag_decode, so the node proposes nothing of its own here.
    capture = two_captures_of(url, secret, "pocsag", 148_637_500, 12_500,
                              MEASURED_WINDOW_MS)[0]
    assert capture["features"].get("symbol_rate_baud"), capture["features"]
    framed = propose(url, secret, capture["id"], framing=POCSAG_FRAMING)
    learned = f'#explore tr.signature[data-id="{framed["id"]}"] >> '
    expect(page.locator(learned + "td.state")).to_have_text("proposed", timeout=20000)
    page.click(learned + 'button[data-action="accept"]')
    expect(page.locator("#transcript .line.note",
                        has_text=f"accepted {framed['name']} ({framed['id'][-6:]})")
           ).to_have_count(1)
    row_id = f"learned_{framed['id'].lower()}"
    expect(page.locator(learned + "td.state")).to_contain_text("learned", timeout=20000)
    expect(page.locator(learned + "td.state")).to_have_text(f"accepted · learned {row_id}")
    rec = capture_ops(url, secret, "signature_show", id=framed["id"])
    assert rec["decoder"] == row_id and rec["name"] == framed["name"], rec
    # The pinned captures stay in the store for the rest of the run (unpin is not an op).


def scenario_an_accept_is_undone_and_the_signature_deleted(page, url, secret):
    # The accept's note carries Undo (signature_retract, no confirm): the record shows
    # `retracted` and its captures are unpinned; Delete (after a confirm) removes the record.
    clear_signatures(url, secret)
    caps = two_captures_of(url, secret, "fsk", 433_920_000, 12_000)
    sig = propose(url, secret, caps[0]["id"], name="undo test")
    login(page, url, secret)
    page.locator('#panes .pane-tab[data-pane="explore"]').click()
    row = f'#explore tr.signature[data-id="{sig["id"]}"] >> '
    expect(page.locator(row + "td.state")).to_have_text("proposed", timeout=20000)
    page.click(row + 'button[data-action="accept"]')
    note = page.locator("#transcript .line.note",
                        has_text=f"accepted undo test ({sig['id'][-6:]})")
    expect(note).to_have_count(1)
    expect(page.locator(row + 'button[data-action="retract"]')).to_have_count(1)
    note.locator("button.action", has_text="Undo").click()
    expect(page.locator(row + "td.state")).to_have_text("retracted", timeout=20000)
    expect(page.locator("#transcript .line.note",
                        has_text=f"retracted undo test ({sig['id'][-6:]})")).to_have_count(1)
    rec = capture_ops(url, secret, "signature_show", id=sig["id"])
    assert rec["state"] == "retracted" and rec["provenance"]["retracted_ns"], rec
    pins = {c["id"]: c["pinned"] for c in capture_ops(url, secret, "capture_list", signal=None)}
    assert not any(pins[c] for c in rec["provenance"]["captures"]), f"unpinned {pins}"
    expect(page.locator(row + 'button[data-action="retract"]')).to_have_count(0)
    page.click(row + 'button[data-action="delete"]')
    expect(page.locator(row + 'button[data-action="delete"]')).to_have_text("sure?")
    page.click(row + 'button[data-action="delete"]')
    expect(page.locator(f'#explore tr.signature[data-id="{sig["id"]}"]')).to_have_count(
        0, timeout=20000)
    assert sig["id"] not in [s["id"] for s in capture_ops(url, secret, "signature_list",
                                                          state=None)]
    # Its own captures only: an earlier scenario's accepts keep theirs pinned, and a pinned
    # capture's delete is refused. These two were unpinned by the Undo, so they delete.
    for c in caps:
        capture_ops(url, secret, "capture_delete", capture=c["id"])


def scenario_allow_signatures_switch(page, url, secret):
    login(page, url, secret)
    run_cmd(page, "allow signatures on")
    expect(page.locator("#transcript .line.note:not(.error)",
                        has_text="allow signatures: on")).to_have_count(1)
    run_cmd(page, "allow signatures off")
    expect(page.locator("#transcript .line.note:not(.error)",
                        has_text="allow signatures: off")).to_have_count(1)


# ---- video (plan 28.2) -----------------------------------------------------------------
# The `video` and `video2` sources each loop one synthesised PAL recording (ui.rs
# `video_fixture`, 8 MHz at 100 MHz); a video_decode needs a couple of seconds to lock, and the
# page polls the jobs every 2 s, so every check below polls for its end state.

VIDEO_CENTER_HZ = 100_000_000
VIDEO_BAND_HZ = 7_680_000

# Whether the centre of the thumbnail canvas `sel` has a bar (a pixel brighter than 20).
THUMB_PIXEL_JS = """(sel) => {
  const c = document.querySelector(sel);
  if (!c || !c.width || !c.height) return false;
  const d = c.getContext('2d').getImageData(c.width >> 1, c.height >> 1, 1, 1).data;
  return Math.max(d[0], d[1], d[2]) > 20;
}"""


def start_video(url, secret, source):
    return start_job(url, secret, "video_decode", source, VIDEO_CENTER_HZ, VIDEO_BAND_HZ)


def stop_videos(url, secret):
    for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]:
        if j["kind"] == "video_decode":
            stop_job(url, secret, j["id"])


def open_video_pane(page, job=None):
    """Click the tag's thumbnail of video job `job` (once it locks), or with no job the pane's
    tab (once it shows: a service's picture has no tag), and wait for the full view."""
    page.evaluate("window.zetaTest.poll()")
    if job is None:
        tab = pane_tab(page, "video")
        expect(tab).to_be_visible(timeout=10_000)
        tab.click()
    else:
        thumb = page.locator(f'#waterfall .job-tag[data-job="{job}"] canvas.video-thumb')
        expect(thumb).to_be_visible(timeout=10_000)
        expect(thumb).not_to_have_class(re.compile("nolock"), timeout=10_000)
        thumb.click()
    expect(page.locator("html")).to_have_attribute("data-full", "video")


# A stand-in multiplex: a `dvbt_decode` job on the `video` source run by the `ts_fake` handler
# (ui.rs `fake_handlers`: zeta-ext's `fake_ts`, which ignores its IQ and serves
# `modes/fixtures/tv-test.ts` in a loop on its transport output at the file's own bit rate, its
# time running on across the loops; `ts_fake_stepping` steps its timestamps back at each).
# Its services (`ZETA TEST 1` and `ZETA TEST 2` with H.264 pictures and sound, `ZETA RADIO`,
# `ZETA SCRAMBLED`) are decoded by the node's ffmpeg, so these scenarios need one.
MUX_SOURCE = "video"
MUX_HANDLER = "ts_fake"


def need_ffmpeg():
    """Whether the host has ffmpeg; without one prints that the scenario is skipped."""
    if shutil.which("ffmpeg"):
        return True
    print("scenario skipped: ffmpeg is not installed", flush=True)
    return False


def start_multiplex(page, url, secret, handler=MUX_HANDLER):
    """Log in showing the `video` source and start a stand-in multiplex there, run by `handler`
    (`ts_fake_bursty`: the stream a second's worth at a time); its job id, once its context
    lists the services (the node reads them from the transport stream)."""
    select_source(page, url, secret, MUX_SOURCE)
    reply = try_op(url, secret, {
        "op": "job_start", "kind": "dvbt_decode", "source": MUX_SOURCE,
        "center_hz": VIDEO_CENTER_HZ, "bandwidth_hz": VIDEO_BAND_HZ, "deviation_hz": None,
        "sideband": None, "elastic": False, "replace": [], "handler": handler})
    assert reply.get("result") == "job", reply
    job = reply["value"]

    def services():
        record = next((j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
                       if j["id"] == job), None)
        listed = ((record or {}).get("context") or {}).get("ts", {}).get("services")
        return isinstance(listed, list) and listed

    try:
        wait_until(services, 20, f"multiplex {job} lists its services")
    except BaseException:
        stop_job(url, secret, job)
        raise
    return job


def attach_service(url, secret, multiplex, name="ZETA TEST 1", **picture):
    """`job_attach kind: service` of `name` on `multiplex`, its picture `{width, rate, pipeline}` from
    `picture` when given (else the node's default); the service job's id."""
    reply = try_op(url, secret, {
        "op": "job_attach", "kind": "service", "job": multiplex, "service": name,
        "picture": picture or None, "sound": None, "language": None, "stream": None})
    assert reply.get("result") == "job", reply
    return reply["value"]


def scenario_video_thumbnail_rides_the_tag(page, url, secret):
    errors = page_errors(page)
    select_source(page, url, secret, "video")
    stop_videos(url, secret)
    job = start_video(url, secret, "video")
    try:
        page.evaluate("window.zetaTest.poll()")
        tag = page.locator(f'#waterfall .job-tag[data-job="{job}"]')
        thumb = tag.locator("canvas.video-thumb")
        expect(thumb).to_be_visible(timeout=10_000)
        expect(thumb).not_to_have_class(re.compile("nolock"), timeout=10_000)
        expect(tag.locator(".snippet")).to_contain_text("locked", timeout=10_000)
        page.wait_for_function(THUMB_PIXEL_JS, arg=f'.job-tag[data-job="{job}"] canvas.video-thumb',
                               timeout=10_000)
        assert not errors, f"page errors {errors}"
    finally:
        stop_job(url, secret, job)


def scenario_video_pane_fills_main_and_switches_profile(page, url, secret):
    errors = page_errors(page)
    select_source(page, url, secret, "video")
    stop_videos(url, secret)
    job = start_video(url, secret, "video")
    try:
        open_video_pane(page, job)
        root = page.locator("html")
        expect(root).to_have_attribute("data-strip", "video")
        pane, main = page.locator("#pane").bounding_box(), page.locator("#main").bounding_box()
        for k in ("x", "y", "width", "height"):
            assert abs(pane[k] - main[k]) <= 1, f"#pane {pane} vs #main {main}"
        assert page.evaluate("getComputedStyle(document.getElementById('waterfall')).visibility") \
            == "hidden"
        status = page.locator("#video .video-status .text")
        expect(status).to_contain_text("locked", timeout=10_000)
        expect(status).to_contain_text("smooth", timeout=10_000)
        run_cmd(page, "view set video sharp")
        expect(status).to_contain_text("sharp", timeout=10_000)
        assert view_value(page, "video") == "video sharp"
        assert not errors, f"page errors {errors}"
    finally:
        try:
            stop_job(url, secret, job)
        finally:
            run_cmd(page, "view set video smooth")


def scenario_video_pane_returns_the_waterfall_when_left(page, url, secret):
    errors = page_errors(page)
    select_source(page, url, secret, "video")
    stop_videos(url, secret)
    job = start_video(url, secret, "video")
    try:
        open_video_pane(page, job)
        # Shown: the main picture's socket (the tag's is paused).
        page.wait_for_function("() => window.zetaVideo.sockets_main === 1", timeout=10_000)
        pane_tab(page, "video").click()
        expect(page.locator("html")).not_to_have_attribute("data-full", "video")
        expect(page.locator("#waterfall")).to_be_visible()
        # Left: the main socket closes and the tag's thumbnail is the one socket left.
        page.wait_for_function(
            "() => window.zetaVideo.sockets_main === 0 && window.zetaVideo.sockets_thumb === 1",
            timeout=10_000)
        assert page.evaluate("getComputedStyle(document.getElementById('waterfall')).visibility") \
            != "hidden"
        assert not errors, f"page errors {errors}"
    finally:
        stop_job(url, secret, job)


def scenario_video_feed_stopping_falls_back_to_the_next(page, url, secret):
    errors = page_errors(page)
    select_source(page, url, secret, "video")
    stop_videos(url, secret)
    first = start_video(url, secret, "video")
    second = start_video(url, secret, "video2")
    try:
        open_video_pane(page, first)
        expect(page.locator("#video .video-strip canvas")).to_have_count(2, timeout=10_000)
        main = page.locator("#video canvas.video-main")
        expect(main).to_have_attribute("data-job", first)
        # Before each stop, wait for a picture the selected feed's own main socket has drawn:
        # a stop before that socket's handshake makes the browser log a 404 the page cannot
        # suppress (no operator is that quick). Each feed has its own main canvas, blank until
        # its first frame.
        drawn = lambda job: page.wait_for_function(  # noqa: E731
            THUMB_PIXEL_JS, arg=f'#video canvas.video-main[data-job="{job}"]', timeout=10_000)
        drawn(first)
        stop_job(url, secret, first)
        page.evaluate("window.zetaTest.poll()")
        status = page.locator("#video .video-status .text")
        expect(status).to_contain_text("video2 ·", timeout=8_000)
        expect(main).to_have_attribute("data-job", second, timeout=8_000)
        drawn(second)
        stop_job(url, secret, second)
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator("html")).not_to_have_attribute("data-strip", "video", timeout=8_000)
        expect(pane_tab(page, "video")).to_be_hidden(timeout=8_000)
        assert not errors, f"page errors {errors}"
    finally:
        stop_videos(url, secret)


def scenario_a_service_shows_a_moving_picture(page, url, secret):
    # A multiplex's service on the Video pane: its picture keeps coming, 20 frames within 5 s
    # of the first (the fixture runs at 25 frames a second).
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = attach_service(url, secret, mux)
        open_video_pane(page)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", service, timeout=10_000)
        page.wait_for_function("() => window.zetaVideo.drawn > 0", timeout=15_000)
        first = page.evaluate("window.zetaVideo.drawn")
        page.wait_for_function("(n) => window.zetaVideo.drawn >= n", arg=first + 20,
                               timeout=5_000)
        assert not errors, f"page errors {errors}"
    finally:
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


# hostSentence (video.js) on three records: a card in use, a card the node may not open, and a
# reserved card with the pictures on the CPU.
HOST_SENTENCES_JS = """async () => {
  const v = await import('./video.js');
  const p = (row, device, ok, extra = {}) => ({row, device, ok, running: 0, proven: true, ...extra});
  const refusal = "the node's account may not open /dev/dri/renderD129 (permission denied; the device belongs to group render)";
  const reserved = {device: "/dev/dri/renderD128", driver: "nvidia", state: "reserved by the operator"};
  return [
    {av: {probed: "t", order: ["vaapi", "x264", "jpeg"],
          devices: [reserved, {device: "/dev/dri/renderD129", driver: "amdgpu", state: "free"}],
          pipelines: [p("vaapi", "/dev/dri/renderD129", true, {running: 3}), p("x264", null, true), p("jpeg", null, true)]}},
    {av: {probed: "t", order: ["x264", "jpeg"],
          devices: [{device: "/dev/dri/renderD129", driver: "amdgpu", state: refusal}],
          pipelines: [p("vaapi", "/dev/dri/renderD129", false, {reason: refusal}), p("x264", null, true), p("jpeg", null, true)]}},
    {av: {probed: "t", order: ["x264", "jpeg"], devices: [reserved],
          pipelines: [p("x264", null, true, {running: 1}), p("jpeg", null, true)],
          notes: ["--av-reserve i915 matches no device; found: /dev/dri/renderD128 (nvidia)"]}},
    {av: {probed: null, order: ["jpeg"], devices: [], pipelines: [p("jpeg", null, false, {reason: "not tried yet"})]}},
    {av: {probed: "t", order: ["x264", "jpeg"],
          devices: [{device: "/dev/dri/renderD129", driver: "amdgpu", state: refusal},
                    {device: "/dev/dri/renderD130", driver: "amdgpu", state: refusal.replace("D129", "D130")}],
          pipelines: [p("x264", null, true), p("jpeg", null, true)]}},
  ].map(v.hostSentence);
}"""


def scenario_the_video_tab_says_which_pipeline_draws(page, url, secret):
    # Hovering the Video pane's status line shows the host box: the node's `host` record in
    # words, asked when it opens. The test node runs with --av-no-trial --av-prefer jpeg, so it
    # names jpeg and why nothing was measured; leaving the line hides it.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = attach_service(url, secret, mux)
        open_video_pane(page)
        box = page.locator("#host-box")
        status = page.locator("#video .video-status")
        status.hover()
        expect(box).to_be_visible(timeout=5_000)
        expect(box).to_contain_text("pictures:", timeout=5_000)
        expect(box).to_contain_text("jpeg", timeout=5_000)
        expect(box).to_have_text("pictures: jpeg (not tried: the node runs with --av-no-trial)",
                                 timeout=5_000)
        page.mouse.move(5, 5)
        expect(box).to_be_hidden(timeout=5_000)
        status.hover()
        expect(box).to_be_visible(timeout=5_000)
        page.mouse.move(5, 5)
        expect(box).to_be_hidden(timeout=5_000)
        # And from the keyboard: focus opens it, Escape closes it.
        status.focus()
        expect(box).to_be_visible(timeout=5_000)
        expect(box).to_contain_text("pictures:", timeout=5_000)
        page.keyboard.press("Escape")
        expect(box).to_be_hidden(timeout=5_000)
        assert page.evaluate(HOST_SENTENCES_JS) == [
            "pictures: vaapi on /dev/dri/renderD129 (3 running), then x264; "
            "/dev/dri/renderD128 is reserved by the operator",
            "pictures: x264, then jpeg; the node's account may not open /dev/dri/renderD129 "
            "(permission denied; the device belongs to group render), so pictures use x264",
            "pictures: x264 (1 running), then jpeg; /dev/dri/renderD128 is reserved by the "
            "operator; --av-reserve i915 matches no device (found: /dev/dri/renderD128 (nvidia))",
            "pictures: measuring…",
            "pictures: x264, then jpeg; the node's account may not open /dev/dri/renderD129 "
            "(permission denied; the device belongs to group render); the node's account may "
            "not open /dev/dri/renderD130 (permission denied; the device belongs to group "
            "render), so pictures use x264",
        ]
        assert not errors, f"page errors {errors}"
    finally:
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


# The Video pane's picture statistics (video.js): shown pictures, the longest interval between
# two since the reset, the clock's lead over the last one (null without a sound clock) and the
# clock in use.
VIDEO_SHOWN_JS = ("({shown: zetaVideo.shown, maxGapMs: zetaVideo.maxGapMs,"
                  " skewMs: zetaVideo.skewMs, clock: zetaVideo.clock})")


def scenario_a_bursty_service_is_shown_evenly(page, url, secret):
    # The stand-in sends its stream a second's worth at a time (`ts_fake_bursty`) and the page
    # plays no sound, so the pictures go by the arrival clock (the first 150 ms after it came,
    # the rest by their spans): over 6 s at least 100 of the fixture's 150 are shown, never
    # more than 120 ms (three frame times) apart.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret, handler="ts_fake_bursty")
    service = None
    try:
        service = attach_service(url, secret, mux)
        open_video_pane(page)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", service, timeout=10_000)
        page.wait_for_function("() => window.zetaVideo.drawn > 0", timeout=15_000)
        assert page.evaluate("window.zetaAudio.playing") is None, "the page plays no sound"
        page.evaluate("() => Object.assign(window.zetaVideo, {shown: 0, maxGapMs: 0})")
        page.wait_for_timeout(6_000)
        seen = page.evaluate(VIDEO_SHOWN_JS)
        print(f"  bursty: {seen}")
        assert seen["shown"] >= 100 and seen["maxGapMs"] <= 120, f"shown evenly: {seen}"
        assert seen["skewMs"] is None, f"no sound clock: {seen}"
        assert not errors, f"page errors {errors}"
    finally:
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_a_service_picture_follows_its_sound(page, url, secret):
    # The page plays the mix, which carries the service's sound: the Video pane's clock is the
    # sound now leaving the speaker (audio.js soundingNs), and each picture is shown when that
    # sound reaches its span, within 80 ms, for 3 s on end.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = attach_service(url, secret, mux)
        open_video_pane(page)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", service, timeout=10_000)
        page.wait_for_function("() => window.zetaVideo.drawn > 0", timeout=15_000)
        page.locator("#listen-all").click()
        page.wait_for_function(
            "() => window.zetaAudio.framesPlayed > 0 && !!window.zetaAudio.soundingNs"
            " && window.zetaAudio.soundingNs() !== null", timeout=10_000)
        mixes = mix_jobs(url, secret)
        assert len(mixes) == 1 and page.evaluate("window.zetaAudio.playing") == mixes[0]["id"], \
            f"the mix plays: {mixes}"
        # skewMs keeps its last value, so the hold also needs the pictures to keep coming: at
        # least 50 of the 75 in its 3 s, all by the sound clock.
        since, first, seen, deadline = None, None, None, time.monotonic() + 20
        while True:
            seen = page.evaluate(VIDEO_SHOWN_JS)
            now = time.monotonic()
            if (seen["skewMs"] is None or abs(seen["skewMs"]) > 80
                    or seen["clock"] != "sound"):
                since = None
            elif since is None:
                since, first = now, seen["shown"]
            if since is not None and now - since >= 3.0:
                assert seen["shown"] - first >= 50, f"pictures kept coming: {first} -> {seen}"
                break
            assert now < deadline, f"the picture within 80 ms of the sound for 3 s: last {seen}"
            time.sleep(0.1)
        assert not errors, f"page errors {errors}"
    finally:
        try:
            if service:
                stop_job(url, secret, service)
            stop_job(url, secret, mux)
        finally:
            stop_mixes(url, secret)


def scenario_a_picture_keeps_moving_when_the_sound_trails(page, url, secret):
    # The sound clock trailing the pictures by more than their queue holds (a test offset puts
    # soundingNs() 3 s behind, as a long output latency could): the picture goes by the arrival
    # clock meanwhile and keeps moving; at 1.5 s behind it keeps moving while it joins the
    # sound, and it is on the sound's clock once the offset is cleared.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = attach_service(url, secret, mux)
        open_video_pane(page)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", service, timeout=10_000)
        page.wait_for_function("() => window.zetaVideo.drawn > 0", timeout=15_000)
        page.locator("#listen-all").click()
        page.wait_for_function("() => window.zetaVideo.clock === 'sound'", timeout=10_000)
        page.evaluate("() => { window.zetaAudio.testTrailNs = 3e9; }")
        page.wait_for_function("() => window.zetaVideo.clock === 'arrival'", timeout=5_000)
        first = page.evaluate("window.zetaVideo.shown")
        page.wait_for_timeout(3_000)
        seen = page.evaluate(VIDEO_SHOWN_JS)
        assert seen["clock"] == "arrival" and seen["shown"] - first >= 50, \
            f"moving by the arrival clock: {first} -> {seen}"
        # Back in range but 1.5 s behind what was shown: the picture joins the sound without
        # stopping (it slows to SLEW_RATE until the sound catches up).
        page.evaluate("() => { window.zetaAudio.testTrailNs = 1.5e9; }")
        for _ in range(6):
            first = page.evaluate("window.zetaVideo.shown")
            page.wait_for_timeout(500)
            seen = page.evaluate(VIDEO_SHOWN_JS)
            assert seen["shown"] - first >= 4, f"moving while it joins: {first} -> {seen}"
        page.evaluate("() => { window.zetaAudio.testTrailNs = 0; }")
        page.wait_for_function("() => window.zetaVideo.clock === 'sound'", timeout=5_000)
        first = page.evaluate("window.zetaVideo.shown")
        page.wait_for_function("(n) => window.zetaVideo.shown >= n", arg=first + 25,
                               timeout=5_000)
        assert not errors, f"page errors {errors}"
    finally:
        try:
            if service:
                stop_job(url, secret, service)
            stop_job(url, secret, mux)
        finally:
            stop_mixes(url, secret)


# The Video pane's sound button (video.js): on the large tile's status line, for a service.
VIDEO_SOUND = "#video .video-status button.video-sound"


def playing_frames(page, job, within_ms=10_000):
    """Wait until the page plays `job`'s sound and then for it to go on playing (more frames
    scheduled than at first)."""
    page.wait_for_function(
        "(job) => window.zetaAudio.playing === job && window.zetaAudio.framesPlayed > 0",
        arg=job, timeout=within_ms)
    first = page.evaluate("window.zetaAudio.framesPlayed")
    page.wait_for_function(
        "([job, n]) => window.zetaAudio.playing === job && window.zetaAudio.framesPlayed > n",
        arg=[job, first], timeout=5_000)


def scenario_a_service_tile_plays_its_own_sound(page, url, secret):
    # The tile's sound button plays the service's own audio stream, with no mix: pressed, the
    # page plays the service job and the picture goes by that sound; pressed again, it stops.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = attach_service(url, secret, mux)
        open_video_pane(page)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", service, timeout=10_000)
        page.wait_for_function("() => window.zetaVideo.drawn > 0", timeout=15_000)
        sound = page.locator(VIDEO_SOUND)
        expect(sound).to_be_enabled(timeout=10_000)
        expect(sound).to_have_attribute("aria-pressed", "false")
        expect(sound).to_have_attribute("title", "Sound")
        sound.click()
        playing_frames(page, service)
        expect(sound).to_have_attribute("aria-pressed", "true")
        expect(sound).to_have_attribute("title", "Stop sound")
        assert not [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
                    if j["kind"] == "mix" and j["state"]["status"] == "running"], "no mix"
        page.wait_for_function("() => window.zetaVideo.clock === 'sound'", timeout=10_000)
        sound.click()
        page.wait_for_function("() => window.zetaAudio.playing === null", timeout=5_000)
        expect(sound).to_have_attribute("aria-pressed", "false")
        assert not errors, f"page errors {errors}"
    finally:
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_choosing_another_tile_moves_the_sound(page, url, secret):
    # Two services: with the first's own sound on, choosing the second's tile plays the
    # second's. With the mix playing instead, choosing a tile leaves the mix playing.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    services = []
    try:
        services.append(attach_service(url, secret, mux))
        services.append(attach_service(url, secret, mux, name="ZETA TEST 2"))
        first, second = services
        open_video_pane(page)
        cell = lambda job: page.locator(  # noqa: E731
            f'#video .video-strip canvas.video-thumb[data-job="{job}"]')
        main = page.locator("#video canvas.video-main")
        expect(cell(first)).to_be_visible(timeout=10_000)
        expect(cell(second)).to_be_visible(timeout=10_000)
        cell(first).click()
        expect(main).to_have_attribute("data-job", first, timeout=10_000)
        page.wait_for_function("() => window.zetaVideo.drawn > 0", timeout=15_000)
        sound = page.locator(VIDEO_SOUND)
        expect(sound).to_be_enabled(timeout=10_000)
        sound.click()
        playing_frames(page, first)
        cell(second).click()
        expect(main).to_have_attribute("data-job", second, timeout=10_000)
        playing_frames(page, second)
        expect(sound).to_have_attribute("aria-pressed", "true")
        # The mix playing: a tile chosen leaves it playing.
        page.locator("#listen-all").click()
        wait_until(lambda: mix_jobs(url, secret), 10, "the mix runs")
        mix = mix_jobs(url, secret)[0]["id"]
        playing_frames(page, mix)
        expect(sound).to_have_attribute("aria-pressed", "false")
        cell(first).click()
        expect(main).to_have_attribute("data-job", first, timeout=10_000)
        page.wait_for_timeout(1_000)
        assert page.evaluate("window.zetaAudio.playing") == mix, "the mix still plays"
        expect(sound).to_have_attribute("aria-pressed", "false")
        assert not errors, f"page errors {errors}"
    finally:
        try:
            for s in services:
                stop_job(url, secret, s)
            stop_job(url, secret, mux)
        finally:
            stop_mixes(url, secret)


def scenario_the_tile_sound_button_follows_what_is_playing(page, url, secret):
    # With the mix playing the tile's button is not pressed; pressing it switches the page to
    # the service's own stream (pressed), and pressing again stops it.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = attach_service(url, secret, mux)
        open_video_pane(page)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", service, timeout=10_000)
        page.wait_for_function("() => window.zetaVideo.drawn > 0", timeout=15_000)
        page.locator("#listen-all").click()
        wait_until(lambda: mix_jobs(url, secret), 10, "the mix runs")
        playing_frames(page, mix_jobs(url, secret)[0]["id"])
        sound = page.locator(VIDEO_SOUND)
        expect(sound).to_have_attribute("aria-pressed", "false")
        sound.click()
        playing_frames(page, service)
        expect(sound).to_have_attribute("aria-pressed", "true")
        expect(page.locator("#listen-all")).to_have_attribute("aria-pressed", "false")
        sound.click()
        page.wait_for_function("() => window.zetaAudio.playing === null", timeout=5_000)
        expect(sound).to_have_attribute("aria-pressed", "false")
        assert not errors, f"page errors {errors}"
    finally:
        try:
            if service:
                stop_job(url, secret, service)
            stop_job(url, secret, mux)
        finally:
            stop_mixes(url, secret)


def scenario_a_service_row_offers_listen(page, url, secret):
    # A service job's row has the ▶ of a demodulator's: it plays the service's sound and
    # stops it again.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = attach_service(url, secret, mux)
        row = job_row(page, service)
        play = row.locator("button.play")
        expect(play).to_have_text("▶", timeout=10_000)
        play.click()
        playing_frames(page, service)
        page.evaluate("window.zetaTest.poll()")
        expect(row.locator("button.play")).to_have_text("■")
        row.locator("button.play").click()
        expect(row.locator("button.play")).to_have_text("▶")
        assert page.evaluate("window.zetaAudio.playing") is None, "still playing after ■"
        assert not errors, f"page errors {errors}"
    finally:
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_a_picture_only_service_has_no_sound(page, url, secret):
    # A service attached with `sound: off`: no ▶ on its row, and the tile's sound button is
    # there but disabled, saying why.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        reply = try_op(url, secret, {
            "op": "job_attach", "kind": "service", "job": mux, "service": "ZETA TEST 1",
            "picture": None, "sound": "off", "language": None, "stream": None})
        assert reply.get("result") == "job", reply
        service = reply["value"]
        row = job_row(page, service)
        expect(row.locator(".kind")).to_contain_text("service")
        expect(row.locator("button.play")).to_have_count(0)
        open_video_pane(page)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", service, timeout=10_000)
        sound = page.locator(VIDEO_SOUND)
        expect(sound).to_be_disabled(timeout=10_000)
        expect(sound).to_have_attribute("title", "this service has no sound")
        assert not errors, f"page errors {errors}"
    finally:
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_the_service_picker_moves_the_sound(page, url, secret):
    # A service watched from the picker (`button.video-service`, which replaces the one the
    # picker started) takes the sound over when the page played the shown service's own.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)

    def services():
        return [j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
                if j["kind"] == "service" and j.get("input") == mux
                and j["state"]["status"] == "running"]

    try:
        open_video_pane(page)
        picker = page.locator("#video .video-services button.video-service")
        picker.filter(has_text=re.compile(r"^ZETA TEST 1$")).click()
        first = wait_until(services, 10, "the picker's first service runs")[0]["id"]
        page.evaluate("window.zetaTest.poll()")
        main = page.locator("#video canvas.video-main")
        expect(main).to_have_attribute("data-job", first, timeout=10_000)
        sound = page.locator(VIDEO_SOUND)
        expect(sound).to_be_enabled(timeout=10_000)
        sound.click()
        playing_frames(page, first)
        picker.filter(has_text=re.compile(r"^ZETA TEST 2$")).click()
        second = wait_until(lambda: [j["id"] for j in services() if j["id"] != first], 10,
                            "the picker's second service runs")[0]
        playing_frames(page, second)
        wait_until(lambda: first not in [j["id"] for j in services()], 10,
                   "the picker stops the service it replaced")
        page.evaluate("window.zetaTest.poll()")
        expect(main).to_have_attribute("data-job", second, timeout=10_000)
        expect(sound).to_have_attribute("aria-pressed", "true", timeout=10_000)
        assert not errors, f"page errors {errors}"
    finally:
        for j in services():
            stop_job(url, secret, j["id"])
        stop_job(url, secret, mux)


def scenario_a_picture_only_tile_stops_the_sound(page, url, secret):
    # With a service's own sound on, choosing a picture-only service's tile stops the sound:
    # the page never plays a service it no longer shows.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    services = []
    try:
        services.append(attach_service(url, secret, mux))
        reply = try_op(url, secret, {
            "op": "job_attach", "kind": "service", "job": mux, "service": "ZETA TEST 2",
            "picture": None, "sound": "off", "language": None, "stream": None})
        assert reply.get("result") == "job", reply
        services.append(reply["value"])
        first, mute = services
        open_video_pane(page)
        cell = lambda job: page.locator(  # noqa: E731
            f'#video .video-strip canvas.video-thumb[data-job="{job}"]')
        expect(cell(first)).to_be_visible(timeout=10_000)
        expect(cell(mute)).to_be_visible(timeout=10_000)
        cell(first).click()
        main = page.locator("#video canvas.video-main")
        expect(main).to_have_attribute("data-job", first, timeout=10_000)
        sound = page.locator(VIDEO_SOUND)
        expect(sound).to_be_enabled(timeout=10_000)
        sound.click()
        playing_frames(page, first)
        cell(mute).click()
        expect(main).to_have_attribute("data-job", mute, timeout=10_000)
        page.wait_for_function("() => window.zetaAudio.playing === null", timeout=5_000)
        expect(sound).to_be_disabled()
        expect(sound).to_have_attribute("aria-pressed", "false")
        assert not errors, f"page errors {errors}"
    finally:
        for s in services:
            stop_job(url, secret, s)
        stop_job(url, secret, mux)


def scenario_a_service_can_be_transcribed(page, url, secret):
    # A service's row offers Transcribe (R10: a transcriber attaches to its sound as to any
    # voice job's). The node accepts the attach; the transcriber reads the service's own
    # audio stream and keeps running. The fixture's sound is an 80 ms beep a second, which is
    # no speech, so no transcript is asserted.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = attached = None
    try:
        service = attach_service(url, secret, mux)
        row = job_row(page, service)
        button = row.locator("button.transcribe")
        expect(button).to_have_text("Transcribe", timeout=10_000)
        button.click()
        attached = wait_attached(url, secret, service)["id"]
        assert_attached_row(page, service, attached)
        stream = wait_until(lambda: audio_streams_of(url, secret, service).get(None), 10,
                            "the service's audio stream")

        def record():
            return next(j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
                        if j["id"] == attached)

        reads = next(n for n in record()["graph"]["nodes"] if n["kind"] == "stream_in")
        assert reads["params"] == {"job": service, "kind": "audio", "stream": stream}, reads
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            state = record()["state"]
            assert state["status"] == "running", f"the transcriber runs: {state}"
            time.sleep(0.5)
        assert not errors, f"page errors {errors}"
    finally:
        for j in (attached, service, mux):
            if j:
                stop_job(url, secret, j)


# A compressed picture (plan 50, spec 5.3): the `vp9` row's fragmented MP4, which the Video
# pane plays in a muted `<video>` through Media Source (player.js). VP9, since every Chromium
# plays it; the node derives the MIME string from the init segment it sends.
VP9 = {"width": 640, "rate": "full", "pipeline": "vp9"}
VIDEO_EL = "#video video.video-main"
# The Media Source tile's figures (video.js): the player, its position (the broadcast's own
# media time, s), what is buffered ahead of it (s), and the newest buffered media time (s).
VIDEO_MSE_JS = """() => {
  const v = document.querySelector('#video video.video-main');
  const b = v ? v.buffered : null;
  return {player: zetaVideo.player, videoTime: zetaVideo.videoTime,
          bufferedS: zetaVideo.bufferedS, shown: zetaVideo.shown, maxGapMs: zetaVideo.maxGapMs,
          skewMs: zetaVideo.skewMs, clock: zetaVideo.clock, paused: v ? v.paused : null,
          edge: b && b.length ? b.end(b.length - 1) : null};
}"""
# Whether canvas `sel` has been drawn on (its centre pixel is not transparent).
CANVAS_DRAWN_JS = """(sel) => {
  const c = document.querySelector(sel);
  if (!c || !c.width || !c.height) return false;
  return c.getContext('2d').getImageData(c.width >> 1, c.height >> 1, 1, 1).data[3] > 0;
}"""


def open_compressed(page, url, secret, mux, name="ZETA TEST 1"):
    """Attach `name` on the `vp9` row, open the Video pane and wait for the Media Source tile to
    show it and its position to move; the service job's id."""
    service = attach_service(url, secret, mux, name=name, **VP9)
    open_video_pane(page)
    expect(page.locator(VIDEO_EL)).to_have_attribute("data-job", service, timeout=10_000)
    page.wait_for_function(
        "() => window.zetaVideo.player === 'mse' && window.zetaVideo.shown > 5", timeout=20_000)
    return service


def scenario_a_compressed_service_plays_in_a_video_element(page, url, secret):
    # A service on the `vp9` row: the tile shows a `<video>` (its canvas hidden), whose
    # position is the broadcast's time and moves at the picture's own pace: 3 s within 3.5 s.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = open_compressed(page, url, secret, mux)
        expect(page.locator(VIDEO_EL)).to_be_visible()
        expect(page.locator("#video canvas.video-main")).to_be_hidden()
        seen = page.evaluate(VIDEO_MSE_JS)
        assert seen["videoTime"] > 0 and seen["paused"] is False, f"playing: {seen}"
        start, at = seen["videoTime"], time.monotonic()
        page.wait_for_function("(t) => window.zetaVideo.videoTime >= t + 3", arg=start,
                               timeout=5_000)
        took = time.monotonic() - at
        assert took <= 3.5, f"3 s of picture took {took:.2f} s: {page.evaluate(VIDEO_MSE_JS)}"
        assert not errors, f"page errors {errors}"
    finally:
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_a_compressed_picture_follows_its_sound(page, url, secret):
    # As a_service_picture_follows_its_sound, for the Media Source tile: with the mix playing,
    # each picture the element presents is within 80 ms of the sound, for 3 s on end.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = open_compressed(page, url, secret, mux)
        page.locator("#listen-all").click()
        page.wait_for_function(
            "() => window.zetaAudio.framesPlayed > 0 && !!window.zetaAudio.soundingNs"
            " && window.zetaAudio.soundingNs() !== null", timeout=10_000)
        since, first, seen, deadline = None, None, None, time.monotonic() + 20
        while True:
            seen = page.evaluate(VIDEO_MSE_JS)
            now = time.monotonic()
            if (seen["skewMs"] is None or abs(seen["skewMs"]) > 80
                    or seen["clock"] != "sound" or seen["player"] != "mse"):
                since = None
            elif since is None:
                since, first = now, seen["shown"]
            if since is not None and now - since >= 3.0:
                assert seen["shown"] - first >= 50, f"pictures kept coming: {first} -> {seen}"
                break
            assert now < deadline, f"the picture within 80 ms of the sound for 3 s: last {seen}"
            time.sleep(0.1)
        print(f"  mse follows the sound: {seen}", flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        try:
            if service:
                stop_job(url, secret, service)
            stop_job(url, secret, mux)
        finally:
            stop_mixes(url, secret)


def scenario_a_compressed_picture_keeps_moving_when_the_sound_trails(page, url, secret):
    # As a_picture_keeps_moving_when_the_sound_trails, for the Media Source tile: the sound
    # clock 3 s behind (out of range: the arrival clock), then 1.5 s behind (joined in slow
    # motion: the element plays at the clock's pace), then on time. The element's position
    # never goes back and its pictures keep coming throughout.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = open_compressed(page, url, secret, mux)
        page.locator("#listen-all").click()
        page.wait_for_function("() => window.zetaVideo.clock === 'sound'", timeout=10_000)
        last = page.evaluate("window.zetaVideo.videoTime")
        clocks = set()
        for trail, windows in ((3e9, 6), (1.5e9, 8), (0, 4)):
            page.evaluate("(t) => { window.zetaAudio.testTrailNs = t; }", trail)
            for _ in range(windows):
                first = page.evaluate("window.zetaVideo.shown")
                for _ in range(5):
                    page.wait_for_timeout(100)
                    seen = page.evaluate(VIDEO_MSE_JS)
                    assert seen["videoTime"] >= last, f"never back: {last} -> {seen}"
                    last = seen["videoTime"]
                    clocks.add(seen["clock"])
                assert seen["shown"] - first >= 4, f"moving at trail {trail}: {first} -> {seen}"
        assert {"arrival", "joining", "sound"} <= clocks, f"the clocks it went by: {clocks}"
        page.wait_for_function("() => window.zetaVideo.clock === 'sound'", timeout=5_000)
        assert not errors, f"page errors {errors}"
    finally:
        try:
            page.evaluate("() => { window.zetaAudio.testTrailNs = 0; }")
            if service:
                stop_job(url, secret, service)
            stop_job(url, secret, mux)
        finally:
            stop_mixes(url, secret)


def scenario_a_returning_tab_seeks_to_the_live_edge(page, url, secret):
    # The element held still for 5 s (the test hook zetaVideo.hold pauses it and the player's
    # tick, as a hidden tab's would be): the fragments go on arriving and buffer ahead. Let go,
    # the player seeks to the live edge: less than 1.5 s buffered ahead, within 1 s of the
    # newest fragment, and the pictures move again.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = open_compressed(page, url, secret, mux)
        page.evaluate("() => { window.zetaVideo.hold = true; }")
        page.wait_for_timeout(5_000)
        held = page.evaluate(VIDEO_MSE_JS)
        assert held["paused"] is True and held["bufferedS"] > 3, f"held: {held}"
        page.evaluate("() => { window.zetaVideo.hold = false; }")
        page.wait_for_function(
            """() => {
              const v = document.querySelector('#video video.video-main');
              const b = v.buffered;
              return !v.paused && b.length && window.zetaVideo.bufferedS < 1.5
                && b.end(b.length - 1) - window.zetaVideo.videoTime < 1;
            }""", timeout=5_000)
        first = page.evaluate("window.zetaVideo.shown")
        page.wait_for_function("(n) => window.zetaVideo.shown >= n", arg=first + 25,
                               timeout=5_000)
        print(f"  held {held}; let go {page.evaluate(VIDEO_MSE_JS)}", flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        page.evaluate("() => { window.zetaVideo.hold = false; }")
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


UNSTAND_JS = "() => { delete window.zetaAudio.testTrailNs; window.zetaAudio.testTrailNs = 0; }"


def scenario_a_compressed_picture_never_goes_back_when_the_sound_stands(page, url, secret):
    # The mix's clock standing still, exactly (testTrailNs made a getter that takes off
    # whatever the sound advanced since it was set, as a stalled output would): clockChooser's
    # clock stands with it, the element ahead of it slows to the band's floor and never seeks
    # back (past SEEK_S it used to), and once the sound trails out of range (about 1.9 s) the
    # arrival clock takes over. The position never goes back and the pictures keep coming;
    # with the stand ended the sound is followed again.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    stop_mixes(url, secret)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = open_compressed(page, url, secret, mux)
        page.locator("#listen-all").click()
        page.wait_for_function("() => window.zetaVideo.clock === 'sound'", timeout=10_000)
        page.wait_for_timeout(1_000)
        page.evaluate("""() => {
          const a = window.zetaAudio, at = a.soundingNs();
          let inside = false;
          Object.defineProperty(a, 'testTrailNs', {configurable: true, get() {
            if (inside) return 0;
            inside = true;
            const raw = a.soundingNs();
            inside = false;
            return raw === null ? 0 : raw - at;
          }});
        }""")
        last = page.evaluate("window.zetaVideo.videoTime")
        clocks = set()
        for _ in range(12):
            first = page.evaluate("window.zetaVideo.shown")
            for _ in range(5):
                page.wait_for_timeout(100)
                seen = page.evaluate(VIDEO_MSE_JS)
                assert seen["videoTime"] >= last, f"never back: {last} -> {seen}"
                last = seen["videoTime"]
                clocks.add(seen["clock"])
            assert seen["shown"] - first >= 4, f"moving while the sound stands: {first} -> {seen}"
        assert "arrival" in clocks, f"the arrival clock took over: {clocks}"
        page.evaluate(UNSTAND_JS)
        page.wait_for_function("() => window.zetaVideo.clock === 'sound'", timeout=5_000)
        print(f"  stands: clocks {sorted(clocks)}; {page.evaluate(VIDEO_MSE_JS)}", flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        try:
            page.evaluate(UNSTAND_JS)
            if service:
                stop_job(url, secret, service)
            stop_job(url, secret, mux)
        finally:
            stop_mixes(url, secret)


def scenario_a_broken_fragment_recovers_the_picture(page, url, secret):
    # A fragment the browser cannot decode (the test hook zetaVideo.testCorrupt): the player
    # fails, says so over the tile, opens its socket again for the kept init, and the picture
    # moves again within a few seconds, the words gone.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = open_compressed(page, url, secret, mux)
        page.evaluate("() => { window.zetaVideo.testCorrupt = 1; }")
        page.wait_for_function("() => window.zetaVideo.mseFailures >= 1", timeout=5_000)
        failed_at = time.monotonic()
        assert "could not be" in (page.evaluate("window.zetaVideo.lastNote") or ""), \
            page.evaluate("window.zetaVideo.lastNote")
        first = page.evaluate("window.zetaVideo.shown")
        page.wait_for_function("(n) => window.zetaVideo.shown >= n", arg=first + 25,
                               timeout=6_000)
        expect(page.locator("#video .video-stage .video-note")).to_be_hidden(timeout=1_000)
        seen = page.evaluate(VIDEO_MSE_JS)
        assert seen["player"] == "mse", seen
        recoveries = page.evaluate("window.zetaVideo.mseRecoveries")
        assert recoveries == 1, f"one recovery: {recoveries}"
        print(f"  recovered: 25 pictures {time.monotonic() - failed_at:.2f} s after the failure",
              flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        page.evaluate("() => { window.zetaVideo.testCorrupt = 0; }")
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_a_picture_that_keeps_failing_stops_trying_and_says_so(page, url, secret):
    # Every fragment garbage: the player fails each time, its queue for the closed Media
    # Source stays bounded (nothing is queued while it is not open), it opens its socket again
    # exactly MSE_RECOVERIES (3) times, backing off, then stops and leaves the words on the
    # tile: three tries and no more (a picture decoded before a failure and shown after it does
    # not count as playback). At least four failures: an init the node itself sends on the
    # open socket later (a lag, a pacer reset) is tried once more, and fails again here.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        service = open_compressed(page, url, secret, mux)
        page.evaluate("() => { window.zetaVideo.testCorrupt = 1e9; }")
        state_js = ("({r: zetaVideo.mseRecoveries, f: zetaVideo.mseFailures,"
                    " s: zetaVideo.sockets_main})")
        most, deadline = 0, time.monotonic() + 15
        while page.evaluate("window.zetaVideo.mseFailures") < 4:
            most = max(most, page.evaluate("window.zetaVideo.mseOps"))
            assert time.monotonic() < deadline, page.evaluate(state_js)
            time.sleep(0.1)
        for _ in range(40):
            most = max(most, page.evaluate("window.zetaVideo.mseOps"))
            state = page.evaluate(state_js)
            assert state["r"] == 3, f"stopped trying: {state}"
            time.sleep(0.1)
        state = page.evaluate(state_js)
        assert state["r"] == 3 and state["f"] >= 4 and state["s"] == 1, f"stopped trying: {state}"
        assert most <= 64, f"the queue stayed bounded: {most}"
        note = page.locator("#video .video-stage .video-note")
        expect(note).to_be_visible()
        expect(note).to_contain_text("could not be")
        print(f"  gave up: {state}, most queued {most}", flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        page.evaluate("() => { window.zetaVideo.testCorrupt = 0; }")
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_a_picture_that_plays_a_moment_then_fails_backs_off_and_stops(page, url, secret):
    # A stream that plays a moment after each init and then fails (the test hook
    # testCorruptAt: the 20th fragment after each init is garbage, about 0.8 s of pictures,
    # less than the sustained playback that forgets failures): the wait from each failure to
    # the init its try brings grows (RECOVER_MS doubled: 0.5, 1, 2 s), pictures play between,
    # and after three tries in a row the player stops, the words on the tile.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    state_js = ("({r: zetaVideo.mseRecoveries, f: zetaVideo.mseFailures,"
                " at: zetaVideo.mseFailedAt, inits: zetaVideo.mseInitAt, shown: zetaVideo.shown})")
    try:
        service = open_compressed(page, url, secret, mux)
        page.evaluate("() => { window.zetaVideo.testCorruptAt = 20;"
                      " window.zetaVideo.testCorrupt = 1; }")
        deadline, shown_at = time.monotonic() + 25, []
        while page.evaluate("window.zetaVideo.mseFailures") < 4:
            assert time.monotonic() < deadline, page.evaluate(state_js)
            time.sleep(0.1)
        for _ in range(40):
            state = page.evaluate(state_js)
            assert state["r"] == 3, f"stopped trying: {state}"
            time.sleep(0.1)
        state = page.evaluate(state_js)
        assert state["r"] == 3 and state["f"] >= 4, f"stopped trying: {state}"
        fails = state["at"][:4]  # the first four (the page has had no other)
        waits = [(min(i for i in state["inits"] if i > f) - f) / 1000 for f in fails[:3]]
        for wait, backoff in zip(waits, (0.5, 1.0, 2.0)):
            assert backoff - 0.05 <= wait <= backoff + 1.5, f"the waits grow: {waits}"
        assert waits[0] < waits[1] < waits[2], f"the waits grow: {waits}"
        gaps = [(b - a) / 1000 for a, b in zip(fails, fails[1:])]
        note = page.locator("#video .video-stage .video-note")
        expect(note).to_be_visible()
        expect(note).to_contain_text("could not be")
        print(f"  backs off: waits {[round(w, 2) for w in waits]} s, failures"
              f" {[round(g, 2) for g in gaps]} s apart, {state['r']} tries,"
              f" {state['f']} failures", flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        page.evaluate("() => { window.zetaVideo.testCorrupt = 0;"
                      " delete window.zetaVideo.testCorruptAt; }")
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


# Counts, in the page, every presented picture whose span is older than the newest one before
# it (zetaVideo.lastShownNs, polled every few ms), into window.__older.
WATCH_OLDER_JS = """() => {
  window.__older = 0; window.__olderBy = 0;
  let newest = window.zetaVideo.lastShownNs;
  window.__olderWatch = setInterval(() => {
    const n = window.zetaVideo.lastShownNs;
    if (n === null) return;
    if (newest !== null && n < newest - 1e6) {
      window.__older++;
      window.__olderBy = Math.max(window.__olderBy, (newest - n) / 1e6);
    }
    newest = newest === null ? n : Math.max(newest, n);
  }, 4);
}"""


def scenario_a_reinit_with_an_older_key_shows_nothing_older(page, url, secret):
    # An init given again with the fragments of the last 3 s after it, at their own pace, the
    # socket's own pieces let go meanwhile (the test hooks testKeep and testReplay): its first
    # key is older than the newest picture shown, and so is the clock after it. Never-older is
    # judged by span, so no seek lands on those older pictures and none is presented; the
    # pictures go on once the stream's own come again.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        page.evaluate("() => { window.zetaVideo.testKeep = true; }")
        service = open_compressed(page, url, secret, mux)
        page.wait_for_timeout(3_000)
        page.evaluate(WATCH_OLDER_JS)
        assert page.evaluate("window.zetaVideo.testReplay(3)") is True
        page.wait_for_timeout(3_500)
        first = page.evaluate("window.zetaVideo.shown")
        page.wait_for_function("(n) => window.zetaVideo.shown >= n", arg=first + 25,
                               timeout=6_000)
        older = page.evaluate("({n: window.__older, by: window.__olderBy})")
        assert older["n"] == 0, f"older pictures shown after the init: {older}"
        print(f"  reinit: {page.evaluate(VIDEO_MSE_JS)}", flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        page.evaluate("() => { clearInterval(window.__olderWatch);"
                      " window.zetaVideo.testKeep = false; }")
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_a_refusal_keeps_its_words_over_the_old_pictures(page, url, secret):
    # An init the browser refuses arriving on a playing tile (testRefuse, then the init given
    # again by testReplay(0)): the element goes on presenting what it had buffered, and those
    # pictures of the stream before the refusal do not clear its words.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        page.evaluate("() => { window.zetaVideo.testKeep = true; }")
        service = open_compressed(page, url, secret, mux)
        page.evaluate("() => { window.zetaVideo.testRefuse = 'vp09'; }")
        first = page.evaluate("window.zetaVideo.shown")
        assert page.evaluate("window.zetaVideo.testReplay(0)") is True
        note = page.locator("#video .video-stage .video-note")
        for _ in range(40):
            assert note.is_visible() and "cannot play vp09." in note.inner_text(), \
                f"the refusal's words stay: {page.evaluate(VIDEO_MSE_JS)}"
            page.wait_for_timeout(50)
        shown = page.evaluate("window.zetaVideo.shown")
        assert shown > first, f"the old pictures went on: {first} -> {shown}"
        print(f"  refusal: {shown - first} old pictures under the words", flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        page.evaluate("() => { delete window.zetaVideo.testRefuse;"
                      " window.zetaVideo.testKeep = false; }")
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_a_hidden_tab_keeps_its_buffer_trimmed(page, url, secret):
    # The tab hidden for 16 s (document.visibilityState reads `hidden`, the page is told, and
    # zetaVideo.hold stands in for the animation frames a hidden tab does not get): fragments
    # go on arriving and are trimmed as they come, so the buffer stays near KEEP_S + SEEK_S
    # (11 s) and never grows with the time hidden. Shown again, the player seeks forward to
    # the newest and the pictures move.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    span_js = """() => { const b = document.querySelector('#video video.video-main').buffered;
                         return b.length ? b.end(b.length - 1) - b.start(0) : null; }"""
    try:
        service = open_compressed(page, url, secret, mux)
        page.evaluate("""() => {
          Object.defineProperty(document, 'visibilityState', {configurable: true, get: () => 'hidden'});
          document.dispatchEvent(new Event('visibilitychange'));
          window.zetaVideo.hold = true;
        }""")
        before = page.evaluate(VIDEO_MSE_JS)
        page.wait_for_timeout(16_000)
        hidden = page.evaluate(VIDEO_MSE_JS)
        span = page.evaluate(span_js)
        assert hidden["edge"] - hidden["videoTime"] > 10, f"the position stood: {hidden}"
        assert span is not None and span <= 13.5, f"trimmed while hidden: {span} s buffered"
        page.evaluate("""() => {
          delete document.visibilityState;
          document.dispatchEvent(new Event('visibilitychange'));
          window.zetaVideo.hold = false;
        }""")
        page.wait_for_function(
            """() => {
              const v = document.querySelector('#video video.video-main');
              const b = v.buffered;
              return !v.paused && b.length && window.zetaVideo.bufferedS < 1.5
                && b.end(b.length - 1) - window.zetaVideo.videoTime < 1;
            }""", timeout=5_000)
        shown = page.evaluate(VIDEO_MSE_JS)
        assert shown["videoTime"] > before["videoTime"], f"forward: {before} -> {shown}"
        page.wait_for_function("(n) => window.zetaVideo.shown >= n", arg=shown["shown"] + 25,
                               timeout=5_000)
        print(f"  hidden: {span:.2f} s buffered after 16 s; {hidden} -> {shown}", flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        page.evaluate("() => { delete document.visibilityState; window.zetaVideo.hold = false; }")
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_an_unplayable_codec_says_so(page, url, secret):
    # A MIME string the browser refuses: the tile says so in words over it, naming the codec,
    # and plays nothing. Every MIME the node can send (avc1, avc3, vp09) plays in this
    # Chromium, so the test hook zetaVideo.testRefuse (a codec prefix canMse is to refuse)
    # stands in for a browser without VP9.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    service = None
    try:
        page.evaluate("() => { window.zetaVideo.testRefuse = 'vp09'; }")
        service = attach_service(url, secret, mux, **VP9)
        open_video_pane(page)
        note = page.locator("#video .video-stage .video-note")
        expect(note).to_be_visible(timeout=20_000)
        expect(note).to_contain_text("this browser cannot play vp09.", timeout=1_000)
        assert page.evaluate("window.zetaVideo.player") != "mse"
        expect(page.locator(VIDEO_EL)).to_be_hidden()
        assert not errors, f"page errors {errors}"
    finally:
        page.evaluate("() => { delete window.zetaVideo.testRefuse; }")
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


def scenario_a_compressed_service_keeps_its_thumbnails(page, url, secret):
    # Two services on the `vp9` row: the strip's other cell reads its job's `thumb` stream
    # (small JPEGs) and is drawn, and the shown one's cell is drawn from the tile's `<video>`.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    first = second = None
    try:
        first = attach_service(url, secret, mux, name="ZETA TEST 1", **VP9)
        second = attach_service(url, secret, mux, name="ZETA TEST 2", **VP9)
        open_video_pane(page)
        expect(page.locator("#video .video-strip canvas")).to_have_count(2, timeout=15_000)
        page.wait_for_function("() => window.zetaVideo.player === 'mse'", timeout=20_000)
        page.wait_for_function("() => window.zetaVideo.sockets_thumb >= 1", timeout=10_000)
        for job in (first, second):
            page.wait_for_function(
                CANVAS_DRAWN_JS, arg=f'#video .video-strip canvas.video-thumb[data-job="{job}"]',
                timeout=10_000)
        assert not errors, f"page errors {errors}"
    finally:
        for j in (first, second, mux):
            if j:
                stop_job(url, secret, j)


def scenario_a_new_picture_program_starts_the_player_afresh(page, url, secret):
    # The stepping stand-in's timestamps step back at each loop (about 4 s): the node starts
    # the picture's program again, a new generation, whose init carries its number. The
    # tile's player starts afresh on it (a new Media Source), never takes a key of another
    # generation, and the picture plays on.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret, handler="ts_fake_stepping")
    service = None
    try:
        service = open_compressed(page, url, secret, mux)
        first = page.evaluate("window.zetaVideo.generation")
        assert isinstance(first, int) and first >= 1, f"a numbered init: {first}"
        page.wait_for_function(
            "(g) => window.zetaVideo.generation > g && window.zetaVideo.generations >= 1",
            arg=first, timeout=20_000)
        shown = page.evaluate("window.zetaVideo.shown")
        page.wait_for_function("(n) => window.zetaVideo.shown >= n + 25", arg=shown,
                               timeout=15_000)
        seen = page.evaluate("({g: zetaVideo.generation, n: zetaVideo.generations,"
                             " stray: zetaVideo.strayKeys, f: zetaVideo.mseFailures})")
        assert seen["stray"] == 0 and seen["f"] == 0, f"afresh and playing: {seen}"
        print(f"  generations: {first} -> {seen}", flush=True)
        assert not errors, f"page errors {errors}"
    finally:
        if service:
            stop_job(url, secret, service)
        stop_job(url, secret, mux)


# pictureWords (video.js) on the six cases the tile names: stepped down, moved, waiting for a
# lost card, given up, reception damaged and a job that failed; and pictureMissing.
PICTURE_WORDS_JS = """async () => {
  const v = await import('./video.js');
  const run = (context) => ({state: {status: "running"}, context});
  const cases = [
    run({picture: "x264 at half rate (x264 on the CPU kept 0.60 of real time)"}),
    run({picture: "jpeg at full rate (x264 on the CPU kept 0.60 of real time at key pictures only)"}),
    run({picture: "vaapi waits for /dev/dri/renderD129 (lost: amdgpu: context is lost; a new trial clears it)", picture_missing: true}),
    run({picture: "none (jpeg exited: ffmpeg picture exited: <b>gone</b>)", picture_missing: true}),
    run({picture_missing: true, reception: "damaged"}),
    {state: {status: "failed", reason: "av_decode: picture.pipeline nvenc: refused"}, context: {}},
    run({picture: "x264 at half rate (x264 on the CPU kept 0.60 of real time)", picture_missing: true}),
  ];
  // A dismissed job stays hidden while it is listed failed; relaunched (running) or gone, its
  // id is forgotten, so a second failure shows again.
  const failed = (id, started_ns, reason = "r") =>
    ({id, state: {status: "failed", reason}, context: {service: {started_ns}}});
  const first = failed("a", 1);
  const dismissed = new Set([v.failureOf(first), v.failureOf(failed("b", 1)), "c||r"]);
  // "a" failed the same way since; "b" was relaunched and is running; "c" is gone.
  const now = [first, {id: "b", state: {status: "running"}, context: {}}];
  // "a" relaunched under its id and failed again before any poll saw it run: another run.
  const again = [failed("a", 2)];
  const many = new Set(Array.from({length: 100}, (_, i) => v.failureOf(failed(`j${i}`, 1))));
  const listed = [...many].map((f) => failed(f.split("|")[0], 1));
  return {
    words: cases.map((j) => v.pictureWords(j)),
    missing: cases.map((j) => v.pictureMissing(j)),
    quiet: [v.pictureWords(run({})), v.pictureWords(run({}), true), v.pictureMissing(run({reception: "damaged"}))],
    dismissed: [...v.stillDismissed(dismissed, now)].map((f) => f.split("|")[0]),
    again: [...v.stillDismissed(dismissed, again)].length,
    bounded: v.stillDismissed(many, listed).size,
    // A tile just opened (at 1000) after another showed its last picture at 500: the first
    // picture's grace (10 s), not 3 s from the other's; then 3 s after its own last.
    stuck: [v.isStuck(500, 1000, 4500), v.isStuck(null, 1000, 10_500), v.isStuck(null, 1000, 11_000),
            v.isStuck(2000, 1000, 4500), v.isStuck(2000, 1000, 5000)],
  };
}"""


def scenario_a_slow_picture_says_why_under_its_tile_and_its_cell_is_marked(page, url, secret):
    # A service on the operator's `slow` row (x264 at a third of real time) falls behind: the
    # node steps it down, and the words under its tile say where and why. Beside it a service
    # that keeps up is shown, and the slow one's cell in the strip is marked `no picture`
    # (its main picture missing) with the same words, whatever its thumbnails do.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    slow = steady = None
    try:
        slow = attach_service(url, secret, mux, name="ZETA TEST 1", width=640, rate=None,
                              pipeline="slow")
        open_video_pane(page)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", slow, timeout=10_000)
        words = page.locator("#video .video-words .text")
        expect(words).to_contain_text("slow at half rate (slow on the CPU kept 0.", timeout=40_000)
        expect(words).to_contain_text("of real time)")
        print(f"  under the tile: {words.text_content()}", flush=True)
        steady = attach_service(url, secret, mux, name="ZETA TEST 2")
        page.evaluate("window.zetaTest.poll()")
        page.locator(f'#video .video-strip canvas.video-thumb[data-job="{steady}"]').click(
            timeout=15_000)
        cell = page.locator(f'#video .video-strip .thumb-cell[data-job="{slow}"]')
        expect(cell).to_have_class(re.compile(r"\bmissing\b"), timeout=15_000)
        expect(cell.locator(".words")).to_contain_text("slow at ", timeout=5_000)
        steady_cell = page.locator(f'#video .video-strip .thumb-cell[data-job="{steady}"]')
        expect(steady_cell).not_to_have_class(re.compile(r"\bmissing\b"))
        assert not errors, f"page errors {errors}"
    finally:
        for j in (slow, steady):
            if j:
                stop_job(url, secret, j)
        stop_job(url, secret, mux)


def scenario_a_failed_service_keeps_its_tile_and_says_why(page, url, secret):
    # A service named on `nvenc`, which the node refuses while cards are reserved (the test
    # node reserves them), fails at start. Its tile stays, dimmed, with the job's reason in
    # words, and its cell is marked `failed`, until it is dismissed; the pane does not fall to
    # "Select a service". And pictureWords' six cases, as the tile says them.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    failed = None
    try:
        assert page.evaluate(PICTURE_WORDS_JS) == {
            "words": [
                "x264 at half rate (x264 on the CPU kept 0.60 of real time)",
                "jpeg at full rate (x264 on the CPU kept 0.60 of real time at key pictures only)",
                "vaapi waits for /dev/dri/renderD129 (lost: amdgpu: context is lost; a new trial "
                "clears it)",
                "no picture: jpeg exited: ffmpeg picture exited: <b>gone</b>",
                "reception damaged",
                "failed: av_decode: picture.pipeline nvenc: refused",
                "no picture; x264 at half rate (x264 on the CPU kept 0.60 of real time)",
            ],
            "missing": [False, False, True, True, True, True, True],
            "quiet": [None, "no pictures shown", False],
            "dismissed": ["a"],
            "again": 0,
            "bounded": 64,
            "stuck": [False, False, True, False, True],
        }
        failed = attach_service(url, secret, mux, name="ZETA TEST 1", width=640, rate=None,
                                pipeline="nvenc")

        def status():
            record = next((j for j in http_json(url, secret, "/op", {"op": "job_list"})["value"]
                           if j["id"] == failed), None)
            return (record or {}).get("state", {}).get("status") == "failed" and record

        record = wait_until(status, 15, f"service {failed} fails")
        reason = record["state"]["reason"]
        open_video_pane(page)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", failed, timeout=10_000)
        words = page.locator("#video .video-words .text")
        expect(words).to_have_text(f"failed: {reason}", timeout=10_000)
        expect(page.locator("#video .video-stage")).to_have_class(re.compile(r"\bfailed\b"))
        expect(page.locator("#video .video-status .text")).to_contain_text("failed")
        cell = page.locator(f'#video .video-strip .thumb-cell[data-job="{failed}"]')
        expect(cell).to_have_class(re.compile(r"\bfailed\b"), timeout=5_000)
        # Still there after polls.
        for _ in range(3):
            page.evaluate("window.zetaTest.poll()")
            time.sleep(0.5)
        expect(words).to_have_text(f"failed: {reason}")
        print(f"  under the tile: failed: {reason}", flush=True)
        page.locator("#video button.video-dismiss").click()
        expect(cell).to_have_count(0, timeout=5_000)
        expect(page.locator("#video .video-words")).to_be_hidden()
        assert not errors, f"page errors {errors}"
    finally:
        if failed:
            stop_job(url, secret, failed)
        stop_job(url, secret, mux)


# The boxes of the stage, the words line and the strip's cells (x, y, width, height).
BOXES_JS = """() => {
  const box = (el) => { const r = el.getBoundingClientRect(); return [r.x, r.y, r.width, r.height]; };
  const cells = {};
  for (const c of document.querySelectorAll('#video .video-strip .thumb-cell')) cells[c.dataset.job] = box(c);
  return {stage: box(document.querySelector('#video .video-stage')),
          words: box(document.querySelector('#video .video-words')), cells};
}"""


def scenario_words_under_a_tile_never_resize_it(page, url, secret):
    # A service that plays (no words) and one that failed (its reason under its tile and in
    # its cell): choosing one, then the other, the stage and the words line keep their boxes,
    # and the two cells are the same height, words or none.
    if not need_ffmpeg():
        return
    errors = page_errors(page)
    mux = start_multiplex(page, url, secret)
    steady = failed = None
    try:
        steady = attach_service(url, secret, mux, name="ZETA TEST 2")
        failed = attach_service(url, secret, mux, name="ZETA TEST 1", width=640,
                                pipeline="nvenc")
        open_video_pane(page)
        cell = lambda job: page.locator(  # noqa: E731
            f'#video .video-strip canvas.video-thumb[data-job="{job}"]')
        expect(cell(steady)).to_be_visible(timeout=15_000)
        expect(cell(failed)).to_be_visible(timeout=15_000)
        words = page.locator("#video .video-words")
        cell(steady).click()
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", steady, timeout=5_000)
        expect(words).to_be_hidden(timeout=10_000)
        quiet = page.evaluate(BOXES_JS)
        cell(failed).click()
        expect(words).to_be_visible(timeout=5_000)
        expect(words).to_contain_text("failed: ")
        said = page.evaluate(BOXES_JS)
        assert said["stage"] == quiet["stage"], f"the stage moved: {quiet} -> {said}"
        assert said["words"] == quiet["words"], f"the words line moved: {quiet} -> {said}"
        heights = {job: said["cells"][job][3] for job in (steady, failed)}
        assert heights[steady] == heights[failed], f"cells differ: {heights}"
        assert quiet["cells"][steady][3] == said["cells"][steady][3]
        # Dismissed from the keyboard: the stage is cleared of it and the focus goes on.
        page.locator("#video button.video-dismiss").focus()
        page.keyboard.press("Enter")
        expect(page.locator(f'#video .video-strip .thumb-cell[data-job="{failed}"]')).to_have_count(
            0, timeout=5_000)
        expect(page.locator("#video canvas.video-main")).to_have_attribute(
            "data-job", steady, timeout=5_000)
        focused = page.evaluate("document.activeElement?.dataset?.job ?? null")
        assert focused == steady, f"focus on the next tile: {focused}"
        assert not errors, f"page errors {errors}"
    finally:
        for j in (failed, steady):
            if j:
                stop_job(url, secret, j)
        stop_job(url, secret, mux)


def scenario_the_picture_clock_never_freezes_the_queue(page, url, secret):
    # video.js's choice of clock and its queue's bounds, simulated (no sockets): pictures come
    # at 25 or 50 a second and are drawn by clockChooser, trimCount and dueIndex on a 4 ms
    # frame clock while the sound clock trails them. From the first picture shown, no interval
    # between two is over two pictures' time and no shown picture is older than one before it:
    # - a steady trail of 0.1 to 3 s: the sound clock below SOUND_TRAIL_MAX_NS, the arrival
    #   clock above it;
    # - a trail stepping 0.1 s -> 3 s -> 1.5 s -> 0.1 s: back on the sound clock by the end of
    #   the 1.5 s step (it joins at SLEW_RATE after SETTLE_MS in range);
    # - a trail swinging 2.0 s / 2.1 s (just inside and outside the limit) every 200 ms for 5 s:
    #   at most one switch, as an in-range spell of 200 ms is shorter than SETTLE_MS.
    login(page, url, secret)
    r = page.evaluate("""async () => {
      const v = await import('./video.js');
      const NS = 1e9, BASE = 1.8e18;
      const run = (fps, trail, end) => {
        const c = v.clockChooser();
        let queue = [], next = 0, shown = [], last = null, gap = 0, back = 0, clockAt = {};
        for (let t = 0; t < end; t += 0.004) {
          while (next <= t) {
            queue.push({startNs: BASE + next * NS});
            next += 1 / fps;
            queue.splice(0, v.trimCount(queue));
          }
          const soundNs = trail(t) === null ? null : BASE + (t - trail(t)) * NS;
          const arrivalNs = BASE + (t - v.ARRIVAL_HOLD_MS / 1000) * NS;
          const k = c.pick(queue, soundNs, arrivalNs, t * 1000);
          clockAt[Math.round(t * 10)] = k.clock;
          const i = k.ns === null ? -1 : v.dueIndex(queue, k.ns);
          if (i < 0) continue;
          const pic = queue[i].startNs;
          queue.splice(0, i + 1);
          if (shown.length && pic <= shown[shown.length - 1]) back++;
          shown.push(pic);
          if (last !== null) gap = Math.max(gap, t - last);
          last = t;
        }
        return {fps, shown: shown.length, gapMs: Math.round(gap * 1000), back,
                switches: c.switches, clockAt};
      };
      const out = {steady: [], steps: [], swing: []};
      for (const fps of [25, 50]) {
        for (const tr of [0.1, 0.5, 1.0, 1.5, 1.95, 2.5, 3.0]) {
          out.steady.push({trail: tr, ...run(fps, () => tr, 6)});
        }
        const steps = (t) => t < 2 ? 0.1 : t < 5 ? 3 : t < 11 ? 1.5 : 0.1;
        out.steps.push(run(fps, steps, 13));
        const swing = (t) => t < 1 ? 0.1 : Math.floor((t - 1) / 0.2) % 2 ? 2.1 : 2.0;
        out.swing.push(run(fps, swing, 6));
      }
      return {out, limitS: v.SOUND_TRAIL_MAX_NS / NS, queueMax: v.QUEUE_MAX};
    }""")
    out, limit = r["out"], r["limitS"]
    assert r["queueMax"] >= 50 * limit, f"the queue holds the trail at 50/s: {r['queueMax']}"
    for run in out["steady"] + out["steps"] + out["swing"]:
        frame = 1000 / run["fps"]
        summary = {k: run[k] for k in run if k != "clockAt"}
        assert run["gapMs"] <= 2 * frame, f"no interval over two pictures: {summary}"
        assert run["back"] == 0, f"no picture older than one shown: {summary}"
    def at(run, t):
        return run["clockAt"][str(round(t * 10))]

    for run in out["steady"]:
        want = "sound" if run["trail"] < limit else "arrival"
        late = {at(run, t) for t in (4.0, 5.0, 5.9)}
        assert run["shown"] >= 0.8 * run["fps"] * (6 - min(run["trail"], 2.1) - 0.5), \
            f"pictures kept coming: {run['shown']} at {run['fps']}/s, trail {run['trail']} s"
        assert late == {want}, f"the {want} clock at a trail of {run['trail']} s: {late}"
    for run in out["steps"]:
        seen = [at(run, t) for t in (1.9, 4.9, 10.9, 12.9)]
        assert seen == ["sound", "arrival", "sound", "sound"], \
            f"the clocks through the steps: {seen}, {run['switches']} switches"
    for run in out["swing"]:
        assert run["switches"] <= 1, f"a trail swinging at the limit switches once: {run}"


def scenario_decode_video_greys_when_the_box_is_too_wide(page, url, secret):
    # Video stands with the fitting decoders on a box at least its row's narrowest wide
    # (modes_list `min_hz`; it starts on the box as drawn), under `elsewhere` on a narrower
    # one, and is greyed, its title the lease's words, when the radio's cap
    # is under the box. The waterfall shows at most the capture's own width, so a real box is
    # never wider than the file's cap (asserted: its rate): the page is told a cap between the
    # middle box and the widest one.
    row = mode_rows(url, secret)["video_decode"]
    need = row["band"].get("min_hz") or row["band"]["bandwidth_hz"]
    full = current_capture(url, secret, "video")["bandwidth_hz"]
    cap = int(0.88 * full)

    def route(r):
        if '"source_list"' not in (r.request.post_data or ""):
            return r.continue_()
        resp = r.fetch()
        data = resp.json()
        for src in data.get("value") or []:
            src.setdefault("capabilities", {})["max_bandwidth_hz"] = {"asserted": cap}
        return r.fulfill(response=resp, body=json.dumps(data))

    page.route("**/op", route)
    try:
        select_source(page, url, secret, "video")
        wait_span(page, MENU_SPAN_S)
        drag_menu(page, 0.02, 0.98)
        assert box_of(page)[1] > cap, f"wide box {box_of(page)} cap {cap}"
        item = menu_item(page, "video")
        expect(item).to_have_attribute("aria-disabled", "true", timeout=10_000)
        title = item.get_attribute("title")
        assert title.startswith("insufficient bandwidth") and "(measured at open)" not in title, \
            title
        close_menu(page)
        drag_menu(page, 0.10, 0.90)
        assert need <= box_of(page)[1] < cap, f"middle box {box_of(page)} need {need} cap {cap}"
        item = menu_item(page, "video")
        expect(item).not_to_have_attribute("aria-disabled", "true")
        assert item.get_attribute("title") is None
        close_menu(page)
        drag_menu(page, 0.40, 0.60)
        assert box_of(page)[1] < need, f"narrow box {box_of(page)} need {need}"
        wait_until(lambda: menu_side(page, "video") == "elsewhere", 5.0, "Video elsewhere")
        close_menu(page)
    finally:
        page.unroute("**/op", route)


def scenario_a_measuring_source_shows_its_notice(page, url, secret):
    # The e2e nodes run file sources only (a worker needs a soapy build), so the page is
    # told that `tone`'s worker is measuring its link while `measuring` is on.
    measuring = {"on": True}
    worker = {"pid": 1, "restarts": 1, "since_ns": None, "transport": None,
              "transport_dropped": 0,
              "starting": {"what": "measuring", "detail": "12-bit at 30720000 Hz",
                           "step": 2, "of": 6, "eta_ms": 30000}}
    notice = "measuring the link: 12-bit at 30720000 Hz, 2 of 6, up to 30 s"

    def route(r):
        if '"source_list"' not in (r.request.post_data or "") or not measuring["on"]:
            return r.continue_()
        resp = r.fetch()
        data = resp.json()
        for src in data.get("value") or []:
            if src.get("id") == "tone":
                src["worker"] = worker
        return r.fulfill(response=resp, body=json.dumps(data))

    tab = '.src-tab[data-id="tone"]'
    note = page.locator(f"{tab} .starting")
    themes = sorted(os.listdir(os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(
        os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))), "themes")))
    page.route("**/op", route)
    try:
        select_source(page, url, secret, "tone")
        page.evaluate("window.zetaTest.poll()")
        expect(note).to_be_visible(timeout=10_000)
        expect(note).to_have_text(notice)
        assert notice in page.get_attribute(tab, "title"), page.get_attribute(tab, "title")
        # Not a fault: the tab is not marked as one.
        assert "fault" not in (page.get_attribute(tab, "class") or "").split()
        # Shown in every theme, on the selected tab and on another's.
        for theme in themes:
            run_cmd(page, f"view set theme {theme}")
            expect(page.locator("html")).to_have_attribute("data-theme", theme)
            for selected in ("tone", "aprs"):
                page.click(f'.src-tab[data-id="{selected}"]')
                expect(page.locator(f'.src-tab[data-id="{selected}"]')).to_have_attribute(
                    "aria-selected", "true")
                expect(note).to_be_visible()
                assert page.evaluate(
                    "(sel) => document.querySelector(sel).offsetParent !== null",
                    f"{tab} .starting"), (theme, selected)
        measuring["on"] = False
        page.evaluate("window.zetaTest.poll()")
        expect(note).to_have_count(0, timeout=10_000)
        assert notice not in page.get_attribute(tab, "title")
    finally:
        page.unroute("**/op", route)
        run_cmd(page, "view reset")


def scenario_run_link_diagnostics(page, url, secret):
    # As in the scenario above, the e2e nodes run file sources only: the page is told that
    # `tone` has a worker (its latest hello measured one 16-bit depth at 20.48 Msps), and
    # `source_measure` is answered here as zeta-ws answers an `ok` and a `conflict`.
    since = 1_000_000
    depth = {"bits": 16, "lossless": True, "max_bandwidth_hz": {"measured": 20_480_000}}
    st = {
        "worker": {"pid": 1, "restarts": 1, "since_ns": since, "transport": None,
                   "transport_dropped": 0, "starting": None, "attachment": "usb:2-1.4@5000",
                   "link_measure": {"max_bandwidth_hz": {"measured": 20_480_000},
                              "depths": [depth], "at_speed": "5000"}},
        "answer": None,
        "sent": [],
    }

    def route(r):
        body = r.request.post_data or ""
        if '"source_measure"' in body:
            st["sent"].append(json.loads(body))
            if st["answer"] is None:
                return r.fulfill(status=200, content_type="application/json",
                                 body=json.dumps({"result": "ok"}))
            return r.fulfill(status=422, content_type="application/json",
                             body=json.dumps(st["answer"]))
        if '"source_list"' not in body:
            return r.continue_()
        resp = r.fetch()
        data = resp.json()
        for src in data.get("value") or []:
            if src.get("id") == "tone":
                src["worker"] = st["worker"]
        return r.fulfill(response=resp, body=json.dumps(data))

    def sent(n):
        # Route handlers run while Playwright waits, so wait in the page.
        for _ in range(100):
            if len(st["sent"]) >= n:
                return st["sent"][n - 1]
            page.wait_for_timeout(100)
        raise AssertionError(f"source_measure #{n} never sent: {st['sent']}")

    tab = '.src-tab[data-id="tone"]'
    button = page.locator("#src-menu .link-diag")
    job = None
    page.route("**/op", route)
    try:
        select_source(page, url, secret, "tone")
        # The entry shows under the tab of a source with a worker (once a poll says so,
        # the pointer already on the tab), and only there.
        page.hover(tab)
        page.evaluate("window.zetaTest.poll()")
        expect(button).to_be_visible(timeout=5_000)
        expect(button).to_have_text("Run link diagnostics")
        expect(button).to_have_attribute(
            "title", "measures the rates this radio's link sustains: about a minute, "
            "the host will be busy")
        page.hover('.src-tab[data-id="aprs"]')
        expect(button).to_be_hidden(timeout=5_000)
        page.hover(tab)
        expect(button).to_be_visible(timeout=5_000)
        button.click()
        op = sent(1)
        assert op == {"op": "source_measure", "source": "tone", "replace": []}, op
        expect(page.locator("#transcript")).to_contain_text(
            "measuring tone again: about a minute, the host will be busy", timeout=5_000)
        # The respawn measures: the notice shows, and no result yet.
        st["worker"] = dict(st["worker"], pid=None, since_ns=None, link_measure=None,
                            starting={"what": "measuring", "detail": "as asked: 16-bit at "
                                      "30720000 Hz", "step": 1, "of": 6, "eta_ms": 36000})
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f"{tab} .starting")).to_be_visible(timeout=10_000)
        result = "link diagnostics tone: 16-bit 20.48 → 30.72 Msps; in force now, the record is set once a run"
        expect(page.locator("#transcript")).not_to_contain_text("link diagnostics tone")
        # Its hello: a later since_ns, no start, the new figure.
        st["worker"] = dict(st["worker"], pid=2, since_ns=since + 1, starting=None,
                            link_measure={"max_bandwidth_hz": {"measured": 30_720_000},
                                    "depths": [dict(depth, max_bandwidth_hz={
                                        "measured": 30_720_000})],
                                    "at_speed": "5000"})
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator("#transcript .line", has_text=result)).to_have_count(
            1, timeout=10_000)
        expect(page.locator(f"{tab} .starting")).to_have_count(0)
        # A conflict offers the usual stop and retry, the retry naming the holder.
        job = start_job(url, secret, "passthrough", "tone", 100_000_000, 10_000)
        st["answer"] = {"error": "conflict", "source": "tone", "holders": [job],
                        "current": {"center_hz": 100_000_000, "bandwidth_hz": 48_000},
                        "options": []}
        page.evaluate("window.zetaTest.poll()")
        page.hover(tab)
        expect(button).to_be_visible(timeout=5_000)
        button.click()
        sent(2)
        line = page.locator("#transcript .line.error",
                            has_text=re.compile(rf"conflict: source tone held by passthrough {job}"))
        expect(line).to_have_count(1, timeout=10_000)
        retry = line.locator("button", has_text=f"stop passthrough {job[-6:]} and retry")
        expect(retry).to_have_count(1)
        st["answer"] = None
        retry.click()
        op = sent(3)
        assert op == {"op": "source_measure", "source": "tone", "replace": [job]}, op
    finally:
        page.unroute("**/op", route)
        if job:
            stop_job(url, secret, job)


INPUT_OPTIONS = [{"channel": c, "antenna": a} for c in (0, 1) for a in ("TX/RX", "RX2")]
INPUT_TITLE = "every job on this radio hears the new input after a short gap"


def input_route(st):
    """An `**/op` route for the scenarios below: as above, the e2e nodes run file sources
    only, so `tone`'s `source_list` record gets `st["worker"]` and `st["input"]`, and
    `source_set_input` is answered here as zeta-ws answers it (the record then reports the
    new input); each one sent is kept in `st["sent"]`."""
    def route(r):
        body = r.request.post_data or ""
        if '"source_set_input"' in body:
            op = json.loads(body)
            st["sent"].append(op)
            current = {"channel": op["channel"], "antenna": op["antenna"]}
            st["input"] = {"current": current, "options": INPUT_OPTIONS}
            return r.fulfill(status=200, content_type="application/json",
                             body=json.dumps({"result": "source_input", "value": st["input"]}))
        if '"source_list"' not in body:
            return r.continue_()
        resp = r.fetch()
        data = resp.json()
        for src in data.get("value") or []:
            if src.get("id") == "tone":
                src["worker"] = st["worker"]
                src["input"] = st["input"]
        return r.fulfill(response=resp, body=json.dumps(data))
    return route


def input_sent(page, st, n):
    # Route handlers run while Playwright waits, so wait in the page.
    for _ in range(100):
        if len(st["sent"]) >= n:
            return st["sent"][n - 1]
        page.wait_for_timeout(100)
    raise AssertionError(f"source_set_input #{n} never sent: {st['sent']}")


def scenario_source_input_switches(page, url, secret):
    st = {"worker": None, "sent": [],
          "input": {"current": {"channel": 0, "antenna": "RX2"}, "options": INPUT_OPTIONS}}
    tab = '.src-tab[data-id="tone"]'
    options = page.locator("#src-menu .inputs .input-option")
    page.route("**/op", input_route(st))
    try:
        select_source(page, url, secret, "tone")
        # The box shows under the tab of a source with an input, with no worker record.
        page.hover(tab)
        page.evaluate("window.zetaTest.poll()")
        expect(options).to_have_count(4, timeout=5_000)
        expect(page.locator("#src-menu .inputs")).to_contain_text("Input")
        # No worker: the box offers no link diagnostics.
        expect(page.locator("#src-menu .link-diag")).to_be_hidden()
        expect(options).to_have_text(["ch 0 · TX/RX", "ch 0 · RX2", "ch 1 · TX/RX", "ch 1 · RX2"])
        for i in range(4):
            expect(options.nth(i)).to_have_attribute("title", INPUT_TITLE)
        current = page.locator('#src-menu .input-option[aria-current="true"]')
        expect(current).to_have_count(1)
        expect(current).to_have_text("ch 0 · RX2")
        expect(current).to_be_disabled()
        expect(page.locator(f'{tab} .health .v[data-field="in"]')).to_have_text("0·RX2")
        pick = page.locator('#src-menu .input-option[data-channel="1"][data-antenna="RX2"]')
        expect(pick).to_be_enabled()
        pick.click()
        op = input_sent(page, st, 1)
        assert op == {"op": "source_set_input", "source": "tone", "channel": 1,
                      "antenna": "RX2"}, op
        expect(page.locator("#src-menu")).to_be_hidden(timeout=5_000)
        expect(page.locator("#transcript .line", has_text="input tone: ch 1 RX2")).to_have_count(
            1, timeout=5_000)
        # The next poll reports the new input: the mark moves, and the health follows.
        page.evaluate("window.zetaTest.poll()")
        expect(page.locator(f'{tab} .health .v[data-field="in"]')).to_have_text(
            "1·RX2", timeout=10_000)
        assert "in 1·RX2" in page.get_attribute(tab, "title"), page.get_attribute(tab, "title")
        page.hover('.src-tab[data-id="aprs"]')
        page.hover(tab)
        expect(current).to_have_text("ch 1 · RX2", timeout=5_000)
        expect(current).to_be_disabled()
        expect(options.nth(1)).to_be_enabled()
        assert len(st["sent"]) == 1, st["sent"]
    finally:
        page.unroute("**/op")


def scenario_source_without_input_has_no_group(page, url, secret):
    worker = {"pid": 1, "restarts": 0, "since_ns": 1_000_000, "transport": None,
              "transport_dropped": 0, "starting": None, "attachment": None,
              "link_measure": None}
    st = {"worker": worker, "sent": [],
          "input": {"current": {"channel": 0, "antenna": "RX2"}, "options": INPUT_OPTIONS}}
    menu = page.locator("#src-menu")
    page.route("**/op", input_route(st))
    try:
        select_source(page, url, secret, "tone")
        page.hover('.src-tab[data-id="tone"]')
        page.evaluate("window.zetaTest.poll()")
        expect(menu.locator(".inputs")).to_have_count(1, timeout=5_000)
        # The record loses its input (`null`): the box stays for the worker, without the group.
        st["input"] = None
        page.evaluate("window.zetaTest.poll()")
        expect(menu.locator(".inputs")).to_have_count(0, timeout=5_000)
        expect(menu.locator(".link-diag")).to_be_visible()
        expect(page.locator('.src-tab[data-id="tone"] .health .v[data-field="in"]')
               ).to_have_count(0)
        # A source with neither a worker nor an input shows no box.
        page.hover('.src-tab[data-id="aprs"]')
        expect(menu).to_be_hidden(timeout=5_000)
        page.wait_for_timeout(500)
        expect(menu).to_be_hidden()
    finally:
        page.unroute("**/op")


def scenario_source_input_command(page, url, secret):
    st = {"worker": None, "sent": [],
          "input": {"current": {"channel": 0, "antenna": "RX2"}, "options": INPUT_OPTIONS}}
    page.route("**/op", input_route(st))
    try:
        select_source(page, url, secret, "tone")
        run_cmd(page, "source input 1 RX2")
        op = input_sent(page, st, 1)
        assert op == {"op": "source_set_input", "source": "tone", "channel": 1,
                      "antenna": "RX2"}, op
        expect(page.locator("#transcript .line.note:not(.error)",
                            has_text="input tone: ch 1 RX2")).to_have_count(1, timeout=5_000)
        # A port name with a space: every word after the channel is the name.
        run_cmd(page, "source input 1 LNA W")
        op = input_sent(page, st, 2)
        assert op == {"op": "source_set_input", "source": "tone", "channel": 1,
                      "antenna": "LNA W"}, op
        expect(page.locator("#transcript .line.note:not(.error)",
                            has_text="input tone: ch 1 LNA W")).to_have_count(1, timeout=5_000)
        run_cmd(page, "source input 1")
        expect(page.locator("#transcript .line.note.error",
                            has_text="source input: expected <channel> <antenna>")
               ).to_have_count(1, timeout=5_000)
        assert len(st["sent"]) == 2, st["sent"]
    finally:
        page.unroute("**/op")


def scenarios():
    return [(name[len("scenario_"):], fn) for name, fn in globals().items()
            if name.startswith("scenario_") and callable(fn)]


# With `ZETA_UI_SHARD=<i>/<n>`, ui.rs runs the scenarios in n shards at once, each against
# its own set of nodes: shard i runs the i-th contiguous block of `scenarios()` (definition
# order), the blocks starting at these scenarios. A block's first scenario runs on a fresh
# node, so it must pass alone (as with `ZETA_UI_ONLY`). Rebalance from the `PASS <name>
# (<s> s)` times so each block takes about the same time. 4: rebalanced from a profile of a
# five-shard run and never run whole as four; 5 is the default (ui.rs SHARDS), the layout the
# whole suite last ran green in.
SHARD_STARTS = {
    1: [],
    2: ["menu_entry_table_is_whole"],
    3: ["coarse_layer_paints_outside_the_capture",
        "subjects_follow_every_job_on_another_source"],
    4: ["kiwi_zoom_is_anchored_on_the_pointer", "job_menu_offers_next_steps_from_outline_and_row",
        "a_dimmed_subject_relights"],
    5: ["wide_view_moves_on_every_drag",
        "the_first_box_entry_is_the_choice", "mix_active_before_the_socket_opens_still_lights",
        "explore_what_is_this_and_delete"],
}


def shard(todo, spec):
    """The block of `todo` that shard `spec` (`<i>/<n>`, 0-based i) runs (SHARD_STARTS)."""
    i, n = (int(x) for x in spec.split("/"))
    names = [name for name, _ in todo]
    starts = SHARD_STARTS.get(n)
    assert starts is not None and 0 <= i < n, \
        f"no shard {spec}: SHARD_STARTS has {list(SHARD_STARTS)}"
    cuts = [0] + [names.index(s) for s in starts] + [len(todo)]
    assert cuts == sorted(cuts), f"SHARD_STARTS[{n}] out of definition order: {starts}"
    return todo[cuts[i]:cuts[i + 1]]


# Collects the page's Content-Security-Policy violations (checked after every scenario).
CSP_WATCH_JS = """
window.__cspViolations = [];
document.addEventListener('securitypolicyviolation', (e) => {
  window.__cspViolations.push(`${e.violatedDirective} ${e.blockedURI}`);
});
"""


class LineTimes:
    """With `ZETA_UI_PROFILE=<file>`: the wall time each line of this file took, per scenario.

    A line's time runs from its `line` event to the next event in its frame, so a helper's
    line counts inside the line that called it too. `report` appends the slowest lines."""

    def __init__(self, path):
        self.out = open(path, "a")
        self.acc, self.at = {}, {}

    def _local(self, frame, event, _arg):
        now = time.monotonic()
        if event in ("line", "return"):
            prev = self.at.pop(id(frame), None)
            if prev is not None:
                key = (frame.f_code.co_name, prev[0])
                self.acc[key] = self.acc.get(key, 0.0) + now - prev[1]
            if event == "line":
                self.at[id(frame)] = (frame.f_lineno, now)
        return self._local

    def _global(self, frame, _event, _arg):
        return self._local if frame.f_code.co_filename == __file__ else None

    def start(self):
        self.acc.clear()
        self.at.clear()
        sys.settrace(self._global)

    def report(self, name, took_s):
        sys.settrace(None)
        self.out.write(f"== {name} {took_s:.1f} s\n")
        for (fn, line), dt in sorted(self.acc.items(), key=lambda kv: -kv[1])[:10]:
            if dt >= 0.25:
                self.out.write(f"  {dt:6.2f} {fn}:{line}\n")
        self.out.flush()


def main(argv):
    if len(argv) < 3:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    url, secret = argv[1].rstrip("/"), argv[2]
    todo = scenarios()
    if len(argv) > 3:
        want = {w.strip().removeprefix("scenario_") for w in argv[3].split(",")}
        todo = [(n, f) for n, f in todo if n in want]
        if len(todo) != len(want):
            print(f"no scenario {argv[3]!r}; known: {[n for n, _ in scenarios()]}",
                  file=sys.stderr)
            return 2
    if os.environ.get("ZETA_UI_SHARD"):
        todo = shard(todo, os.environ["ZETA_UI_SHARD"])
    profile = LineTimes(os.environ["ZETA_UI_PROFILE"]) if os.environ.get("ZETA_UI_PROFILE") \
        else None
    with sync_playwright() as pw:
        browser = pw.chromium.launch(headless=True, args=CHROMIUM_ARGS)
        try:
            for name, fn in todo:
                ctx = browser.new_context(viewport=WIDE)
                ctx.set_default_timeout(TIMEOUT_MS)
                ctx.add_init_script(CSP_WATCH_JS)
                ctx.route(TILE_HOSTS, lambda r: r.abort())
                page = ctx.new_page()
                console = []
                page.on("console", lambda m: console.append(f"{m.type}: {m.text}")
                        if m.type == "error" else None)
                page.on("pageerror", lambda e: console.append(f"pageerror: {e}"))
                started = time.monotonic()
                try:
                    if profile:
                        profile.start()
                    try:
                        fn(page, url, secret)
                    finally:
                        if profile:
                            profile.report(name, time.monotonic() - started)
                    if not page.is_closed() and page.url.startswith(url):
                        seen = page.evaluate("window.__cspViolations || []")
                        assert not seen, f"Content-Security-Policy violations: {seen}"
                except Exception as e:  # noqa: BLE001 - report any failure with its scenario
                    print(f"FAIL {name}: {type(e).__name__}: {e}")
                    for line in console:
                        print(f"  console {line}")
                    return 1
                finally:
                    # A route handler still running after its scenario returned
                    # (a fetch in flight) must not raise TargetClosedError out of
                    # the harness: take the routes down first, ignoring errors.
                    for target in (*ctx.pages, ctx):
                        try:
                            target.unroute_all(behavior="ignoreErrors")
                        except Exception:  # noqa: BLE001 - teardown only
                            pass
                    ctx.close()
                print(f"PASS {name} ({time.monotonic() - started:.1f} s)")
        finally:
            browser.close()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))

