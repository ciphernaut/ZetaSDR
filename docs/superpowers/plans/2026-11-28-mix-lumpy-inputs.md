# The mix and inputs that arrive in lumps: implementation plan (plan 51)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Speech that reaches the mix in lumps of up to half a second (a vocoder's) plays whole and evenly, while an evenly arriving input is delayed no more than today.

**Architecture:** Each mix input gets a playout queue that times samples by their frames' spans: a sample is due at its signal time plus the input's least arrival offset plus a delay that follows the spread of the offsets. The queue is a small pure module with its own tests; `mix.rs` swaps its per-input `VecDeque` and fixed cap for it and reports the delay.

**Tech Stack:** Rust 1.97, `zeta-dsp` (`mix.rs`, tokio paused-time tests), the generated agent guides.

**Spec:** `docs/superpowers/specs/2026-11-28-mix-lumpy-inputs-design.md`. Read its sections 3 and 5 before any task.

## Global Constraints

- Values from the spec, to be used verbatim: delay floor **40 ms**, ceiling **600 ms**, margin over the spread **20 ms**, statistics window **10 s**, overdue bound **200 ms**, ahead bound **delay + 200 ms**, an unclocked frame follows the last one if that ended under **100 ms** ago.
- An even input must behave as today: every existing test in `crates/zeta-dsp/src/mix.rs` and `crates/zeta/tests/mix.rs` passes with its thresholds unchanged, except the one this plan names in Task 2. If another needs a threshold moved, stop and report; do not move it.
- The mix's output (spans, 20 ms tick, `soft_limit`), mutes, the active set, its events, and the `dropped_ms` and `underruns` keys keep their meaning and shape. New context keys are additions.
- No change outside the mix: not `vocoder.rs`, not `main_stream.rs`, not `zeta-ext` (plan 50's pacer), not the page's player.
- Repository rules (`CLAUDE.md`): `AGENTS.md` and `skills/zetasdr/SKILL.md` are generated, never edited by hand; roles, not host or site names, in tracked files; `scripts/public-check.sh` clean.
- Testing: per task, its own tests and the file's neighbours; the crate suite once at the end of Task 2; the workspace gate once in Task 3. Use a private `CARGO_TARGET_DIR`. Two tests are known to fail under host load and pass alone (`acars::tests::acarsdec_decodes_our_fixture`, the 100 ms block mix test): re-run alone before blaming the change.

## Review Focus

1. **A source whose clock runs slow.** Offsets grow for ever; a base that never forgets would read it as spread and push the delay to the ceiling. Expected: the delay stays at the floor. (Task 1 test `a_slow_clock_does_not_grow_the_delay`.)
2. **A pause between overs.** The next over's first frame is seconds later in signal time; the queue must not play it early, nor count the pause as an underrun, nor let the delay fall mid-speech. (Task 1 `a_pause_is_kept_and_only_silence_lets_the_delay_fall`.)
3. **A span that jumps** (a retune, a relaunched job reusing the input's place, a recording that loops): forwards by minutes, or backwards. Expected: played as a new burst, no minutes of silence owed, no panic on subtraction. (Task 1 `a_jump_in_signal_time_starts_a_new_burst`.)
4. **A mute or a retune into a mute** clears the queue and its statistics, so a muted input cannot come back with a stale delay or old samples. (Task 2 keeps `a_retune_into_a_mute_clears_the_queue` passing and adds the delay assertion.)
5. **Many inputs, one lumpy.** The lumpy input's delay must not delay the others or thin their samples in the sum. (Task 2 `a_lumpy_input_beside_an_even_one_delays_only_itself`.)

---

### Task 1: The playout queue

**Files:**
- Create: `crates/zeta-dsp/src/mix_playout.rs`
- Modify: `crates/zeta-dsp/src/lib.rs` (add `mod mix_playout;` beside `pub mod mix;`)

**Interfaces:**
- Produces, all `pub(crate)`:

```rust
pub(crate) const DELAY_FLOOR_NS: u64 = 40_000_000;
pub(crate) const DELAY_CEILING_NS: u64 = 600_000_000;

/// One input's samples, each due at its signal time plus the input's base and delay.
pub(crate) struct Playout { /* private */ }

impl Playout {
    pub(crate) fn new(rate_hz: u64) -> Self;
    /// A frame that reached the mix at `now_ns` (the mix's clock).
    pub(crate) fn push(&mut self, now_ns: u64, span: Span, samples: &[f32]);
    /// Add the samples due by `now_ns` to `sum` (grown as needed), at most `max`.
    /// Returns how many it added.
    pub(crate) fn take(&mut self, now_ns: u64, max: usize, sum: &mut Vec<f32>) -> usize;
    /// Nothing queued: what a mute leaves. Forgets the statistics too.
    pub(crate) fn clear(&mut self);
    pub(crate) fn is_empty(&self) -> bool;
    pub(crate) fn delay_ms(&self) -> u64;
    pub(crate) fn dropped_samples(&self) -> u64;
    pub(crate) fn underruns(&self) -> u64;
    pub(crate) fn unclocked(&self) -> bool;
}
```

The rules `push` and `take` implement (the spec's section 3, made exact):

```text
offset(frame)  = now_ns - span.start            (signed; spans may be on another clock)
base           = least offset of the last 10 s  (two 5 s halves that rotate; no per-frame list)
spread         = greatest offset of the last 10 s - base
delay          = clamp(spread + 20 ms, 40 ms, 600 ms); it rises at once, and falls only in
                 take() when nothing is queued
due(t)         = t + base + delay, worked out in take() with the base and delay of that moment
unclocked      = span.start == 0, or span.end <= span.start, or span.start earlier than the
                 start of the frame queued ahead of it. Such a frame gets a span of its own
                 length: starting at the last frame's end if that end was due under 100 ms
                 ago or is still ahead, else at now_ns - base (a new burst). The flag stays set.
jump           = a clocked frame whose offset differs from base by more than 2 s either way:
                 the statistics are forgotten and it starts a new burst (offset is the new base)
take           = first drop, oldest first, every sample more than 200 ms overdue (counted in
                 dropped_samples); then give the samples with due <= now_ns, at most max
push           = after queuing, drop from the head whatever makes the queue's end due later
                 than now_ns + delay + 200 ms (counted)
underrun       = a push whose first sample is already more than 20 ms overdue on arrival while
                 the previous frame of the same burst ended under 100 ms before it: counted once
                 per push. (The delay has just risen to cover the next one.)
```

A frame is contiguous with the one ahead when its start is within 1 ms of that one's end; otherwise it begins a new segment with its own signal time. `Span` and `Timestamp` are `zeta_core::types`.

- [ ] **Step 1: Write the failing tests** in `mix_playout.rs` (`#[cfg(test)] mod tests`), with a helper `fn frame(start_ms: u64, len_ms: u64) -> (Span, Vec<f32>)` (48 kHz, samples a ramp so order and loss are visible) and `fn run(p: &mut Playout, from_ms: u64, to_ms: u64) -> Vec<f32>` (a `take` of at most 960 every 20 ms):

  - `an_even_input_keeps_the_floor_and_comes_out_whole`: 20 ms frames each pushed 5 ms after their span's end for 2 s; output equals input, `delay_ms() == 40`, `dropped_samples() == 0`, `underruns() == 0`, and the first sample comes out within 60 ms of its push.
  - `lumps_come_out_whole_and_evenly`: for 10 s, every 360 ms push eighteen 20 ms frames at once (spans contiguous, the last ending at the push time); after the first two lumps every 20 ms `take` yields exactly 960 samples, the output is the input in order with nothing missing, `dropped_samples() == 0`, `underruns() <= 1`, `380 <= delay_ms() <= 600`.
  - `the_delay_stops_at_the_ceiling`: 1 s lumps; `delay_ms() == 600`, and samples are dropped and counted, never reordered.
  - `a_pause_is_kept_and_only_silence_lets_the_delay_fall`: two lumpy overs 3 s apart: the second starts no earlier than 3 s after the first ended (to within the delay), `underruns()` unchanged across the pause, `delay_ms()` unchanged during the second over; then 12 s of even 20 ms frames with a 1 s silence at the end: `delay_ms() == 40` after it.
  - `a_slow_clock_does_not_grow_the_delay`: 20 ms frames whose spans advance 19.8 ms per 20 ms of `now`, for 60 s: `delay_ms() <= 60` throughout, `dropped_samples() == 0`.
  - `a_fast_clock_drops_and_counts`: spans advancing 20.2 ms per 20 ms, for 60 s: `dropped_samples() > 0`, and the queue never holds more than delay + 200 ms + one frame.
  - `spans_on_another_clock_play_the_same`: the even case with spans a day before `now`: same output, `delay_ms() == 40`, `unclocked() == false`.
  - `a_frame_with_no_span_plays_as_it_comes`: zero spans, 100 ms blocks every 100 ms: output whole, `unclocked() == true`, `underruns() == 0`; then a block 150 ms late: a new burst, heard 40 ms after its push.
  - `a_jump_in_signal_time_starts_a_new_burst`: an even input whose spans jump forward 10 minutes, then back 20: each first frame after a jump comes out within 60 ms of its push, nothing panics, `delay_ms() == 40`.
  - `clear_forgets_samples_and_delay`: after lumps, `clear()`: `is_empty()`, `delay_ms() == 40`, a `take` adds nothing.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p zeta-dsp --lib mix_playout`
Expected: does not compile (`Playout` not found).

- [ ] **Step 3: Implement `Playout`** to the interface and rules above. Segments as a `VecDeque` of `(signal_start_ns: i128 or i64, samples: VecDeque<f32>)`; all offset arithmetic signed, saturating at the conversions.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p zeta-dsp --lib mix_playout`
Expected: 10 passed.

- [ ] **Step 5: Commit**

```bash
git add crates/zeta-dsp/src/mix_playout.rs crates/zeta-dsp/src/lib.rs
git commit -m "Mix: a playout queue that times an input's samples by their spans"
```

### Task 2: The mix plays its inputs through the queue

**Files:**
- Modify: `crates/zeta-dsp/src/mix.rs` (`Mixed`, `Mix::context`, the tick loop, the module doc, the tests' `Bed`)
- Test: the same file's tests; `crates/zeta/tests/mix.rs` unchanged and passing

**Interfaces:**
- Consumes: Task 1's `Playout` and its two constants.
- Produces: `job_context.mix` gains `"delay_ms": {<job>: <ms>}` (only inputs above the 40 ms floor, as `dropped_ms` lists only non-zero) and `"unclocked": [<job>, ...]`; `dropped_ms` and `underruns` are fed from the queue's counters.

- [ ] **Step 1: Write the failing tests** in `mix.rs`. Add to `Bed`: `fn feed_span(&self, stream: &StreamId, start_ns: u64, samples: &[f32])` (as `feed`, with the frame's provenance span set from `frame_span`) and `fn now_ns(&self) -> u64` giving a span base the bed's frames share with the stage (read the stage's first output frame's span, or thread a known start: the bed runs with `start_paused`, so take the system clock once at `start` and add the elapsed tokio time).

  - `a_lumpy_input_comes_out_whole`: one input fed 360 ms lumps (eighteen 20 ms spans at once) every 360 ms for 5 s. From the third lump on the mix's frames are contiguous (`assert_contiguous`) and carry every sample in order; the context reads `dropped_ms == {}`, `underruns` at most 1 for the job, and `delay_ms[job]` between 380 and 600.
  - `a_lumpy_input_beside_an_even_one_delays_only_itself`: the same beside an input fed 20 ms spans evenly at another level; the even input's level appears in the sum within 60 ms of its first frame and in every frame after, and `delay_ms` has no key for it.
  - `an_input_without_spans_is_listed_unclocked`: the existing zero-span `feed`: heard as today and `unclocked == ["a"]`.
  - In `a_retune_into_a_mute_clears_the_queue`, add: `delay_ms` has no key for the input afterwards.

- [ ] **Step 2: Run them to see them fail**

Run: `cargo test -p zeta-dsp --lib mix::tests::a_lumpy`
Expected: FAIL (samples missing, `dropped_ms` non-empty).

- [ ] **Step 3: Put `Playout` in `Mixed`.** Replace `queue`, `feed_at`, `dried_at`, `dropped_samples`, `underruns`, `cap()` and the body of `feed()` with one `Playout` per input: `take()` (the frame handler) passes the frame's span and the tick's `wall_ns` to `push`; the tick calls `playout.take(wall_ns, TICK_SAMPLES, &mut sum)`, keeping the non-finite guard on what is summed; `silence()` calls `clear()`. Remove `PREBUFFER_MS`, `QUEUE_CAP_SAMPLES` and `UNDERRUN_WINDOW` from `mix.rs` and move the measured-margin paragraph of `PREBUFFER_MS`'s doc comment onto `DELAY_FLOOR_NS`. `context()` adds the two keys. Rewrite the module doc's paragraph on the queue and cap from the spec's section 3.

- [ ] **Step 4: Rename and re-aim the one test whose meaning changes.** `a_queue_over_200_ms_drops_its_oldest_and_counts_it` fed one zero-span lump and expected its head cut; a lump is now played out. Rename it `an_input_far_ahead_drops_its_oldest_and_counts_it` and feed zero-span audio faster than real time (100 ms blocks every 50 ms for 3 s): `dropped_ms` for the job is greater than 0 and the output stays in order. No other existing test changes.

- [ ] **Step 5: Run the mix's tests, then the crate and the node-level mix tests**

Run: `cargo test -p zeta-dsp --lib mix` then `cargo test -p zeta-dsp --features test-fixtures` then `cargo test -p zeta --test mix`
Expected: all pass; the two-tone tests print `underruns=0` in every window and `dropped_ms` stays `{}`.

- [ ] **Step 6: Commit**

```bash
git add crates/zeta-dsp/src/mix.rs
git commit -m "Mix: an input plays at its own time, held back by the spread of its arrivals"
```

### Task 3: What the guides and the operator read, and the gates

**Files:**
- Modify: `docs/agents/field-craft.md` (the mix's items 2 and 3, about line 289), `UAT.md` (the mix section's counter lines and a new plan 51 block), `CHANGELOG.md` (`## Unreleased`), `TODO.md`, `docs/superpowers/plans/2026-10-18-zetasdr-plan-series.md` (a "Plan 51 status" entry in the style of its neighbours), the spec's status line
- Regenerate: `AGENTS.md`, `skills/zetasdr/SKILL.md`

- [ ] **Step 1: `field-craft.md`.** Item 3 now says: `delay_ms` is how far behind its own stream a job is heard in the mix (absent at 40 ms; up to 600 for a job whose audio arrives in lumps, a vocoder's); `dropped_ms` counts audio thrown away because a job's audio ran more than 200 ms ahead of or behind its time (a source clock that drifts, or lumps beyond the ceiling); `underruns` counts frames that came too late to be played on time; `unclocked` lists jobs whose frames carry no usable span. Drop the sentence about the queue running over 200 ms.
- [ ] **Step 2: Regenerate the guides.**

Run: `cargo run -q -p zeta -- agents-md > AGENTS.md && cargo run -q -p zeta -- agents-md --skill > skills/zetasdr/SKILL.md && cargo run -q -p zeta -- agents-md --check && cargo run -q -p zeta -- agents-md --skill --check`
Expected: both checks exit 0.

- [ ] **Step 3: `UAT.md`.** Replace the line about raising `PREBUFFER_MS` with one that says the delay now follows the input, and add under a "Plan 51" heading: `- [ ] 51.1 A DMR talkgroup with traffic, heard through a mix over every source for ten minutes: the speech does not cut out; `job context` on the mix reads no `dropped_ms` and no `underruns` for the job, and a `delay_ms` for it between 200 and 600.` and `- [ ] 51.2 An FM channel in the same mix is heard as promptly as before (no `delay_ms` key for it).`
- [ ] **Step 4: `CHANGELOG.md`, `TODO.md`, the plan series, the spec.** One Unreleased entry naming the behaviour and the new context keys. In `TODO.md`'s "Spike: digital voice is quiet" replace the sentence that says the jitter buffer "wants its own short spec" with "built as plan 51". Spec status: built, with the date.
- [ ] **Step 5: The gates** (private target dir; `CLAUDE.md` lists them):

Run: `cargo fmt -p zeta-dsp -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo test --workspace -- --skip ui_scenarios_pass_in_headless_chromium`, `bash scripts/public-check.sh`, `bash scripts/check-doc-links.sh`
Expected: all clean. The UI suite is not needed: no page file and no mode or handler JSON changes.

- [ ] **Step 6: Commit**

```bash
git add -A
git commit -m "Mix: the guides, the acceptance checks and the changelog for lumpy inputs"
```

## After the tasks

A whole-branch review, then the operator's word to land and deploy. Live acceptance is UAT 51.1 and 51.2 on the field host with the operator listening; the deploy restarts the node, and a running set's jobs need a second `set_start` afterwards (`TODO.md`, "A restart leaves a running set's jobs failed").
