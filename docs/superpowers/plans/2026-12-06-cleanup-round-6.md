# Cleanup Round 6 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Burn down three batches of debt picked from `TODO.md` on 2026-12-06, none of which needs a radio or traffic on the air. Batch A fixes the tests that fail under load, at their cause. Batch B closes eight ways the node loses state at a stop, a restart or a cancel. Batch C is a sweep of misleading messages, small row and test fixes, and `TODO.md` text that no longer matches the tree.

**Architecture:** Seventeen independent tasks, each in the crate or file that owns the code. Batch A changes tests, and product code only where a test turns out to have found a real ordering bug. Batch B is node work in `zeta-core` and `zeta-source-worker`. Batch C is text, rows and one-line fixes.

**Tech Stack:** Rust 1.97 (workspace), Python (the page scenarios in `crates/zeta-ui/tests/e2e/ui.py`), JSON mode rows.

**Spec:** the `TODO.md` entry each task names is its requirement. Entries are named by their section heading and opening words, because line numbers move as tasks land. The rulings below were made by the controller, for the operator to overrule before the build starts.

**Budget:** about 4.5M subagent tokens: Batch A 1.5 to 2M, Batch B about 1.8M, Batch C about 0.5M, and 0.5M for the whole-branch review and one fix wave. Batches A and C alone are about 2.5M, if Batch B is to wait for a round 7.

## Global Constraints

- Before a task is done, run `scripts/gates.sh` scoped to what it touched, or the task's own tests plus the touched crates' suites, fmt and clippy. Never `--full` or a workspace-wide `cargo test`: a hook denies them, and this is a fix round. The whole workspace and the UI suite run once, at the end of the round, with `ZETA_FULL_GATES=1`.
- Run cargo with a private target directory: `CARGO_TARGET_DIR=$CLAUDE_JOB_DIR/tmp/target CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_INCREMENTAL=0`. Prune `$CARGO_TARGET_DIR/debug/deps` files older than 45 minutes between builds if it grows past 20 GB.
- In this worktree (nested in the checkout), check formatting per crate: `cargo fmt -p <crate> -- --check`.
- This repository is public. In tracked files and commit messages, use roles. Never write a host name, an address, a position, a site name or an observed frequency of the real station.
- `OPERATING.md`, `skills/zetasdr/SKILL.md` and `docs/reference/{modes,errors}.md` are generated: regenerate them (`AGENTS.md` "Architecture"), never edit them by hand.
- Each task removes its own entry, or its line, from `TODO.md` in the same commit. Leave a section when it still holds other lines; delete it when its last line goes. A task that leaves part of an entry open rewrites the entry to say what is left.
- Comments and doc comments follow the surrounding style: plain sentences.
- Tests that wait on asynchronous state poll for the end state (the suites' `until` helpers), never read once after an operation.
- Shell inside the worktree: no `pgrep -f`/`pkill -f` with your own pattern; one plain git command per call; a command line containing the word `source` must go in a script file run with `bash <file>`.
- No load test runs beside a live acceptance run on the same host. Ask the controller before starting the busy loops if the host also runs the live node.

### The method for every Batch A task

1. **Reproduce first.** Build the test binary once, then loop the one test pinned to two CPUs with a busy loop on each: `taskset -c 0,1 <test binary> --exact <name>` in a loop of at least 20 runs, with two `taskset -c 0,1 sh -c 'while :; do :; done'` loops beside it. Kill the busy loops by their process ids when done. Record the failure count and the failing assertion.
2. **Name the cause** before changing anything. The causes seen so far in this repository are a test that reads asynchronous state once, a fixed wait on a real-time source or an external program, and a check of wall time between two events.
3. **Fix the cause.** Poll for the end state, wait on the event and not the clock, or assert on signal time and not wall time. Widening a margin is the last resort and needs the measured distribution in the commit message. If the test has found a real ordering bug in product code, fix the code and keep the test as it is.
4. **Prove it.** The same loop, 40 runs under the same load, with no failure. Report the before and after counts.
5. **If it does not reproduce** in 40 loaded runs, change nothing in the test. Rewrite its `TODO.md` line with the date, the method and the count, and leave it open.

## Review Focus

1. **No test is made vacuous** (Batch A). A test that passed by waiting longer must still fail when the behaviour it guards is broken. For each changed test the reviewer asks what break it would still catch.
2. **A real bug is not papered over** (Task 1). The Soapy tune-window test fails on wrong content. If the source can hand a block from before the tune window, that is a product fix.
3. **A flush at shutdown is bounded** (Tasks 7 and 8). The node's stop must not hang on a job that does not end. A stop that used to take under a second must not take more than the bound.
4. **A read-only node deletes nothing** (Tasks 9 and 10). Sweeps and index repairs run only where `serve` holds `serve.lock`.
5. **Ownership survives a failure** (Task 12). A decoder a watch placed is stopped or re-adopted by that watch; it never runs on with no owner. A decoder the operator started is never touched.
6. **The bank's behaviour at or over 2 Msps is unchanged** (Task 13), apart from the closed race.

---

## Batch A: tests that fail under load

### Task 1: The Soapy source's settle and timeout tests

**Model:** Opus.

**Files:**
- Modify: `crates/zeta-source-soapy/tests/soapy.rs`
- Perhaps modify: `crates/zeta-source-soapy/src/` (the tune window and the reader), if the cause is there
- Modify: `TODO.md` ("Follow-ups from the live view and the plan 36 run", the line "A Soapy test fails under load"; "Left from plan 52", the line "Older settle and timeout tests")

**Requirement:** the two `TODO.md` lines. `a_cs16_device_hands_raw_blocks_only_after_the_tune_window` failed in 2 of 2 runs under `taskset -c 0,1`, at its check of the first raw block's content. `retune_timeout_faults_and_next_tune_reopens` failed once in the same runs. Both use only the mock device.

**Rulings (controller):**
- Treat the wrong content as a suspected product bug until shown otherwise: find whether the source can deliver a block the device read before the tune took effect. If it can, fix the source and say so in the commit; the test stays.
- If the mock device is at fault (it hands the new content on a timer the loaded host misses), make the mock deterministic: content changes on the tune call, not on a clock.
- Run the whole `soapy.rs` suite under the load loop afterwards, not only the two tests, and report any other test that fails.

**Commit:** one per cause found; the `TODO.md` lines go in the last.

### Task 2: The scan test that reads two tune times once, and the CLI dwell test

**Model:** Sonnet.

**Files:**
- Modify: `crates/zeta-core/tests/scan.rs` (`a_port_that_stops_delivering_is_skipped_not_hung`)
- Modify: `crates/zeta/tests/cli.rs` (`job_start_takes_dwell_ms_and_average`)
- Modify: `TODO.md` ("Test: three real-time tests failed once each on a loaded host", the scan line; "Register answer: follow-ups from the plan 37 build", the line "A possible flake in the CLI test")

**Requirement:** the two `TODO.md` lines. The scan test reads the last two tune times once and asserts their gap.

**Rulings (controller):**
- The scan test's claim is "a step with no samples is skipped after its bound, and the scan goes on". Assert that: poll until the scan has tuned past the dead step, and check the dead step's wait against a bound that scales from the step's own configured timeout, with the upper side loose. A lower bound on the wait is fine; an upper bound in wall time on a loaded host is not.
- The CLI test is only "possible". Follow the method: if it does not reproduce, leave it and date its line.

**Commit:** `Tests: the scan's dead-step test polls for the next tune; <the CLI test's change or finding>`

### Task 3: The mix's two-tone test and the parser-row check

**Model:** Sonnet.

**Files:**
- Modify: `crates/zeta/tests/mix.rs` (`both_tones_are_heard_and_a_continuous_tone_has_no_gaps_at_100_ms_blocks`)
- Modify: `crates/zeta/tests/modes_check.rs` (`an_operator_parser_row_is_checked_over_the_framing_family`)
- Modify: `TODO.md` ("Test: three real-time tests failed once each on a loaded host", those two lines)

**Requirement:** the two `TODO.md` lines. The mix test was seen twice. The parser-row check failed with `dnp3_link: fail: no event within 10000 ms`.

**Rulings (controller):**
- The mix test was written before plan 51 gave the mix a per-input playout queue and a clock read once at stage start. Reproduce on this tree first: plan 51 may have fixed or moved it. If "no gaps" is measured in wall time between output blocks, measure it in the output's own sample time.
- The parser-row check's 10 s is `modes check`'s own wait for a first event. Find why a synthesised capture takes over 10 s to give an event on two loaded CPUs (the source paced in real time, the build of the check's graph, or the test's process start). If the wait is `modes check`'s product behaviour, do not lengthen it for everyone: let the test, and only the test, pass a longer wait if the command has such an option, or add none and scale nothing; report instead.

**Commit:** one per test.

### Task 4: The ACARS external-decoder test and the composite video gap test

**Model:** Sonnet.

**Files:**
- Modify: `crates/zeta-dsp/src/acars.rs` (`tests::acarsdec_decodes_our_fixture`)
- Modify: `crates/zeta-dsp/tests/composite.rs` (`a_gap_in_the_input_time_keeps_the_lock_costs_a_field_and_counts`)
- Modify: `TODO.md` ("Test: three real-time tests failed once each on a loaded host", the ACARS line and the "Seen again during plan 38" paragraph)

**Requirement:** the `TODO.md` lines. `acarsdec` started, printed nothing and exited. Both tests need `--features test-fixtures`.

**Rulings (controller):**
- The ACARS test runs only where `acarsdec` is installed; where it is not, it must say `skipped`, and the task must say which it saw. If the program is absent on the build host, reproduce nothing, and leave the line with that note.
- For "printed nothing and exited": capture the program's stderr and exit status in the test's failure message first, so a later failure explains itself. Then look for the cause (the pipe closed before the program read its input, or the program's own read timeout).
- When this task's last line goes, the section "Test: three real-time tests failed once each on a loaded host" goes with it, if Tasks 2 and 3 have landed their lines.

**Commit:** one per test.

### Task 5: The choose suite's trial that gives way

**Model:** Sonnet.

**Files:**
- Modify: `crates/zeta-core/tests/choose.rs` (`a_trial_gives_way_to_the_views_retune`, `a_trial_gives_way_to_a_job_start_that_needs_a_retune`; needs `--features test-fixtures`)
- Modify: `TODO.md` ("Left from plan 49", the line "Core tests seen to flake once")

**Requirement:** the `TODO.md` line. It names "the trial-gives-way test" without saying which of the two; loop both.

**Rulings (controller):**
- The 20 MS/s case's cost (about 1.5 GB and 70 s on two CPUs) is measured only: report its peak memory and time on two CPUs today. Change it only if the same claim can be proved at a lower rate; say what the rate proves before lowering it.

**Commit:** `Tests: <what the trial-gives-way test now waits for>`

### Task 6: Two page scenarios, and the shard section's text

**Model:** Opus.

**Files:**
- Modify: `crates/zeta-ui/tests/e2e/ui.py` (`wide_view_keeps_the_view_while_its_scan_takes_the_radio`, `wait_own_scan_over`, `ribbons_keep_the_newest_strip_clear`)
- Perhaps modify: `crates/zeta-ui/web/` (the wide view's hand-over), if the race is the page's
- Modify: `TODO.md` ("Left from plan 49", the two "UI suite flakes" lines; "Left from the DVB-T first slice", the five-shard flake line; "Test: the UI suite's shards against their deadline")

**Requirement:** the `TODO.md` lines. After the held hand-over is released, the page's own scan is replaced or stopped before `wait_own_scan_over` sees it as the only scan.

**Rulings (controller):**
- Run with `ZETA_UI_ONLY=<scenario>` pinned to two CPUs, 12 runs each, as plan 49 did for the depths scenario.
- Decide first whether the wide-view failure is the scenario's or the page's. If the page can really replace or stop its own scan in that window, an operator can hit it too: fix the page. If only the helper's reading is at fault, make the helper wait for the end state it means (no scan left, or the view's scan running), not for a moment in between.
- `ribbons_keep_the_newest_strip_clear` failed once. Follow the method; leave it dated if it does not reproduce.
- Rewrite "Test: the UI suite's shards against their deadline" to what is true now: five shards, cut in `SHARD_STARTS` in `ui.py`, the 450 s `DEADLINE` in `crates/zeta/tests/ui.rs`, and CI running only the `SMOKE` set on a push. Keep the measured history to one sentence. Keep only the questions that are still open after this task.
- Run the scenarios of the shard this task touches once at the end (`--ui` on `scripts/gates.sh`), not the whole suite.

**Commit:** one per scenario, and one for the `TODO.md` section.

---

## Batch B: state lost at a stop, a restart or a cancel

### Task 7: A node shutdown loses up to a minute of station counts

**Model:** Opus.

**Files:** find them. Likely `crates/zeta-core/src/node/mod.rs` (`begin_shutdown`, `Drop`), `crates/zeta-core/src/node/launch.rs` (the supervisors and the run-end flush), `crates/zeta/src` (the `serve` shutdown path). Tests beside the restart tests in `crates/zeta-core/tests/recover.rs`.

**Requirement:** `TODO.md` "Origins: a node shutdown loses up to a minute of station counts". Read it whole.

**Rulings (controller):**
- Build one general thing: an awaited shutdown. After `begin_shutdown` and the cancel, `serve` waits for the job supervisors to finish their run-end work, up to a bound, and then returns. The station counts' flush is its first user, and Task 8's log lines are its second.
- The bound is 3 s in total, not per job. A supervisor still running at the bound is abandoned and named in one log line. `Drop` stays as it is, for callers that do not await.
- Round 5's rule holds: nothing the shutdown causes is recorded as a job's failure, and that includes a supervisor abandoned at the bound.
- Test: a node with a job whose context holds station counts not yet flushed; shut down the awaited way; reopen the state directory and the counts are there. And a job that never ends does not hold the shutdown past the bound.

**Commit:** `Node: an awaited shutdown lets each job write its run-end state`

### Task 8: `transcripts.log` misses lines released at a cancel

**Model:** Sonnet. Run after Task 7.

**Files:** `crates/zeta-core/src/node/jsonlog.rs`, `crates/zeta-core/src/node/launch.rs`; test in `crates/zeta-core/tests/transcripts_log.rs` (needs `--features test-fixtures`).

**Requirement:** `TODO.md` "Left from plan 48", the line "`transcripts.log` can miss lines a held transcriber releases at a cancel". The tee drains on the same token as the cancel.

**Rulings (controller):**
- The tee ends when its input stream closes, not when the token fires. The token only starts the stage's own wind-down. A stage that never closes its stream is covered by Task 7's bound at a shutdown, and by the job's existing stop bound at a `job_stop`.
- Test: a transcriber stage that holds a line and releases it at its cancel; stop the job; the line is in `transcripts.log`.

**Commit:** `Transcripts log: the tee drains until its stream closes, so a line released at a cancel is kept`

### Task 9: A rebuilt bursts index loses pins

**Model:** Sonnet.

**Files:** `crates/zeta-core/src/bursts.rs`; tests beside the existing burst store tests.

**Requirement:** `TODO.md` "Layer 1 and explore: deferred minors from plan 19.1", the clause "a rebuilt bursts index loses pins (and the same open may expire a former pin)".

**Rulings (controller):**
- Find where a pin is recorded. If it is only in the index, also record it beside the capture (in the capture's own meta file), so a rebuild can read it back. A capture pinned before this change has no such record: at the first writable open with a good index, write the missing records.
- When the index has to be rebuilt and a capture has no pin record, the rebuild does not expire anything in that same open. It logs one warning that pins may have been lost and names the count of captures it kept.
- A read-only node rebuilds in memory and writes nothing.
- Test: pin a capture, delete the index, reopen with a keep limit the pinned capture would exceed, and the capture is still there and still pinned.

**Commit:** `Burst store: a rebuilt index keeps its pins`

### Task 10: Sessions with no captures are never swept

**Model:** Sonnet.

**Files:** `crates/zeta-core/src/sessions.rs`, `crates/zeta-core/src/node/mod.rs` (`Node::open`); tests beside the sessions tests.

**Requirement:** `TODO.md` "Signatures: deferred minors from plan 19.3", the line saying sessions with no captures are never swept and `state_dir/sessions` grows without bound.

**Rulings (controller):**
- Sweep at open, and only on a node that holds `serve.lock`. A session goes when it holds no capture, no pending proposal and nothing a signature record points at, and it was last written more than 24 hours ago. Read `sessions.rs` for what else a session can hold; anything not listed here keeps the session.
- Log one line with the count swept. Nothing is logged when the count is 0.
- Test: an old empty session goes, an old session with a capture stays, a fresh empty session stays, and a read-only open removes nothing.

**Commit:** `Sessions: an old session that holds nothing is swept at open`

### Task 11: A restart caught by the shutdown leaves the job `stopped`

**Model:** Sonnet.

**Files:** `crates/zeta-core/src/node/launch.rs`, `crates/zeta-core/src/node/mod.rs`; test in `crates/zeta-core/tests/recover.rs`.

**Requirement:** `TODO.md` "Left from cleanup round 5", the **Restart** line. A `graph_put` or sink restart caught by the shutdown between its own stop (persisted `stopped`) and a relaunch that fails for the shutdown's reason leaves the job `stopped`, so it does not resume.

**Rulings (controller):**
- Fix it at the record: a restart's own stop is not persisted as the operator's `stopped`. Either the restart does not persist the intermediate state at all, or it persists a state that resumes. Round 5's `restart_stopped` rule still wins: a `job_stop` that lands during the restart leaves the job stopped.
- Test both: a restart cut by `begin_shutdown` between its stop and its relaunch resumes `running` after a reopen; the same with a `job_stop` in the window stays `stopped`.

**Commit:** `Restart: a restart the shutdown cuts short resumes at the next start`

### Task 12: Decoders a failed watch placed elsewhere

**Model:** Opus.

**Files:** `crates/zeta-core/src/node/watch.rs`, `crates/zeta-core/src/node/mod.rs` (`Node::open`, `bound_failed_watches`, `prune_history`), `crates/zeta-core/src/node/recover.rs`; tests in `crates/zeta-core/tests/watch.rs` (needs `--features test-fixtures`).

**Requirement:** `TODO.md` "Left from cleanup round 5", the **Watch bound** line. It has three parts; read it whole.

**Rulings (controller):**
- **At the bound:** every decoder the watch placed is ended as the watch's, whatever its state. One that runs is stopped, as today. One that has failed or is not yet resumed is marked so its own source's recovery does not relaunch it: recovery relaunches an owned job only while its owner lives or is itself to be recovered.
- **A `job_stop` of a watch whose port is faulted:** the stop also stops, or marks as above, the decoders that watch placed on other sources. This is the operator's stop of the watch, so it covers the watch's children; it touches no job the operator started.
- **The prune:** a failed watch inside its bound, with decoders it placed still listed, is kept from `prune_history`. The simplest order is to run `bound_failed_watches` first; do that unless it changes which records a prune keeps for other jobs.
- Never a decoder the watch re-adopted after healing (round 5's rule).
- Test each part.

**Commit:** one per part; the `TODO.md` line goes in the last.

### Task 13: The bank after a capture moves away and back

**Model:** Opus.

**Files:** `crates/zeta-core/src/bank.rs`, `crates/zeta-core/src/node/launch.rs` (where a start, retune or resume counts the channels); tests beside the round 5 bank tests.

**Requirement:** `TODO.md` "Left from cleanup round 5", the **Bank** line. Also "Architecture: a mode registry and a generic external-decoder adaptor", the `sync_bank` flapping item.

**Rulings (controller):**
- **The generation:** each bank slot carries a generation, set when the slot is made for a capture. The feed reads the port's band and the generation, and checks the generation again under the banks' lock before it feeds. A block that fails the check is not fed, and the slot is left alone.
- **The narrow bank on return:** when a capture's band changes, the bank decision (`BANK_MIN_CHANNELS` under 2 Msps) is made again for the new band from the channel jobs that fit it, at the retune, not at the next start. Jobs whose band the capture no longer holds end as they do today.
- **The flapping item:** read it against the generation. If the generation closes it, say so and remove it; if not, rewrite it to say what is left. Do not chase it otherwise: it was never reproduced.
- A capture at or over 2 Msps behaves as before.
- Test: a narrow capture with 20 channel jobs on the bank moves to another band and back, and the jobs that fit are on a bank again without a restart; a block of the old band queued behind the tune reaches no slot.

**Commit:** `Bank: a slot's generation, and the bank decided again when the capture moves`

### Task 14: `heal_settled` clears a later fault unseen

**Model:** Sonnet.

**Files:** `crates/zeta-source-worker/src/port.rs` (`heal_settled`, `healing_fault`), `crates/zeta-source-worker/src/supervisor.rs`, `crates/zeta-core/src/port.rs`, `crates/zeta-core/src/node/recover.rs`; tests in `crates/zeta-core/tests/recover.rs` or `crates/zeta-source-worker/tests/node.rs`.

**Requirement:** `TODO.md` "Worker: `heal_settled` clears a later fault unseen".

**Rulings (controller):**
- A generation on the held fault. The recovery reads the generation when it sees the fault, and `heal_settled` takes it and clears only a fault of that generation. A later fault stays held and its jobs are seen by the next recovery pass.
- This changes a `Port` method's signature. Keep the default implementation working for the sources that hold no fault, so no other source crate changes.
- Test with the fake worker: a second crash and hello between the recovery's wait and its `heal_settled` call is still held afterwards, and its jobs are relaunched.

**Commit:** `Worker: heal_settled clears only the fault the recovery saw`

---

## Batch C: the sweep

### Task 15: Five misleading messages

**Model:** Sonnet.

**Files and requirements:**
- `crates/zeta-speech/src/url.rs` (and `socket.rs` if it shares the path); `TODO.md` "Left from cleanup round 2", **Speech**. An answer over 64 KiB with a failing status reports the status and the first part of the body, as a shorter error answer does. Only a successful answer over the limit is "answer too long".
- `crates/zeta-dsp/src/voice_call.rs`, `p25_decode.rs`, `dmr_decode.rs`; `TODO.md` "Digital voice: the next rows", "Left from plan 38's reviews", the `ProgramLookup::find` line. A required handler's error is reported as its own error, not as `no_vocoder`.
- `crates/zeta-core/src/port.rs`; `TODO.md` "Follow-ups from the live view and the plan 36 run", "The probe's time estimate is the worst case". Ruling: say the usual time and the worst case in one line; do not add a progress counter.
- `crates/zeta-dsp/src/measure.rs` or `crates/zeta-core/src/choice.rs`, wherever the evidence line is built; `TODO.md` "Left from plan 49", "The evidence can print equal numbers". Ruling: print with enough digits to show the difference, or, when the two round to the same shown value, say `about equal to`.
- `modes/lte_decode.json` (find the row); `TODO.md` "Alternative handlers for a mode", "LTE's summary prints labels with no value". Use the `{field?}` form with the label inside it. Run `zeta modes check` on the row.

Each has a test at the message. Regenerate `docs/reference/modes.md` and `docs/reference/errors.md` if a row or an `OpError` doc comment changed.

**Commit:** one per message.

### Task 16: Four small row and test fixes

**Model:** Sonnet.

**Files and requirements:**
- `crates/zeta-dsp/src/dmr.rs` and its coast test; `TODO.md` "Left from plan 38's reviews", the DMR coast line. The test guards the constant's own value, 15, or says in a comment why 15 cannot be built and what it guards instead.
- `crates/zeta-core/src/modes/` (row validation); the line "row validation lets `"center_hz": "$audio_policy"` through". A `$` variable is accepted only in a field of its own type; the refusal names the field and the variable.
- `modes/gsmr_decode.json`; `TODO.md` "Alternative handlers for a mode", "GSM-R lists 921 to 925 MHz only". Add the ER-GSM downlink to the row's ranges and notes from the public band plan. Name no site and no observed frequency.
- `modes/wifi_decode.json`; the line "The 5 GHz path is proven on the air, and the row's notes still call it untested". The notes say what the `TODO.md` line says is read and what is still unread, in general words.

Regenerate `docs/reference/modes.md` and run `zeta modes check` on the two rows.

**Commit:** one per fix.

### Task 17: `TODO.md` text that no longer matches the tree

**Model:** Sonnet. Run last.

**Files:** `TODO.md`, perhaps `CHANGELOG.md`.

**Requirement:** correct or delete each of these, and verify each against the tree before touching it:
- "Feed: follow-ups from plan 27's final review", test nits: the test `node_source_frames_are_not_fed` is not in the tree. Find what replaced it, or drop the clause.
- "Decoder wave 2: leftovers from plan 29": `dfm_dat_field` is now `dat_field` in `crates/zeta-dsp/src/dfm_frame.rs`.
- "Map layer: deferred minors from plan 32": `DOCK_SHARE_DEFAULT` is gone; the share is the `--dock-share` token.
- "Layer 1 and explore: deferred minors from plan 19.1": "the B210 noise recording is pending the operator" contradicts "Detect: a per-device spur list", which says it was made and both tests pass. Drop the clause.
- "A restart leaves a running set's jobs failed": fixed in round 5. Check that `UAT.md` carries the live check (R5.1); if it does, delete the section.
- "Left from cleanup round 2", **Clients**: check `CHANGELOG.md` for v0.3.0. If the compatibility note is there, delete the line. If it is not, add the note under the release it belongs to and delete the line.
- "Cleanup: the rounds of small debts": add a sentence for round 5 and this round.

No code changes. Run `scripts/check-doc-links.sh` and the doc lint.

**Commit:** `TODO: text brought back in line with the tree`

---

## Order and landing

- Batch A first, Task 1 to Task 6: later tasks then gate on tests that hold under load. Tasks 1 to 5 touch separate files and can run side by side; the load loops cannot, so run one reproduction at a time.
- Batch B: Task 7, then Task 8, then Tasks 9 to 14 in any order. Tasks 11 and 12 both touch `Node::open` and the launch path: run them one after the other.
- Batch C: Tasks 15 and 16 at any time; Task 17 last.
- One review per batch, a whole-branch review, one fix wave, then the full gate (`ZETA_FULL_GATES=1 scripts/gates.sh --full`), `scripts/public-check.sh` and `scripts/check-doc-links.sh`, then a fast-forward of main from the main checkout.
- No rollback barrier is expected: Task 9 adds a pin record an older binary ignores, and Task 11 may add a job state. If Task 11 persists a new state, say what an older binary does with it in the report, and add a `CHANGELOG.md` line.

## Not in this round

Kept for round 7, in this order: the gates and races (`source_set_input` and `source_set_gain` under no node gate, the handler resolved outside the source's gate, `handler_policy_set` outside the agent's allow gates, a child's `job_stop` while its watch restarts); the conflict on a controller's child that offers a refused retry; the page's feed follow-ups; a lenient `SourceInfo` for an older federated node. The per-plan minor sections (signatures, digital voice, replay, choose) go one section a round, as the cleanup spike says.
