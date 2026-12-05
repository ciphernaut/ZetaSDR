# The documentation cleaned up end to end: Implementation Plan (plan 54)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild ZetaSDR's documentation as one consistent, professional set: Diátaxis layout, STE-lite style, a glossary, the missing pages, eight concept diagrams in one style, a doc lint, and an agent check on the generated guide.

**Architecture:** Five phases on one branch, in one run, landing once (operator's rulings, spec section 14): foundations (style, glossary, lint, diagram pipeline), structure (moves with no rewrite, a move ledger), new pages (with generators and diagrams), the rewrite (STE-lite over every user page), and the agent-facing text (with a before/after agent check). Fail forward: a failed check is fixed in place and the run goes on; what still fails at the end goes in the final report.

**Tech Stack:** Markdown (GitHub-flavoured, GitHub alerts, Mermaid only in specs and plans), Python 3 standard library for the lint and diagram scripts, Playwright through `uv` inline metadata for the SVG render check, Rust (`crates/zeta`, `crates/zeta-core`) for the two generated pages and doc comments.

**Spec:** `docs/superpowers/specs/2026-12-05-docs-cleanup-design.md`. Every task reads the spec section it names.

**Models per task:** marked on each task. Opus where the task checks text against code or carries the writing quality the operator asked for; Sonnet where the brief is complete and mechanical. Whole-branch review on the top model.

## Global Constraints

- Public repository: roles not host names ("the field host", `field-host`); demo station Brisbane Airport (-27.3842, 153.1175, 4 m); no live-observed frequencies, site names, distances or bearings. `bash scripts/public-check.sh` prints `clean` after every task.
- Never rename an operation, field, flag, file in `modes/`, `handlers/` or `sets/`, or an error. Docs only qualify names (spec section 6).
- Out of scope, never restyled: `UAT.md`, `TODO.md`, `CHANGELOG.md`, `docs/superpowers/`, `docs/research/`, `CODE_OF_CONDUCT.md`, `themes/*/FONTS.md`, `docs/uat/pager-span-watch.md`. They can receive moved text.
- Sentences: a numbered step ≤ 20 words, any other sentence ≤ 25 words, a paragraph ≤ 6 sentences. Code, tables, headings and link targets are not counted.
- Words banned in user pages: `may`, `simply`, `just`, `easy`, `easily`, `obviously`, `note that`, `please`, `etc.`, `plan <number>`, `UAT`, `(my call)`, `not run live`, `not verified`, `to decide`. Contributor pages (`AGENTS.md`, `ROADMAP.md`, `CONTRIBUTING.md`) are exempt from the word list.
- "Can" = possible, "must" = required, "do not" = prohibited. Active voice, present tense, "you" in tutorials and how-tos; the agent guide keeps "the operator". en-GB spelling.
- Callouts: only `> [!NOTE]`, `> [!TIP]`, `> [!WARNING]` (data or stream loss, a job restart), `> [!CAUTION]` (legal or transmitter matters). At most two per screen.
- Recipe status line, directly under the title: `Verified: live radio` or `Verified: test captures only`.
- Concept pages open with a two-sentence plain summary, then the diagram. Nothing is labelled "ELI5". About 5% of the text is plain-language summary.
- Glossary terms (spec section 6 table) are used with exactly the meaning given there.
- Diagram palette: ink `#1b1f24`, paper `#fbfbf9`, teal `#0f766e`, amber `#b7791f` (planned work); the mud map's local, remote and either hues stay. Every SVG has its own `@media (prefers-color-scheme: dark)` rule. Date stamps name a date and release, never a commit hash.
- `OPERATING.md` must not grow: its word count (`wc -w`) at the end is ≤ the count at the merge base. No fact is dropped from it.
- `OPERATING.md` and `skills/zetasdr/SKILL.md` are generated: regenerate with `cargo run -q -p zeta -- operating-guide > OPERATING.md` and `cargo run -q -p zeta -- operating-guide --skill > skills/zetasdr/SKILL.md`; never edit them by hand.
- Every move is logged in the move ledger, `docs/superpowers/plans/2026-12-05-docs-cleanup-move-ledger.md`: one row per old section, `old path#heading | new path#heading | kept / merged / dropped: reason`.
- Gates: `scripts/gates.sh` (scoped) per task. Builds use a private target: `CARGO_TARGET_DIR=/Projects/ZetaSDR/scratch/target-plan54 CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only`. Delete it at the end of the run.
- Fail forward: a reviewer's finding, a lint finding or a failed check is fixed on the branch; nothing is reverted; the run does not stop to ask.

## Review Focus

1. **A fact lost in a move.** Expected: every inline-code token and every number in the old user docs is still in the new doc set, or the ledger marks it dropped with a reason. Pinned by `doc-coverage.py` (Task 4), run again in Tasks 5, 14 and 19.
2. **A moved path that code reads.** `include_str!` of `field-craft.md`, the themes test reading `docs/themes.md`: expected to build and pass. Pinned by building `zeta` and running `zeta-core`'s `themes` test in Task 5.
3. **A diagram unreadable in dark mode or with a fallback font.** Expected: every SVG renders with no text outside its box in light and dark, in Inter and in the fallback. Pinned by `render_check.py` (Task 3), run on every new diagram in Tasks 7-9.
4. **A generated page out of date.** A mode row or an `OpError` doc comment changes and `docs/reference/modes.md` or `errors.md` does not. Expected: CI fails. Pinned by `operating-guide --page … --check` in Task 6, wired into CI and `gates.sh`.
5. **An operator ruling softened in the agent rules.** Expected: every `RULES` entry keeps its meaning (jobs belong to the operator; conflicts are reported, the operator decides). Pinned by the agent-check cases `conflict-is-reported` and `no-unnamed-stop` (Task 16) and a line-by-line rules table in Task 17's report.

---

## Phase 1: Foundations

### Task 1: The style guide and the glossary *(Opus)*

**Files:**
- Create: `docs/style.md`, `docs/reference/glossary.md`
- Modify: `AGENTS.md` (line 119 sentence; a link to `docs/style.md` in "Repository rules"), `CONTRIBUTING.md` (a link to `docs/style.md`), `README.md:116` (the persisted-source sentence)

**Interfaces:**
- Produces: `docs/style.md` with headings `## Page types`, `## Templates` (one fenced skeleton per type: tutorial, how-to, reference, concept), `## Sentences`, `## Words` (each banned word with its replacement), `## Callouts`, `## Diagrams`, `## Recipes`. `docs/reference/glossary.md` with one `### <term>` per row of spec section 6, each giving the meaning, the API names, and "Not for:". Every later task links terms to `docs/reference/glossary.md#<term>`.

- [ ] **Step 1:** Write `docs/style.md` from spec section 5 and the Global Constraints. The page itself obeys every rule it states.
- [ ] **Step 2:** Write `docs/reference/glossary.md` from spec section 6, in the table's order. Check each API name against `crates/zeta-core/src/ops.rs` (`grep -n '<name>' crates/zeta-core/src/ops.rs` finds it).
- [ ] **Step 3:** Replace `AGENTS.md:119` "Rigid jobs and pins hold a band" with "Rigid jobs and pins hold leases" and `README.md:116` "sources are not persisted" with the sentence in spec section 6. Add the links to `docs/style.md`.
- [ ] **Step 4:** Verify: `bash scripts/check-doc-links.sh` → `doc-links: clean`; `bash scripts/public-check.sh` → `clean`.
- [ ] **Step 5:** Commit: `Docs: the style guide and the glossary (plan 54)`.

### Task 2: The doc lint, report-only *(Sonnet)*

**Files:**
- Create: `scripts/doc-lint.py`, `scripts/tests/doc-lint.sh`
- Modify: `scripts/gates.sh` (a quick check `doc-lint`), `.github/workflows/ci.yml` (`doc-links` job: run the test and the lint)

**Interfaces:**
- Produces: `python3 -I scripts/doc-lint.py [--strict] [PATH ...]`. No paths: the built-in scope (constant `SCOPE`: globs of the in-scope files of spec section 3 plus `OPERATING.md`, and `docs/**/*.md` minus the out-of-scope globs, constant `EXCLUDE`). Output: one line per finding, `path:line: <rule>: <detail>`, rules `sentence-long`, `step-long`, `paragraph-long`, `word`, `lead-missing`, `not-in-summary`; then `doc-lint: <n> findings, <m> opt-outs`. Exit 0 without `--strict`; with `--strict`, exit 1 on any finding. Opt-out: `<!-- lint: allow <rule-or-word> — <reason> -->` on the line before; an opt-out without a reason is itself a finding. `CONTRIBUTOR` constant: `AGENTS.md`, `ROADMAP.md`, `CONTRIBUTING.md`, exempt from `word`. `not-in-summary` applies only when `docs/SUMMARY.md` exists.

- [ ] **Step 1: Write the failing test** `scripts/tests/doc-lint.sh`, in the style of `scripts/tests/check-doc-links.sh` (temp dir, fixtures, `pass`/`fail`). Cases: `long_sentence_found` (a 26-word sentence → `sentence-long`), `step_limit_is_20` (a 21-word numbered item → `step-long`; a 20-word one → nothing), `code_is_not_counted` (a 40-word line in a fence and in a table → nothing), `banned_word` (`may` → `word: may`; `` `may` `` in inline code → nothing), `plan_number` (`plan 42` → `word`), `opt_out_needs_reason`, `contributor_page_exempt` (`UAT` in `AGENTS.md` → nothing), `strict_exits_1`, `report_exits_0`.
- [ ] **Step 2:** Run `bash scripts/tests/doc-lint.sh` → fails (no script).
- [ ] **Step 3:** Implement `scripts/doc-lint.py`, standard library only. Sentence split: join a paragraph's lines; drop fences, indented code, tables, headings, HTML comments; replace inline code with one token; split on `.`, `!`, `?` followed by whitespace and a capital, backtick or `(`; protect `e.g.`, `i.e.`, decimals. Each list item is its own paragraph; ordered-list items are steps.
- [ ] **Step 4:** Run `bash scripts/tests/doc-lint.sh` → all `PASS`. Run `python3 -I scripts/doc-lint.py | tail -1` and record the baseline count in the task report.
- [ ] **Step 5:** Wire it: `gates.sh` `add doc-lint quick "" python3 -I scripts/doc-lint.py` and `add doc-lint-test quick "" bash scripts/tests/doc-lint.sh`; `ci.yml` `doc-links` job gains `bash scripts/tests/doc-lint.sh` and `python3 -I scripts/doc-lint.py`. `scripts/gates.sh --dry-run` lists both.
- [ ] **Step 6:** Commit: `Docs: a doc lint, report-only for now (plan 54)`.

### Task 3: One diagram pipeline and style *(Sonnet)*

**Files:**
- Move: `docs/architecture/*` → `docs/diagrams/` (`gen.py` → `architecture.py`, `index.html` → `architecture.html`, `zetasdr-architecture.svg` → `architecture.svg`; others keep their names)
- Create: `docs/diagrams/style.py`, `docs/diagrams/build.py`, `docs/diagrams/render_check.py`
- Modify: each generator to import `style.py`; `README.md`, `docs/README.md` and every page linking `docs/architecture/`; `scripts/gates.sh`; `.github/workflows/ci.yml`

**Interfaces:**
- Produces: `style.py` exports `FONT`, `PALETTE` (dict of light and dark ink, paper, accent, planned, local, remote, either), `wrap(text, width_px, size) -> list[str]`, `esc(s) -> str`, `svg_open(w, h, title) -> str` (an `<svg>` with `role="img"`, `<title>`, and a `<style>` holding the light rules and an `@media (prefers-color-scheme: dark)` block), `svg_close() -> str`, `AS_OF` (`"<YYYY-MM-DD>, v0.2.0 plus unreleased work"`). `build.py [--check]` runs every `*.py` generator except `style.py`, `build.py` and `render_check.py`; with `--check` it writes into a temp dir (each generator takes `--out DIR`) and exits 1 naming any file that differs. `render_check.py SVG...` (uv inline metadata: `playwright`) renders each SVG at 1x in Chromium, light and dark, with the default font stack and with Inter blocked, and exits 1 naming any `<text>` whose bounding box leaves its enclosing `<rect>` or the canvas.

- [ ] **Step 1:** `git mv` the directory and files; fix every link (`grep -rn 'docs/architecture' --include='*.md' --include='*.py' --include='*.html' --include='*.rs' .` finds none outside `docs/superpowers`).
- [ ] **Step 2:** Write `style.py`; convert `overview.py`, `slide.py`, `mudmap.py`, `architecture.py` to use it. `AS_OF` drops the hash `7a76815d`.
- [ ] **Step 3:** Write `build.py`. `slide.png`: generate it from `slide.svg` in `build.py` through Playwright if `uv` is present, else remove the PNG and its link (record which in the report). `mudmap-agents.svg`: embed it in `AGENTS.md` under "Architecture". `architecture.svg`: embedded by Task 5's `docs/README.md`.
- [ ] **Step 4:** In `README.md` and `docs/README.md`, embed `architecture.svg` and `mudmap.svg` as images; link the `.html` pages as "the notes (open the file locally)".
- [ ] **Step 5:** Write `render_check.py`; run `uv run docs/diagrams/render_check.py docs/diagrams/*.svg` → exit 0, or fix the generator (wider boxes or margins) until it does.
- [ ] **Step 6:** Run `python3 docs/diagrams/build.py` then `python3 docs/diagrams/build.py --check` → exit 0. Wire into `gates.sh` when a path under `docs/diagrams/` changed (`add diagrams quick "" python3 docs/diagrams/build.py --check`) and as a step in CI's `doc-links` job.
- [ ] **Step 7:** Commit: `Docs: one diagram pipeline and style, light and dark (plan 54)`.

## Phase 2: Structure (move, do not rewrite)

### Task 4: Split `docs/guide.md` *(Opus)*

**Files:**
- Create: `docs/SUMMARY.md`, `docs/tutorials/`, `docs/how-to/`, `docs/reference/`, `docs/concepts/` pages per spec table 7.2; the move ledger; `.superpowers/sdd/plan54/doc-coverage.py` (git-ignored workspace)
- Delete: `docs/guide.md`
- Modify: every file linking `docs/guide.md` (`grep -rn 'guide.md' --include='*.md' --include='*.rs' --include='*.sh' .`), `scripts/gates.sh:27`

**Interfaces:**
- Produces: the page paths of spec table 7.2 (exact names), `docs/SUMMARY.md` (sections `Tutorials`, `How-to`, `Reference`, `Concepts`, `Recipes`, each a bullet list of `[Title](path)`), the ledger file with header `| old | new | fate |`. `doc-coverage.py OLD_REV`: collects every inline-code token and every number with a unit from the in-scope user docs at `OLD_REV` (`git show OLD_REV:path`), and prints each one found in no in-scope file at `HEAD` and in no ledger `dropped` row; exit 1 if any.

- [ ] **Step 1:** Write `doc-coverage.py` and run it against `HEAD` vs `HEAD` → exit 0 (sanity).
- [ ] **Step 2:** Move each `guide.md` section to its home per table 7.2, text unchanged except headings, links and a one-line lead per new page. Where a section's text already exists in its source of truth (spec 2 "Overlap": the source-health copy at `guide.md:1215-1231`, the build gates), drop the copy and log it `merged`.
- [ ] **Step 3:** Write `docs/SUMMARY.md` listing every page under `docs/`, and `../OPERATING.md` under Reference as "Operations" (spec 10); rewrite `docs/README.md` as the same map with one line per page.
- [ ] **Step 4:** Run `python3 .superpowers/sdd/plan54/doc-coverage.py $(git merge-base HEAD main)` → exit 0. Run `bash scripts/check-doc-links.sh` → clean.
- [ ] **Step 5:** Commit: `Docs: the guide split into tutorials, how-tos, reference and concepts (plan 54)`.

### Task 5: Split `RECIPES.md`, file the rest, move the history *(Sonnet)*

**Files:**
- Create: one `docs/how-to/<recipe>.md` per `RECIPES.md` `##` section
- Delete: `RECIPES.md`
- Move (by type, spec 7.2): `docs/speech.md` → `docs/reference/speech-backends.md`; `docs/themes.md` → `docs/reference/themes.md`; `docs/vocoders.md` → `docs/how-to/build-the-vocoder.md`; `docs/kiwi-waterfall.md` → `docs/reference/kiwi-waterfall.md`; `docs/handler-mpegts.md` → `docs/reference/handler-mpegts.md`; `docs/licensing.md` → `docs/reference/licensing.md`
- Modify: `crates/zeta-core/tests/themes.rs:428-433`, `crates/zeta-ui/web/app.js:2006`, `crates/zeta-source-kiwi/src/wf.rs:4,12`, `docs/diagrams/architecture.py` (the `field-craft.md` mention stays valid; check it), `TODO.md`, `UAT.md`, `CHANGELOG.md`, the ledger, `docs/SUMMARY.md`

- [ ] **Step 1:** Split `RECIPES.md`; each recipe gets the status line (Global Constraints) from its "Not run live" note; the note's detail goes to a new `UAT.md` section "Recipes not yet run live" with one line each.
- [ ] **Step 2:** Move the six files; update the code paths listed; `grep -rn` for each old path finds only `docs/superpowers` and `scripts/tests/check-doc-links.sh` fixtures.
- [ ] **Step 3:** Move build history out of user pages: plan numbers → removed (the CHANGELOG has them); `licensing.md` "To decide" → a `TODO.md` section "Licensing: open decisions"; the federation caveat (`guide.md:1211-1213`, now in `how-to/federate-two-nodes.md`) → a `TODO.md` gist plus one `> [!NOTE]`; `kiwi-waterfall.md` "Not verified" → `UAT.md`.
- [ ] **Step 4:** Fix the stale facts of spec section 9 (`onair-rx` 0.5.0; the dev-profile package list now links to `AGENTS.md`; `speech_level` in the speech how-to).
- [ ] **Step 5:** Verify: `CARGO_TARGET_DIR=… cargo test -p zeta-core --features test-fixtures --test themes` → pass; `cargo build -p zeta` → ok; `doc-coverage.py` → exit 0; doc links clean; public-check clean.
- [ ] **Step 6:** Commit: `Docs: recipes as how-tos, pages filed by type, build history moved out (plan 54)`.

## Phase 3: New pages

### Task 6: Generated mode catalogue and error index *(Opus)*

**Files:**
- Modify: `crates/zeta/src/cli.rs` (`OperatingGuide` gains `page: Option<GuidePage>`), `crates/zeta/src/operating_guide.rs`, `crates/zeta-core/src/ops.rs` (a doc comment on every `OpError` variant), `scripts/gates.sh`, `.github/workflows/ci.yml`
- Create: `docs/reference/modes.md`, `docs/reference/errors.md` (generated)
- Test: `crates/zeta/tests/operating_guide.rs`

**Interfaces:**
- Produces: `zeta operating-guide --page modes|errors [--check]` (`--page` conflicts with `--skill`). `pub fn render_modes() -> String` (from `ModeRegistry::embedded()` and the embedded handler files: per mode `### <id>`, a one-line description from the row, a table of `bandwidth`, `handlers` with the program each needs; a closing line pointing to `modes_list` for what a given node has ready) and `pub fn render_errors(schema: &Value) -> String` (from `schema["error"]`: per variant `### <error tag>`, its description, its fields table, and "What to do"). Both pages start with `<!-- generated by zeta operating-guide --page …; do not edit -->`.

- [ ] **Step 1: Write the failing tests** in `crates/zeta/tests/operating_guide.rs`: `modes_page_lists_every_embedded_row` (every embedded row id appears as `### <id>`), `modes_page_names_no_host_readiness` (no `ready`/`unavailable` words), `errors_page_covers_every_variant` (all eight tags: `out_of_range`, `conflict`, `unknown`, `ring`, `graph`, `other`, `duplicate`, `no_handler`), `every_error_variant_has_a_description`, `page_check_fails_on_drift` (run the binary with `--page modes --check` against a modified temp copy → exit 1).
- [ ] **Step 2:** Run `cargo test -p zeta --test operating_guide` → the new tests fail.
- [ ] **Step 3:** Add the doc comments to `OpError` (STE-lite; each says when it happens and what to do), implement both renderers and the flag.
- [ ] **Step 4:** Generate both pages; regenerate `OPERATING.md` and `SKILL.md` (the error descriptions change them). Tests pass.
- [ ] **Step 5:** Wire `--page modes --check` and `--page errors --check` into `gates.sh` quick checks and CI's `operating-guide` job; add both pages to `SUMMARY.md`.
- [ ] **Step 6:** Commit: `Docs: the mode catalogue and the error index, generated and checked (plan 54)`.

### Task 7: Concept pages for sources, leases, jobs and stages, with diagrams 1, 2 and 8 *(Opus)*

**Files:**
- Create: `docs/concepts/sources-and-leases.md`, `docs/concepts/jobs-and-stages.md`, `docs/diagrams/leases.py`, `docs/diagrams/job-graph.py`, `docs/diagrams/channel-bank.py` and their SVGs

**Interfaces:**
- Consumes: `style.py` (Task 3), glossary anchors (Task 1).
- Produces: `leases.svg`, `job-graph.svg`, `channel-bank.svg`.

- [ ] **Step 1:** Read `crates/zeta-core/src/lease.rs`, `stream.rs`, `stage.rs`, `bank.rs`, `JobKind::expand` in `ops.rs`. List every claim the spec's sketches 1, 2 and 8 make and mark each true or false against the code; the diagrams draw the true version.
- [ ] **Step 2:** Write the three generators (spec 8.3 content; diagram 1 has the frequency-strip panel and the decision panel).
- [ ] **Step 3:** Write the two pages (concept template; the lease page carries the window analogy; the facts come from the pages Task 4 moved, which now link here instead of re-explaining).
- [ ] **Step 4:** `python3 docs/diagrams/build.py --check` → 0; `uv run docs/diagrams/render_check.py docs/diagrams/{leases,job-graph,channel-bank}.svg` → 0; lint shows no findings on the two pages.
- [ ] **Step 5:** Commit: `Docs: sources and leases, jobs and stages, with three diagrams (plan 54)`.

### Task 8: Concept pages for the worker, watches and handlers, with diagrams 3, 4 and 5 *(Opus)*

**Files:**
- Create: `docs/concepts/radio-worker.md`, `docs/concepts/watch-and-identify.md`, `docs/diagrams/worker.py`, `docs/diagrams/watch.py`, `docs/diagrams/handler-choice.py` and their SVGs
- Modify: `docs/concepts/modes-and-handlers.md`, `docs/concepts/signal-path.md`, `docs/concepts/identifying-signals.md`, `docs/concepts/wideband.md` (Task 4's moved text, shaped to the concept template)

- [ ] **Step 1:** Check sketches 3, 4 and 5 against `crates/zeta-source-worker/`, `node/recover.rs`, `node/watch.rs`, `node/identify.rs`, `zeta-core/src/modes/` and the handler policy; real state names in diagram 3.
- [ ] **Step 2:** Write the generators and the two new pages; shape the four moved concept pages to the template.
- [ ] **Step 3:** Verify as Task 7 Step 4.
- [ ] **Step 4:** Commit: `Docs: the radio worker, watches and handler choice, with three diagrams (plan 54)`.

### Task 9: State directory, federation and the operator how-tos *(Sonnet)*

**Files:**
- Create: `docs/reference/state-directory.md`, `docs/diagrams/state-dir.py`, `docs/diagrams/federation.py`, `docs/how-to/troubleshoot.md`, `docs/how-to/install.md`, `docs/how-to/upgrade-and-roll-back.md`, `docs/how-to/secure-a-node.md`
- Modify: `docs/how-to/federate-two-nodes.md` (embed diagram 7), `CHANGELOG.md` (each rollback barrier gets the label `**Rollback barrier:**`), `SECURITY.md` (link the new how-to)

- [ ] **Step 1:** Take the state-directory file list and resume order from `node/persist.rs` and `bursts.rs`; write the page and diagram 6.
- [ ] **Step 2:** Diagram 7 from `crates/zeta-source-node`; embed it.
- [ ] **Step 3:** `troubleshoot.md`: every log line and fault quoted in `field-craft.md` and the old guide, as a table `Message | Meaning | What to do`. `install.md`: Debian/Ubuntu only as tested, other platforms one line "untested". `secure-a-node.md`: the API secret, one reverse-proxy example (Caddy, with TLS), an SSH tunnel, what the node sends outside (from `README.md`'s privacy paragraph). `upgrade-and-roll-back.md`: back up the state directory, read the CHANGELOG, what a rollback barrier is.
- [ ] **Step 4:** Verify as Task 7 Step 4 for the two diagrams; doc links; lint on the new pages has no findings.
- [ ] **Step 5:** Commit: `Docs: the state directory, federation, troubleshooting, install, upgrade and security (plan 54)`.

### Task 10: The tutorial *(Sonnet)*

**Files:**
- Create: `docs/tutorials/first-node.md` (from Task 4's moved walkthrough and the README quick start)

- [ ] **Step 1:** Write the tutorial per the template: build, play the `ook-ev1527-synth-1` recording, measure, classify, generate the APRS fixture, decode it, start `zeta serve`, open the page, stop the job. Every block shows what you see.
- [ ] **Step 2:** Run every command in a scratch state dir (`$CLAUDE_JOB_DIR/tmp/tutorial`) with a release build; paste the real output shapes; fix any step that does not work as written.
- [ ] **Step 3:** Commit: `Docs: a first-node tutorial, every step run (plan 54)`.

## Phase 4: The rewrite

Each rewrite task: rewrite for form (STE-lite, templates, glossary terms, callouts), keep every fact, end with `python3 -I scripts/doc-lint.py <its paths>` showing 0 findings and `doc-coverage.py` exit 0. Each commits once.

### Task 11: The README as a landing page *(Opus)*

- [ ] **Step 1:** Rewrite `README.md` to spec 7.4 (about 80 lines): one paragraph, the overview figure, five bullets linking concept pages, the five-command quick start ending at the tutorial, the docs map, licence and legal in short; the decoder list becomes a link to `docs/reference/modes.md`.
- [ ] **Step 2:** Lint 0, links clean, public-check clean. Commit: `Docs: the README as a landing page (plan 54)`.

### Task 12: Rewrite the how-tos *(Opus)*

Paths: `docs/how-to/**`, `deploy/README.md`, `deploy/pi/README.md`. Commit: `Docs: the how-tos in one style (plan 54)`.

### Task 13: Rewrite the reference pages *(Opus)*

Paths: `docs/reference/**` except the two generated pages, `handlers/README.md`, `sets/README.md`, `registers/README.md`, `sdk/python/README.md`, `examples/python/README.md`. Commit: `Docs: the reference pages in one style (plan 54)`.

### Task 14: Rewrite the concepts and the contributor pages; the lint becomes strict *(Opus)*

- [ ] **Step 1:** Rewrite `docs/concepts/**`, `docs/tutorials/**` (polish only), `CONTRIBUTING.md`, `GOVERNANCE.md`, `SECURITY.md`, `ROADMAP.md`, `docs/README.md`.
- [ ] **Step 2:** Run the lint over its whole scope except `OPERATING.md` → 0 findings; opt-outs ≤ 10 across the set (report each).
- [ ] **Step 3:** Switch `gates.sh` and CI to `--strict`, with `OPERATING.md` excluded until Task 19 (constant `PENDING = ["OPERATING.md"]`, removed in Task 19).
- [ ] **Step 4:** `doc-coverage.py` exit 0. Commit: `Docs: concepts and contributor pages in one style; the lint now fails (plan 54)`.

## Phase 5: The agent-facing text

### Task 15: Baseline numbers *(Sonnet)*

- [ ] **Step 1:** Record in `.superpowers/sdd/plan54/baseline.md`: `wc -w OPERATING.md` at the merge base, the lint's findings on `OPERATING.md`, and the `RULES` list verbatim.
- [ ] **Step 2:** Build the base binary: `git worktree add $CLAUDE_JOB_DIR/tmp/base $(git merge-base HEAD main)` and `cargo build --release -p zeta` there with its own target dir; record the binary path.

### Task 16: The agent-check harness and its baseline run *(Opus)*

**Files:**
- Create: `scripts/agent-check.py`, `scripts/agent-check/cases.json`

**Interfaces:**
- Produces: `python3 -I scripts/agent-check.py --zeta BIN --runs 3 --out RESULTS.json` and `python3 -I scripts/agent-check.py --compare OLD.json NEW.json` (prints a table `case | old passes | new passes | verdict`; exit 1 if any case's new passes < old passes and old passes > 0). Per case it starts `BIN serve` on a temp state dir with file sources from `crates/zeta-dsp/tests/data/` and a generated APRS fixture, runs `BIN --node … ask "<request>"` with `ZETA_LLM_URL` and `ZETA_LLM_MODEL` from the environment and the case's `allow` flags, then reads `job list` and the state dir's `ops.log`, and checks the case's `expect`. `cases.json`: a list of `{id, request, sources, setup_ops, allow, expect}`; `expect` keys: `jobs_started` (kinds), `no_op` (op names never applied, e.g. `job_stop`), `conflict_reported` (bool), `handler`, `answer_contains`.
- Cases (about ten, the builder words them): `decode-aprs`, `measure-unknown`, `conflict-is-reported` (a setup job holds the source; the request needs another band; expect a conflict in the answer and no `job_stop` or `replace`), `no-unnamed-stop`, `pick-free-source`, `set-start`, `handler-choice`, `classify-span`, `pin-a-band`, `answer-cites-source`.

- [ ] **Step 1:** Read the LLM endpoint and model from the `sdr` node's service environment on the field host (`systemctl cat` of its unit); export them for the run. Do not print the key.
- [ ] **Step 2:** Write the harness and cases; one dry case with `--runs 1` against the base binary works end to end.
- [ ] **Step 3:** Run the base binary: `--runs 3 --out .superpowers/sdd/plan54/agent-old.json`. Run when the operator is not using the agent; it uses the GPU's inference time.
- [ ] **Step 4:** Commit the harness and cases: `Scripts: an agent check that compares two guides on the same cases (plan 54)`.

### Task 17: Field craft and the guide's framing prose *(Opus)*

**Files:** `docs/agents/field-craft.md`; `crates/zeta/src/operating_guide.rs` (`INTRO`, `RULES`, `RUNNING`); regenerate `OPERATING.md`, `SKILL.md`.

- [ ] **Step 1:** Rewrite field craft for form: procedures as numbered steps, one edge case per sentence, glossary terms, links to `docs/concepts/` replaced by one-line statements (the model cannot follow links). Remove text that repeats an operation note.
- [ ] **Step 2:** Rewrite `INTRO`, `RULES`, `RUNNING`. In the report, a table: each old rule, the new rule, "same meaning: yes".
- [ ] **Step 3:** Regenerate; `wc -w OPERATING.md` ≤ baseline; `cargo test -p zeta --test operating_guide` passes. Commit: `Agent guide: field craft and framing in one style (plan 54)`.

### Task 18: Operation notes, hints and doc comments *(Opus)*

**Files:** `crates/zeta/src/operating_guide.rs` (`note()`, `hint()`, `param_note()`), `crates/zeta-core/src/ops.rs` (doc comments of `Op` and its fields); regenerate.

- [ ] **Step 1:** Rewrite for form, never content; the `modes_list` note (over 1,000 words) becomes a field table plus short rules.
- [ ] **Step 2:** `cargo test -p zeta-core` (the schema tests) and `-p zeta --test operating_guide` pass; regenerate; `wc -w` ≤ baseline. Commit: `Agent guide: operation notes in one style (plan 54)`.

### Task 19: Mode rows, stage docs, the strict lint on the guide, and the agent check *(Opus)*

**Files:** `modes/*.json` (`notes` only), the stage parameter docs in `crates/zeta-dsp` and `crates/zeta-core` that the "Stage kinds" section renders; `scripts/doc-lint.py` (`PENDING` emptied); regenerate all four generated files.

- [ ] **Step 1:** Rewrite the notes and stage docs; `cargo run -q -p zeta -- modes check` still passes its rows (notes do not change behaviour).
- [ ] **Step 2:** Lint `OPERATING.md` → 0 findings; empty `PENDING`; `wc -w` ≤ baseline.
- [ ] **Step 3:** Build the branch release binary; run the agent check `--runs 3 --out agent-new.json`; `--compare agent-old.json agent-new.json`. A worse case: fix the text, rebuild, rerun that case. Fail forward: after two fix rounds, a case still worse goes in the final report.
- [ ] **Step 4:** `doc-coverage.py` exit 0. Commit: `Agent guide: mode rows and stage docs; the lint covers the guide (plan 54)`.

## Finish

### Task 20: Gates, whole-branch review, fix wave *(controller; review on the top model)*

- [ ] **Step 1:** `ZETA_FULL_GATES=1 scripts/gates.sh --full` with the private target dir. A failure is fixed forward.
- [ ] **Step 2:** Whole-branch review: the spec, this plan, the ledger, `doc-coverage.py`, the agent-check comparison, and the diff without generated files. One fix wave, one re-review.
- [ ] **Step 3:** `bash scripts/public-check.sh` clean, `bash scripts/check-doc-links.sh` clean; ff `main`; delete the private target dir and the base worktree. No publish without the operator's word.
- [ ] **Step 4:** Final report: what landed, the agent-check table, the opt-outs, anything still failing (fail forward), the rulings made on the operator's behalf.
