# Cleanup Round 5 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the operator's pick of 2026-12-06 from the "most urgent" list, without the DVB-T work. That is: a node restart that leaves a set's jobs failed, two job-lifecycle bugs, the CI gap for feature-gated tests, the channel bank under 2 Msps, the node agent's handler-choice regression, a localhost default for the Pi unit and one inconsistent sentence in the operating guide. Plan 51 (`docs/superpowers/plans/2026-11-28-mix-lumpy-inputs.md`) runs on the same branch between Tasks 2 and 3.

**Architecture:** Seven independent tasks, each in the crate or file that owns the code. Tasks 2-4 and 6 are node fixes in `zeta-core`; Task 5 is CI; Task 7 is a measured spike that changes guide text only if the evidence says the guide is at fault.

**Tech Stack:** Rust 1.97 (workspace), GitHub Actions YAML, Python (`scripts/agent-check.py`).

**Spec:** the `TODO.md` entry each task names is its requirement. The rulings below were made by the controller on the operator's behalf ("do the rest in the order you deem fit", 2026-12-06).

## Global Constraints

- Before a task is done, run `scripts/gates.sh` scoped to what it touched, or the task's own tests plus the touched crates' suites, fmt and clippy. Never `--full` or a workspace-wide `cargo test`: a hook denies them, and this is a fix round.
- Run cargo with a private target directory: `CARGO_TARGET_DIR=$CLAUDE_JOB_DIR/tmp/target CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_INCREMENTAL=0`. Prune `$CARGO_TARGET_DIR/debug/deps` files older than 45 minutes between builds if it grows past 20 GB.
- In this worktree (nested in the checkout), check formatting per crate: `cargo fmt -p <crate> -- --check`.
- This repository is public. In tracked files and commit messages, use roles. Never write a host name, an address, a position, a site name or an observed frequency of the real station.
- `OPERATING.md`, `skills/zetasdr/SKILL.md` and `docs/reference/{modes,errors}.md` are generated: regenerate them (`AGENTS.md` "Architecture"), never edit them by hand.
- Each task removes its own entry, or its line, from `TODO.md` in the same commit. Leave a section when it still holds other lines; delete it when its last line goes. A task that leaves part of an entry open rewrites the entry to say what is left.
- Comments and doc comments follow the surrounding style: plain sentences.
- Tests that wait on asynchronous state poll for the end state (the suites' `until` helpers), never read once after an operation.
- Shell inside the worktree: no `pgrep -f`/`pkill -f` with your own pattern; one plain git command per call; a command line containing the word `source` must go in a script file run with `bash <file>`.

## Review Focus

1. **Shutdown is not failure** (Task 2): a node that is stopping must not write `failed` into a job record because its own worker or source went first. A job that really failed before the shutdown began still reads `failed` after the restart.
2. **A stop wins** (Task 3): a `job_stop` that lands while a restart (`graph_put`, a watch's sink restart, `job_retune`) is tearing the job down leaves it stopped. A restart that is not raced still relaunches.
3. **Decoders a failed watch placed elsewhere** (Task 4) are stopped only after the bound, only those the watch placed, and never a decoder the watch re-adopted after healing.
4. **CI wall-clock** (Task 5): the new job runs beside `test`, not after it, and does not lengthen the existing `test` job.
5. **The bank's floor** (Task 6) changes only on the measurement's evidence, and a capture at or over 2 Msps behaves exactly as before.

---

### Task 1: The Pi unit listens on localhost; `set_start`'s `replace` sentence matches `job_start`'s

**Model:** Sonnet.

**Files:**
- Modify: `deploy/pi/zetasdr.service` (its `ExecStart` and the comment above it)
- Modify: `docs/how-to/install.md`, `docs/how-to/secure-a-node.md` (the sentences that tell the reader to change the unit's listen address)
- Modify: `crates/zeta/src/operating_guide.rs` (the `set_start` note, line ~251)
- Regenerate: `OPERATING.md`, `skills/zetasdr/SKILL.md`
- Modify: `TODO.md` ("Docs: the cleanup end to end (plan 54)": the `deploy/pi/zetasdr.service` line and the `set_start` line)

**Requirement:**
- The unit's `ExecStart` ends `serve --listen 7979` (the loopback address, as `docs/how-to/secure-a-node.md` step 4 describes). The comment says it serves this host only, and how to serve the LAN: `--listen 0.0.0.0:7979`, with the node secret set, or a proxy or tunnel in front.
- `install.md` says the unit serves localhost by default and gives the LAN change. `secure-a-node.md` no longer tells the reader to change the unit to localhost (it already is); it keeps the advice for a hand-started `serve`. Follow `docs/style.md` and check `scripts/check-doc-links.sh` and the doc lint that `scripts/gates.sh` runs.
- Ruling (controller, 2026-12-06): the `set_start` note's last sentence of that paragraph contradicts both `job_start`'s note ("Name them in `replace` only when the request names those jobs or the run allows it") and RULES ("unless the request names it or the run allows it"), while claiming to work "as on `job_start`". Replace `` `replace` works as on `job_start`: never a job the request did not name. `` with `` `replace` works as on `job_start`: only jobs the request names, or any the run allows. `` The agent's gate already allows a `replace` under the run's `replace` allowance, so the text now says what the node does.
- Regenerate the two guides; `cargo run -q -p zeta -- operating-guide --check` and `--skill --check` pass; `cargo test -p zeta --test operating_guide` passes.

**Commit:** `Pi unit: serve localhost by default; set_start's replace note matches job_start and the rules`

---

### Task 2: A restart leaves a running set's jobs failed

**Model:** Opus.

**Files:** find them. Likely `crates/zeta-core/src/node/{mod.rs,launch.rs,persist.rs,recover.rs}`, `crates/zeta-source-worker`, `crates/zeta/src` (the `serve` shutdown path). Tests in `crates/zeta-core/tests/` beside the existing restart and recover suites.

**Requirement:** `TODO.md` "A restart leaves a running set's jobs failed (2026-11-28)". Read it whole.

**Rulings (controller):**
- Fix it at the record. From the moment the node begins to shut down (a signal, or the end of `serve`), a job's end caused by that shutdown (its source's worker exiting or crashing, its stream closing, its task cancelled) is not persisted as `failed`. The record keeps the state that makes it resume on the next start, as a job running at a clean stop does today.
- A job that failed before the shutdown began keeps `failed`, and so does one whose failure is unrelated to the shutdown, if it can be told apart. Where it cannot, prefer resuming: a wrongly resumed job fails again at start with its real reason, while a wrongly failed job silently vanishes from the operator's set.
- Add a second safety net only if the first cannot cover the worker dying first. On start, a record whose stored reason is a worker death (`soapy worker for <id> died: ...`) and whose stop time falls within the previous run's shutdown is resumed. Use it only if the shutdown cannot be marked before the worker exits. Say which path you took and why in the report.
- The worker's SIGSEGV on exit: look for an obvious cause in our worker's exit path (an order of drop or stream deactivation); fix it if it is ours and small, otherwise record what you found in the TODO entry's place as a one-line `Left:` note. The UHD release gap is not ours to fix.
- Test: a node (test fixtures, a fake or file source) running a set or several jobs, shut down the way `serve` shuts down while its source's worker or port goes first; reopen the state directory and the jobs resume `running`. And the negative: a job failed before the shutdown stays `failed`.

**Commit:** one or more, each describing its change; the TODO entry goes in the last.

---

### Task 3: An ungated `job_stop` during a restart's teardown is undone

**Model:** Opus.

**Files:** `crates/zeta-core/src/node/launch.rs` (`record_running`, around line 1080) and the restart paths that call it (`graph_put`, a watch's sink restart, `job_retune`); tests beside the existing restart or lifecycle suites.

**Requirement:** `TODO.md` "Bug: an ungated `job_stop` during a restart's teardown is undone". Also the last bullet of "Jobs: a conflict on a controller's child offers a retry that is refused" (a `job_stop` of a watch's child during the watch's own `graph_put` window) if the same mechanism closes it; say so in the report either way.

**Rulings (controller):**
- A stop is the operator's last word: a `job_stop` that lands at any point of a restart leaves the job stopped, and the restart's relaunch is refused as `record_running` refuses one after a gated stop. Use the existing refusal mechanism (extend what flags the stop), not a second one.
- The restart's caller gets an answer that says the job was stopped during the restart, not a generic failure. Reuse an existing error tag if one fits; a new `OpError` variant needs its doc comment and the regenerated `docs/reference/errors.md`.
- A restart that is not raced behaves exactly as before.
- Test: a race test that holds the restart between teardown and relaunch (a test hook or a gate the suite already has), lands a `job_stop`, releases, and polls for the job's end state `stopped`.

**Commit:** one, with the TODO line removed.

---

### Task 4: A decoder the watch placed on another free source keeps running if the watch never recovers

**Model:** Opus.

**Files:** `crates/zeta-core/src/node/watch.rs`, `node/recover.rs`; tests beside the watch suite (`--features test-fixtures`).

**Requirement:** `TODO.md` "Bug: a decoder the watch placed on another free source keeps running if the watch never recovers".

**Rulings (controller):**
- A watch that stays failed for longer than a bound stops the decoders it placed on other sources (`decode_on: free`). The bound is a named constant, 10 minutes. Recovery that heals the watch within the bound re-adopts them as today.
- Only decoders the watch placed (its own child records) are stopped, with a reason naming the watch, such as `watch <id> failed`. A job the operator started on the same band is never touched.
- The stop is recorded the way a watch stops its children today; the decoders' records show `stopped`, not `failed`.
- If the node restarts while the watch is failed, the bound counts from the watch's recorded failure time, not from the restart.
- A test drives the bound through a test-only override or tokio paused time, not a 10-minute wait.

**Commit:** one, with the TODO section removed.

---

### Task 5: CI runs the feature-gated test targets

**Model:** Sonnet.

**Files:** `.github/workflows/ci.yml`; `AGENTS.md` "What CI runs" (hand-written, not generated); `TODO.md`.

**Requirement:** `TODO.md` "CI: the test gate leaves out feature-gated tests and leans on programs the project does not own".

**Rulings (controller):**
- A new job, `test-features`, in parallel with `test` (no `needs:`), runs only the targets behind `required-features`:
  - `zeta-core` with `test-fixtures`: `watch`, `identify` and `transcripts_log`;
  - `zeta-dsp`'s targets that need `test-fixtures`;
  - `zeta-agent`'s targets that need `test-fake`.
  Find the list from the `Cargo.toml` files, not from this plan, and run each as `--test <name>`, so the job does not rerun the whole crate. Give it the same toolchain, cache and apt programs that those targets need (check whether they call `multimon-ng` or `codec2`), and a `timeout-minutes` of 45.
- The external programs: keep the existing `test` job and its `modes check --strict` as they are. Moving the program rows' check out of CI is a separate decision; the TODO entry keeps that half, rewritten to say only it is left.
- The job is proved at the next publish (CI runs on pushes to GitHub only). Check the YAML parses (`python3 -c 'import yaml,sys; yaml.safe_load(open(sys.argv[1]))' .github/workflows/ci.yml`), and run its exact cargo commands locally once with the private target directory to prove they name real targets and pass.
- Update `AGENTS.md` "What CI runs" with the new job's command lines.

**Commit:** one.

---

### Task 6: The channel bank for a capture under 2 Msps

**Model:** Opus.

**Files:** `crates/zeta-core/src/bank.rs` (`PFB_MIN_RATE_HZ`), `crates/zeta-core/src/node/mod.rs` (~line 1450, `sync_bank`), `crates/zeta-dsp/src/pfb.rs`; tests beside the bank's.

**Requirement:** `TODO.md` "Channel bank: a capture under 2 Msps gets none, so 80 CB channels run direct at 5 cores". The related audio-stutter section ("Mix: the page's audio stutters under channel load ...") stays open; mention in it what this task changed.

**Rulings (controller):**
- Measure first, offline, on this host, in a release build (`cargo build --release -p zeta`, same private target dir): a file or synthesised source at 1 024 000 Hz around the UHF CB band, `plan_start` of the `uhf_cb_au` plan with `fm_demod` (no transcriber). Compare the node's CPU (sampled with `top -b -n 2 -d 5`, second iteration) with the bank off (today) and with it forced on, at 20, 40 and 80 channels. Write the table into the report.
- Then pick the rule the numbers support, from the entry's two options: make the bank under the floor when the capture's consumers reach a count, or lower the floor. If the bank wins at every count, lower the floor to the least rate the bank's design supports. If it wins only from some count, the rule is the count. Record the table and the choice in a doc comment beside the constant.
- `job_context.channel.reason` keeps its values; a capture at or over 2 Msps behaves exactly as before.
- If the measurement shows no gain, change no code: rewrite the TODO entry with the numbers and stop.
- The host also serves an LLM and the live node; take each reading twice and report the load average beside it.

**Commit:** one or two (measurement notes in the report only, not in the repository beyond the doc comment).

---

### Task 7: Spike: the node agent's handler choice

**Model:** Opus.

**Files:** read `scripts/agent-check.py`, `scripts/agent-check/cases.json`, `crates/zeta/src/operating_guide.rs` (the `#### Handlers` text and `job_start`'s `handler`/`needs` notes). Change guide text only under the ruling below.

**Requirement:** `TODO.md` "Docs: the cleanup end to end (plan 54)", the handler-choice bullet: the case passes 1 of 3 on the new guide against 3 of 3 on the old (`ed19b54c`). The failed runs copy the mode's `outputs` into `needs`, then loop on a refused call.

**Rulings (controller):**
- The LLM endpoint is `http://localhost:8080/v1` on this host. It also serves the live node's own agent, so run one case at a time, never in parallel.
- Step 1: run only the handler-choice case, 3 runs, `gemma-4-12b`, on this branch; save the transcripts under `$CLAUDE_JOB_DIR/tmp/agent-check/`. Read each failed transcript against the guide text the model saw, and name the sentence or table the model misread.
- Step 2, to tell a guide fault from a model limit: run the same case on `qwen3.8-27b`, 3 runs, **only if** loading it does not unload `gemma-4-12b`. Check how the server swaps models first (its `/running` or equivalent listing, or ask its config); if a load would evict `gemma-4-12b`, skip step 2 and say so.
- Step 3: if step 1 names a guide sentence that invites the mistake (such as a field list that reads as a template for `needs`), change that text, regenerate the guides, and rerun the case 3 times on `gemma-4-12b`. Keep the change only if it passes at least 2 of 3 and the `conflict-is-reported` and `classify-span` cases do not drop (run each 3 times after the change). Otherwise revert and write the findings into the TODO bullet.
- Report the before and after counts, the cause found and what was kept. No more than two text attempts.

**Commit:** one if text changed (with the TODO bullet updated or removed); otherwise one that rewrites the TODO bullet with the findings.
