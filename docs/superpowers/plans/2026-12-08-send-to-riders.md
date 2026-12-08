# Send to between a rider and its demodulator: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The job menu's Send to leads from broadcast FM audio to RDS and from a standalone RDS job to the audio, read from the mode rows' `rides`.

**Architecture:** Page only. `actions.js`'s `sendToSub` gains rider elements (moved from the `ride` entry) and demodulator elements; the runs use the menu host's existing `attachRider` and `startJob`.

**Tech Stack:** the page's plain JavaScript modules (`crates/zeta-ui/web`), the Playwright scenarios in `crates/zeta-ui/tests/e2e/ui.py`.

**Spec:** `docs/superpowers/specs/2026-12-08-send-to-riders-design.md`

## Global Constraints

- No node, op or mode-row change.
- No RDS-specific code: read `rides.with` and `builtin`.
- Labels: a rider by its `label`, else its `name` (`RDS`); a demodulator by its box entry's label (`FM broadcast audio`).
- The scenario `a_running_wfm_demod_offers_its_riders` keeps its name.

## Review Focus

- An owned (watch's) demodulator still offers its riders, but no handler siblings.
- A demodulator whose riders are all attached has no Send to.
- A standalone RDS job with the audio already running at its centre does not offer it again.
- An attached RDS job and a replay offer no demodulator.
- A mode with handlers and `rides.with` (RDS with OnAir) lists both, handlers first.

Each is asserted in Task 1's scenarios.

---

### Task 1: Send to lists riders and demodulators

**Files:**
- Modify: `crates/zeta-ui/web/actions.js` (header comments, `sendToSub`, the `ride` and `send_to` entries)
- Modify: `crates/zeta-ui/web/menu.js` (header comment only, where it names the ride entry)
- Test: `crates/zeta-ui/tests/e2e/ui.py`

**Interfaces:**
- Consumes: `host.attachRider(job, kind)`, `host.startJob(action, sel)`, `riders(c)`.
- Produces: `sendToSub(c)` elements `{key, label, run}` or `{key, label, disabled: true, title}`; rider keys are row ids, demodulator keys the demodulator kind.

- [ ] **Step 1:** Rework `scenario_a_running_wfm_demod_offers_its_riders` and `RIDE_VARIANTS_JS` to read the `send_to` submenu (`.ctx-sub[data-for="send_to"] .ctx-item[data-mode="rds_decode"]`, text `RDS`, greyed with `title`), assert no `data-action="ride"` item, and that Send to is gone once the rider rides. Drop `ride` from `MENU_ACTION_IDS`.
- [ ] **Step 2:** Add `scenario_a_standalone_rider_job_sends_to_its_demodulator`: an `rds_decode` job on source `rds` at `RDS_CENTER_HZ`, 200 kHz; its Send to holds `FM broadcast audio` (`data-mode="wfm_demod"`); the click sends `job_start` `wfm_demod` at that centre, 200 kHz, `deviation_hz` 75000, with no `beside`; the RDS job still runs with no `input`; with the audio running the element is gone. Plus the table cases through `actions.js` imported on the page: attached job none, replay none, an owned demodulator riders only.
- [ ] **Step 3:** Run both with `ZETA_UI_ONLY`; expect FAIL.
- [ ] **Step 4:** Implement in `actions.js`; update the comments.
- [ ] **Step 5:** Run both plus the Send to and menu-table scenarios; expect PASS.
- [ ] **Step 6:** Commit.

### Task 2: Docs

**Files:**
- Modify: `docs/reference/web-page.md` (the job menu's rows), `docs/how-to/play-rds-with-a-station.md`, `UAT.md` (49.5's wording, a new check), `CHANGELOG.md`.

- [ ] **Step 1:** Word the Send to row and the how-to for both directions; follow `docs/style.md`.
- [ ] **Step 2:** `scripts/gates.sh`; expect clean.
- [ ] **Step 3:** Commit.
