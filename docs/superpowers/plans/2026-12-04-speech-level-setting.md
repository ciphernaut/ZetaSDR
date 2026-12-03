# The speech leveller as a setting (plan 53) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The vocoder seat's speech leveller becomes a setting, `speech_level` (`auto` or `off`), with a default on each mode row that a job or a set overrides, and it lands on `main` together with the leveller spike it is built on.

**Architecture:** The setting takes the path `audio_policy` already takes. A row's template names a string placeholder, `"$speech_level"`, in its decode node's params; `job_start` and `plan_start` take a nullable field that the job record keeps; `template::expand` fills the placeholder from the job, else from the row. A set file adds one default for its members. The stage reads its params and builds the seat with or without a `Leveller`.

**Tech Stack:** Rust 1.97 (workspace crates `zeta-core`, `zeta-dsp`, `zeta`), serde and schemars for ops, the mode rows in `modes/*.json`, the generated `OPERATING.md` and `skills/zetasdr/SKILL.md`.

**Spec:** `docs/superpowers/specs/2026-12-04-speech-level-setting-design.md` (read it first; section 8 holds the operator's rulings).

## Global Constraints

- The vocabulary is `"auto"` and `"off"` only. No numbers on a job or a set (ruling 2).
- Shipped row defaults: `dmr_decode` `"auto"`, `p25_decode` `"auto"`, `m17_decode` `"off"` (ruling 1).
- The page gets no start-form control; the job's detail shows the setting (ruling 3).
- Row numbers and their defaults: `level_target_rms` 0.2, `level_max_gain_db` 30, `level_max_cut_db` 20. The rise, fall and settle constants in `vocoder.rs` do not change.
- Refusal wording, exact: `speech_level: <kind> has no vocoder speech`.
- A `null` `speech_level` is left out of the serialised op and out of the job record (`skip_serializing_if = "Option::is_none"`), so an older node accepts the op and an older build reads the record.
- `OPERATING.md` and `skills/zetasdr/SKILL.md` are generated; never edit them by hand.
- This repository is public: roles only in tracked files and commit messages ("the field host"), no host names, addresses, site names or observed frequencies.
- Work only in the worktree `.claude/worktrees/dmr-volume-spike` on branch `worktree-dmr-volume-spike`. Use a private `CARGO_TARGET_DIR` for gate runs and delete it when the gates are done.
- Testing per task: that task's tests and their neighbours only. The crate suites, the workspace suite and the UI suite run once, in Task 8.
- Nothing is deployed and `main` is not moved by this plan; landing is the operator's step after Task 8.

## Review Focus

1. **A job started by a build before this field, resumed by this one.** Its record has no `speech_level`; it must resume on the row's default and not fail to load. Pinned in Task 5.
2. **An operator's own row in `--modes-dir` written before this field,** naming a vocoder decode stage without `"$speech_level"`. It must still load and run, levelled as the spike does (the stage's default when the param is absent is `auto`), and `speech_level` on a job of it is refused with the exact wording. Pinned in Tasks 3 and 4.
3. **A set-level default on a mixed set** (voice and non-voice members, such as a P25 trunk set with a spectrum or FM member). The non-voice members start untouched and are not refused. Pinned in Task 6.
4. **Silence and garbage through `off`.** With `off`, a frame of zeros and a frame at full scale come out sample for sample as the program wrote them: no gate, no clamp, no carried level updated. Pinned in Task 2.
5. **A row number that makes no sense** (`level_target_rms` of 0, above 1 or negative; a negative limit; a non-number). The job fails at launch with a message naming the param, and does not run unlevelled or panic. Pinned in Task 3.

---

### Task 1: Bring the branch up to `main`

The branch is 81 commits behind `main` (merge base `f555d141`) and carries the spike, the plan 51 docs and this spec. Both land together, so everything after this task is written against today's `main`.

**Files:** none of its own; conflicts are expected in `TODO.md` and possibly `crates/zeta-dsp/src/{vocoder,dmr_decode,p25_decode,m17_decode}.rs`.

- [ ] **Step 1:** `git rebase main`. Resolve conflicts keeping both sides' `TODO.md` entries; in code, keep `main`'s changes and re-apply the spike's `level: SpeechLevel::default()` lines and `Leveller` on top.
- [ ] **Step 2:** Run `cargo test -p zeta-dsp --lib vocoder` and `cargo test -p zeta-dsp --features test-fixtures --test jobs`. Expected: PASS, including the spike's two leveller tests.
- [ ] **Step 3:** Run `cargo clippy -p zeta-dsp --all-targets --all-features -- -D warnings` and `cargo fmt -p zeta-dsp -- --check`. Expected: clean.

No commit of its own (the rebase rewrites the branch's commits). Note in the ledger the new commit ids of the two spike commits (`abadb0c8`, `ccab6def` before the rebase).

### Task 2: The seat takes the setting

**Files:**
- Modify: `crates/zeta-core/src/ops.rs` (beside `AudioPolicy`, about line 1458)
- Modify: `crates/zeta-dsp/src/vocoder.rs`
- Modify: `crates/zeta-dsp/src/{dmr_decode,p25_decode,m17_decode}.rs` (the three `VocoderEnv` literals only, to keep compiling)

**Interfaces:**
- Produces, in `zeta_core::ops`:
  ```rust
  #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
  #[serde(rename_all = "snake_case")]
  pub enum Levelling { #[default] Auto, Off }
  impl Levelling { pub fn name(self) -> &'static str }   // "auto" | "off"
  ```
- Produces, in `zeta_dsp::vocoder`:
  ```rust
  #[derive(Clone, Copy, Debug, PartialEq)]
  pub struct LevelParams { pub target_rms: f32, pub max_gain: f32, pub min_gain: f32 }
  impl Default for LevelParams   // LEVEL_TARGET_RMS, LEVEL_MAX_GAIN, LEVEL_MIN_GAIN
  impl LevelParams {
      /// Err names the offending param: "level_target_rms: ...", "level_max_gain_db: ...", "level_max_cut_db: ...".
      pub fn new(target_rms: f64, max_gain_db: f64, max_cut_db: f64) -> Result<Self, String>
  }
  impl SpeechLevel { pub fn gain_db(&self, p: &LevelParams) -> Option<f32> }  // None before any measured frame
  ```
  `VocoderEnv` gains `pub levelling: Option<LevelParams>` (`None` is `off`); `Leveller::new(level: SpeechLevel, frame_s: f64, p: LevelParams)`.
- `LevelParams::new` accepts `0 < target_rms <= 1`, `max_gain_db >= 0`, `max_cut_db >= 0`, all finite; `max_gain = 10^(db/20)`, `min_gain = 10^(-db/20)`.

- [ ] **Step 1: Write the failing tests** in `vocoder.rs`'s test module:
  - `off_publishes_the_programs_speech_untouched`: spawn the seat on `tests/fake_zeta_mbe` with `levelling: None`; feed a frame the fake answers with zeros and one it answers at full scale; assert the published samples equal the program's, sample for sample, and `env.level.gain_db(&LevelParams::default())` is `None` afterwards.
  - `the_rows_numbers_are_honoured`: `Leveller::new(level, 0.02, LevelParams::new(0.1, 6.0, 20.0).unwrap())`; frames at RMS 0.02 settle at 0.04 (the 6 dB limit), frames at 0.05 settle at 0.1.
  - `numbers_that_make_no_sense_are_refused`: `LevelParams::new` is `Err` for targets `0.0`, `1.5`, `-0.2`, `f64::NAN` and for limits `-1.0`, each message starting with its param's name.
- [ ] **Step 2:** Run `cargo test -p zeta-dsp --lib vocoder`. Expected: the three fail to compile or fail.
- [ ] **Step 3: Implement** the items above. In `Vocoder::spawn`, build the `Leveller` only when `env.levelling` is `Some`; with `None` the reader publishes chunks as read. The spike's existing tests pass `LevelParams::default()`. The three decoders set `levelling: Some(LevelParams::default())` for now.
- [ ] **Step 4:** Run `cargo test -p zeta-dsp --lib vocoder` and `cargo test -p zeta-core --lib ops`. Expected: PASS.
- [ ] **Step 5: Commit** `The vocoder seat levels by a setting: off publishes the program's speech as it came`.

### Task 3: The stages read the setting from their params

**Files:**
- Modify: `crates/zeta-dsp/src/vocoder.rs` (the shared params struct)
- Modify: `crates/zeta-dsp/src/dmr_decode.rs` (`DmrParams`, line 155; `run`, line 917), `p25_decode.rs` (`P25Params`, line 120; `run`, line 677), `m17_decode.rs` (`M17Params`, line 108; `run`, line 732)
- Test: `crates/zeta-dsp/tests/jobs.rs`

**Interfaces:**
- Consumes: `Levelling`, `LevelParams::new`, `VocoderEnv.levelling` (Task 2).
- Produces, in `zeta_dsp::vocoder`:
  ```rust
  #[derive(Clone, Debug, Default, Deserialize)]
  pub struct LevelOpts {
      #[serde(default)] pub level: Levelling,              // absent: auto
      #[serde(default)] pub level_target_rms: Option<f64>,
      #[serde(default)] pub level_max_gain_db: Option<f64>,
      #[serde(default)] pub level_max_cut_db: Option<f64>,
  }
  impl LevelOpts { pub fn resolve(&self) -> Result<Option<LevelParams>, String> }  // off: Ok(None)
  ```
  Each of the three params structs holds it as `#[serde(flatten)] pub level: LevelOpts`.
- Produces: at launch each stage notes `{"<mode>": {"speech_level": {"setting": "auto"|"off"}}}` through `ctx.note` (`<mode>` is `dmr`, `p25`, `m17`), and when a call ends under `auto` notes `{"<mode>": {"speech_level": {"setting": "auto", "gain_db": <f32 rounded to 0.1>}}}` from `env.level.gain_db`.

- [ ] **Step 1: Write the failing tests:**
  - In each decoder's test module, `params_without_a_level_are_levelled`: `{}` (and for DMR `{"audio": "all"}`) parses and `resolve()` is `Some(LevelParams::default())`.
  - `level_off_resolves_to_no_leveller`: `{"level": "off"}` resolves to `None`, for each of the three.
  - In `tests/jobs.rs`, `a_row_number_that_makes_no_sense_fails_the_launch`: a `p25_decode` stage run with `{"level": "auto", "level_target_rms": 0}` returns `StageError::Failed` whose message contains `p25_decode params` and `level_target_rms`; the same for `-0.2`, `1.5` and `"loud"`.
  - In `tests/jobs.rs`, `the_job_says_its_speech_level`: a DMR job on the fixture with the fake vocoder notes `dmr.speech_level.setting == "auto"` at launch and a numeric `gain_db` after its call ends; with `{"level": "off"}` it notes `setting == "off"` and no `gain_db`.
- [ ] **Step 2:** Run those tests. Expected: FAIL.
- [ ] **Step 3: Implement.** `resolve()` fills absent numbers with 0.2, 30 and 20. In each `run`, a `resolve()` error becomes `StageError::Failed(format!("{KIND} params: {e}"))` before anything is spawned. The gain note is written where each decoder already ends a call (DMR per slot, both slots sharing the mode's one `speech_level` key: the later call's gain wins).
- [ ] **Step 4:** Run the tests of Step 1 and `cargo test -p zeta-dsp --lib`. Expected: PASS.
- [ ] **Step 5: Commit** `The voice decoders take their speech level from their params, and say it in the job's context`.

### Task 4: The row's default and the template

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`ModeRow`, line 54; `fill`, line 1938; the row checks)
- Modify: `crates/zeta-core/src/modes/template.rs` (`expand`, line 42; beside `names_audio_policy`, line 245)
- Modify: `crates/zeta-core/src/modes/mod.rs` (the `modes_list` entry beside `voices`, line 113) and `ops.rs`'s `modes_list` schema (about line 3990)
- Modify: `modes/dmr_decode.json`, `modes/p25_decode.json`, `modes/m17_decode.json`
- Modify: the callers of `template::expand` (`ops.rs:2743`, `ops.rs:8919`, `crates/zeta-core/tests/frame_rows.rs:270`, `tests/modes.rs:468`)
- Test: `crates/zeta-core/src/modes/template.rs` and `row.rs` test modules, `crates/zeta-core/tests/modes.rs`

**Interfaces:**
- Consumes: `ops::Levelling` (Task 2).
- Produces:
  ```rust
  // row.rs: on ModeRow, serde default, left out when None
  pub speech_level: Option<Levelling>,
  // template.rs
  pub const SPEECH_LEVEL_PLACEHOLDER: &str = "$speech_level";
  pub fn names_speech_level(row: &ModeRow) -> bool;
  pub fn expand(row, handler, block, tuning, out_rate_hz,
                audio_policy: AudioPolicy,
                speech_level: Option<Levelling>) -> Result<Graph, OpError>;
  ```
  `expand` fills the placeholder with `speech_level.or(row.speech_level).unwrap_or_default().name()`. The `modes_list` entry gains `speech_level: Option<Levelling>` (`null` for a row that takes none).
- Row files: each of the three rows gains top-level `"speech_level"` (`"auto"`, `"auto"`, `"off"` for DMR, P25, M17) and `"level": "$speech_level"` in its decode node's params.

- [ ] **Step 1: Write the failing tests:**
  - `template.rs`: `the_speech_level_is_the_jobs_else_the_rows`: on the shipped `m17_decode` row, `expand(.., None)` gives the decode node `"level": "off"`; `expand(.., Some(Levelling::Auto))` gives `"auto"`; on `dmr_decode`, `None` gives `"auto"` and `Some(Off)` gives `"off"`. `names_speech_level` is true for the three rows and false for `fm_demod` and `pocsag_decode`.
  - `row.rs`: `a_row_names_the_placeholder_and_its_default_together`: a copy of the DMR row without the top-level field is refused with field `speech_level` and its row id in the error; a copy of `pocsag_decode` with `"speech_level": "auto"` added is refused likewise.
  - `row.rs`: `a_voice_row_from_before_the_field_still_loads`: a copy of the P25 row with neither the field nor the placeholder loads; `names_speech_level` is false for it.
  - `tests/modes.rs`: `modes_list_says_which_rows_take_a_speech_level`: DMR and P25 entries `"auto"`, M17 `"off"`, `fm_demod` `null`.
- [ ] **Step 2:** Run `cargo test -p zeta-core --lib modes` and `cargo test -p zeta-core --test modes`. Expected: FAIL.
- [ ] **Step 3: Implement.** `fill` treats `SPEECH_LEVEL_PLACEHOLDER` as `AUDIO_POLICY_PLACEHOLDER` is treated (a string, checked with `Levelling::default().name()`), and it joins the known placeholders named in the unknown-placeholder error. The two existing `expand` callers in `ops.rs` pass `None` for now.
- [ ] **Step 4:** Run the tests of Step 1 and `cargo run -q -p zeta -- modes check`. Expected: PASS, every shipped row still passing its check.
- [ ] **Step 5: Commit** `Mode rows: a voice row's default speech level, auto for DMR and P25 and off for M17 until it is heard`.

### Task 5: `job_start`, `plan_start` and the job record

**Files:**
- Modify: `crates/zeta-core/src/ops.rs` (`Op::JobStart` beside `audio_policy`, line 304; `Op::PlanStart`; `check_audio_policy`'s neighbour, line 5316; the two call sites, lines 6175 and 8071; `JobKind::expand`, line 2743; `reexpand`, line 2536; `require_the_look`, line 1876)
- Modify: `crates/zeta-core/src/job.rs` (`JobRecord`, line 81)
- Modify: `crates/zeta-core/src/node/{mod,launch,retune}.rs` (where `rec.audio_policy` travels: `mod.rs:3670`, `mod.rs:3787`, `launch.rs:994`, `launch.rs:1065`, `retune.rs:96`, `retune.rs:260`, `retune.rs:444`)
- Modify: `crates/zeta/src/cli.rs` (beside `audio_policy`, lines 1463 and 2131)
- Modify: every `Op::JobStart { .. audio_policy: None .. }` literal in `crates/*/src` and `crates/*/tests` (about 60; `grep -rn 'audio_policy: None' crates`), adding `speech_level: None`
- Test: `crates/zeta-core/tests/ops.rs`, `crates/zeta-core/tests/recover.rs`, `crates/zeta-core/src/job.rs` test module

**Interfaces:**
- Consumes: `Levelling`, `template::names_speech_level`, `template::expand`'s new argument (Tasks 2 and 4).
- Produces:
  ```rust
  // both ops; JobRecord too
  #[serde(default, skip_serializing_if = "Option::is_none")]
  speech_level: Option<Levelling>,
  pub(crate) fn check_speech_level(kind: &JobKind, row: Option<&ModeRow>,
                                   speech_level: Option<Levelling>) -> Result<(), OpError>;
  ```
  The schema describes the field as `["string","null"]` with enum `["auto","off",null]`; it is optional in the published schema, placed after `audio_policy`. Where `(audio_policy, handler)` is carried as a pair through `reexpand` and the node, the pair becomes a small struct `StartOpts { audio_policy, speech_level, handler }` in `ops.rs` rather than a triple. CLI: `--speech-level auto|off` on `job start` and `plan start`.

- [ ] **Step 1: Write the failing tests** in `tests/ops.rs`:
  - `speech_level_is_refused_on_a_kind_without_vocoder_speech`: `job_start` of `fm_demod` and of `pocsag_decode` with `speech_level: Some(Off)` errors with exactly `speech_level: fm_demod has no vocoder speech` (and `pocsag_decode`); the same through `plan_start`; the same for an operator row with a vocoder stage and no placeholder (Review Focus 2).
  - `a_job_keeps_the_speech_level_it_asked_for`: `job_start` of `dmr_decode` with `Some(Off)`: its graph's decode node has `"level": "off"`, `job_list` shows `speech_level: "off"`, and after a retune of the source the re-expanded graph still has `"off"`.
  - `a_job_left_on_the_rows_default_follows_the_row`: `m17_decode` with `None`: the node has `"level": "off"` and the serialised record has no `speech_level` key.
  - `a_null_speech_level_is_not_serialised`: `serde_json::to_value` of a `job_start` with `None` has no `speech_level` key; one with `Some(Auto)` has `"auto"`.
  - In `tests/recover.rs`, `a_record_from_before_speech_level_resumes_on_the_rows_default` (Review Focus 1): write a job record JSON without the key into a state directory, start the node on it, and the resumed DMR job's decode node has `"level": "auto"`.
- [ ] **Step 2:** Run `cargo test -p zeta-core --test ops -- speech_level` and the `recover` test. Expected: FAIL.
- [ ] **Step 3: Implement.** `check_speech_level` is called beside `check_audio_policy` at both call sites. Add `speech_level: None` to every literal the compiler names. The identical-job message near `ops.rs:6359` (a second `job_start` of a running job) says the running job's `speech_level` beside its `audio_policy` when the row takes one.
- [ ] **Step 4:** Run the tests of Step 1, `cargo test -p zeta-core --test ops`, and `cargo build --workspace --all-targets --all-features`. Expected: PASS and a clean build.
- [ ] **Step 5: Commit** `job_start and plan_start take speech_level, kept in the job's record`.

### Task 6: Sets

**Files:**
- Modify: `crates/zeta-core/src/sets.rs` (`SetFile`, line 62; `Member`, line 131; `validate_member`, line 401; where a member becomes its op, about line 231)
- Modify: `RECIPES.md` (its set file example and the member fields it describes)
- Test: `crates/zeta-core/src/sets.rs` test module and `crates/zeta-core/tests/sets.rs`

**Interfaces:**
- Consumes: `check_speech_level`, the ops' `speech_level` (Task 5).
- Produces: `SetFile.speech_level: Option<Levelling>` and `speech_level: Option<Levelling>` on `Member::JobStart` and `Member::PlanStart`, each `#[serde(default, skip_serializing_if = "Option::is_none")]`. When a member becomes its op: its own value, else the set's value if the member's row names the placeholder, else `None`.

- [ ] **Step 1: Write the failing tests:**
  - `a_sets_speech_level_reaches_the_members_that_take_it`: a set with `speech_level: "off"`, one `dmr_decode` member, one `fm_demod` member and one `p25_decode` member with its own `speech_level: "auto"`: the ops built are `Some(Off)`, `None`, `Some(Auto)`, and the set starts with no refusal (Review Focus 3).
  - `a_members_speech_level_is_checked`: an `fm_demod` member with `speech_level: "off"` fails to load with field `speech_level`, the member's id, and `fm_demod has no vocoder speech`.
  - `a_sets_speech_level_no_member_takes_is_refused`: a set of `fm_demod` and `ais_decode` members with a top-level `speech_level` fails to load with field `speech_level`.
  - `the_shipped_sets_still_load`: every file in `sets/` parses and validates.
- [ ] **Step 2:** Run `cargo test -p zeta-core --lib sets`. Expected: FAIL.
- [ ] **Step 3: Implement.** A member whose row this node lacks is not counted either way for the top-level check (as `validate_member` already lets such a row pass).
- [ ] **Step 4:** Run `cargo test -p zeta-core --lib sets` and `cargo test -p zeta-core --test sets`. Expected: PASS.
- [ ] **Step 5: Commit** `Sets: a speech level for the set's voice members, and a member's own`.

### Task 7: The page's job detail

**Files:**
- Modify: `crates/zeta-ui/web/` only if the detail does not already render the context key
- Test: `crates/zeta-ui/tests/e2e/ui.py` (one scenario)

**Interfaces:**
- Consumes: the context note of Task 3, the record field of Task 5.

- [ ] **Step 1:** Add a UI scenario `job_detail_shows_speech_level`: start a `dmr_decode` job on a file source (the suite has no vocoder; the stage notes its setting at launch with or without one, so no speech is needed), open its detail, and poll until it shows `speech_level` with `auto`; start a second with `speech_level: "off"` through the op and poll until its detail shows `off`. Poll with the suite's `until` helper; do not read once.
- [ ] **Step 2:** Run `ZETA_UI_ONLY=job_detail_shows_speech_level cargo test -p zeta --test ui -- --nocapture`. Check the output for a `PASS` line and no `ui e2e skipped`.
- [ ] **Step 3:** If it fails because the detail does not render the key, render `speech_level` where the detail renders the mode's other context (the `vocoder` note), as `setting` and, when present, `gain_db` with one decimal and `dB`. No control is added.
- [ ] **Step 4:** Re-run Step 2. Expected: PASS.
- [ ] **Step 5: Commit** `The page: a voice job's detail shows its speech level`.

### Task 8: Prose, generated guides, and the gates

**Files:**
- Modify: `crates/zeta/src/operating_guide.rs` (the per-operation notes for `job_start` and `plan_start`, beside `audio_policy`'s; `crates/zeta/src/agents_md.rs:268` if the field notes live there)
- Modify: `modes/{dmr,p25,m17}_decode.json` (`notes`: one sentence each on `speech_level`; M17's says it is off until its speech has been heard on the air)
- Modify: `TODO.md` (the spike's entry: the setting exists, plan 53; M17's listen stays open), `UAT.md` (plan 53 checks), `CHANGELOG.md` if it has an unreleased section
- Regenerate: `OPERATING.md`, `skills/zetasdr/SKILL.md`

- [ ] **Step 1:** Write the prose. The `job_start` note says: which rows take it (`modes_list`'s `speech_level`), `auto` and `off`, that `null` is the row's default, that it is set at start and kept across a restart, and the refusal's wording.
- [ ] **Step 2:** Add to `UAT.md`, under plan 53: (1) a DMR job at the default and one with `speech_level: off` on the same channel, heard one after the other, the first clearly louder; (2) each job's detail on the page showing its setting, and a gain for the first; (3) an operator set with a top-level `speech_level: off` starting its voice members off; (4) M17 heard both ways when a signal is to hand, to settle its default.
- [ ] **Step 3:** Regenerate: `cargo run -q -p zeta -- operating-guide > OPERATING.md` and `cargo run -q -p zeta -- operating-guide --skill > skills/zetasdr/SKILL.md`.
- [ ] **Step 4: The gates,** with a private `CARGO_TARGET_DIR`:
  ```bash
  for c in zeta-core zeta-dsp zeta; do cargo fmt -p $c -- --check; done
  cargo clippy --workspace --all-targets --all-features -- -D warnings
  cargo test --workspace --no-fail-fast -- --skip ui_scenarios_pass_in_headless_chromium
  cargo test -p zeta-core --features test-fixtures --no-fail-fast
  cargo test -p zeta-dsp --features test-fixtures --no-fail-fast
  ZETA_UI_SHARDS=3 cargo test -p zeta --test ui -- --nocapture
  cargo run -q -p zeta -- operating-guide --check
  cargo run -q -p zeta -- operating-guide --skill --check
  cargo run -q -p zeta -- modes check
  bash scripts/public-check.sh
  bash scripts/check-doc-links.sh
  ```
  Expected: all clean; the UI run prints a `PASS` line for every scenario and no `ui e2e skipped`. A test that fails only under load is rerun alone and reported as FLAKY or FAIL, not waved through.
- [ ] **Step 5: Commit** `Speech level: the notes, the guides and the acceptance checks`, then delete the private target directory.
- [ ] **Step 6:** A whole-branch review of `main..HEAD` by a fresh reviewer (the spike's two commits included, since they land with this), its findings fixed, and the gates of Step 4 that the fixes touch rerun.

After Task 8 the branch is ready for the operator: a fast-forward of `main` from the main checkout, a deploy to the field host, and the `UAT.md` checks.
