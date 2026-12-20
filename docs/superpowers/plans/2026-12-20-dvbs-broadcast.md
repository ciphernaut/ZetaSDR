# DVB-S Broadcast Row (Plan 57) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A `dvbs_decode` row that locks on a first-generation DVB-S carrier (EN 300 421, QPSK), reports what it measures, and hands the carrier's transport stream to the node's existing service, picture and sound path. With no dish on the station, every proof is on a generated capture.

**Architecture:** The row has no decoder of its own yet. OnAir, through the `onair-rx` wrapper the node already runs for 28 modes, serves it as a handler. Phase A needs nothing new outside this repository: a fixture generator written from the standard, the row, and a handler entry on the installed `onair-rx` 0.6.0. Phase B adds the transport stream, which needs `onair-rx` 0.7.0 (its own repository). Phase C is not built: it waits on the operator.

**Tech Stack:** JSON rows and handler files, Python with numpy (the fixture generator, run through `uv` inline metadata), Rust 1.97 (the row's tests and name lists), C++ (`onair-rx`, its own repository, Phase B only).

**Spec:** `docs/superpowers/specs/2026-11-19-dvb-broadcast-modes-design.md`, Part 2. Where this plan departs from it, "What the spec got wrong" below says why. The operator's rulings of 2026-12-20 bind it: no dish yet, so live reception is an open acceptance check; the payload boundary of `TODO.md` "Feature: GEO DVB-S2 reception and measurement" stays (broadcast content, signalling and measurement; no GSE or MPE decapsulation, no IP reassembly).

**Status (2026-12-20):** Phases A and B are built and proved on generated captures. Phase B's `onair-rx` 0.7.0 is pushed, tagged and installed for the node's account. Phase C is not built: its decoders come in as further handlers (`TODO.md`), and its other parts wait on the operator.

**Budget:** about 1.6M subagent tokens: Phase A 0.6M, Phase B 0.7M, and 0.3M for the whole-branch review and one fix wave. Phase A alone lands a working row.

## What the spec got wrong

Found while planning, each read in the code or run on the build host:

- The spec says SDRangel's modemdvb "does not do DVB-S". It does: `dvbsreceiver`, `dvbssymbolrate` and `dvbsmodulator` are in the clone `dvbt-rx` was tested against.
- The spec says no candidate program is a drop-in handler. OnAir is: `onair-rx --mode dvbs` on the build host locked on a generated QPSK 2/3 carrier of 1.139 Msym/s in half a second, and it already serves the `dvbs_ip_decode` row.
- The operator's decision 1 (build a `dvbs-rx` wrapper on DecSAT) rested on those two lines. This plan does not overrule it: the row's own decoder stays open for it (Phase C), and OnAir comes in as a handler, as it did for ten rows in plan 45.
- The spec's bookkeeping names `crates/zeta/src/agents_md.rs`; the prose lives in `crates/zeta/src/operating_guide.rs`.
- The spec's order (DVB-T2 first) has not happened. DVB-S goes first on the operator's word of 2026-12-20.

## Rulings made in the build

- Phase A accepts that a DVB-S2 carrier reads `locked: true` and proves the row in identify, because identify's proof is a boolean and a handler map cannot tie it to `standard`. Review Focus 3 and Task 2's identify ruling are met in the events only.
- The fix is Task 4's `--standard dvbs` hint, and Task 5 passes it in the entry's `args`. After that a DVB-S2 carrier no longer locks on this row, so UAT 57.4, the how-to's section on `standard` and the pinned test in `crates/zeta-core/tests/modes.rs` change with it.
- Phase B gives up Review Focus 3's "a DVB-S2 carrier is said to be one" for an honest identify: with the hint a DVB-S2 carrier reads as no carrier on this row (`locked: false` and nothing else), so it never proves the row. Naming a DVB-S2 carrier is left to `dvbs2_measure` (Phase C).

## Global Constraints

- Before a task is done, run `scripts/gates.sh` scoped to what it touched. Never `--full` or a workspace-wide `cargo test`: a hook denies them. The whole workspace and the UI suite run once, at the end, with `ZETA_FULL_GATES=1`, only if Phase B lands.
- Run cargo with the private target directory the controller names. In a worktree nested in the checkout, check formatting per crate: `cargo fmt -p <crate> -- --check`.
- **No GPL code enters this repository**, and no table or test vector copied from a GPL program. The fixture generator is written from EN 300 421 and its numbers. Data a program outputs is not its code.
- `onair-rx` changes are made in `/Projects/onair-rx` on a local branch, built there, and never pushed or tagged: publishing the wrapper is the operator's step.
- Python scripts use the standard library, or numpy through `uv` inline metadata. Never an apt `python3-*` package.
- This repository is public. In tracked files and commit messages, use roles. Never write a host name, an address, a position, a site name, a satellite the station could point at, or an observed frequency.
- `OPERATING.md`, `skills/zetasdr/SKILL.md` and `docs/reference/{modes,errors}.md` are generated: regenerate them (`AGENTS.md` "Architecture"), never edit them by hand.
- A row's proof is the plan 56 kind: (a) the node's mechanism with a fake, (b) the real program on a generated fixture through the shipped row, `zeta modes check <row> --strict` reading `ok`. A row lands with (b). A host without the program reads the row as not installed, and CI must not start failing.
- Tests that wait on asynchronous state poll for the end state, never read once after an operation.
- User pages follow `docs/style.md`. Comments follow the surrounding style: plain sentences.
- Shell inside the worktree: no `pgrep -f`/`pkill -f` with your own pattern; one plain git command per call; a command line containing the word `source` must go in a script file run with `bash <file>`.
- The live node on the field host is not touched by any task.

## Review Focus

1. **The row is never offered where DVB-S is not.** Identify and classify do not propose `dvbs_decode` on a terrestrial signal: it runs only when named.
2. **The boundary holds.** `dvbs_decode` emits lock, measurement and the service list, and gives the transport stream to the service path. It writes no packets, and no IP datagram leaves it. `dvbs_ip_decode` is not changed.
3. **A DVB-S2 carrier is said to be one.** The row is first-generation DVB-S. On a DVB-S2 carrier it reports the standard it found and does not claim a DVB-S lock.
4. **Integers stay integers.** Every `_hz` and `_baud` field is an integer in the events, whatever the program prints.
5. **An older wrapper fails by name.** A node with `onair-rx` under the entry's floor says which version it needs; it does not start a job that never locks.
6. **The fixture is honest.** The generated capture is a valid EN 300 421 signal with a made-up service, decoded by the real program through the shipped row. No step feeds the program a file directly to make the check pass.

---

## Phase A: the row, on the wrapper the node already has

### Task 1: A DVB-S fixture generator

**Model:** Opus.

**Files:** create `modes/fixtures/make-dvbs-test.py`; read `modes/fixtures/make-lrpt-test.py` (the closest model: Reed-Solomon over GF(256), a K=7 convolutional code, root-raised-cosine shaping, SigMF) and `modes/fixtures/make-tv-test.py` (the transport stream).

**Requirement:** spec, "What's left to the builder", the fixture.

**Rulings (controller):**
- The script writes a SigMF pair of one DVB-S carrier from a transport stream: energy dispersal (1 + X^14 + X^15, reloaded every eight packets, the first sync byte inverted to 0xB8), RS(204,188) (the field 0x11D, sixteen roots from alpha^0), the convolutional interleaver (I = 12, M = 17), the K = 7 code (171, 133 octal) with the standard's puncturing for 1/2, 2/3, 3/4, 5/6 and 7/8, Gray-mapped QPSK and a root-raised-cosine of roll-off 0.35.
- Arguments: the transport stream file (default `modes/fixtures/tv-test.ts`), `--symbol-rate` (default 1000000), `--sample-rate` (default 2000000), `--code-rate` (default `2/3`), `--seconds` (default 1.5), `--snr-db` (default 20), `--format` (`ci8`, `ci16` or `cf32`; default `ci16`) and the output directory. A carrier with room to spare is filled with null packets; a stream too fast for the carrier is an error naming the symbol rate it needs.
- The pair is generated into `$ZETA_FIXTURES_DIR`, as the LRPT fixture is, and is not committed: 1.5 s at 2 Msps is 12 MB of ci16.
- The script carries its own check: `--self-test` runs the chain backwards on its own output (matched filter, slicer at the known timing, Viterbi or a hard-decision decode at 20 dB, de-interleave, RS syndrome zero, de-randomise) and compares the packets. This is the proof the chain is right that does not lean on any receiver.
- The second proof is the receiver: `onair-rx --mode dvbs --rate 2000000 --format cs16` on the generated samples reports `locked: true`, `standard: dvbs`, the symbol rate within 1% and the code rate given. Record the command and its lines in the commit message. If it does not lock, the generator is wrong, not the receiver: fix the generator.
- Known limit of that proof (found in the build): the receiver stays locked with the payload's randomisation wrong, or with I and Q swapped. The randomiser was proved apart, on a probe stream of IP in MPE whose datagrams the receiver counted. The QPSK orientation rests on a reading of the standard; a second, independent receiver on the same capture would settle it, and `UAT.md` carries that as an open check.
- The receiver prints its first status line 0.5 s in and then one every 2 s, so the default 1.5 s gives one line.

- [ ] Write the script with `--self-test`; see the self-test pass at three code rates
- [ ] Run the real receiver on its output; record the lines
- [ ] Scoped gates; commit

**Commit:** `Fixtures: a DVB-S carrier generated from a transport stream`

### Task 2: The `dvbs_decode` row and its OnAir handler entry

**Model:** Sonnet.

**Files:** create `modes/dvbs_decode.json`; modify `handlers/onair.json`, `scripts/onair-fixtures.sh` if the fixture is made there, `crates/zeta-core/src/modes/mod.rs` (`EMBEDDED`), the row-name lists (`crates/zeta-core/tests/modes.rs`, `crates/zeta/tests/cli.rs`, `crates/zeta/tests/modes_check.rs`, the order test in `crates/zeta-core/src/modes/score.rs`); the model rows are `modes/dvbs_ip_decode.json` and `modes/dvbt_decode.json`.

**Requirement:** spec Part 2, step 1 (measurement), with the departures below.

**Rulings (controller):**
- `id: dvbs_decode`, `family: tv`, `label: DVB-S`, `protocol: dvbs`, `modulation: ["psk"]`, `content: broadcast`, `decoder: null` (the row's own decoder is Phase C), no `access` restriction.
- **Where it applies:** `range_hz: null` with `identify.when_named: true`, as `dvbs_ip_decode` has it, not the spec's L-band span. The node has no record of an LNB's local oscillator, an L-band span would offer DVB-S over terrestrial signals the discone hears there, and amateurs send DVB-S on other bands. The notes say so in one sentence.
- **The handler entry** runs `onair-rx --mode dvbs` as the `dvbs_ip_decode` entry does (cs16 at 10 000 000 Hz, `--width $bandwidth_hz`), with no `--pcap-port` and no packets output: the row writes no packets. The entry's floor stays the file's (0.6.0). Say in the notes that the 10 MHz input bounds the carrier at about 5.7 Msym/s.
- **Events**, mapped in the entry from what 0.6.0 prints (read its lines from Task 1's run): `locked`, `standard`, `symbol_rate_baud` (an integer), `code_rate` (from the program's `modcod`), `esno_db` (from `snr_db`), and whatever of `mer_db`, `roll_off`, `offset_hz` and `inverted` 0.6.0 gives. A field it does not give is left out of the schema until Task 4, not invented.
- `standard` other than `dvbs` (a DVB-S2 carrier) is an event with `locked` as the program says and the standard named; the row's summary line shows it. Identify's field is `locked` with the standard `dvbs`.
- `identify`: `as_asked: true`, `dwell_ms: 8000`, as the spec has it.
- **The test** is Task 1's fixture, expecting `locked: true`, `standard: dvbs`, `symbol_rate_baud` 1000000 within 1%, `code_rate` `2/3`. `zeta modes check dvbs_decode --strict` reads `ok` on the build host.
- Hermetic tests: the field map on recorded lines (a fixture file of the program's lines from Task 1, as `tests/fixtures/onair-dvbt-status.jsonl` is for DVB-T); integers stay integers; a DVB-S2 line does not read as a DVB-S lock; the row is passed over by classify unless named.

- [ ] Write the hermetic tests and see them fail
- [ ] Write the row and the entry; add the row to the name lists
- [ ] `zeta modes check dvbs_decode --strict` reads `ok`; record the line
- [ ] Regenerate `docs/reference/modes.md`; scoped gates; commit

**Commit:** `Modes: dvbs_decode locks on a DVB-S carrier and reports what it measures, through onair-rx`

### Task 3: The words

**Model:** Sonnet.

**Files:** `docs/how-to/` (a new `receive-dvb-s.md`, in the indexes), `docs/reference/licensing.md`, `docs/how-to/decode-modes-only-onair-runs.md`, `docs/reference/glossary.md` if a term is new, `crates/zeta/src/operating_guide.rs` (a per-row note only if the row needs one), `CHANGELOG.md`, `UAT.md`, `TODO.md`, the spec's first lines.

**Rulings (controller):**
- The how-to says what the row needs (a dish and an LNB with its supply, which the node does not provide; the L-band IF on a radio), how to start it by name with the carrier's width, what the events mean, and the two limits: about 5.7 Msym/s, and first-generation DVB-S only. It says plainly that the row has been proved on a generated carrier and not yet on a real one.
- It states the boundary in one paragraph: the row stops at the transport stream's tables and its broadcast services.
- `UAT.md` gains a section for plan 57: the strict check on the field host; with a dish, a lock on a real carrier with its symbol rate and code rate against the published ones; a DVB-S2 carrier named as one.
- `TODO.md`: "Feature: GEO DVB-S2 reception and measurement" gains what this plan built and what Phase C holds. The spec's first lines gain a note pointing at this plan's "What the spec got wrong".
- Regenerate the guides if a source changed.

**Commit:** `Docs: receive DVB-S, its limits and its checks`

---

## Phase B: the transport stream (needs `onair-rx` 0.7.0; built 2026-12-20)

### Task 4: `onair-rx` 0.7.0 gives a DVB-S transport stream and the rest of the measurement

**Model:** Opus.

**Files:** `/Projects/onair-rx` (its own repository; `src/main.cpp`, the `dvbs` poll, `README.md`, `UPSTREAM.md`, its tests), on a local branch.

**Rulings (controller):**
- `--ts-port` is accepted for `--mode dvbs` and serves the receiver's transport stream as it does for `dvbt`, under the contract of this repository's `docs/reference/handler-mpegts.md` (188-byte packets, the time and gap marks, the reconnect rules).
- With `--ts-port` the mode decapsulates nothing: no `--pcap-port` in the same run. The wrapper refuses the two together with a message.
- The status line gains what OnAir's telemetry already holds: `mer_db`, `roll_off`, `code_rate`, `offset_hz`, `inverted`, and the Reed-Solomon counts. A `--standard dvbs` hint restricts the search to first-generation DVB-S.
- Version 0.7.0. Built on the build host. Not pushed, not tagged, not installed for the node's account: the report gives the operator the commands.
- Proof: Task 1's fixture through `onair-rx --mode dvbs --ts-port` gives a stream whose PAT, PMT and SDT name the fixture's four services.

**Commit (in `onair-rx`):** `dvbs: a transport stream on --ts-port, and the measurement the receiver holds`

### Task 5: The row hands its stream to the service path

**Model:** Sonnet.

**Files:** `handlers/onair.json` (the `dvbs_decode` entry gains `transport {via: tcp, port: $ts_port, container: mpegts}` and `extra.services`, and the file's floor for this entry becomes 0.7.0 if a per-entry floor exists, else the notes say what an older wrapper does; built: no per-entry floor existed, so the build added one, an entry's `version.min`, and no `extra.services`, since 0.7.0 prints no service list on its DVB-S lines), `modes/dvbs_decode.json` (the fields Task 4 adds), tests beside the DVB-T ones (`crates/zeta-ext/tests/dvb_service.rs`, `crates/zeta-core/tests/modes.rs`), the how-to.

**Rulings (controller):**
- Nothing in `zeta-ext`'s transport reader, `ts_service` or `av_decode` changes: the picture-and-sound spec says a DVB-S row reuses them by declaring `transport`. A change there is a finding to report, not to make.
- The entry passes `--standard dvbs` in its `args`.
- A handler file's version floor covers all its modes today. If raising it to 0.7.0 would take the other 28 rows from a node still on 0.6.0, do not raise it: have the entry's notes and the how-to say that the service list needs 0.7.0, and make the job fail by name when the program refuses `--ts-port`. Report which.
- Tests: the strict check still reads `ok` and now sees a `services` event naming the fixture's services; a `job_attach kind: service` to the scrambled one is refused as it is for DVB-T.

**Commit:** `Modes: dvbs_decode gives its transport stream to the service list, pictures and sound`

---

## Phase C: not built, waiting on the operator

1. **The row's own decoder.** Decision 1 of the spec chose a `dvbs-rx` wrapper on DecSAT, for reasons that turned out wrong. The choices now: DecSAT as decided (a new repository, not built on the build host, a file-in program today); modemdvb in `dvbt-rx` or a sibling (it shares the Viterbi and Reed-Solomon work DVB-T's own transport stream still needs, and has a bounded blind symbol-rate search); or OnAir alone for now.
2. **Symbol rates above about 5.7 Msym/s.** A broadcast transponder runs at 22 to 30 Msym/s, which needs about 61 Msps into the program. A row's input rate is fixed today; a rate that follows the job's band is a new node mechanism, against the spec's "no new node mechanism".
3. **The L-band front end.** A source-level record of a converter (the LNB's local oscillator, inversion), so a job's frequency and the register's answer are the transponder's and not the IF's. With it, the row could carry a range.
4. **`dvbs2_measure`**, the measurement row for DVB-S2 the `TODO.md` entry calls the part worth building first: OnAir and modemdvb both demodulate DVB-S2.
5. **`dvbs_ip_decode` against the boundary.** That row, landed in plan 47, writes the IP datagrams it finds in GSE, MPE and ULE to packets. The `TODO.md` entry the operator kept on 2026-12-20 says such decapsulation is deliberately not built. One of the two needs changing, and it is the operator's call which.

## Order and landing

- Tasks 1, 2, 3 in order; Phase A is reviewed and can land alone.
- Task 4 before Task 5. Phase B lands only with `onair-rx` 0.7.0 built on the build host and the strict check reading `ok` through it.
- One review per task, a whole-branch review, one fix wave, then the scoped gates, `scripts/public-check.sh` and `scripts/check-doc-links.sh`.
- The controller does not merge or deploy this plan's branch: the operator's word of 2026-12-20 covered cleanup round 8. The report says what a deploy needs (for Phase B, `onair-rx` 0.7.0 installed for the node's account).
- `onair-rx` 0.7.0 must be published before this branch reaches the public export: the install link and the `older than 0.7.0` reason point at the public repository. It must be installed for the node's account before a deploy, or `dvbs_decode` alone reads unavailable.
- **Rollback:** a new row and a new handler entry. An older binary has neither, so stop `dvbs_decode` jobs before rolling back past it.
