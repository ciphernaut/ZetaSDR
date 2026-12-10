# Intercept's coverage: Implementation Plan (plan 56)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An operator who knows iNTERCEPT finds its signal types here as mode rows and handler files: four more handlers for modes the node already decodes, eleven new rows (the spec's ten, with SSTV as two), and the seven mechanisms those need.

**Architecture:** Almost all of it is data (`handlers/*.json`, `modes/*.json`) run by the existing `external_decode` stage. The program block (`ProgramBlock`, `crates/zeta-core/src/modes/row.rs`) gains `options`, `files`, `status`, `artefacts` and `ends`, its input gains `gain` and `via: rtl_tcp`, and its `demod` gains `am` and `ssb`. A new artefact store mirrors the packet store (`packets.rs`) with two operations and one route. `rides` gains a `packet` stream, read by in-process packet-rider parsers in `zeta-ext`. Intercept's four Python decoders run in `intercept-rx`, a program in a repository of its own at `/Projects/intercept-rx`.

**Tech Stack:** Rust 1.97 (zeta-core, zeta-ext, zeta-dsp, zeta, zeta-ws, zeta-mcp, zeta-agent), the plain-JS page (`crates/zeta-ui/web`) and its Playwright scenarios, Python fakes for program tests (`crates/zeta-ext/tests/fake_*.py`), Python with `uv` for the out-of-repo `intercept-rx`.

**Spec:** `docs/superpowers/specs/2026-12-07-intercept-coverage-design.md`. Every task reads the spec section it names. The operator's eight rulings at its top are fixed. The last section records every decision, by the operator or by the plan's author, with its reason. Two questions are left for the operator there, both from the SatDump trial run; neither holds a task before Task 29.

**Revision 6, 2026-12-09.** Revisions 2 to 5 followed an outside review, named an agent profile for each task, and wrote in every decision; no question is open. Revision 6 follows a second review of the briefs: the sideband is resolved from the chosen handler, four large tasks are split (7, 8, 21, and 30's commits), the deferred and unverified rule is applied the same way in every phase, and what "lands" means is stated.

**Revision 7, 2026-12-10, after two trial runs.**

- **The LoRa trial run (Task 34): `meshtastic_decode` is parked.** `onair-rx` cannot give Meshtastic's frames. Task 35 does not run, phase 56.7 is closed, and Task 33's tree is the final one, so the full gates run there.
- **The SatDump trial run (Task 27) met its stop condition.** SatDump 1.2.2 runs on a pipe, ends on its timeout with exit 0 and answers on its status port, but four findings broke the mechanisms as planned. Its products are in subdirectories. It writes them in place and reads some back. It ignores the end of its input and finishes only on its timeout or a signal. It opens every radio on the host at each start. The plan gains three general block fields and one value: a path form for `artefacts.patterns` and `artefacts.when` (Tasks 15 and 16), `finish` (the new Task 25b) and `launch` (the new Task 28b). Tasks 28 and 29 are rewritten to what SatDump does. Decisions 20 to 27 give each choice and its reason.
- Tasks 15 to 28b were not built when this was written, so the changes cost no rework.

**Phases:** seven, numbered 56.1 to 56.7, built in order: a phase's mechanisms come before the rows that use them, no phase needs a later one, and each phase's `UAT.md` checks run with only that phase and the ones before it present. **"Lands" means a reviewed local commit on the plan's branch.** Nothing is pushed by a task; the operator pushes once, at the end. A phase ends with the scoped `scripts/gates.sh`, its `UAT.md` checks opened, and its `TODO.md` lines updated.

| Phase | Mechanisms | Rows and handlers |
|---|---|---|
| 56.1 | 3 program files, the `kiss_frames` parser | `multimon.json`, `direwolf.json`, `ais_catcher.json` |
| 56.2 | 1 row options, 2 demodulators (`am`, `ssb`) | `acarsdec.json`; `intercept-rx` 0.1.0 with `dsc_decode`, `morse_decode` |
| 56.3 | 6 the artefact store (files in subdirectories, and files taken only at the program's exit), its operations, route and page; a completion condition for a row's test | `sstv_decode`, `sstv_fm_decode`, `wefax_decode` (`intercept-rx` 0.2.0) |
| 56.4 | 4 input gain, IQ served as rtl_tcp; a joined field path; a program that ends its own run; a program asked to finish | `ism_decode`, `meters_decode` |
| 56.5 | 5 the status poll; a launcher a block carries | `lrpt_decode`, `apt_decode` |
| 56.6 | 7 rows that ride packets, a `pcap` test | `remote_id_decode`; the plan's full gates, on the final tree |
| 56.7 | none | the LoRa trial run, done: `meshtastic_decode` is parked and nothing is built |

**Agent profiles.** Each task has an `Agent:` line.

- **Build (MiMo):** one well-defined task with clear acceptance criteria, in few files. Its code goes to a free-tier endpoint, so it takes only work on this public repository.
- **Build fallback (Haiku 5.5):** the same kind of work where the context is too large for MiMo (`ops.rs`, `row.rs` and `external.rs` together, or several lifecycle paths), or the code must not go to a free endpoint (`intercept-rx`, which is unpublished and under a licence review).
- **Plan (Fable 5.2):** design decisions and trial runs of a real program, with their write-up. A trial run ends in a commit message or a `TODO.md` entry that states what was found, and may end in "stop and report".
- **Operator:** licence calls and live field checks.

A task with two profiles says which steps each takes.

## Global Constraints

- One operation set: every new verb or field is in `crates/zeta-core/src/ops.rs` and applied by `Node::apply`; transports only translate.
- A node with no new handler file installed and no new row started behaves exactly as before. Every existing test passes unchanged, with two kinds of exception, each updated in the task that moves it:
  - **inventories**, which list what is embedded: `EMBEDDED: [&str; 32]` (`crates/zeta-core/tests/modes.rs:25`) grows with each row; the handler-id lists grow with each handler file (`modes.rs:1515` for `aprs_decode` and `:1942` for `ais_decode` assert exactly `["builtin", "onair"]`; find the same for `pocsag_decode` and `acars_decode`); the pinned operation counts in Task 17. An inventory is updated to the new exact list, never loosened to a subset check.
  - nothing else. In particular the **order** tests stay as they are: `builtin` first, then handler files by id (`modes.rs:2227` and its neighbours). A new file that changes which handler the policy picks for a default start is a failure, not an inventory.
- **A mechanism is general.** Each block field is specified for a class of program. If a field would serve one program only, it goes in that program's arguments or a wrapper (spec, Anti-goals).
- **The lease decides the band.** No program owns a radio; the rtl_tcp bridge ignores a client's tuning (spec, mechanism 4).
- **Licences, by the repository's standing rule** (`docs/reference/licensing.md`, `NOTICE`'s "External programs", `deny.toml`): this repository is Apache-2.0 and takes no copyleft in-tree. A wrapped decoder runs as a separate process the operator installs; its wrapper is kept outside this repository under the wrapped work's licence (`onair-rx` is GPL-3.0-or-later, under OnAir's); the repository ships only the handler file, lists the program in `NOTICE` and describes it in `licensing.md`. `intercept-rx` follows it: outside the repository, under Apache-2.0, which is intercept's licence.
- **No intercept code, and no GPL code, enters this repository.** `intercept-rx`, rtl_433, rtlamr, SatDump, multimon-ng, acarsdec, AIS-catcher and direwolf are operator-installed programs. A missing one makes its row or handler `unavailable` with its reason; probing never runs a program beyond its `version` block.
- **`zeta-ext` depends on `zeta-core`, never the reverse.** A store or an interface a stage needs is defined in `zeta-core` and reaches the stage through `StageContext` (`crates/zeta-core/src/stage.rs`), as `packets: Option<Arc<PacketStore>>` does.
- **Rulings 7 and 8:** `ism_decode`, `meters_decode`, `dsc_decode` and `meshtastic_decode` carry `access: restricted`. A restricted row's artefacts are not stored, as its packets are not. Mesh is decoded off the air. The node never guesses a key.
- **A label only from a decoder.** No row reports a device, a drone make or a network from energy alone.
- Spelling: `artefact`, never `artifact`, in identifiers, operations, routes and prose. The glossary (`docs/reference/glossary.md`) gains the term in Task 19; the page and the docs say "packet file" for a packet capture, as `docs/style.md` does.
- Generated files are never edited by hand: `OPERATING.md`, `skills/zetasdr/SKILL.md`, `docs/reference/modes.md`, `docs/reference/errors.md`. Prose goes in `crates/zeta/src/operating_guide.rs` or `docs/agents/field-craft.md`; regenerate in every phase that adds a row, an operation or a field.
- Embedded handler files are listed in `EMBEDDED_HANDLERS` (`crates/zeta-core/src/modes/mod.rs:449`); its array length moves with each new file.
- Fixtures: synthesised or made by a script. A capture of somebody's traffic off the air never goes into git. A fixture over about 1 MB lives under `$ZETA_FIXTURES_DIR` with the script that makes or fetches it.
- Public repository: roles, not host names ("the field host", `field-host`); no observed traffic, MMSI, pager text, meter id or mesh node id from the air in a tracked file. The demo station is Brisbane Airport. `scripts/public-check.sh` and `scripts/check-doc-links.sh` clean before each phase lands.
- **Both reviews run on every task's diff** (Opus and GPT-6.2-Sol), before the task's commit is taken as done. A task is not finished on its tests alone.
- A Build agent that meets a choice the task does not settle stops and reports; it does not decide. The choice goes to Plan.
- Tests: per task, only its own tests and their neighbours. `scripts/gates.sh` at the end of a phase, with `--ui` naming the scenarios the phase touches. Scoped gates at each phase boundary. The full gates, `ZETA_FULL_GATES=1 scripts/gates.sh --full`, run once on the final tree: after 56.6 if the mesh row is parked (Task 34 says so), otherwise after 56.7. Task 34 found it parked (2026-12-10), so they run in Task 33. Use a private `CARGO_TARGET_DIR`. A test reading asynchronous state polls with the suite's `until` helper.
- Commit messages follow the repository's form, `<Area>: <what changed>`: `Handlers:`, `Modes:`, `Artefacts:`, `External:`, `Docs:`.

## Three levels of proof

A fake that prints the expected JSON proves the node, not a command line, a sample rate or a decoder. Each mechanism, row and handler file is proved at up to three levels, and each task says which it reaches.

- **(a) Mechanism, with a fake.** Hermetic, in CI: a Python fake beside `crates/zeta-ext/tests/fake_lines.py` stands in for the program. This is enough for a mechanism task to land.
- **(b) The real program on a known fixture, through the shipped row or handler entry.** As plans 45 and 47 required. The command is `zeta modes check <row> [--handler <id>] --strict`, and the line for the row must read `ok`. Without `--strict` a missing program or fixture is `skipped` and the exit is still 0 (`crates/zeta/src/modes_check.rs`, `Outcome::Skipped`), which proves nothing. The task's commit message records the program's version, the exact arguments and the `ok` line.
- **(c) Live reception on the field host.** `UAT.md` only. Never a condition of landing.

Rules:

- A row or handler file lands only with (b) `ok`, or as unverified under the one case below.
- **Deferred:** the builder cannot run the program (not installable on the build host, or held by an open question). The file does not land; `TODO.md` and `UAT.md` name it `deferred` with the reason, and the phase lands without it.
- **Unverified:** the program was run by hand on a real signal or recording and decoded it, but the fixture is too large for git and absent from `$ZETA_FIXTURES_DIR`, so (b) cannot run in the gate. Only then may the file land, with `TODO.md` and `UAT.md` naming it `unverified` and the row's `notes` saying so. This is the standing of plan 45's HFDL and DFM entries and plan 46's `dvbt_decode`. A program that was never run, or that ran and did not decode, is deferred, never unverified.
- (c) is for field observation: how many stations each decoder heard, a real DSC call, a sensor's range, CPU over a pass. A comparison of two decoders is never made on live counts alone: both run on **one recorded input** (`capture_decode` of one stored capture, or the row's fixture through each handler). Gain is compared on scaled copies of one fixture. Picture and lifecycle checks use a replay of a fixture.

## Where the spec and the code differ

Checked against `origin/main` at `5f336ed3`. The plan follows the code; each item says how.

1. **IQ is not always `cu8`.** A program's IQ is written in the block's own format: `cu8`, `cs8`, `cs16` or `cf32` (`Converter`, `crates/zeta-ext/src/external.rs:1508`). No IQ row uses `cu8` today. The true part is that the scaling is fixed. So `input.gain` (Task 22) applies to every format, and a row picks the widest format its program takes: `cu8` only where the program takes nothing else (the rtl_tcp bridge always).
2. **A program block gives more than text lines.** It may also give packets (`packets`, parsers `pcap` and `beast`) and a transport stream (`transport`). The spec's later sentence about handler outputs is right.
3. **The per-run directory exists only for `input.via: fifo`** (`run_subdir`, `external.rs:1183`; the pipe is `<run>/input`, `external.rs:465`), not for each program stage. Task 1 makes it for any block that needs one.
4. **A handler file has no `outputs` key.** Outputs are derived by `ProgramBlock::outputs()` (`row.rs:814`) from the block's `packets` and `transport`. "A handler's `outputs` gain `artefact`" becomes: `StreamKind` gains `Artefact`, and `outputs()` adds it when the block declares `artefacts` (Task 17).
5. **acarsdec needs an AM demodulator.** ACARS is MSK on an AM carrier, and the oracle test (`crates/zeta-dsp/src/acars.rs:657`) feeds acarsdec demodulated audio (`s16`, 48 kHz, `--sndfile`). The only `demod.kind` is `nbfm`. So `acarsdec.json` cannot land in the spec's step 1; it moves to 56.2, after `am`.
6. **`rides` cannot hold what mechanism 7 needs yet.** `Rides.with` takes built-in demodulator kinds only (`DEMOD_KINDS`, `row.rs:474`), `RideStream` is `Iq` or a reserved `Audio`, and `validate_rides` (`row.rs:1794`) refuses every row but a graph row with one `iq` root. Task 30 widens all three.
7. **The parents of the packet riders have no decoder of their own.** `wifi_decode`, `ble_decode` and `lorawan_decode` are `decoder: null` rows that only OnAir runs (plan 47). So `remote_id_decode` and `meshtastic_decode` work only on a node with `onair-rx` installed, and their fixtures are pcap files, not IQ.
8. **A job start already has a `sideband` field** (`Op::JobStart`, `ops.rs:246`), which only `ssb_demod` takes: `check_start_params` (`ops.rs:5813`) refuses it for every other kind. The spec's `$opt.demod` with `usb` and `lsb` would be a second name for it. The plan uses `sideband` (decision 3), so `sstv_decode` is two rows. A program row's expansion is given no sideband today (`ops.rs:3159`), `Tuning` has only a centre and a bandwidth, and `duplicate_of_as` (`node/mod.rs:4140`) drops it for a program row; Task 8b carries it through each.
9. **"TODO.md asks three times"** for the stored-file path: the quoted words appear once (the SatDump section). Two other lines point at the same path. No change to the plan.
10. **The multimon parser already reads POCSAG lines** (`crates/zeta-ext/src/parsers/multimon.rs`), and `flex_decode` already feeds multimon-ng `s16` at 22050 Hz through `nbfm`. `multimon.json` is data only.
11. **OnAir already serves the four Part A modes.** Each new file is a third handler of its mode, so the ranking's order among handlers that give less (`modes/policy.rs`, `pick`; a known gap in `TODO.md`, plan 46) can now arise on a stock node.
12. **Plan numbering.** The spec makes each step "a plan of its own". The operator ruled one plan with phases (question 1).
13. **The demodulator stages do not take the spec's parameters.** `AmParams` (`crates/zeta-dsp/src/am.rs:141`) has `audio_rate_hz`, `squelch_db`, `squelch` and `denoise`, refuses unknown fields and has no audio bandwidth. `SsbParams` (`am.rs:341`) needs `sideband`, `audio_rate_hz` and `audio_bandwidth_hz` (500 to 6000 Hz) and has no squelch. Task 8a expands each kind to its stage's real parameters.
14. **A subject key is one event field** (`Subject.key`, `row.rs:183`). The spec's ISM subject "keyed by model and id" needs a field built from two; the field-path forms (`One`, `First`, `Trimmed`) cannot join. Task 23 adds a joined form (decision 18).
15. **A program that exits by itself fails its job.** The runner treats exit 0 while its input is still open as a failure (`external.rs:703`: only `input_closed && s.success()` is `Ok`), and a failed job is relaunched by recovery. The spec's "ends on a `timeout_s` option" needs a block to say its program ends its own run (Task 25). `JobState` has no finished state; such a job ends `stopped` with a note.
16. **A handler file's `version` floor is the whole file's** (`HandlerEntry::program_block`, `handler_file.rs:129`). Raising `intercept.json` to 0.2.0 for SSTV and WeFax makes DSC and Morse unavailable on a host still running 0.1.0. The plan accepts that and tests it (Task 21c), as `onair.json`'s one floor has been raised (decision 15).
17. **`zeta modes check` takes the first event of the row's protocol** (`modes_check.rs`, `first_event`), compares it as a subset, waits at most 30 s (`TAIL_MAX_MS`) and removes its scratch node. A row whose first events are a start and progress lines, and whose picture takes longer, cannot pass as it stands. Task 20 gives a test a completion condition.
18. **A set's members are `job_start` and `plan_start` only** (`crates/zeta-core/src/sets.rs:130`). The spec's "a set can start both" (a parent and its packet rider) needs a member form. It is not built (decision 17).
19. **`handlers list` prints no version** (`handler_line`, `crates/zeta/src/main.rs:574`): mode, handler, state, outputs and the check time. The plan adds no display; `UAT.md` reads a program's version from the program and from the unavailable reason.
20. **The spec's `meters_decode` line uses `$port`** where its own mechanism 4 defines `$iq_port` for the bridge.
21. **SatDump gives no frame count** (Task 27). The spec's mechanism 5 names "lock, BER and frame counts". The status document has lock, BER and SNR; the frame count is only the size of a file. The rows' status has no `frames`.
22. **The spec's sweep moves a settled file while the program runs.** SatDump writes its products in place, in a subdirectory for each instrument, and reads some of them back to make its composites (Task 27). A moved file would break its run. Tasks 15 and 16 give patterns a path form and a block a way to say its files are taken only when it exits.
23. **"The job ends on a `timeout_s` option" is true and is not enough.** SatDump does not exit at the end of its input, and a stop kills it before it writes a picture. Task 25b lets a block name the signal that asks its program to finish.
24. **Ruling 4 says no wrapper repository for an awkward program.** SatDump needs a directory prepared before it starts, or it opens the host's radios. The preparation is a script in the row (Task 28b), not a program the operator installs.

## Review Focus

1. **A program that never connects, or connects twice, to the rtl_tcp bridge.** The job fails with a reason after a bound, not a hang; a second client is refused; a cancel before the connect, and while the client has stopped reading, ends within the stop bound; the port is closed when the job ends. (Task 24.)
2. **A client retunes the bridge.** A frequency or rate command that differs from the job's is logged once, ignored, and the stream is unchanged. (Task 24.)
3. **A file a program is still writing.** It is not moved until it is unchanged for the settle time; a symbolic link, a linked directory, a name outside the patterns and a file over the cap are never moved; the last sweep runs before the per-run directory is dropped, also on a kill and on a cancel during the settle interval. A block with `when: exit` has nothing moved while its program runs, and nothing at all after a kill or a failed exit. (Task 16.)
4. **The artefact route.** `GET /artefacts/<id>.<ext>` resolves from the record only: a path, `..`, a wrong extension and an unknown id are 404, and no restricted row's file exists to serve, whether the block is the row's own or a handler file's. (Tasks 15, 18.)
5. **An option the row does not allow.** Refused before any lease is taken or program started; two starts that differ only in an option are two jobs; a resumed, restarted, retuned or recovered job runs with the options it was started with, or fails saying why. (Tasks 6, 7a, 7b.)
6. **A program file's name and body.** A name cannot collide with the pipe, the output directory or another file; a port named only in a body is allocated; an option value cannot break out of the file's syntax. (Tasks 1, 6.)
7. **A program that ends its own run.** Exit 0 with `ends` declared stops the job, releases its lease, keeps its last files and is never relaunched; a non-zero exit, or an exit 0 without `ends`, still fails. (Task 25.)
8. **A packet rider and its parent.** The check is of the running parent's own handler, not the mode's union of outputs; two attaches at once make one rider; the rider follows a retune and stops with a stop. (Task 30.)
9. **A mesh frame with no key held.** One event with the header only; keys never reach `ops.log`, an event or `job_context`. (Task 35, which is not built: the mesh row is parked.)
10. **One-shot commands.** With `serve.lock` held, the artefact store opens read-only, as the packet store does. (Task 15.)
11. **A program asked to finish.** A stop still ends within the node's stop bound, whatever `grace_ms` says; the signal goes to the program's whole group; a program that ignores it is killed; a block without `finish` is stopped exactly as before. (Task 25b.)
12. **A launcher.** Its body takes no placeholder, so no option value reaches a shell; the block's program is still the one looked up, probed and named in a failure; the working directory is the run's own and is dropped with it. (Task 28b.)
13. **A program that opens the host's radios.** SatDump does at every start unless its radio plugins are left out. Neither row lands unless a run through the shipped row opens none. (Task 29.)

---

## Phase 56.1: program files, and three handlers

Spec: "Seven mechanisms" 3, "Part A". No open question holds this phase.

### Task 1: Program files, `$out_dir` and the per-run directory

Agent: Build fallback (Haiku 5.5): `row.rs`, `handler_file.rs` and `external.rs` together.

Proof: (a).

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock`, `PROGRAM_PLACEHOLDERS` near line 1235, `validate_program` near line 2044)
- Modify: `crates/zeta-core/src/modes/handler_file.rs` (`EntryFields` line 72, `program_block()` line 129)
- Modify: `crates/zeta-ext/src/external.rs` (`run_row` line 377, the port allocation near line 433, the fifo path line 465, `substitute` line 738, `run_subdir` line 1183)
- Test: `crates/zeta-core/tests/modes.rs`, `crates/zeta-ext/tests/external.rs`, a new fake `crates/zeta-ext/tests/fake_files.py`

**Interfaces:**
- Produces: `ProgramBlock.files: Vec<ProgramFile { name, body }>`; placeholders `$file.<name>` and `$out_dir` in `args`; in a file's `body`, every placeholder `args` takes.
- **The run directory's layout is fixed and collision-free:** `<run>/input` stays the pipe (unchanged); files go in `<run>/files/<name>`; the output directory is `<run>/out`. So no file name can meet the pipe, the output directory or a name the runner adds later. `name` matches `^[a-z0-9]([a-z0-9_.-]*[a-z0-9_-])?$`: it does not end in a dot, since a `$file.<name>` placeholder reads a dot after the name as a full stop, so `.` and `..` are refused as names, and two files of one name are refused at row validation, before any launch.
- **A placeholder is "used" when it is in `args` or in any file body.** One helper answers that for validation (`validate_program`: an unknown placeholder in a body is refused; `$fifo` in a body needs `via: fifo`) and for the runner (`uses_port`, `uses_packet_port`, the transport port and, later, `$iq_port` and `$status_port`), so a port named only in a body is allocated.
- Files are written mode 0600 into `<run>/files` (0700) before the program starts. The directory is made when the block has `files`, `artefacts` (Task 16), `$out_dir` or `via: fifo`, and is dropped when `run_row` returns.

- [ ] **Step 1:** Failing validation tests in `crates/zeta-core/tests/modes.rs`: a block with `files` parses; `$file.x` with no file `x` is refused; two files of one name are refused; names `..`, `a/b` and an empty name are refused; a body with an unknown placeholder is refused; a handler entry takes `files` too.
- [ ] **Step 2:** Failing stage tests in `crates/zeta-ext/tests/external.rs` with `fake_files.py` (it prints, as JSON lines, the text of the file named by its first argument and whether `$out_dir` exists and is writable):
  - the substituted body (`$center_hz`), the modes 0600 and 0700, and the directory gone after the stage ends;
  - **a port named only in a body:** the block's `args` hold no `$port`, the body does, `output.via` is `stdout`; the body's port is a real free port, not 0;
  - **a fifo and files in one run:** `via: fifo` with a file named `input` and a file named `out`: the pipe still works, both files are readable, `$out_dir` is a directory.
- [ ] **Step 3:** Run both; expect FAIL (`unknown field files`).
- [ ] **Step 4:** Implement. Keep the fifo path's behaviour byte for byte.
- [ ] **Step 5:** Run `cargo test -p zeta-core --test modes` and `cargo test -p zeta-ext --test external`; expect PASS.
- [ ] **Step 6:** Commit (`External: a program block may declare files, written into its run directory`).

### Task 2: The `kiss_frames` parser, and `direwolf.json`

Agent: Build fallback (Haiku 5.5): the binary read path is in `external.rs`.

Proof: (a) for the parser; (b) for the handler file.

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`Parser`, near line 1086)
- Modify: `crates/zeta-ext/src/parsers/kiss.rs` (make its unescaping and its AX.25-to-event conversion callable on a byte frame, without changing what the text parser gives)
- Create: `crates/zeta-ext/src/parsers/kiss_frames.rs`; modify `crates/zeta-ext/src/parsers/mod.rs` and the output reader in `external.rs` (line-based today, and `drain` at exit reads lines)
- Create: `handlers/direwolf.json`; modify `crates/zeta-core/src/modes/mod.rs` (`EMBEDDED_HANDLERS`)
- Test: `crates/zeta-ext/tests/external.rs` with a new fake `fake_kiss.py`; `crates/zeta-core/tests/modes.rs`

**Interfaces:**
- Produces: `Parser::KissFrames`, valid only with `output.via: tcp` (refused on `stdout` by `validate_program`). It reads binary KISS (FEND `0xC0`, FESC escapes, the port and command byte) from the socket. It **reuses** `kiss.rs`'s unescaping and AX.25 conversion, so the two parsers give the same event for the same frame; a test feeds one frame through both and compares.
- **A frame is bounded:** bytes since the last FEND beyond 4096 are dropped up to the next FEND, counted, and noted once in the job's context (`external.kiss.oversize`). An unterminated stream cannot grow the buffer.
- **The reader has a binary path.** For a binary parser the runner reads bytes, not lines, and at the child's exit it drains what the socket still holds as bytes, so a complete last frame is delivered. A partial last frame is dropped.
- `handlers/direwolf.json`: mode `aprs_decode`; audio `s16` 22050 on stdin through `nbfm`; `files` holds `direwolf.conf` (`ADEVICE stdin null`, `ARATE $rate_hz`, `ACHANNELS 1`, `KISSPORT $port`, `AGWPORT 0`, one channel `MODEM 1200`), and the arguments give the rate again where direwolf takes it (`-r $rate_hz -b 16 -n 1`): direwolf's default is 44100 Hz, and at the wrong rate it decodes nothing and says nothing; `output` `tcp` on `$port`, parser `kiss_frames`; a `version` block.

- [ ] **Step 1:** Failing unit tests in `kiss_frames.rs`: one frame; two frames in one read; a frame split across reads; escaped `0xC0` and `0xDB` in the payload; a non-data command byte is skipped; garbage before the first FEND is dropped; 10 000 bytes with no FEND keep the buffer under the bound, and the next good frame still parses; the same frame through `kiss` (as hex) and `kiss_frames` gives equal events.
- [ ] **Step 2:** Failing stage tests: `fake_kiss.py` binds `$port` and writes two KISS frames holding synthesised AX.25 (the callsigns the APRS row's own tests use); assert two `aprs` events with the row's subject key. A second run writes one frame and **exits at once**: the event still arrives.
- [ ] **Step 3:** Implement the parser and the binary read path.
- [ ] **Step 4:** Write `handlers/direwolf.json`; add it to `EMBEDDED_HANDLERS`; update the `aprs_decode` handler inventory (`modes.rs:1515`) to `["builtin", "direwolf", "onair"]`; extend the test in `crates/zeta-core/tests/modes.rs` that validates every embedded handler file against its rows.
- [ ] **Step 5:** (b): `cargo run -q -p zeta -- modes check aprs_decode --handler direwolf --strict` reads `aprs_decode@direwolf: ok`. Record direwolf's version, its arguments, the input rate it reports at start (it must read 22050) and the `ok` line in the commit. If direwolf cannot be installed on the build host, the parser lands and the file is **deferred**.
- [ ] **Step 6:** Commit (`Handlers: direwolf for APRS, over a binary KISS parser`).

### Task 3: `multimon.json` for POCSAG

Agent: Build (MiMo).

Proof: (b).

**Files:**
- Create: `handlers/multimon.json`; modify `EMBEDDED_HANDLERS`
- Test: `crates/zeta-core/tests/modes.rs`; `crates/zeta-ext/tests/external.rs` (`fake_lines.py` with recorded-form lines)

- [ ] **Step 1:** Failing test (a): `fake_lines.py` prints one `POCSAG1200: Address: ... Function: ... Alpha: ...` line with made-up content; through the handler entry the event has the row's `address`, `function`, `baud`, `kind` and `text`.
- [ ] **Step 2:** Write the file: programs `multimon-ng`; args `-t raw -a POCSAG512 -a POCSAG1200 -a POCSAG2400 -q -`, with **no `-f`**: multimon-ng then chooses alpha or numeric from each page's function bits. `-f alpha` forced numeric pages to alpha, and `-f auto` guessed from the content and failed the fixture, so neither is used. The fixture proves the alpha page only; numeric decoding is unproven. Audio `s16` 22050 through `nbfm` at 4500 Hz (the in-crate POCSAG decoder's nominal deviation; the row has no demodulation of its own); parser `multimon`; `fields` mapping the row's subject key. A `version` block probes `-t raw -a POCSAG1200 -` with stdin closed, which prints the banner on stderr and exits 0 (`-h` and `--version` both exit 2, so they cannot serve).
- [ ] **Step 3:** (b): `modes check pocsag_decode --handler multimon --strict` reads `ok`. Record the version.
- [ ] **Step 4:** Commit (`Handlers: multimon-ng for POCSAG`).

### Task 4: `ais_catcher.json`

Agent: Plan (Fable 5.2): a trial run of AIS-catcher, then the file or the deferral.

Proof: (b), or deferred. Spec: Part A, the AIS-catcher bullet; "Left to the builder".

**Files:**
- Create: `handlers/ais_catcher.json`; modify `EMBEDDED_HANDLERS`
- Test: as Task 3, with NMEA lines of a synthesised vessel

**Done, 2026-12-10: the file landed.** What the trial run found, so nobody repeats it:

- AIS-catcher is not packaged on the build host. It builds in user space from its repository at the tag `v0.71` (`cmake .. -DCMAKE_BUILD_TYPE=Release && make`, no sudo), and the binary went to `~/.local/bin`.
- **It takes one channel.** `-c X` is its mode for a single channel at the input's own centre, for input rates from 12 to 192 kHz (48, 96 and 192 kHz without resampling). So the row's 25 kHz band is enough and no `band` field is needed.
- Arguments: `-c X ? -r CF32 . -s $rate_hz -o 5`. `-r <format> .` reads raw IQ on stdin (`CF32`, `CS16`, `CU8`, `CS8`; the entry uses `cf32`, the widest). Each line is flushed as it is decoded, and the program exits at the end of its input.
- **JSON lines, not NMEA** (changed after the reviews, 2026-12-10). `-o 5` prints one JSON object a message, fully decoded, read by `json_lines`. The first version used `-n` and the `nmea` parser, which reads one sentence at a time: a type 5 static report is two sentences, so it gave the name and callsign with no destination, then a second event with every field null. AIS-catcher joins the sentences itself, so the report is one event with its destination, and the `nmea` parser gains no state. The object's `nmea` array (the raw sentences) is mapped to the row's `nmea`. A value the message marks unavailable (a heading of 511) is left out of the object, so it reads null, as from the row's own decoder. `signalpower` and `ppm` go in `extra`.
- **The channel letter.** With `-c X` the letter in each sentence is whatever the arguments give, and nothing in a handler entry's arguments follows the job's centre. `?` asks for a blank letter, and the JSON's own `channel` then repeats the `?`, which says nothing true, so the entry maps no `channel` and the handler's events carry none. The row's own decoder gives `A` or `B` from the job's band.
- Version: `-h` prints `AIS-catcher (build <date>) v0.71-0-g<commit>` on stderr and exits 0; the file's floor is 0.71, the version proved.
- (b): `zeta modes check ais_decode --handler ais_catcher --strict` reads `ais_decode@ais_catcher: ok` on the row's synthesised position report (all three repeats decoded when run by hand). A synthesised type 5 report of a made-up vessel, checked through a scratch copy of the row and the entry, gives one event with `destination` `TEST PORT` from AIS-catcher, the same as from the row's own decoder, and three objects for three reports.

- [x] **Step 1:** If AIS-catcher cannot be installed on the build host: the file is **deferred**; write the line in `TODO.md` and mark UAT 56.1's AIS items deferred; go to Task 5.
- [x] **Step 2:** Find by running AIS-catcher: its arguments for raw IQ on stdin, the formats it takes (prefer `cs16` over `cu8`), the lowest rate it accepts, and whether it decodes one channel from a 25 kHz band centred on that channel. Write what was found in the commit message.
- [x] **Step 3:** If one channel per job works: write the entry (parser `nmea`), test it (a), and (b) `modes check ais_decode --handler ais_catcher --strict` reads `ok`.
- [x] **Step 4:** Not needed: one channel works.
- [x] **Step 5:** Commit (`Handlers: AIS-catcher for AIS`).

### Task 5: Docs and gates for 56.1

Agent: Build (MiMo).

**Files:**
- Modify: `docs/how-to/run-a-second-decoder.md` (what each new handler gives beside the row's own), `docs/reference/licensing.md` (the external programs table: direwolf, AIS-catcher), `NOTICE` ("External programs"), `handlers/README.md` (`files`, the run directory's layout, `kiss_frames`), `CHANGELOG.md`, `UAT.md`, `TODO.md`
- Regenerate: `OPERATING.md`, `skills/zetasdr/SKILL.md`, `docs/reference/modes.md`

- [ ] **Step 1:** Write the pages per `docs/style.md`. `TODO.md` names each handler file `landed`, `deferred` or `unverified`.
- [ ] **Step 2:** Regenerate; `scripts/gates.sh`; expect clean.
- [ ] **Step 3:** Commit.

---

## Phase 56.2: row options, demodulators, acarsdec, DSC and Morse

Spec: mechanisms 1 and 2; Part A (acarsdec); Part B (`dsc_decode`, `morse_decode`); "`intercept-rx`".

### Task 6: Options: declaration, resolution and identity

Agent: Build fallback (Haiku 5.5): `ops.rs`, `row.rs` and `node/mod.rs`.

Proof: (a). The identity rule is decision 14.

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock.options`, validation, `$opt.<name>`), `crates/zeta-core/src/modes/handler_file.rs`
- Modify: `crates/zeta-core/src/ops.rs` (`Op::JobStart` line 231 gains `options`; the `Duplicate` doc near line 5337), `crates/zeta-core/src/node/mod.rs` (`duplicate_of`, line 4117, and `duplicate_of_as`)
- Modify: `crates/zeta-core/src/job.rs` (`JobRecord` gains `options`, serde default empty)
- Modify: `crates/zeta-ext/src/external.rs` (`substitute`), `crates/zeta/src/cli.rs` (`job start --option name=value`), `crates/zeta/src/operating_guide.rs`
- Test: `crates/zeta-core/tests/modes.rs`, `crates/zeta-core/tests/jobs.rs`

**Interfaces:**
- Produces: `options: { "<name>": { "default": <v>, "values": [..] } | { "default": <n>, "min": <n>, "max": <n> } }` on a program block or handler entry. `job_start.options: { "<name>": <v> }`, nullable and optional as `needs` is. `$opt.<name>` in `args` and in a `files` body, nowhere else: no block field takes one.
- An option name matches `^[a-z][a-z0-9_]*$`. A string value is one of the row's `values`, each limited to `[A-Za-z0-9_.+-]`; a number is within the range. No free text reaches an argument or a file.
- Refusals, before any lease: an unknown option, a value outside `values` or the range, and `options` on a kind whose chosen handler declares none: `invalid`, naming the option and what is allowed.
- **Resolution.** Options are resolved against the one handler chosen for the start. `JobRecord.options` holds the resolved map, defaults filled in. `modes_show` lists each handler's options.
- **Identity.** The resolved options are part of a start's identity, as `deviation_hz` and `sideband` are. Two rigid starts that match in source, kind, band, demodulator parameters and handler, and in resolved options, are a `duplicate`. Two that differ only in a resolved option are two jobs; the lease decides whether both fit, as for two handlers on one band. A `beside` start and a replay match on their existing rules plus the resolved options.

- [ ] **Step 1:** Failing validation tests: both option forms parse; a default outside its own values is refused; `$opt.x` with no option `x` is refused; bad names and bad characters are refused.
- [ ] **Step 2:** Failing node tests in `jobs.rs` on a test row (a row in the test's `--modes-dir`, running `fake_lines.py` so that it prints its own arguments): a start with a good option runs with the substituted argument; a bad value is refused and no lease is held (poll `source_list`); a start with no `options` uses the defaults and the record shows them; **the same start twice is a duplicate; a start that differs only in an option is a second job; a start that names the default explicitly duplicates one that named nothing.**
- [ ] **Step 3:** Implement. `Op::JobStart`'s schema test and the transports' field lists follow the pattern `needs` set in plan 42.
- [ ] **Step 4:** Run; expect PASS. Regenerate the guides. Commit (`Modes: a program block declares options a job start may set`).

### Task 7a: Options in a live start: siblings and replays

Agent: Build fallback (Haiku 5.5): `ops.rs`.

Proof: (a). Identity is decision 14.

**Files:**
- Modify: `crates/zeta-core/src/ops.rs` (the `beside` start, `capture_decode`, sets and plans where they copy start fields; `HANDLER_FIELDS`' neighbours), `crates/zeta-core/src/sets.rs` (`Member::JobStart` gains `options`)
- Test: `crates/zeta-core/tests/jobs.rs`, `capture_decode.rs`, `sets.rs`

**Interfaces:**
- `beside` and `capture_decode` take `options`, resolved against their own handler and part of their identity: a `beside` start matches a running member of the group with the same handler and the same resolved options; a replay matches the same capture set, mode, handler and resolved options.
- A set's `job_start` member takes `options`.

- [ ] **Step 1:** Failing tests: a sibling started `beside` with an option runs with it; the same `beside` start twice is a duplicate, with another option value it is a second sibling; a replay with an option, twice, is a duplicate, and with another value is not; a set member with `options` starts with them; a bad option on each of the three is refused before anything starts.
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`Modes: options on a sibling, a replay and a set member`).

### Task 7b: Options through a relaunch

Agent: Build fallback (Haiku 5.5): five relaunch paths.

Proof: (a). The relaunch rule is decision 14.

**Files:**
- Modify: `crates/zeta-core/src/ops.rs` (`job_retune`), `node/launch.rs`, `node/persist.rs`, `node/recover.rs`, `node/restart.rs`
- Test: `crates/zeta-core/tests/resume.rs`, `restart.rs`, `recover.rs`, `retune.rs`

**Interfaces. Two cases, never mixed:**
- **The relaunch keeps the record's handler** (the usual case: the handler is still ready, or the record has `handler_named` or `options_given`). The record's resolved values are used as they are. The row's current defaults are not read, so a default changed on disk since the start changes nothing for this job.
- **The relaunch re-chooses and picks a different handler.** Only a record with neither `handler_named` nor `options_given` re-chooses, and only when its handler is no longer ready, as today. The old values belong to the old handler and are dropped. The new handler's options are resolved from its current defaults, and the record is rewritten with the new handler and the new values.
- **A record with `options_given` whose handler is no longer ready** does not re-choose. The relaunch fails with `handler <id> is not ready, and the job's options are its own`.
- **An old record** (written before this plan, no `options` key) reads as empty and not given. It relaunches as today and is rewritten with its handler's resolved defaults.
- A group's retune relaunches each member with its own record's values.

- [ ] **Step 1:** Failing tests. Each changes a default on disk between the start and the relaunch, so the two cases cannot be confused:
  - same handler, defaults only: after resume, `job_restart`, recovery (a source fault and return) and a retune, the job runs with the **recorded** value, not the new default;
  - same handler, an option given: the same four paths keep the given value;
  - a different handler: the defaults-only record whose handler went missing (`modes_reload` after moving its fake) relaunches on the other handler with **that handler's current default**, and the record shows the new handler and value;
  - the given-options record whose handler went missing fails with the sentence above and runs nothing;
  - a group of two siblings with different options, retuned: each relaunches with its own;
  - a record file with no `options` key loads, relaunches and is rewritten.
- [ ] **Step 2:** Implement; run the four test files; expect PASS.
- [ ] **Step 3:** Commit (`Modes: a job's options follow it through restart, retune and recovery`).

### Task 8a: `am` and `ssb` in a program row's graph

Agent: Build (MiMo).

Proof: (a). Row validation and graph expansion only; no operation changes.

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`Demod`, line 919), `crates/zeta-core/src/modes/template.rs` (`demod_node`, line 369, and `expand`, which gains a `sideband: Option<Sideband>` argument that every caller passes as `None` in this task)
- Test: `crates/zeta-core/tests/modes.rs`, `crates/zeta-ext/tests/external.rs`

**Interfaces, each kind expanded to its stage's real parameters:**
- `{"kind": "am", "audio_rate_hz": N}` → stage `am_demod` with `{audio_rate_hz, squelch: false}`. `AmParams` has no audio bandwidth and refuses unknown fields, so the block takes none. Step 2 checks that the stage's audio passband holds what a program needs (ACARS's 2400 Hz tone at 48 kHz); if it does not, stop and report rather than adding a parameter to the stage here.
- `{"kind": "ssb", "sideband": "usb" | "lsb", "audio_rate_hz": N, "audio_bandwidth_hz": B}` → stage `ssb_demod` with `{sideband, audio_rate_hz, audio_bandwidth_hz}`. `B` is 500 to 6000 Hz, checked at row validation. `SsbParams` has no squelch, so none is passed. The job's centre is the suppressed carrier.
- `template::expand(.., sideband)`: `Some(s)` replaces the block's `sideband` in the `ssb_demod` node; `None` leaves the block's own. `Some` with a demodulator that is not `ssb` is an error the caller must not cause (Task 8b refuses it first).
- **The band of an `ssb` row.** The channel filter in front of the demodulator cuts at half the job's bandwidth either side of the centre (`extract_offset_streaming`, `crates/zeta-dsp/src/channel.rs:83`), and the centre is the suppressed carrier, so the wanted sideband lies wholly on one side. A row with an `ssb` demodulator must have `band.bandwidth_hz >= 2 * audio_bandwidth_hz`; row validation refuses less, naming both numbers. (`ssb_demod` itself: a 6000 Hz band for 2800 Hz of audio.)
- A row that must serve both FM and SSB is two rows, as `fm_demod` and `ssb_demod` are two kinds. No block field takes an option.

- [ ] **Step 1:** Failing template tests: each kind expands to exactly the parameters above (compare the stage node's params object, so an extra key fails); `audio_bandwidth_hz` of 8000 is refused; `ssb` without `sideband` is refused; an `ssb` row with a 3000 Hz band and 2800 Hz audio is refused; `expand` with `Some(lsb)` on a `usb` block gives `lsb` in the node.
- [ ] **Step 2:** Failing stage tests through the real graph (channel, demodulator, program), not the demodulator alone:
  - a synthesised AM carrier with a 2400 Hz tone reaches `fake_lines.py` in its audio-measuring mode at 2400 Hz, within 3 dB of a 1000 Hz tone's level;
  - **the wanted sideband and the other one.** On a USB row at its least legal band: a tone at carrier + 1500 Hz and a tone at carrier - 1000 Hz, equal in level. The audio holds 1500 Hz within 3 dB of a lone tone's level, and 1000 Hz at least 30 dB under it. The same with a tone at carrier + (audio bandwidth - 200) Hz, which proves the channel filter did not cut the top of the sideband. LSB mirrors both.
- [ ] **Step 3:** Implement; run; expect PASS.
- [ ] **Step 4:** Commit (`Modes: am and ssb demodulators in a program row's graph`).

### Task 8b: The job's sideband for a program row

Agent: Build fallback (Haiku 5.5): `ops.rs` and `node/mod.rs`, across the start, duplicate, readback and relaunch paths.

Proof: (a). Decision 3: a program row's sideband is the job's existing `sideband`.

**Files:**
- Modify: `crates/zeta-core/src/ops.rs` (`check_start_params` line 5813; the start's ordering near line 6755; the mode expansion near line 3159, which calls `template::expand` without a sideband today; the graph readback near line 2976; the `beside` refusal near line 6056), `crates/zeta-core/src/node/mod.rs` (`duplicate_of_as`, line 4140, which drops the sideband for a program row today), the relaunch paths that re-expand a mode row's graph
- Test: `crates/zeta-core/tests/jobs.rs`, `restart.rs`, `retune.rs`, `resume.rs`

**Interfaces:**
- **The effective sideband comes from the handler chosen for the start,** not from the row or the mode. It is `job_start.sideband` if given, else that handler's block's `sideband`; it exists only when that handler's demodulator is `ssb`.
- **Validated before anything is stopped or tuned.** The handler is resolved first; then `sideband` given with a handler whose demodulator is not `ssb` is refused (`invalid`, `handler <id> of <mode> takes no sideband`), before `replace` stops a job, before a lease is asked for and before a retune. A row with one `ssb` handler and one `nbfm` handler is therefore refused or accepted by which handler the start resolves to.
- **Passed into expansion.** The effective sideband goes to `template::expand` (Task 8a's argument), so the `ssb_demod` node of the job's graph holds it. `Tuning` has only a centre and a bandwidth and does not change.
- **Kept in the graph, read back from the graph.** The record's graph is where the sideband lives, as for `ssb_demod`. The readback that reports a job's `sideband` reads the `ssb_demod` node's `params.sideband` for a mode row as it does for the built-in kind.
- **The same value for duplicates.** Two starts are compared on the effective sideband, so `sideband` left out and `sideband` given as the handler's default are one job, and `usb` and `lsb` are two. `duplicate_of_as` compares it for a program row.
- **Relaunch.** Resume, `job_restart`, recovery and a retune re-expand with the record's sideband, read from its graph, not with the row's default. If a relaunch re-chooses to a handler that is not `ssb`, the sideband is dropped with the old handler; to another `ssb` handler, it is kept.
- **`beside`.** A `beside` start must leave `sideband` null today, and that stays: a sibling takes the group's band, and its sideband is its own handler's default. `beside` with a `sideband` is refused with the existing sentence. `TODO.md` gets a line for a sibling with another sideband.
- `modes_show` says, per handler, whether it takes a sideband and its default.
- This closes TODO.md's "Core gap" line under the HF data modems.

- [ ] **Step 1:** Failing tests on a test row with two handler entries, one `ssb` defaulting to `usb` and one `nbfm`:
  - **the mixed row:** `sideband: lsb` with the `ssb` handler named runs LSB; with the `nbfm` handler named it is refused, and a job named in `replace` is still running afterwards (poll);
  - **omitted and explicit default:** a start with no `sideband`, then one with `sideband: usb`: the second is a duplicate of the first. One with `lsb` is a second job;
  - the readback: `job_show` and the graph's `ssb_demod` node both read `lsb`;
  - **an LSB relaunch:** after a restart, a resume, a recovery and a retune the graph's `ssb_demod` node still reads `lsb`, with the block's default still `usb`;
  - `beside` with `sideband` is refused as today.
- [ ] **Step 2:** Implement; run; expect PASS.
- [ ] **Step 3:** Commit (`Modes: a program row's sideband comes from the job, by the handler chosen`).

### Task 9: `acarsdec.json`

Agent: Plan (Fable 5.2) for Steps 1 to 3, the trial run, the field host's lineage and the field list; Build (MiMo) for Steps 4 to 6.

Proof: (b). The lineage is the oracle test's, the f00b4r0 fork, in one file (decision 2). The operator does not know which the field host runs; Step 2 finds out.

**Files:**
- Create: `handlers/acarsdec.json`; modify `EMBEDDED_HANDLERS`
- Test: `crates/zeta-ext/tests/external.rs`

The oracle test (`acars.rs:657`) proves one thing: the f00b4r0 lineage reads `s16` audio on stdin with `--sndfile`. It writes to a file with `--output oneline`, and proves neither JSON on stdout nor the fields the ACARS row maps.

- [ ] **Step 1:** With the lineage the oracle test runs (the f00b4r0 fork: `--sndfile`, `--output`) installed, run it by hand on the audio the `acars_decode` row's own test synthesises (demodulate the row's fixture with Task 8a's `am`, or reuse the oracle's audio): find the arguments that give JSON on stdout, one object a line, unbuffered. Keep one output line of the fixture for Step 3.
- [ ] **Step 2: The field host's lineage.** Find which acarsdec the field host has (`acarsdec` with no arguments, or its package's version; the fork takes `--sndfile` and `--output`, v3 and v4 take `-A`-style single-letter flags), or record that it could not be found out and why. Then one of:
  - it is the fork: nothing more;
  - it is another lineage, or none: install the fork for the node's account if the task has that access; if not, write the install as a field step in `UAT.md` 56.2.3, and the handler reads `unavailable` there until it is done.

  A second handler file for another lineage stays out of scope unless this step finds a reason the fork cannot be used on the field host; then report it, do not write the file.
- [ ] **Step 3:** Failing test (a) with that line: the entry's `fields` give the row's subject key and every field of the row's schema the program reports. **Flight, position and altitude:** check whether the lineage reports them for the fixture's message (libacars decodes them from the message text for some labels only). A row field the program never gives is left unmapped and listed in the file's README line and in `docs/how-to/run-a-second-decoder.md`; libacars' decoded fields go under `extra`.
- [ ] **Step 4:** Write the entry: audio `s16` 48000 through `am`; `json_lines`; a `version` block whose `match` admits that lineage only.
- [ ] **Step 5:** (b): `modes check acars_decode --handler acarsdec --strict` reads `ok` on the row's existing fixture. If the row's `expect` names a field acarsdec does not give, the check fails: report it; do not weaken the row's test.
- [ ] **Step 6:** Commit (`Handlers: acarsdec for ACARS`).

### Task 10: `intercept-rx`: the licence and provenance record

Agent: Plan (Fable 5.2).

Not code. A recorded check, done before Task 12 copies anything. The operator has ruled that the wrapper goes ahead (decision 5a); this task confirms the facts that ruling rests on and writes them down. It stops for the operator only in the two cases Step 4 names.

**The expected result,** from a word-by-word comparison of intercept's `LICENSE` with the apache.org text of Apache-2.0, already made once and to be confirmed here:
- "the Licensor" for "Licensor" in two places, and "excluding any notices" for "excluding those notices". All three are known wording variants of the text GitHub's licence picker ships; none changes the terms.
- In the APPENDIX, "How to apply the Apache License to your work", which follows "END OF TERMS AND CONDITIONS", the canonical sentence "We also recommend that a file or class name and description of purpose be included..." is replaced by "Please also get an OpenPGP key and encrypt outgoing communications." The appendix is outside the terms, so the sentence has no effect on copying, modifying or using the code.
- The boilerplate is filled in as "Copyright 2025 smittix".
- So the licence is Apache-2.0 in effect. This repository already relies on that: `crates/zeta-dsp/data/signals.json` was copied unchanged from intercept under Apache-2.0, with `crates/zeta-dsp/data/NOTICE` and an entry in `NOTICE`.

**Files (`/Projects/intercept-rx`):** `LICENSE`, `NOTICE`, `UPSTREAM.md`

- [ ] **Step 1: Confirm the comparison.** Diff intercept's `LICENSE` at the pinned commit (`d1a655e4`) against the apache.org text. Every difference must be one of those above. A difference that is not on the list is a finding: report it (Step 4).
- [ ] **Step 2: List what would be copied and what it needs.** Every file the four decoders import, directly and through `utils/__init__.py`; which are copied unchanged and which the stub replaces; any file with a licence header or notice of its own. Every third-party package with its licence: numpy and scipy are BSD-3-Clause, Pillow is MIT-CMU (HPND); confirm these and any other the decoders pull in.
- [ ] **Step 3: Write the record.**
  - `LICENSE`: intercept's file, unchanged.
  - `NOTICE`: "Copyright 2025 smittix" for the copied decoders, the wrapper's own copyright line, and a statement of what the wrapper changed, as Apache-2.0 section 4(b) requires (the stub `utils` package, the stdin entry points, the DSC telecommand mapping, the WeFax driver).
  - `UPSTREAM.md`: the pinned commit; the licence comparison, each difference and the appendix sentence quoted; every file copied, with its path upstream; the dependency licences.
- [ ] **Step 4: Stop for the operator only if** a file that would be copied carries a licence or header that is not compatible with Apache-2.0, or a dependency the decoders need is copyleft, or Step 1 found an **unlisted** difference, one that is not among the three wording variants, the appendix sentence and the copyright line above. The listed differences are expected and never a reason to stop. Say exactly what and where. Otherwise Task 12 goes on without a wait.
- [ ] **Step 5:** Commit in `/Projects/intercept-rx` (after Task 11's `git init`, or do the `git init` here if this task runs first).

### Task 11: `intercept-rx`: the package and its interface

Agent: Build fallback (Haiku 5.5): the wrapper is unpublished.

The wrapper lives at `/Projects/intercept-rx` (the operator, 2026-12-09): a local directory set up as a project of its own, empty now and with no git repository. Step 1 runs `git init` there. Nothing is published: where it is published, under whose account, and the offer of the DSC fix upstream are a later step of the operator's, outside this plan. Until then the node's tests and the field host use a local build, as they did for `onair-rx` 0.5.1.

**Files:** `pyproject.toml` (numpy, scipy, Pillow for `uv`), `intercept_rx/__main__.py`, the stub `utils/` package, `UPSTREAM.md`, `NOTICE`, `LICENSE`, `test/`

**Interface (the seam the next tasks build against):**
- `intercept-rx --version` prints `intercept-rx <version>`.
- `intercept-rx --mode <m> --rate <hz> [--out-dir <dir>] [mode options]` reads 16-bit little-endian mono audio on stdin and prints one JSON object a line on stdout, flushed per line. Diagnostics go to stderr. It exits 0 at the end of its input and non-zero for a bad argument, before reading.
- An unknown mode, or a rate the mode does not take, is a non-zero exit with one line on stderr.

- [ ] **Step 1:** `git init` in `/Projects/intercept-rx`. The package with a `null` mode that prints one line per second of audio read (`{"samples": N}`), and its tests: the version line, the flush, the exit codes, and that importing the package loads none of `flask`, `sqlite3` or intercept's process helpers (check `sys.modules`).
- [ ] **Step 2:** Commit in that repository. No remote is added and nothing is pushed.

### Task 12: `intercept-rx`: DSC and Morse, with their fixtures

Agent: Build fallback (Haiku 5.5): the wrapper is unpublished, and holds intercept's code.

After Task 10's record is written. It waits on the operator only if Task 10's Step 4 stopped.

**Files (`/Projects/intercept-rx`):** `intercept_rx/dsc.py`, `intercept_rx/morse.py`, the two copied decoder modules, `test/make_dsc.py`, `test/make_morse.py`

- [ ] **Step 0:** Copy the two decoder modules unchanged from the pinned commit, exactly the files `UPSTREAM.md` lists; a file not on that list is not copied.
- [ ] **Step 1:** The two audio generators: a DSC call (a made-up MMSI in a test range, a position at the demo station, a telecommand) and a Morse text at a known speed and tone. They write WAV for the wrapper's tests.
- [ ] **Step 2:** `--mode dsc --rate 48000`: one line a call with the MMSIs, format, category, nature of distress, position and telecommands (mapped in the wrapper). `--mode morse --rate 22050`: one line per run of text between long gaps, with speed, tone and SNR.
- [ ] **Step 3:** The wrapper's own tests decode the generated audio and compare every field. This is the wrapper's proof without the node. Tag 0.1.0 locally. The DSC telecommand mapping is the wrapper's own; `UPSTREAM.md` describes it as an offer for upstream, and nothing is sent.

### Task 13: `dsc_decode` and `morse_decode`

Agent: Build fallback (Haiku 5.5): it needs the wrapper's code beside the rows.

Proof: (b). `morse_decode` is open (the operator, question 6).

**Files (this repository):**
- Create: `handlers/intercept.json`, `modes/dsc_decode.json`, `modes/morse_decode.json`, `modes/fixtures/make-dsc-test.py`, `modes/fixtures/make-morse-test.py` and the SigMF fixtures they write (each under 1 MB)
- Modify: `EMBEDDED_HANDLERS`; the embedded rows' list beside it
- Modify: `NOTICE` ("External programs": `intercept-rx`, which runs iNTERCEPT's decoders, Apache-2.0, operator-installed, never linked or shipped) and `docs/reference/licensing.md` ("External handlers" and the credits table)
- Test: `crates/zeta-core/tests/modes.rs`; `crates/zeta-ext/tests/external.rs`

- [ ] **Step 1:** The fixture scripts modulate Task 12's audio onto IQ (NBFM for DSC, a USB carrier for Morse) with the standard library only, under `python3 -I`.
- [ ] **Step 2:** The rows, each `"decoder": null` with a `fixture` test: `dsc_decode` (156.525 MHz, `nbfm`, `access: restricted`, subject the caller's MMSI, a position for the map) and `morse_decode` (no fixed centre; its band at least twice the entry's audio bandwidth). The demodulators are in the handler entries (Step 3). Each lists its `catalogue` ids from `crates/zeta-dsp/data/signals.json`.
- [ ] **Step 3:** `handlers/intercept.json` with a `version` block (`min` `0.1.0`) and the two modes. The rows have no decoder, so each entry holds its own `demod` (`nbfm` for DSC; `ssb` with `sideband` `usb` for Morse), `input` and `args`; the rows hold none of them. Every row field mapped, as a `decoder: null` row requires (`validate_entry`, `handler_file.rs:266`).
- [ ] **Step 4:** (a) with lines recorded from Task 12's tests. (b): `modes check dsc_decode --strict` and `modes check morse_decode --strict` each read `ok`.
- [ ] **Step 5:** `NOTICE` and `docs/reference/licensing.md`, in this task because it is the one that ships `handlers/intercept.json`. The "External handlers" section opens "These decoders are GPL programs", which is not true of intercept: give it a sentence of its own, that iNTERCEPT is Apache-2.0, that `intercept-rx` is kept outside the repository under that licence for the same reason of separation (a program the operator installs, run as a separate process) and not because its licence forbids bundling, and that the repository ships only the handler file. Add the row to the credits table. Run `scripts/check-doc-links.sh`.
- [ ] **Step 6:** Commit (`Modes: DSC and Morse through intercept-rx`).

### Task 14: The wrapper's cost, the option check row, docs and gates for 56.2

Agent: Build (MiMo) for the example row and the docs; Plan (Fable 5.2) for Step 2's measurement and its write-up.

**Files:**
- Create: `docs/examples/option-check/option_check.json` and `docs/examples/option-check/option-check.py`: an operator row for `--modes-dir`, not embedded, whose program is the small script beside it. It declares one option `mark` (`a`, `b`, `c`, default `a`) and prints `{"mark": "<value>"}` once a second. It exists so 56.2's options can be checked on a live node with nothing of 56.3 present.
- **How its program is found.** `--modes-dir` adds rows, not a search path: a row's program is looked up by name in `PATH`, or through the handler's environment override (`find_handler`, `crates/zeta-core/src/modes/handlers.rs:684`). The example's README, and UAT 56.2, start the node with the example's directory on `PATH` (`PATH="$PWD/docs/examples/option-check:$PATH" zeta serve --modes-dir docs/examples/option-check ...`); the script is committed executable, with a `#!/usr/bin/env python3` line. The README also gives the override variable, for a host where `PATH` cannot be changed.
- Modify: `docs/how-to/run-a-second-decoder.md`, a new how-to `docs/how-to/decode-with-intercepts-decoders.md`, `handlers/README.md` (`options`, the demodulators, the job's `sideband`), `CHANGELOG.md`, `UAT.md`, `TODO.md`

- [ ] **Step 1:** A test in `crates/zeta-core/tests/modes.rs` loads `docs/examples/option-check/` as a modes directory and validates it. **A launch test** in `crates/zeta-core/tests/jobs.rs` starts the row with that directory put on the node's program lookup as the README says, with `mark: b`, and reads an event with `mark` `b`; without the `PATH` entry the same row reads `unavailable` with its program named. So the example and its instructions cannot rot.
- [ ] **Step 2:** Measure `intercept-rx` on the fixtures, as OnAir's cost was measured: CPU seconds per second of input and start-up time, on the build host. Write both, and the host's core count, in the how-to. The live figure is UAT's.
- [ ] **Step 3:** Docs, regeneration, `scripts/gates.sh`. Commit.

---

## Phase 56.3: stored files, SSTV and WeFax

Spec: mechanism 6; Part B (`sstv_decode`, `wefax_decode`).

### Task 15: The artefact store

Agent: Build (MiMo): one new module modelled on `packets.rs`.

Proof: (a). No stage is touched here.

**Files:**
- Create: `crates/zeta-core/src/artefacts.rs` (modelled on `packets.rs`: `ARTEFACTS_DIR = "artefacts"`, `index.json`, `ArtefactStore::open` and `open_read_only`, a policy with its own byte budget and the burst store's `keep_days`)
- Modify: `crates/zeta-core/src/lib.rs`, `crates/zeta-core/src/stage.rs` (`StageContext.artefacts: Option<Arc<ArtefactStore>>`, beside `packets` at line 108), `crates/zeta-core/src/node/mod.rs` (the open, beside the packet store's near line 2188), `crates/zeta/src/cli.rs` (`--artefacts-keep-bytes`), `crates/zeta/src/node_setup.rs`
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock.artefacts { patterns, when, settle_ms, max_bytes }` and its validation), `handler_file.rs` (`EntryFields`, `validate_entry` line 266)
- Test: unit tests in `artefacts.rs`; `crates/zeta-core/tests/modes.rs`

**Interfaces:**
- `ArtefactRecord { id, job, mode, handler, time, center_hz, file, media_type, bytes, access }`. Media types by extension: `png`, `jpg`/`jpeg`, `json`, `cbor`; any other extension is refused by the store.
- **`file` is the program's name for the file: its path under the output directory, with `/` between parts** (`picture.png`, `MSU-MR/MSU-MR-1.png`). It is a label only. The store names what it keeps by the id, so `file` is never opened, two files of one base name in two directories are two records, and a part of `.` or `..`, an empty part, a control character or more than 255 bytes is refused by `add`.
- **A pattern is a path of one to four parts** (revision 7, decision 20). Each part is a glob over one name: `*.png`, `*/*.png`, `*/product.cbor`. A `*` never crosses a `/`; there is no `**`. A leading `/`, an empty part and a part of `.` or `..` are refused. General: a program that sorts its products into a directory for each instrument, channel or day.
- **`when`** is `settled` (the default: a file is taken once it has stopped changing, Task 16) or `exit` (files are taken only when the program has exited with status 0; decision 21). General: a program that writes its products in place, or reads them back while it runs, so that none is safe to move before it has finished.
- `ArtefactStore::add(meta, path) -> Result<ArtefactRecord, ArtefactError>` moves the file in (a rename; a copy and remove across file systems). The store lives in `zeta-core`; the stage in `zeta-ext` reaches it through `StageContext`. There is no trait in `zeta-ext` for core to implement.
- **Restricted rows, both ways a block is declared.** A row with `access: restricted` may not declare `artefacts` in its own program block (`validate_program`), and a handler entry for such a row may not either (`validate_entry`: the entry is checked against its row, which is where a `decoder: null` row's program is declared). The store also refuses an `add` whose `access` is restricted, so a later path cannot store one by mistake.
- Defaults the spec leaves to the builder: a 1 GiB budget, `settle_ms` 2000, `max_bytes` 64 MiB. Write them in `docs/reference/state-directory.md`.

- [ ] **Step 1:** Failing store tests: add, list, delete; the budget evicts the oldest; `keep_days` evicts; the read-only open refuses writes; an index entry whose file is gone is dropped at open; a restricted `add` is refused; an unknown extension is refused.
- [ ] **Step 2:** Failing validation tests: a restricted row with `artefacts` is refused; **a handler entry with `artefacts` for a restricted `decoder: null` row is refused**; an open row's and its handler's are accepted; `*/*.png` and `a/b/c/*.png` parse; a pattern with a `..` part, a leading `/`, an empty part, `**` or five parts is refused; `when` takes `settled` and `exit` and nothing else. Store tests: a `file` of `a/b.png` is kept as given and the stored name is the id's; a `file` of `../b.png` is refused.
- [ ] **Step 3:** Implement; run; expect PASS. Commit (`Artefacts: a store for the files a program writes`).

### Task 16: The sweep in the runner

Agent: Build fallback (Haiku 5.5): `external.rs` and the stop path.

Proof: (a).

**Files:**
- Create: `crates/zeta-ext/src/external/artefacts.rs`
- Modify: `crates/zeta-ext/src/external.rs` (`run_row`; the event path at `summary::envelope`)
- Test: `crates/zeta-ext/tests/external.rs` with a new fake `fake_artefacts.py`. Every assertion reads the `ArtefactStore` the test put in the `StageContext` (`store.list()`), since `artefacts_list` does not exist until Task 17.

**Interfaces:**
- A sweep every `settle_ms / 2` looks under `<run>/out` for regular files whose path matches a pattern. A file unchanged (size and mtime) for `settle_ms` is handed to the store, with its path under `<run>/out` as the record's `file`. Symbolic links, names outside the patterns and files over `max_bytes` are never moved; each kind is noted once in the job's context (`external.artefacts.skipped`).
- **Directories.** The sweep enters a directory only when some pattern has a part for that depth which matches its name, so it goes no deeper than the longest pattern. A directory that is a symbolic link is never entered. No directory is moved. A sweep reads at most 10 000 entries; past that it stops and notes it once.
- **`when: exit`.** No file is taken while the program runs: the block has said its files are not safe to move (Task 15). They are taken in one sweep when the program has exited with status 0, whoever asked it to end: its own limit (`ends`, Task 25), the end of its input, or the node's signal (`finish`, Task 25b). After a kill or any other exit, nothing is taken, since a file written in place may be half a file, and the context notes how many matching files were left (`external.artefacts.left`). A line of the program's that names a file is held until that sweep.
- **The order.** One sweep hands its files to the store in the order of their paths, byte by byte, so a row's events come in the same order on every run and a row's test can name the first.
- **The event.** Each stored file makes one event with `artefact` (the id) and `file`, both envelope keys. When a program's own line has a `file` field naming a file under `$out_dir`, that line is the event: it is held until the file is stored and then published with the id.
  - *Line first, file settles after:* the line waits, at most `settle_ms` plus one sweep past the file's last change.
  - *File stored first, line after:* the stored file's own event is held for one settle time to see whether a line claims it; if one does, the line is published with the id and no second event is made.
  - *A line names a file whose own event has already gone out* (the hold expired, then the program named it): the line is published with the same `artefact` id; the file is not stored twice, and the two events share the id. The hold is one settle time and no longer.
  - *A named file that never appears, is refused by the store, or is over the cap:* the line is published after the bound with `artefact: null` and `artefact_error` saying which, and the job goes on.
- **Only finished files match.** The sweep cannot tell a half-written picture from a whole one, and the last sweep takes whatever matches. So the contract with a program is: a file under `$out_dir` whose name matches a pattern is complete. A program writes to a name no pattern matches (`<name>.part`) and renames it when the file is whole. `handlers/README.md` states this; `intercept-rx` does it (Tasks 21a, 21b). A program that cannot is run with `when: exit`, where the program's clean exit is what says its files are whole. SatDump is one (Task 27): it writes each product once, under its final name, and loads its own channel pictures and `product.cbor` again to make the composites.
- **The end of a run.** With `when: settled`: on the program's exit, on a kill, and on the run's cancel, one last sweep takes every matching file whatever its age, publishes what is held, and only then is the run directory dropped. A cancel during the settle interval therefore still stores the file. With `when: exit` the same sweep runs after an exit with status 0 only.
- **The last sweep's bound.** Under a cancel it has 2 s, so it fits inside the node's stop bound (`node/mod.rs`, `STOP_BOUND`, 5 s) after Task 25b's 2 s for a signalled program. When the program ended by itself, or at the end of its input, no stop is waiting, and the sweep has 30 s: a satellite pass leaves tens of megabytes. A file it cannot store in time is noted, not waited for.

- [ ] **Step 1:** Failing tests with `fake_artefacts.py` (its mode argument picks the order):
  - a PNG written slowly is stored only after it settles, and its event carries the id;
  - a link, a `.txt` and an oversized file are not stored and are noted once each;
  - **line first, then the file** → one event, with the id;
  - **file first, then the line a second later** → one event, the line's, with the id;
  - a line naming a file that never appears → the line with `artefact: null` and the error;
  - the program is killed → the settled file is stored, and a `picture.png.part` beside it is not;
  - **the hold expires, then the line comes** (the fake names the file three settle times after writing it) → two events with one id, one file in the store;
  - **the job is stopped 500 ms after the file is written, inside the settle time** → the file is in the store (poll `store.list()`);
  - **subdirectories:** with patterns `*.json` and `*/*.png`, the fake writes `top.json`, `a/one.png`, `a (b)/two.png`, `a/deep/three.png`, `a/notes.txt` and a directory `link` that is a symbolic link to a directory holding `four.png` → three records, with `file` `a (b)/two.png`, `a/one.png` and `top.json`, their events in that order; the linked directory and the deeper file are not stored;
  - **`when: exit`, a clean exit:** the fake writes `a/one.png`, reads it back two settle times later (it exits 3 if the file is gone), then exits 0 → the file was not moved while it ran, and is in the store after;
  - **`when: exit`, a kill:** the fake writes half of `a/one.png` and sleeps; the job is stopped → the store is empty and the context notes one file left;
  - **`when: exit`, exit 3** → the store is empty.
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`External: files a program writes are swept into the artefact store`).

### Task 17: `artefacts_list`, `artefacts_delete` and the output kind

Agent: Build fallback (Haiku 5.5): `ops.rs`.

Proof: (a). The delete is under `delete_captures` (decision 12).

**Files:**
- Modify: `crates/zeta-core/src/ops.rs` (`Op::ArtefactsList {}`, `Op::ArtefactsDelete { artefact }` beside `PacketsList` line 757; the names near 4995; `Op::read_only()` near 5041; the dispatch near 7215)
- Modify: `crates/zeta-core/src/types.rs` (`StreamKind::Artefact`, wire name `artefact`), `crates/zeta-core/src/modes/row.rs` (`outputs()`, line 814), `crates/zeta-core/src/modes/policy.rs` (`kind_name`, line 252)
- Modify: `crates/zeta-agent/src/agent.rs` (line 70: `artefacts_delete` joins the `delete_captures` allowance), `crates/zeta/src/cli.rs` (`zeta artefacts list|delete`), `crates/zeta/src/main.rs`, `crates/zeta/src/operating_guide.rs`
- Modify the pinned counts, 64 to 66: `crates/zeta/tests/operating_guide.rs:24`, `crates/zeta-core/tests/ops.rs:574`; the guide needle test at `operating_guide.rs:278`
- Test: `crates/zeta-core/tests/ops.rs`, `crates/zeta-core/tests/capture_ops.rs`' neighbour, `crates/zeta-agent/tests/agent.rs` (near line 1032), `crates/zeta-core/tests/choice_policy.rs`

- [ ] **Step 1:** Failing tests: the two ops list and delete, on a node whose job ran `fake_artefacts.py` (this is the first test of the store through an operation: a file the sweep stored is listed with its job, mode and handler); a delete of an unknown id is `not_found`; a one-shot command against a served state directory lists and cannot delete; the agent's delete needs the allowance; a start with `needs: ["artefact"]` passes over a handler without it and names it (`outputs no artefact`); a named handler without it is refused.
- [ ] **Step 2:** Implement; bump the counts; regenerate the guides.
- [ ] **Step 3:** Run the listed tests; expect PASS. Commit (`Artefacts: list and delete operations, and artefact as an output kind`).

### Task 18: `GET /artefacts/<id>.<ext>`

Agent: Build (MiMo).

Proof: (a).

**Files:**
- Create: `crates/zeta-ws/src/artefacts.rs`; modify `crates/zeta-ws/src/http.rs` (the route, beside `/captures/{file}` at line 374)
- Test: the `zeta-ws` test file that covers `/captures`

- [ ] **Step 1:** Failing tests: a stored PNG is served with `image/png` and its length; the bearer is required as for `/captures`; an unknown id, a wrong extension, `..`, an encoded slash and a record marked restricted (written by hand into the index) are each 404.
- [ ] **Step 2:** Implement, resolving from the record only. Run; expect PASS. Commit.

### Task 19: The page

Agent: Build (MiMo).

Proof: (a).

**Files:**
- Modify: `crates/zeta-ui/web/explore.js` (rows `tr.artefact[data-id]` beside `tr.packet-capture`, the `artefacts_list` poll, the Blob download and the delete, as packet files have), `crates/zeta-ui/web/app.js` (the delete tools near line 1210), the job pane's module (its newest picture), the stylesheet
- Modify: `docs/reference/web-page.md`, `docs/reference/glossary.md` (artefact), `docs/reference/state-directory.md` (`artefacts/`), `docs/reference/transports.md` (the route)
- Test: `crates/zeta-ui/tests/e2e/ui.py`: `scenario_artefacts_are_listed_and_downloaded`, `scenario_a_jobs_pane_shows_its_newest_picture`

- [ ] **Step 1:** Write the two scenarios against a node whose row runs `fake_artefacts.py`: the Explore row with a thumbnail, the download's bytes, the delete, and the job pane's picture changing when a second file is stored. Run with `ZETA_UI_ONLY`; expect FAIL.
- [ ] **Step 2:** Implement. A thumbnail is the picture fetched with the bearer into a Blob URL, revoked when the row leaves. A row shows the record's `file` whole (`MSU-MR/MSU-MR-1.png`); the download's name is its last part.
- [ ] **Step 3:** Run both plus `scenario_packet_capture`; expect PASS. Commit.

### Task 20: A completion condition for a row's test

Agent: Build (MiMo).

Proof: (a). `modes check` takes the first event of the row's protocol and waits at most 30 s; a picture row's first events are a start and progress, and its picture takes longer.

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`RowTest`, line 1157), `crates/zeta/src/modes_check.rs` (`TAIL_MAX_MS` line 41, `run_test`, `first_event`, `compare` line 721)
- Test: the `tests` module of `modes_check.rs`

**Interfaces:**
- `RowTest.until: Option<{ "present": ["<field>", ...] }>`. With it, the checker skips events of the row's protocol until one has every listed field non-null, and compares that one with `expect`. Without it, today's behaviour, to the byte.
- `expect` gains a matcher beside `near`: `{"present": true}` for a field whose value the test cannot know (an artefact id).
- With `until`, `within_ms` may be up to 300 000; without it the 30 s cap stays. On a timeout the failure names the last event seen and the fields it lacked.
- With `until.present` naming `artefact`, the checker also reads the stored file from its scratch node before removing it: the record exists in `artefacts_list`, its bytes are non-empty, and its media type matches its extension. A failure of any is the row's failure.

- [ ] **Step 1:** Failing tests on a test row running `fake_artefacts.py`: a start line, three progress lines, then the final line → `ok`, compared against the final line; the same with the PNG never written → `fail`, naming `artefact`; a row without `until` behaves as before (an existing test, unchanged).
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`Modes: a row's test may wait for a completing event`).

### Task 21a: `intercept-rx`: SSTV, and its two fixtures

Agent: Build fallback (Haiku 5.5): the wrapper is unpublished.

**Files:** `/Projects/intercept-rx` (`intercept_rx/sstv.py`, the copied SSTV modules, `test/make_sstv.py`); here `modes/fixtures/make-sstv-test.py` and the two fixtures it writes

- [ ] **Step 1:** Copy the SSTV modules unchanged, as `UPSTREAM.md` lists them. `--mode sstv --rate 48000 --out-dir <dir>` prints a start line, progress lines at most once a second, and a final line naming the PNG (`file`). **It writes the picture as `<name>.png.part` and renames it to `<name>.png` only when the picture is whole; a run that ends mid-picture leaves no `.png`.**
- [ ] **Step 2:** The wrapper's own tests decode generated Robot 36 audio and compare the picture's size and a few pixels; a test that cuts the audio mid-picture finds no `.png` in the directory.
- [ ] **Step 3:** `make-sstv-test.py` modulates that audio onto IQ twice: as USB on a suppressed carrier (for `sstv_decode`) and as NBFM (for `sstv_fm_decode`). A Robot 36 frame is 36 s of audio, so keep the IQ rate low; a fixture over about 1 MB goes under `$ZETA_FIXTURES_DIR`. The SSB fixture's band is at least twice the row's audio bandwidth (Task 8a's rule).
- [ ] **Step 4:** Commit in `/Projects/intercept-rx`; commit the script here.

### Task 21b: `intercept-rx`: WeFax, and its fixture

Agent: Build fallback (Haiku 5.5): the wrapper is unpublished.

**Files:** `/Projects/intercept-rx` (`intercept_rx/wefax.py`, the copied WeFax module, `test/make_wefax.py`); here `modes/fixtures/make-wefax-test.py` and its fixture

- [ ] **Step 1:** Copy the WeFax module unchanged. `--mode wefax --rate 22050 --out-dir <dir> --ioc 576|288 --lpm 120|60`, driven through the decoder's line code, since upstream has no file or stdin entry; add the driver to `NOTICE`'s list of changes if Task 10 did not name it. The same three kinds of line, and the same `.part` then rename.
- [ ] **Step 2:** The wrapper's tests decode a short generated page (start tone, phasing, a test pattern, stop tone) at both line rates and compare size and pixels.
- [ ] **Step 3:** `make-wefax-test.py` modulates the page onto IQ as USB. Tag 0.2.0 locally; `--version` prints it.
- [ ] **Step 4:** Commit in both places.

### Task 21c: The SSTV and WeFax rows, their handler entries, and the version floor

Agent: Build (MiMo).

Proof: (b). One version floor (decision 15); SSTV as two rows (decision 3); all three rows open, so their pictures are stored (the operator, question 6).

**Files:**
- Create: `modes/sstv_decode.json`, `modes/sstv_fm_decode.json`, `modes/wefax_decode.json`
- Modify: `handlers/intercept.json`, the embedded rows' list and `EMBEDDED` (`modes.rs:25`), `CHANGELOG.md`, the how-to from Task 14, `UAT.md`, `TODO.md`
- Test: `crates/zeta-core/tests/modes.rs`, `crates/zeta-core/tests/jobs.rs`

**Where each thing is declared.** The three rows have `"decoder": null`, so a row holds no program block. The row holds the band, the protocol, the event schema, the subject, `access`, the `catalogue` ids and the `test` (with `until: {"present": ["artefact"]}` and a `within_ms` that covers the fixture). **The handler entry in `handlers/intercept.json` holds everything about running the program:**

| Entry | `demod` | `args` | `artefacts` | `options` |
|---|---|---|---|---|
| `sstv_decode` | `ssb`, `sideband` `usb`, audio 48000 | `--mode sstv --rate $rate_hz --out-dir $out_dir` | `*.png` | none |
| `sstv_fm_decode` | `nbfm`, audio 48000 | the same | `*.png` | none |
| `wefax_decode` | `ssb`, `sideband` `usb`, audio 22050 | `--mode wefax --rate $rate_hz --out-dir $out_dir --ioc $opt.ioc --lpm $opt.lpm` | `*.png` | `ioc` (576, 288), `lpm` (120, 60) |

The two SSTV rows share a protocol and an event schema, so their subjects and pictures read alike. Each `ssb` row's `band.bandwidth_hz` is at least twice its entry's `audio_bandwidth_hz`.

- [ ] **Step 1:** Failing validation tests: the three entries validate against their rows; an entry without `demod` for an audio input is refused; `EMBEDDED` and the handler inventories are updated.
- [ ] **Step 2:** Failing `jobs.rs` test, with `fake_artefacts.py` standing in for the wrapper: **`sstv_decode` and `sstv_fm_decode` run together** on one source (two bands), each writes a picture, and each job's final event carries its own artefact id; the store holds two records, each with its own job and mode. Neither job's run directory is the other's.
- [ ] **Step 3:** Write the rows and the entries. The file's one floor moves to `0.2.0`, as `onair.json`'s floor has moved with `onair-rx`.
- [ ] **Step 4: The version-floor regression.** A test with a fake `intercept-rx` that prints `intercept-rx 0.1.0`: all five rows of the file read `unavailable`, and the reason names 0.1.0 and 0.2.0. With `0.2.0`: all five `ready`. `CHANGELOG.md` and the how-to say plainly that DSC and Morse now need 0.2.0 too.
- [ ] **Step 5:** (b): `modes check sstv_decode --strict`, `sstv_fm_decode --strict` and `wefax_decode --strict` read `ok` (with Task 20 that includes the stored picture's bytes), and `dsc_decode --strict` and `morse_decode --strict` still read `ok` on 0.2.0.
- [ ] **Step 6:** Regeneration, `scripts/gates.sh --ui artefacts_are_listed_and_downloaded,a_jobs_pane_shows_its_newest_picture,packet_capture`. Commit (`Modes: SSTV and WeFax through intercept-rx, with stored pictures`).

---

## Phase 56.4: input gain, the rtl_tcp bridge, ISM and meters

Spec: mechanism 4; Part B (`ism_decode`, `meters_decode`). The ISM draft is `docs/superpowers/specs/2026-11-04-ism-remotes-design.md`; this spec replaces it.

### Task 22: `input.gain`

Agent: Build (MiMo).

Proof: (a).

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramInput`, line 931), `crates/zeta-ext/src/external.rs` (`Converter`, lines 1508 to 1572)
- Test: unit tests beside `Converter`; `crates/zeta-ext/tests/external.rs`

**Interfaces:**
- `input.gain`: `{"db": N}`, or `{"agc": {"target_dbfs", "attack_ms", "release_ms"}}`. It multiplies the samples before the conversion to any format, IQ or audio.
- **The AGC, precisely.** The level is the mean power of each input block, in dBFS (0 dBFS is a full-scale sine). The gain in dB moves toward `target_dbfs - level` as a one-pole filter. `attack_ms` is its time constant (63 % of a step) when the gain must fall, that is, when the level rose; `release_ms` when the gain must rise. The gain is held within -20 to +80 dB. On silence (a level under -120 dBFS) the gain is frozen where it is, so noise is not raised to the target and the first signal after a gap is not met at the ceiling.
- **Clipping, for every format.** A sample clips when, after the gain, a component's magnitude is over 1.0. For `cu8`, `cs8`, `cs16` and `s16` that is the point where the conversion clamps. `cf32` and `f32` are written unclamped, as today, and are counted by the same rule: over 1.0 is over the full scale the program was told to expect.
- The job's context gains `external.gain`: `db` (the gain in force), `clipped` (samples since the start) and `level_dbfs`, updated at most once a second.
- With no `gain`, the output bytes are today's.

- [ ] **Step 1:** Failing unit tests: a fixed gain scales, and clips are counted for `cs16` and for `cf32` (which is not clamped); with no `gain` a golden test per format is unchanged.
- [ ] **Step 2:** Failing AGC tests on synthesised blocks: **a level step up** of 30 dB is within 1 dB of the target after five attack times and not before one; **a step down** of 30 dB after five release times; **silence** for ten release times leaves the gain where it was, within 0.1 dB; the bounds hold on a tone at -150 dBFS and at +10 dBFS.
- [ ] **Step 3:** Implement; run; expect PASS. Commit (`External: a gain block before a program's sample conversion`).

### Task 23: A joined field path

Agent: Build (MiMo).

Proof: (a). `Subject.key` names one event field, and the ISM subject is a model and an id.

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`FieldPath`, near line 992), the field mapping in `crates/zeta-ext/src/external.rs`
- Test: `crates/zeta-core/tests/modes.rs`, unit tests beside the mapping

**Interfaces:**
- `FieldPath::Joined { join: [<pointer>, ...], sep: "<text>" }`: each pointer's value as text (a number without a trailing `.0`), joined with `sep`. A missing or null part is left out; with every part missing the field is null, and so the event has no subject. General: any program whose identity is split over fields.

- [ ] **Step 1:** Failing tests: two parts join; **two models that share an id give two keys** (`Acme-TH:17` and `Other-Rain:17`); a missing id gives the model alone; both missing gives null; a numeric id of `17.0` reads `17`.
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`Modes: a field built by joining several of a program's fields`).

### Task 24: IQ served as rtl_tcp

Agent: Build fallback (Haiku 5.5): `external.rs` and the stop path.

Proof: (a) here; the bridge's (b) is Task 26's. Loopback, one client (decision 11); the operator accepts that on a host with one account (question 11b).

**Files:**
- Create: `crates/zeta-ext/src/external/rtl_tcp.rs`
- Modify: `crates/zeta-core/src/modes/row.rs` (`InputVia::RtlTcp`, the placeholder `$iq_port`), `crates/zeta-ext/src/external.rs` (`run_row`)
- Test: unit tests in `rtl_tcp.rs`; `crates/zeta-ext/tests/external.rs` with a new fake `fake_rtl_client.py`

**Interfaces:**
- `input.via: "rtl_tcp"`, valid only with `stream: iq` and `format: cu8`. The node listens on a free loopback port (`$iq_port`) before the program starts, sends the 12-byte greeting (`RTL0`, a tuner type, a gain count), then `cu8` IQ. One client. The listener closes with the job.
- **Three rates, each recorded.** The job's context holds `external.rtl_tcp`: `leased_hz` (the band the lease gave the job), `delivered_hz` (the rate the bridge writes, which is `input.rate_hz`, resampled from the band as any program input is) and `requested_hz` with `requested_center_hz` (the client's last set-rate and set-frequency commands, null until sent). A request that differs from what is delivered is logged once per kind and listed under `ignored`; every other command is read and dropped.
- A program that has not connected within 10 s fails the job with `the program never connected to its IQ port`.
- **Back-pressure.** A client that stops reading must not stall the job's input: the bridge follows the rule the stdin and fifo writer already has for a slow program, whichever it is, through the same code path, and counts in the context whatever that path counts. It adds no queue of its own.

- [ ] **Step 1:** Failing tests: the greeting's bytes; the fake client receives a known ramp at `delivered_hz`; its retune and its rate command are ignored, each noted once, and the context shows all three rates; a second client is refused; no client fails the job with the reason; a client that disconnects ends the job as a program exit does.
- [ ] **Step 2:** Failing cancel tests: **a stop before the client connects** ends the job within the stop bound and closes the port; **a stop while the client is connected and has stopped reading** does the same (the fake sleeps after the greeting).
- [ ] **Step 3:** Implement; run; expect PASS. Commit (`External: a job's band served to a program as rtl_tcp`).

### Task 25: A program that ends its own run

Agent: Build fallback (Haiku 5.5): `external.rs`, `node/launch.rs` and three lifecycle paths.

Proof: (a). Placed here because rtl_433 (`-T`) and rtlamr (`-duration`) are its first users; SatDump's `--timeout` is the third. Today exit 0 while the input is open fails the job (`external.rs:703`), and recovery relaunches a failed job.

**Task 27 confirmed that `ends` fits SatDump as it is written here:** with `--timeout N` SatDump 1.2.2 stops reading at N seconds and exits 0 by itself. One thing the tests below must cover because of it: a Meteor run goes on for seconds to minutes after N, writing its pictures, and in that time it holds its input open and reads nothing. The input's writer already drops and counts what a slow program does not read, and that must stay the whole effect: the job does not fail, and the exit that follows is the normal end.

**Files:**
- Modify: `docs/examples/option-check/` (Task 14's row gains `ends: true` and an option `stop_after_s`, 0 to 3600, default 0 for no limit, so the mechanism can be checked on a live node)
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock.ends: bool`, default false), `crates/zeta-ext/src/external.rs` (the exit arm near line 703), `crates/zeta-core/src/node/launch.rs` (how a run's end becomes the record's state, near line 1608)
- Test: `crates/zeta-ext/tests/external.rs`, `crates/zeta-core/tests/jobs.rs`, `resume.rs`, `recover.rs`

**Interfaces:**
- With `"ends": true`, the program's exit 0 while its input is open is the run's normal end: output is drained, the last artefact sweep runs, the job's record becomes `stopped` with context `ended: "the program finished"`, and its lease is released. A `stopped` record is not resumed and not recovered.
- Without `ends`, or on a non-zero exit, nothing changes: the job fails with the exit text.
- No new job state and no new operation. A row offers the limit as an option it passes to its program (`$opt.timeout_s`).

- [ ] **Step 1:** Failing tests with a fake that exits 0 after 1 s:
  - with `ends`: the record is `stopped` with the note; `source_list` shows the lease gone (poll); a file it wrote is in `artefacts_list` (56.3 has landed); after a node restart the job is not running and not relaunched; after a source fault and return it is not recovered;
  - **without `ends`: the job is `failed`**, as today;
  - **with `ends` and exit 3: `failed`**, with the exit text;
  - **with `ends`, a fake that stops reading its input after 1 s, sleeps 8 s and exits 0:** the job is `stopped` with the note, not failed, and the context counts the input it dropped.
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`External: a program may end its own run`).

### Task 25b: A program asked to finish

Agent: Build fallback (Haiku 5.5): `external.rs`, `proc.rs` and the stop path.

Proof: (a). Added in revision 7 (decision 22). Today the node has two ways to end a program: it closes the program's input and waits 5 s (`EXIT_GRACE`, `crates/zeta-ext/src/proc.rs:32`), or, on a stop, it kills the program at once. SatDump ignores the end of its input (it replays its last buffer) and writes its pictures only after its timeout or a SIGTERM, taking from 0.1 s (APT) to minutes (a Meteor pass). So a replay of a recording, and any stop, left no picture.

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock.finish { signal, grace_ms }` and its validation), `crates/zeta-core/src/modes/handler_file.rs` (`EntryFields`)
- Modify: `crates/zeta-ext/src/proc.rs` (a signal to a child's group, beside `Group::kill`), `crates/zeta-ext/src/external.rs` (the input-closed arm near line 760, the deadline arm near line 790, the cancel arm)
- Modify: `docs/examples/option-check/` (a second row, or a second handler entry, whose fake finishes on a signal, so the mechanism can be checked on a live node)
- Test: `crates/zeta-ext/tests/external.rs` with a new fake `fake_finish.py`; `crates/zeta-core/tests/modes.rs`; `crates/zeta-core/tests/jobs.rs`

**Interfaces:**
- `"finish": {"signal": "term" | "int", "grace_ms": N}`, with `grace_ms` from 1000 to 600 000. General: a program that completes its output when signalled and does not treat the end of its input as the end of its work (SatDump, and any recorder or muxer that finalises a file on SIGTERM or SIGINT).
- **At the end of its input** (the source ended, or a replay finished): the input is closed as today, the signal is sent to the program's process group, and the program has `grace_ms` to exit, in place of the fixed 5 s. An exit with status 0 in that time is the run's normal end, as today. At the deadline the program is killed, as today, and the context says so (`external.finish: "killed after <n> s"`). No stop is waiting here, so a long `grace_ms` holds nothing but the job's own record.
- **On a cancel** (a stop, a replace, a retune's relaunch): the signal is sent, and the program has the shorter of `grace_ms` and 2 s (`STOP_GRACE`) to exit; then it is killed. The run's result is `Cancelled` either way. An exit with status 0 in that time counts as the program's own clean exit for Task 16's `when: exit`, so its files are taken. 2 s for the signal and 2 s for the last sweep fit inside the node's stop bound of 5 s. **A stop is never made longer than that bound by this field** (the question of a longer one is the operator's, question A).
- **At a node shutdown** the node waits 3 s in all for a run to end (`SHUTDOWN_RUN_END_MS`), which is less than the two bounds together: a program still finishing then is killed with its stage, and its files are lost. The how-to says so.
- Without `finish`, every path is today's, to the byte: no signal is sent, a cancel kills at once, and the end of input gives 5 s.
- The signal goes to the group, so a program started through a launcher (Task 28b), or one with children, is reached whichever process is the leader.

- [ ] **Step 1:** Failing validation tests: the block parses in a row and in a handler entry; an unknown signal, `grace_ms` of 999 and of 600 001 are refused.
- [ ] **Step 2:** Failing stage tests with `fake_finish.py` (it ignores the end of its input; on SIGTERM it sleeps for the time its argument gives, writes `out/a/done.png` and exits 0), each on a block with `artefacts.when: exit`:
  - **the input ends, the fake needs 7 s, `grace_ms` is 20 000** → the run ends `Ok` after about 7 s, and the picture is in the store. The same fake without `finish` is killed at 5 s and the store is empty, as today;
  - **the input ends, the fake needs 7 s, `grace_ms` is 2000** → killed at 2 s, the context says so, the store is empty;
  - **a stop, the fake needs 300 ms** → the run is `Cancelled`, and the picture is in the store (poll);
  - **a stop, the fake needs 10 s** → the run ends within the stop bound, the fake's process is gone (poll its pid), and the store is empty;
  - **a stop while the fake ignores the signal altogether** → the same;
  - **the fake starts a child that holds the output directory open** → the signal reaches both, and no process of the group is left after the stop.
- [ ] **Step 3:** A `jobs.rs` test: a job on a block with `finish` is stopped, its lease is gone within the stop bound (poll `source_list`), and a second job on the same band starts at once.
- [ ] **Step 4:** Implement; run these and Task 25's tests; expect PASS. Commit (`External: a program may be asked to finish by a signal`).

### Task 26: `ism_decode` and `meters_decode`

Agent: Plan (Fable 5.2) for Steps 1, 3 and 5, the trial runs of rtl_433 and rtlamr and the gain table; Build (MiMo) for the rows and the docs.

Proof: (b) for both. The meter row is **held on its real bridge check** (Step 3) and is deferred if that check finds no decode.

**Files:**
- Create: `modes/ism_decode.json`, `modes/meters_decode.json`, `modes/fixtures/make-ism-test.py`, `modes/fixtures/make-meters-test.py`
- Test: `crates/zeta-core/tests/modes.rs`; hermetic line tests with `fake_lines.py` and `fake_rtl_client.py`

- [ ] **Step 1:** Find by running rtl_433: its arguments for IQ on stdin and the formats it takes (`-r` with a format prefix; prefer `cs16`). Write them in the commit message.
- [ ] **Step 2:** `ism_decode`: rtl_433 as the row's own decoder, `-F json -M level`, `input.gain` the draft's AGC, centres 315, 433.92, 868 and 915 MHz, `access: restricted`. The subject key is a field `device`, mapped with Task 23's joined path from `/model` and `/id`. Its `test` is `synth` if `zeta_dsp::synth` can key a simple OOK sensor frame that rtl_433 decodes, else a fixture from the script (a made-up id). (a): two recorded-form lines of different models with one id give two subjects. (b): `modes check ism_decode --strict` reads `ok`.
- [ ] **Step 3: The bridge with the real rtlamr, before the row is written.** Generate a meter message as IQ with the script (a made-up meter id; rtlamr's own test vectors if it ships any). Run rtlamr against the bridge on a scratch node and **record three numbers: the rate rtlamr requests, the band the job leased, and the rate the bridge delivered.** rtlamr derives its symbol timing from the rate it believes it has; if it asks for a rate the row does not deliver, it will not decode. Set the row's `input.rate_hz` and band to what rtlamr asks for (or pass the delivered rate in its arguments if it takes one), and decode the generated fixture through exactly that combination. If no combination decodes, rtlamr never decoded through the bridge: the row is **deferred** (it does not land), not unverified. Report what was tried.
- [ ] **Step 4:** `meters_decode`: `rtlamr -server=127.0.0.1:$iq_port -format=json -centerfreq=$center_hz` with option `msgtype`, `via: rtl_tcp`, `access: restricted`. (b): `modes check meters_decode --strict` reads `ok`, and the commit records Step 3's three numbers.
- [ ] **Step 5:** A gain comparison for the docs, on one input: the ISM fixture scaled by -20, -40 and -60 dB, decoded with the row's AGC and with `gain` removed (a copy of the row in a scratch `--modes-dir`). Write the table in the how-to.
- [ ] **Step 6:** Mark the ISM draft superseded in its first line, pointing at the spec. Its fifth question, a page notice for a known device, becomes a `TODO.md` line (decision 13). Docs (a how-to `docs/how-to/decode-ism-sensors.md`; a note in `docs/how-to/secure-a-node.md` that a row fed by the rtl_tcp bridge serves its band's IQ on a loopback port to the first local client, which is enough on a host with one account and not on a shared one; the licensing table, `handlers/README.md` for `gain`, `rtl_tcp`, `ends`, `finish` and the joined path, `CHANGELOG.md`, `UAT.md`, `TODO.md`), regeneration, gates. Commit.

---

## Phase 56.5: the status poll and the SatDump rows

Spec: mechanism 5; Part B (`lrpt_decode`, `apt_decode`); TODO.md "Feature: SatDump as an external decoder".

Rewritten in revision 7 from Task 27's findings. The phase needs Tasks 15, 16, 25 and 25b as revised.

### Task 27: The SatDump trial run

Agent: Plan (Fable 5.2).

**Done, 2026-12-10: Step 5's stop condition was met, and revision 7 is the answer.** SatDump 1.2.2 was already on the build host, from the release package. Every input was synthesised; nothing was taken off the air. The evidence is kept outside the repository, in the trial's keep directory on the build host (`~/.cache/plan56-findings/t27-satdump-keep/`; start with its `README.txt`): the status bodies as served, the product listings, two logs and the scripts, among them a generator of a Meteor-M2-x 72k signal. `TODO.md`'s SatDump section has the findings in full. In short:

- **Input.** `satdump live <pipeline> <dir> --source file --file_path /dev/stdin --samplerate N --frequency F --baseband_type <t>` reads a pipe and paces itself at the sample rate. `--baseband_format` is ignored in live mode. A wrong type gives no error, only an SNR of 0 and a null `freq`. **At the end of its input it does not exit: it replays its last buffer.** Stdout is empty; the log is on stderr, with colour codes.
- **The timeout and the exit.** `--timeout N` stops the reading at N seconds, and SatDump exits 0 by itself. APT's products are whole at the exit, 0.4 s after N. Meteor's pictures are written only with `--finish_processing`, about 6 s after N on 30 s of signal and longer on a pass; in that time the input is held open and not read. **SIGTERM does what the timeout does** and exits 0, after 0.13 s (APT) or 4.6 s (LRPT, 20 s of signal). A kill leaves no picture.
- **Status.** `--http_server host:port` binds the address it is given, and a bare port aborts the program. A port already taken is not reported. `GET /api` gives JSON keyed by module, with `timeout_left`. LRPT at 72k: `psk_demod.{snr, peak_snr, freq}` and `ccsds_conv_concat_decoder.{deframer_lock, viterbi_lock, viterbi_ber, rs_avg}`. LRPT at 80k: the same fields under `meteor_lrpt_decoder`. APT: `noaa_apt_decoder.unsynced_lines` only. `deframer_lock` is a boolean and is true only on frames; `viterbi_lock` is 0 or 1 and reads 1 on garbage. There is no frame count. The values stop moving while the pictures are written.
- **Products.** `noaa_apt` writes everything at the top of its directory, at the end. `meteor_m2-x_lrpt` writes its pictures and `product.cbor` into `MSU-MR/` (`MSU-MR (Filled)/` with `--fill_missing`), and `dataset.json`, `telemetry.json` and the `.cadu` at the top. Only the `.cadu` grows during the run. The others are written once, under their final names with no temporary name, and SatDump loads its channel pictures and `product.cbor` again to make the composites.
- **Radios.** SatDump opens every radio attached to the host at each start, even with `--source file`. On the build host it reached the running node's two radios, and two starts at once hung. A `plugins/` directory in SatDump's working directory replaces the system's set, so one without the `*_sdr_support` plugins stops it.
- **Its own traffic and files.** Each run writes a log under `~/.config/satdump`, and once a day SatDump fetches orbital elements from celestrak. With no network it still runs.

- [x] **Step 1: Input.** A pipe in real time works, with `--baseband_type`. The rtl_tcp bridge is not needed.
- [x] **Step 2: The timeout and the exit.** Exit 0 by itself; `ends: true` fits (Task 25). The end of input and a stop do not fit (Task 25b).
- [x] **Step 3: The status response.** Answers in 1.2.2, on the address given. Six bodies and one whole response are saved.
- [x] **Step 4: The product directory.** A subdirectory for each instrument, files written in place and read back (Tasks 15 and 16).
- [x] **Step 5:** Stopped and reported. The findings are in `TODO.md`, and the plan is revised.

### Task 28: The status poll

Agent: Build (MiMo).

Proof: (a), against the responses Task 27 saved. They are SatDump 1.2.2's own answers to synthesised input, a few hundred bytes of JSON each.

**Files:**
- Create: `crates/zeta-ext/src/external/status.rs`
- Create: `crates/zeta-ext/tests/data/status/`, holding copies of the trial's six `status-*.json` bodies and `status-response-with-headers.txt`, each renamed with a `satdump-1.2.2-` prefix, and a `README` line saying what they are
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock.status { via: http, port, path, interval_ms, fields, events }`, the placeholder `$status_port`), `crates/zeta-ext/src/external.rs`
- Test: `crates/zeta-ext/tests/external.rs` with a new fake `fake_status.py`

**Interfaces:**
- The node polls `http://127.0.0.1:$status_port<path>` every `interval_ms` (least 500), maps the JSON through `fields` into the job's context under `external.status`, and makes an event when a field named in `status.events` changes value.
- **`fields` takes the forms `output.fields` takes, and needs no new one.** The list form (`FieldPath::First`, the first pointer that resolves to a non-null value) already reads one field from whichever module a program reports it under, which is what SatDump's two Meteor pipelines need (decision 23). A `false` is a value, not a null. A pointer that resolves to nothing, or to null, maps to null, and that is not a failure: SatDump's `freq` is null on input of the wrong type.
- **A `$status_port` inside an argument is substituted there** (`127.0.0.1:$status_port`), as `$port` is, and it is picked under the block's `port_max` as the other ports are. SatDump aborts on a bare port.
- **The first value counts as a change.** A named field's first non-null value makes an event, and each later change makes one. So a job's events begin with its status (`lock: false`), and the operator can see that the poll works before anything locks.
- **An event** holds every mapped field as it was read in that poll, under the row's protocol, through `summary::envelope`.
- **Every request is bounded:** 2 s to connect and 2 s for the whole response, whichever the server does. No redirect is followed. The body is capped at 64 KiB. One request at a time: a poll still running when the next is due is not doubled. The response's `Content-Type` is not checked (SatDump sends `application/json; charset=utf-8`); the body must parse as a JSON object.
- A failed poll (refused, timed out, not JSON, a non-200 status) is noted once per kind of failure and retried at the next interval; it never fails the job. The poll ends with the job.
- **A response in which no declared field resolves is noted once** (`external.status.unmatched`), and polling goes on. A program may fail to bind its port and say nothing, as SatDump does when the port is taken, and the node would then be reading some other server; or a later version may have renamed its modules. The note is the only sign of either.
- **The poll cannot tell a stale value from a steady one.** SatDump's values stop moving while it writes its pictures. The context carries the time of the last poll that answered (`external.status.at`), and nothing is inferred from a value that stays the same.

- [ ] **Step 1:** Failing tests with `fake_status.py`, which serves the saved bodies in an order its arguments give:
  - **the 72k bodies, no lock then locked** (`no-lock`, then `locked` after 1 s), with `lock` mapped from `["/ccsds_conv_concat_decoder/deframer_lock", "/meteor_lrpt_decoder/deframer_lock"]` and `events: ["lock"]` → the context shows the fields, and there are two events: `lock` false, then `lock` true;
  - **the 80k body** through the same block → `lock` is false and `ber` is read, from the second pointer;
  - **the wrong-type body** → `freq` maps to null, nothing is noted as a failure, and `lock` reads false although the body's `viterbi_lock` is 1;
  - **the APT body** through a block that maps only `/noaa_apt_decoder/unsynced_lines` and names no event → the context shows the number, and no event is made;
  - **the APT body through the Meteor block** → `external.status.unmatched` is noted once;
  - a block whose arguments hold `127.0.0.1:$status_port` → the fake binds the port it was given;
  - a 500 answer is noted once; a server that never binds leaves the job running; **a server that accepts the connection and never answers** → the poll times out in 2 s, is noted once, the job runs on, and a stop ends within the stop bound; a 1 MB body is cut off and noted.
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`External: a program's status port polled into the job's context`).

### Task 28b: A launcher a block carries

Agent: Build fallback (Haiku 5.5): `row.rs`, `handler_file.rs` and the spawn in `external.rs`.

Proof: (a). Added in revision 7 (decision 25). SatDump must start in a directory that holds a `plugins/` directory of links, or it opens the host's radios. The links depend on the host (which plugins are installed, and where), so no fixed list of files in a row can name them. Ruling 4 rules out a wrapper repository for an awkward program, and the spec's anti-goals rule out a block field that only one program would use. What is general is the step itself: something small done in the run's own directory before the program starts.

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock.launch: Option<String>` and its validation), `crates/zeta-core/src/modes/handler_file.rs` (`EntryFields`)
- Modify: `crates/zeta-ext/src/proc.rs` (`spawn` takes a working directory), `crates/zeta-ext/src/external.rs` (`run_row`: the run directory's `work`, and the command line)
- Test: `crates/zeta-core/tests/modes.rs`; `crates/zeta-ext/tests/external.rs` with `fake_files.py`

**Interfaces:**
- `"launch": "<name>"` names one of the block's `files`, a POSIX shell script. The node then starts `sh <the file's path> <the program's path> <the block's arguments...>` in place of the program, with `<run>/work` as the working directory: a directory of the run's own, mode 0700, dropped with the run. The script does its preparation and ends with `exec "$$@"` (`$$` is how a file body writes a `$`).
- **The launcher's body takes no placeholder.** A `$name` or `$opt.<name>` in the body of the file `launch` names is refused at validation; only `$$` passes. Everything that varies (a path, a port, an option's value) reaches the script as an argument, so no value becomes shell text.
- **The block's program stays the program.** `programs` is still what is looked up on `PATH`, probed by `version`, named by `install`, listed by `handlers list` and named in a failure. A probe never runs the launcher. `sh` is looked up as a program is; without one the block is `unavailable` and says so.
- A launcher that exits without starting the program fails the job with its exit text and its last stderr lines, as a program's failure does.
- The signals of Task 25b and the kill go to the process group, so a launcher that does not `exec` is still stopped with its child.
- Without `launch`, the command line and the working directory are today's, to the byte.
- General: a program that needs its working directory or its environment prepared before it starts (a directory of links, a variable set, a limit lowered).

- [ ] **Step 1:** Failing validation tests: `launch` naming a declared file parses, in a row and in a handler entry; naming a file that is not declared is refused; a launcher body with `$center_hz`, and one with `$opt.x`, is refused; a body with `$$@` is accepted; another file of the same block may still take placeholders.
- [ ] **Step 2:** Failing stage tests, with a launcher that writes `marker` in its working directory, exports `LAUNCHED=1` and ends with `exec "$$@"`, and `fake_files.py` extended to print its working directory, that variable and its arguments:
  - the fake's working directory is `<run>/work`, `marker` is in it, the variable is set, and its arguments are the block's, substituted; the directory is gone when the stage ends;
  - **the program is the fake itself, not `sh`:** the stage's failure text for a fake that exits 3 names the fake;
  - a launcher of `exit 7` fails the job, and the text holds the status;
  - **a launcher that does not `exec`** (it starts the program and waits) → a stop leaves no process of the group (poll the pids);
  - a block without `launch` runs in the node's own working directory, as before.
- [ ] **Step 3:** Implement; run; expect PASS. Commit (`External: a block may carry a launcher, run in the run's own directory`).

### Task 29: `lrpt_decode` and `apt_decode`

Agent: Plan (Fable 5.2) for Steps 1 and 5, which run SatDump; Build fallback (Haiku 5.5) for the rows, the tests and the docs.

Proof: (b) with `--strict` for **each** of the two rows. `apt_decode` is built: ruling 3 names it (decision 10). **Question B is the operator's** (SatDump's own daily fetch and its files in the home directory). The task builds on the recommendation there, and an answer the other way defers both rows until SatDump can be run without them.

**Files:**
- Create: `modes/lrpt_decode.json`, `modes/apt_decode.json`
- Create: `modes/fixtures/make-lrpt-test.py` and `modes/fixtures/make-apt-test.py`, from the trial's generators (`lrpt_cadu.py`, `lrpt_rf.py`, `conv.py`, and the APT part of `gen.py`), which are the trial's own work and hold no SatDump code. Each writes its fixture under `$ZETA_FIXTURES_DIR`
- Test: `crates/zeta-core/tests/modes.rs`; a hermetic test with `fake_status.py`, `fake_artefacts.py` and `fake_finish.py` standing in for SatDump

**The two rows, from Task 27.** Each is the row's own decoder, `access` open.

| | `lrpt_decode` | `apt_decode` |
|---|---|---|
| Arguments | `live <pipeline> $out_dir --source file --file_path /dev/stdin --samplerate $rate_hz --frequency $center_hz --baseband_type <type> --timeout $opt.timeout_s --finish_processing --http_server 127.0.0.1:$status_port` | the same, with `noaa_apt`, and `--finish_processing` only if Step 1 finds it harmless there |
| Centres | 137.9 MHz, and 137.1 MHz | 137.1, 137.62 and 137.9125 MHz |
| `artefacts.patterns` | `*/*.png`, `*/product.cbor`, `dataset.json` | `*.png`, `product.cbor`, `dataset.json` |
| `artefacts.when` | `exit` | `exit` |
| `ends` | `true` | `true` |
| `finish` | `term`, `grace_ms` from Step 1 | `term`, `grace_ms` 5000 |
| `launch` | the script below | the same |
| `status.fields` | `lock` from `deframer_lock` under either module; `ber` from `viterbi_ber` under either; `snr_db` from `/psk_demod/snr`; `peak_snr_db`; `remaining_s` from `/timeout_left` | `unsynced_lines`; `remaining_s` |
| `status.events` | `lock` | none |
| Options | `timeout_s`, 10 to 3600, default 900 (decision 27); `pipeline` only by decision 23 | `timeout_s`, the same |

- **Lock is `deframer_lock` and nothing else.** `viterbi_lock` reads 1 on garbage and is not mapped. There is no `frames` field (decision 24).
- **`telemetry.json` and the `.cadu` are not stored:** the spec names the pictures, `dataset.json` and `product.cbor`, and the store takes no `.cadu`.
- **The launcher** makes `plugins/` in its working directory, links into it every `*.so` of SatDump's plugin directory but the `*_sdr_support.so` ones, and ends with `exec "$$@"`. It finds the plugin directory from the program's own path (`<prefix>/lib/satdump/plugins`), then the usual places; with none found it exits with a sentence saying so. About ten lines, after the trial's `plugins.sh`.
- **`--baseband_type`, not `--baseband_format`.** The row's `input.format` is the widest type Step 1 finds SatDump takes.
- **Version.** The floor is 1.2.2. A block has no ceiling, and SatDump 2.0 moved this command line to `satdump legacy live`, so the row's `notes` say 1.2.x, and a ceiling is a `TODO.md` line.

- [ ] **Step 1 (Plan): what the trial left to measure.** With the trial's generators and SatDump 1.2.2, write down in the commit:
  - how long SatDump takes from its signal to its exit on a pass-length Meteor signal (12 minutes, generated), with `--finish_processing`; the row's `grace_ms` is twice that, at most 600 000;
  - the sample types `--baseband_type` takes, and the lowest sample rate at which each pipeline still decodes its fixture, so the fixtures and the rows' bands are no larger than needed;
  - whether `--finish_processing` changes anything for `noaa_apt`;
  - an invocation that prints SatDump's version and opens no radio; if there is none, the rows have no `version` block and their `notes` say which version was proved;
  - how the trial saw the radios being opened (SatDump's own log lines), to be the check of Step 5;
  - whether a SatDump setting turns off its fetch of orbital elements and its log file, for question B;
  - **the 80k pipeline** (decision 23): extend the generator to Meteor's 80k mode, or decode a public recording of one by hand. If `meteor_m2-x_lrpt_80k` is seen to decode, the row has the option `pipeline` with both values. If not, the row has no such option, runs the 72k pipeline, and `TODO.md` names the 80k one as deferred. The status fields keep both pointers either way.
- [ ] **Step 2:** Write the two rows and the fixture scripts. Each row's `test` is a `fixture` with `until: {"present": ["artefact"]}` (Task 20), an `expect` naming the first file of the sweep's order (`MSU-MR/MSU-MR-1.png` for LRPT, `APT-A.png` for APT) with `{"present": true}` for its `artefact`, and a `within_ms` that covers the fixture and the finishing. **The test passes no option:** the fixture ends before the default timeout, the node sends the `finish` signal at the end of the input, and SatDump writes its products and exits 0.
- [ ] **Step 3:** (a), with the fakes, on copies of the two rows whose program is the fake:
  - **the fake exits 0 at its time limit** → the job is `stopped` with the note, the lease is released, the files are stored with their paths (`MSU-MR/...`), and after a node restart it is not relaunched;
  - **the fake exits 0 two seconds in, long before its limit** → with `ends` this is also a normal end, so the row's event stream must show it: the final context holds the run's length, and the test asserts it is under the limit and that the how-to tells the operator to read it;
  - **an exit with a non-zero status is `failed`**, nothing is stored, and the failure's text holds no escape code although the fake's stderr had colour codes (strip control characters where the stderr tail is made, if it does not already);
  - **the input ends** → the signal, the files, a clean end;
  - **a stop while the fake needs 10 s to finish** → the job stops within the stop bound, nothing is stored, and the context notes the files left;
  - **the status** → `lock` false then true as two events, from the saved bodies.
- [ ] **Step 4:** (b): `modes check lrpt_decode --strict` and `modes check apt_decode --strict` each read `ok` with its generated fixture present. The fixtures are synthesised, so the unverified standing is not needed here: a row whose check does not read `ok` is deferred. One row's decode says nothing for the other's. A generated signal proves the chain and SatDump's arguments, not reception; a real pass is UAT 56.5's.
- [ ] **Step 5 (Plan): no radio is opened.** Run each shipped row once on its fixture, on the build host with its radios attached, and show by Step 1's check that SatDump opened none. Start both rows at the same moment: both run, and neither hangs. **A row that cannot be shown to leave the radios alone does not land** (Review Focus 13), whatever its check reads.
- [ ] **Step 6:** Docs, regeneration, gates. Commit.
  - A how-to, `docs/how-to/receive-weather-satellite-pictures.md`. It says: set `timeout_s` to the pass, and the pictures come when the run ends by itself; a replay of a recording needs no timeout; **a Meteor job that is stopped leaves no pictures**, since SatDump needs longer than a stop allows (an APT job, and a very short Meteor run, usually finish in time); the status stops moving while the pictures are written, and the input counts as dropped then; read the run's length when a job ends early; SatDump's log and its daily fetch (question B).
  - `docs/how-to/secure-a-node.md`, "What the node sends outside": a row for SatDump's fetch, by the answer to question B.
  - `handlers/README.md` (`status`, `launch`, and anything of `artefacts` and `finish` the earlier phases left), `docs/reference/licensing.md` and `NOTICE` (SatDump, GPL-3.0, operator-installed), `CHANGELOG.md`.
  - `UAT.md` 56.5, rewritten to this revision: no `frames`; 56.5.2's pictures come at the timeout; a check that a stopped Meteor job stores nothing and says how many files it left; 56.5.5's replay needs no timeout; a check that no radio is opened.
  - `TODO.md`'s SatDump section rewritten to what is left: passes, Doppler, the L-band rows, rows generated from SatDump's list, and the lines this revision adds there.

---

## Phase 56.6: rows that ride packets, and Remote ID

Spec: mechanism 7; Part B (`remote_id_decode`). The mesh work was 56.7 and held nothing here. The LoRa trial run is done and the mesh row is parked, so this is the plan's last phase that builds, and the full gates run once at its end, on the final tree (Task 33 Step 2).

### Task 30: `rides.stream: packet`, the `packets` decoder and the attach

Agent: Build fallback (Haiku 5.5): `ops.rs`, `row.rs` and the attach paths.

Proof: (a), with an echo parser. This lands before any pcap fixture work, so the fixtures (Task 31) are fed through the same path a live job uses.

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`Rides` line 124, `RideStream`, `validate_rides` line 1794; a decoder kind `packets { parser }`), `crates/zeta-core/src/ops.rs` (`expand_attached` line 2849, `job_attach` near 7620, the rider attach near 9739, `packets_attach` near 9563 as the model for the checks and the gate)
- Create: `crates/zeta-ext/src/packet_riders/mod.rs` (trait `PacketRider { fn push(&mut self, link_type: u32, bytes: &[u8], t: Time) -> Vec<Value> }`, a registry by name, and an `echo` parser built only under `test-fake`) and the stage that reads a job's packet stream and emits the row's events through `summary::envelope`
- Test: `crates/zeta-core/tests/modes.rs`, `crates/zeta-core/tests/attach.rs`, `crates/zeta-core/tests/retune.rs`, `crates/zeta-core/tests/recover.rs`

**Interfaces:**
- With `rides.stream: packet`, `rides.with` lists mode ids; the row's decoder is `{"kind": "packets", "parser": "<name>"}`. Row validation checks only that each listed mode exists. `rides.stream: iq` rows are unchanged, to the byte, in `modes_show`.
- **The attach checks the running parent, not its mode.** `job_attach { kind: <row>, job }` is refused unless `job` is running, its kind is one of `rides.with`, and **the handler that job runs gives packets**: the job has a packet stream, as `packets_attach` requires. A mode's listed `outputs` are the union over its ready handlers (`modes/policy.rs:166`), so a parent mode that can give packets may be running a handler that gives events only; that is refused with `job <id> runs handler <h>, which gives no packets`.
- **One rider of a row per parent.** The checks and the launch are under the node's packets gate, as `packets_attach`'s are, so two attaches at once make one rider and the other is refused as a duplicate. A rider and a `packets` capture of one parent may run together.
- **It follows its parent, as an IQ rider does** (`ops.rs:9739`): it holds no lease, starts no parent, is `stopped` with its parent's stop, and is relaunched under its own id on the parent's new packet stream after a retune or a capture change. If the relaunched parent runs a handler with no packets, the rider fails with the sentence above.
- A packet rider on a restricted parent is refused as a `packets` job is (`capture_row`, `ops.rs:9842`). The rider's own `access` goes on its events.
- A `job_start` of such a row is refused with a sentence naming `job_attach`.
- **Not in a set.** A set's members are `job_start` and `plan_start`; no member form is added (decision 17). A rider is attached with `job_attach` once its parent runs, and `TODO.md` keeps the idea of a `job_attach` member.

- [ ] **Step 1:** Failing validation tests: the new forms parse; `with` naming an unknown mode is refused; a `packets` decoder without `rides.stream: packet` is refused, and the reverse.
- [ ] **Step 2 (the first commit: attach and validation):** Failing `attach.rs` tests with the echo parser (it gives each packet's length and link type), on a test mode with two handler entries, one with `packets` and one without:
  - attach to a parent running the packets handler → events arrive;
  - **attach to a parent of a listed mode running the event-only handler → refused**, naming the handler;
  - attach to a job of another mode → refused;
  - **two attaches sent at once → one rider, one refusal** (run it in a loop of 50 under `taskset -c 0,1`);
  - **the parent is stopped → the rider is `stopped`** (poll);
  - `job_start` of the row → refused, naming `job_attach`.
- [ ] **Step 3:** Implement the row forms, the stage and the attach; run Steps 1 and 2; expect PASS. Commit (`Modes: a row may ride a job's packets`).
- [ ] **Step 4 (the second commit: retune and recovery):** Failing tests in `retune.rs` and `recover.rs`: **the parent is retuned → the rider is running again under the same id** and its events carry the new centre, with no packet from before the retune replayed; the parent's source faults and returns → the parent is recovered and the rider with it, under its id; the parent is relaunched on a handler that gives no packets → the rider fails with the sentence above.
- [ ] **Step 5:** Implement; run; expect PASS. Commit (`Modes: a packet rider follows its parent through a retune and a recovery`).

### Task 31: A `pcap` test for a packet rider

Agent: Build fallback (Haiku 5.5): `modes_check.rs` drives a node.

Proof: (a).

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`RowTest` line 1157, `TestSpec` line 1197), `crates/zeta/src/modes_check.rs` (`check_row` line 356, `capture()`, `run_test` line 528)
- Test: the `tests` module of `modes_check.rs`

**Interfaces:**
- A row has one `test` today, with one `expect`. A packet rider may read several link types with different events, so its `test` is a **list of cases**: `"test": {"kind": "pcap", "cases": [{"path": "<file>", "link_type": 127, "parent": "wifi_decode", "expect": {...}, "within_ms": N}, ...]}`.
- **`parent`** is the mode the case is attached to, one of the row's `rides.with`; a case naming another mode is refused at row validation.
- **Formats and readers.** A case's file is classic pcap, read by `crates/zeta-ext/src/packet_parsers/pcap.rs` (the reader a program's packet output already goes through), or pcapng of one section and one interface, read by `crates/zeta-core/src/pcapng.rs` (the reader of the node's own packet files). The format is told from the file's first four bytes. Anything else (several sections, several interfaces with different link types) is refused with the reason.
- **The link type is checked when `modes check` opens the file,** against the file's own header: a mismatch fails that case, naming both numbers. It is not checked at row validation, which never opens a fixture. So a fixture that is missing or wrong on some host cannot mark an installed row invalid or `unavailable`; it only fails or skips that row's check (`skipped`, or `fail` with `--strict`, as a missing SigMF fixture does).
- **Each case runs through the path a live job uses:**
  1. the checker starts a scratch node and, in it, a scratch handler for the case's `parent` mode: a handler entry made for the check, whose program (a small replayer in `crates/zeta-ext`, built with the node) serves the case's file as that handler's packet output, with the file's link type;
  2. it starts a parent job of that mode by that handler, and attaches the row with `job_attach`;
  3. **the replayer holds the file's packets until the rider has subscribed** to the parent's packet stream (the checker releases it once the attach has returned and the rider reads `running`), so no packet is sent before there is a reader;
  4. it waits for the rider's event and compares it with the case's `expect`.

  The rider stage, the envelope and every attach check are the ones Task 30 built. Nothing is fed to the parser directly.
- Every case must pass; the row's line is `ok` only then, and a failure names the case's file.
- A `pcap` test on any decoder kind but `packets` is refused at row validation; `synth` and `fixture` on a `packets` row are refused too.

- [ ] **Step 1:** Failing tests on a test row with the echo parser: two cases of two link types and two parents, one classic pcap and one pcapng, both pass → `ok`; the second case's `expect` wrong → `fail` naming its file; a case whose `link_type` is not the file's → that case fails at the check, naming both, and the row still validates and lists as before; a case whose file is absent → `skipped`, and `fail` with `--strict`; a case with a `parent` outside `rides.with` → refused at validation; **a file of 200 packets sent the moment the parent starts would be lost: with the hold, the rider's first event is for the file's first packet.**
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`Modes: a packet rider's test is a list of pcap cases`).

### Task 32: `remote_id_decode`

Agent: Build (MiMo) for the parser, the fixtures and the row; Plan (Fable 5.2) for Step 2, the look at the parents' real packets.

Proof: (b) on its fixtures; the parents' real packets are checked in Step 2. It needs `onair-rx`, as plan 47's rows do (decision 9), and is open (the operator, question 6).

**Files:**
- Create: `crates/zeta-ext/src/packet_riders/remote_id.rs`, `modes/remote_id_decode.json`, `modes/fixtures/make-remote-id-test.py` and its pcap files (radiotap + 802.11, link type 127; BLE, link type 251)
- Test: unit tests in `remote_id.rs`; `modes check remote_id_decode --strict`

- [ ] **Step 1:** Failing parser tests on frames the script builds from ASTM F3411's published layout, with a made-up serial and a position at the demo station: a WiFi beacon's vendor element, a NAN action frame, a BLE legacy advertisement; Basic ID, Location, System and Operator ID; a message pack; a truncated element gives nothing and does not panic.
- [ ] **Step 2:** The fixtures prove the parser, not that the parents' packets carry what it reads. With `onair-rx`, run `wifi_decode` and `ble_decode` on their own rows' fixtures with a packet capture, and open the packet files: do the Wi-Fi packets include NAN action frames and whole beacons with vendor elements, and the BLE packets the advertising data? Write what was found in the row's `notes`. If NAN frames are absent, the row reads beacons and BLE only and says so. If `onair-rx` is not on the build host, this step is **unverified** and UAT 56.6 carries it.
- [ ] **Step 3:** The row: `rides` `packet` with `wifi_decode` and `ble_decode`, subject the UAS id, a position for the map; its `test` has one case per link type, each naming its parent (`wifi_decode` for link type 127, `ble_decode` for 251). Implement the parser. (b): `modes check remote_id_decode --strict` reads `ok`.
- [ ] **Step 4:** Commit (`Modes: drone Remote ID from Wi-Fi and Bluetooth packets`).

### Task 33: Words, the full gates and the live checks

Agent: Build (MiMo) for the docs and gates; Operator for the live checks.

**Files:**
- Modify: `docs/how-to/` (a page for Remote ID), `docs/reference/licensing.md`, `README.md`'s Legal paragraph if the new restricted rows need a word there, `handlers/README.md` (packet riders, the `pcap` test), `CHANGELOG.md`, `UAT.md`, `TODO.md`
- Modify: `.github/workflows/ci.yml` (`SMOKE`) only if a smoke scenario was renamed

- [ ] **Step 1:** Regenerate the four generated files; `--check` each.
- [ ] **Step 2:** The scoped `scripts/gates.sh` for 56.6. Then the full gates: `ZETA_FULL_GATES=1 scripts/gates.sh --full` with a private `CARGO_TARGET_DIR` on this tree, which is the final one, since Task 34 found the mesh row parked (2026-12-10) and Task 35 does not run. Check for the `ui e2e skipped` line.
- [ ] **Step 3:** `scripts/public-check.sh`, `scripts/check-doc-links.sh`.
- [ ] **Step 4:** `TODO.md` lists every row and handler file of 56.1 to 56.6 as landed, deferred or unverified, and `meshtastic_decode` as parked. `UAT.md`'s 56.7 checks are marked parked, with Task 34's reason. Run the `UAT.md` checks that need no traffic; leave the others open with what they wait on. Commit.

---

## Phase 56.7: mesh

Spec: Part B (`meshtastic_decode`); "Left to the builder" (the LoRa spike); ruling 8. Nothing in 56.1 to 56.6 waits on this phase.

**Closed, 2026-12-10: the trial run found no frames, the row is parked, and nothing of this phase is built.**

### Task 34: The LoRa trial run

Agent: Plan (Fable 5.2).

**Done, 2026-12-10: `meshtastic_decode` is parked.** `onair-rx` 0.5.1 (OnAir a63c3a8) cannot give Meshtastic's frames. Its only LoRa mode is `lorawan`, which takes no spreading factor, bandwidth or sync word: OnAir's LoRaWAN receiver searches sync word 0x34 only, on the channels and spreading factors of one LoRaWAN regional plan. Proved on a synthesised capture, with nothing off the air: of three frames with one payload, the one with sync word 0x34 on 868.1 MHz (SF7, 125 kHz) came out as a JSON line and a LoRaTap record (link type 270); the same frame with Meshtastic's 0x2B, and an EU_868 LongFast frame (869.525 MHz, SF11, 250 kHz, 0x2B), gave nothing. By decision 8, no `onair-rx` mode is written or asked for. `TODO.md`, under this plan's entry, says what a mode would need if this is reopened. The LoRaTap path itself works.

- [x] **Step 1:** Not code for main. Find whether `onair-rx` can hand over raw LoRa frames for a chosen spreading factor, bandwidth and sync word (Meshtastic's presets and sync word differ from LoRaWAN's), as LoRaTap packets (link type 270). If it cannot, `meshtastic_decode` is **parked** (the operator, question 8): no new `onair-rx` mode is written or asked for, and what one would need is a `TODO.md` line.
- [x] **Step 2:** Write the result in `TODO.md` under this plan's entry. If the frames are there, go on to Task 35; if not, the row is parked, the phase ends here, and Task 33's tree is the final one.

### Task 35: `meshtastic_decode` (only if the trial run passes)

Agent: Build fallback (Haiku 5.5).

**Not run: Task 34 found no frames (2026-12-10).** No step below is to be started. The text is kept for the day an `onair-rx` mode gives Meshtastic's frames.

Proof: (b) on a pcap case.

**Files:**
- Create: `crates/zeta-ext/src/packet_riders/meshtastic.rs`, `modes/meshtastic_decode.json`, `modes/fixtures/make-meshtastic-test.py` and its pcap
- Modify: `crates/zeta/src/cli.rs` and `crates/zeta/src/node_setup.rs` (`--mesh-keys FILE`, `ZETA_MESH_KEYS`)
- Test: unit tests in `meshtastic.rs`; `modes check meshtastic_decode --strict`

- [ ] **Step 1:** Failing parser tests on frames the script builds with the published default key and with a made-up channel key: the header (to, from, id, flags, channel hash); a text payload decoded with the default key; a frame on a channel whose key is not held gives the header only; a wrong key is never reported as text.
- [ ] **Step 2:** Implement: the row is restricted, rides the LoRa row the trial run named (that parent row and its packet files stay open: the operator, question 8), subject the sender's node id. Keys per decision 7: a file the operator names with `--mesh-keys`, one `<channel name> <base64 key>` a line, mode 0600 (a wider mode is refused at start), read at start and at `modes_reload`. No operation sets or reads a key, since every applied operation is appended to `ops.log`. None in `ops.log`, events or context (a test greps the scratch state directory for the key's bytes).
- [ ] **Step 3:** (b), docs, commit. Then the full gates on this, the final tree: `ZETA_FULL_GATES=1 scripts/gates.sh --full`, `scripts/public-check.sh`, `scripts/check-doc-links.sh`.

---

## Questions: decided, and left for the operator

Numbers are those of revision 2, so earlier reports still read. A decision here was made by the plan's author from the code, the spec's rulings and the repository's conventions; the operator may overturn any of them, and each says which tasks it would move.

### Left for the operator

Two questions, both from the SatDump trial run (revision 7). Neither holds a task before Task 29, and each has the plan author's recommendation, which the tasks are written to.

- **A. May a stop wait longer than the node's stop bound for a program to finish?** This is a question of scope and risk. A Meteor pass takes SatDump from seconds to minutes to turn into pictures after it is told to stop, and a stop has 5 s (`STOP_BOUND`). As revised, a stopped Meteor job therefore leaves no pictures; the operator gets them by setting `timeout_s` to the pass, or from a replay, which needs no timeout. The other way is a job that goes on finishing after its stop: its lease released at once, its program and its run directory kept for up to `grace_ms`. That is a new state for the job's record, the page, the agent's guide, `replace`, a retune and the shutdown, and a stop that does not stop is the kind of surprise the bound exists to prevent. **Recommendation: not in plan 56.** Keep the rule above, say it plainly in the how-to, and keep the idea in `TODO.md` beside the pass prediction it belongs with: a job started by a pass ends by its timeout and never needs the stop. An answer the other way adds a task after 25b and moves the how-to and UAT 56.5.
- **B. SatDump's own traffic and files.** This is a question of exposure. Each SatDump run writes a log under `~/.config/satdump`, and once a day SatDump fetches orbital elements from celestrak, on its own account and whatever the row does; with no network it still runs. `docs/how-to/secure-a-node.md` says the node sends nothing outside that the operator has not configured, so a row that starts SatDump adds a destination. The elements are what SatDump places its map overlays and projections with. **Recommendation: accept it and say it:** a line in "What the node sends outside" and in the how-to, naming celestrak, the once a day, and SatDump's own setting if Task 29 Step 1 finds one that turns it off. A home directory of the run's own was looked at and is worse: with no cache, SatDump would fetch at every start. An answer the other way defers both rows until SatDump can be run without the fetch.

Two later steps are the operator's and are outside this plan: publishing `intercept-rx` (where, and under whose account) and offering its DSC telecommand mapping upstream.

### Decided

- **1. One plan or several?** Decided (operator, 2026-12-09): one plan, phases 56.1 to 56.7, with an agent profile named for each task.
- **2. The acarsdec lineage.** Decided (plan author, 2026-12-09): the f00b4r0 fork, in one file, and no second file now, because the repository's own oracle test (`crates/zeta-dsp/src/acars.rs:657`) already runs that lineage's command line, so its input form is proved. Decided (operator, 2026-12-09): the operator does not know which lineage the field host runs and leaves it to the implementer; the decision stands. Task 9 Step 2 finds out what the field host has, or records that it could not, and installs the fork there or writes the install into `UAT.md` as a field step. A second file stays out of scope unless that step finds a reason.
- **3. The sideband of a program row.** Decided (plan author, 2026-12-09): `job_start.sideband`, not a `$opt.demod` row form, because the field exists, is already part of a start's identity (`OpError::Duplicate`'s rule names it) and is already kept and relaunched for `ssb_demod`; a second name for it would give the page, the CLI and the agent two ways to say one thing. The suggestion's premise needed one correction: a planned row does choose a demodulator, since the spec's SSTV row serves FM on 2 m and SSB on HF. That choice becomes two rows, `sstv_decode` (SSB) and `sstv_fm_decode` (FM), which is how the node already treats a demodulation (`fm_demod` and `ssb_demod` are two kinds, and a row names its `modulation`). So there are eleven new rows, no block field takes an option, and Tasks 8a and 8b are smaller. Unblocks Tasks 8a, 8b and 21c.
- **4. AIS-catcher's fallback.** Decided (plan author, 2026-12-09): if AIS-catcher cannot decode one 25 kHz channel, the file is deferred and no `band` field is built, because a handler entry's `band` would serve one program, which the spec's anti-goals rule out, and the spec itself calls it an eighth mechanism to avoid. AIS already has two handlers (the row's own and OnAir), so no coverage is lost. Unblocks Task 4.
- **5. `intercept-rx`'s home.** Decided (operator, 2026-12-09): the wrapper lives at `/Projects/intercept-rx`, a local directory set up as a project of its own. Publishing, the account and offering the DSC fix upstream are not decided and are a later step of the operator's; no task publishes or sends anything. The wrapper is under Apache-2.0, intercept's licence, and carries intercept's `LICENSE`, a `NOTICE` and `UPSTREAM.md` (Task 10).
- **5a. The licence.** Decided (operator, 2026-12-09): goes ahead; Apache-2.0 in effect, the odd sentence is in the non-binding appendix. Because a word-by-word comparison with the apache.org text finds three wording variants that the text from GitHub's licence picker also has ("the Licensor" twice, "excluding any notices"), none changing the terms, and one replaced sentence ("Please also get an OpenPGP key and encrypt outgoing communications.") that sits in the appendix after "END OF TERMS AND CONDITIONS" and so binds nothing; because this repository already copied `crates/zeta-dsp/data/signals.json` from intercept on that reading; and because the repository's standing rule for a wrapped decoder (outside the repository, under the wrapped work's licence, only the handler file shipped) fits it as it fits `onair-rx`. Task 10 confirms the comparison and records it; it stops for the operator only if a copied file carries an incompatible licence or header, or a needed dependency is copyleft. Tasks 12, 13 and 21a to 21c no longer wait.
- **6. Access for Morse, SSTV, WeFax and Remote ID.** Decided (operator, 2026-12-09): `morse_decode`, `sstv_decode`, `sstv_fm_decode`, `wefax_decode` and `remote_id_decode` are open to all. So SSTV's and WeFax's pictures are stored.
- **7. Mesh keys.** Decided (plan author, 2026-12-09): a file the operator names with `--mesh-keys` (mode 0600), read at start and at `modes_reload`; no operation sets or reads a key. Because every applied operation is appended to `ops.log`, a key sent over a transport would be written there, and the node's convention for a secret is already "not on a transport, not in `ps`" (`ZETA_NODE_SECRET_<ID>`, `ZETA_KIWI_PASSWORD_<ID>`).
- **8. Mesh after the trial run.** Decided (operator, 2026-12-09): if `onair-rx` cannot give Meshtastic's frames, `meshtastic_decode` is parked; no new `onair-rx` mode. The rider's parent packet row is not restricted: it stays open, and so do its packet files.
- **9. Remote ID needs OnAir.** Decided (plan author, 2026-12-09): acceptable, because plan 47 already ships eleven rows only `onair-rx` runs, among them this row's two parents, and the attach refuses plainly when no parent gives packets. The row's notes and how-to say it needs `onair-rx`.
- **10. `apt_decode` with nothing on air.** Decided (plan author, 2026-12-09): build it, because ruling 3 names NOAA APT and the spec already knew it was off the air ("proved by a fixture and by `capture_decode` on a recording"). Dropping it would reverse a ruling. It is the cheapest row of the plan: `lrpt_decode` with another pipeline name.
- **11. The rtl_tcp bridge's listener.** Decided (plan author, 2026-12-09): loopback, one client, first to connect, because that is what every program port of the node already is (`$port`, `$packet_port`, `$ts_port`: the node or the program binds loopback and the other connects, with no check of the peer), and a TCP socket gives no portable way to prove the peer is the child. Unblocks Task 24.
- **11b. A restricted row's IQ on a loopback port.** Decided (operator, 2026-12-09): accepted; a loopback port is enough on a host with one account. The note goes into `docs/how-to/secure-a-node.md` in Task 26, with the bridge's first row.
- **12. `artefacts_delete` and the agent.** Decided (plan author, 2026-12-09): under the `delete_captures` allowance, because `capture_delete`, `packets_delete` and `capture_unpin` are all gated there (`crates/zeta-agent/src/agent.rs:70`) and an artefact is the same kind of stored file. Unblocks Task 17.
- **13. The ISM draft's page notice for a known device.** Decided (plan author, 2026-12-09): a `TODO.md` line, because the spec puts it outside this work without dropping it, and `TODO.md` is where the repository keeps an idea that is not planned.
- **14. Options and a job's identity.** Decided (plan author, 2026-12-09): the resolved options are part of a start's identity; a job whose options the caller gave keeps its handler on a relaunch and fails clearly if that handler is gone; a job on defaults picks a handler again and takes that handler's defaults. Because `deviation_hz` and `sideband` are already part of identity, so two starts that differ in how the decoder runs are already two jobs; and because `handler_named` already means "the caller chose, do not re-choose". Running another handler under options it never declared would change what the caller asked for without saying so. Unblocks Tasks 6, 7a and 7b.
- **15. The handler file's version floor.** Decided (plan author, 2026-12-09): one floor for `intercept.json`, raised to 0.2.0 when SSTV and WeFax land, because that is the standing convention: `onair.json` has one floor and it has been raised with the wrapper as modes were added (0.5.0 for DVB-T's `--width`). The wrapper is one install, a floor per entry would be a new field for one file, and a second file would split one program across two handler ids. The changelog says DSC and Morse then need 0.2.0. Unblocks Task 21c.
- **16. A program that ends its own run.** Decided (plan author, 2026-12-09): `ends: true` on the block, and the job ends `stopped` with `ended` in its context, because `JobState` has no finished state and adding one would touch every transport, the page and the agent's guide; and because a job that ends by itself with a note is what a replay already is (`capture_decode`: it "never resumes" and notes what it decoded before its record is finished). `job list` tells the two apart by the note. Unblocks Task 25.
- **17. A packet rider in a set.** Decided (plan author, 2026-12-09): not built; a rider is attached by hand, because no set the repository ships needs one, the member form would be new schema for sets with its own ordering rule (start, wait until running, attach), and the spec's sentence ("a set can start both") rested on a capability sets do not have. `TODO.md` keeps the idea. Task 30 loses its set step.
- **18. The ISM subject's key.** Decided (plan author, 2026-12-09): a joined field path, because the other way, one subject per id with the models merged, would show two different devices as one, which is a wrong answer and not a lesser one; and the form is general (any program whose identity is split over fields), so it passes the spec's test for a mechanism. Unblocks Task 23 and `ism_decode`.
- **19. A deferred or an unverified file.** Decided (plan author, 2026-12-09): a file whose program was never run, or ran and did not decode, is deferred and stays off main. A file may land unverified only when its program was run by hand and decoded, and the one thing missing is a fixture too large for git. Because that is exactly the standing of entries already on main (plan 45's HFDL and DFM, plan 46's `dvbt_decode`), and the outside review's objection was to rows proved by a fake alone, which this rule still forbids.
- **20. A program's products in subdirectories.** Decided (plan author, 2026-12-10): `artefacts.patterns` takes a path of up to four parts, each a glob over one name; not a wrapper that flattens. Because a program that sorts its products into directories is a class, not one program (every SatDump pipeline has a directory for each instrument, and the L-band ones go deeper); because the directory is information (`MSU-MR` against `MSU-MR (Filled)`) that a flattened name would have to carry some other way; because a flattening wrapper would have to run after SatDump exits, so it could not `exec` it and would have to pass its signals on; and because ruling 4 is against a wrapper for an awkward program. The record's `file` is the path, a label only: the store names its files by id, so the route and the store's safety do not change. Moves Tasks 15, 16 and 19.
- **21. Products written in place.** Decided (plan author, 2026-12-10): a block may say `artefacts.when: "exit"`, and its files are then taken only after its program's exit with status 0. Because SatDump writes each product under its final name and loads its own pictures and `product.cbor` again for the composites, so a sweep that moved a settled file during the run would break the run; and because after a kill a file written in place may be half a file, which the settle rule's last sweep would store as a picture. Choosing patterns that match only finished products, as revision 6 hoped, cannot work: nothing in a name says a file is finished. General: any program that writes in place or reads its products back. Moves Tasks 15 and 16.
- **22. Asking a program to finish.** Decided (plan author, 2026-12-10): a block may declare `finish` with a signal and a `grace_ms`. At the end of its input the program gets the signal and the whole `grace_ms`; on a stop it gets the signal and at most 2 s, inside the node's stop bound, and is then killed. Not "pictures only from a run that reaches its timeout" alone, because SatDump ignores the end of its input, so without the signal a replay of a recording (`capture_decode`, and the row's own check) would give pictures only if the caller worked out a timeout shorter than the recording. And not a longer wait on a stop, because that changes what a stop means for the whole node, which is the operator's question A. The cost of the middle course is known and written down: an APT job and a short Meteor run keep their pictures on a stop, and a Meteor pass does not. General: any program that completes its output on a signal. Adds Task 25b; moves Tasks 16 and 29.
- **23. The 72k and 80k pipelines.** Decided (plan author, 2026-12-10): one row, and no new `fields` form. Because `fields` already takes a list of pointers tried in order (`FieldPath::First`), which reads `deframer_lock` from `ccsds_conv_concat_decoder` or from `meteor_lrpt_decoder`, whichever the pipeline has; a second row would repeat the first but for one argument, which is what an option is for (decision 3 made two SSTV rows for a different reason: there the demodulator differs). The option's 80k value ships only if that pipeline is seen to decode (Task 29 Step 1), by decision 19's rule: the trial ran it on noise only. Moves Tasks 28 and 29.
- **24. The row's status fields.** Decided (plan author, 2026-12-10): `lock` is `deframer_lock`; `viterbi_lock` is not mapped, since it reads 1 on garbage; there is no `frames`, since SatDump reports none and a file's size is not a status field (a mechanism to read one would serve this program only). The first value of a field named in `status.events` makes an event, so a job's events begin with `lock: false` and the operator sees the poll working. A response in which no declared field resolves is noted, because SatDump says nothing when its port is taken. Moves Tasks 28 and 29, and UAT 56.5, which Task 29 rewrites.
- **25. The host's radios.** Decided (plan author, 2026-12-10): a block may carry a launcher (`launch`, Task 28b), a shell script among its `files` that the node runs in the run's own working directory and that ends by `exec`ing the program; SatDump's makes the `plugins/` directory of links. Not the `files` mechanism: the links are a list that depends on the host (which plugins, under which prefix), and a form that globbed a host directory into links with exceptions would be a field for SatDump alone. Not a wrapper the operator installs: ruling 4. Not `programs: ["sh"]` with the script as an argument, which a row can already write: the row would then read `ready` on a host with no SatDump, and its version, its install pointer and its failure texts would be the shell's. The launcher's body takes no placeholder, so it adds no way for a value to become shell text, and a row could already name any program, so it adds no exposure. **A SatDump row that opens a radio does not land** (the lease decides the band, and no program owns a radio). The operator may overturn this in favour of an installed wrapper; Tasks 28b and 29 would move.
- **26. The SatDump fixtures are synthesised.** Decided (plan author, 2026-12-10): the rows' fixtures are made by scripts from the trial's generators, not fetched recordings. Because the repository's rule prefers a synthesised fixture; the trial already decoded both pipelines from generated signals; and a script that fetches somebody's recording depends on a server and on that recording's licence. So (b) is within reach on any host with SatDump, and neither row needs the unverified standing. What a generated signal does not prove (a real downlink's fading and Doppler) is UAT 56.5's field check. Moves Task 29.
- **27. `timeout_s` defaults to 900.** Decided (plan author, 2026-12-10): 15 minutes, longer than any pass of a low orbit, with a range of 10 to 3600. Because a block's arguments are a fixed list, so the option cannot be left out to mean no limit; and because a job on this row that never ended would never write a picture. The how-to says the job ends by itself. Moves Task 29.
