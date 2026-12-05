# Cleanup Round 4 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Close fourteen small debts from `TODO.md`, each with its own test, and take their entries out of `TODO.md`.

**Architecture:** Fourteen independent fixes in twelve tasks, each in the crate that owns the code. No new operation, no new op field and no change to an answer's shape. One harness change (`ui.py`) touches every page scenario's teardown.

**Tech Stack:** Rust 1.97 (workspace), JavaScript ES modules (`crates/zeta-ui/web`), Python + Playwright (`crates/zeta-ui/tests/e2e/ui.py`).

**Spec:** the `TODO.md` entries each task names (no design document: each entry is the requirement). Chosen by the operator on 2026-12-06 from the "quickest wins" list.

## Global Constraints

- Before landing, run `scripts/gates.sh` (scoped). No `--full`: this is a small fix batch.
- Run gates with a private target directory: `CARGO_TARGET_DIR=$CLAUDE_JOB_DIR/tmp/target`, deleted when the round's gates are done.
- In a worktree nested in the checkout, check formatting per crate: `cargo fmt -p <crate> -- --check`.
- This repository is public. In tracked files and commit messages, use roles. Never write a host name, an address or a position.
- Comments and doc comments follow the surrounding style: plain sentences, as the files already have them.
- Each task removes its own entry, or its line, from `TODO.md` in the same commit. Leave a section when it still holds other lines. Delete a section when its last line goes.

## Review Focus

1. **A one-shot command beside a running `serve`** (Task 7) must never write `bursts/index.json`. A read-only store refuses every write. A `serve` that owns the directory behaves exactly as before.
2. **A slow op that is legitimately slow** (classify step 3, `capture_decode`, `source_ensure` with `widen`) must not be cut off by Task 11's timeout. The timeout applies only where a caller asks for it.
3. **Supersede during a proof** (Task 8) must not deadlock on the modes registry. `remove_learned_row` reloads the rows, and `supersede_by` runs inside classify, identify and choose.
4. **An operator's own learned-row file** (edited, or there before the accept) survives a supersede, exactly as it survives a retract today.
5. **The `ui.py` teardown** (Task 6) must not hide a real failure. An exception raised by the scenario itself still fails it. Only route handlers still running after the scenario returns are cut off.

---

### Task 1: Hygiene: the driver's lockfile, a test's bare panic

**Files:**
- Modify: `crates/zeta-source-soapy-driver/Cargo.lock`
- Modify: `crates/zeta-core/tests/ops_stream.rs:392-394`
- Modify: `TODO.md` ("Left from plan 52": the `Cargo.lock` line; "Feed: follow-ups from plan 27's final review": the "Test nits" line loses its bare-`panic!()` clause)

- [ ] **Step 1: Update the path crates' entries in the lock, and nothing else**

Run: `cd crates/zeta-source-soapy-driver && cargo update -p zeta-core -p zeta-source-soapy -p zeta-source-soapy-driver --offline || cargo update -p zeta-core -p zeta-source-soapy -p zeta-source-soapy-driver`
Then: `git diff --stat crates/zeta-source-soapy-driver/Cargo.lock` and `git diff crates/zeta-source-soapy-driver/Cargo.lock | grep '^[-+]version'`
Expected: only `version = "0.1.0"` → `"0.3.0"` lines of the three path crates. If a registry crate's version moves, revert and use `cargo update -p <crate> --precise <its current version>` for that crate.

- [ ] **Step 2: Give the bare `panic!()` in `a_port_added_after_open_has_a_feed` a message**

`panic!("stream_list answers Streams")`, matching the file's other `let ... else` arms.

- [ ] **Step 3: Verify**

Run: `cargo test -p zeta-core --test ops_stream -- --exact a_port_added_after_open_has_a_feed`
Expected: PASS.

- [ ] **Step 4: Commit**

```bash
git add crates/zeta-source-soapy-driver/Cargo.lock crates/zeta-core/tests/ops_stream.rs TODO.md
git commit -m "Hygiene: the Soapy driver's lockfile at the workspace's 0.3.0; a test's bare panic names what it expected"
```

### Task 2: Speech: a URL with no host never prints its text

**Files:**
- Modify: `crates/zeta-speech/src/url.rs:172-178` (`shown`)
- Test: the `#[cfg(test)]` module of `crates/zeta-speech/src/url.rs`
- Modify: `TODO.md` ("Left from cleanup round 2", the **Speech** line: drop its first sentence, keep the 64 KiB sentence)

**Interfaces:** `fn shown(url: &Url) -> String` keeps its signature.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn a_url_that_cannot_be_a_base_shows_its_scheme_only() {
    let Err(e) = UrlBackend::new("mailto:user:pw@host", None, None, vec![]) else {
        panic!("refused");
    };
    assert_eq!(e, "mailto: no host");
    assert!(!e.contains("pw"), "{e}");
}
```

Adjust the constructor call to `UrlBackend::new`'s real parameters.

- [ ] **Step 2: Run it to see it fail**

Run: `cargo test -p zeta-speech --lib -- --exact url::tests::a_url_that_cannot_be_a_base_shows_its_scheme_only`
Expected: FAIL. The error holds `user:pw@host`.

- [ ] **Step 3: Implement**

In `shown`, when `url.cannot_be_a_base()`, return `format!("{}:", url.scheme())`. Otherwise keep the current behaviour.

- [ ] **Step 4: Run the test and its neighbours**

Run: `cargo test -p zeta-speech --lib url::`
Expected: PASS.

- [ ] **Step 5: Commit**

`Speech: a --stt-url that cannot be a base names its scheme only, never its text`

### Task 3: Core tests: two flakes polled to their end state

**Files:**
- Modify: `crates/zeta-core/tests/ops.rs:4793-4827` (`too_old_carries_the_rings_earliest_ns`)
- Modify: `crates/zeta-core/tests/recover.rs:576-585` (`an_attached_job_comes_back_with_its_input`)
- Modify: `TODO.md` (delete section "Test: `ops::too_old_carries_the_rings_earliest_ns` flaked once with a subtract overflow"; "Left from plan 49": drop `ops::too_old…` from the "Core tests seen to flake once" line; "Left from plan 52": the "A flaky test" line)

- [ ] **Step 1: `too_old…`: the cause**

The file source here is not real time and its recording has no start time, so its timestamps begin at 0. When `selection` returns before the ring has dropped its first 5 s, `ring_start - 5_000_000_000` underflows a `u64`. Confirm this by reading `FileSource`'s first timestamp (`crates/zeta-source-file/src/sigmf.rs:122`).

- [ ] **Step 2: `too_old…`: wait for the ring to hold no sample before 5 s**

Before building the old span, poll with the test file's `until` helper, or a 25 ms loop bounded at 10 s, until `node.ring(&source)`'s `earliest()` is at least `5_000_000_000`. Then take `ring_start` from it. Keep every assertion as it is.

- [ ] **Step 3: `recover.rs`: poll for the relaunched input's frames**

Replace the single `job_outputs` read and the single 3 s `recv` with an `until("the attached job's events flow again", Duration::from_secs(10), …)`. Each attempt re-reads `job_outputs(&attached)`, subscribes to the newest `StreamKind::Event` stream and `try_recv`s. A small async loop with `tokio::time::timeout(200 ms)` per attempt is fine.

- [ ] **Step 4: Verify each under load**

Run each 20 times pinned: `for i in $(seq 20); do taskset -c 0,1 cargo test -p zeta-core --test ops -- --exact too_old_carries_the_rings_earliest_ns -q || break; done`, and the same for `--test recover -- --exact an_attached_job_comes_back_with_its_input`.
Expected: 20 of 20 each.

- [ ] **Step 5: Commit**

`Tests: too_old waits for the ring to pass 5 s; the attached job's relaunch is polled for its events`

### Task 4: CLI test: `--keep` asserts the child, not the identify's last record

**Files:**
- Modify: `crates/zeta/tests/cli.rs:1686-1692`
- Modify: `TODO.md` ("Left from cleanup round 2": the **Test:** line)

- [ ] **Step 1: Change the assertion**

The one-shot can exit before the identify records its verdict, so the identify's record may still say `running`. Keep `v[1]` and `v[2]` as they are. Replace `assert_eq!(running_kinds(&jobs), ["pocsag_decode"])` with this:

```rust
let decoders: Vec<_> = running_kinds(&jobs).into_iter().filter(|k| k != "identify").collect();
assert_eq!(decoders, ["pocsag_decode"], "{jobs:?}");
```

Add one comment line saying why the identify's own record is not asserted.

- [ ] **Step 2: Verify**

Run: `cargo test -p zeta --test cli -- --exact then_tail_on_a_proving_identify_with_keep_leaves_the_child_running`
Expected: PASS.

- [ ] **Step 3: Commit**

`Tests: --keep on an identify asserts its child decoder, not the identify's unrecorded verdict`

### Task 5: Classify test: M17 holds no slot, whatever else is in range

**Files:**
- Modify: `crates/zeta-dsp/tests/classify.rs:319-341` (`m17_takes_no_classify_slot_from_pocsag`)
- Modify: `TODO.md` ("Left from cleanup round 2", the **Modes:** line: drop its first sentence, keep the P25/M17 vocoder look-up sentence)

- [ ] **Step 1: Replace the exact tried set**

The test's claim is "a slot was free and M17 still took none". Keep `outcome(m17) == None` and `outcome(pocsag) == Proved`. Replace the sorted `["aprs_decode", "pocsag_decode", "rds_decode"]` equality with:
- `!tried.contains(&"m17_decode")`;
- `tried.len()` under the classify trial cap. Use the constant classify uses, found in `zeta-core`'s classify path; if it is private, make it `pub` and use it, do not copy the number.

Update the comment: no list of rows in range.

- [ ] **Step 2: Verify**

Run: `cargo test -p zeta-dsp --test classify -- --exact m17_takes_no_classify_slot_from_pocsag`
Expected: PASS.

- [ ] **Step 3: Commit**

`Tests: M17's classify slot test no longer names every row in range`

### Task 6: UI harness: a scenario's routes come down before its context closes

**Files:**
- Modify: `crates/zeta-ui/tests/e2e/ui.py:15955-15956` (the per-scenario `finally: ctx.close()`)
- Modify: `TODO.md` ("Left from plan 52": "The UI suite on a loaded host" line: drop its `TargetClosedError` half, keep the deadline half)

- [ ] **Step 1: Check the Playwright version**

Run: `python -c "import playwright, importlib.metadata as m; print(m.version('playwright'))"`
Expected: 1.41 or later (`unroute_all(behavior=...)`). If it is older, stop and report.

- [ ] **Step 2: Unroute before closing**

In the `finally` before `ctx.close()`: for each page in `ctx.pages`, then for `ctx` itself, call `unroute_all(behavior="ignoreErrors")`, each in its own `try/except Exception: pass`. A route handler still running after its scenario returned (`decode_video_greys_when_the_box_is_too_wide`'s `r.fetch()`) then no longer raises `TargetClosedError` out of the harness.

- [ ] **Step 3: Verify**

Run: `scripts/gates.sh --ui decode_video_greys_when_the_box_is_too_wide,a_measuring_source_shows_its_notice` and check for two `PASS` lines (not `ui e2e skipped`).

- [ ] **Step 4: Commit**

`UI tests: the harness takes a scenario's routes down before closing its context`

### Task 7: Bursts: a one-shot beside serve opens the store read-only

**Files:**
- Modify: `crates/zeta-core/src/bursts.rs` (`BurstStore`, `open`, `persist`, `expire`)
- Modify: `crates/zeta-core/src/node/mod.rs:1712-1716`
- Test: `crates/zeta-core/src/bursts.rs` tests module
- Modify: `TODO.md` ("Left from plan 49": the last line, "A read-only open can still rewrite the burst-store index")

**Interfaces:**
- Produces: `pub fn open_read_only(state_dir: &Path, policy: BurstPolicy) -> Arc<BurstStore>`, mirroring `PacketStore::open_read_only` (`packets.rs:224`).

- [ ] **Step 1: Write the failing tests**

- `a_read_only_open_leaves_a_broken_index_in_place`: write `bursts/index.json` as `b"not json"`. `open_read_only` lists nothing. The file still holds `not json`, and no `index.json.broken-*` exists.
- `a_read_only_open_keeps_a_record_whose_files_are_gone_in_the_index`: open writable, write a capture, delete its data file, then `open_read_only`. The index file's bytes are unchanged.
- `a_read_only_store_refuses_writes`: on a read-only store, `write`, `pin`, `delete` and `expire` change nothing on disk, and the `Result`-returning ones are `Err`.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p zeta-core --lib bursts::tests::a_read_only`
Expected: does not compile (no `open_read_only`).

- [ ] **Step 3: Implement**

- Add `read_only: bool` to `BurstStore`. `open` sets `false`.
- `open_read_only` reads the index if it parses (otherwise lists it empty with an `eprintln!` as the packet store does), resolves the paths and filters out missing files in memory only. It makes no directory, renames nothing and persists nothing.
- `persist` on a read-only store returns `Err(io::Error::other("the burst store is read-only: another process owns the state directory"))` before touching the disk.
- `expire` changes nothing on a read-only store.
- Each public mutator that does not reach `persist` before changing files returns the same error first.
- In `Node::open`, choose `open` or `open_read_only` on `cfg.owns_state_dir`, as the packet store does at `node/mod.rs:1728`. Update the module doc and `owns_state_dir`'s doc comment (`node/mod.rs:134`) to name the burst store too.

- [ ] **Step 4: Verify**

Run: `cargo test -p zeta-core --lib bursts::` and `scripts/gates.sh --dry-run` (then run its plan for `zeta-core`).
Expected: PASS.

- [ ] **Step 5: Commit**

`Bursts: a process that does not own the state directory opens the burst store read-only`

### Task 8: Signatures: a superseded signature's learned row leaves the registry

**Files:**
- Modify: `crates/zeta-core/src/node/mod.rs:803-829` (`supersede_by`), `:2578-2650` (`remove_learned_row`), the retract and delete callers of `remove_learned_row`
- Test: `crates/zeta-core/tests/learned.rs`
- Modify: `TODO.md` ("Signatures: deferred minors from plan 19.3": the "A superseded signature's `learned_<id>` row stays live" line)

**Interfaces:**
- `fn remove_learned_row(&self, rec: SignatureRecord, why: &str) -> SignatureRecord`. `why` completes the note `row <mode> removed: the signature was <why>`. Retract and delete pass `"retracted"`, which keeps today's text. Supersede passes `format!("superseded by {mode}")`.

- [ ] **Step 1: Write the failing test** in `tests/learned.rs`, beside `a_retract_removes_the_learned_row_the_accept_wrote_and_a_restart_keeps_it_out`

`a_supersede_removes_the_learned_row_the_accept_wrote`:
- accept a framed signature as `accepting_a_framed_signature_writes_the_learned_row_and_it_decodes` does, and assert its `learned_<id>` row is in `modes_list`;
- prove the band with a mode row, as `a_proved_classify_supersedes_an_overlapping_learned_signature` does;
- assert: the record is `superseded`, `decoder` and `decoder_file` are `None`, `decoder_note` is `row learned_<id> removed: the signature was superseded by pocsag_decode`, the row is gone from `modes_list`, and its file is gone.

Add a second test, `a_supersede_keeps_a_learned_row_edited_since_the_accept`, modelled on `a_learned_row_edited_since_the_accept_outlives_its_retract`: the edited file stays.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p zeta-core --features test-fixtures --test learned -- a_supersede`
Expected: FAIL. The row is still listed.

- [ ] **Step 3: Implement**

- Add the `why` parameter.
- In `supersede_by`, on `Ok(rec)`, call `self.remove_learned_row(rec, &format!("superseded by {mode}"))`.
- First check that no caller of `supersede_by` holds the modes registry's lock or write handle. `remove_learned_row` reloads the rows. If one does, defer the removal with `tokio::spawn` on a clone of the node handle, and say so in `supersede_by`'s doc comment.
- Update `supersede_by`'s doc: "its generated row is removed as a retract removes it".

- [ ] **Step 4: Verify**

Run: `cargo test -p zeta-core --features test-fixtures --test learned` and `--test identify -- learned`
Expected: PASS.

- [ ] **Step 5: Commit**

`Signatures: a superseded signature's learned row is removed as a retract removes it`

### Task 9: Modes: a decoder-less row's reason names only the handlers not ready

**Files:**
- Modify: `crates/zeta-core/src/modes/mod.rs:1231-1250` (`no_decoder_reason`)
- Test: `crates/zeta-core/src/modes/mod.rs` tests module (beside the existing `NO_DECODER_REASON` tests)
- Modify: `TODO.md` (plan 47's "`no_decoder_reason` also lists ready handlers" line)

- [ ] **Step 1: Write the failing test**

`a_decoder_less_row_with_one_handler_ready_names_only_the_missing_one`: a row with `decoder: null` and two handler entries, one ready and one with a missing program. The reason, once the row is not ready, holds the missing handler's `; <id>: <reason>` and does not contain `: ready`. Reuse the module's existing fixture for decoder-less rows (`grep -n 'decoder: null\|"decoder":null' crates/zeta-core/src/modes/mod.rs`).

- [ ] **Step 2: Run it to see it fail**

Run: `cargo test -p zeta-core --lib modes::tests::a_decoder_less_row_with_one_handler_ready_names_only_the_missing_one`
Expected: FAIL (`; onair: ready` in the reason).

- [ ] **Step 3: Implement**

Skip handlers whose state is `Ready` in the loop. Update the doc comment: "for each handler that is not ready".

- [ ] **Step 4: Verify**

Run: `cargo test -p zeta-core --lib modes::`
Expected: PASS.

- [ ] **Step 5: Commit**

`Modes: a row with no decoder of its own names only the handlers that are not ready`

### Task 10: Choose: a proved row is never its own runner-up

**Files:**
- Modify: `crates/zeta-core/src/node/choose.rs:1421-1429` (`proved_at`)
- Test: `crates/zeta-core/tests/choice.rs` (beside `a_rider_is_not_the_runner_up_of_its_demodulator`), or `choose.rs`'s tests if `proved_at` is only reachable there
- Modify: `TODO.md` ("Left from plan 49": the "becomes its own runner-up" line)

- [ ] **Step 1: Write the failing test**

`a_row_step_1_guessed_and_step_2_proved_is_not_its_own_runner_up`: a `prev: Choice` whose `row` is `pocsag_decode` (step 1's best guess) and whose `runner_up` is `fm_demod`, then `proved_at(…, (2, "pocsag_decode", (job, "pocsag_decode".into())), …)`. Expect `runner_up.row == "fm_demod"`, not `pocsag_decode`. If `proved_at` is private, put the test in `choose.rs`'s `#[cfg(test)]` module.

- [ ] **Step 2: Run it to see it fail**

Expected: FAIL (`runner_up.row` is `pocsag_decode`).

- [ ] **Step 3: Implement**

One match for both arms. When `before`'s row is the answer, take `prev.runner_up`; otherwise take `before`. Then filter out the answer itself, and riders of the answer when the answer is a demodulator a rider proved (`answer != row`).

- [ ] **Step 4: Verify**

Run: `cargo test -p zeta-core --test choice` and `cargo test -p zeta-core --lib node::choose::`
Expected: PASS.

- [ ] **Step 5: Commit**

`Choose: a row proved after step 1 guessed it keeps step 1's runner-up, never itself`

### Task 11: Page: the jobs refresh gives up on an op that never answers

**Files:**
- Modify: `crates/zeta-ui/web/api.js:136-155` (`#request`, `op`) and its header comment (`:20-21`)
- Modify: `crates/zeta-ui/web/agent.js:1190-1205` (`readScan`), `:1647-1662` (`refreshOnce`)
- Test: `crates/zeta-ui/tests/e2e/ui.py`, a new scenario
- Modify: `TODO.md` ("Left from plan 49": the "One page op that never answers" line)

**Interfaces:**
- `api.op(obj, { timeoutMs = 0 } = {})`. With 0 there is no timeout, as today. Otherwise the request is aborted (`AbortController`) after `timeoutMs`, and the promise rejects with `OpError({error: "timeout", message: \`no answer in ${timeoutMs} ms\`}, 0)`.
- `export const REFRESH_OP_TIMEOUT_MS = 10000` in `agent.js`, with a `window.zetaTest` override only if the page already has such a hook for its other constants. Otherwise the scenario waits the full 10 s.

- [ ] **Step 1: Write the failing scenario**

`a_hung_job_list_does_not_hold_the_jobs_pane`:
- route `**/op` so that the first `job_list` request is never answered (keep the route, call neither `continue_` nor `fulfill` on it);
- start a job through the REST helper the other scenarios use;
- `expect` its row in the Jobs pane within `REFRESH_OP_TIMEOUT_MS + 6000` ms;
- unroute in `finally`.

- [ ] **Step 2: Run it to see it fail**

Run: `scripts/gates.sh --ui a_hung_job_list_does_not_hold_the_jobs_pane`
Expected: FAIL (the row never appears: every queued refresh waits on the hung one).

- [ ] **Step 3: Implement**

- `#request` takes a `timeoutMs`, makes an `AbortController` when it is over 0, clears the timer in `finally`, and maps an `AbortError` to the timeout `OpError`.
- `refreshOnce`'s `job_list` and `set_list` calls, and `readScan`'s `job_context` and `graph_get`, pass `{ timeoutMs: REFRESH_OP_TIMEOUT_MS }`.
- No other caller changes (Review Focus 2).

- [ ] **Step 4: Verify**

Run: `scripts/gates.sh --ui a_hung_job_list_does_not_hold_the_jobs_pane,scan_look_on_a_source_with_depths,job_row_two_lines`
Expected: three `PASS` lines.

- [ ] **Step 5: Commit**

`Page: the jobs refresh gives up on an op after 10 s, so one that never answers no longer holds the queue`

### Task 12: The unfilled-property rule, written once

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs:1631-1645`
- Modify: `crates/zeta-core/src/modes/handler_file.rs:298-315`
- Test: the existing tests that assert `not mapped by decoder.output.fields` (`row.rs:2905`, `:3238`) and handler_file's `is not mapped, and the row has no decoder of its own` tests must pass unchanged
- Modify: `TODO.md` (plan 47's "The unfilled-property rule is written twice" line)

**Interfaces:**
- Produces, in `row.rs`: `pub(crate) fn first_unfilled<'a>(properties: &'a serde_json::Map<String, serde_json::Value>, row: &Row, filled: impl Fn(&str) -> bool) -> Option<&'a String>`. It returns the first property that is not an envelope field (`ENVELOPE_FIELDS`), not written by a `derive` entry and not `filled`.

- [ ] **Step 1: Implement `first_unfilled` and use it in both places**

`row.rs` passes `|n| fields.contains_key(n)`. `handler_file.rs` passes `|n| fields.contains_key(n) || entry.consts.contains_key(n)`. Each keeps its own error text and error path.

- [ ] **Step 2: Verify that no behaviour changed**

Run: `cargo test -p zeta-core --lib modes::` and `cargo run -q -p zeta -- modes check --offline 2>&1 | tail -3` (if `--offline` does not exist, `zeta modes check --help` says what checks the rows without programs).
Expected: PASS, and the same row count as on main.

- [ ] **Step 3: Commit**

`Modes: one check of a row's unfilled properties, shared by rows and handler files`

### Task 13: Close the round

- [ ] **Step 1: Run the gates**

Run: `CARGO_TARGET_DIR=$CLAUDE_JOB_DIR/tmp/target scripts/gates.sh --ui decode_video_greys_when_the_box_is_too_wide,a_hung_job_list_does_not_hold_the_jobs_pane`
Expected: every step green. Report a FLAKY line with its test, never rerun it silently.

- [ ] **Step 2: Read `TODO.md`'s diff against main**

Every task removed only its own line. No section is left empty. "Cleanup: the rounds of small debts" names this plan beside the cleanup spike.

- [ ] **Step 3: Add "Left from cleanup round 4 (<date>)"** after "Left from cleanup round 3": one line per real finding from the task and final reviews. Leave nits out. Leave the section out if there are none.

- [ ] **Step 4: Run the public check and the doc links**

Run: `bash scripts/public-check.sh && bash scripts/check-doc-links.sh`
Expected: clean.

- [ ] **Step 5: Commit**

`TODO: cleanup round 4's leftovers`, only if Step 3 added any.
