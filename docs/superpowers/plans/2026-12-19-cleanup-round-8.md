# Cleanup Round 8 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close a deadlock in a replace of a watch across radios, make the Subjects pane usable with dozens of jobs, take a signature accept's copy out from under the signature gate before wide captures arrive, and keep a failed job's row and its reason within the operator's reach. None of it needs a radio or traffic on the air.

**Architecture:** Five independent tasks. Tasks 1, 3 and 4 are in `zeta-core`: the watch's teardown, the burst store and the signature accept. Tasks 2 and 5 are the page (`crates/zeta-ui/web`) with its scenarios. No task adds an operation, a field of a persisted record or a mode row.

**Tech Stack:** Rust 1.97 (workspace), JavaScript and CSS (the page's static files), Python (the page scenarios in `crates/zeta-ui/tests/e2e/ui.py`).

**Spec:** the `TODO.md` entry each task names is its requirement. Entries are named by their section heading and opening words, because line numbers move as tasks land. The rulings marked (controller) were made while planning, for the operator to overrule before the build starts.

**Budget:** about 1.8M subagent tokens: Task 1 0.4M, Task 2 0.3M, Tasks 3 and 4 0.35M together, Task 5 0.35M, and 0.4M for the whole-branch review and one fix wave.

## Global Constraints

- Before a task is done, run `scripts/gates.sh` scoped to what it touched (with `--ui a,b` naming the page scenarios it added or changed), or the task's own tests plus the touched crates' suites, fmt and clippy. Never `--full` or a workspace-wide `cargo test`: a hook denies them, and this round is a small fix batch, so the whole workspace and the whole UI suite are not run at its end either.
- Run cargo with a private target directory: `CARGO_TARGET_DIR=$CLAUDE_JOB_DIR/tmp/target CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_INCREMENTAL=0`. Delete it when the task's gates are done.
- In a worktree nested in the checkout, check formatting per crate: `cargo fmt -p <crate> -- --check`.
- `zeta-core`'s `watch` test target needs `--features test-fixtures`; `signatures` and `capture_ops` do not.
- A page scenario that cannot run passes and prints `ui e2e skipped: <reason>`: check the log for that line.
- This repository is public. In tracked files and commit messages, use roles. Never write a host name, an address, a position, a site name or an observed frequency of the real station.
- `OPERATING.md` and `skills/zetasdr/SKILL.md` are generated: regenerate them (`AGENTS.md` "Architecture"), never edit them by hand. `docs/agents/field-craft.md` and `crates/zeta/src/operating_guide.rs` are their sources.
- Each task removes its own line, or entry, from `TODO.md` in the same commit. Leave a section when it still holds other lines. A task that leaves part of an entry open rewrites the entry to say what is left.
- Tests that wait on asynchronous state poll for the end state (the suites' `until` and `wait_until` helpers), never read once after an operation. A test of "does not deadlock" wraps the call in `tokio::time::timeout` and must fail by that timeout on the code before the fix.
- Page text is written with `textContent`, never as markup.
- User pages follow `docs/style.md`. Comments and doc comments follow the surrounding style: plain sentences.
- Shell inside the worktree: no `pgrep -f`/`pkill -f` with your own pattern; one plain git command per call; a command line containing the word `source` must go in a script file run with `bash <file>`.
- The live node on the field host is not touched by any task: no deploy, no unit edit, no job stopped. The controller deploys at the end, on the operator's word.

## Review Focus

1. **A watch's end never waits on another source's gate** (Task 1). Not directly, and not through a supervisor it awaits. A replace that holds one gate, two crossed replaces, and a `set_start` that holds every gate all complete, and the decoder's radio is still idled once its gate is free.
2. **`job_stop` still idles before it answers** (Task 1). The operator's stop of a job is unchanged: the port is idle when the stop returns, as `tests/jobs.rs` and `tests/scan.rs` assert.
3. **A section keeps its sideways scroll and its sticky header** (Task 2). A wide table still scrolls inside its own section with its key column in view, and its header row sticks to its own section, not to the pane.
4. **An accepted signature never has an unpinned capture** (Task 3). A retract or a delete of another signature that shares a capture, running beside the accept, leaves that capture pinned. An accept refused after its captures were moved leaves them readable and unpinned.
5. **A capture that expires under an accept is skipped, not an error** (Task 3). Whenever the capture goes (before the copy opens it, during the copy, or before the gate), the accept answers as it does today for a capture that expired since the proposal.
6. **Nothing the operator can still restart is out of reach** (Task 5). Every finished job the node still lists has a row with its Restart button, in the list or in the fold, until `view clear`. A dismissal covers one failure: the same job failing again shows again.

---

### Task 1: A watch that ends never waits on another source's gate

**Model:** Opus.

**Files:** `crates/zeta-core/src/node/watch.rs` (`release`, `stop_started`, `Decoding::teardown`), `crates/zeta-core/src/node/mod.rs` (`Inner::stop_with` and its callers `stop`, `stop_gated`), `crates/zeta-core/src/node/launch.rs` (the tail of `supervise_run`); tests in `crates/zeta-core/tests/watch.rs` and `crates/zeta-core/tests/sets.rs`.

**Requirement:** `TODO.md` "Left from cleanup round 7", the first **Watch** line (a replace of a healthy watch that keeps a decoder on another source can deadlock in `release`) and the fourth (a decoder's `choose` is ended under the decoder's source gate).

**The chain, as read:** a replace holds the watch's source gate and awaits the watch's supervisor (`replace_holders`, `stop_gated`). The supervisor awaits `watch_loop`, whose `release` stops a decoder on another source with `inner.stop`. That awaits the decoder's supervisor, whose tail calls `leases.idle_if_unheld`, which takes the decoder's source gate before it looks at the leases. Whoever holds that gate and waits for the first one closes the loop. `set_start` holds every gate in use to its end, so one `set_start` with `replace` is enough.

**Rulings (controller):**
- The rule is the one `end_placed` and `drop_kept` already state for a failed watch: a watch's end awaits at most its own source's gate, and never a supervisor that will take another. Write it once, as a comment on `release`, and point the other sites at it.
- Add a third stop mode beside `stop` and `stop_gated`: `Inner::stop_unidled(&self, id: &JobId) -> Result<Option<u64>, NodeError>`. The job is cancelled and its supervisor awaited as in `stop`, but the supervisor skips its `idle_if_unheld`, as it does today for a gated stop. The record is written exactly as a plain `stop` writes it (a `Failed` record becomes `Stopped` with `stopped_after`). It does not claim the gate, so do not reuse `stop_gated` for a gate the caller does not hold.
- A caller of `stop_unidled` idles the port itself, from a spawned task that ends at the node's shutdown, as `watch.rs` already does where it says "idled from a task, as a `replace` holding the gate may be waiting for this run".
- `release` uses `stop_unidled` for a decoder on another source. `stop_started` does the same for a job on another source. Read its callers and `choose`'s `TrialGuard::stop` for the same wait while a replace may hold the watch's gate, fix what is the same class, and list in the report what was read and left.
- `Decoding::teardown` tags the `choose` child with the source it runs on (the watch's), not the decoder's.
- `Inner::stop` and the `job_stop` operation are unchanged: the port is idle when the stop returns.
- The spawned idle is lost at a process exit, as the tasks in "Left from cleanup round 6" (the second **Stop** line) are. That line stays open; do not widen this task to it.

**Tests** (`tests/watch.rs`, using `watch_decoding_on_rx2`, `node.debug_gate`, `node.debug_stop_gated` and `until`; model: `a_replace_holding_the_gate_is_not_kept_waiting_by_a_watch_ending_a_dropped_decoder`):
- `a_replace_of_a_healthy_watch_is_not_kept_waiting_by_its_decoders_gate`: a healthy watch on `rx` with its decoder on `rx2`; the test holds `rx2`'s gate; a `job_start` of a `measure` on `rx` with `replace: [watch]` answers within 10 s; the decoder reads `stopped`; after the test drops `rx2`'s gate, `rx2` is idled.
- `a_stop_holding_both_gates_ends_a_watch_and_its_decoder_elsewhere`: the test holds both gates, taken in source-id order as `set_start` takes them, and `debug_stop_gated(watch)` answers within 10 s with the decoder `stopped`.
- `a_decoders_choose_is_stopped_on_the_watchs_source`: `Decoding::teardown` pairs the `choose` child with the watch's source and the decoder with its own.
- In `tests/sets.rs`, a `set_start` with `replace` naming such a watch, if that suite's `Radio` port can run a watch with `decode_on: free`. If it cannot, say so in the report and leave the second test above as the proof.

- [ ] Write the first two tests and see each fail by its timeout
- [ ] Add `stop_unidled`, use it in `release` and `stop_started`, spawn the idle
- [ ] Fix `teardown`'s tag with its test
- [ ] Read the other ungated stops on a watch's path; fix or list them
- [ ] Run `tests/watch.rs`, `tests/replace.rs`, `tests/sets.rs`, `tests/jobs.rs` and `tests/scan.rs` of `zeta-core`, then the scoped gates
- [ ] Remove the two lines from `TODO.md`; commit

**Commit:** `Watch: a watch's end never waits on another source's gate, so a replace across radios completes`

### Task 2: The Subjects pane with many jobs

**Model:** Sonnet.

**Files:** `crates/zeta-ui/web/style.css` (the `#subjects` rules), `crates/zeta-ui/web/subjects.js` (`render`, `parts`, `section`, the header contract at the file's top); scenarios in `crates/zeta-ui/tests/e2e/ui.py`; `docs/reference/web-page.md` ("Subjects and many channels"), `docs/reference/themes.md` (the selector list).

**Requirement:** `TODO.md` "Subjects: many jobs at once squash the pane", its first two wanted items. The third (jobs of one mode on one source share one table) stays in the entry.

**Rulings (controller):**
- **A section does not shrink.** `#subjects .subject-job, .subject-merged, .subject-site, .subject-replay` become `flex: 0 0 auto` with `max-height: 100%`. A section is as tall as its content, up to the pane's height, and `#subjects` (already `overflow: auto`) scrolls among them. A section keeps `overflow: auto`, so a wide table scrolls sideways inside it and its header row and key column stick to it as today.
- **Quiet jobs share one line.** A job is quiet when it would get a section only because its row has table columns: the store holds no subject of it, and the view's `subjects` policy watches it. A job with the "not watched" note keeps its section. A part that `parts()` folds (a watch's decoders, a sibling group, a merged name) is not touched.
- The quiet jobs are drawn as one `details.subject-quiet`, after the job sections and before the replays, closed by default. Its open state is kept in `sessionStorage` under `zeta.subjects.quiet`, as the Jobs pane's groups keep theirs (`jobGroup`, `agent.js`).
- Its summary reads `listening, nothing yet: 24 ISM, 6 Zigbee`: a count for each label, the largest count first, ties by label. The label is the row's `label`, else its `name`, else the job's kind (as `explore.js` picks it).
- Open, it lists one line a job: the heading the section would have had (`<kind> <source>, 0 <subject name>`), with the job's centre frequency written as the Jobs pane's band cell writes it, so thirty jobs of one mode on one radio read apart.
- One quiet job is folded like thirty. A job that hears its first subject leaves the line for a section at the next draw.
- The pane's own height is not part of this task.

**Scenarios** (stub jobs in the live `#subjects`, as `scenario_subject_jobs_show_with_no_subjects_yet` stubs `pane.jobs`; no job is started on the node for the counts):
- `subjects_pane_scrolls_with_many_jobs`: 30 stub jobs with three subjects each. Every section is at least as tall as its heading, its header row and its three rows together; `#subjects` has `scrollHeight > clientHeight`; the last section, scrolled into view, lies inside `#pane`'s box.
- `quiet_subject_jobs_share_one_line`: 30 stub jobs that heard nothing, 24 on a row labelled `ISM` and 6 on one labelled `Zigbee`. There is one `details.subject-quiet`, its summary is exactly `listening, nothing yet: 24 ISM, 6 Zigbee`, and no `section.subject-job` for any of them. Opened, it lists 30 lines. One subject for one `ISM` job gives that job a section and the summary `listening, nothing yet: 23 ISM, 6 Zigbee`.
- Update `scenario_subject_jobs_show_with_no_subjects_yet` to the quiet line. `scenario_subjects_table_has_padding_and_scrolls_sideways` must pass unchanged.

- [ ] Write the two scenarios and see them fail
- [ ] Change the CSS rule; change `render` to fold the quiet jobs
- [ ] Update the header contract in `subjects.js`, the changed scenario and the two docs pages
- [ ] Run `scripts/gates.sh --ui` with the four scenarios above
- [ ] Rewrite the `TODO.md` entry to the one item left; commit

**Commit:** `Subjects: a section keeps its height and the pane scrolls, and jobs that heard nothing share one line`

### Task 3: A signature accept moves its captures before the gate

**Model:** Opus.

**Files:** `crates/zeta-core/src/bursts.rs` (`BurstStore::pin`, `stage_copy`), `crates/zeta-core/src/node/mod.rs` (`signature_accept`), `crates/zeta-core/src/ops.rs` (`Op::SignatureAccept` in `apply`), `crates/zeta/src/operating_guide.rs` (the `signature_accept` entry); tests in `crates/zeta-core/src/bursts.rs` and `crates/zeta-core/tests/signatures.rs`.

**Requirement:** `TODO.md` "Left from cleanup round 7", the first **Captures** line (a signature accept pins its capture on an async worker while it holds the signature gate).

**As read:** `signature_accept` is synchronous and is called inline from the async `apply`. It takes `signature_gate` (a std mutex) first, then pins every capture of the proposal's set, one copy after another, then writes the record and the learned row. A watch's `supersede_by`, called on runtime workers, blocks on the same gate for the whole copy.

**Rulings (controller):**
- Split the move out of the pin. `BurstStore::move_to_state(&self, id: &str) -> Result<(), StoreError>` copies a volatile capture's samples into the state directory and records `store: state`, exactly as `pin` does today, and leaves `pinned` and the meta's `zeta:pinned` alone. `pin` calls it, then marks the pin. A capture already in the state directory returns at once. Two moves of one capture at once both answer `Ok`, as two pins do today.
- A capture gone by the time the move looks for it is `StoreError::Unknown`, whether the record went first or the open of its samples found no file. Today the second gives `Io`, and an accept fails on it.
- `Node::signature_stage(&self, id: &str) -> Result<(), OpError>` moves every capture in the provenance of a `Proposed` record, takes no gate, skips `Unknown`, and fails with `capture <c>: <error>` on any other error, as the accept's pin loop words it. For a record that is not `Proposed` it does nothing, so the accept that follows gives today's refusal.
- The operation runs `signature_stage` in `tokio::task::spawn_blocking` (as `capture_pin` does), then `signature_accept` as today. `signature_accept` keeps its pin loop under the gate: after the stage each pin is a meta write and an index write. The order pin, then accept, and what the gate protects, do not change.
- An accept refused after its stage leaves the samples in the state directory, unpinned. Nothing is undone: an unpinned capture there expires under the store's budget with the rest.
- Not in this task: the row file's write and the modes reload still run under the gate on the caller's worker ("Left from cleanup round 4", the first **Signatures** line). Leave that line, and say in the report whether the accept still blocks a worker on them.
- The `signature_accept` guide entry gains one sentence: with `--bursts-dir` the accept copies the proposal's captures into the state directory before it answers, so a wide set takes a moment. Regenerate `OPERATING.md` and the skill.

**Tests:**
- `bursts.rs` (unit, with the `two_dirs` helper and the `STAGING` hook): `a_move_leaves_the_capture_unpinned_in_the_state_dir`; `a_pin_after_a_move_copies_nothing` (the hook does not fire on the pin); `a_capture_gone_before_its_move_is_unknown` (the volatile file removed with its record, and with the record alone).
- `tests/signatures.rs`, with a new helper that opens the node with a volatile burst directory (model: `open_with` in `tests/capture_ops.rs`): `an_accept_with_a_volatile_store_moves_and_pins_its_captures` (after `Op::SignatureAccept`, each capture reads `pinned` and `store: state`, its samples are in the state directory and gone from the volatile one); `an_accept_refused_after_its_stage_leaves_the_captures_readable_and_unpinned` (`signature_stage`, then a `signature_reject`, then the accept, which is refused: the captures are listed, unpinned, in the state directory, and `iq_read` still reads them); `a_retract_beside_an_accept_leaves_a_shared_capture_pinned` (proposals A and B over one set, B accepted; then `signature_stage` of A, a retract of B, and the accept of A: the shared captures are pinned).

- [ ] Write the unit tests and see them fail
- [ ] Add `move_to_state`; have `pin` call it; map the lost file to `Unknown`
- [ ] Write the integration tests; add `signature_stage` and the `spawn_blocking` in the operation
- [ ] Add the guide sentence and regenerate the two guides
- [ ] Run `zeta-core`'s lib tests for `bursts`, `tests/signatures.rs`, `tests/capture_ops.rs`, `tests/learned.rs` and `tests/proposals.rs`, then the scoped gates
- [ ] Remove the line from `TODO.md`; commit

**Commit:** `Signatures: an accept moves its captures off the worker before it takes the gate`

### Task 4: A missing `--bursts-dir` is made private

**Model:** Haiku.

**Files:** `crates/zeta-core/src/bursts.rs` (`BurstStore::open_in`); `crates/zeta/src/operating_guide.rs`, `docs/how-to/identify-an-unknown-signal.md`, `docs/how-to/troubleshoot.md` (each has one sentence saying the node makes a missing directory).

**Requirement:** `TODO.md` "Left from cleanup round 7", the **Captures** line that begins "the node makes a missing `--bursts-dir` with the account's default mode".

**Rulings (controller):**
- `open_in` makes the volatile directory with a recursive `std::fs::DirBuilder` and, on Unix, mode `0o700`: each directory it makes is private, and one that exists keeps its mode. This is `create_private` in `crates/zeta-ext/src/external.rs`; copy its few lines, since `zeta-core` cannot depend on `zeta-ext`.
- The state directory's own `bursts` directory is not changed.
- The three sentences say the directory is made for the node's account only (mode 0700), and that an existing one is left as it is. Regenerate `OPERATING.md` and the skill; if Task 3 has landed, regenerate over its change.

**Test** (`bursts.rs`, unit, Unix only): `a_missing_volatile_dir_is_made_private_and_an_existing_one_keeps_its_mode`: a missing `a/b` under a temporary directory is made with both at `0o700`; a directory made at `0o755` before the open still reads `0o755`.

- [ ] Write the test and see it fail
- [ ] Change `open_in`; update the three sentences; regenerate the two guides
- [ ] Run `zeta-core`'s lib tests for `bursts` and the scoped gates
- [ ] Remove the line from `TODO.md`; commit

**Commit:** `Captures: a missing --bursts-dir is made with mode 0700`

### Task 5: A finished job's row stays in reach and says why it ended

**Model:** Sonnet.

**Files:** `crates/zeta-ui/web/agent.js` (`startJobs`: `visible`, `render`; `jobRow`; the doc comment on `finished_rows_s`), `crates/zeta-ui/web/view.js` (the key's `describe`), `crates/zeta-ui/web/style.css` (the `.job` rules); scenarios in `crates/zeta-ui/tests/e2e/ui.py`; `docs/reference/web-page.md` (the `finished_rows_s` and `view clear` rows), `docs/reference/themes.md` (the `.job` selectors), `docs/agents/field-craft.md` (the Clear stale sentence).

**Requirement:** `TODO.md` "Left from cleanup round 7", the two **UI** lines (the Jobs pane drops a finished row 60 s after the page first sees it finished; the page shows none of the round's context notes), and "Jobs: restart a stopped or failed job", its line "The button goes with the row".

**As read:** the node lists the last 50 ended jobs with no time limit. The 60 s is the page's alone: `visible()` hides a finished row `finished_rows_s` after the page first saw it finished. A job's record does not say who stopped it. A failed job that is stopped reads `stopped`, with its reason kept in `context.stopped_after`. No operation forgets one finished job, so a dismissal is the page's own.

**Rulings (controller):**
- **A row that failed stays in the list until it is dismissed.** That is a job whose status is `failed`, or `stopped` with `context.stopped_after`. `finished_rows_s` does not age it.
- Such a row gets a `button.dismiss` (text `×`, title `Dismiss this row; the job is not changed`) in its actions. The model is the video pane's dismissal (`failureOf`, `stillDismissed`, `video.js`): a dismissal is keyed on the job's id with its reason, so the same job failing again shows again; the set is pruned to the jobs still listed, capped at 64, and kept in `sessionStorage` under `zeta.jobs.dismissed`.
- **Every other finished row ages into a fold, not away.** After `finished_rows_s` (or at once when it is 0), a finished row moves into one `details.jobs-ended` at the end of the Jobs pane, with a dismissed row. Its summary reads `ended: <n>`. It is closed by default, its open state kept in `sessionStorage` as the pane's groups keep theirs. A row in the fold is the same row, Restart button included. The fold is not drawn when it would be empty.
- `view clear` and the Clear stale button hide every finished row, the fold's too, as they hide them today, until the page is reloaded. Clear all is unchanged.
- The key's `describe` and the `web-page.md` row say what it now means: seconds a finished job stays in the list before it moves to the ended fold.
- **The notes are shown on the row's second line**, in one `span.notes` before the id, and in full in the row's `title`. All of them read from `job.context`; `job.input` at the record's top level is another thing (the job an attached job reads) and is left alone.
  - `stopped_after`: the `.reason` cell reads `stopped after: <reason>`, in the colour a failed row's reason has.
  - `forced`: `forced: <text>`.
  - `released`: `released from watch <last six of from>`.
  - `kept_by`: `kept by watch <last six>`.
  - `input`: `input skipped <skipped_frames> frames (<skipped_ms> ms)`.
- `released`, `kept_by` and `input` sit on running jobs too: the notes are drawn for any row, not only a finished one.
- A stopped row with no note keeps `stopped` as its reason, as today.

**Scenarios** (a failed record and the notes are made by rewriting the `job_list` answer in a `page.route("**/op", ...)`, the fetch-and-modify pattern the suite already uses; the test node has no cheap way to fail a job):
- `a_failed_row_stays_until_dismissed`: with `finished_rows_s 1`, a record rewritten to `failed` still has its row and Restart button after 3 s; its `×` moves it into `details.jobs-ended`; the same id rewritten with another reason is back in the list.
- `a_stopped_row_ages_into_the_ended_fold`: with `finished_rows_s 1`, a stopped job's row leaves the list within 3 s, the fold reads `ended: 1`, and opened it holds the row with its Restart button. `view clear` removes the fold.
- `a_row_shows_its_context_notes`: one record given all five notes shows each text above, and its `title` holds them; a running record with `released` shows its note.
- Update `scenario_finished_rows_age_out` to the fold. `scenario_job_row_two_lines`, `scenario_a_stopped_row_restarts_under_its_id` and `scenario_jobs_clear_stale_drops_finished_rows_and_stops_nothing` must pass, changed only where they count rows the fold now holds.

- [ ] Write the three scenarios and see them fail
- [ ] Change `visible` and `render` for the kept rows, the dismissal and the fold
- [ ] Draw the notes in `jobRow`; add the CSS
- [ ] Update the changed scenario, the key's `describe`, the three docs files; regenerate `OPERATING.md` and the skill for the field-craft sentence
- [ ] Run `scripts/gates.sh --ui` with the seven scenarios above
- [ ] Remove the two **UI** lines from `TODO.md` and rewrite "The button goes with the row"; commit

**Commit:** `Jobs: a failed row stays until dismissed, ended rows fold, and a row shows its context notes`

---

## Order and landing

- Tasks 1 and 3 touch separate parts of `zeta-core` and can run side by side with anything.
- Task 4 after Task 3: both edit `bursts.rs` and regenerate the guides.
- Task 2 before Task 5: both edit `style.css`, `ui.py`, `web-page.md` and `themes.md`. Task 5 regenerates the guides again, over Tasks 3 and 4.
- One review per task, a whole-branch review, one fix wave. Then `scripts/gates.sh` over the branch with `--ui` naming every scenario the round added or changed, `scripts/public-check.sh` and `scripts/check-doc-links.sh`, then a fast-forward of main from the main checkout.
- One `CHANGELOG.md` entry for the round: the deadlock, the two panes, the accept's copy and the directory's mode.
- **Rollback:** no task changes a persisted record, an operation or a row, so an older binary reads everything this round writes. The page keeps three new `sessionStorage` keys an older page ignores. A `--bursts-dir` made by this round stays at mode 0700 under an older binary.
- **At the deploy** (the controller, on the operator's word): nothing beyond the binary. The field host's `--bursts-dir` already exists, so its mode does not change; the report gives the one `chmod` for the operator to run if they want it private.
- **On the page, after the deploy** (for `UAT.md`, written by the controller): about 35 decoders running, the Subjects pane scrolls and its quiet line counts them; a failed job stopped from the CLI keeps its row with `stopped after:` and its Restart button past a minute; a set started with `replace` across two radios over a watch that keeps a decoder on the other radio answers.

## Not in this round

**Kept from round 7's list for round 9**, in this order: the gates and races round 6 named (`source_set_input` and `source_set_gain` under no node gate, the handler resolved outside the source's gate, a child's `job_stop` while its watch restarts); the conflict on a controller's child that offers a refused retry; a process exit during a watch's teardown leaving a decoder with no owner; the Soapy tune-window test and `drained_at`; the page's feed follow-ups; a lenient `SourceInfo` for an older federated node.

**The rest of "Left from cleanup round 7"**: a released decoder's riders ended as the watch's; the watch `on_restart` tests' stand-ins and fixed sleeps; the plugin host's 4 s against the 5 s bound; the other **Captures** lines (a crash between a pin's index write and the volatile file's removal, `capture_unpin` under a `choose`, `iq_read`'s path, the unsynced index, pinned losses named apart, the run on a real tmpfs); a watch that did not keep a decoder again; the replay lines in `events.log`; a page that learns of a `modes_reload` only at its own reload; the agent's ungated `modes_reload`, `handler`, `job_restart` and `capture_pin`; `forced` cleared only by `job_restart`.

**Seen while planning, already in `TODO.md`:** the pane under the waterfall has a fixed height ("Page: resizable side column and bottom pane"), so Task 2 makes the Subjects pane scroll and does not make it taller; a signature's row write and modes reload under the signature gate ("Left from cleanup round 4").

**Larger items that are not cleanup:** jobs of one mode on one source sharing one Subjects table; plan 50's remaining tasks; the DVB-T2 and DVB-S spec, which has no plan.
