# Source Input Selection (Plan 52) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

## RESUME HERE

- **State:** built 2026-11-28 on branch `worktree-source-input-selection`, not yet on `main`.
  Every task is done and reviewed; the whole-branch review's one fix wave is in and re-reviewed.
- **Gates at the end:** fmt, clippy, the workspace tests, the `zeta-source-soapy` suite, both
  `agents-md --check` runs, `public-check.sh`, `check-doc-links.sh`, and the whole UI suite in
  three shards (287 scenarios; green on its third run, the first two lost a shard to host load).
- **Not run on a device:** the driver crate was built against the library and read, never
  opened on a radio. Live acceptance is UAT.md, plan 52 (52.1 to 52.6); run 52.2 first. It
  waits for the operator's word to land and deploy.
- **What it left:** TODO.md, "Left from plan 52".

---

**Goal:** The operator sets which receive channel and antenna port a radio listens on while the
node runs, from the radio's box on the page and from every other transport.

**Architecture:**
- An input is `(channel, antenna)`. `Port` reports the current one with the options and takes a
  new one; `Op::SourceSetInput` applies it and the node keeps it in the source's record.
- `SoapySource` hands the change to its reader thread, which sets the antenna in place or, for
  another channel, closes the stream, selects the channel, restores rate, frequency and gain, and
  opens again. Jobs keep running through the gap.
- The worker protocol carries one more command and reply; the page lists the options in the box
  under the radio's tab.

**Tech Stack:** Rust 1.97 (workspace crates `zeta-core`, `zeta-source-soapy`,
`zeta-source-worker`, `zeta`, `zeta-agent`; `zeta-source-soapy-driver` outside the workspace),
the page's plain JavaScript in `crates/zeta-ui/web`, Playwright scenarios in
`crates/zeta-ui/tests/e2e/ui.py`.

**Spec:** `docs/superpowers/specs/2026-11-28-source-input-selection-design.md`. Read it first.

## Global Constraints

- The options are what the driver lists, under the driver's names: no per-radio table, no port
  hidden, renamed or ranked, no letter for a channel. `channel` counts from 0.
- Fewer than two options: `input` is `null`, and `source_set_input` is refused with
  `source has one input`.
- A switch takes no lease and asks no holder. Jobs are not restarted.
- The record is written only after the port accepted the input.
- `AGENTS.md` and `skills/zetasdr/SKILL.md` are generated; never edit them by hand.
- This repository is public: roles, not host names, addresses or positions ("the field host").
  Name no observed frequency or site.
- Tests: per task, its own tests and their neighbours. The workspace and UI suites run once, in
  Task 8. Use a private `CARGO_TARGET_DIR` (`scratch/target-plan52`) and delete it at the end.
- In this worktree a shell command containing the word `source`, or `git -C`, may be refused:
  put the command in a script file and run `bash <file>`. Format per crate:
  `cargo fmt -p <crate> -- --check`.
- No deploy to the field host in this plan. Live acceptance waits for the operator's word.

## Review Focus

1. **A switch on a faulted or absent device** returns the port's error, changes nothing, and
   writes no record. (Task 2 test `a_refused_input_is_not_recorded`.)
2. **A recorded input the device no longer offers** (another device behind the id): the node
   opens, `load_errors` gets `source <id>: input: <text>`, the record stays. (Task 2 test
   `a_recorded_input_the_device_lacks_is_reported_and_kept`.)
3. **A switch racing a retune**: both are serialised by the source's gate and applied in order;
   after both, centre, rate and input are the ones asked for. (Task 3 test
   `an_input_after_a_queued_retune_keeps_both`.)
4. **The new channel refuses the gain in force**: the switch stands and the gain reads as the
   driver has it. (Task 3 test `a_gain_the_new_channel_refuses_does_not_undo_the_switch`.)
5. **A worker respawn** (heal, or `source_measure`) comes up on the flag's input: the recorded
   input is applied again before the gain. (Task 2 test `a_heal_applies_the_input_before_the_gain`.)

---

### Task 1: The input types and the `Port` seam

**Files:**
- Modify: `crates/zeta-core/src/port.rs` (beside `GainInfo` and `Port::set_gain`)
- Modify: `crates/zeta-core/src/test_fixtures.rs` (the fixture port that records `set_gain`)
- Test: `crates/zeta-core/src/port.rs` unit tests

**Interfaces:**
- Produces:
  ```rust
  #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
  #[serde(deny_unknown_fields)]
  pub struct Input { pub channel: u16, pub antenna: String }

  #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
  #[serde(deny_unknown_fields)]
  pub struct InputInfo { pub current: Input, pub options: Vec<Input> }

  impl InputInfo {
      /// `None` unless `options` has two or more entries and holds `current`.
      pub fn of(current: Input, options: Vec<Input>) -> Option<Self>;
      /// `Unsupported("input ch <n> <antenna>: not one of ch 0 RX2, ch 0 TX/RX, ...")`.
      pub fn check(&self, want: &Input) -> Result<(), PortError>;
  }
  // on trait Port:
  fn input(&self) -> Option<InputInfo> { None }
  async fn set_input(&self, input: Input) -> Result<InputInfo, PortError> {
      Err(PortError::Unsupported("source has one input".into()))
  }
  ```
- Produces (fixture): the fixture port gains `with_inputs(options: Vec<Input>)` (the first is
  current), records every `set_input` in order next to its recorded gains in one shared call log
  (`calls() -> Vec<String>`, entries `set_input(1,RX2)` and `set_gain(40)`), and refuses a pair
  that is not an option through `InputInfo::check`.

- [x] **Step 1: Write the failing tests** in `port.rs`: `input_info_needs_two_options`
  (`InputInfo::of` with one option is `None`, with two is `Some`);
  `check_names_the_options` (the error text for `ch 2 RX2` on a two-channel list is exactly
  `input ch 2 RX2: not one of ch 0 RX2, ch 0 TX/RX, ch 1 RX2, ch 1 TX/RX`);
  `input_rejects_unknown_fields` (JSON `{"channel":0,"antenna":"RX2","x":1}` fails).
- [x] **Step 2: Run** `cargo test -p zeta-core --lib port::` — expect the three to fail to compile.
- [x] **Step 3: Implement** the types, the two trait methods and the fixture's inputs.
- [x] **Step 4: Run** the same command — expect PASS; `cargo clippy -p zeta-core --all-targets --all-features -- -D warnings`.
- [x] **Step 5: Commit** `Input: a source's receive channel and antenna port as a Port seam`.

### Task 2: The operation, the record and the restore

**Files:**
- Modify: `crates/zeta-core/src/ops.rs` (`Op` beside `SourceSetGain`; `SourceInfo` beside
  `gain`; `OpResult` beside `Gain`; the op's name in the name table; the dispatch beside
  `Op::SourceSetGain`)
- Modify: `crates/zeta-core/src/node/sources.rs` (`SourceRecord`)
- Modify: `crates/zeta-core/src/node/mod.rs` (`source_set_input` beside `source_set_gain`;
  `restore_inputs` called before `restore_gains`; where `SourceInfo` is filled)
- Modify: `crates/zeta-core/src/node/recover.rs` (the heal: input before gain)
- Test: `crates/zeta-core/tests/input.rs` (new, `required-features = ["test-fixtures"]` as
  `gain.rs` has in `Cargo.toml`), `crates/zeta-core/tests/recover.rs`, `crates/zeta-core/tests/ops.rs`

**Interfaces:**
- Consumes: Task 1's `Input`, `InputInfo`, `Port::input`, `Port::set_input`, the fixture's
  `with_inputs` and `calls`.
- Produces:
  ```rust
  Op::SourceSetInput { source: SourceId, channel: u16, antenna: String }   // "source_set_input"
  OpResult::Input(InputInfo)                                               // result "source_input"
  SourceInfo.input: Option<InputInfo>      // schemars required, nullable, as `gain`
  SourceRecord.input: Option<Input>        // #[serde(default)]
  pub async fn Node::source_set_input(&self, source: &SourceId, input: Input)
      -> Result<InputInfo, NodeError>
  ```
  The op's doc comment (it becomes the schema text): "Set which receive channel and antenna port
  the source listens on, live; one of `source_list`'s `input.options`. Every job on the source
  hears the new input after a short gap; none is restarted. Persisted and re-applied when the
  node opens."

- [x] **Step 1: Write the failing tests** in `tests/input.rs`, modelled on `tests/gain.rs`:
  - `source_set_input_switches_and_lists`: a fixture with options `0/RX2, 0/TX-RX, 1/RX2,
    1/TX-RX`; the op with `channel 1, antenna "RX2"` answers `current == 1/RX2`; `source_list`
    shows the same under `input`.
  - `the_input_is_recorded_and_restored_before_the_gain`: set input and gain, reopen the node on
    the same state directory with a fresh fixture: its `calls()` are
    `["set_input(1,RX2)", "set_gain(40)"]`.
  - `a_refused_input_is_not_recorded`: a pair that is no option is an op error naming the
    options, and `sources/<id>.json` has no `input`.
  - `a_recorded_input_the_device_lacks_is_reported_and_kept`: reopen with a fixture that has one
    channel: `load_errors` holds a line starting `source <id>: input: `, the record still has
    `input`.
  - `a_source_with_one_input_lists_null_and_refuses`: `input` is `null`; the op's error text is
    `source has one input`.
  - In `tests/recover.rs`, `a_heal_applies_the_input_before_the_gain`: after the fixture heals,
    its calls since the heal start with `set_input(1,RX2)` then `set_gain(..)`.
  - In `tests/ops.rs`: the op round-trips its JSON
    `{"op":"source_set_input","source":"b","channel":1,"antenna":"RX2"}`, and a missing
    `antenna` is refused.
- [x] **Step 2: Run** `cargo test -p zeta-core --features test-fixtures --test input` — expect compile failures.
- [x] **Step 3: Implement.** `restore_inputs` mirrors `restore_gains` (sorted by id, refusal into
  `load_errors` as `source {id}: input: {text}`). In `recover.rs` the input goes first and its
  refusal is logged `zeta: source {id}: input: {text}`. `source_set_input` writes the record
  after the port's `Ok`.
- [x] **Step 4: Run** the three test files (`--test input`, `--test recover`, `--test ops`, and
  `--test gain` as the neighbour) — expect PASS. Clippy on `zeta-core`.
- [x] **Step 5: Commit** `source_set_input: the op, its record, and the restore at open and after a heal`.

### Task 3: The SoapySDR source switches in its reader

**Files:**
- Modify: `crates/zeta-source-soapy/src/device.rs` (`SoapyDevice`)
- Modify: `crates/zeta-source-soapy/src/mock.rs` (`MockDevice`)
- Modify: `crates/zeta-source-soapy/src/source.rs` (`Status`, `Cmd`, the reader loop,
  `impl Port`)
- Modify: `crates/zeta-source-soapy/src/lib.rs` (`split_zeta_args`, `ZetaArgs`)
- Test: `crates/zeta-source-soapy/tests/soapy.rs`, unit tests in `lib.rs`

**Interfaces:**
- Consumes: Task 1's types.
- Produces on `SoapyDevice` (defaults so other implementers still build):
  ```rust
  fn rx_antennas(&self, channel: usize) -> Result<Vec<String>, String> { Ok(Vec::new()) }
  /// The channel every per-channel call addresses, and its antenna.
  fn input(&self) -> Result<(usize, String), String> { Ok((0, String::new())) }
  /// Address `channel` from now on and set its antenna. With another channel than the
  /// current one: only while no stream is open.
  fn select_input(&self, channel: usize, antenna: &str) -> Result<(), String> {
      Err("device has one input".into())
  }
  ```
- Produces on `MockDevice`: `with_inputs(self, per_channel: Vec<Vec<&str>>) -> Self`
  (`channels` follows its length); `select_input` is recorded in `calls` as
  `select_input(1,RX2)` and fails through the existing `fail` hook under the name
  `select_input`; a `select_input` to another channel while a stream is open is recorded as
  `select_input_while_open` and fails; `with_gain_range_on(channel, min, max)` gives a channel
  its own range.
- Produces: `ZetaArgs.channel: Option<u16>` from `channel=N` (a value that is no whole number
  from 0 to 65535 is the error `channel=<v>: not a channel number`).
- Produces: `SoapySource::set_input_now(&self, input: Input) -> Result<InputInfo, PortError>`
  (as `set_gain_now`, for the driver's `open`), and `Port::input` / `Port::set_input` on
  `SoapySource`.

**The reader's sequence for another channel** (the spec's section 5; the tests pin the order):
close the stream; `select_input(channel, antenna)`; `set_sample_rate` (the rate in force);
`set_frequency` (the centre in force); the gain setting in force through `apply_gain` (an error
here is dropped: Review Focus 4); `open_rx`; `activate`; then as after a reopening retune
(`clock.reanchor`, `Window::after(Tuned::Reopened, ..)`, `restarts` counted). On a failure before
`open_rx` succeeds: the same sequence back to the old input, the error returned as `Io`; if that
fails, the reader faults the port as a failed `reopen` does. For the same channel:
`select_input` only, then `Window::after(Tuned::InPlace { .. })`.

- [x] **Step 1: Write the failing tests** in `tests/soapy.rs`, on a mock with
  `with_inputs(vec![vec!["TX/RX", "RX2"], vec!["TX/RX", "RX2"]])` and a subscriber so a reader runs:
  - `the_options_are_every_channel_and_antenna`: `input().options` is `0/TX-RX, 0/RX2, 1/TX-RX,
    1/RX2` and `current` is what the device reports.
  - `an_antenna_on_the_same_channel_does_not_reopen`: after `set_input(0, "TX/RX")` the calls
    since hold `select_input(0,TX/RX)` and no `open_rx`.
  - `another_channel_reopens_in_order`: the calls since are, in order, `select_input(1,RX2)`,
    `set_sample_rate(..)`, `set_frequency(..)`, `set_gain(..)`, `open_rx`, `activate`, with no
    `select_input_while_open`; blocks arrive again; `stats().restarts` rose by one; `current()`
    is unchanged.
  - `a_failed_switch_goes_back`: with `select_input` failing once, the result is `Io`, `input()`
    reports the old input, and blocks arrive again.
  - `an_input_that_is_no_option_is_refused`: `Unsupported`, no device call.
  - `an_input_with_no_reader_goes_to_the_device`: no subscriber; `select_input(1,RX2)` is called
    on the caller's thread and `input()` reports it.
  - `an_input_after_a_queued_retune_keeps_both`: `tune` and `set_input` issued together; after
    both resolve, `current()` is the new tuning and `input().current` the new input.
  - `a_gain_the_new_channel_refuses_does_not_undo_the_switch`: channel 1's range is 0..=30, the
    gain in force 60: the switch is `Ok`, `gain().db` is what the mock reports on channel 1.
  - `a_device_with_one_input_has_none`: `hackrf_like()`: `input()` is `None`, `set_input` is
    `Unsupported("source has one input")`.
  - In `lib.rs`: `channel_is_taken_out_of_the_device_args` (`driver=uhd,channel=1,antenna=RX2`
    leaves `driver=uhd`; `channel=x` is the error above).
- [x] **Step 2: Run** `cargo test -p zeta-source-soapy --test soapy input` — expect compile failures.
- [x] **Step 3: Implement.** `Status` gains `input: Option<InputInfo>`, read at open from
  `rx_channels`, `rx_antennas` and `input`. `Cmd::Input { input, ack }` is handled in the reader
  loop beside `Cmd::Gain` (a closed ack is skipped). `Port::set_input` follows `set_gain`: check,
  `lost_error`, the gate, the live reader, else `reader_ended` and the device.
- [x] **Step 4: Run** `cargo test -p zeta-source-soapy` (the crate's whole suite: the reader is
  shared with every retune test) — expect PASS. Clippy and fmt on the crate.
- [x] **Step 5: Commit** `Soapy: the reader switches the antenna in place and the channel by a reopen`.

### Task 4: The real driver

**Files:**
- Modify: `crates/zeta-source-soapy-driver/src/lib.rs`

**Interfaces:**
- Consumes: Task 3's three `SoapyDevice` methods, `ZetaArgs.channel`, `set_input_now`.
- Produces: `Driver` holds `ch: AtomicUsize` (start 0) in place of `const CH`; every per-channel
  call reads it. `rx_antennas(channel)` is `dev.antennas(Direction::Rx, channel)`; `input()` is
  the channel and `dev.antenna(Direction::Rx, ch)`; `select_input` stores the channel and calls
  `dev.set_antenna`. `open()` applies `channel=`/`antenna=` through `set_input_now` when either
  is given: the channel defaults to 0, the antenna to the one the device reports on that
  channel. A name the channel does not list is refused naming them, as today.

- [x] **Step 1: Implement** (no mock stands for this crate; it is excluded from the workspace).
- [x] **Step 2: Verify it builds** against the installed library:
  `RUSTFLAGS="--cfg soapy" cargo build -p zeta --release` with the private target directory —
  expect success. If `libsoapysdr-dev` is absent, say so in the report and name the package.
- [x] **Step 3: No device run here.** The field host's radios are held by its node, which this
  plan does not stop; the driver's behaviour on a device is UAT 52.1 to 52.5. Say in the report
  that it was built and not run on a device.
- [x] **Step 4: Commit** `Soapy driver: the channel is a setting, and channel= joins antenna=`.

### Task 5: The worker protocol

**Files:**
- Modify: `crates/zeta-source-worker/src/wire.rs` (`PROTOCOL` 3 → 4, `Cmd`, `Reply`, `Hello`)
- Modify: `crates/zeta-source-worker/src/port.rs` (the snapshot's input, `Port::input`,
  `Port::set_input`)
- Modify: `crates/zeta-source-worker/src/serve.rs` (both hellos, the command)
- Modify: `crates/zeta-source-worker/src/bin/zeta-fake-worker.rs`
- Test: `crates/zeta-source-worker/tests/wire.rs`, and the crate's test that drives the fake
  worker for `set_gain` (find it with `grep -rn set_gain crates/zeta-source-worker/tests`)

**Interfaces:**
- Consumes: Task 1's types.
- Produces: `Cmd::SetInput { channel: u16, antenna: String }` (JSON
  `{"cmd":"set_input","channel":1,"antenna":"RX2"}`), `Reply::Input(InputInfo)`,
  `Hello.input: Option<InputInfo>` with `#[serde(default)]`. The node-side port keeps the
  hello's input and replaces it with each `Reply::Input`. `ZETA_FAKE_INPUTS="0:TX/RX,0:RX2,1:TX/RX,1:RX2"`
  gives the fake worker's port those options (the first current).

- [x] **Step 1: Write the failing tests:** `set_input_round_trips` and
  `a_hello_without_input_still_parses` in `tests/wire.rs`; `the_worker_port_switches_its_input`
  beside the fake worker's gain test (the hello's input is listed; `set_input(1, "RX2")` answers
  it as current; the fake's record file shows the call).
- [x] **Step 2: Run** `cargo test -p zeta-source-worker` — expect the new ones to fail to compile.
- [x] **Step 3: Implement.**
- [x] **Step 4: Run** `cargo test -p zeta-source-worker` — expect PASS. Clippy and fmt.
- [x] **Step 5: Commit** `Worker: set_input on the wire (protocol 4), the hello names the input`.

### Task 6: The CLI, the agent and the generated prose

**Files:**
- Modify: `crates/zeta/src/cli.rs` (`SourceCmd` beside `Gain`; its `Op` mapping; the list of
  node-writing commands near line 1962)
- Modify: `crates/zeta/src/agents_md.rs` (the op's note beside `source_set_gain`; `cli_form`;
  the `--source-soapy` paragraph: `channel=N`, and that `antenna=`/`channel=` are the input at
  open unless `source_set_input` recorded another)
- Modify: `crates/zeta-agent/src/radio.rs` (`RADIO_OPS`, and the test that loops over
  `source_set_gain`)
- Regenerate: `AGENTS.md`, `skills/zetasdr/SKILL.md`
- Test: `crates/zeta/tests/cli.rs`

**Interfaces:**
- Consumes: Task 2's op.
- Produces: `zeta source input --source <id> --channel <n> --antenna <name>`. The op's note:
  "Set which receive channel and antenna port a radio listens on, live: one of `source list`'s
  `input.options` (`input` is `null` for a source with no choice). Use it when a signal is
  expected and absent on a radio with a second input, or when the operator names a port. Every
  job on the source hears the new input after a short gap; none restarts. Persisted."

- [x] **Step 1: Write the failing test** in `tests/cli.rs`:
  `source_input_maps_to_the_op` (the parsed command is
  `Op::SourceSetInput { source: "b210", channel: 1, antenna: "RX2" }`), following the test of
  `source gain`.
- [x] **Step 2: Run** `cargo test -p zeta --test cli -- source_input` — expect FAIL.
- [x] **Step 3: Implement**, then regenerate both files with the two `agents-md` commands in
  `CLAUDE.md`.
- [x] **Step 4: Run** the test, `cargo test -p zeta-agent radio`, and both
  `cargo run -q -p zeta -- agents-md --check` forms — expect PASS and no drift.
- [x] **Step 5: Commit** `source input: the CLI form, the agent's tool and the regenerated reference`.

### Task 7: The page

**Files:**
- Modify: `crates/zeta-ui/web/app.js` (the source box near `srcMenuEl` and `refreshSrcMenu`;
  `healthPairs`; the `source …` command parser near line 920; the op result line near line 950;
  the header comment that lists the commands)
- Modify: `crates/zeta-ui/web/style.css` (the group and its current mark, beside `#src-menu`)
- Test: `crates/zeta-ui/tests/e2e/ui.py`

**Interfaces:**
- Consumes: `source_list`'s `input` and the `source_set_input` op (Task 2).
- Produces:
  - The box shows when the source has a `worker` record **or** an `input`. Under the existing
    buttons, when `input` is set: `div.inputs` with a heading "Input" and one
    `button.input-option` per option, text `ch <n> · <antenna>`, `data-channel`, `data-antenna`;
    the current one has `aria-current="true"` and is disabled. Each has the title
    `every job on this radio hears the new input after a short gap`. A click hides the box and
    applies `{op: "source_set_input", source, channel, antenna}` through `applyOp`.
  - `healthPairs` gains `["in", "<n>·<antenna>"]` after `gain`, only when `input` is set.
  - Command `source input <channel> <antenna>`; a wrong form answers
    `source input: expected <channel> <antenna>`.
  - Result line `input <source>: ch <n> <antenna>`.

- [x] **Step 1: Write the failing scenarios**, modelled on `scenario_run_link_diagnostics`
  (the e2e nodes run file sources, so the route gives `tone` an `input` and answers the op):
  - `scenario_source_input_switches`: the box lists four options, `ch 0 · RX2` current; a click
    on `ch 1 · RX2` sends exactly `{"op":"source_set_input","source":"tone","channel":1,
    "antenna":"RX2"}`; after the next poll (the route now reports `1/RX2`) that option is
    current and the transcript holds `input tone: ch 1 RX2`; the tab's health shows `1·RX2`.
  - `scenario_source_without_input_has_no_group`: a source with a worker and `input: null`
    shows the box without `.inputs`; a source with neither shows no box.
  - `scenario_source_input_command`: `source input 1 RX2` sends the same op; `source input 1`
    answers the usage line.
- [x] **Step 2: Run** them: `ZETA_UI_ONLY=source_input_switches,source_without_input_has_no_group,source_input_command cargo test -p zeta --test ui -- --nocapture`
  — expect three failures (and no `ui e2e skipped` line).
- [x] **Step 3: Implement.**
- [x] **Step 4: Run** the same three plus `run_link_diagnostics` (the box's neighbour) — expect PASS.
- [x] **Step 5: Commit** `Page: a radio's inputs in the box under its tab`.

### Task 8: The records and the gates

**Files:**
- Modify: `UAT.md` (a section "Plan 52: source input selection"), `TODO.md`, `CHANGELOG.md`,
  this plan's RESUME HERE

- [x] **Step 1: UAT.md**, checks 52.1 to 52.5: (1) a two-channel radio lists four options and a
  one-input radio none; (2) with a job running, a switch from the page keeps the job running and
  changes the level of a steady signal; (3) the choice holds after a node restart; (4) it holds
  after the device is unplugged and plugged back; (5) on a radio with named low-noise paths, each
  path is listed under the driver's name and can be chosen.
- [x] **Step 2: TODO.md**, a section "Left from plan 52": the policy gist (an optional rule in
  the source's record that picks the input: by band, or the better of two antennas for a job;
  the op stays the one writer); inputs of a source relayed from another node; a second stream
  for two channels at once.
- [x] **Step 3: CHANGELOG.md**: the op, the `channel=` key, worker protocol 4, and that an older
  node ignores a record's `input`.
- [x] **Step 4: Run the gates** from `CLAUDE.md`, all of them: fmt per crate, clippy on the
  workspace, the workspace tests, the whole UI suite (`ZETA_UI_SHARDS=3` on a loaded host), both
  `agents-md --check` forms, `scripts/public-check.sh`, `scripts/check-doc-links.sh`. Expect
  every one clean; report the UI suite's scenario count.
- [x] **Step 5: Commit** `Plan 52: UAT checks, what it left, and the changelog`, then delete the
  private target directory.
