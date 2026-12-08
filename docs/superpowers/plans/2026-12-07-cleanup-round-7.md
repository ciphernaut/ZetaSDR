# Cleanup Round 7 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close the ways the node undoes or loses an operator's stop, give a watch a policy for a decoder the operator restarts, clear a handful of quick debts, and settle the node-side foundations the next sprint (DVB-S data modes) will stand on. None of it needs a radio or traffic on the air.

**Architecture:** Seventeen independent tasks in four batches. Batch A is lifecycle work in `zeta-core`. Batch B is one watch policy, `on_restart`, a parameter of the `detect` node like `decode_on` and `on_unknown`. Batch C is the quick sweep. Batch D is what a wide, handler-decoded data mode leans on: where wide captures are stored, what a handler lost, what a replay decoded, and rows and programs reloaded without a restart.

**Tech Stack:** Rust 1.97 (workspace), Python (the page scenarios in `crates/zeta-ui/tests/e2e/ui.py`), JSON rows and handler files, C++ (`onair-rx`, its own repository, Task 16 only).

**Spec:** the `TODO.md` entry each task names is its requirement. Entries are named by their section heading and opening words, because line numbers move as tasks land. Task 7's requirement is the operator's ruling of 2026-12-07, written out in the task. The rulings marked (controller) were made while planning, for the operator to overrule before the build starts.

**Budget:** about 4M subagent tokens: Batch A 1.3M, Batch B 0.4M, Batch C 0.2M, Batch D 1.6M, and 0.5M for the whole-branch review and one fix wave. Batches A to C alone are about 2.2M, if Batch D is to wait.

## Global Constraints

- Before a task is done, run `scripts/gates.sh` scoped to what it touched, or the task's own tests plus the touched crates' suites, fmt and clippy. Never `--full` or a workspace-wide `cargo test`: a hook denies them. The whole workspace and the UI suite run once, at the end of the round, with `ZETA_FULL_GATES=1`.
- Run cargo with a private target directory: `CARGO_TARGET_DIR=$CLAUDE_JOB_DIR/tmp/target CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_INCREMENTAL=0`. Prune `$CARGO_TARGET_DIR/debug/deps` files older than 45 minutes between builds if it grows past 20 GB.
- In this worktree (nested in the checkout), check formatting per crate: `cargo fmt -p <crate> -- --check`.
- `zeta-core`'s `watch`, `identify` and `input` test targets need `--features test-fixtures`.
- This repository is public. In tracked files and commit messages, use roles. Never write a host name, an address, a position, a site name or an observed frequency of the real station.
- `OPERATING.md`, `skills/zetasdr/SKILL.md` and `docs/reference/{modes,errors}.md` are generated: regenerate them (`AGENTS.md` "Architecture"), never edit them by hand.
- A new operation goes into `zeta-core/src/ops.rs` with its prose in `crates/zeta/src/operating_guide.rs`, and moves the two pinned variant counts in the tests; find them by the failing assertion.
- Each task removes its own entry, or its line, from `TODO.md` in the same commit. Leave a section when it still holds other lines; delete it when its last line goes. A task that leaves part of an entry open rewrites the entry to say what is left.
- Tests that wait on asynchronous state poll for the end state (the suites' `until` helpers), never read once after an operation.
- Comments and doc comments follow the surrounding style: plain sentences.
- Shell inside the worktree: no `pgrep -f`/`pkill -f` with your own pattern; one plain git command per call; a command line containing the word `source` must go in a script file run with `bash <file>`.
- The live node on the field host is not touched by any task: no deploy, no unit edit, no job stopped. The controller deploys at the end, on the operator's word.

## Review Focus

1. **A stop is final until the operator says otherwise** (Tasks 1, 2 and 7). After a `job_stop` or a `replace`, no heal, resume, bound or watch brings the job back, and none ends a job the operator started or restarted under `on_restart: release`.
2. **A bounded stop leaves nothing running** (Task 3). When the bound gives up on a stage, its radio lease is released, its streams are unregistered and any child process is killed. The record says the stop was forced.
3. **A read-only node writes and deletes nothing** (Tasks 5 and 11). Index repair, moves between stores and the sweep of missing files run only where `serve` holds `serve.lock`.
4. **A pinned capture survives a reboot** (Task 11). With a volatile burst directory, a capture is on the state directory's disk before `capture_pin` answers. A failed move leaves the capture where it was, unpinned, with an error.
5. **A released decoder is not started twice** (Task 7). A watch that heals after a release does not start a second decoder on that signal, and does not stop the released one at `lost`.
6. **A reload does not disturb a running job** (Task 14). `modes_reload` changes what the next start sees. A job running on a row or a program that the reload removes keeps running, and ends as it would have.

---

## Batch A: the operator's stop holds

### Task 1: A `job_stop` of a failed job

**Model:** Sonnet.

**Files:** `crates/zeta-core/src/node/mod.rs` (`Node::job_stop`, `Inner::stop_with`), `crates/zeta-core/src/node/recover.rs` (`recoverable_entry`); tests in `crates/zeta-core/tests/recover.rs` and `crates/zeta-core/tests/watch.rs`.

**Requirement:** `TODO.md` "Left from cleanup round 6", the first **Stop** line. A `job_stop` of a `Failed` job leaves it `Failed`, so its source's heal still relaunches a job, or a watch, the operator stopped.

**Rulings (controller):**
- A `job_stop` of a `Failed` job writes `stopped` and persists it. The failure's reason is kept in the job's context as `stopped_after: "<reason>"`, so the row still says why it had failed.
- A `Stopped` job stays a no-op, as today.
- A failed watch stopped this way ends what it kept, as round 6's rule already does; this task must not change that path's order.
- `job_restart` of such a job works as for any stopped job.
- Tests: a job failed by its source's fault, stopped, then the source healed: it is not relaunched and reads `stopped`. The same across a node reopen. The same for a watch.

**Commit:** `Stop: a stop of a failed job is a stop, so a heal leaves it`

### Task 2: A watch replaced while its port is faulted

**Model:** Opus.

**Files:** `crates/zeta-core/src/node/watch.rs` (`release`, `drop_kept`, `end_placed`), the `replace` path in `crates/zeta-core/src/node/mod.rs` (`stop_gated`); tests in `crates/zeta-core/tests/watch.rs` and `crates/zeta-core/tests/replace.rs`.

**Requirement:** `TODO.md` "Left from cleanup round 6", the first **Watch** line. `replace` stops a watch through `stop_gated`, not `Node::job_stop`, so a running watch replaced while its port is faulted ends `stopped` still listing its decoders, and nothing ends them.

**Rulings (controller):**
- A `replace` of a watch ends what the watch kept exactly as a `job_stop` of it does, whatever the state of its port. Share the code path; do not copy it.
- The replace holds the watch's own source's gate. Decoders on that source are ended under the held gate (`gated: true`); decoders placed on other sources take their own source's gate, never while a second gate is awaited in the other order. State the lock order in a comment where it is taken.
- Nothing the operator started is touched: only entries of `watch.decoding` and what `teardown` lists with them.
- Test: a watch with one decoder on its own source and one placed on a second source, its port faulted, replaced by a rigid job: both decoders end `stopped`, the watch's `watch.decoding` is empty, and a heal of either source relaunches neither.

**Commit:** `Watch: a replace ends what the watch kept, as a stop does`

### Task 3: `job_stop` is bounded

**Model:** Opus.

**Files:** `crates/zeta-core/src/node/mod.rs` (`Inner::stop_with`), `crates/zeta-core/src/node/launch.rs` (the supervisor), `crates/zeta-core/src/ops.rs` and `crates/zeta/src/operating_guide.rs` (the `job_stop` doc); tests in `crates/zeta-core/tests/jobs.rs`.

**Requirement:** `TODO.md` "Left from cleanup round 6", the second **Stop** line. `Inner::stop_with` awaits the supervisor and the run's `ended` with no timeout, so a stage that ignores its cancel hangs the stop, and with it a `replace`, a retune and a shutdown that wait on it.

**Rulings (controller):**
- The bound is `STOP_BOUND`, 5 s, a constant beside the shutdown wait, with a tests-only override as `FAILED_BOUND` has.
- Past the bound the supervisor's task is aborted. The run's lease is released, its streams are unregistered and its child processes are killed by the same code a normal end runs: find what the supervisor does at its end and make it run on the abort too (a drop guard, not a second copy).
- The record is written `stopped` with the context note `forced: "a stage did not end within 5 s"`, and one stderr line names the job and the stage kinds still running.
- `job_stop` answers success: the job is stopped. The op's doc says a stop takes at most the bound.
- A stage that ends within the bound behaves exactly as today.
- Test with a test stage that ignores its cancel: the stop answers within the bound plus a margin, the record reads `stopped` with the note, the source's lease is free (a second rigid job starts on it), and the job's streams are gone from `/streams`.

**Commit:** `Stop: a stage that ignores its cancel is abandoned after 5 s, with its lease and streams released`

### Task 4: A retune cut short leaves jobs held

**Model:** Opus.

**Files:** `crates/zeta-core/src/node/retune.rs` (`hold_attached`, `relaunch_attached`, the `afters` loops); tests in `crates/zeta-core/tests/retune.rs` and `crates/zeta-core/tests/widen.rs`.

**Requirement:** `TODO.md` "Left from cleanup round 6", the **Retune** line. The relaunches after a move run in the move's own future, so a move cut short after it held attached jobs leaves them held, and the elastic jobs it displaced are not relaunched.

**Rulings (controller):**
- Once a move has held or displaced anything, its settle (the relaunches and the release of the holds) runs on a task the node owns, not in the caller's future. The caller awaits that task, so an uncancelled move reads as it does today.
- A shutdown still ends it: the task takes the node's shutdown token, and what it leaves is what a shutdown leaves for the resume.
- Do not touch the bank path's marks (round 5 and 6's rules) beyond moving where they are settled.
- Test: a move whose calling future is dropped after the holds are taken. The attached jobs run again and the displaced elastic job is relaunched. Use the suite's hook for holding a launch; add one in the test-fixtures feature if none reaches this window.

**Commit:** `Retune: a move settles on the node's own task, so a dropped caller leaves nothing held`

### Task 5: The burst store's index and an accept's pin

**Model:** Sonnet.

**Files:** `crates/zeta-core/src/bursts.rs` (`BurstStore::open`, `unpin_trials`, `CaptureRecord`), `crates/zeta-core/src/node/mod.rs` (the open, the signature accept's pin); tests in `crates/zeta-core/src/bursts.rs` and `crates/zeta-core/tests/signatures.rs`.

**Requirement:** `TODO.md` "Left from cleanup round 6", the two **Captures** lines.

**Rulings (controller):**
- **The index:** a read error other than not-found no longer opens the store empty. The store is rebuilt from the captures' metas, as for a missing index, with round 6's pin record keeping the pins. Before the first write, the index that could not be read is moved aside as `index.json.unread-<ulid>`; if that move fails, the write fails with the error and the old file is left alone. One stderr line names the error.
- A read-only open with such an error rebuilds in memory and writes nothing.
- **The pin:** a trial slice's pin says whose it is. `unpin_trials` unpins only pins held by a `choose`'s trial; a pin a signature accept or the operator placed on a trial slice survives the start. Record it as a field of the capture's record that an older index reads as the trial's own pin, so an old index unpins as it does today.
- Tests: an index made unreadable (a directory in its place gives a read error that is not not-found): the captures are listed and the pinned ones stay pinned. A trial slice pinned by an accept is still pinned after a reopen; a trial slice left pinned by a crash is not.

**Commit:** one per line.

### Task 6: The unit stops the node before its worker

**Model:** Sonnet.

**Files:** `deploy/pi/zetasdr.service`, the how-to that shows a service unit (find it with `grep -rl 'ExecStart' docs/how-to docs/reference`), `CHANGELOG.md`.

**Requirement:** `TODO.md` "Left from cleanup round 5", the **Unit** line. `systemctl stop` signals the whole unit, so a worker can die before the node handles its own SIGTERM.

**Rulings (controller):**
- `KillMode=mixed` in the shipped unit and in every unit the docs show: SIGTERM reaches the main process only, and the worker ends from its parent. `TimeoutStopSec` stays at least 10 s, over the node's 3 s shutdown wait and Task 3's bound.
- No code change, and no worker that ignores SIGTERM: the unit is the smaller cure.
- The field host's own unit is not in the repository. Say in the report that it needs the same line, for the controller to apply at the deploy.
- `systemd-analyze verify deploy/pi/zetasdr.service` passes where `systemd-analyze` is installed; say so if it is not.

**Commit:** `Unit: KillMode=mixed, so the node ends its worker itself`

---

## Batch B: a decoder the operator restarts

### Task 7: The watch's `on_restart` policy

**Model:** Opus.

**Files:** `crates/zeta-core/src/node/restart.rs`, `crates/zeta-core/src/node/watch.rs` (the policy read beside `decode_on` and `hold_ms`, `take_kept`, the bound), where the `detect` node's parameters are validated (find it by `on_unknown`), `crates/zeta-core/src/ops.rs` (the `job_restart` doc), `crates/zeta/src/operating_guide.rs`, `docs/agents/field-craft.md`, `crates/zeta-ui/web/` (the Restart button's error line only if the refusal does not already show); tests in `crates/zeta-core/tests/restart.rs` and `crates/zeta-core/tests/watch.rs`; a page scenario in `crates/zeta-ui/tests/e2e/ui.py` only if a page file changes.

**Requirement (the operator, 2026-12-07):** what a `job_restart` does to a decoder a watch still lists is a policy, and by default the restart takes the decoder off the watch's list. Today the restart goes through while a failed watch still counts the decoder as its own, and the watch's bound stops it up to ten minutes later. Also `TODO.md` "Left from cleanup round 6", the second and third **Watch** lines, and "Jobs: restart a stopped or failed job", the **Untested refusals** line.

**Rulings (controller):**
- **Where the policy lives:** `on_restart` on the watch's `detect` node, beside `decode_on`, `on_unknown` and `hold_ms`. A set's watch member and a `graph_put` set it like the others. It is read from the watch's stored graph when the restart is applied, so it holds for a failed watch.
- **The values:**
  - `release`, the default: the decoder is taken off `watch.decoding` and becomes an ordinary job of the operator's. The watch and its bound leave it alone, it no longer counts against `max_decoders`, and it is never stopped as `lost`. Its context gains `released: {from: "<watch id>", by: "job_restart", t_ns}`.
  - `keep`: the restart goes through and the decoder stays the watch's, as today. Its context gains `kept_by: "<watch id>"`, so the row says who may stop it.
  - `refuse`: the restart is refused: `job <id> is listed by watch <watch id> (on_restart: refuse): restart the watch, or start a new job`.
  - Any other value is refused where the `detect` parameters are validated, naming the three.
- **Scope:** the policy applies to a job listed in a watch's `watch.decoding`, and to a job that entry's `teardown` lists with it (a rider, a `choose`), each for itself. A job with an `owner` is still refused as today, whatever the policy.
- **Under the gate:** the read of `owner`, the lookup of the listing watch and the take off the list happen under the decoder's source's gate, in that one hold. This closes the line's `owner` read made before the gate.
- **A running watch:** read whether a running watch can list a decoder that does not run. If it can, the release also takes the decoder out of the run's own memory, through the watch's loop, and the watch publishes a `released` event. If it cannot, say so in a comment at the lookup and test the failed watch only.
- **A healed watch after a release:** it does not re-adopt the decoder (it is not listed), and it starts no second decoder on that signal (a job already serves the band).
- **A trace when the watch ends a decoder that is not running** (the third Watch line): the bound, and a watch that drops such a decoder, append `{job, why, t_ns}` to the watch's `context.watch.ended`, at most 32 kept, and a running watch publishes an `ended` event. The stderr line stays.
- **Field craft:** two sentences. A decoder restarted under the default is the operator's until they stop it. For a signal that comes and goes, that is how a decoder is parked on it; a watch would stop it as `lost` between bursts.
- Regenerate `OPERATING.md` and `skills/zetasdr/SKILL.md`.

**Tests:**
- `release`: a watch failed by its source's fault, its listed decoder (on a second source) restarted. The decoder runs, `watch.decoding` no longer lists it, and with the bound overridden to 200 ms the decoder is still running after it. Then the watch's source heals: the watch runs, lists no decoder for that signal and starts none.
- `release` with the watch at `max_decoders: 1`: after the release the healed watch may start a decoder on another signal.
- `keep`: the same start; the bound stops the restarted decoder with the note `watch <id> failed`, and `context.watch.ended` is not written for it (it ran).
- `refuse`: the restart is refused with the wording above and the record is unchanged.
- An unknown `on_restart` value is refused at `job_start` and at `graph_put`.
- The trace: a decoder failed and marked by the bound appears in `context.watch.ended` with `why`.
- The refusals the `TODO.md` line names: an owned job, a replay, a `packets` capture and a `choose` are each refused with their own wording.

**Commit:** `Watch: on_restart says what a restart of a listed decoder does; release is the default`, then `Restart: the refusals of an owned job, a replay, a packet capture and a choose are tested`

---

## Batch C: the quick sweep

### Task 8: A set's `plan_start` member takes a `group`

**Model:** Sonnet.

**Files:** `crates/zeta-core/src/sets.rs` (`Member::PlanStart`, its load check), `docs/how-to/` and `docs/reference/` pages that describe a set's members; tests in `crates/zeta-core/tests/sets.rs`.

**Requirement:** `TODO.md` "Sets: a `plan_start` member cannot name a channel group".

**Rulings (controller):** `group: Option<String>`, nullable as `channels` is, exclusive with `channels` (both given is a `broken` file, with the reason). It is checked at load by `check_plan_start_fields` as `plan_start` checks it, and started as `plan_start` takes it. An existing set file with no `group` key still loads. Tests: a member with a group starts that group's channels; both fields is `broken`; an unknown group is `broken`, naming the plan's groups.

**Commit:** `Sets: a plan_start member may name a channel group`

### Task 9: The agent may set `dir` and `time_flow`

**Model:** Haiku.

**Files:** `crates/zeta-agent/src/page.rs` (`VIEW_KEYS`, the tool's description); the test beside it.

**Requirement:** `TODO.md` "UI: `view set dir ltr|rtl|auto`" and "UI: `view set time_flow left|right`", the `VIEW_KEYS` half of each.

**Rulings (controller):** add both keys with their allowed values in the tool's description, as the other keys have. The page already takes them. Rewrite each `TODO.md` entry to what is left (the map and the themes' physical sides; the rail and the axis).

**Commit:** `Agent: view_set takes dir and time_flow`

### Task 10: Two gate limits sized to the host

**Model:** Sonnet.

**Files:** `crates/zeta/tests/ui.rs` (`DEADLINE`, the shard count), `crates/zeta/src/modes_check.rs` (`TAIL_MAX_MS`), `AGENTS.md` ("The UI end to end").

**Requirement:** `TODO.md` "Left from cleanup round 6", the second **Tests** line and the first **Modes check** line.

**Rulings (controller):**
- **The shard deadline:** with no `ZETA_UI_DEADLINE_S`, the deadline is 450 s times five over the shard count, never under 450 s: three shards get 750 s, one gets 2250 s. `ZETA_UI_DEADLINE_S` still wins. The failure message names the deadline it used. `AGENTS.md` says so in one sentence.
- **The tail clamp:** `TAIL_MAX_MS` becomes 30 s. Confirm first that the wait ends as soon as the row's expectation is met, so a row that passes costs no more than today; if it does not end early, make it.

**Commit:** one per limit.

---

## Batch D: foundations for wide, handler-decoded data modes

The next sprint works on DVB-S data modes. The row that exists is `dvbs_ip_decode`, which only `onair-rx` decodes, at a 10 MHz input, with packets for a capture. These tasks settle what that work will lean on in the node. What belongs in the sprint's own spec is under "Not in this round".

### Task 11: A separate directory for unpinned captures

**Model:** Opus.

**Files:** `crates/zeta-core/src/bursts.rs`, `crates/zeta/src/cli.rs` and `crates/zeta/src/transport.rs` (the flag and its refusal with `--node`), `crates/zeta/src/operating_guide.rs`, `docs/how-to/` (the page on captures), `CHANGELOG.md`; tests in `crates/zeta-core/src/bursts.rs`, `crates/zeta-core/tests/capture_ops.rs` and `crates/zeta/tests/cli.rs`.

**Requirement:** `TODO.md` "Captures: a RAM-backed store for wide captures". One 2 s window of a 10 MHz carrier is about 200 MB against the 256 MB default, so a wide capture expires every other unpinned one, and the store sits on the state directory's disk beside what must survive a reboot.

**Rulings (controller):**
- `--bursts-dir PATH` (env `ZETA_BURSTS_DIR`): the sample files of unpinned captures and trial slices are written there. The operator points it at a tmpfs; the node neither mounts nor sizes one.
- The index and each capture's meta stay in the state directory's `bursts/`. Each record says where its samples are: `store: "state" | "volatile"`, with a missing key read as `state`.
- The path of the volatile directory is written to `bursts/volatile-dir` in the state directory, so a read-only one-shot beside a running `serve` finds the samples without the flag. The flag is a serving node's, refused with `--node` like `--bursts-keep-mb`.
- `--bursts-keep-mb` and `--bursts-trial-mb` bound the unpinned captures wherever they are. No new limit flags.
- **A pin moves the samples to the state directory:** copy, `fsync`, rename into place, record `store: "state"`, then remove the volatile file. `capture_pin` answers after the record is written. A failed copy leaves the capture volatile and unpinned and answers the error. An unpin leaves the samples on disk; they expire with the rest.
- **At open:** a record whose volatile samples are missing (a reboot emptied the tmpfs) is dropped, with one stderr line giving the count. A read-only open lists such a record as it is and removes nothing.
- A capture's readers (`capture_list`, `capture_decode`, `/captures/<id>`, `iq read`, the trial cutter) go through one path lookup on the record.
- With no flag, nothing changes on disk.
- Tests: an unpinned capture's samples land in the volatile directory and its meta in the state directory. A pin moves them and a reopen with the volatile directory emptied keeps the pinned capture and drops the others. A pin whose copy fails (the state directory's `bursts/` made unwritable) answers an error and the capture is still readable. A replay of a volatile capture decodes. A read-only open finds volatile samples through `volatile-dir`.

**Commit:** `Captures: --bursts-dir keeps unpinned samples off the state directory's disk; a pin moves them onto it`

### Task 12: A handler's lost input is counted on the job

**Model:** Sonnet.

**Files:** `crates/zeta-ext/src/external.rs` (the `input lagged, N frames skipped` path), `crates/zeta/src/operating_guide.rs` (the job context's fields), the page's job row only if it lists context counters already; tests in `crates/zeta-ext/tests/external.rs`.

**Requirement:** `TODO.md` "Alternative handlers for a mode", under plan 46: "The node has no counter of an external handler's dropped input". At a 10 MHz input a program that falls behind loses frames, and the only sign is a stderr line.

**Rulings (controller):**
- The job's context carries `input: {skipped_frames, skipped_ms, last_skip_ns}`, cumulative for the run, merged at most once a second and once more at the end. `skipped_ms` comes from the skipped frames' own spans.
- The stderr line stays. It serves program rows and handler entries alike.
- Test: a program that reads slowly (the suite's stalling fake) behind an input faster than it reads: the context's `skipped_frames` rises and matches the stderr count at the end.

**Commit:** `Handlers: the input a program lost is counted in the job's context`

### Task 13: A replay's events are in the event log

**Model:** Sonnet.

**Files:** `crates/zeta-core/src/node/jsonlog.rs`, where the `replay` feed is published (`crates/zeta-core/src/node/launch.rs` or the replay's own file), `crates/zeta/src/` (the `events tail` command), `crates/zeta/src/operating_guide.rs`; tests in `crates/zeta-core/tests/events_log.rs` and `crates/zeta-core/tests/capture_decode.rs`.

**Requirement:** `TODO.md` "Alternative handlers for a mode", under UAT 47 findings: "A replay's events are not in the event log". `capture_decode`'s job publishes to the `replay` feed only, so `events tail --job <replay job>` gives nothing.

**Rulings (controller):**
- A replay's events are written to `events.log` with `replay: true` and the recording's own times, under the replay job's id.
- `events tail` leaves replay lines out unless `--job` names a replay job or `--replay` is given, so "what is on the air" answers stay live-only. The op the page and the agent read follows the same rule.
- Nothing else that reads the log (subjects seeded from it, should that exist by then) may take a replay line for live: grep the log's readers and say what each does.
- Tests: a `capture_decode` of a fixture, then `events tail --job <id>` lists its events with the recording's times; a plain `events tail` lists none of them.

**Commit:** `Events: a replay's events are logged, marked replay, and read by their job`

### Task 14: `modes_reload`

**Model:** Opus.

**Files:** `crates/zeta-core/src/ops.rs`, `crates/zeta-core/src/node/mod.rs` (`reload_modes`), `crates/zeta-core/src/modes/` (the probe of rows, handler files and program versions), `crates/zeta/src/` (the `modes` command, `operating_guide.rs`), `crates/zeta-mcp/` and `crates/zeta-agent/` only where an op list is pinned; tests in `crates/zeta-core/tests/modes.rs` and `crates/zeta/tests/cli.rs`.

**Requirement:** `TODO.md` "Left from plan 49": "No operation reloads the modes"; "Alternative handlers for a mode", plan 42 follow-ups: "A handler `unavailable` at start stays so across modes reloads"; "Decoder wave 2: leftovers from plan 29", the deferred minor "`reload_modes` never probes new or edited rows". A sprint that adds rows, handler entries and wrapper versions should not restart the node, and every running job with it, to see each one.

**Rulings (controller):**
- `modes_reload {}` reads the embedded rows, `--modes-dir`, `--handlers-dir` and the learned rows again, and probes again: each program's presence, each handler file's version floor. It answers what changed: rows added, removed and changed by id, and each row or handler whose state changed, with the old and new state and the reason.
- `zeta modes reload` prints that answer. With `--node` it reloads the serving node; a one-shot on its own state directory refuses beside a running `serve`, as other writes do.
- Running jobs are not touched. A job on a row the reload removed runs on; its next restart or relaunch fails with the row's reason, as a removed row does today at a node start.
- The reload runs under the gate the signature accept's reload takes, and the probes run off the runtime's workers (`spawn_blocking`), bounded as the version probe is.
- The node's own agent may call it: it starts and stops nothing. Field craft gets one sentence: after installing a program or editing a row, reload, then read `modes_list`.
- Tests: a row file added to `--modes-dir` is listed after the reload and not before. A handler program made present (the fake on `PATH`) moves its rows from `unavailable` to ready with no restart. A row edited to a broken file is listed `broken` and the earlier good row is no longer served. A running job on a removed row keeps running.

**Commit:** `Modes: modes_reload reads rows and handler files again and probes their programs`

### Task 15: The agent's gate covers `handler_policy_set`

**Model:** Sonnet.

**Files:** `crates/zeta-agent/src/agent.rs` (the gated op lists and the allow check), `crates/zeta/src/operating_guide.rs` and `docs/agents/field-craft.md` (the allowance's words); tests beside the gate's.

**Requirement:** `TODO.md` "Alternative handlers for a mode", plan 42 follow-ups: "The agent's allow gates do not cover `handler_policy_set`". The ranking decides which program decodes every later start of a mode, node-wide, and only prose keeps the node's own model from changing it.

**Rulings (controller):** gate it under its own allowance, `handler_policy`, off by default, refused with the wording the other gates use. Reading the policy stays open. Do not fold it into `replace`: it stops nothing. Tests: refused without the allowance, applied with it.

**Commit:** `Agent: handler_policy_set needs its own allowance`

### Task 16: `onair-rx` 0.5.1

**Model:** Sonnet.

**Repository:** the wrapper's own, beside this one (`../onair-rx` from the main checkout). Work on a branch there. Commit locally; do not push and do not tag: publishing the wrapper is the operator's call.

**Requirement:** `TODO.md` "Alternative handlers for a mode": under plan 45, "`onair-rx` has no flush at the end of its input"; under plan 47, "DVB-S's `symbol_rate` is unguarded"; under UAT 47 findings, "Bluetooth LE's `rssi_db` has about 13 decimals".

**Rulings (controller):**
- **The flush:** when stdin closes, a bus mode gives its receivers their held decodes before it exits, so a short `capture_decode` replay loses nothing. If a receiver has no way to be flushed, pad the end with a second of zeros as the polled modes do, and say which did which in the README.
- **The symbol rate:** a DVB-S line is written only with a finite `symbol_rate` between 100 kBd and 100 MBd; outside it the line is written with `locked: false` and no rate.
- **The level:** `rssi_db` is written to one decimal, in every mode that writes it.
- The version becomes 0.5.1. The node's floor in `handlers/onair.json` stays 0.5.0: nothing here breaks an older node or needs a newer one.
- The wrapper's own tests (`test/only.sh` and the selftests) pass. Then, in this repository, `zeta modes check --handler onair --strict` passes for `dvbs_ip_decode` with the new build on `PATH`.
- In this repository the task changes `TODO.md` only.

**Commit:** in the wrapper, one per ruling and `onair-rx 0.5.1`; here, `TODO: three onair-rx lines closed by 0.5.1`

### Task 17: The handler-only rows checked on a host that has the program, and stale text

**Model:** Sonnet.

**Files:** `TODO.md`; `modes/*.json` only if a check finds a row wrong.

**Requirement:** `TODO.md` "Left from cleanup round 6", the second **Modes check** line (no verdict for `lte_decode`, `gsmr_decode` and `wifi_decode`) and the **Modes** line (the GSM-R range now overlaps TETRA's last range). And text that no longer matches the tree.

**Rulings (controller):**
- Run `zeta modes check --handler onair --strict` for `lte_decode`, `gsmr_decode`, `wifi_decode` and `dvbs_ip_decode` on the build host with the wrapper's build on `PATH`. Record each verdict in the report. A failing row is fixed if the row is wrong, or written up in `TODO.md` if the program is.
- For the overlapping ranges: a classify of a synthesised GSM-R capture at 919 MHz must rank `gsmr_decode` over `tetra_decode`, and the reverse for a TETRA one. If either fails, write the line up with the ranks; do not change the scoring in this round.
- Stale text to remove or rewrite after reading the tree: "UI: the Jobs pane lists every radio's jobs, and Clear stale" (Clear stale is built: `#jobs-clear-stale` in the page); under plan 46, the two lines saying the DVB-T entry does not pass a width (`handlers/onair.json` passes `--width $width_hz`): keep only what is still true of a short replay. Any other line the round's tasks made untrue.
- Add the round's sentence to "Cleanup: the rounds of small debts" and a "Left from cleanup round 7" section holding the reviews' leftovers.

**Commit:** `TODO: the handler-only rows' check verdicts, and text the tree has overtaken`

---

## Order and landing

- Batch A first. Tasks 1, 2 and 3 all touch the stop path in `node/mod.rs` and `watch.rs`: run them one after the other, in that order. Tasks 4, 5 and 6 are independent of them and of each other.
- Batch B after Tasks 1 and 2: Task 7 builds on the watch's stop path as they leave it.
- Batch C at any time.
- Batch D: Tasks 11 to 15 touch separate files and can run side by side, except that Tasks 13 and 14 both edit `operating_guide.rs` and regenerate the guides: the second to finish regenerates again. Task 16 before Task 17. Task 17 last.
- One review per batch, a whole-branch review, one fix wave, then the full gate (`ZETA_FULL_GATES=1 scripts/gates.sh --full`), `scripts/public-check.sh` and `scripts/check-doc-links.sh`, then a fast-forward of main from the main checkout.
- **Rollback:** Task 5 and Task 11 add fields to a capture's record (`store`, the pin's holder) that an older binary must read as today's; each task tests an index without them, and the report says what an older binary does with an index that has them. An older binary does not find volatile samples, so before a rollback from a node that ran with `--bursts-dir`, pin the captures worth keeping and let the rest go. A watch graph carrying `on_restart` may be refused by an older binary that validates `detect` parameters strictly: say which in the report, and add a `CHANGELOG.md` line.
- **At the deploy** (the controller, on the operator's word): `KillMode=mixed` in the field host's unit; `--bursts-dir` on a tmpfs only if the operator wants it there; the wrapper's 0.5.1 build installed for the node's account.

## Not in this round

**For the DVB-S data sprint's own spec**, since each is a design question and not a debt:
- Who may start a `content: network_traffic` row, and who may capture or read its packets. Nothing reads `content` today ("Policies: one place for the operator's choices", "Access: ACLs on restricted rows"). The sprint decides this before it adds rows.
- The handler entry's fixed 10 MHz input against carriers of other symbol rates, and a bound on the receiver's symbol-rate search (the second is upstream's, `UPSTREAM.md` in the wrapper).
- A handler's `cs16` input clamping at full scale.
- The worker's ring at high rates ("Worker: pack small blocks into one ring slot") and the rate probe taken on a busy host ("Follow-ups from the live view and the plan 36 run"): measure with the sprint's real carrier first.
- The L-band front end and the measurement row of `docs/superpowers/specs/2026-11-19-dvb-broadcast-modes-design.md`, Part 2.

**Kept for round 8**, in this order: the gates and races round 6 named (`source_set_input` and `source_set_gain` under no node gate, the handler resolved outside the source's gate, a child's `job_stop` while its watch restarts); the conflict on a controller's child that offers a refused retry; a process exit during a watch's teardown leaving a decoder with no owner; the Soapy tune-window test and `drained_at`; the page's feed follow-ups; a lenient `SourceInfo` for an older federated node. The per-plan minor sections go one section a round, as the cleanup spike says.

**Larger items that are not cleanup:** plan 50's remaining tasks (the stuck stepped-down picture first), a `job_start` set member that carries an attach, operator channel plans from a directory, the `sondes` set, and band names as data for the agent.
