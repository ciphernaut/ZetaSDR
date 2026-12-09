# Intercept's coverage: Implementation Plan (plan 56)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An operator who knows iNTERCEPT finds its signal types here as mode rows and handler files: four more handlers for modes the node already decodes, ten new rows, and the seven mechanisms those need.

**Architecture:** Almost all of it is data (`handlers/*.json`, `modes/*.json`) run by the existing `external_decode` stage. The program block (`ProgramBlock`, `crates/zeta-core/src/modes/row.rs`) gains `options`, `files`, `status` and `artefacts`, its input gains `gain` and `via: rtl_tcp`, and its `demod` gains `am`, `usb` and `lsb`. A new artefact store mirrors the packet store (`packets.rs`) with two operations and one route. `rides` gains a `packet` stream, read by in-process packet-rider parsers in `zeta-ext`. Intercept's four Python decoders run in `intercept-rx`, a program in a repository of its own.

**Tech Stack:** Rust 1.97 (zeta-core, zeta-ext, zeta-dsp, zeta, zeta-ws, zeta-mcp, zeta-agent), the plain-JS page (`crates/zeta-ui/web`) and its Playwright scenarios, Python fakes for program tests (`crates/zeta-ext/tests/fake_*.py`), Python with `uv` for the out-of-repo `intercept-rx`.

**Spec:** `docs/superpowers/specs/2026-12-07-intercept-coverage-design.md`. Every task reads the spec section it names. The operator's eight rulings at its top are fixed; "Open questions" at the end of this plan lists what still needs a ruling.

**Phases:** six, numbered 56.1 to 56.6. Each lands on its own, in order: a phase's mechanisms come before the rows that use them, and no phase needs a later one. A phase ends with `scripts/gates.sh`, its `UAT.md` checks drafted as open, and its `TODO.md` line updated.

| Phase | Mechanisms | Rows and handlers |
|---|---|---|
| 56.1 | 3 program files, the `kiss_frames` parser | `multimon.json`, `direwolf.json`, `ais_catcher.json` |
| 56.2 | 1 row options, 2 demodulators | `acarsdec.json`; `intercept-rx` 0.1.0 with `dsc_decode`, `morse_decode` |
| 56.3 | 6 the artefact store, its operations, route and page | `sstv_decode`, `wefax_decode` (`intercept-rx` 0.2.0) |
| 56.4 | 4 input gain, IQ served as rtl_tcp | `ism_decode`, `meters_decode` |
| 56.5 | 5 the status poll, a run's time limit | `lrpt_decode`, `apt_decode` |
| 56.6 | 7 rows that ride packets | `remote_id_decode`; the LoRa spike; `meshtastic_decode` if it passes |

**Models per task:** the mechanism tasks (1, 2, 6, 7, 10 to 12, 15, 16, 18, 20, 21) change validation, launch and persistence and need a strong model. The row, handler-file and docs tasks have complete briefs and suit a mid-tier model, except where a program's behaviour must first be found by running it (Tasks 4, 8, 9, 17, 19, 23).

## Global Constraints

- One operation set: every new verb or field is in `crates/zeta-core/src/ops.rs` and applied by `Node::apply`; transports only translate.
- A node with no new handler file installed and no new row started behaves exactly as before. Every existing test passes unchanged except the pinned operation counts in Task 11.
- **A mechanism is general.** Each block field is specified for a class of program. If a field would serve one program only, it goes in that program's arguments or a wrapper (spec, Anti-goals).
- **The lease decides the band.** No program owns a radio; the rtl_tcp bridge ignores a client's tuning (spec, mechanism 4).
- **No intercept code, and no GPL code, enters this repository.** `intercept-rx`, rtl_433, rtlamr, SatDump, multimon-ng, acarsdec, AIS-catcher and direwolf are operator-installed programs. A missing one makes its row or handler `unavailable` with its reason; probing never runs a program beyond its `version` block.
- **Rulings 7 and 8:** `ism_decode`, `meters_decode`, `dsc_decode` and `meshtastic_decode` carry `access: restricted`. A restricted row's artefacts are not stored, as its packets are not. Mesh is decoded off the air. The node never guesses a key.
- **A label only from a decoder.** No row reports a device, a drone make or a network from energy alone.
- Spelling: `artefact`, never `artifact`, in identifiers, operations, routes and prose. The glossary (`docs/reference/glossary.md`) gains the term in Task 13; the page and the docs say "packet file" for a packet capture, as `docs/style.md` does.
- Generated files are never edited by hand: `OPERATING.md`, `skills/zetasdr/SKILL.md`, `docs/reference/modes.md`, `docs/reference/errors.md`. Prose goes in `crates/zeta/src/operating_guide.rs` or `docs/agents/field-craft.md`; regenerate in every phase that adds a row, an operation or a field.
- Embedded handler files are listed in `EMBEDDED_HANDLERS` (`crates/zeta-core/src/modes/mod.rs:449`); its array length moves with each new file.
- Fixtures: synthesised or made by a script. A capture of somebody's traffic off the air never goes into git. A fixture over about 1 MB lives under `$ZETA_FIXTURES_DIR` with the script that makes or fetches it, and its test prints a skip line when it is absent.
- Program tests are hermetic: a Python fake beside `crates/zeta-ext/tests/fake_lines.py` stands in for each real program. The real program is exercised by `zeta modes check [--handler <id>]`, which is a UAT step, since CI has none of them installed.
- Public repository: roles, not host names ("the field host", `field-host`); no observed traffic, MMSI, pager text, meter id or mesh node id from the air in a tracked file. The demo station is Brisbane Airport. `scripts/public-check.sh` and `scripts/check-doc-links.sh` clean before each phase lands.
- Tests: per task, only its own tests and their neighbours. `scripts/gates.sh` at the end of a phase, with `--ui` naming the scenarios the phase touches. `ZETA_FULL_GATES=1 scripts/gates.sh --full` once, after 56.6. Use a private `CARGO_TARGET_DIR`. A test reading asynchronous state polls with the suite's `until` helper.
- Commit messages follow the repository's form, `<Area>: <what changed>`: `Handlers:`, `Modes:`, `Artefacts:`, `External:`, `Docs:`.

## Where the spec and the code differ

Checked against `origin/main` at `5f336ed3`. The plan follows the code; each item says how.

1. **IQ is not always `cu8`.** A program's IQ is written in the block's own format: `cu8`, `cs8`, `cs16` or `cf32` (`Converter`, `crates/zeta-ext/src/external.rs:1508`). No IQ row uses `cu8` today. The true part is that the scaling is fixed. So `input.gain` (Task 15) applies to every format, and a row picks the widest format its program takes: `cu8` only where the program takes nothing else (the rtl_tcp bridge always).
2. **A program block gives more than text lines.** It may also give packets (`packets`, parsers `pcap` and `beast`) and a transport stream (`transport`). The spec's later sentence about handler outputs is right.
3. **The per-run directory exists only for `input.via: fifo`** (`run_subdir`, `external.rs:1183`), not for each program stage. Task 1 makes it for any block that declares `files` or `artefacts`, or uses `$out_dir`.
4. **A handler file has no `outputs` key.** Outputs are derived by `ProgramBlock::outputs()` (`row.rs:814`) from the block's `packets` and `transport`. "A handler's `outputs` gain `artefact`" becomes: `StreamKind` gains `Artefact`, and `outputs()` adds it when the block declares `artefacts` (Task 11).
5. **acarsdec needs an AM demodulator.** ACARS is MSK on an AM carrier, and the oracle test (`crates/zeta-dsp/src/acars.rs:657`) feeds acarsdec demodulated audio (`s16`, 48 kHz, `--sndfile`). The only `demod.kind` is `nbfm`. So `acarsdec.json` cannot land in the spec's step 1; it moves to 56.2, after `am`.
6. **`rides` cannot hold what mechanism 7 needs yet.** `Rides.with` takes built-in demodulator kinds only (`DEMOD_KINDS`, `row.rs:474`), `RideStream` is `Iq` or a reserved `Audio`, and `validate_rides` (`row.rs:1794`) refuses every row but a graph row with one `iq` root. Task 21 widens all three.
7. **The parents of the packet riders have no decoder of their own.** `wifi_decode`, `ble_decode` and `lorawan_decode` are `decoder: null` rows that only OnAir runs (plan 47). So `remote_id_decode` and `meshtastic_decode` work only on a node with `onair-rx` installed, and their fixtures are pcap files, not IQ.
8. **A job start already has a `sideband` field** (`Op::JobStart`, `ops.rs:246`), which `ssb_demod` reads. The spec's `$opt.demod` with `usb` and `lsb` overlaps it. The plan builds the spec's form; the overlap is open question 3.
9. **"TODO.md asks three times"** for the stored-file path: the quoted words appear once (the SatDump section). Two other lines point at the same path (the image-row line of that section and the Wireshark section). No change to the plan.
10. **The multimon parser already reads POCSAG lines** (`crates/zeta-ext/src/parsers/multimon.rs`), and `flex_decode` already feeds multimon-ng `s16` at 22050 Hz through `nbfm`. `multimon.json` is data only.
11. **OnAir already serves the four Part A modes** (`pocsag_decode`, `acars_decode`, `ais_decode`, `aprs_decode` in `handlers/onair.json`). Each new file is a third handler of its mode, so the ranking's order among handlers that give less (`modes/policy.rs`, `pick`; a known gap in `TODO.md`, plan 46) can now arise on a stock node.
12. **Plan numbering.** The spec makes each step "a plan of its own". This file holds them as phases 56.1 to 56.6 of one plan (open question 1).

## Review Focus

1. **A program that never connects, or connects twice, to the rtl_tcp bridge.** The job fails with a reason after a bound, not a hang; a second client is refused; the port is closed when the job ends. (Task 16.)
2. **A client retunes the bridge.** A frequency or rate command that differs from the job's is logged once, ignored, and the stream is unchanged. (Task 16.)
3. **A file a program is still writing.** It is not moved until it is unchanged for the settle time; a symbolic link, a name outside the patterns and a file over the cap are never moved; the last sweep runs before the per-run directory is dropped, also when the program is killed. (Task 10.)
4. **The artefact route.** `GET /artefacts/<id>.<ext>` resolves from the record only: a path, `..`, a wrong extension and an unknown id are 404, and no restricted row's file exists to serve. (Task 12.)
5. **An option the row does not allow.** Refused before any lease is taken or program started, naming the option and what is allowed; a resumed, restarted or recovered job runs with the options it was started with. (Task 6.)
6. **A program file's body.** Placeholders are substituted; an option value cannot break out of the file's syntax or name a path (values are from the row's own list or a number range, never free text). (Tasks 1 and 6.)
7. **A packet rider whose parent ends, or is retuned.** The rider ends with its parent and says why; it starts no parent; a restricted rider's events carry `access`. (Task 21.)
8. **A mesh frame with no key held.** One event with the header only; no key is tried that the operator did not list, beyond the published default. Keys never reach `ops.log`, an event or `job_context`. (Task 24.)
9. **One-shot commands.** With `serve.lock` held, the artefact store opens read-only, as the packet store does. (Task 10.)

---

## Phase 56.1: program files, and three handlers

Spec: "Seven mechanisms" 3, "Part A".

### Task 1: Program files, `$out_dir` and the per-run directory

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock`, `PROGRAM_PLACEHOLDERS` near line 1235, `validate_program` near line 2044)
- Modify: `crates/zeta-core/src/modes/handler_file.rs` (`EntryFields` line 72, `program_block()` line 129)
- Modify: `crates/zeta-ext/src/external.rs` (`run_row` line 377, `substitute` line 738, `run_subdir` line 1183)
- Test: `crates/zeta-core/tests/modes.rs`, `crates/zeta-ext/tests/external.rs`, a new fake `crates/zeta-ext/tests/fake_files.py`

**Interfaces:**
- Produces: `ProgramBlock.files: Vec<ProgramFile { name, body }>`; placeholders `$file.<name>` and `$out_dir` in `args`; in a file's `body`, every placeholder `args` takes. `name` matches `^[a-z0-9][a-z0-9_.-]*$`. The files are written mode 0600 into the per-run directory (0700) before the program starts; `$out_dir` is `<run>/out`.
- The per-run directory is made when the block has `files`, `artefacts` (Task 10), `$out_dir` or `via: fifo`, and is dropped when `run_row` returns.

- [ ] **Step 1:** Failing validation tests in `crates/zeta-core/tests/modes.rs`: a block with `files` parses; `$file.x` with no file `x` is refused; two files of one name are refused; a name with `/` is refused; a body with an unknown placeholder is refused; a handler entry takes `files` too.
- [ ] **Step 2:** Failing stage test in `crates/zeta-ext/tests/external.rs`: `fake_files.py` prints, as JSON lines, the text of the file named by its first argument and whether `$out_dir` exists and is writable; assert the substituted body (`$center_hz`, `$port`), the modes 0600 and 0700, and that the directory is gone after the stage ends.
- [ ] **Step 3:** Run both; expect FAIL (`unknown field files`).
- [ ] **Step 4:** Implement. Keep the fifo path's behaviour byte for byte.
- [ ] **Step 5:** Run `cargo test -p zeta-core --test modes` and `cargo test -p zeta-ext --test external`; expect PASS.
- [ ] **Step 6:** Commit (`External: a program block may declare files, written into its run directory`).

### Task 2: The `kiss_frames` parser, and `direwolf.json`

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`Parser`, near line 1086)
- Create: `crates/zeta-ext/src/parsers/kiss_frames.rs`; modify `crates/zeta-ext/src/parsers/mod.rs` and the output reader in `external.rs` (today line-based)
- Create: `handlers/direwolf.json`; modify `crates/zeta-core/src/modes/mod.rs` (`EMBEDDED_HANDLERS`)
- Test: `crates/zeta-ext/tests/external.rs` with a new fake `fake_kiss.py`; `crates/zeta-core/tests/modes.rs`

**Interfaces:**
- Produces: `Parser::KissFrames`, valid only with `output.via: tcp`. It reads binary KISS (FEND `0xC0`, FESC escapes, the port and command byte) from the socket and gives each data frame to the code the text `kiss` parser uses for an AX.25 frame, so both give the same event. The text `kiss` parser is unchanged.
- `handlers/direwolf.json`: mode `aprs_decode`; audio `s16` 22050 on stdin through `nbfm`; `files` holds `direwolf.conf` (`ADEVICE stdin null`, `KISSPORT $port`, `AGWPORT 0`, one channel `MODEM 1200`); `output` `tcp` on `$port`, parser `kiss_frames`; a `version` block.

- [ ] **Step 1:** Failing unit tests in `kiss_frames.rs`: one frame; two frames in one read; a frame split across reads; escaped `0xC0` and `0xDB` in the payload; a non-data command byte is skipped; garbage before the first FEND is dropped.
- [ ] **Step 2:** Failing stage test: `fake_kiss.py` binds `$port` and writes two KISS frames holding synthesised AX.25 (the callsigns the APRS row's own tests use); assert two `aprs` events with the row's subject key.
- [ ] **Step 3:** Implement the parser and the binary read path. `kiss_frames` on `stdout` is refused by `validate_program`.
- [ ] **Step 4:** Write `handlers/direwolf.json`; add it to `EMBEDDED_HANDLERS`; a test in `crates/zeta-core/tests/modes.rs` that every embedded handler file validates against its rows (extend the one that loads `onair.json`).
- [ ] **Step 5:** With direwolf installed on the build host: `cargo run -q -p zeta -- modes check aprs_decode --handler direwolf`; record the version and the arguments that worked in the commit message. Without it, say so in the commit and leave it to UAT 56.1.2.
- [ ] **Step 6:** Commit (`Handlers: direwolf for APRS, over a binary KISS parser`).

### Task 3: `multimon.json` for POCSAG

**Files:**
- Create: `handlers/multimon.json`; modify `EMBEDDED_HANDLERS`
- Test: `crates/zeta-core/tests/modes.rs`; `crates/zeta-ext/tests/external.rs` (`fake_lines.py` with recorded-form lines)

- [ ] **Step 1:** Failing test: `fake_lines.py` prints one `POCSAG1200: Address: ... Function: ... Alpha: ...` line with made-up content; through the handler entry the event has the row's `address`, `function`, `baud`, `kind` and `text`.
- [ ] **Step 2:** Write the file: programs `multimon-ng`; args `-t raw -a POCSAG512 -a POCSAG1200 -a POCSAG2400 -f alpha -q -`; audio `s16` 22050 through `nbfm` with the deviation `flex_decode` uses unless the POCSAG row's own differs; parser `multimon`; `fields` mapping the row's subject key.
- [ ] **Step 3:** `modes check pocsag_decode --handler multimon` on the build host (multimon-ng is the `flex_decode` row's program, so it is likely installed).
- [ ] **Step 4:** Commit (`Handlers: multimon-ng for POCSAG`).

### Task 4: `ais_catcher.json`

Spec: Part A, the AIS-catcher bullet; "Left to the builder".

**Files:**
- Create: `handlers/ais_catcher.json`; modify `EMBEDDED_HANDLERS`
- Test: as Task 3, with NMEA lines of a synthesised vessel

- [ ] **Step 1:** Find by running AIS-catcher: its arguments for raw IQ on stdin, the formats it takes (prefer `cs16` over `cu8`), the lowest rate it accepts, and whether it decodes one channel from a 25 kHz band centred on that channel. Write what was found in the task's commit message.
- [ ] **Step 2:** If one channel per job works: write the entry (parser `nmea`), test it, run `modes check ais_decode --handler ais_catcher`.
- [ ] **Step 3:** If it does not: **stop and report.** The spec's fallback (a handler entry's optional `band`, an eighth mechanism) is taken only with the operator's word (open question 4). Land 56.1 without this file.
- [ ] **Step 4:** Commit (`Handlers: AIS-catcher for AIS`).

### Task 5: Docs and gates for 56.1

**Files:**
- Modify: `docs/how-to/run-a-second-decoder.md` (what each new handler gives beside the row's own), `docs/reference/licensing.md` (the external programs table: direwolf, AIS-catcher), `NOTICE` ("External programs"), `handlers/README.md` (`files`, `kiss_frames`), `CHANGELOG.md`, `UAT.md`, `TODO.md`
- Regenerate: `OPERATING.md`, `skills/zetasdr/SKILL.md`, `docs/reference/modes.md`

- [ ] **Step 1:** Write the pages per `docs/style.md`.
- [ ] **Step 2:** Regenerate; `scripts/gates.sh`; expect clean.
- [ ] **Step 3:** Commit.

---

## Phase 56.2: row options, demodulators, acarsdec, DSC and Morse

Spec: mechanisms 1 and 2; Part A (acarsdec); Part B (`dsc_decode`, `morse_decode`); "`intercept-rx`".

### Task 6: Row options

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock.options`, validation, `$opt.<name>`), `crates/zeta-core/src/modes/handler_file.rs`
- Modify: `crates/zeta-core/src/ops.rs` (`Op::JobStart` line 231 gains `options`; the mode expansion; `HANDLER_FIELDS`' neighbours that copy start fields to sets, plans, `capture_decode` and `job_restart`)
- Modify: `crates/zeta-core/src/job.rs` (`JobRecord` line 35 gains `options`, serde default empty), `node/launch.rs`, `node/persist.rs`, `node/recover.rs`
- Modify: `crates/zeta-ext/src/external.rs` (`substitute`), `crates/zeta/src/cli.rs` (`job start --option name=value`), `crates/zeta/src/operating_guide.rs`
- Test: `crates/zeta-core/tests/modes.rs`, `crates/zeta-core/tests/jobs.rs`, `crates/zeta-core/tests/resume.rs`, `crates/zeta-core/tests/restart.rs`

**Interfaces:**
- Produces: `options: { "<name>": { "default": <v>, "values": [..] } | { "default": <n>, "min": <n>, "max": <n> } }` on a program block or handler entry. `job_start.options: { "<name>": <v> }`, nullable and optional as `needs` is. `$opt.<name>` in `args`, in a `files` body, and as a whole string value of the block fields that name it (`demod.kind` in Task 7).
- Refusals, before any lease: an unknown option, a value outside `values` or the range, and `options` on a kind whose chosen handler declares none: `invalid` naming the option and what is allowed.
- `modes_show` lists each handler's options. `JobRecord.options` holds the resolved values (defaults filled in), so every relaunch reads the record, not the row's current defaults.

- [ ] **Step 1:** Failing validation tests: both option forms parse; a default outside its own values is refused; `$opt.x` with no option `x` is refused; an option name must match `^[a-z][a-z0-9_]*$`; a string value's characters are limited to `[A-Za-z0-9_.+-]`.
- [ ] **Step 2:** Failing node tests in `jobs.rs`: a start with a good option runs the fake with the substituted argument; a bad value is refused and no lease is held (poll `source_list`); a start with no `options` uses the defaults; the record shows the resolved values.
- [ ] **Step 3:** Failing `resume.rs` and `restart.rs` tests: a job started with an option resumes, and restarts, with it after the row's default is changed on disk.
- [ ] **Step 4:** Implement. `Op::JobStart`'s schema test and the transports' field lists follow the pattern `needs` set in plan 42.
- [ ] **Step 5:** Run the four test files; expect PASS. Regenerate the guides.
- [ ] **Step 6:** Commit (`Modes: a program block declares options a job start may set`).

### Task 7: `am`, `usb` and `lsb` for a program's audio

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`Demod`, near line 905), `crates/zeta-core/src/modes/template.rs` (`demod_node`, line 369)
- Test: `crates/zeta-core/tests/modes.rs`, `crates/zeta-ext/tests/external.rs`

**Interfaces:**
- Produces: `demod.kind` `am { audio_rate_hz, audio_bandwidth_hz }`, `usb` and `lsb { audio_rate_hz, audio_bandwidth_hz }` beside `nbfm`, expanded to the `am_demod` and `ssb_demod` stages the built-in rows use, squelch off. `usb` and `lsb` take the job's centre as the suppressed carrier. `"kind": "$opt.demod"` is allowed when the block declares an option `demod` whose `values` are all demodulator kinds; the other demod fields are then the union the kinds need.
- This closes TODO.md's "Core gap" line under the HF data modems.

- [ ] **Step 1:** Failing template tests: each kind expands to its stage with the block's parameters; `$opt.demod` with a value outside the kinds is refused at row validation.
- [ ] **Step 2:** Failing stage test: a synthesised AM tone and a synthesised USB tone (`zeta_dsp::synth`) each reach `fake_lines.py` in its audio-measuring mode as a tone at the expected audio frequency; LSB mirrors it.
- [ ] **Step 3:** Implement; run; expect PASS.
- [ ] **Step 4:** Commit (`Modes: am, usb and lsb demodulators for a program's audio`).

### Task 8: `acarsdec.json`

**Files:**
- Create: `handlers/acarsdec.json`; modify `EMBEDDED_HANDLERS`
- Test: as Task 3, with one recorded-form JSON line of made-up content

- [ ] **Step 1:** Wait for the ruling on the lineage (open question 2), or take the lineage installed on the field host and say which in the commit. The oracle test's command (`-m 4 --sndfile file=/dev/stdin,subtype=2,endian=little`) is the f00b4r0 fork's form.
- [ ] **Step 2:** Write the entry: audio `s16` 48000 through `am`; JSON output on stdout (`json_lines`); `fields` for the row's subject key and schema; libacars' decoded fields under `extra`; a `version` block that admits that lineage only.
- [ ] **Step 3:** `modes check acars_decode --handler acarsdec`; commit (`Handlers: acarsdec for ACARS`).

### Task 9: `intercept-rx` 0.1.0, `dsc_decode` and `morse_decode`

Spec: "`intercept-rx` (0.1.0)", Risks (the licence sentence, the wrapper's weight).

**Files (the `intercept-rx` repository, outside this one):**
- `intercept_rx/__main__.py`, `intercept_rx/dsc.py`, `intercept_rx/morse.py`, the stub `utils/` package, the copied decoder modules, `pyproject.toml` (numpy, scipy, Pillow for `uv`), `UPSTREAM.md`, `NOTICE`, `LICENSE`, `test/`
**Files (this repository):**
- Create: `handlers/intercept.json`, `modes/dsc_decode.json`, `modes/morse_decode.json`, `modes/fixtures/make-dsc-test.py`, `modes/fixtures/make-morse-test.py` and the fixtures they write
- Modify: `EMBEDDED_HANDLERS`; the embedded rows' list beside it
- Test: `crates/zeta-core/tests/modes.rs`; `crates/zeta-ext/tests/external.rs` with `fake_lines.py`

- [ ] **Step 1: The licence, before any copy.** Compare intercept's `LICENSE` at the pinned commit with the canonical Apache-2.0 text and write the result, with the odd sentence quoted, into `UPSTREAM.md`. If the sentence restricts copying or use, **stop and report** (open question 5).
- [ ] **Step 2:** Wait for the operator's word on where `intercept-rx` is published (open question 5). Until then build it in a local repository, as `onair-rx` 0.5.1 was.
- [ ] **Step 3:** `intercept-rx --version` prints `intercept-rx 0.1.0`; `--mode dsc --rate 48000` and `--mode morse --rate 22050` read `s16` mono on stdin and print one JSON object per line. The stub `utils` loads none of intercept's web, database or process code: a test imports each decoder with `sys.modules` checked for `flask` and `sqlite3`. DSC telecommands are mapped in the wrapper. Morse gives one line per run of text between long gaps, with speed, tone and SNR.
- [ ] **Step 4:** The fixture scripts synthesise a DSC call (a made-up MMSI in the 000 test range, a position at the demo station) and a Morse text, as IQ in SigMF under 1 MB each. `intercept-rx`'s own tests decode the same audio without the node.
- [ ] **Step 5:** The rows, each `"decoder": null` with a `fixture` test: `dsc_decode` (156.525 MHz, `nbfm`, `access: restricted`, subject the caller's MMSI, a position for the map) and `morse_decode` (`usb`, open, no fixed centre). Each lists its `catalogue` ids from `crates/zeta-dsp/data/signals.json`.
- [ ] **Step 6:** `handlers/intercept.json` with a `version` block (`min` `0.1.0`) and the two modes. Hermetic test with recorded-form lines; `modes check dsc_decode` and `modes check morse_decode` with `intercept-rx` installed.
- [ ] **Step 7:** Measure the cost as OnAir's was (CPU seconds per second of input, start-up time) and write it in `docs/how-to/run-a-second-decoder.md`.
- [ ] **Step 8:** Commit in each repository. Docs, regeneration and gates as Task 5: `docs/reference/licensing.md` and `NOTICE` gain the pointer to `intercept-rx`; a how-to `docs/how-to/decode-with-intercepts-decoders.md` is started here and grows in 56.3.

---

## Phase 56.3: stored files, SSTV and WeFax

Spec: mechanism 6; Part B (`sstv_decode`, `wefax_decode`).

### Task 10: The artefact store and the sweep

**Files:**
- Create: `crates/zeta-core/src/artefacts.rs` (modelled on `packets.rs`: `ARTEFACTS_DIR = "artefacts"`, `index.json`, `ArtefactStore::open` and `open_read_only`, the policy with its own byte budget and the burst store's `keep_days`)
- Modify: `crates/zeta-core/src/lib.rs`, `crates/zeta-core/src/node/mod.rs` (the open, beside the packet store's near line 2188), `crates/zeta/src/cli.rs` (`--artefacts-keep-bytes`, beside the packet flag), `crates/zeta/src/node_setup.rs`
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock.artefacts { patterns, settle_ms, max_bytes }`), `handler_file.rs`, `crates/zeta-ext/src/external.rs` (the sweep task)
- Test: unit tests in `artefacts.rs`; `crates/zeta-ext/tests/external.rs` with a new fake `fake_artefacts.py`; `crates/zeta-core/tests/jobs.rs`

**Interfaces:**
- Produces: `ArtefactRecord { id, job, mode, handler, time, center_hz, file, media_type, bytes, access }`. Media types by extension: `png`, `jpg`/`jpeg`, `json`, `cbor`; any other extension is not stored.
- The stage hands a settled file to the store through a sink trait `zeta-ext` defines and `zeta-core` implements, as the packet path does; `zeta-ext` does not depend on the store.
- Each stored file makes one event on the job with `artefact` (the id) and `file`; when a program's own line names a file under `$out_dir` (a `file` field), that event waits for the store and carries the id instead. Both are envelope keys.
- A restricted row's block may not declare `artefacts` (row validation), so no such file is stored.

- [ ] **Step 1:** Failing store tests: add, list, delete; the budget evicts the oldest; `keep_days` evicts; the read-only open refuses writes; an index entry whose file is gone is dropped at open.
- [ ] **Step 2:** Failing sweep tests with `fake_artefacts.py` (it writes a PNG slowly, a link, a `.txt`, an oversized file, then names the PNG on a line and exits): the PNG is stored only after it settles, the event carries the id, the others are not stored and are noted once in the job's context, and a file written just before exit is taken by the last sweep. A second test kills the program and still finds the settled file.
- [ ] **Step 3:** Implement. Decide and write down the defaults the spec leaves: the budget, `settle_ms` and `max_bytes` (suggested: 1 GiB, 2000 ms, 64 MiB).
- [ ] **Step 4:** Run; expect PASS. Commit (`Artefacts: a store for the files a program writes`).

### Task 11: `artefacts_list`, `artefacts_delete` and the output kind

**Files:**
- Modify: `crates/zeta-core/src/ops.rs` (`Op::ArtefactsList {}`, `Op::ArtefactsDelete { artefact }` beside `PacketsList` line 757; the names near 4995; `Op::read_only()` near 5041; the dispatch near 7215)
- Modify: `crates/zeta-core/src/types.rs` (`StreamKind::Artefact`, wire name `artefact`), `crates/zeta-core/src/modes/row.rs` (`outputs()`, line 814), `crates/zeta-core/src/modes/policy.rs` (`kind_name`, line 252)
- Modify: `crates/zeta-agent/src/agent.rs` (line 70: `artefacts_delete` joins the `delete_captures` allowance), `crates/zeta/src/cli.rs` (`zeta artefacts list|delete`), `crates/zeta/src/operating_guide.rs`
- Modify the pinned counts, 64 to 66: `crates/zeta/tests/operating_guide.rs:24`, `crates/zeta-core/tests/ops.rs:574`; the guide needle test at `operating_guide.rs:278`
- Test: `crates/zeta-core/tests/ops.rs`, `crates/zeta-core/tests/capture_ops.rs`' neighbour for the new ops, `crates/zeta-agent/tests/agent.rs` (near line 1032), `crates/zeta-core/tests/choice_policy.rs`

- [ ] **Step 1:** Failing tests: the two ops list and delete; a delete of an unknown id is `not_found`; a one-shot command against a served state directory lists and cannot delete; the agent's delete needs the allowance; a start with `needs: ["artefact"]` passes over a handler without it and names it (`outputs no artefact`); a named handler without it is refused.
- [ ] **Step 2:** Implement; bump the counts; regenerate the guides.
- [ ] **Step 3:** Run the listed tests; expect PASS. Commit (`Artefacts: list and delete operations, and artefact as an output kind`).

### Task 12: `GET /artefacts/<id>.<ext>`

**Files:**
- Create: `crates/zeta-ws/src/artefacts.rs`; modify `crates/zeta-ws/src/http.rs` (the route, beside `/captures/{file}` at line 374)
- Modify: `crates/zeta-mcp` and `crates/zeta-client` only where they list routes or tools by hand
- Test: the `zeta-ws` test file that covers `/captures`

- [ ] **Step 1:** Failing tests: a stored PNG is served with `image/png` and its length; the bearer is required as for `/captures`; an unknown id, a wrong extension, `..`, an encoded slash and a record marked restricted (written by hand into the index) are each 404.
- [ ] **Step 2:** Implement, resolving from the record only. Run; expect PASS. Commit.

### Task 13: The page

**Files:**
- Modify: `crates/zeta-ui/web/explore.js` (rows `tr.artefact[data-id]` beside `tr.packet-capture`, the `artefacts_list` poll, the Blob download and the delete, as packet files have), `crates/zeta-ui/web/app.js` (the delete tools near line 1210), the job pane's module (its newest picture), the stylesheet
- Modify: `docs/reference/web-page.md`, `docs/reference/glossary.md` (artefact), `docs/reference/state-directory.md` (`artefacts/`), `docs/reference/transports.md` (the route)
- Test: `crates/zeta-ui/tests/e2e/ui.py`: `scenario_artefacts_are_listed_and_downloaded`, `scenario_a_jobs_pane_shows_its_newest_picture`

- [ ] **Step 1:** Write the two scenarios against a node whose row runs `fake_artefacts.py`: the Explore row with a thumbnail, the download's bytes, the delete, and the job pane's picture changing when a second file is stored. Run with `ZETA_UI_ONLY`; expect FAIL.
- [ ] **Step 2:** Implement. A thumbnail is the picture fetched with the bearer into a Blob URL, revoked when the row leaves.
- [ ] **Step 3:** Run both plus `scenario_packet_capture`; expect PASS. Commit.

### Task 14: `intercept-rx` 0.2.0, `sstv_decode` and `wefax_decode`

**Files:** as Task 9, plus `modes/sstv_decode.json`, `modes/wefax_decode.json`, `modes/fixtures/make-sstv-test.py`, `modes/fixtures/make-wefax-test.py`

- [ ] **Step 1:** In `intercept-rx`: `--mode sstv` and `--mode wefax` with `--out-dir`. Each prints a start line, progress lines at most once a second, and a final line naming the PNG (`file`). WeFax is driven through the decoder's line code and takes `--ioc 576|288` and `--lpm 120|60`. `--version` prints 0.2.0.
- [ ] **Step 2:** The fixture scripts encode a small test card (Robot 36 for SSTV; a short WeFax page with its start and phasing tones). A fixture over about 1 MB goes under `$ZETA_FIXTURES_DIR`.
- [ ] **Step 3:** The rows, `"decoder": null`, open: `sstv_decode` with option `demod` (`nbfm`, `usb`, `lsb`; audio 48000) and `wefax_decode` (`usb`, audio 22050, options `ioc` and `lpm`). Both declare `artefacts` for `*.png` and pass `--out-dir $out_dir`.
- [ ] **Step 4:** `handlers/intercept.json` gains the two modes and its `min` moves to `0.2.0`. `modes check` on both: the check's `expect` reads the final event's `artefact` as present.
- [ ] **Step 5:** Docs (the how-to started in Task 9, `CHANGELOG.md`, `UAT.md`, `TODO.md`), regeneration, `scripts/gates.sh --ui artefacts_are_listed_and_downloaded,a_jobs_pane_shows_its_newest_picture,packet_capture`. Commit.

---

## Phase 56.4: input gain, the rtl_tcp bridge, ISM and meters

Spec: mechanism 4; Part B (`ism_decode`, `meters_decode`). The ISM draft is `docs/superpowers/specs/2026-11-04-ism-remotes-design.md`; this spec replaces it.

### Task 15: `input.gain`

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramInput`, line 917), `crates/zeta-ext/src/external.rs` (`Converter`, lines 1508 to 1572)
- Test: unit tests beside `Converter`; `crates/zeta-ext/tests/external.rs`

**Interfaces:**
- Produces: `input.gain`: `{"agc": {"target_dbfs", "attack_ms", "release_ms"}}` or `{"db": N}`, applied before the conversion to any sample format, IQ or audio. The job's context gains `external.gain` with the gain in force in dB and a count of clipped samples, updated at most once a second.

- [ ] **Step 1:** Failing unit tests: a fixed gain scales and clips; the AGC brings a tone at -60 dBFS to within 1 dB of its target inside five attack times and releases after the tone ends; with no `gain` the output bytes are those of today (a golden test on each format).
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`External: a gain block before a program's sample conversion`).

### Task 16: IQ served as rtl_tcp

**Files:**
- Create: `crates/zeta-ext/src/external/rtl_tcp.rs`
- Modify: `crates/zeta-core/src/modes/row.rs` (`InputVia::RtlTcp`, the placeholder `$iq_port`), `crates/zeta-ext/src/external.rs` (`run_row`)
- Test: unit tests in `rtl_tcp.rs`; `crates/zeta-ext/tests/external.rs` with a new fake `fake_rtl_client.py`

**Interfaces:**
- Produces: `input.via: "rtl_tcp"`, valid only with `stream: iq` and `format: cu8`. The node listens on a free loopback port (`$iq_port`) before the program starts, sends the 12-byte greeting (`RTL0`, a tuner type, a gain count), then `cu8` IQ at `input.rate_hz`. One client. The listener closes with the job.
- A set-frequency or set-rate command that differs from the job's is logged once per kind and noted in the job's context (`external.rtl_tcp.ignored`); every other command is read and dropped.
- A program that has not connected within the bound (10 s) fails the job with `the program never connected to its IQ port`.

- [ ] **Step 1:** Failing tests: the greeting's bytes; the fake client receives a known ramp; its retune is ignored and noted once; a second client is refused; no client fails the job with the reason; a client that disconnects ends the job as a program exit does.
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`External: a job's band served to a program as rtl_tcp`).

### Task 17: `ism_decode` and `meters_decode`

**Files:**
- Create: `modes/ism_decode.json`, `modes/meters_decode.json`, `modes/fixtures/make-ism-test.py`, `modes/fixtures/make-meters-test.py`
- Test: `crates/zeta-core/tests/modes.rs`; hermetic line tests with `fake_lines.py` and `fake_rtl_client.py`

- [ ] **Step 1:** Find by running each program: rtl_433's arguments for IQ on stdin and the formats it takes (`-r` with a format prefix; prefer `cs16`), and rtlamr's against the bridge. Write them in the commit message.
- [ ] **Step 2:** `ism_decode`: rtl_433 as the row's own decoder, `-F json -M level`, `input.gain` the draft's AGC, centres 315, 433.92, 868 and 915 MHz, subject keyed by model and id, `access: restricted`. Its `test` is `synth` if `zeta_dsp::synth` can key a simple OOK sensor frame that rtl_433 decodes; else a fixture from the script.
- [ ] **Step 3:** `meters_decode`: `rtlamr -server=127.0.0.1:$iq_port -format=json -centerfreq=$center_hz` with option `msgtype`, `via: rtl_tcp`, `access: restricted`. (The spec's `$port` here is the bridge's `$iq_port`.) Its fixture is synthesised by the script with a made-up meter id.
- [ ] **Step 4:** `modes check` on both with the programs installed. Mark the ISM draft superseded in its first line, pointing at the spec.
- [ ] **Step 5:** Docs (a how-to `docs/how-to/decode-ism-sensors.md`, licensing table, `CHANGELOG.md`, `UAT.md`, `TODO.md`: the rtl_433 line of "Bug: the bits chain..." and the "spec draft" line point here), regeneration, gates. Commit.

---

## Phase 56.5: the status poll and the SatDump rows

Spec: mechanism 5; Part B (`lrpt_decode`, `apt_decode`); TODO.md "Feature: SatDump as an external decoder".

### Task 18: The status poll, and a run's time limit

**Files:**
- Create: `crates/zeta-ext/src/external/status.rs`
- Modify: `crates/zeta-core/src/modes/row.rs` (`ProgramBlock.status { via: http, port, path, interval_ms, fields, events }`, the placeholder `$status_port`), `crates/zeta-ext/src/external.rs`
- Test: `crates/zeta-ext/tests/external.rs` with a new fake `fake_status.py`

**Interfaces:**
- Produces: the node polls `http://127.0.0.1:$status_port<path>` every `interval_ms` (least 500), maps the JSON through `fields` (the `FieldPath` forms `output.fields` takes) into the job's context under `external.status`, and makes one event when a field named in `status.events` changes value. A failed poll is noted once and retried; it never fails the job. No redirect is followed and the body is capped (64 KiB).
- A run's time limit is not a new mechanism: a row passes `$opt.timeout_s` to its program, and the program's exit ends the job as any exit does. Check what state such a job is left in and whether it resumes at a restart; a job that ended by its own limit must not be relaunched. If it is, add a `done` reason to the record here and test it in `crates/zeta-core/tests/resume.rs`.

- [ ] **Step 1:** Failing tests: `fake_status.py` serves a JSON object whose `lock` flips after 1 s; the context shows the fields, one event marks the flip, a 500 answer is noted once, and a server that never binds leaves the job running.
- [ ] **Step 2:** Implement; run; expect PASS. Commit (`External: a program's status port polled into the job's context`).

### Task 19: `lrpt_decode` and `apt_decode`

**Files:**
- Create: `modes/lrpt_decode.json`, `modes/apt_decode.json`, a script `modes/fixtures/fetch-satdump-fixtures.sh` for `$ZETA_FIXTURES_DIR`
- Test: `crates/zeta-core/tests/modes.rs`; a hermetic test with `fake_status.py` and `fake_artefacts.py` standing in for SatDump

- [ ] **Step 1:** Find by running SatDump 1.2.2: whether `satdump live <pipeline> $out_dir --source file --file_path /dev/stdin --samplerate $rate_hz --frequency $center_hz --baseband_format <fmt>` reads a pipe in real time; if not, `--source rtltcp` against the bridge; what it prints; whether `--http_server` answers on `GET /api`. Write the findings in the commit message.
- [ ] **Step 2:** `lrpt_decode`: pipeline `meteor_m2-x_lrpt` with option `pipeline` (the 80k one), 137.9 MHz, option `timeout_s`, `status` for lock, BER and frames, `artefacts` for `*.png`, `dataset.json` and `product.cbor`, a `version` block pinning 1.2.x. `apt_decode`: pipeline `noaa_apt`, the same shape.
- [ ] **Step 3:** Fixtures: recordings of public weather-satellite downlinks, too large for git. The script fetches or makes them; the rows' tests print a skip line without them. `apt_decode` is also proved by `capture_decode` on a recording (UAT 56.5.3), since nothing transmits APT now.
- [ ] **Step 4:** Docs (a how-to `docs/how-to/receive-weather-satellite-pictures.md`; TODO.md's SatDump section rewritten to what is left: passes, Doppler, the L-band rows, rows generated from SatDump's list), regeneration, gates. Commit.

---

## Phase 56.6: rows that ride packets, Remote ID, and the mesh spike

Spec: mechanism 7; Part B (`remote_id_decode`, `meshtastic_decode`); "Left to the builder" (the LoRa spike).

### Task 20: A `pcap` fixture for a row's test

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`TestSpec`, line 1197: `Pcap { path }`), `crates/zeta/src/modes_check.rs` (`check_row` line 356, `capture()`, `run_test` line 528)
- Test: the `tests` module of `modes_check.rs`

- [ ] **Step 1:** Failing test: a row with a `packets` decoder and a `pcap` test is checked by feeding the file's packets to the parser, with no source and no parent job; `expect` is compared as for any row.
- [ ] **Step 2:** Implement. A `pcap` test on any other decoder kind is refused at row validation. Commit.

### Task 21: `rides.stream: packet` and the `packets` decoder

**Files:**
- Modify: `crates/zeta-core/src/modes/row.rs` (`Rides` line 124, `RideStream`, `validate_rides` line 1794; a decoder kind `packets { parser }`), `crates/zeta-core/src/ops.rs` (`expand_attached` line 2849, `job_attach` near 7620, `packets_attach` 9563 as the model), `crates/zeta-core/src/choice.rs` and `node/choose.rs` only where they read `rides`
- Create: `crates/zeta-ext/src/packet_riders/mod.rs` (trait `PacketRider { fn push(&mut self, link_type: u32, bytes: &[u8], t: Time) -> Vec<Value> }`) and the stage that reads a job's packet stream and emits the row's events through `summary::envelope`
- Test: `crates/zeta-core/tests/modes.rs`, `crates/zeta-core/tests/attach.rs`

**Interfaces:**
- Produces: with `rides.stream: packet`, `rides.with` lists mode ids (each must give packets); the row's decoder is `{"kind": "packets", "parser": "<name>"}`. `job_attach { kind: <row>, job }` on a running job of a listed mode starts it; it holds no lease, starts no parent, and ends with its parent, saying so in its record. A set may start both.
- A packet rider on a restricted parent is refused as a `packets` job is (`capture_row`, `ops.rs:9842`). The rider's own `access` goes on its events.
- `rides.stream: iq` rows are unchanged, to the byte, in `modes_show`.

- [ ] **Step 1:** Failing validation tests: the new forms parse; `with` naming an unknown mode, or one with no packets, is refused; a `packets` decoder without `rides.stream: packet` is refused.
- [ ] **Step 2:** Failing `attach.rs` tests with a test parser that echoes each packet's length: attach to a running job whose fake program writes pcap; events arrive; the rider ends when the parent stops (poll); attach to a job of another mode is refused; a `job_start` of the row without a parent is refused with a sentence that names `job_attach`.
- [ ] **Step 3:** Implement; run; expect PASS. Commit (`Modes: a row may ride a job's packets`).

### Task 22: `remote_id_decode`

**Files:**
- Create: `crates/zeta-ext/src/packet_riders/remote_id.rs`, `modes/remote_id_decode.json`, `modes/fixtures/make-remote-id-test.py` and its two pcap files (radiotap + 802.11, link type 127; BLE, link type 251)
- Test: unit tests in `remote_id.rs`; `modes check remote_id_decode`

- [ ] **Step 1:** Failing parser tests on frames the script builds from ASTM F3411's published layout, with a made-up serial and a position at the demo station: a WiFi beacon's vendor element, a NAN action frame, a BLE legacy advertisement; Basic ID, Location, System and Operator ID; a message pack; a truncated element gives nothing and does not panic.
- [ ] **Step 2:** Check with `onair-rx` that its Wi-Fi packets include NAN action frames and its BLE packets the advertising data (the row's notes say link type 251 with the PDU). If NAN frames are absent, the row reads beacons and BLE only and says so in its notes.
- [ ] **Step 3:** The row: `rides` `packet` with `wifi_decode` and `ble_decode`, subject the UAS id, a position for the map, open. Implement the parser; run; expect PASS. Commit.

### Task 23: The LoRa spike

- [ ] **Step 1:** Not code for main. Find whether `onair-rx` can hand over raw LoRa frames for a chosen spreading factor, bandwidth and sync word (Meshtastic's presets and sync word differ from LoRaWAN's), as LoRaTap packets. If not, write what a new `onair-rx` mode needs.
- [ ] **Step 2:** Write the result in `TODO.md` under this plan's entry and **stop for the operator** (open question 8) before Task 24.

### Task 24: `meshtastic_decode` (only if the spike passes)

**Files:**
- Create: `crates/zeta-ext/src/packet_riders/meshtastic.rs`, `modes/meshtastic_decode.json`, `modes/fixtures/make-meshtastic-test.py` and its pcap
- Modify: whatever the ruling on key storage names (open question 7)
- Test: unit tests in `meshtastic.rs`; `modes check meshtastic_decode`

- [ ] **Step 1:** Failing parser tests on frames the script builds with the published default key and with a made-up channel key: the header (to, from, id, flags, channel hash); a text payload decoded with the default key; a frame on a channel whose key is not held gives the header only; a wrong key is never reported as text.
- [ ] **Step 2:** Implement: the row is restricted, rides the LoRa row the spike named, subject the sender's node id. Keys per the ruling; none in `ops.log`, events or context (a test greps the state directory for the key's bytes).
- [ ] **Step 3:** Commit.

### Task 25: Words, the full gates and the live checks

**Files:**
- Modify: `docs/how-to/` (a page for Remote ID and mesh), `docs/reference/licensing.md`, `README.md`'s Legal paragraph if the new restricted rows need a word there, `CHANGELOG.md`, `UAT.md`, `TODO.md`
- Modify: `.github/workflows/ci.yml` (`SMOKE`) only if a smoke scenario was renamed

- [ ] **Step 1:** Regenerate the four generated files; `--check` each.
- [ ] **Step 2:** `ZETA_FULL_GATES=1 scripts/gates.sh --full` with a private `CARGO_TARGET_DIR`; check for the `ui e2e skipped` line.
- [ ] **Step 3:** `scripts/public-check.sh`, `scripts/check-doc-links.sh`.
- [ ] **Step 4:** Run the `UAT.md` checks that need no traffic; leave the others open with what they wait on. Commit.

---

## Open questions for the operator

None of these is decided by this plan. Each names the task it blocks.

1. **One plan or six?** The spec says each step "is a plan of its own". This file numbers them 56.1 to 56.6. Should they be plans 56 to 61 instead? (All phases.)
2. **Which acarsdec lineage** does the field host run, and is a second file for another lineage wanted now? (Task 8.)
3. **`usb` and `lsb`: a row option or the existing `sideband` field?** `job_start` already has `sideband`, read by `ssb_demod`. The spec uses `$opt.demod` with `usb` and `lsb`. Two ways to say one thing; which should a program row take? (Tasks 7 and 14.)
4. **AIS-catcher, if it cannot decode one 25 kHz channel:** take the spec's fallback (a handler entry's `band`, an eighth mechanism) or leave AIS-catcher out? (Task 4.)
5. **`intercept-rx`'s home and licence.** Where is the repository published and under whose account, and when? If intercept's `LICENSE` sentence turns out to restrict copying, does the wrapper go ahead? The DSC telecommand fix "is offered upstream": by whom? (Task 9.)
6. **Access for rows the spec made open.** Ruling 7 restricts "rows that decode other people's traffic". The spec marks `morse_decode`, `sstv_decode`, `wefax_decode` and `remote_id_decode` open. Amateur Morse and SSTV are other people's transmissions, though meant to be received by anyone. Do those four stay open? An open row is also the only kind whose pictures are stored. (Tasks 9, 14, 22.)
7. **Mesh keys.** Where does the operator list channel keys (a file in the state directory, a flag naming a file, an operation), and may a key be set over a transport at all? (Task 24.)
8. **Mesh after the spike.** If `onair-rx` cannot give Meshtastic's frames, is a new `onair-rx` mode in scope, or is `meshtastic_decode` parked? `meshtastic_decode` is restricted, but its parent's packets are not, so a packet file of the parent holds the same frames: is that acceptable until the ACLs exist? (Tasks 23, 24.)
9. **Remote ID needs OnAir.** `wifi_decode` and `ble_decode` have no decoder but `onair-rx`, so Remote ID works only where it is installed. Acceptable? (Task 22.)
10. **`apt_decode` with nothing on air.** TODO.md records that NOAA-15, 18 and 19 were decommissioned in 2025. Ruling 3 names NOAA APT; is a row that only ever replays recordings still wanted? (Task 19.)
11. **The rtl_tcp bridge on loopback.** Any process on the host can connect before the program does and read the job's IQ, including a restricted row's. Is loopback enough, or should the bridge wait only for its own child (a check of the peer's process)? (Task 16.)
12. **`artefacts_delete` and the agent.** The plan puts it under the `delete_captures` allowance, as `packets_delete` is. Confirm, or name another allowance. (Task 11.)
13. **The ISM draft's question 5** (a page notice for a known device) is left out by the spec. Does it go to `TODO.md` or is it dropped? (Task 17.)
