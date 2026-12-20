# TODO

## Modes: intercept's coverage as more handlers and more modes (plan 56)

From the operator, 2026-12-07, after a comparison of the node with iNTERCEPT: cover as many of its signal types as possible, breadth first. Spec `docs/superpowers/specs/2026-12-07-intercept-coverage-design.md` (the operator's eight rulings are at its top), plan `docs/superpowers/plans/2026-12-09-intercept-coverage.md` (revision 7: after two outside reviews, the operator's answers of 2026-12-09, and the SatDump and LoRa trial runs of 2026-12-10). **Phases 56.1 to 56.6 are built; the table below has each file's standing.** Phase 56.7 is closed with nothing built: `meshtastic_decode` is parked (Task 34). A task "lands" as a reviewed local commit; the operator pushes once at the end. Its last section holds every decision with its reason. No question is open. The operator ruled on revision 7 on 2026-12-10: the launcher a block carries is accepted; a stop keeps its 5 s bound, so a SatDump row's `timeout_s` is set to the pass length; and SatDump's own daily fetch of orbital elements and its log in the home directory are accepted and listed in `docs/how-to/secure-a-node.md`. The licence is settled (the operator, 2026-12-09): intercept's `LICENSE` is Apache-2.0 in effect, its one odd sentence sits in the appendix after the terms, and the wrapper goes ahead; the plan's Task 10 confirms the comparison and records it in the wrapper's `UPSTREAM.md` before any code is copied. Live checks are drafted in `UAT.md`, plan 56.

Each row and handler file is proved at three levels (the plan's "Three levels of proof"): the node's mechanism with a fake; the real program on a known fixture through the shipped row (`zeta modes check ... --strict` reading `ok`); live reception. A file lands with the second, with one exception. The status column below is filled in as phases land: `landed`; `deferred` (the program was never run, or ran and did not decode, so the file is not in the build); or `unverified` (in the build, and its own check reaches the node: the program decoded by hand on a recording and the only thing missing is a fixture too large to keep, as with plan 45's HFDL and DFM entries; or, as with `remote_id_decode`, its own pcap fixtures reach the node and only a real parent's packets are missing, because the parent's program is not on the build host).

| Phase | Row or handler file | Status |
|---|---|---|
| 56.1 | `handlers/multimon.json` (POCSAG), `handlers/direwolf.json` (APRS) | landed: multimon-ng 1.5.0 and direwolf 1.7, each a shipped fixture through the shipped file, strict check `ok`. The node writes direwolf's config itself into the run's directory and reads its KISS TCP port in binary (`kiss_frames`); a `files` port below 49152 binds on every interface (`port_max`), which the how-to warns of |
| 56.1 | `handlers/ais_catcher.json` (AIS) | landed: AIS-catcher 0.71, one channel a job through its `-c X` mode, its decoded JSON lines (so a two-sentence report is one event), strict check `ok`. Its events carry no `channel`: the program cannot know which channel the job is on |
| 56.2 | `handlers/acarsdec.json` (ACARS) | landed: acarsdec, the fork's own package 4.4.1 (its banner reads `4.3.1-1-21-gdfd62e2`), a shipped fixture through the shipped file, strict check `ok`. The trial run found the system-wide acarsdec is the fork; the field step asks the node's account again |
| 56.2 | `handlers/intercept.json` for `dsc_decode`, `morse_decode` (`intercept-rx` 0.2.3) | landed: `intercept-rx` 0.2.3 on the build host (2026-12-16: `dsc_decode@intercept: ok` and `morse_decode@intercept: ok`), each row's own synthesised fixture through the shipped handler. The option check example (`docs/examples/option-check/`) ships with its README, tests and launch test |
| 56.3 | `sstv_decode` (SSB), `sstv_fm_decode` (FM), `wefax_decode` in the same `handlers/intercept.json` (`intercept-rx` 0.2.3) | landed: `intercept-rx` 0.2.3 on the build host (2026-12-16: `sstv_decode@intercept: ok`, `sstv_fm_decode@intercept: ok` and `wefax_decode@intercept: ok`), each row's own synthesised fixture through the shipped handler; the file's floor is 0.2.3, whose WeFax monitor keeps listening. The pictures are stored, all three rows open. The three picture recordings are over 1 MB, so they live under `$ZETA_FIXTURES_DIR` with their scripts in `modes/fixtures/`; the small DSC and Morse recordings are tracked in `modes/fixtures/`, and one `$ZETA_FIXTURES_DIR` must hold them too |
| 56.4 | `modes/ism_decode.json` (rtl_433) | landed: rtl_433 debian/25.12-1 on the build host, the row's own synthesised EV1527 press (a made-up id, 21490) through the shipped row, strict check `ok`. The row is `restricted`, its subject key `device` a joined field path, and its `input.gain` an AGC at -6 dBFS; `docs/how-to/decode-ism-sensors.md` holds the input-gain comparison |
| 56.4 | `handlers/onair.json` for `ism_decode` (`onair-rx` 0.6.0) | landed: OnAir's Sub-GHz sensors mode, strict check `ok` on the row's own press; beside rtl_433 on a recording of a real remote it gave the same events, short taps included. It gives no `freq` |
| 56.4 | `modes/meters_decode.json` (rtlamr) | landed: rtlamr v0.9.7 (`go install`) on the build host, the row's own test recording (one made-up meter's SCM, `modes/fixtures/make-meters-test.py`) through the shipped row and the rtl_tcp bridge, strict check `ok`. Step 3's numbers on a scratch node: rtlamr requested 2,359,296 Hz (`-symbollength=72`), the job leased 2,359,296 Hz and the bridge delivered 2,359,296 Hz; leased bands of 500, 250 and 100 kHz, each with the carrier inside it, decoded too, and a copy delivering 1,179,648 Hz decoded nothing. The row is `restricted`, its subject the meter's id across message types, and identify tries it only when named |
| 56.5 | `modes/lrpt_decode.json`, `modes/apt_decode.json` (SatDump) | landed: each row passes its own strict check on a generated fixture, and a run through each row, both at the same moment, opened none of the host's radios |
| 56.6 | `modes/remote_id_decode.json` | unverified against a real parent: the row is in the build, and its strict check reads `ok` on the three `pcap` cases (a Wi-Fi beacon, a NAN service discovery frame, a Bluetooth LE advertisement), which the node replays itself. `onair-rx` is not on the build host, so no real parent packet has gone through the rider; whether `wifi_decode`'s real packets carry NAN action frames is open. `UAT.md` 56.6.6 carries the check |
| 56.7 | `modes/meshtastic_decode.json` | parked (2026-12-10): `onair-rx` cannot give Meshtastic's frames, and no new `onair-rx` mode is written or asked for; the phase is closed with nothing built |

- **Mechanisms, in the order they land:** program files and the run directory's layout, a binary KISS parser (56.1); row options and their place in a job's identity, the `am` and `ssb` demodulators with the sideband from `job_start.sideband` (56.2); the artefact store with `artefacts_list`, `artefacts_delete`, `GET /artefacts/<id>.<ext>` and the page, and a completion condition for a row's test (56.3); `input.gain`, a joined field path, IQ served as rtl_tcp, a program that ends its own run, and a program asked to finish by a signal (56.4); the status poll, and a launcher a block carries (56.5); rows that ride a job's packets and a `pcap` test (56.6). Revision 7 also gives the artefact store's patterns a path form, for files in subdirectories, and a block a way to have its files taken only when its program exits (56.3).
- **`intercept-rx`** lives at `/Projects/intercept-rx`, a local project with no remote, under Apache-2.0 (intercept's licence) with intercept's `LICENSE`, a `NOTICE` and `UPSTREAM.md`. The repository ships only `handlers/intercept.json` and names the wrapper in `NOTICE` and `docs/reference/licensing.md`, as it does `onair-rx`. For the operator, later: where and under whose account it is published, and offering its DSC telecommand mapping upstream. Nothing is published or sent by the plan.
- **The spec replaces the ISM draft** (`docs/superpowers/specs/2026-11-04-ism-remotes-design.md`). "Feature: SatDump as an external decoder" below keeps what 56.5 leaves: passes, Doppler and the L-band rows.
- **Where the spec and the code differ** is listed in the plan, twenty items. The ones that moved work: acarsdec needs `am`, so it left the spec's first step; the demodulator stages do not take the spec's parameters; a program that exits by itself fails its job today; a handler file's version floor covers all its modes; `modes check` takes a row's first event and waits 30 s at most; a subject key is one field; the packet riders' parents run only by `onair-rx`; a set cannot attach a rider.
- **A set cannot attach a rider** (plan 56, task 30, 2026-12-15): a set's members are `job_start` and `plan_start` only (decision 17). A row that rides a demodulator's IQ or a job's packets is attached with `job_attach` once its parent runs. A `job_attach` member would let a set start a demodulator and its rider in one operation; it waits for a set form that names the member to attach to.
- **Plan 56 Task 34, the LoRa trial run (2026-12-10): `meshtastic_decode` is parked.** `onair-rx` 0.5.1
  (OnAir a63c3a8) cannot give Meshtastic's frames. Its only LoRa mode is `lorawan`, which takes no spreading
  factor, bandwidth or sync word: OnAir's LoRaWAN receiver searches sync word 0x34 only, on the channels and
  spreading factors of one LoRaWAN regional plan. Proved on a synthetic capture (no off-air traffic): of three
  frames with one payload, the one with sync word 0x34 on 868.1 MHz (SF7, 125 kHz) came out as a JSON line and
  a LoRaTap record (link type 270); the same frame with Meshtastic's 0x2B, and an EU_868 LongFast frame
  (869.525 MHz, SF11, 250 kHz, 0x2B), gave nothing. By the operator's decision 8, no `onair-rx` mode is
  written or asked for, Task 35 does not run, and Task 33's tree is the final one.
  What a mode would need, if this is ever reopened: an `onair-rx` mode on OnAir's Meshtastic or raw LoRa
  receiver (`mesh_rx.h`, `loraraw_rx.h`; its LoRa layer already defaults to SF11, 250 kHz, 0x2B) that takes
  the preset, or the spreading factor, bandwidth and sync word, and the channel frequency. It would write
  each good frame's PHY payload behind a LoRaTap header (link type 270) to `--pcap-port` from the receiver's
  frame callback, since OnAir's Wireshark hub has no channel for these frames. It would also need a handler
  entry and a parent packet row for it here. The LoRaTap path itself works: the `lorawan` mode's records
  carry frequency, bandwidth, spreading factor and sync word.
- **Plan 56 Task 27, the SatDump trial run (2026-12-10): it met its stop condition, and the plan is revised (revision 7).** SatDump 1.2.2
  reads a pipe, ends on its timeout with exit 0 and answers on its status port. Four findings broke the mechanisms as planned: its
  products are in a subdirectory for each instrument; it writes them in place and reads some back; it ignores the end of its
  input and makes its pictures only after its timeout or a SIGTERM; and it opens every radio on the host at each start. The plan's
  answers, each general: a path form for `artefacts.patterns` and `artefacts.when: exit`, a `finish` signal with a grace, and a
  launcher a block carries. "Feature: SatDump as an external decoder" below has the findings in full.
- **Option maps across a `modes reload` (open, from the phase 56.2 review).** A job record's
  single `options_given` flag cannot say which keys the operator set. Two cases came of it: a
  defaults-only job whose row later drops an option fails to relaunch (`unknown options.<name>`)
  on restart or recover; and after a reload adds an option, a running record lacks the key, so a
  fresh default start is not found a `duplicate`. Three fixes were tried — normalising the
  defaults on relaunch, recording the launched map, marking a `graph put`'s options as given —
  and each opened new cases: duplicate launches through restart, resume and recover; an
  unchanged `graph put` marking defaults as given; a newly recorded default making an explicit
  job fail. The direction: record per key whether the operator set it (or keep the operator's
  map and the resolved map apart), normalise only defaults, and check duplicates on the map each
  relaunch path will run (restart, startup resume, recover). The work is on branch
  `p56-r2-options` for reference.
- **Not planned, noted while planning:**
  - `handlers list` prints no program version (UAT reads it from the program); a version in `handlers list` or `modes_show` would save that step.
  - A `job_attach` member of a set, so one set starts a parent and its packet rider; sets take `job_start` and `plan_start` only.
  - A handler entry's `band`, for a program that needs more than the row's band. AIS-catcher did not need it (`-c X` takes one channel), so nothing asks for it now.
  - The `nmea` parser reads one sentence a line, so a program that prints only NMEA loses the second half of a long AIS message (a type 5's destination) and gives a blank event for its second sentence. No shipped entry uses it now (AIS-catcher prints JSON); it wants either sentence joining or a note that it is for single-sentence use.
  - A placeholder for the AIS channel letter of a job's centre, or a `const` the node fills from the band, so a handler's events can say `A` or `B` as the row's own decoder does; AIS-catcher's are blank.
  - AIS-catcher is not packaged for the field host's distribution: it is built from source (its tag `v0.71`, cmake and make, no extra libraries needed for stdin input).
  - A version floor per handler entry; a file has one.
  - A sibling (`beside`) with a sideband of its own; `beside` takes no `sideband`.
  - The page's Send-to filter (`groupHandlers`, `crates/zeta-ui/web/actions.js`) hides every handler a group runs, so it offers none of the second siblings another option value starts (plan 56 task 7a); the page is changed in its own task, when it asks for options.
  - The check→launch snapshot is closed for `job_start`, `capture_decode`, `set_start` and `plan_start` (plan 56 task 7a, 2026-12-11) but not elsewhere: an op handler that reads `node.modes()` twice can see a `modes_reload` between the two reads, so one op answers from two registries. No other op is known to read the rows twice for one answer; a second one found wants the same snapshot threaded.
  - A job that goes on finishing after its stop, its lease released at once. The operator ruled it out of plan 56 (2026-12-10, the plan's decision 28): a stop keeps its 5 s bound. A stop gives a signalled program 2 s, so a stopped Meteor job leaves no pictures. It belongs with pass prediction: a job a pass starts ends by its timeout.
  - A stopped or killed SatDump run's `.cadu` (the frames, appended to through the run) is dropped with the run directory. Kept, it would let the pictures be made afterwards with SatDump's offline form (`satdump meteor_m2-x_lrpt cadu <file> <dir>`, which the trial ran). The store takes no `.cadu` today.
  - `ends` has no shipped user from 56.4: rtl_433's `-T` and rtlamr's `-duration` were its first reasons, and neither `ism_decode` nor `meters_decode` passes them, so those jobs end on the operator's stop. The SatDump rows (56.5) are its first shipped users.
  - A version ceiling for a block. `version` has a floor only, and SatDump 2.0 moved the live command line.
  - A frame count for the Meteor row. SatDump's status has none; it is the `.cadu`'s size over 1024.
  - The channel filter's skirt does not scale with its cutoff: `taps_for` (`crates/zeta-dsp/src/channel.rs`) sizes the filter from the decimation alone — a fixed `clamp(8·decim + 1, 63, 1025)` taps — so a narrow band's skirt is as wide, in hertz, as a wide one's at the same rate. Measured through an SSB row (the sideband's top, 2600 Hz, against 700 Hz on a 5600 Hz band): about 0.8 dB at a 12 kHz source, 2.1 dB at 20 kHz, 4.05 dB at 48 kHz (the worst), 2.9 dB at 192 kHz and about 0.9 dB at 384 kHz and above; the SSB tests' 48 kHz run pins it (`crates/zeta-ext/tests/external.rs`). The fix is to size the filter's taps from a transition width relative to the cutoff, as `ssb_demod` does (`SSB_TRANSITION_HZ`, `crates/zeta-dsp/src/am.rs`). It touches every channelised job, so it needs its own task.
  - The Explore page downloads every stored picture at full size once shown (`crates/zeta-ui/web/explore.js`): it should fetch only the newest or the visible pictures, and cache a failed fetch so a record whose download is 404 is not asked again on every poll.
  - `artefacts_list` has no job or mode filter and no limit: about 10,000 records in one tool result is near the agent's budget. A filter and a newest-first limit would make it usable.
  - A run's kill of its program's group reaches the group's id, not the processes it held: the kernel recycles ids once reaped, so a group id that has passed to an unrelated process's group takes a run's kill (`finish`'s deadline, a stop's bound, the run's own reaping) as its own. Rare; nothing asks for its fix now (the task 25b reviewers, 2026-12-15).
  - `SubjectUnit` has no Celsius or per cent, so `ism_decode`'s columns carry the unit in their labels (`Temp °C`, `Humidity %`). The row passes no wind, rain, pressure or tyre readings either.
  - The page notices a decoded press of a device it already knows (the superseded ISM draft's fifth question). The Subjects tab lists the devices; a notice wants a known flag per device and a view setting for the alert.
  - A joined field path's first-of part takes an empty string or `0` as present (`crates/zeta-ext/src/external.rs` ~1765, `find(|v| !v.is_null())`), so an rtl_433 line with `"id": ""` keys the device on the model alone instead of the channel. rtl_433 omits the key for these protocols, so no shipped row meets it today (the task 26 review, 2026-12-16).
  - `map_fields` (`crates/zeta-ext/src/external/status.rs` ~201) takes the first non-null pointer and never joins, so a joined field path in a `decoder.status.fields` map publishes only its first part. No shipped row uses it (the task 26 review, 2026-12-16).
  - The rtl_tcp bridge's context can keep `requested_hz` null for a whole run (`read_commands`, `crates/zeta-ext/src/external/rtl_tcp.rs`): a command that moves the client's state within `NOTE_EVERY` of the last note is not noted, and nothing notes it later until another command or the run's end. rtlamr sends its set-frequency and set-rate at once, and on one scratch run of `meters_decode` the rate stayed null for minutes and appeared only after the stop. A pending note wants a timer arm that writes it when due (the meters task, 2026-12-20).
  - The SatDump launchers judge a plugin's libraries with `ldd` (`loadable`, `modes/lrpt_decode.json` and `modes/apt_decode.json`), which does not see undefined symbols: a mixed install (the plugins from one SatDump build, `libsatdump_core` from another) can make every staged plugin fail to dlopen, and SatDump 1.2.2 then loads `/usr/lib/satdump/plugins`, the drivers among them. `ldd -r` prints the undefined symbols but exits 0, so a guard must read its text; a plugin resolving a symbol the `satdump` executable exports (a driver among them) would then be refused, and the check would have to keep those symbols by name (the task 29 review, 2026-12-16).
  - The SatDump launchers read a plugin's `loader` with `readelf -Ws` (`loadable`), every symbol table; `readelf --dyn-syms` is the dynamic table dlsym reads, so it would match dlsym exactly. `objdump -T` and `nm -D` already do (the task 29 review, 2026-12-16).
  - With no ELF tool on the host (`readelf`, `objdump` and `nm` all absent) the SatDump launcher says its plugin directory holds no loadable plugin, as though the plugins were broken; it should name the missing tool instead (`loadable`, `modes/lrpt_decode.json` and `modes/apt_decode.json`) (the task 29 review, 2026-12-16).
  - A watch whose policy lists modes explicitly still tries to start a listed packet rider: `fitting_rows` and `start_direct` (`crates/zeta-core/src/node/watch.rs`) filter only on `startable()`, which a packet rider is, so the start is attempted and `job_attach`'s refusal is logged. `identify_band` can likewise take an identify run's band width from one. No shipped watch lists one (the task 30 review, 2026-12-16).
  - `swap_graph` holds riders without a `Drop` guard: `hold_attached` runs around `graph_put` (`crates/zeta-core/src/node/mod.rs`), so a `graph_put` future abandoned by its client (a websocket or HTTP one gone) leaves riders with `relaunch = true` on records that read `Running` with no run. A `job_stop` then a `job_restart` recovers them (the task 30 review, 2026-12-16).
  - `identify` publishes a packet rider among its `skipped_band` or `unavailable` candidates, the skip sitting after those `candidate()` calls (`crates/zeta-core/src/node/identify.rs`), while dropping it as a startable row it would otherwise try. A row proved only by `job_attach` should appear in neither list (the task 30 review, 2026-12-16).
  - The `pcap` test's replayer (`crates/zeta-ext/src/packet_riders/replay.rs`) accepts the first connection on its loopback packet port without authenticating it: another local process connecting first gets the capture and the check times out (the task 31 review, 2026-12-16).
  - A `pcap` check killed before its replayer's TCP accept leaves its scratch directory behind and an orphan replayer blocked in that accept: the 60 s hold starts only after the accept, so nothing bounds the wait. A later check is not confused by it (each scratch directory's name is fresh, so its release files are not the old run's), but the directory and the process remain until the replayer is killed (the task 31 review, 2026-12-16).
  - A `pcap` case reads its rider's cumulative lag count after the event wait (`crates/zeta/src/modes_check.rs` ~994), so a lag that fell after the first matching event was already compared: a stall over about 1.28 s retries a case that passed, and two such stalls report it as not conclusive. The count noted at the event's publication would separate them (the task 31 review, 2026-12-16).
  - The `pcap` case's feed-length message truncates seconds (`crates/zeta/src/modes_check.rs` ~733): 6001 packets at 5 ms each print as taking 30 s, beyond a `within_ms` of 30001. Milliseconds would read right (the task 31 review, 2026-12-16).
  - The `pcap` check releases its packets when the parent's packet stream has any subscriber, not the rider's own (`attach_and_read`, `crates/zeta/src/modes_check.rs` ~966): its `receiver_count > 0` holds only while the rider is the stream's sole subscriber. A node-level subscriber added later would take the first packet, and the rider's first event would be a later one. The release should wait on the rider's own subscription (the phase 56.6 review, 2026-12-16).
  - A `pcap` case whose rider lags before any matching event gets no retry: `attach_and_read` waits for the event first and reads `lagged_frames` only after it (`crates/zeta/src/modes_check.rs` ~996), so a lost packet that was the case's only event times the case out and fails it as a case, not as a lag. A lag count read during or before the wait, or a timeout that retries when a lag was seen, would cover it (the phase 56.6 review, 2026-12-16).
  - Remote ID from a real parent is unverified: `onair-rx` is not installed on the build host, so no real Wi-Fi beacon, NAN frame or Bluetooth LE advertisement has gone through `remote_id_decode`. The fixtures follow the spec and TShark decodes them cleanly, but the parser and the fixture writer are the same author's reading of it (plan 56 task 32, 2026-12-16).
  - A NAN fixture made independently of the parser, a real OpenDroneID capture, carrying a service info and at least one optional field (plan 56 task 32, 2026-12-16).
  - Which of the two the OpenDroneID reference stack sends, the service descriptor or the vendor attribute: both are read, and no capture says which one its packets carry (plan 56 task 32, 2026-12-16).
  - A Location message's direction reads every raw value above 179 as unknown, and its vertical speed cannot encode a climb of 31.5 m/s, since raw 63 means unknown (plan 56 task 32, 2026-12-16).

## Models: a bench across models, guide wordings and decision modes (plan 55)

From the operator, 2026-12-07: which local model suits the node, which wording of the system prompt holds across model sizes, and whether a typed one-pass decision ("system-one") helps the classifier. Spec `docs/superpowers/specs/2026-12-07-model-bench-design.md`, plan `docs/superpowers/plans/2026-12-08-model-bench.md`. Built: `scripts/agent-check.py` and `scripts/agent-check/` run the agent cases and typed decision cases across models and guide styles on any OpenAI-style endpoint, with `zeta ask --guide-file` and `zeta modes check --keep` beside it; `--report` prints the tables. The docstring of `scripts/agent-check.py` is its manual. Later, sized from its results:

- Better guide styles: the standing research. Each wording is a file beside the node's own guide; run the bench on a new one and keep what holds across model sizes.
- Decision cases that a model can answer: the first live pass (one model, both arms, 2026-12-08) scored 0 of 14, almost every answer `unknown`. The state is a bare line of measured features, and nothing tells the model what each mode looks like. Options: put each mode's expected features (from the mode rows) beside the measurement, ask narrower questions (voice or data, burst or continuous), or take `unknown` out of the choices. Until then the decision tables measure the case design more than the model.
- The first full bench run (four models, three guides, 2026-12-08): the two models that ran passed 26 to 30 of 33 on the node's own guide and the examples guide; the terse guide helped the larger and hurt the smaller (`job_start` cut off at 4096 tokens). `classify-span` hit the turn limit on the larger model under every guide, and `conflict-is-reported` failed most often on the smaller.
- A rerun of the two models the tool schemas had blocked (2026-12-09, after the fix) proved the endpoints now take the tools, then spent its time on known failures: on one model the node's own guide (about 102k tokens with the tools) exceeds the 64k context the model is served with, so all 33 runs were refused, and under the shorter examples guide most cases looped to the 32-turn limit, two minutes each. Stopped at 44 of 198 runs. Ways to make a run cheaper:
  - One run per case first, three only where a model and guide look competitive (the operator's call: it changes what a result means).
  - A lower turn limit for bench runs (passing cases take a handful of turns; a loop spends all 32): the operator's call, for the same reason.
  - A model swap empties the backend's prompt cache, so the first request on each model reads the whole prompt cold (35 to 38 s at about 100k tokens): keep each model's cells together, as the bench does now.
- A third decision protocol in the bench, `decisions`: `POST /v1/decisions` takes `input` and a list of typed questions (a choice names its `choices`). Seen on a proxy that also serves `systemone`; the answer shape is not yet read.
- The tracked `decide-cases.json` was made with the classify band sized from the expected mode's row; the generator now uses the capture's whole rate (mode-blind). Regenerate the tracked set on purpose from `zeta modes check --keep` captures (needs the mode programs installed), then re-check the dsp baseline.
- The classifier's later steps as a stronger baseline: the bench scores only its first-step answer, which names a mode where a quick in-process decode proves it.
- Bench, the tests: `scripts/agent-check.py` is now about 1,780 lines, most of them its self-tests (`bench_self_test`, `endpoint_self_test`). They drive its CLI (`main`, `--from-capture`, `--make-decide-cases`), so they stay there; the run's own checks could move beside `bench_run.py` once the harness hooks are narrower.
- Open question (the operator's call): `--from-capture --mode` accepts only the mode rows the scratch node loads, which is the built-in set. Should it also accept the operator's own `--modes-dir` rows? The scratch node reads no `--modes-dir` today.
- Bench: the probe covers the agent cells, one request per model and guide. The decision arms (`chat`, `decide`) get no probe, so an endpoint that refuses a decision request is still asked case by case; a probe per decision protocol would cut that.
- A models view on the page: the model's name and status, and a picker. The page shows nothing about the model today, and the endpoint and model are fixed at node start.
- A decision operation in the node, if decisions help the classifier.
- Voice cases, and later signals cases, as new case kinds.
- Chrome's built-in model as an in-page option: parked by the operator on 2026-12-07.

## Docs: the cleanup end to end (plan 54)

From the operator, 2026-12-05: the docs feel "vibe coded"; make them polished and professional. Spec `docs/superpowers/specs/2026-12-05-docs-cleanup-design.md`, plan `docs/superpowers/plans/2026-12-05-docs-cleanup.md`. Diátaxis layout read on GitHub (mdBook later, `SUMMARY.md` ready), STE-lite style, a glossary, the missing pages, eight concept diagrams in one style, a doc lint, and a before/after agent check on the generated guide. Rulings: one run, one landing; fail forward. Later: approach B, an mdBook site (the node could serve it at `/docs`).

- Move the explanation sections of scan-a-span, transcribe-a-channel and run-a-second-decoder into concepts; merge the two span pages (scan-a-span and sweep-a-span-with-a-scan overlap). From the final review: scan-a-span is 243 lines, and transcribe-a-channel holds "The speech chain".
- The agent check's handler-choice case passes 2 of 3 on the current guide against 3 of 3 on the old (`scripts/agent-check.py`, gemma-4-12b, `ed19b54c`). From the cleanup round 5 spike:
  - The failing run never reaches `job_start`. It loops on `modes_list` refused as `invalid operation: missing field`: the model leaves out the `null` fields (`{"family": "amateur_digital"}`, `{"state": "ready"}`), then sends `{}` unchanged 22 times until the turn limit. The old guide's runs made the same first two calls, then sent `family` and `state` together.
  - Copying the mode's `outputs` into `needs` is now rare. It shows in 1 of 5 runs that reach `job_start`, against 11 of 13 before the `needs` sentence of the final review.
  - Two text changes did not move it. The `modes_list` note saying to send all three fields passed 0 of 3. The `other` error's retry sentence, naming the JSON form, passed 2 of 3, call for call as without it. Neither was kept.
  - A larger model was not tried: the shared endpoint holds one model at a time, and loading one would unload the node's own.
  - Next: `modes_list` now reads a missing `family` or `state` as `null`, as it reads `role` (the operator's decision, 2026-12-06; this commit). After this change: 2 of 3 (gemma-4-12b); the failed run no longer loops on `modes_list` but stopped at `job_start`, its call cut off at 4096 tokens (`call_cut_off`). The second idea is PARKED by the operator (2026-12-06): the agent loop ending or redirecting a run that repeats a refused call unchanged.
- On this model the allow gate, not the model, holds the job-ownership rule: with the old guide the conflict cases never reached a stop; with the new one some runs tried `job_stop` or `replace` before the field-craft fix, and the gate refused every one.
- The CLI, `zeta-mcp` and `--source-node` take only `http://` URLs, so they cannot reach a node behind a TLS proxy; `docs/how-to/secure-a-node.md` sends them through an SSH tunnel. An `https://` client is the fix.

## Alternative handlers for a mode (plans 42 to 47)

From the operator, 2026-11-20 and 2026-11-21. Spec: `docs/superpowers/specs/2026-11-21-alternative-handlers-design.md`. A mode may be decoded by several handlers (its row's own decoder, or a program a handler file describes, OnAir first), a policy picks one, and Send to runs another beside a running job with their subjects merged and marked.

- **Plan 42** (`docs/superpowers/plans/2026-11-21-alternative-handlers.md`): on main; live acceptance passed (`UAT.md`, plan 42). Handler files (`handlers/onair.json` embedded, `--handlers-dir`), `modes_list`'s `handlers`/`handler`, the policy (`handler_policy_*`), `job_start.handler`/`needs`, `handler` on records, events and captures, packets from programs (`pcap`, and dump1090's Beast output on the ADS-B row), `mode_s` (USER1, 148) and `docs/wireshark/zetasdr.lua`. `onair-rx` itself lives outside the repository.
- **Plan 43** (`docs/superpowers/plans/2026-11-21-send-to-siblings.md`): on main; live acceptance open (`UAT.md`, plan 43: none of 43.1 to 43.7 run yet). `job_start.beside` + `handler` (a sibling on the running job's band, `group` on both records, a retune moving the group), the job menu's Send to, Capture packets via and Decode's handlers, siblings folded in the job list with `N/min` and `N subjects`, the merged subject with per-handler marks from the theme (`--c-handler-1..4`, `--handler-style-1..4`, `--c-differs`, `theme.json` `handlers`). Left: plans 44 and 45 below, a ranking by measured results (which handler heard more), and stopping or replacing a group in one operation.
- **Plan 44** (`docs/superpowers/plans/2026-11-22-capture-decode.md`, design note `docs/superpowers/specs/2026-11-22-capture-decode-design.md`): on main; live acceptance passed but for 44.5, a restart mid-replay (`UAT.md`, plan 44). `capture_decode { capture, kind, handler, packets }` and `zeta capture decode` replay a stored capture's whole set through a mode's handler as a leaseless job marked `replay`, its events on a `replay` feed with the recording's times; it proves nothing live and never resumes; Explore's capture rows have Send to, and a capture's replays are one subject group. Left, one line each:
  - A band inside the capture (a narrow mode at an offset in a wide recording): the replay takes the capture's own centre and width.
  - An unpaced replay: a program fed faster than real time loses frames today.
  - A replay superseding the signature its own capture taught: worth having, a later call.
  - A handler flagged as unable to take a replay (none known).
  - Replaying a capture held by another node other than through `--node`.
  - The packet capture's lead is a timing assumption, not a handshake: the capture is started before the first sample by timing, and the replay does not wait for the capture to confirm it is recording.
  - Explore's Send to sorts by the row's name, not its short label.
  - The refusal of a mode whose graph has no `channel` stage to replay into is neither in the op doc nor tested.
  - A stopped replay's count can miss events the decoder flushes while it is cancelled; the tally's doc does not say so.
  - A hung program with `packets` takes about 7 s of the 8 s drain bound, leaving the packet drain little room.
  - A `packets` job attached late to a running replay drops what was already decoded without a word: a context note would show it.
  - Explore's title lookup fetches the whole `capture_list` for each new capture; a lookup by id would do.
  - The page's replay feed handler ignores `lagged`, so frames lost to a lag go unnoted.
  - On a node with no replay feed, the page asks for `/streams` every 2 s for as long as it is open, as the source feed does.
  - Send to's widths read in kHz (`needs 2000.0 kHz`), where MHz reads better for wide rows, and its success note names the mode's id, not its label.
  - Explore's Send to popup paints after an await: a job menu opened meanwhile is painted over (a sequence token and a dwell cancel fix it); its viewport clamp is duplicated from the outline menu's.
  - The Send to button does not toggle its popup and has no `aria-haspopup`; the popup is empty when `modes_list` fails.
  - A job attached to a replay: a `graph_put` of it is refused with the replay's own wording (`a replay's graph is its mode's`), and its record has no `context.replay.captures`, so keyed subjects from it (none today) would group under the named capture, not the set's first.
  - A local `zeta capture decode` whose wait runs out prints the record still `running` and exits 2; the record is stopped with the no-resume note at the next `serve`. Not documented.
  - Wording: the op doc's replay sentence ("its events carry the recording's own times", where "its" means the job) and one 146-character doc line in `ops.rs`.
  - Test hygiene: the `events.log` check can pass on an empty log; the 8 s drain test and the two-handler page scenario have thin margins on a 2-CPU runner; the no-lead test passes without the fix; the attach-failure stop path is untested; ui.py sorts by code point where the page uses `localeCompare`; no scenario closes the popup by an outside press or Escape, or chooses across a poll.
- **Forensics: a recording's subjects back on the map** (from the operator, 2026-11-22). Not planned. Gist: rework a stored recording after the fact (its bits, another handler, a replay) and put what that recovers on the map, for a craft that is no longer tracked and may no longer be shown: its track drawn over the live map, dashed and in a style of its own so it is never taken for live, the popup naming the recording and its time; live tracks untouched. Plan 44 call 18 keeps replays off the map entirely; this is the later stage that lets them back on, marked. Limit to state in a spec: a burst capture is seconds long, so a recording rarely covers the minutes before a craft was lost.
- **Playback from `events.log`** (from the operator, 2026-11-22; the alternative path to the item above). Not planned. Gist: the node already logs every position it decoded live, with its time and job, so a subject that has dropped off the map can be drawn again from the log with no recording at all: its logged track over the live map in the same not-live style, at once or moving at the original pace.
- **Craft type on the map** (from the operator, 2026-11-22, later). Not planned. Gist: a marker drawn by what the subject is, from what its mode already decodes: ADS-B's emitter category (light, heavy, rotorcraft, glider, UAV, ground vehicle), AIS's ship type, a radiosonde; one small icon set the themes can restyle, falling back to today's dot when the type is unknown; live and replay alike.
- **Plan 45** (design note `docs/superpowers/specs/2026-11-22-onair-bus-modes-design.md`): on main; live acceptance 45.1 passed, 45.2 to 45.6 open: they need live AIS, APRS, POCSAG or ACARS traffic and a sonde (`UAT.md`, plan 45). `handlers/onair.json` serves ten more modes through `onair-rx` 0.2.0: events for POCSAG, FLEX, ACARS, VDL2, HFDL and the RS41, DFM and M20 sondes; events and packets for APRS (AX.25) and AIS (NMEA over UDP port 10110), beside ADS-B. A handler entry may carry `const` (row fields given a constant), which OnAir's ACARS entry uses for `crc_ok`. Left, one line each:
  - The HFDL fixture and a test for the DFM row are missing, so `modes check --handler onair` has run for the other eight and not for these two; their entries are validated only.
  - `onair-rx` writes a byte above 0x7e as `\u00XX`, so a UTF-8 comment arrives as Latin-1 characters.
  - A hermetic test pinning the field maps: today only the check that needs the `onair-rx` binary covers them.
  - The live CPU cost of the wide input (UAT 45.5): one check run of `pocsag_decode` took 0.36 s user CPU by OnAir against 0.06 s by the row's own decoder, over about 1.4 s wall fed faster than real time; a total of one run, not a rate.
  - The DFM `id` form (`DFM-<n>`) was taken from dfm09mod's source and is unconfirmed on a live DFM.
  - FLEX's `secure` page type (OnAir's `type`) is outside the row's `kind` enum (`numeric`, `alpha`, `tone`, `binary`).
  - A DFM's first events differ between handlers: OnAir waits for the serial, while dfm09mod emits `DFM-xxxxxxxx` meanwhile.
- **Plan 46** (design note `docs/superpowers/specs/2026-11-22-onair-callback-modes-design.md`, approved 2026-11-23): on main; live acceptance passed but for 46.3, RDS beside the node's own, and 46.5, OnAir in the node-wide ranking (`UAT.md`, plan 46). `handlers/onair.json` gives OnAir as a second handler, events only, for RDS, DMR, P25, M17 and DVB-T, through `onair-rx` 0.3.0's polled path (a line when a call, a group or a lock is new or changed): RDS groups with the station's name and text, DMR, P25 and M17 calls (DMR's talker alias as `alias`) and channels, and DVB-T's lock and signalling with its service list (`services`), which the row's own program does not give. No speech and no picture: a handler job has no audio stream, so listening to or transcribing such a job is refused (`onair-rx` decodes no speech at all), and the node-wide handler ranking passes over a handler that lacks an output the row's own decoder gives. `modes check --handler onair --strict` passes for the four with a synthesised capture. Left, one line each:
  - The DVB-T entry passes the job's band as `--width`, which `onair-rx` takes as a hint: the widest of 8, 7, 6 and 5 MHz that fits in it is tried first (8 MHz for the row's default band), and the others follow in turn for about 2 s of input each. So a short `capture_decode` replay of a multiplex narrower than the job's band can miss a lock that is there: a 7 MHz multiplex needs more than about 2.3 s of capture to lock and a 6 MHz one more than about 4.3 s (measured on the wrapper's generated multiplexes at 10 MHz; 5 MHz not measured), and a replay shorter than 2 s that never locks gets one `locked: false` event, at its end. Passing the width as fixed (`--bandwidth`) would cure it, once the job knows the multiplex's width.
  - Analog video (`video_decode`) is left out of `handlers/onair.json`: no single input rate both locks a full FPV swing and keeps real time on an empty channel. Measured through a scratch node for 30 s each: at 8 MHz the check passes and noise costs 0.79 of a core, but a full 8 MHz swing never locks; at 16 MHz the full swing (without a sound subcarrier) locks only weakly, 9 to 17 dB with dropouts, and noise costs 0.94 of a core; at 20 MHz it locks at 46 dB, but on noise OnAir's FM search needs more than a core and the node skipped about 21000 input frames. It needs a way to bound the receiver's search on an empty channel, or a narrower contract (the check's low swing only).
  - `dvbt_decode` has no check on the node (its row has no synthesised capture): a test pins its field map against two recorded lines of the wrapper, and `onair-rx`'s own test locks it on OnAir's generator; a real multiplex is UAT 46.4.
  - DVB-T's margin was measured on a 12-core host only (`onair-rx` 0.87 s a second locked, the node 0.24 beside it); on two cores it is unmeasured.
  - DMR by OnAir on live traffic (UAT 46.2): a call's first event trails the row's own by about 2 s, so a call of a second or two gives its two events together at its end; and in six minutes OnAir gave three short calls the row's own decoder did not, by radios both had heard. Not looked into: whether those are real short transmissions the row's own misses, or pieces of a call OnAir's log splits; and whether the wrapper can write the first event sooner than OnAir's call log names the radio.
  - Nothing tells the operator that the node-wide ranking passed over a handler that gives less (`handler_policy_set` answers the policy as stored, `modes_list`'s `handler` shows `builtin`); a note in the job's context or in `handlers list` would.
  - The order of two handlers that give less, both named in the node-wide ranking, is not total (`modes/policy.rs`, `pick`): the better-ranked of them takes the other's place, so it can go ahead of an unnamed handler that gives as much as the row's own when the other sits earlier in the list (handler files are listed by id). It needs three handler files to arise, never excludes a handler and leaves the mode's own ranking alone. Gist: put "gives as much" in the ordering key, after in-process first, and the ranking's position of a named lesser one after that; the prose then says named lesser handlers follow the full ones in the ranking's order.
  - `onair-rx`'s open test gaps: two `CallLog` branches have no selftest (the same key twice in one snapshot; members changing in the poll that ends the call), and neither `--bandwidth 7` on an 8 MHz multiplex nor the width cycle wrapping from 5 back to 8 MHz is scripted.
  - Row fields OnAir does not give: DMR `origin` and `fid`, P25 `mfid`, M17 `codec`, the frame and error counts, DVB-T `cell_id`, `offset_hz`, `clock_ppm`, `ripple_db` and `resyncs`. DMR's `origin` and M17's `codec` could be read from OnAir's snapshot (DMR's link, M17's type); `mfid` and the cell id OnAir never reads.
  - A handler's `cs16` input clamps at full scale: a file capture recorded above it (a synthesised one at unit power) is clipped, and DVB-T then locks with a low SNR and no service list (the measurement's capture had to be scaled by 0.25).
  - A handler entry has no notes field, so the measured costs live in `docs/how-to/run-a-second-decoder.md` instead of beside the entry.
  - The new modes write text as UTF-8 (a new writer in `onair-rx`) while the bus modes of plan 45 still escape each byte above 0x7e (plan 45's line above); moving those to the new writer changes their bytes, which plan 46 left alone.
  - DMR data messages and location reports by OnAir: its snapshot holds them and `onair-rx` skips them; a non-goal of the note.
  - P25 trunking (site, adjacent sites, control channel messages): OnAir's snapshot holds it; a non-goal of the note.
  - P25 phase 2 by OnAir: a non-goal of the note.
  - DVB-T2 by OnAir: a non-goal of the note.
  - Teletext and captions from a DVB-T multiplex: a non-goal of the note; a teletext service is listed only as `kind` `data`.
  - A third possible offer to OnAir, bus emitters for its voice, broadcast and television receivers so plan 45's generic path would serve them, is described in `onair-rx`'s `UPSTREAM.md`; nothing sent.
- **An audio output for handlers** (deferred from plan 46 by the operator, 2026-11-22). Not planned. Gist: a handler job carries events and packets only, so a DMR, P25 or M17 call decoded by a handler can be listed and not heard or transcribed, and a start that needs audio passes over every handler. The parent spec (`2026-11-21-alternative-handlers-design.md`) already names `audio` as a handler output. One mechanism for any handler program, not OnAir's alone: decoded speech as PCM into the job's audio stream, DMR's two slot voices and `audio_policy` included. OnAir decodes all three modes' speech itself.
- **Picture frames and a transport stream from a handler** (deferred from plan 46, 2026-11-22). Not planned. Gist: two further outputs a handler program cannot give today: decoded picture frames (analog video; OnAir's receiver offers the newest frame only, by polling) and a transport stream as a stream kind (DVB-T; OnAir's receiver hands over 188-byte packets). Each needs its own design; the transport stream meets the item below on a program row's binary output.
- **Plan 47** (design note `docs/superpowers/specs/2026-11-23-onair-only-modes-design.md`, the operator's rulings of 2026-11-23): on main; live acceptance passed but for 47.6, with no TETRA or GSM-R carrier in reach so far (`UAT.md`, plan 47). Eleven rows with `decoder: null`, which only a handler runs (`zigbee_decode`, `thread_decode`, `wisun_decode`, `ble_decode`, `lorawan_decode`, `zwave_decode`, `wifi_decode`, `tetra_decode`, `gsmr_decode`, `lte_decode`, `dvbs_ip_decode`), served by `onair-rx` 0.4.0 with packets for Wireshark and a Decode entry on the page each; every row carries `content: network_traffic`. No mode missed the listing bar (LTE is listed with `--drop`). Left, one line each:
  - **Nothing reads `content` yet.** The field states a fact about a row (`network_traffic`) for a policy to read: who may start such a row, or capture or view its packets. That is the framework in "Policies" below.
  - **A Decode entry for every row, made from the rows themselves.** The page's box menu writes its entries out one by one (plan 47 added eleven); a row without one is reached through "Decode across this band" and a capture's Send to.
  - **A richer Bluetooth LE line:** the device only today (address, name, signal); the PDU type, the advertising channel and the advertising data are in the packets and not on the line.
  - **What the receivers lack a switch for** (`onair-rx`'s `UPSTREAM.md`, nothing sent): Wi-SUN's channel and bit rate on the hub, and handing over decoded frames without a report; an offline switch and a flush for TETRA, GSM-R and LTE (the wrapper waits on `busy()` and pads the last stretch with zeros); a search for LTE told which carrier to look at (it costs about 1.1 cores at 20 MHz, even for a 1.4 MHz carrier, and does not keep real time without `--drop`); a bound on DVB-S's symbol-rate search and its GPU probe.
  - **Non-goals of the note, as left:** decryption (no key is loaded or passed); what the receivers do not decode (Wi-Fi's higher rates, Bluetooth connections, traffic to a terminal on TETRA, GSM-R or LTE, DVB-S2X); following a hopping network by retuning, and more than one channel of a one-channel receiver per job (a second job is a second channel); speech, picture or a transport stream from a handler; synthesiser families for these protocols and a second carried patch to OnAir.
  - **Costs on a two-core host are unmeasured** (the figures are the build host's, 12 cores, loaded), and 20 MHz of Wi-Fi or LTE on a radio that holds the rate is UAT 47.4 and 47.5.
  - **Tests wanted:** a watch with default modes picking a row with no decoder; an operator `onair.json` (`--handlers-dir`) serving one; a relaunch keeping a capture's stored `content`; a retune passing the new `$bandwidth_hz` to the relaunched program; a wrong-signal run in `onair-rx`'s `test/only.sh` (one mode's scene into another mode); the page's hide path (an entry whose row is not listed) once every row exists.
  - **A handler-less record on a row that became decoder-less** relaunches with the stand-in's reason (`the row has no decoder of its own`) rather than the row's own unavailable reason.
  - **`only.sh`'s `t_sample` window checks nothing for Wi-Fi:** its scene has a tenth of a second of noise either side, inside the check's 0.5 s slack.
  - **Bus-path blocks follow pipe read sizes** in `onair-rx` (the polled path gathers whole blocks, the bus path does not), so a bus mode's `t_sample` can differ between a file and a pipe.
  - **Wi-SUN's `--drop` frame-log matching** can take an older identical entry of the receiver's log for a frame, giving it that entry's channel and rate.
  - **`wisunLines` returns nullptr silently** when the receiver has no frame log; a line saying why would help.
  - **`only.sh`'s `taskset -c 0,1` needs CPUs 0 and 1:** on a host or container without them the check fails, or no longer runs on two CPUs, rather than saying it skipped.
  - **`mnc` is written as a number** by the cell modes, so a two-digit `01` and a three-digit `001` read the same; an `mnc_digits` member, or the MNC as text, would keep them apart.
  - **`onair-rx` 0.5.1** closes three lines of plans 45 and 47 (the wrapper's `release-0.5.1`): a bus mode gives its receiver what it holds at the end of its input, a DVB-S line is locked only at a finite rate from 100 kBd to 100 MBd, and `rssi_db` is written to one decimal. It is built on a local branch of the wrapper's repository and not yet published or installed for the node's account; those are the operator's steps (the node's version floor stays 0.5.0). What it leaves: only Wi-SUN's receiver is flushed, and the other bus modes are padded with a second of zeros (up to about 1.2 s more at the end of a replay, cut off after 3 s of wall time); the DVB-S rate guard is tested on its predicate only, since a generated signal cannot make the receiver's timing loop report a bad rate; and other float members of the bus lines, such as `snr_db`, still carry many decimals.
  - **No test of LTE's pci-only line** (a cell whose MIB is not read yet): only the whole cell is checked.
  - **OnAir's TETRA subject key on a carrier that is not the cell's main one** is the measured frequency, so one cell can show as two subjects (UAT 47.6 watches for it).
  - **UAT 47 findings (2026-11-24, live on the field host):**
    - **Every advertisement and beacon is an event:** a Bluetooth LE job gave about 65 events a second, a Wi-Fi job about 10. Worth a per-device rate limit (a line when a device is first heard or changes, then one every few seconds) in the wrapper or the row, so the event log does not grow this fast.
    - **Identify misses a hopping Wi-SUN network:** the trial runs on the one channel measured (about 150 kHz), and the network hops, so the trial sees too few frames in its dwell and gives `no_frame` where a 2 MHz job decodes at once. Try the row on its own `band.bandwidth_hz` around the signal (as `as_asked` does for DVB-T), or let a row ask for a wider trial than the measured signal.
  - **A live look at 5 GHz Wi-Fi (2026-12-04, the field host's B210):**
    - **A station with no access point in view shows nothing.** The row's events are the frames an access point is read from (beacons, probe responses, FILS discovery), so a job whose packet capture fills at 40 frames a second has no event, no subject and nothing on the waterfall, and reads as a dead job. Wanted: a line for a transmitter heard without its network (the sender's address, the frame types and a rate-limited count), or at the least the job's context carrying the count of good frames, so the page tells a working receiver from a silent channel. It is also what a parser of broadcast frames that come from no access point (drone Remote ID in beacons and action frames is one) would need: such a parser reads the packet stream, not these events.
- **Two offers to OnAir** (from plan 45, nothing sent). Not planned. Gist: the Wireshark hub's sink (`Hub::setSink`, written as `patches/0001-wirecap-hub-sink.patch` in `onair-rx` with its test, which must first be built once in OnAir's own test build) and receivers passing sample time to `Hub::publish` (described, with its 16 call sites, in `onair-rx`'s `UPSTREAM.md`). OnAir takes focused pull requests with a test and a DCO sign-off, from the operator's account, so each waits for the operator's word. The parent spec's third patch (a pipe-reading file source) is dropped: the raw file source is a plain read. The operator's fork of OnAir exists (2026-11-24); its `main` is OnAir 4.6.0, ahead of the a63c3a8 that `onair-rx` builds against, so an offer is rebased onto the fork's `main` and its test rebuilt there first.
- **Plan 42 follow-ups**, from the branch's last review. One line each:
  - **A hand-written graph row naming `external_decode` is listed with `packet`** (`template::outputs`) while its launch gives it events only: the mismatch `nbfm_demod` has.
  - **Events on tcp with packets on stdout:** stdout is not read until the event port connects, so a program writing packets first can block on a full pipe.
  - **Plans and sets resolve the handler outside the source's gate**, and more than once per start.
  - **The page falls back to the mode's union `outputs`** for a handler its cached `modes_show` does not list, and that cache never invalidates, not even at a `modes_reload`.
  - **A handler entry with no `output.fields` map** passes the program's raw keys into the event unfiltered and skips the subject-key rule (true of program rows too).
  - **Test coverage wanted:** a retune re-choosing a handler; recovery re-choosing one; identify, a watch, a set and a plan starting a mode whose own program is missing through a handler file.
  - **OnAir's non-ICAO (DF18) addresses read as plain hex** and can merge with an ICAO address of the same digits in subjects (plans 43 and 45).
  - **Diagnostic events of a mode-row job** (clock timing, constellation, squelch) carry no `handler`.
- **Beast sample-time stamping.** A packet from dump1090 takes its events' time, the start of the latest input block, so frames within one block share a time. Beast frames carry dump1090's 12 MHz sample counter: anchoring it to the first block's start would give each frame its own sample time in the capture. Not required by plan 42; worth it when captures are compared frame by frame against another receiver.

## Cleanup: the rounds of small debts

`docs/superpowers/plans/2026-11-17-cleanup-spike.md` sorts the sections below by size into rounds: Round 0 (the XS sweep), node and worker fixes, small features, the page, and the deferred review minors. A section stays here until its item lands. Round 4 (`docs/superpowers/plans/2026-12-06-cleanup-round-4.md`, the operator's pick of 2026-12-06) takes fourteen of the quickest: a lockfile, a speech error, five test flakes, a read-only burst store, learned rows on supersede, two modes fixes, a runner-up quirk and a page op timeout. Round 5 (`docs/superpowers/plans/2026-12-06-cleanup-round-5.md`) took the restart and lifecycle fixes and the channel bank under 2 Msps. Round 6 (`docs/superpowers/plans/2026-12-06-cleanup-round-6.md`) is done (2026-12-07): load-flaky tests found and fixed at the cause, state lost at a stop, a restart, a cancel or a capture move, and a sweep of misleading messages and stale text. Its leftovers are under "Left from cleanup round 6". Round 7 (`docs/superpowers/plans/2026-12-07-cleanup-round-7.md`, the operator's pick of 2026-12-07) is done (2026-12-08): the ways a stop is undone or lost (a stop of a failed job, a replace of a watch, a stage that ignores its cancel, a retune settled on the node's own task), a watch's `on_restart` policy, a quick sweep, and the node-side foundations for wide, handler-decoded data modes (`--bursts-dir` for unpinned captures, a handler's lost input counted, a replay's events logged, `modes_reload`), with the wrapper's `onair-rx` 0.5.1 and the handler-only rows checked on a host that has it. Its leftovers are under "Left from cleanup round 7". Round 8 (`docs/superpowers/plans/2026-12-19-cleanup-round-8.md`, the operator's pick of 2026-12-19) is done (2026-12-19): a replace of a watch that deadlocked across radios, the Subjects pane with many jobs, a signature accept's copy under the signature gate, a private `--bursts-dir`, and a failed job's row and its context notes on the page. Its leftovers are under "Left from cleanup round 8".

## Left from cleanup round 2 (2026-11-18)

One line each, from the round's reviews:
- **Signatures:** a row file the node never wrote, kept on a retract or delete, logs an "outlives its record" warning; quieter would be to warn only for a row the accept generated. The page's note on a delete has no page test.
- **Plans:** the page scenario for groups shows the menu and the request, not a group starting (the page test node has no source that captures the UHF CB channels). The UHF CB groups are also spelled out in four docs, where pointing at `channel_plans` would not drift. The box menu drops a group with no channels.
- **Modes:** P25 looks its vocoder up on each call, M17 once at start.
- **FM broadcast:** the mono and RDS checksum pins compare exact float bits, so they follow the C library's `sin` and `atan2`.
- **Docs:** three design documents under `docs/superpowers` still name a network operator beside a pager frequency; field craft no longer does.

## Left from cleanup round 3 (2026-11-19)

One line each, from the round's reviews:
- **Fit:** the box menu's plan rule is still capped by the box drawn (the line says `capped by the box`), where the outline fit's is capped by the capture only; if a narrow drag over a voice channel should start at the channel's width, cap it by the capture there too. Two overlapping plans give no plan rule rather than a pick. Closing the menu during a fit does not stop its second measure (the own band after a wide box found nothing): it is started and stopped anyway.
- **Fit:** where a fit keeps the width because the measured run reaches past the job's band, a plan channel wider than the job still widens it, whatever was measured: with real traffic on a neighbouring channel inside the measured box, the job widens over the neighbour and later fits keep it. Widen to the plan's width only when the run fills the band, not when it merely reaches past it.
- **Fit:** on the keep paths a plan width cut by its cap can come out no wider than the job (the source's record missing) or even narrower (a stale capture record), and the line then names the plan where `kept` decided. Take the plan branch only when the capped width is still wider than the kept one.
- **Fit:** `dcClause` says a box no wider than 50 kHz is measured unmasked, but the node masks part of a 25-50 kHz box that holds the capture centre off its own centre, so the "no signal" note can leave out its DC clause.
- **Drag:** the overlay's rect is read once per drag, so a scroll or resize mid-drag skews the selection (negligible so far).
- **Overlays:** under `dir rtl` a ribbon's accent border moves to the other side (cosmetic); the name `overCap` in `overlays.js` now means "no feed".
- **Rollback:** a page older than this round reads `radio_policy` and `radio_prefer` only from `zeta.radio_prefs`, which this one moves into the shared store and deletes, and every other shared policy only per tab: after a rollback the agent's radio policy starts from `focus` with no preference list, and a policy set since in one tab is not seen.

## Left from cleanup round 4 (2026-12-06)

One line each, from the round's reviews:
- **Signatures:** a supersede now does the row file's removal and a modes reload under the signature gate (a std mutex) on a runtime worker, once per superseded record, as accept and retract already do; a slow reload holds that worker.
- **Signatures:** a signature superseded before this round keeps its `learned_<id>` row (no sweep at open, since a read-only node must not delete files); `signature_delete` removes it.

## Left from cleanup round 5 (2026-12-06)

One line each, from the round's reviews:
- **Serve:** nothing tests that `serve` calls `Node::begin_shutdown` at its signal (the two tests call it themselves); a test that tells needs the fake worker under a real `serve`. UAT R5.1 checks it on the field host.
- **Bank:** a move tuned back after tuning the port (`widen_locked` refusing a band that leaves a holder outside, or `job_retune`'s tune-back when the graph will not expand, `retune.rs`) relaunches only the bank-path runs that failed while the holders were marked; one that reads the other band's block only after the marks are cleared ends `failed` with "capture band changed" or "channel bank bin closed". Relaunching every marked holder once the port was tuned would close it, at the cost of a gap for runs that did not need it. A marked run is relaunched for any failure but its source's fault, not only the band change: a typed band-change error from the channel stages would let another failure end the job as it would without the move.
- **Restart:** a restart writes its new graph as `running` and keeps that until its launch records it, so an external `job_context_merge` or `set_held` (`node/mod.rs`; another watch's `set_held(None)`) that lands between the graph's write and `record_running`, followed by a shutdown that cuts the launch, writes `stopped` again. Routing every whole-record write through one helper that gives a record's on-disk state would close it. A stop in that window is not tested either (nothing can hold the launch there).
- **Restart:** a sink restart caught by the shutdown whose launch still succeeds, on a source whose port survives the signal, takes `relaunch`'s cancel arm (`watch.rs`), stops the decoder and persists it `stopped` (older than the round).

## Left from cleanup round 6 (2026-12-07)

One line each, from the round's reviews:
- **Stop:** the stop's bound (`STOP_BOUND`, round 7) covers a job's graph stages only. A controller's task (a watch's, an identify's, a choose's, a scan's or a self-sweep's) is still waited for with no bound, since its end stops the jobs it started (`supervise`, `node/launch.rs`).
- **Tests:** `a_packet_output_closed_by_the_programs_own_end_is_not_noted` (`zeta-ext`, `tests/external.rs`) failed once in round 6's full gate on a loaded host, waiting 10 s for a packet, and passed on the rerun. Cause not found.
- **Stop:** a process exit while a `job_stop` of a failed watch, a replace of the watch, or a watch's teardown, still waits on another source's gate leaves that decoder not ended: the tasks that end it (`drop_kept`, the mark repeated in `release`, `node/watch.rs`) stop with the runtime, and the decoder can resume at the next start with no owner.
- **Soapy:** the tune-window fix has no deterministic unloaded test, and `drained_at` (`source.rs`) is not reset on the two other reopen paths: a rate change refused as too narrow, and the restart after samples ran ahead of the clock.
- **Retune:** a move whose caller is dropped inside its lease move (the port's tune in `retune_locked`, `retune_group_locked` or `widen_locked`) is still settled only by its marks' drop (`MoveMarks`, `node/retune.rs`): the elastic jobs a finished tune displaced are not relaunched, and holders that did not fail run on as they were. Round 7 moved what follows the lease move onto the node's own task, so a caller dropped after the lease move leaves nothing held; the window left open is a caller dropped while the port's tune is in flight.
- **Modes:** where the GSM-R row's range (918 to 925 MHz) overlaps the TETRA row's last one (915 to 921 MHz), classify ranks `tetra_decode` over `gsmr_decode` whatever the signal is. Checked in round 7 on the generated GSM-R capture retuned to 919 MHz (the capture's own centre is outside TETRA's range, so this is the overlap tried by hand): both rows score the centre term alone, 0.4, because the measured layer-1 label (`fsk`) matches neither row's modulation (`gmsk`, `pi4dqpsk`) and the bandwidth term misses both (each row's nominal width is 2 MHz), and the tie goes to the family order (`two_way` before `cellular_rail`), so `tetra_decode` was tried and `gsmr_decode` did not make the five rows tried. A TETRA capture at 919 MHz ranks `tetra_decode` first and `gsmr_decode` next, but by that tie alone. A fix would be a width or modulation term that tells a 200 kHz GMSK carrier from a 25 kHz one, or a tie broken by the row's `min_hz` against the measured width; the scoring was not changed in round 7. The watch's pick between the two rows was not run. The operator's ruling of 2026-12-08: score on width. A row carries its carrier's own width (200 kHz for GSM-R, 25 kHz for TETRA), apart from the width its job captures, and a row whose carrier width fits the measured width outranks one whose does not. Every row gets the term, not this pair alone; a later round takes it.

## Left from cleanup round 7 (2026-12-08)

One line each, from the round's reviews:
- **Watch:** a decoder restarted (released) while the failed watch's bound is already ending its entry does not take its riders with it: the bound ends them as the watch's. The window can last as long as the stop bound for each earlier entry. The prose says riders go with their decoder without exception.
- **Watch:** the tests of a released decoder's riders and of its `choose` use operator `measure` jobs as stand-ins, so the owned branch for a real `choose` is not run, and no test restarts a real attached job through the attached-job restart path.
- **Stop:** the plugin host allows about 4 s for a stage's stop (a 2 s write grace, then a 2 s wait, `zeta-plugin`'s `host.rs`), against the 5 s bound: a thin margin.
- **Captures:** a crash between a move's index write (a pin's, or an accept's stage) and the removal of the volatile file leaves that file in the volatile directory with no record naming it. Nothing sweeps for such a file, so it holds memory outside any budget until a reboot.
- **Captures:** `capture_unpin` of a slice a running `choose` holds releases that hold, so the slice can expire under the `choose`. Document it, or make unpin change only a keeping pin (the unpin a signature's release does has the same reach).
- **Captures:** with `--bursts-dir`, `iq_read`'s `path` is the capture's meta file and the samples are no longer beside it, so a SigMF tool opened on that path does not find them.
- **Captures:** a node start still reads a modes directory it cannot read as empty, with no line (`json_files`, `modes/mod.rs`), and rebuilds an index from an unreadable bursts directory as empty the same way; only `modes_reload` reports the first.
- **Captures:** the index's temp file is not synced before its rename (`persist`, `bursts.rs`), so a power cut shortly after `capture_pin` answers can leave the samples in the state directory with an index that says unpinned. The open then corrects the meta from that index, and the capture may expire.
- **Captures:** at an open, a record whose volatile samples are gone is dropped whatever its `pinned` says, inside one count. A pinned record with volatile samples exists after a pin by an older binary (a rollback, then forward again): name pinned losses apart from the rest. On an index rebuild (`record_from_meta`), a meta whose volatile samples are gone is skipped, and its meta file stays for good.
- **Captures:** no run on a real tmpfs yet: the volatile store's reboot is modelled in tests by deleting a temporary directory. `UAT.md`'s R7.5 checks it, if the operator turns `--bursts-dir` on. The field host's node has it on since 2026-12-08, on the shared-memory tmpfs; the reboot half of R7.5 is still open.
- **Tests:** `UAT.md`'s R7.3 runs only with the decoder on a second radio (`decode_on: free`): on the watch's own radio the restart needs the radio, and the relaunched watch drops the stopped decoder at once. Say so in the check's text.
- **Watch:** a running watch whose kept decoders were restarted and later stopped by hand did not keep a decoder on those signals again in about five minutes, and its signal list no longer held them, though both were still on air; a new watch on the same band kept both within a minute. Seen once, in round 7's acceptance run. Find whether a released or operator-stopped decoder leaves its signal marked as handled.
- **Events:** a replay's lines share `events.log`'s 32 MiB rotation, so a large replay can push live lines out sooner. A separate replay log, or a limit, is a question for the DVB-S sprint.
- **Events:** anything that later reads `events.log` (a playback, subjects seeded from the log) must skip the lines marked `replay: true`; a plain `events tail` now parses every line of the log to hide them.
- **Modes:** the page learns of a `modes_reload` only when the page itself is reloaded.
- **Agent:** the node's agent may call `modes_reload` with no allowance (the round's plan ruled so), and may name a `handler` on a job it starts without the `handler_policy` allowance. Whether either needs a gate is the operator's call. It may also `job_restart` a watch's decoder under the default `on_restart: release` with no allowance: that ends the watch's `choose` child and takes the decoder out of the watch's care for good, while every stop sits behind the stop allowance. The operator's ruling is wanted.
- **Agent:** a pinned capture counts against no retention budget, and the node's agent may call `capture_pin` with no allowance. A model that pins again and again grows the state directory without bound. A count or size limit on the agent's pins, or an allowance, would bound it.
- **Agent:** the page has no switch for the `handler_policy` allowance: it is granted only with `zeta ask --allow-handler-policy` or in the `/ask` body.
- **Stop:** `forced` is cleared only by `job_restart` (`launch.rs`). A job that failed with `forced` and is relaunched by its source's heal, or resumed at a start, carries the note while it runs.
- **Retune:** in `move_capture`'s refused arm (`retune.rs`), a shutdown during the afters answers the shutdown's message, not the conflict. Build the error in the caller, as `job_retune` does through `after_refused`.
- **Tests:** the watch `on_restart` tests' negative checks sit behind fixed sleeps (3 000, 2 000 and 2 500 ms). They cannot fail by host speed, but on a slow host they can pass before the thing they guard against could have happened. Wait for a positive mark first, as the bound-race test does.

## Left from cleanup round 8 (2026-12-19)

One line each, from the round's reports and reviews:
- **Watch:** where a watch's start of a job is cancelled (the cancel arms of its launches, and `release` for a pending job and a proof's verdict job), a job on another source is stopped as a gated stop though that source's gate is not held, so that radio is not idled until its next job. Never a wait.
- **Identify, choose:** a trial cancelled as it starts (`start_child`, `identify.rs`) on a shared lease is stopped plainly (`stop_trial`), and that stop waits on the source's gate with no bound, since the trier is a controller. It is reached only when the choose's own stop was not gated.
- **Choose:** a standalone `choose` with `start` starts its verdict's job by a `job_start` (`start_task`, `choose.rs`), which takes the source's gate: a `replace` of that choose that holds the gate while the start waits would wait on it. A choose cancelled before its start starts nothing.
- **Tests:** no set suite can run a watch that places a decoder (its test radio sends no IQ), so a `set_start` with `replace` over such a watch is proved by a stop that holds both gates, not by the operation. `TrialGuard::stop` (through `stop_idle_later`) and `Gate::Elsewhere` have no test. No test fails if `Op::SignatureAccept` stops staging its copy off the gate: a guard needs a test hook on `signature_gate`.
- **Signatures:** an accept still holds the signature gate on the caller's worker for the row's write and the modes reload (as "Left from cleanup round 4" says of a supersede). Only the copy left it.
- **Captures:** a pin that fails after its move leaves the samples in the state directory, unpinned; they expire under the budget. A `capture_pin` of a listed capture whose volatile file is gone answers `unknown capture`.
- **Subjects:** the label rule (`label`, else `name`, else the kind) is written twice, in `subjects.js` and `explore.js`.
- **Jobs:** the rows of the `ended` fold are flat, with no watch or set grouping.

## UI: per-footprint layout in theme.json (`footprints`)

Spec 4.6 of plan 26. `layout` in `theme.json` is footprint-independent today; an optional `footprints` object (keyed `wide`, `narrow`, later others) overriding `layout` per footprint is reserved and the loader refuses the key. Build it with the first per-device layout (a phone or a wall display), not before.

## UI: a node-level default theme

Declined 2026-11-03: the stored theme is per browser (`view set theme`), `console` is the fallback. Revisit if asked for a node-wide default.

## UI: plan 26 deferred minors

Loader: a startup line splits a folder name at `@`; the required-field slice in `theme_json.rs` repeats the struct's fields; nested font errors name `fonts.<x>` not `fonts[i].<x>`; built-in bytes are copied twice at load; `--animation` custom properties are renamed like animation properties; resource strings outside `url()` (`image-set("...")`, `src("...")`) are not checked; the lexer collects `char_indices` (about 16 MiB for 1 MiB of css); a future `web/themes/` directory would be shadowed by the theme route; each theme request copies its bytes. Page: an unparsable `rgba()` ground reads as transparent and text alpha is dropped; gradient-only grounds are unknown to the contrast checks and the light checks skip `--ok`/`--accent` on the overlay, the axis ticks and the badge; `canvas()` is effectively white. Built-ins: cyberpunk uses yellow for error, pin tag and selected graph node, squelch tags collapse to a box in the job row, 9-10 px Orbitron is marginal and the chamfer rule catches every input; psytrance has `--error` equal to channel 3 and `--ok` to channel 2, gradient-clip text has no fallback colour, the side pattern is nearly invisible and Comfortaa tags are 10 px; terminal's fallback cursor shows only on an unfocused empty line and bracketed actions truncate `fm_demod` to `fm_de...`; vibecoder tints "stopped" green like running, gives the thin segment the speaking glow, truncates the kind badge and embeds Inter and JetBrains Mono twice (about 1.06 MB). Tests: the screenshot diff pins `data-colour=1` so channel colours 2-6, the graph view, collapsed panes and speaking/hot states are not covered, and its steady-state replace is page-wide; `theme_hooks` adds the `.speaking`/`.hot` classes itself, so those assertions are vacuous; `.job[data-state=failed]` and `.dot.open` are documented but not asserted; the motion positive control only asserts non-empty and the hit test has one point; no permanent `.thin` rail test; no at-rest diff for cyberpunk and terminal after their menu selector change; a broken console override and the ask-path `themes_dir` pass-through are untested; weak-signal headroom on psytrance's violet noise is unverified on real traffic.

## Scan: the HackRF's spur grid coincides with the quarter-step shift

From the HackRF run on the field host, 2026-11-01 (plan series "Plan 15 status"). The HackRF One has spurs on multiples of 4 MHz whose level depends on the tune: a 3-bin spike at +4 MHz (and mostly -4 MHz) of 21-37 dB when tuned to 444, 460, 476 or 492 MHz, ±8 MHz spikes on the edge bins of every 16 Msps row, a +2 MHz spike at 462 and 470 MHz, a comb every 100 kHz around 480 MHz. The scan's quarter-step shift at a 16 MHz step is exactly 4 MHz, so one grid's +4 MHz spur lands on the other grid's centre and is painted where that grid masks its DC: the survey shows a grid of peaks that moves between sweeps (the plan's failure sign) that no mask width fixes. Wanted: a per-device spur list the scan rows mask as `masked` ranges (offsets from the tune, as the HackRF's are, plus absolute frequencies as the B210's 402.0245/402.1505/402.9005/403.1494/403.8996 MHz are: the watch's `spurs_hz` is the absolute half), measured once per device by a `zeta soapy survey` over a quiet span and kept with the source record; and a step or shift that is not a multiple of the spur spacing on a device that has one (15 MHz steps, or a shift of a third). The B210 showed no such grid.

Plan 36.1 made the shift a quarter of the stride (the usable fraction of the capture, 4.5 MHz for a HackRF's 20 MHz capture at 0.9), so it is no longer a multiple of 4 MHz by construction; the entry stays open until a HackRF sweep on the new grid shows whether the spur still lands on the other grid's centre, and for the per-device spur list.

## Soapy: the HackRF's read timeouts at 1 Msps

From the same run. At the 1 Msps UHF CB pin `stats.timeouts` climbs about 8 per second (71 → 412 in a minute) with the rate reading 1.1 % fast and no overflows; at 2 Msps and up it stays at 0. The HackRF is under its 2 Msps minimum there and the driver's read times out between blocks. Harmless so far (the jobs ran) but the counter is useless as a health signal at that rate: either read with a timeout scaled to the block duration, or capture at 2 Msps and decimate for a 1 MHz pin. The 1 Msps capture's channels get a bank once there are 20 of them (cleanup round 5).

## Lease: follow-ups to widening a held capture

`source_ensure` with `widen` moves a held capture and restarts the holders on it, `source_fit` narrows it to them again, and `source_set_capture` makes the widest capture a source's habit (2026-11-12). Left open:

- A widened capture is not kept across a restart: the jobs resume on their own bounding capture unless the source's policy is `widest`.
- `job_start`, `job_retune` and `set_start` take no `widen` of their own: a caller widens with `source_ensure` first, then starts the job inside the new capture.
- The gap is unmeasured on real hardware: how long each stream is silent across a rate change, and whether an external decoder loses more than the frames in flight. The first live widen answered in 0.7 s for nine jobs, with nothing listened to and no frames counted.
- The page offers the widest capture the view asks for; it does not offer a middle rate, and under `widest` it offers a move of the capture when the view is dragged past its edge, each a restart of every holder.
- `source_fit` always fits to the jobs, whatever the source's policy: under `widest` it narrows too, and nothing re-applies the policy to a held capture short of a widen.
- `widest` is the source's full rate at its own depth. A policy naming a rate (or a fraction of the full rate) would let a host with less CPU take a middle course.

## Lease: keep a lone job's capture centre off its channel

From plan 15's non-goals, 2026-10-31. A demodulator's or decoder's own capture centre sits on its channel, so the receiver's DC spike lands in the channel (the same problem the scan grid had; a one-off demod read it as a 59 dB carrier on 2026-10-23). Keeping the centre off the channel needs the lease manager to know the capture's minimum width before it tunes, which the capability record does not carry, and the offset depends on the notch width plan 15 measures (`SCAN_NOTCH_HZ`: its live acceptance's figure is this gist's input). Its own small plan after plan 15. Seen live 2026-11-01 on the B210: after `replace` moved the last fm_demod to 477.466 MHz the capture centred on it, putting the DC spike on the channel.

## Speech: a Whisper server over the network

`--stt-url` is built (a multipart POST of the utterance to a Whisper server). Left: an utterance is 16 kHz mono 16-bit PCM, up to about 480 kB sent as one burst, and on a slow uplink the upload time counts against the 30 s busy window. Measure it (UAT.md, "Speech over the network"). The upload format (FLAC, 8 kHz for narrowband voice: CB audio is 3.4 kHz wide) is revisited later, and then as a **probed capability of the speech server**, not a hard-wired flag: the node finds out what the server accepts (its formats and rates, and its languages and models, which `--stt-url-model` and `--stt-url-languages` hard-wire today) and picks the cheapest format it accepts without a quality loss. Not built yet.

## Speech: swappable gate stages, chosen by policy

From the operator, 2026-12-08: "should we have VAD swappable and default selectable based on policy?", in line with the graph-editor direction ("Architecture: fan-out ..." below). Not planned. Gist, size M:
- **The problem, measured on the field host's transcript log (3 weeks, 19 839 utterances):** broadcast FM was 93% of the audio sent to speech (about 89 000 s from 9 jobs). Most of it was music, and its lyrics came back as transcripts. `vad` is an energy gate and RNNoise passes singing, so nothing in the chain tells music from speech. The CPU backend kept up: no `busy` or `queue` drops, p99 2 s from an utterance's end to its transcript.
- **Neither alternative gates well alone.** A neural VAD (Silero, TEN) finds speech boundaries best and cuts squelch tails, carriers and noise bursts, but it passes singing. A speech/music classifier over a whole utterance (AudioSet-style speech, music and singing classes) rejects songs best, keeps a talker over a music bed, and finds no boundaries. Best together: the VAD cuts, the classifier drops music-dominant utterances (counted, as `short` is).
- **One generic mechanism, not a VAD switch:** a slot in an expanded graph (`denoise`, `vad`, a new `gate` after it, later the speech backend) with named alternatives. An alternative is a built-in stage or a plugin stage, so Silero can first be an external plugin through the Python SDK with no node code. The default comes from policy, the way handlers and `speech_level` work: the mode row's default (`wfm_demod` gets the music gate; `am`/`nbfm`/`ssb` a neural VAD with a per-mode threshold, since weak AM speech must not be dropped as noise), the node-wide ranking (as `handler-policy.json`), and the job, set or `job_attach` override, kept in the record so a restart or retune resumes it. A not-ready alternative is passed over with its reason, as a handler is. `graph_put` already swaps a node by hand; the slot makes the swap named, durable and visible as a slot with choices in a node editor.
- **Measure before choosing defaults:** record a broadcast FM station and a voice channel, run each gate over them, count the lines kept and lost against a listen. Measured offline 2026-12-09 on 36 min of broadcast FM (three stations, mostly music) against 72 operator-labelled 4 s snippets: the energy gate passed 34 of 43 music snippets, a neural VAD alone 9; an AudioSet classifier scoring each utterance and keeping it at speech >= 0.3 passed none of the music and kept all 22 speech and speech-over-music snippets, after the energy gate or the neural VAD alike, and cut the audio sent to speech by 84-86%. Keeping only when speech outscores music lost promos over a music bed. So the first slot to fill is the classifier after `vad`; a new VAD is optional. Left: a cheaper classifier than the 87M-parameter one used, and narrowband voice.
- Related, size S: the backend's 4 calls at once (`STT_CONCURRENCY`, `socket.rs`) is hard-wired. Make it a node setting before adding a GPU backend.
- Related, size XS: a daemon whose listen backlog is full fails the job instead of dropping. `exchange` (`socket.rs`) retries a connect answered with `EAGAIN` once after 200 ms, then returns `Unreachable`, which `transcribe` counts as an error; two in a row fail the stage. A daemon that serves one request at a time refuses concurrent connects: seen 2026-12-08 when 4 test clients at once got `EAGAIN` from the field host's daemon (the node's own calls were not hit that time). A full backlog is the shared daemon being busy, as `Busy` is: drop the utterance with `reason: busy` (or retry within the 30 s queue wait), not fail the job.

## `wfm_demod` stereo: blend, the switch, the mix

`stereo: true` is built (cleanup round 2), with a hard switch to mono under a pilot SNR threshold. Left:
- **Blend:** scale L-R down with the pilot SNR between the two thresholds instead of switching, as receivers do, so a fading station narrows rather than snaps to mono.
- **The switch is a hard step:** L-R turns on or off at one sample, with no crossfade; a short ramp (tens of ms) would hide it.
- **A mix skips a stereo input** (`job_context.mix.skipped`) rather than downmixing it, so turning Stereo on for a station in a running mix drops it from the mix; the mix could average the two channels, as `denoise` and `transcribe` do.

## Jobs: a conflict on a controller's child offers a retry that is refused

Cleanup round 0 refuses `job_retune`, `graph_put`, `replace` and (while its owner runs) `job_stop` of a job a controller started, naming the owner. Left:
- A conflict whose holder is such a child (a watch's identify trial or capture) still offers `retry with replace: [<child>]`, and the page draws it as a button; the retry is then refused naming the watch. The conflict should name the owner instead, but the lease manager does not know a holder's owner: it needs the owner registered with the lease at launch (`record_running`) and cleared on release, and the conflicts `ops.rs` builds itself (channelised, a set's busy and decide conflicts) covered too. A watch's trial may sit on a source the watch does not hold, so `replace: [<watch>]` there is refused as not holding the source: decide what the retry offers then.
- A standalone `identify`'s trial children carry no `owner`, so they are not covered.
- While a watch restarts for its own `graph_put` it is briefly stopped, and a `job_stop` of its child passes in that window; the next run then finds the child stopped rather than re-adopting it.

## Node: stream sockets are a fixed pool

One open page held 12-16 of the node's 16 stream slots (`max_ws`); a second page got `stream refused: too many stream connections` on every stream and could not paint (the B210 live run of plans 15/18, 2026-11-01; the operator's page hit it again while agent `stream tail`s ran). The default was raised 16 → 64 the same day, and `zeta serve --max-streams N` (env `ZETA_MAX_STREAMS`) sets it. Still to do: per-client fairness so one page cannot take the whole pool. The page now holds one feed socket per shown source (plan 27).

## Feed: follow-ups from plan 27's final review

Found in the whole-branch review of plan 27 (2026-11-05); none blocks the feed, each is a known gap.

- Feed capacity: one feed's 256-frame buffer (BUS_CAPACITY) is shared by every job on a source, so a burst on one decoder (adsb_decode sends one event per Mode S message) lags the whole feed and triggers a full re-seed of every squelch dot. A larger capacity for feeds would keep one busy decoder from costing the page its gates.
- Stale dots while the feed is down: the page keeps squelch dots and counts every job on the shown source as watched while its feed socket is closed, so a feed down longer than the fold idle age can fold a channel on stale evidence. Gate `activity().watched` on the feed being open, or clear the dots on close.
- Out-of-order job polls: agent.js `refresh` has no in-flight guard, so an older `job_list` landing after a newer one makes `ov.sync` forget a just-started job (its counter and gate reset). The feed's poll requests make it slightly more likely.
- A failed `job_context` seed read is marked gateless and not asked again until a lag, a reconnect or a graph change, so a transient error leaves that row without a dot. Retry errors on the next sync instead.
- Test nits: no test that `unregister` clears the feed table and the unfed set; attach.rs's feed drain stops on `Lagged`; no websocket test of `lagged` on a feed socket; `feed_skips_unfed_streams_other_sources_audio_and_node` (`stream.rs`) checks that a mix's event frame reaches no feed with a fake mix provenance rather than a real mix job.
## Modes: HFDL ground stations as origins

Plan 35 gave VDL2 and ACARS a `subject.station`; HFDL (`hfdl_decode`) is left out. dumphfdl splits a station's frames across an SPDU (`spdu.src`) and LPDUs (`lpdu.src`), its ids are integers, and the row's `gs_id` names the addressed station on a downlink and nothing on an uplink. Before `subject.station` can hold, the row needs output pointers covering both PDU types and a numeric key.

## Aircraft links: deferred minors from plan 30

- ADS-C over the X.25/ATN half is not mapped.
- The VDL2 fixture is unrecorded until UAT, and so is the HFDL one (Task 8 was skipped: no Kiwi reachable from the build shell).
- The ADS-C tag wrapper is confirmed only on the fixture: the slot index varies (the map lists slots 0 and 1) and the altitude unit (feet) is from the ADS-C spec.
- `--source-position` is per node start, not an op.
- The merged table's `Via` lists protocols, not job ids.
- In a merged group keyed by `reg` the ICAO address is shown nowhere (vdl2's `icao` is its key, not a column).
- A 200 `/status` page from a Kiwi without a usable `gps=` is neither counted nor diagnosable.
- The `$center_khz` first-frame wait has no direct test.
- A string that trims to "" is kept as "".
- An older federated node refuses a plan-30 node's `source_list`: `--source-node` from an older binary rejects the unknown `position` field (as `ring` and `worker` did before it). Either both ends upgrade together, or `zeta-source-node` parses `SourceInfo` leniently.
- `NodePort` reads the remote source's `position` once, at open: a far Kiwi's GPS fix or a position set on the far node later is not seen until the source is reopened. A local `--source-position` wins over the relayed one.
- The fake-program checks assert no `summary`, and HFDL's only the uplink.
- No scenario covers a merged group's member dropped by `subject_drop_s` (Review Focus 4).

## Fit: the layer-1 label of a weak voice carrier (partly done in plan 49)

Plan 49 made layer 1 burst-aware and took the channel noise's share out of the envelope, so a weak FM voice over no longer reads `am`. Left: an `fsk` read of a weak voice over is still possible by rule 3 (speech with two strong lines), and picks `fm_demod` as `fm` does; a fading over reads `unknown` (in "Left from plan 49").

## UI: the classify retry knows only `too_old`

The page's classify retry (`menu.js`, the `reclassify` function) handles `too_old` alone: a `gap` from the ring (a span that crosses a break in the capture) shows as a plain error, and the retry from `earliest_ns` can itself cross a gap. It could start from the newest run instead, and the footer's `ring N s` could show `ring.run_s`.

## UI: the popup menus, after the grouping

Built (cleanup round 3): both menus and the job row draw from one entry table (`actions.js`), the box menu's first level is What is this?, Listen, Decode, Measure, Plans, Capture and Send to agent, a job's is Fit, Width, its toggles, Mute in mix, Next and Stop; the decoder rows that fit the box by their `modes_list` widths and ranges come first in Decode and the others follow under `elsewhere`, and a job's menu offers only what its kind takes. Left:
- what plan 40's page (`docs/superpowers/specs/2026-11-15-selection-menu-design.md`) wanted and round 3 did not build: Decode entries made from the rows, not written out one by one in `actions.js` (so `dvbt_decode` and an operator's `--modes-dir` rows get an entry, and every row not ready is greyed with its reason, as only the handler-only rows are now); the entry's width from its row (`rowTuning` from `min_hz` and `bandwidth_hz` in place of `jobTuning`'s per-kind constants, a wide box capped at the row's nominal width, `videoRefusal` for every row); the footer showing a decoder entry's tuning, as the SSB entries do; and transcription as one view setting in place of the five Transcribe twins;
- the rows say where a decoder fits only as far as their data goes: `rds_decode` has no `range_hz`, so RDS stands with the fitting rows on any box, and the demodulators have no rows at all, so Listen is not ordered;
- a job's What is this? reads the newest 2 s of its band only on the shown source (the page has no time base for another source's ring), and its menu from the row plays the row's picked voice but its outline's the main stream;
- POCSAG and ACARS fit a box narrower than their row because the entries widen it: whether a tight box should put them under `elsewhere` stays the operator's call;
- the row's Stop and Mute in mix buttons are still their own code, not the table's `stop` and `mute` entries;
- `actions.js` and `menu.js` import each other (safe: neither reads the other at load), which a move of the kind constants out of menu.js would end.

## UI: a job's row on another radio links to its tab (2026-11-25)

From the operator, after running a set across several radios. Built the same day: a set's group in the Jobs pane lists every member whichever radio tab is shown (the summary still counts them per radio), and Clear stale beside Clear all drops the stopped and failed rows with no job stopped. Left: a row on another radio could link to its tab rather than open its menu there.

## Jobs: restart a stopped or failed job (2026-12-05)

From the operator: "can we add a 'restart' option to 'stopped' jobs?" Built the same day, with the operator's ruling that a restart keeps the job's id: `job_restart { job, replace }` (`node/restart.rs`), `zeta job restart`, and a Restart button on a finished row of the Jobs pane. Left:
- **The button goes with the row.** A finished row keeps its Restart button in the list, or in the ended fold once `finished_rows_s` has passed (a row that failed stays in the list until dismissed), for as long as the node lists the job. The node keeps the last 50 ended jobs, so an older job is restarted only from the CLI or the agent.
- **Restarting an input does not restart its riders.** An attached job that ended with its input keeps its own Restart, which works once the input runs.

## UI: a selected job lit on the waterfall

From the operator, 2026-11-01 (after the B210 day). Built in cleanup round 3: a running job's next steps (listen, transcribe, What is this?, identify, measure, watch on its band) in its outline menu's Next and behind its row's ⋯, from the one entry table. Left: selecting a job (a click on its row, tag or outline) should light it on the waterfall as a sticky selection, not only on hover (`hot` from plan 18 is hover-only), so the operator can see which job the next action applies to; and the wide footprint's tag has no menu of its own (the narrow one's long press opens the outline menu).

## UI: on-waterfall messages cover the newest columns

From the operator, 2026-11-01. Built: ribbons are raised in from the newest edge by a clear strip (`NEWEST_STRIP_*` in `overlays.js`: 15% of the layer, at least 120 px, at most 40%) and drift towards the oldest columns, so the newest columns stay visible; a long line is cut with an ellipsis. Left: the strip's box is a ribbon rule only, so the capture bracket, a watch's marks and the band controls over the waterfall still sit at the newest edge; the staircase lanes (below) share the layout code (`place`, `laneTop`, `ribbonsOverlap`) and read `off`, the inset from the newest edge, not a side.

## Feature: more digital decoding modes

From the operator, 2026-10-27. Today's decoders: APRS (AFSK1200/AX.25), POCSAG, RDS, ACARS (MSK), ADS-B (dump1090 via `zeta-ext`). The design's layer-2 list (spec 6.2) also names DMR, LoRa/MeshCore and RS41 radiosondes, none of which decode yet, and the field craft promises digital voice (DMR, D-STAR, M17) feeding `transcribe`.

Reference lists for a comprehensive target set: OnAir's 142 modes by family (`/Projects/ham/OnAir/OnAir/README.md`, "Modes"; every mode has a generated test signal), OpenWebRX+'s decoder set and SDRangel's ~45 plugins, compared in `/Projects/ham/CAPABILITIES.md` ("Digital modes / decoders"). OnAir's families (TV, broadcast, aviation, maritime, satellite, two-way, cellular/rail, pagers, IoT, weather/science, amateur digital, amateur voice, HF utility) are a reasonable grouping for ours.

Gaps, roughly in order of field value on a HackRF with a 2 m / 70 cm antenna in AU:
- Digital voice: DMR (4FSK 4800 baud, AMBE+2), P25 phase 1 (C4FM, IMBE), D-STAR (GMSK, AMBE), M17 (4FSK, Codec 2, open). Each produces audio, so `job attach --kind transcribe` works unchanged. Codec licensing: Codec 2 is free; AMBE/IMBE need `mbelib` (patent-encumbered, external process via `zeta-ext` like dump1090).
- Radiosondes: RS41 (GFSK 4800, 400-406 MHz), plus DFM, M10/M20. `radiosonde_auto_rx` and `sondedump` exist as external decoders.
- LoRa / MeshCore: 125/250/500 kHz chirps around 915 MHz. Chirp detection and header decode are feasible without the network key; payload stays opaque. Report, do not decode (field craft rule).
- FSK/MSK family: AIS (161.975/162.025 MHz, GMSK 9600), FLEX pagers (1600/3200/6400), NOAA/Meteor APT and LRPT (image), DSC on marine VHF ch70.
- HF digital via KiwiSDR: RTTY, PSK31, FT8/FT4 (`wsjtx` externally), WSPR, Olivia, CW.
- Trunking: control-channel following (P25, DMR Tier III) needs a second lease model: a voice channel hop per call. Big; out of scope for a first wave.

Status (plan 38): M17, P25 phase 1 and DMR decode, with their speech through `c2dec` and the operator-built `zeta-mbe`; D-STAR and the rest are in "Digital voice: the next rows".

Status (plan 16): modes are now rows (`modes/*.json`, operator rows in `--modes-dir`), so a new mode is a row plus its decoder, not an enum variant; in-crate decoders are graph rows, external ones program rows through `external_decode`, and each row carries its `classify`/`identify` hook and synthesiser test. Plan 17 needs from the synthesiser (`zeta-dsp` `fixtures.rs`, `zeta modes check`): generic `fsk`/`psk`/`ook` families (symbol rate, deviation or order, framing) so a row declares its test signal without new Rust, and the deferred echo impairment (multipath). Rows with audio-input programs also arrive then (`decoder.input.stream: audio` is refused today).

Original shape, now carried by rows: one job kind per mode, graph-expanded like the plan-9 decoders; external decoders through `zeta-ext` where a mature tool exists (dsd-fme / DSD+, radiosonde_auto_rx, wsjtx), in-crate `zeta-dsp` where the mode is small (M17, AIS, FLEX, RTTY). `classify` gains each mode's decode-to-identify (CRC/sync-word pass) and the catalogue entries gain their `decoder`.

Scope estimate: 300-600 lines per in-crate mode including fixtures and tests; 150-250 per external wrapper. A first wave of M17 + DMR voice + RS41 + AIS is a plan on its own.

## Feature: HF data modems — XARA (VARA HF), Mercury, BinModem (parked)

From the operator, 2026-12-05. Monitor these sound-card HF modems as decoder modes on the Kiwi. The node only receives, so running Winlink links through them is a separate feature that would need a transmit path.

- **What they are.**
  - Mercury (https://github.com/Rhizomatica/mercury): Rhizomatica's open OFDM HF modem from the HERMES stack. v2 is C on FreeDV's modulator code, with an ARQ link layer.
  - XARA: an open Rust modem that offers VARA's TCP ports. Its status is disputed (reported shut down; forks continue). vara-by-ear is an open decoder that only receives VARA HF.
  - BinModem (https://github.com/CasualArclamp/BinModem): a Rust dial-up softmodem. On air you hear only its V.ARC sound-card mode, or voicemodem (digital voice on its signal-processing code).
- **Spike first.** All three are link modems driven over TCP as one end of a session. Check whether each can decode a session it is not part of, reading audio on stdin and writing frames, before any spec.
- **Core gap.** Closed (plan 56, tasks 8a and 8b, 2026-12-13): a program row's `Demod` block (`zeta-core/src/modes/row.rs`) is `nbfm`, `am` or `ssb`, an `ssb` block running the `ssb_demod` stage under the start's `sideband` (the block's own its default, kept through restart, resume, recovery and retune). It serves every sound-card HF mode (ARDOP, FreeDATA, PACTOR monitors), not only these.
- **Rows.**
  - `vara_hf_decode`, with XARA and vara-by-ear as two handlers for the one mode (plan 42).
  - `mercury_decode`.
  - BinModem: identify only, unless its signals are heard on air.
  - A thin wrapper per program (the onair-rx and dvbt-rx pattern) where a program has no receive-only path.
- **Identify.** `signals.json` has VARA HF already. Add Mercury's OFDM and BinModem's V.ARC (bandwidth, carrier count) so classify and a watch can name them.

## Process: lessons for DSP and layer-1 fix rounds (2026-11-04)

From five fix rounds against the operator's 433 MHz OOK remote (the section below). Each cost a round or a wrong conclusion:

- **Real captures first.** Every round passed its synthesised tests and failed on air: the slicer's start-up seed broke three ways (an onset transient, a mostly silent first frame, a 73x pulse after silence) that no synthesised test held. Copy real windows from the node's burst store into `crates/zeta-dsp/tests/data/` and assert on them before changing code.
- **Test the chain the node builds.** A hand-built test chain ran early-late while `bits_graph` gave OOK M&M, so it proved nothing about the live job. Build test chains through `bits_plan`/`bits_graph`.
- **Sweep base against head.** A reviewer's ~110-case synthesised sweep through `measure_selection` (FSK, PSK bursts, POCSAG/APRS/ACARS, RS41, Mode S, AM, carrier, noise at 30/15/8 dB) found a 30x cost blow-up and new false `ook` labels the targeted tests missed. Make it a permanent test (today an uncommitted `probe.rs` under `target/tmp/review-ook-sparse/`) and run it on any layer-1 change.
- **Fix at the source.** The onset overshoot came from the shared `Levels` (fsk.rs); patching only the slicer left every other consumer exposed.
- **Verify live with a fresh capture.** A capture keeps the features of the binary that measured it, and `bits_start` reads them, so a layer-1 fix shows only on new presses. An op to re-measure stored captures would remove the trap.
- **Re-check thin margins.** The 8 dB off-level veto (2.7 dB over the worst real window), the 1/8 band-narrowing stop (exactly where the weakest window fits) and the 5 % whole-window refit threshold were set on eight windows and shipped without the final review: collect real windows across radios and SNR, and review them.
- **Mechanics.** Run gates with a private `CARGO_TARGET_DIR` and deploy from a copied binary (`ZETA_RELEASE=...`), since another session's `cargo test` swaps binaries in the shared target; the permission classifier refuses stopping the operator's jobs, so hand the operator the command; the worktree guard refuses compound shell commands, so keep helpers as script files.

## Bug: the bits chain does not recover a real OOK remote (first on-air test, 2026-11-04)

The operator's 433 MHz fixed-code remote on the field host's B210 (pin 435 MHz / 6.144 MHz): EV1527/PT2262 style at 433.882 MHz, about 30 kHz wide, 30-34 dB SNR; pulses 280 us (0) and 910 us (1) in a 1.25 ms bit, chip about 313 us (3200 Bd); a sync of one short pulse and 9.7 ms of silence (31 chips), then 24 bits, repeated about every 40 ms; code <button-code>, decoded by pulse width from the samples (every whole frame of both fixture windows). Captures on the node: the narrow set of job 01M6HTR8A8FK7E0P4G64RPPZTX (8 windows, 51.2 kHz at 433.882 MHz, layer 1 measured 3197 Bd) and the wide set of job 01M6HTNMP9ESVNSG6DXJPPE9DC (8 windows, 2.048 MHz at 433.4 MHz). Pin them before the store expires them, and copy one into a test fixture.

- Fixed offline (slicer seed, early_late for OOK); the live `bits_start` re-run on the field host is pending. On the node, `bits_start --modulation ook --symbol-rate-baud 3200` on the narrow set (job 01M6HTS9GDRVCNY236ZRPFDXWH) ran `clock_recover` with `algorithm: null` (the `bits_graph` OOK default then), which is Mueller and Müller on one channel, not early-late: it read 3199 Bd but never locked (error_rms 1.38). The slicer's eye_open was 0.04, the bits were almost all zeros, and the code's chip pattern matched at best 42/96 chips. M&M reads no timing across an OOK pulse's flat top, so `bits_graph` now gives every OOK chain `early_late`. Offline on the fixtures (`crates/zeta-dsp/tests/data/ook-remote-433882k-{1,2}`), `ook_demod` and early-late were sound: strobes read about 1.0 on and 0.0 off, error_rms 0.43/0.39, locked, and a fixed 0.5 threshold reads <button-code> on every whole frame. The chain still sliced to zeros there: the slicer seeded its upper level from the first frame's maximum, which held the demodulator's onset transient (4.7 against an on-level of 1). No symbol reached the midpoint, and the level never came back. The slicer now seeds by a 2-means on the first frame (falling back to its extremes when the frame shows one level). `a_real_ook_remote_decodes_to_its_code` runs the chain `bits_plan`/`bits_graph` build and reads <button-code> on 5 and 4 frames. The levels' drag is real but did not cause it (see the deferred minor below).
- Fixed (2026-11-04): `bits_start` built the chain around the capture's centre, so on the wide set (482 kHz off a 433.4 MHz centre) the resampler cut the signal away. A signal off the centre whose measured band reaches past the resampler's passband (offset + half the measured width over 0.45 × the chain rate; not on a `noise` label) now gets a `channel` stage at the measured centre (band the measured bandwidth × 1.25, at least 4 × baud), `job_context.bits.shift_hz` recording the offset.
- Fixed (2026-11-04): the B210 windows (`ook-remote-b210-{1,2}`, 61.44 kHz, measured 1110 Hz off the capture centre and 40 kHz wide, so `bits_start` takes the `channel` path) sliced to all zeros, and the node's `bits_start` over three such windows read only 4 whole frames. Not the shift: the `channel` stage and the 61.44 kHz rate were sound (the centred chain failed the same way, the HackRF window decoded). Each window opens on 20 ms of silence, so `ook_demod`'s levels settled on the noise and scaled the first pulse by the noise's range: one strobe read 73 against an on-level of 1. The slicer's 2-means seed made that strobe a cluster of its own (midpoint 37, every bit 0; the degenerate check then fell back to the extremes). Fixed at both ends (after review: a first fence on the seed clamped the true on-level when under 10 % of the first frame was on). The shared `Levels` sets the high level at once on an onset more than `ONSET_SPANS` (8) spans over it and follows the rising edge for `ONSET_PERIODS`, so the first pulse reads about 1. The slicer seeds by a 2-medians from the 3rd/97th percentiles (from the 10th/90th a 5 % on-cluster starts in the noise and no median leaves it), judges the degenerate case on the starting span, and clamps a level's update to one span past the levels. Every whole frame reads <button-code> (12 and 13 frames), `b210_windows_decode_every_whole_frame`.
- Fixed (2026-11-04): layer 1 measured the HackRF window (`ook-remote-hackrf-1`) at 1598 Bd, the 800 bit/s bit rate's second harmonic, and labelled it, and both 433882k windows, `fsk` (the instantaneous-frequency clusters counted the off samples' noise, which spreads across the band, as a second tone 2.5-8 kHz from the carrier), so a bare `bits_start` picked FSK. The FSK clusters now count only the samples whose envelope reaches half its 90th percentile (FSK's envelope is constant), and a two-level envelope whose on and off runs are whole multiples of one unit measures its chip rate from the run lengths (`ook_unit_rate`, the label's evidence `(runs)`; not when FSK tones show; the fitted runs at least half of all and the largest of the unit, 2× and 3× that fits kept, so a half or a third of the chip is not taken) before the cyclostationary line: all five windows read `ook` at 3195-3198 Bd, and `bits_start` with nothing given picks OOK at the chip rate (`bits_start_infers_ook_at_the_chip_rate_on_a_real_remote`).
- Open: on `ook-remote-b210-1` the centred chain (no `channel`) reads 10 of 12 frames and the shifted path `bits_start` takes reads 12; likely the resampler's 0.45 passband cutting a 40 kHz band at 24.6 kHz. Not investigated.
- Fixed (2026-11-04): the live `bits_start` on the narrow B210 set and on the HackRF decoded four of the remote's codes (`<button-code>`) with the clock locked, given `--modulation ook --symbol-rate-baud 3200`; the layer-1 fixes above make both unnecessary (to confirm live after deploy).
- Fixed (2026-11-04): a weak HackRF set (`ook-remote-hackrf-sparse-{1,2,3}`, one press of two buttons, 431/71/471 ms at 62 500 Hz, 20-34 dB SNR): layer 1 read the 800 bit/s bit rate from the cyclostationary line and `unknown` on two windows and `fsk` with no rate on the third, so a bare `bits_start` refused (`no symbol rate measured`), and given the rate it refused the third window's 56 580 Hz band (`... leaves the capture ...`). Measured: the burst gate was not the cause on the 431 ms window (it was not gated); in a 62.5 kHz band the signal is a few dB over the noise, so the whole-band gate cut 1 ms "bursts" out of the 471 ms window, its occupied band read 37-57 kHz of mostly noise on the shorter or gated windows, and in the 431 ms window's 6.6 kHz band the pulses read a third of a chip short and the gaps as much long, so the fit took two thirds of the chip (4791 Bd). Now `ook_unit_rate` fits the edge bias with the unit (`OOK_UNIT_MAX_BIAS` 0.3 units), tries 1.5x the converged unit too, sets its edges between the envelope's two levels (a 2-medians) rather than off its 99th percentile, narrows the band by halves to 2 kHz when the occupied band holds no fit (an FSK tone check on the occupied band first, the off runs 6 dB under the on runs at twice the narrowed band, and a rate at most the band), and runs over the whole window when the gate cut bursts; a rate from the runs carries no FSK or PSK order and labels `ook`. Every window reads `ook` at 3180-3210 Bd; a bare `bits_start` on each window of the set picks OOK at the chip rate (`bits_start_infers_ook_on_every_window_of_a_weak_remote_set`), the chain from the 431 and 471 ms windows' own features reads 9 frames of <button-code> and 8 of <button-code> (`a_weak_remote_decodes_from_its_own_measured_features`), and a padded band past the capture is clamped to what fits about the measured centre (the capture less twice the shift), refused only under the 4 x baud floor. The record's `bandwidth_hz` on such a window is still the noisy measured one (57 kHz): only the chain's channel is clamped.
- Open (minors from the 2026-11-04 review): the `Levels` onset jump (`ONSET_SPANS` 8) fires on one strong impulse in silence or over keying (commit it only when the next period's maximum stays past the bound, or only while the levels are the warm-up noise's), and in `fsk_demod` only `hi` jumps, so a carrier-led FSK burst's first symbols scale to about ±2; a first frame of 17 strobes or fewer seeds the 2-medians on its min and max (nearest rank at 0.03/0.97), so an onset outlier there is its own cluster again (a minimum seed length would close it); an on-cluster under about 3 % of the first frame still starts in the noise; the HackRF fixture has no chain-decode test and the 433882k chain thresholds (3 and 2 frames) sit under the 5 and 4 they read; `fsk_clusters` runs twice on a two-level envelope (`ook_unit_rate`'s guard and `measure_band_noted`): compute it once.
- The real captures (`ook-remote-*`) are the operator's and are not published; their tests read the expected codes from each capture's `zeta:expected` annotation and skip without the file. The public `ook-ev1527-synth-*` (the `gen_ook` example, an invented ID) run the same chains. Open: on the synthesised fob at 20 dB (51 200 Hz, a tenth of a chip of edge bias) the run-length fit reads 1600 Bd with 10 us raised-cosine edges and 4800 Bd with 40 us ones; the fixture uses 20 us, where it reads 3193. Another thin margin of `ook_unit_rate` to review with the ones above.
- A fixed-code OOK remote like this one wants a mode row (rtl_433-style pulse-width decoding) more than layer-4 bits: a `pulse_ook` stage measuring on/off widths and a row per common timing (EV1527, PT2262) would decode it directly.

## Feature: layer 4, working an unknown signal

From the operator, 2026-10-27. Plan 19.2 shipped the stages (`capture_in`, `resample`, `fsk_demod`, `psk_demod`, `ook_demod`, `clock_recover`, `slicer`, `correlate`, `bit_view`), `graph_start`, `bits_start` and the Bits pane; the playbook is "Working layer 4". What is left:
- Live chains by hand on a real capture (spec 9 item 3, after 19.3): the 404.025 MHz captures through `bits_start` and the Bits tab.
- LoRa chirp-rate detection in `measure` (an unknown 250 kHz chirp is reported unknown today).
- The `measure` upgrades 19.1 did not take: `measure` finds no symbol rate on short FSK bursts (the e2e fixture's captures had none, so `bits_start` needs `symbol_rate_baud` given), and better order estimates from constellation moments.

## Bits: deferred minors from plan 19.2

- A bits job's outline on its capture's source tab (it has source `node` and shows on no radio tab).
- `bit_view` decoding the likely line code (Manchester, NRZI) and re-running its candidates on the decoded stream.
- An 8PSK chain test (the BER tests cover BPSK and QPSK).
- `correlate` on `capture_in`'s segment boundary, when a sync straddles one.
- `resample` does not flush its filter at input end: a one-pass chain loses one symbol.
- The decision demods' shared levels release both levels every period, so a long one-level run drags the other (OOK silence without a seam, a long FSK carrier lead-in). Measured on the real remote: after each 31-chip sync silence the first pulse reads 1.33-1.43 instead of 1.0 (the on-level released to about 0.7); harmless to a midpoint slicer, so left as is.
- `eye_open` reads 0 on any outlier: use a percentile edge.
- `psk_demod` holds up to 5 x 4096 samples while its coarse estimate defers.
- A general fan-out (tee) for a node output; today one output feeds one edge.
- The Bits pane's minors: stale sync marks across a seam, a full redraw per event, `withCorrelate` matching the node id `slicer` rather than the kind.
- `bit_view`'s `hypotheses` off the async worker (`spawn_blocking`) so the window can grow again: `window_bits` is capped at 262144 because the analysis runs on the async worker (55 ms on 256 kbit framed, release).
- A `stream_in` root in `graph_start` names a stream id that changes per launch (a relaunch or a resume reads a dead stream): fail it at `graph_start`, or document it.
- A wider sync word hides a 16-bit sync followed by a constant header byte: the CRC search then cuts frames at the 24-bit word; try the CRC from each contained width.

## Feature: built-in rows for the layer-4 parsers

Plan 19.3 delivered `frame_decode`, frame rows, and the `frame_parse` parsers (`modbus_rtu`, `dnp3`, `iec101`, `iec104`), which an operator frame row reaches through `decoder.parser`. What remains (2026-11-08): built-in parser rows for dnp3, iec101 and iec104 were dropped, because a row with no centre is tried on every band in classify and identify, and iec104 has no check strong enough against noise. A built-in parser row wants a way to be excluded from blind scoring and chosen only by a signature match or by name; then each row gets its synthesiser test so `modes check` proves it offline.

Boundary (explicit, so a future session does not drift): this decodes clear, unencrypted, standards-based framing that the node is lawfully receiving. It never attempts to break encryption, never targets a specific operator's link as the deliverable, and emits no transmit path. An encrypted or proprietary payload is reported as `framed, opaque` with its length and CRC status, not decoded.

Scope estimate: the stage set about 1500-2500 lines in `zeta-dsp` with fixtures (synthesised FSK/PSK/OOK at known rates); `bit_view` heuristics 400-600; signature write-back 200-300; the `measure` upgrades 300-500. Two or three plans.

## Signatures: deferred minors from plan 19.3

- `matches` counts every classify, a `capture_classify` replay included.
- No decay of a learned signature's confidence (a spec non-goal).
- A hand `signature_propose` with a framing carries no CRC count, so it is 0.6 at most.
- The Bits pane does not show `frame` events (a `crc ok|bad` tag per frame row would).
- A learned row's `band.centers_hz` is one centre, so a link that moves channel scores only the signature.
- The IEC 101 fixed-length frame is not decoded.
- `frame_decode`'s `manchester` phase is chosen per segment by the sync hunt.
- `measure` recovers no symbol rate from direct FSK keying on the e2e fixture (7 of 8 captures), so a framed accept from such a capture writes no learned row (it needs a rate): improve FSK symbol-rate measurement (2026-11-08).
- Sessions whose outcome is proved are kept indefinitely, so `state_dir/sessions` still grows by one record per frame-row job that decoded a clean frame: the operator is to say whether they age out too.
- The demod/slicer chain loses bodies with long zero runs (the 11a iec104 vector does not decode end to end): a scrambled or bit-stuffed test vector, or a slicer that holds its threshold through runs (2026-11-08).
- `matched()` writes the record on every match, watch retries included.
- identify counts a learned match even when a decoder then proves the row.
- A panicked stage in `offline::run_chain` never unregisters its bus stream.
- Pins are left behind when an accept loses a race to a reject or hits an I/O error.
- One malformed allocation drops all of a capture's allocations in `signature_propose`.
- The page's event views show a frame job's `timing` and `bits` events as noise.
- Several proposals can be pending for one signal (a capture's 0.3 and a bits job's 0.9), and accepting both gives overlapping records: fold a new proposal into a pending one of the same band (2026-11-08).
- `LEARNED_MIN_SCORE` lets centre and bandwidth alone label a different emitter of similar width `learned`, after which the watch never captures it: require a rate or framing match too, or keep capturing learned matches now and then (2026-11-08).

## Signatures: a confirm before accepting a features-only proposal

A wrong accept is taken back with `signature_retract` or `signature_delete` (the page: Undo on the accept's note, Retract and Delete in the Explore pane's signatures). Perhaps also a confirm before accepting a features-only proposal, since its confidence is low and it labels by width and centre alone.

## Program rows on events

A program row whose `decoder.input.stream` is `event` (JSON lines of a running job's events, `frame` events included, on stdin), so an operator pipes a frame row to an external parser or handler, Modbus RTU being the operator's example (2026-11-06). Today only a plugin stage on a graph row takes event input.

## Architecture: a mode registry and a generic external-decoder adaptor

Open work left from plan 16's mode registry (delivered; see the plan series):

- **Feeds.** `sink` stage kinds for the standard feeds (APRS-IS, SBS/Beast, AIS NMEA, PSK Reporter, WSPRnet, KISS TNC) so results leave the node the way other tools expect.
- **Time.** UTC-slotted modes (FT8/FT4 15 s, WSPR 2 min, JT65 1 min) and TETRA need true block timestamps. DMR does not (plan 38): its slot timing comes from the sync patterns in the channel's own samples. The HackRF timestamp bug is fixed (plan 14); the 2 h clock run that would clear the WSJT family is still outstanding (plan series, "Outcome").
- **Trunking.** Span decoding is plan 31's (a watch with `modes`). Trunking (P25, DMR Tier III, MPT1327) needs a control-channel follower that starts voice jobs from control-channel events inside the capture; it plugs into the watch's known-channels seam.
- **Vocoders.** Codec 2 (M17, FreeDV) runs as the external `c2dec` (the operator's decision, plan 29; no copyleft dependency in-crate); AMBE/IMBE only through a handler on an external `mbelib` build, never shipped; HD Radio HDC off.
- **UI.** A flat menu of 100+ modes is unusable: pick modes through `knowledge_lookup` by band (what is plausible here) with a search fallback.
- **Wideband modes** (DVB-T 8 MHz, DAB 1.5 MHz, LTE) run the direct path at full rate and want the GPU FFT; park them behind the HackRF-first set.

## Bug: a plain `pocsag_decode` never decodes on the debug-build bank at 2.048 MHz

Found in plan 16 task 7 (pre-existing): the debug-build bank path at 2.048 MHz does not deliver a decodable channel for a plain `pocsag_decode`, so the core identify tests run without the bank. Reproduce with the POCSAG fixture on a 2.048 MHz capture in a debug build, then check the release build before fixing.

## UI: `view set dir ltr|rtl|auto`

`view set dir` is built (the frame, rail, axis tick side, tab strips, menus' text alignment and the Subjects table's sticky column mirror; the waterfall's time side is `time_flow`'s). Left: the map (Leaflet's own controls, the map notes and tile note are placed with physical `left`/`right` and are not mirrored), the plan-24 themes' decorative inset shadows and clip corners (physical), and the narrow drawer's shadow.

## UI: `view set time_flow left|right`

`view set time_flow` is built: the waterfall (frequency vertical, time horizontal, the newest column on the named side), its ribbons, time spans and marks, and the labels' side read `wf.newestSide()`. Left: the rail and the axis are frequency parts, not time ones, so they stay on the frame's start side (the rail's thin-tag strip and the squelch tags have no time direction).

## UI: staircase transcript ribbons on the waterfall

From the operator, 2026-10-27. Plan 24 shipped the step-up rule (`crates/zeta-ui/web/overlays.js` `place`/`fallBack`, behind `RIBBON_STEP_DIR` and `RIBBON_STEP_MS`): a new chunk takes its band's line, the unkeyed ribbons it overlaps step one lane up over 160 ms, a ribbon that would pass `MAX_LANES` (8) or reach another job band's base lane clips under the newer one, and lanes fall back as the line clears. `RIBBON_STEP_DIR = 1` with `RIBBON_STEP_MS = 0` restores the old push-down.

Left:
- A tilted long chunk visually crosses the neighbouring lanes: the rotation is outside the lane maths, so a lane's height ignores it.
- A lane budget from the pixel height between this band and the next job's band, per footprint, so phone, laptop and a 4K wall give 2, 4 and 8 lanes rather than the constant `MAX_LANES`; the lower channel's staircase folds to fewer lanes rather than clipping.
- The staircase sharing lanes with keyed rows (subjects, `fold`): today a keyed ribbon takes the first free lane and never steps, and an unkeyed chunk on the line simply draws over it. A held roster line for keyed rows and a staircase for packet-shaped rows should share one lane budget (see plan 23).

## UI: deferred minors from plan 24

Operator-visible nits from the plan 24 reviews, none blocking. The rail's label box is about 66 px and may clip the centre on long kinds; hot does not beat speaking when both overlap on the rail; thin rail tags under a full tag cannot be hovered; the frame spine stops at the waterfall bottom when the pane strip is open; a tilted long ribbon crosses neighbouring lanes visually; the ribbon `top` transition glides 160 ms on zoom; mixed ribbon heights space lanes unevenly; keyed redraws keep their old z-index; the graph headline truncates mid-number; the `.events` cell's tooltip goes stale; in plain, speaking and hot do not colour the row ground; the fold samples the mix's speaking state per 2 s render, so a short burst can be missed; a watched squelch-kind job with `squelch: false` re-asks `job_context` every poll; a stored `plain` theme flashes `console` for a frame at load; the selected pane tab, map and listen buttons reuse the speaking colour; the source health spans are rebuilt in unselected tabs. Tests: no scenario pins the end caps, the narrow tap-to-expand, the row-hover fold path, the ribbon colour or tilt, or hot/speaking across a theme switch, and the narrow `narrow_hides_pane` scenario keeps a now-redundant bare-string wait.

## Digital voice: the next rows

Plan 38 left these. Each new protocol is a framing module and a row on plan 38's pieces (the vocoder seat, `fsk4.rs`, `voice_call.rs`, voices).
- **More rows.** D-STAR (GMSK, AMBE: `ambe3600x2400` is a codec added to `zeta-mbe` and nowhere else), NXDN (`fsk4.rs` takes 2400 baud), System Fusion, dPMR, and P25 phase 2.
- **NXDN and dPMR at 6.25 kHz first** (from the operator, 2026-11-25). A volunteer service's repeater in reach of the field host is licensed `4K00F1E`; the rest of that service there is analogue FM, and the operator took the digital one for C4FM. The emission names both NXDN 4800 and dPMR: 4FSK at 2400 baud in 6.25 kHz, AMBE+2 speech (the codec `zeta-mbe` already serves DMR). A row for each, told apart by their frame syncs, so `identify` can say which one a `4K00F1E` carrier is; until then a set can only hold such a channel with a `passthrough` member. Check whether OnAir decodes either before writing a framer (plan 42's alternative handlers).
- **The audio policy of a running job.** Changing it without a restart, and a policy control on the page. Today it is given at `job start` from the CLI or the agent, or by a set's `job_start` member.
- **Trunking.** Following a P25 or DMR Tier III control channel to its voice channels (see "Architecture: a mode registry...", Trunking). P25 trunking blocks are counted, not parsed.
- **Calls heard but never reported.** Three kinds of call give no event: a P25 call whose link control is itself encrypted (it names no radio); a P25 call whose LDU2 sync never counts within `ES_TRUSTED_SYMBOLS`, which on a weak signal shows as frames arriving and nothing reported; a DMR call whose embedded link control never completes. Reporting the first needs `src` and `dst` nullable in the shared call schema (`voice_call.rs`). A cheap first step for the others: announce a call that has its link control after one superframe held, which needs a `silent` value for "not yet known".
- **DMR, untested:** the `vocoder_failed` arm for a required handler (its own error reported, not `no_vocoder`) has no test of its own.
- **DMR.** A handheld call and a slot-1 call at the same time both map to voice index 0 on the main stream. The zero-correction EMB rule costs a weak repeater join about 2 of up to 5 bursts before the first sync, at 3 % bit errors. `GRID_OVERRIDE_SYNCS` (3) is not pinned by a test against 2. One learnt colour code per repeater, cleared on a grid rebuild.
- **A shared codes module.** Three Golay(24,12) implementations and two mask generators exist (`m17.rs`, `p25.rs`, `dmr.rs`).
- **Front-end limits** (documented in `fsk4.rs`):
  - the weak, off-deviation corner: acquisition over longer stretches, or soft decisions, would help;
  - a coasting lock's levels are refreshed only at acquisition, so a long over that drifts about 180 Hz or 10 % may drop and relock once;
  - a carrier between the levels, met while a lock is on probation, is held up to about 47 ms longer;
  - a DMR handheld at 0.8 of its deviation and 10 dB counts 34 false locks over 360 bursts, though the bursts it loses stay about 3 in 500;
  - sync search uses hard dibit distance where the spec suggested soft correlation.
- **Left from plan 38's reviews**, one line each:
  - a parked vocoder that ignores the end of its input is waited for until the job ends: nothing bounds the child once its input is closed;
  - a row that is `unavailable` can still list `missing`;
  - `modes check`'s fallback for an unavailable row can name an optional handler;
  - `synth.rs` and `fsk4.rs` depend on each other;
  - the P25 header's shortened Golay (18,6) code has no test of its own;
  - the P25 framer's polarity flag flips once only when two flipped syncs land in one push;
  - every P25 event's span is one LDU, closing and channel events included;
  - a P25 terminator 360 to 540 ms after the call's last unit closes the call at the terminator's time;
  - a new sample rate drops the P25 and DMR receivers without a flush;
  - the P25 stage has no test of a private call or an emergency call (clear to encrypted and back are tested);
  - with one timed DMR track a misread TC bit is still trusted (the slot could come from any one timed track);
  - the DMR 60 s noise test covers few flywheel reads for its cost; a front-end-free test of many random bursts would cover more;
  - DMR talker alias or GPS superframes are dropped when their burst A is lost;
  - a `graph_put` can change a job's audio policy without its record following;
  - the DMR channel event can be proved by one data burst behind a weak Golay (20,8) check, so a foreign 4-level signal may rarely give a false channel event: require two agreeing bursts;
  - P25 link control is accepted for any MFID: a manufacturer's format under LCO 0 or 3 could give a wrong `dst` (check on air);
  - how often a real LDU2 sync needs 3 or 4 corrections at 0.8 of its deviation and 10 dB: measure it and put the figure in `ES_TRUSTED_SYMBOLS`'s doc;
  - the raised P25 lock figures at talkgroup 1 are not classified;
  - the real-time pacing tests can pass falsely on a loaded runner;
  - the page's `picks` map (the stream picker's choice per job) is never pruned.

**Later: `blip25-vocoder` in the vocoder seat.** From the operator, 2026-11-14. A Rust crate (MIT, IMBE and half-rate AMBE+2, soft decisions; SDR-- uses it) that would decode in-process with no install script, as an off-by-default cargo feature that no released build enables. Set aside for now: its own `PATENT_NOTICE.md` and `ATTRIBUTION.md` say the codec core was recovered from a compiled vendor binary, and name an active patent on the half-rate codec to 2028-05-20. Revisit in a later sprint when that position is clearer; plan 38's vocoder seat is where it would go. It does not cover D-STAR's AMBE.

## Feature: decoder wave 2 (rows on the sonde frameworks)

Plan 29 shipped AIS, FLEX, M17, M20 synthesis and APRS positions (see "Decoder wave 2: leftovers from plan 29"). What stays:

- **DFM serial.** `dfm_decode` keeps `test: null` (it prints `skipped: no test`, and `--strict` fails it). Plan 29 task 9 built `crates/zeta-dsp/src/dfm_frame.rs` and the `dfm` family, and `dfm09mod --json --ecc` decodes their position, climb, time and satellites through the row's own chain, but the id stays `DFM-xxxxxxxx`: the serial's place in the sensor (configuration) field is not settled (channels 4-15, half layouts `half << 8 | index` and others, sequential or fixed-plus-alternating sensor sequences and runs up to 1200 frames all left the placeholder). The operator's ruling at the fallback was to leave `test: null` rather than a position-only test. Next: a public description of the DFM-09 configuration channels (the TH Koeln thesis's appendix A "From a Frame to a Data Packet" was not in the published excerpt), then set the row's `test` (`expect {id, lat}`, `within_ms` about 15000).

## Decoder wave 2: leftovers from plan 29

- **APRS objects and items** as subjects of their own (they are named, not placed, today).
- **An in-crate FLEX decoder.** `flex_decode` runs `multimon-ng` (the slot): the row turns into a graph row with the same schema and test.
- **M17:** packet-mode content; the 1600 mode's data bytes, and the 1600 mode against `c2dec`; a real M17 capture (no recording is in the repository, so the decoder has only been proven against its own synthesiser).
- **AIS:** message types beyond 1-5, 18, 21 and 24; per-burst AFC beyond about 1.5 kHz of offset; `gfsk_modulate`'s BT if the stage wanted 0.4 (it runs at 0.5).
- **Classify tie-break.** POCSAG off any row's centre loses its slot to AIS: maritime ties sort before pagers, so AIS takes the fifth `CLASSIFY_TRIES` slot. Break the tie on modulation or label, or try more rows.
- **Identify dwell cost.** Plan 29 added three dwells to every identify and to each signal a watch reports, tried before POCSAG and the rest: `m17_decode` scores 1.0 on every 12.5 kHz FM/FSK signal anywhere (its row has no `band.range_hz`) and dwells 5 s, and since cleanup round 2 made its `c2dec` optional it is ready on every host, so that dwell (six times it on a watch's third try of a signal) now runs everywhere; `ais_decode` scores 0.6 on any FM signal 12.5-37.5 kHz wide and dwells 10 s; `flex_decode` dwells 15 s when `multimon-ng` is installed, and its two band ranges (the catalogue's VHF and 900 MHz pager bands) make it a candidate in both. That is up to about 15 s more per narrow FM signal, 30 s with FLEX in range. Narrow the ranges or shorten the dwells if watches feel it; an amateur-band `range_hz` for M17 is the operator's call (a spec change). Two smaller edges: `flex_decode` still scores where it is unavailable (no `multimon-ng`), costing a skipped slot; and `c2dec` is spawned with `env_clear`, so a snap or relocated install that needs its environment fails with only an exit status (its stderr goes to null). Plan 38 added two more: `p25_decode` and `dmr_decode` each dwell 2 s on any 12.5 kHz FM or FSK signal, on every host (they are ready with or without the vocoder), at priority -1, after any row whose centre matches.
- **Feeds out** for AIS and APRS (the Feeds gist under the sink architecture below).
- **The FLEX synthesiser** at 3200 and 6400 bps.
- **Deferred minors from review**, each small: the reload an accepted, retracted or superseded signature runs never looks up new or edited rows (a new graph row with a missing handler then fails inside the stage, not at `job_start`; `modes_reload` looks them up); APRS parser guards (13+ character garbage may read as a compressed fix, Mic-E accepts A-K in destination characters 4-6, items under 3 characters are accepted); AIS type 21 name extension joins only when the base is 20 characters; the DFM and M20 generators' small edges (`dat_field` (`dfm_frame.rs`) never rolls the day, M20 altitude clamps negative to 0, fixed east velocity undocumented); M17 `rrc_modulate_4fsk` does not validate baud or alpha and address round trips drop trailing spaces.

## Access: ACLs on restricted rows

From the operator, 2026-11-06. Pager events and the rows that produce them (`pocsag_decode`, `flex_decode`) carry `access: "restricted"` now, and nothing reads it. The design to come:

- an access level per transport caller (the secret is one level today), or per secret;
- `events.log`, `--then-tail` and `stream_tail` of a `restricted` row gated to the higher level;
- the page's ribbons and the agent's view likewise;
- the level stated in `GET /health`;
- the Subjects tab's text column, which shows pager text today (plan 31's `pocsag_decode` addresses table).

Plan 29 landed the marker on both pager rows and `summary::envelope`, which inserts it on every event of a marked row. Plan 31 added a new place where pager text shows: the pager addresses table in the Subjects tab. Plan 38 marked `p25_decode` and `dmr_decode` too; the marker reaches their events only, and their audio and an attached transcribe job's transcripts carry nothing. Still nothing reads the marker.

Until then the README's Legal paragraph is the guard.

The radio seam (plan 33, `docs/superpowers/specs/2026-11-09-radio-selection-design.md` section 5) is where this lands for radios:
- `Selection.candidates` filtered per caller in `resolve`;
- `Selection::admit` is the agent's check, and the same check in `Node::apply_from` covers direct ops;
- transmit ops join `RADIO_OPS` as transmit and require the caller's TX level, and likely a named radio: `focus` never implies a transmit radio;
- `Capabilities.tx` is the radio's flag;
- the selection is appended to `ops.log` with the caller.

## Radio selection: later

From plan 33. Not built:
- `radio_prefer` by driver or role, which needs a driver in `SourceInfo`;
- a node-stored per-caller policy, replacing the browser's `zeta.radio_prefs` once users exist;

## Station: discipline the B210 to its GPS module

The operator says the B210 has a GPS module attached. The node's unit runs it as `driver=uhd,serial=31B92DD,gain=65,ppm=2.7` with no `clock_source` or `time_source`, UHD has never logged an internal GPSDO for this B210 (no "Detecting internal GPSDO" line in the journal), and no USB GPS is on the host. So how the module is fitted must be found out before the unit changes: an Ettus internal GPSDO board takes `clock_source=gpsdo,time_source=gpsdo`; an external reference into REF/PPS takes `clock_source=external,time_source=external`. Once disciplined, drop `ppm=2.7` and calibrate the HackRF against the B210 on a steady carrier: the 433.88 MHz remote read 2.6-3.2 kHz higher on the HackRF than on the B210, about 6-7 ppm.

## Detect: a per-device spur list

Plan 19.1 changed the detector (occupancy over the row median, a run-energy floor `energy_db` 30, `threshold_db` 6, a 4 kHz width floor, three sightings, at most 10 events a second), tuned on synthesised captures only: the B210 noise recording (the operator's own recording script, then the ignored tests in `crates/zeta-dsp/tests/detect_noise.rs`) was made 2026-11-03 and both tests pass. What is left: the B210's spurs (402.0245, 402.1505, 402.9005, 403.1494, 403.8996 MHz, 4.5 kHz wide at round offsets from the capture centre) still need a per-device spur list that `detect` masks (`spurs_hz` is the absolute half, empty by default), measured once per device by a survey over a quiet span and kept with the source record; the scan gist "the HackRF's spur grid" is the same list for the offsets-from-tune half. Also a tone-pair criterion for a narrow FSK sonde (4.5 kHz at 19 dB on 2026-11-01).

## Agent guide: layer-3 and UX additions

Items 1-3 of the first list shipped in plan 19.1 (the register and `as_of`, the low-duty rule, the unknown-signal playbook with its legal line: "Exploring an unknown signal"). Still open: (5, from the operator, 2026-11-01) expand this guidance as each mode and layer-3 component lands, including when not to touch running jobs; (4) lead the operator with the map and the one-line `summary`, name channels and licensees in plain words, and offer the next investigative step (measure, identify, knowledge lookup, direction-find). Plan 19.2 and 19.3 extend the playbook with bits, frames and signature write-back.

## Agent: band names come from data, not the model's memory

From the operator, 2026-11-17. Asked for a watch on "the 2m band", the node's model sent `source_free` and a `watch` `job_start` at a centre above 1 GHz, 20 MHz wide, and reported it as the 2 m band; nothing checked the guess. The agent has no band table: amateur band names appear only in passing in the field craft (APRS, M17), so a small model resolves "2m", "70cm", "23cm", "CB" or "airband" from its weights. Wanted, as one mechanism for every band name rather than prose per band: band names as data (name, aliases, edges, the region they hold in, chosen by the station's region), served to the agent through an operation such as `knowledge_lookup` by name, and an agent-side check that flags a call whose band falls outside the band the request named, before it is applied. The answer repeats the band's edges ("2 m, 144-148 MHz") so a wrong pick is visible at once.

## Watch: start a voice demodulator and a transcriber on each new signal (voice case done in plan 48)

The voice case is done in plan 48: a watch with `on_signal: choose` starts the chosen demodulator and the `attach` transcriber, held on probation until its choose settles. The generic part below (any attachable kind, idle measured by the squelch) is not.

From the operator, 2026-11-17: "auto start fm decode and transcribe job on new activity" for a watch over a voice band. A watch can only run identify or start mode rows from its `modes`; a voice demodulator is a built-in kind and `transcribe` an attached one, so today this is a client loop beside the watch (poll `watch.signals`, start `fm_demod` on the measured centre plus an attached `transcribe` where no job serves the signal, stop it when the signal is gone and the squelch has been shut for a while), as `examples/python/cb_watch.py` does for a channel plan. Wanted, generically for any demodulator and any attachable kind: a detect policy naming the kind (`fm_demod`, `am_demod`, `ssb_demod` and `nbfm`-style rows) and an `attach` to start with it, fitted by width as `modes` rows are, kept under the existing cap, `hold_ms` and `lost` reasons, with idle measured by the demodulator's squelch rather than by the decoder's events (a voice job has none). A named set could then carry "watch this band and transcribe what talks".

## Station: a GPS fix from the B210

The node-level station (`station set/get/clear`) shipped in plan 19.1. What is left is a source of truth for it: the B210 carries a GPSDO option whose UHD sensors (`gps_locked`, `gps_gpgga`, `gps_time`) are reachable through SoapySDR's sensor API from the worker. Wanted: `source_list` shows `gps` (`locked`, `lat`, `lon`, `alt_m`, `satellites`) for a source that has one, and `station set --from-source ID` takes a locked fix as the station (marked as from GPS; hand-set wins over an unlocked fix, a locked fix updates a position marked as from GPS); the clock discipline is under "Time, trunking, span".

## Agent: `graph_put` and `job_retune` change an operator's job without the allowance

Found in the plan 21 final review, 2026-11-01. `graph_put` and `job_retune` can change an operator's job, or in effect end it (a graph that fails, a retune off the signal it served), without the allowance: the spec gates only `job_stop` and `replace`. Recorded as a slot: a gate for changes to jobs the run did not start, if the agent is ever seen doing this.

## Mix: mutes do not survive the mix, the page offers fewer than it hears, a phone is untested

Found in the plan 22 final review, 2026-11-01. Mutes live in the mix's graph, so stopping the mix (`stop all` included) forgets them. The page offers Mute in mix only on the demodulator kinds, though the mix hears any job with audio. And how the page's audio behaves on a real phone is untested: the resume and the re-anchor on a suspended context were only run against a context suspended in headless Chromium.

## Subjects: a running job keeps its tables on the node

From the operator, 2026-11-06: "whilst a job is running then the relevant tables should be updated and maintained", whether or not a page is open. Found that morning: the seven ACARS decoders on the B210 ran all night (00:02 on) and decoded fine (CRC-clean blocks such as `C-FGEO` / `AC0035` on 131.450 MHz reached the job streams and the b210 feed), but events are live-only (the bus hands each frame to whoever is subscribed then; nothing in the state directory keeps them), so with no page open the night's traffic went nowhere and could not be reviewed.

Plan 23 merges each subject's events on the page, so a refresh starts the Subjects tab, the tracks and the dim and drop clocks empty and refills them from live traffic (an aircraft re-announces within seconds; a sonde every second, an APRS station only when it next transmits). Wanted: the node maintains each running job's tables itself, the subject state as `job_context.subjects` (the merged state by key, first and last seen, count, the track) and, for rows with no subject (POCSAG, RDS), a bounded recent-events list; persisted with the job so a node restart keeps them, cleared when the job is stopped (or kept as a closed record: decide). The page then seeds the Subjects tab from the node and follows the feed, so a refresh, a second page, the agent and the CLI ("what did ACARS hear since midnight?", "which aircraft are up?") all see the same picture. The cheap first half is done (2026-11-06): the node tees every source's feed to `events.log` in the state directory (one JSON line per event with the job, source, tuning and the event; rotated past 32 MiB) and `zeta events tail [--job] [--source] [--protocol]` reads it, so the night's traffic can be reviewed after the fact and real events can be lifted as fixtures. Still wanted: the node-held tables above, an op (and so `--node`, the page and the agent) that reads them or the log, and where the dim and drop settings live.

## Subjects: many jobs at once squash the pane

From the operator, 2026-12-19, with about 35 decoders running for an ISM band survey: each job's section in the Subjects pane was about 20 px high and the pane did not scroll. Done: a section keeps the height of its content and the pane scrolls, and jobs that heard nothing share one `listening, nothing yet: 24 ISM, 6 Zigbee` line.

Still wanted: jobs of one mode on one source share one table, with the frequency a column. The merge across jobs needs `subject.merge` in the row, which the ISM, Zigbee, Wi-Fi and Wi-SUN rows do not declare.

## Subjects: leftovers

Rulings of plan 23 an operator may want otherwise:

- `m_s` shows as signed m/s to one decimal (the plan text said km/h; metres and m/s are the metric pair, and a climb rate in km/h misreads). `ft` shows as metres and `kt` as km/h. One line in `metricText` (`crates/zeta-ui/web/units.js`) changes it.
- The table is stacked under the map on the wide footprint, since seven or eight columns do not fit a quarter of the screen.
- Jobs with an `owner` (a watch's runs and their trials) and a running identify's current trial have no subjects; their events keep today's ribbons. A proved decoder left running is an ordinary job and has them.
- Two decoders tracking one aircraft give two rows and two markers: subjects are per job, not merged across jobs.
- The row cache (`store.lookup`) lives for the page: an operator row edited on the node needs a page reload.
- The agent's own jobs: `mix_start` ids are not recorded as the run's own, so a run cannot stop a mix it started (the stop gate was not widened).
- Tracks keep a fix when the subject has moved `track_min_m` (or turned over 10 degrees) and, at `track_points`, thin the older half by every other point (the first point stays). Keeping sharp curves when thinning old points is a future sprint: today a thinned half can cut a corner, and a long straight leg and a tight turn lose points alike.

## Layer 1 and explore: deferred minors from plan 19.1

For an operator, not blocking: the burst gate's `on` reference is the 15th-percentile chunk, so one impulse over a continuous signal gives duty 0.001 (wants a minimum on-time guard); an 8 kHz noise window averages only 7 spectra and reads `unknown` (the noise rule should scale its margin with the spectrum count); the AM tone reads its tone frequency as a baud; the `am` rule reads the whole block's cv, so a keyed constant-envelope burst train reads `am` (it should read the on-runs' cv); `clusters()` has no prominence or merge, so ripple could read a 2-FSK as 4-FSK; CW/Morse (gated low-rate OOK) never reaches the `ook` rule; the register's space class is not limited to earth stations (the RRL has no flag); the detector's Pacer can add latency under a flood of tracks; `unregister` on the page does not re-render the Explore pane (19.2).

## Calibration: a set of receiver and antenna calibration tools

From the operator, 2026-11-03, after UAT 19.1.A was done by hand. Two tools wanted as ops (and a page menu), not scripts:

- **RX calibration on a 50 Ω load.** What the operator's noise-recording script does today, as a node operation: with the operator's word that the input is terminated, record the receiver's own noise over a band at the operating gain, keep it as the source's noise baseline (per device, per gain and rate: the floor in dBFS per bin, the DC spike's width, the spur list the "Detect: a per-device spur list" gist wants), and let `measure`, `detect` and the page read against it (a signal is what stands over the device's own floor, a spur is masked by name). A second recording with the antenna on is the positive control; store both with the source record and show `calibrated_at` in `source list`. The B210's floor was recorded 2026-11-03 at 65 dB over 403.025 MHz / 6.144 Msps (`~/zeta-fixtures/b210-noise-403m`), the detector announced nothing on it; that is the baseline the tool replaces.
- **A VNA-style sweep over a TX/RX port pair.** For a device with a TX port (the B210, the HackRF), sweep a tone across a band from TX into the device's own RX (through the antenna under test and a coupler or a reflection bridge, or TX to a second RX port through the cable) and plot return loss / insertion loss against frequency: antenna resonance and bandwidth, cable loss, filter shape. Needs a TX path the node does not have yet (`tx: false` in every capability record): a `tx_tone` stage and a `sweep` job that steps both tuners together, a TX-safe gate (power limits, a band list the operator allows transmitting on, a dead-man that stops TX when the job ends or the node exits), and a `calibration` result stored with the source (through, open, short, load references when the operator has them). Report in dB against frequency on the page (its own tab, per "panes earn a tab"), and as a `sweep` event stream for the agent.

Both are the operator's tools, run on their word (an `allow`-class gate for TX). Specs are to be scheduled; the measured facts from the 19.1.A run (the ring holds just under 10 s, a pin moves the radio where an ensure does not, the 5 % edge mask hides a signal 1 MHz from a 2 MHz capture's centre) go in the first one.

## Sets: a `sondes` set, one wide watch held to the sonde rows

From the operator, 2026-11-22, parked: the handlers arriving with the alternative-handler plans will widen what such a set can start, so it is written once they are in. They are now (plans 42 to 47: OnAir serves the RS41, DFM and M20 rows beside the rows' own decoders), so the set can be written.

A sonde was up and no watch was running; the two started after it landed were an unrestricted wide watch, which spent its identify on a telemetry link and on a stray carrier, and a 100 kHz watch from the page held to one sonde row, beside the sonde's frequency.

- A set, not a plan: sondes follow no channel raster, so a plan would guess frequencies or hold dozens of idle decoders.
- One member, as `pagers_au` has: a `watch` over the sonde band (400.05-406 MHz as far as one capture reaches) with `modes` naming the sonde rows and a `width_hz` window of about 4-25 kHz.
- Not several narrow watches: they help only where the frequency is known, and there a pre-placed decoder does better. An optional second member is that decoder, on the frequency the operator's nearest launch site usually uses (the operator's own set, since the frequency is theirs).
- Unchecked: how a watch picks between several listed `modes` (`pagers_au` lists one), and whether the width window keeps it off wide interference humps and stray carriers. Run it on a recorded capture of the band before it ships.

## Watch: the identify dwell misses a marginal sonde the detector now sees

Seen on the B210 2026-11-03 during UAT 19.1.D: the watch raised a weak RS41 (5 kHz, 4800 Bd, 15 dB, far off and high up) as `new`, but its identify ended `unknown` and, with `on_unknown: capture`, spent the run's 32 captures on a signal a decoder row proves: at that strength a frame comes only now and then (3 in 10 s, then none in 20 s), so one 5 s dwell sees none. The dwell now grows with the watch's retry (`dwell_scale` 1, 3, then 6 times each row's `identify.dwell_ms`, capped at 60 s). Its cost: the watch runs one identify at a time and starts nothing else meanwhile, and the scale applies to every row an identify tries, so a third try holds back every other new signal for six times the dwells of all the rows it tries: about 2.5 minutes on the sonde band (three sonde rows, M17, P25 and DMR, 24 s of dwell at 1x). Two more edges of that cost: the watch does not cancel a dwelling identify whose signal has gone, so a lost signal still holds the watch for the rest of its dwells; and in a span watch a signal's `tries` also counts the direct-started decoders it lost, so its first identify can already start at 3x. Still open, to spec:
- When layer 1 reads a sonde-shaped signal (4800 Bd, 4-6 kHz, in 400.05-406 MHz), run the sonde rows for a longer dwell before the capture, since the capture is what an `unknown` costs.
- Classify the captured windows with the program rows too (they are `skipped_span` today at 46 ms, but a sonde's 640 ms windows hold frames).
- A decoder started by hand on the signal takes it out of the watch's list (a job on its band), so the watch never re-tries it.
- `capture classify` on a 46 ms window of a sonde's telemetry link ranks three catalogue radiosonde names at 0.7 above the layer-1 `unknown` 0.5 on the frequency range alone: cap a range-only catalogue match under the layer-1 label, or say "range only" in its evidence.

## Mix: the page's audio stutters under channel load while every node counter reads 0

UAT 22.1 on the field host 2026-11-03: Listen to all on 80 CB channels stuttered on the operator's laptop; with
channels 41-80 stopped (40 left, the node from 498 % to 260 % CPU) it still stuttered, "nowhere near as
badly". The mix's `underruns` and `dropped_ms` stayed 0 throughout and `measured_rate_hz` held, so the
node's accounting cannot see it. What the code says: the mix emits a 20 ms frame per tick and nothing in
silence; the page (`audio.js`) schedules each frame `LEAD_S` (100 ms) ahead and, when its queue runs dry,
re-anchors at now + 100 ms without counting it, so any delivery hiccup over 100 ms (a tokio stall while 40
direct channels each filter the full 1 Msps capture, a late WebSocket flush) is a silent gap. Cleanup round 3
built the page side: the page counts its dry re-anchors (`page gaps N` in the playing mix's row, `gaps` and
`gapMs` in `window.zetaAudio`; a frame whose span continues the last one's is starvation, a jump in the span
is the mix having been silent) and its lead grows by the gap seen, to 500 ms, halving its excess after each
quiet minute (shown as `lead N ms` while over 100 ms). Cleanup round 5 gave a capture under 2 Msps a bank
once it carries 20 channel jobs (`BANK_MIN_CHANNELS`). Measured offline in a release build, 80 `fm_demod`
channels on a 1 024 000 Hz CB recording went from 65 % to 54 % of one core: the bank takes away the
channel filter at the capture rate, and most of what is left is the demodulator, so the UAT's 498 % was
most likely the 80 transcribers. What is left is a cheaper idle channel. The operator's question: "is
there a way to reduce CPU resource contention on idle channels". With a bank a closed squelch could skip
the demod and the resampler and read its gate from the bank bin's power alone; on the direct path there
is nothing to skip before the filter. Read the page counter under channel load first: if it stays 0
while the audio stutters the gap is in the browser's own output, and the grown lead is the only fix on
the page.

## Agent: the language for the node's own model to work out automations itself

From the operator, 2026-11-04, after a session spent decoding their 433 MHz OOK remote by hand: "create the language needed to allow the supplied llm inference back end to figure some of these automations itself, with the view that those backend llms will become more capable as time passes." The session's loop was done by the coding agent from outside, step by step: pin a radio off the signal's centre, arm a short burst capture on a band, wait for the operator's press, read the windows' features, start `bits_start` (giving the modulation and rate layer 1 got wrong), tail the bits, decode whole frames, compare two radios on the same press, notice a fault (a refused band, a 1600 Bd bit-rate read, an `fsk` label) and route around it, re-arm. None of that is a step the node's own model (`zeta ask`, `POST /ask`, gemma-4-12b on the field host today) can do: it has single ops and the field-craft prose, not the vocabulary for waiting on an event, for a loop of "arm → wait → measure → decode → report", for comparing results across sources, or for knowing a step's result is suspect.

What "the language" should give it, as a direction (not designed yet):

- Waiting on events as ops, so a model with a small turn budget can say "until 3 windows land or 60 s" instead of polling: a `wait` op over a job's context or an event stream with a condition and a timeout.
- Composable recipes (see the next gist) that a model can write, store and run by name, so a sequence worked out once (the press-capture-decode round, the two-radio comparison) becomes a step the next run calls rather than re-derives; the model proposes, the operator accepts, as with signatures in plan 19.3.
- Results that say how far to trust them (a layer-1 rate with its source, `runs` or `cyclo`; a decode with its frame count and integrity), so a model can tell a good answer from one to double-check, the way the session caught the 1600 Bd read.
- A graded surface: the same vocabulary works for today's small model through a few high-level ops and recipes, and for a stronger model through the low-level ops and graph editing, so the node does not need rewriting as models improve; the `allow` gate stays the operator's line for what any model may change.
- The field craft as the playbook a model reads (it is already OPERATING.md), extended with worked sessions like this one written as recipes rather than prose.

- **The agent's evidence side** (spec draft `docs/superpowers/specs/2026-11-19-agent-evidence-design.md`, unscheduled, three questions open for the operator in its section 12): a run auditor, a case suite scored on end states, a visible turn budget, an answer check, and several ways to one outcome on plan 42's handlers.

Prerequisites already in TODO: recipes (below), the rtl_433 live decoder (spec draft `docs/superpowers/specs/2026-11-04-ism-remotes-design.md`), the layer-1 OOK fixes. Brainstorm with the operator before a spec.

## Architecture: fan-out, and the transcriber as part of its demodulator's graph (towards a ComfyUI-style editor)

From the operator, 2026-11-05. A future sprint makes graph editing on the page a real node editor. Two engine facts stand in the way today. (1) No fan-out: `node_outputs` (`launch.rs`) gives an output kind to one leaving edge, and an output with an edge leaving it is no longer a job output, so `channel → nbfm → denoise → vad → transcribe` in one graph would take the demodulator's audio away from the mix and the page. The bus is broadcast, so letting one output feed several edges *and* stay a job output is a small change, and it is the primitive a node editor needs anyway. (2) An operator graph launches as stored: a merged demodulator could not be retuned (`job_retune` refuses an operator graph) until re-expansion works on arbitrary graphs (band-derived params as templates, the carried-param rule generalised). What a merge gives up versus `job_attach`: starting or stopping transcription without a `graph_put` restart of the demodulator (an audio glitch, a mix drop), per-stage readiness at attach time, and `plan_start`'s `attach` becoming a graph template. What it does not change: the page reads the source's feed, one socket whatever the job count, and each stage keeps its own event stream; the ribbon problem is solved by the per-source feed above, not by merging. Suggested shape: keep the attached job as the runtime unit (a `stream_in` is already an edge across job boundaries), add fan-out, and let the editor show an attached job inside its input's node group (the page already draws its ribbons at the input's tuning in the input's colour). The layout half of the same direction (the operator, 2026-11-06, plan 32): the page's views and panes as things the operator places and sizes on a canvas; the `main` (RF view or Map in the main area) and `dock` (panes under the main view or in the right column) view policies of plan 32 are the first two "where does this view go" switches, and a canvas layout would subsume them. Both shipped in plan 32 (`view set main rf|map`, `view set dock auto|bottom|right`, a theme's `layout.dock`).

## Architecture: recipes the node stores and runs by name

From the operator, 2026-11-02. A job setup (all ACARS channels on one radio, the CB plan with transcribers, the sonde watch with a pre-placed decoder) is reproduced from text each time: field craft prose, the scratch scripts on the field host, now the recipe pages in `docs/how-to/`. The node cannot tell "the ACARS set" from seven unrelated jobs, and an agent re-derives the ops every run. A recipe should be a thing the node stores next to pins and plans (one JSON file each, `recipes/*.json` built in plus an operator directory as for mode rows): a name, the preconditions, the ops in order, and a start, a status and a stop by name (`recipe_start`, `recipe_status`, `recipe_stop`), with `plan_start` as the one-step special case it generalises. The recipe pages in `docs/how-to/` are the stop-gap and the spec material: its JSON blocks are the ops a loader would lift unchanged.

Plan 31 delivered the named set (`set_start`, `set_stop`, `set_list`; `sets/airband.json`, `sets/pagers_au.json`, `--sets-dir`), which covers what this gist asked for in the way of starting and stopping a group of members across radios. What stays: pins, mixes, waits, verify steps and ordered arbitrary ops in one stored recipe, with `set_start` as one step of it.

## Architecture: long-running jobs on narrowband tuners

From the operator, 2026-11-07. Long-running jobs (the airband set's ACARS, a pager watch) move to additional narrowband tuners (HackRF, LimeSDR), freeing the wideband radio for exploring. The long-term goal is a tap off an FPGA polyphase channel bank over a very wide band. Sets already name roles, not radios, so a set file does not change when the radios do.

## Node: a baseline of the host's capabilities

From the operator, 2026-11-06, raised while scoping plan 28 (analog video): a video job wants the B210's 30.72 Msps rung, a demodulator at that rate and a frame encoder, and whether the host can carry that beside 39 CB transcribers, the speech daemon and the agent's model is known only by trying. Wanted: the node measures and reports the host it runs on, once at startup and on request (an op, `zeta host`, `/health`): CPU model, cores and threads, memory, the state directory's storage (free space and a short read/write speed probe), a spare GPU and what already uses it, the attached radios and how each is connected (USB 2 or 3, the rung that bus can sustain, network for a KiwiSDR or another node), the speech backend's resource use and how many transcribers it can run at once, LLM inference (which model, where, tokens a second), and the network reach to off-host components (the speech daemon, the LLM, the register, another node, latency and bandwidth); the RF LLM and FPGA hardware when they are folded in. The point is a capability table the lease, the watch, `plan_start` and the agent can consult before committing ("this host can run N transcribers and one video job"), and a line the operator can read before a deploy. Spec first; it touches every crate that owns a resource.

## Plans: VTX channel tables from the open VTX firmware

From the operator, 2026-11-06, while scoping plan 28. The 5.8 GHz FPV channels are letter-named (A1-A8 descending, B on 19 MHz steps, E irregular, F, R on 37 MHz steps) and the plan registry numbers channels on uniform steps and matches a job within 1 kHz, so plan 28 ships no video plan. Later: lift the channel tables from the open VTX firmware (OpenVTx's and Betaflight's VTX tables, which carry every band and power level the transmitters themselves use), as `fpv_58` and `fpv_13` rows with letter names, and give a plan a match tolerance wide enough for a job centred on a measured carrier (plan 28's rule) to take its channel's name. `plan_start` on a video plan is not wanted.

## Capture: the burst gate does not suit VDL2 on the B210

From plan 30's live acceptance, 2026-11-07. A `capture` job on 136.975 MHz, 25 kHz fired on spikes of about 1 ms, wrote 32 windows in about 20 s, then stopped at its burst cap; none decoded. The VDL2 fixture was recorded off the ring instead (an `iq read` of the last 3 s on each `vdl2_decode` event, channelised offline). Spec 4.6 assumed the gate would serve VDL2. Look at a minimum burst length for the gate and at "record on decode" as a capture mode.

## Station: the B210 hears little in airband

From plan 30's live acceptance, 2026-11-07, at midnight local: no visible carriers at 136-138 MHz, no ACARS frame in 30 minutes on seven channels, one strong aircraft on VDL2. Night traffic explains part; the antenna or its coverage at airband is the other suspect. UAT 30.2 needs a daytime rerun.

## Map layer: deferred minors from plan 32

Plan 32 (origins from the register lit on a Map tab, the dock, a Kiwi's position, map tiles) shipped without these:

- Positions for `zeta-source-node` (forward the remote node's station as its position) and for VRT sources: today only a Kiwi's `/status` or `--source-position` gives a remote source a vantage, and a lookup on any other remote source answers `from` null.
- Two strip panes at once (the Map beside the RF view), and a resizable dock: the dock is a fixed share (the `--dock-share` theme token, 40% by default), switched between the bottom and the right column only. See "Page: resizable side column and bottom pane" for the direction.
- Fuzzy matching of decoded names against licensee names: identity confirmation matches a callsign exactly, so only an APRS-like `src` confirms a site.
- Demotion rules for one-transmitter services (a broadcaster with one licence on one site scores like any fit): a service-aware term in the origin score.
- The Explore table's licensee column still reads `allocations` (the nearest transmitter), not `origins` (the best-scored site), so the two can name different licensees for one capture.
- The tile notice goes quiet after a partial failure, and a provider that serves blank tiles raises none: a server answering 200 with a placeholder image (CARTO's ~2 KB "API KEY REQUIRED" tile, seen on the field host 2026-11-08, which is why CARTO was dropped) is a `tileload`, not a `tileerror`, and `naturalWidth` is 256 either way. A check would sample a loaded tile's pixels (a canvas read, which needs CORS-enabled tiles) or its byte size (a fetch, outside `img-src`).
- The console theme's kept tab is only un-dimmed, not restyled as the other themes do.
- The dock-head Subjects count is the store count (every subject held), not the rows the table shows after its filters.
- The RF thumbnail (spec 4.12, Task 12, dropped because the e2e suite ran about 570 s against its 690 s deadline): a small live RF view in the map's corner (`RF_THUMB_W` 240 x `RF_THUMB_H` 120, `RF_THUMB_FPS` 2) drawn from the source's spectrum feed, a click returning to the RF view. It wants its own scenario and a timer, so it waits for a faster suite or a deadline change.

## Watch: deferred minors from plan 31

Field risks:
- A clean FSK pager may read as two narrow tones under the span width floor, and a single tone of about 3 kHz fits nothing until its next `new`. A strong page reads 19-25 kHz, which the tolerant 0.5-2x fit now takes; a fit over the widest or median width across the persist window would be steadier.
- The detector's DC mask hides a carrier on the capture centre.
- A seeded decoder that decodes but never gets a detector `new` is lost at `hold_ms` (spec-faithful).

Small:
- `known.register` cannot say `unreachable`: `KnowledgeProvider::allocations` has no error channel, so `job_context.watch.known` holds counts only.
- A very wide watch band can still lose centres past the ACMA provider's limit: it fetches up to the `candidates` query's limit, merges duplicates, then keeps the 50 strongest candidates.
- A seeded decoder's centre is the known centre until the first `new`.
- A repeated `--radio` role on `zeta set start` collapses silently: the last mapping wins, with no usage error.
- Set and plan groups on the page share sessionStorage fold keys, so a set and a plan with the same id share one fold state.
- A failed `graph_put` after the page's Decode across leaves a plain watch running.
- The unready-attach fallback in `set_start` swallows any other attach error when the stage is also unready: the member starts without attach and only the readiness reason is warned.
- Re-adopted decoders' signals are not tracked (`Seed` does not persist `signals`), so after a restart an operator stop of such a decoder does not requeue its carrier until it goes and comes back.
- A decoder's recorded signal follows the detector's latest centre while the decoder stays tuned where it started, and the cooldown after it uses the drifted centre.
- A set file's `radios` order is the file's order on the node, but `set_list`'s JSON is a BTreeMap, so the page's picker orders roles by first use.
- `pick_source` never considers `replace`: a source held only by a `replace` job counts as busy.
- The menu's `modes_list` is cached per page load.
- Set -> watch -> decoders nesting on the page has no automated test (UAT with `pagers_au`).
- The watch row sits inside `<summary>`, so it toggles on click and nests buttons in a summary (accessibility).

From the field host's pager hour (UAT 31.a, 2026-11-09):
- A span watch's `unknown` and `decoding` events carry empty `allocations` and `origins` even on a register-assigned frequency (149.1 MHz in the run): no identify runs, so nothing asks the register. The watch already holds `known.assignments` for the band; the events could name the overlapping ones.
- A `lost` event names the signal's latest centre (the detector's drifted one), not the frequency the decoder is tuned to, so it cannot be matched with its `decoding` event by frequency. It should carry the decoder's tuning, with the signal's centre beside it.

## Modes: further ACARS position layouts

Plan 34 reads the H1, 80, 16, 3L and QQ position forms from a downlink's text. Not yet read: the `RSI` table form (signed decimal degrees under a `LAT LON` header), and any further airline layouts that turn up in `events.log`. No dumphfdl fixture yet carries a text report, so HFDL's derive is untested end to end.

## Page: resizable side column and bottom pane

From the operator, 2026-11-10 (UAT 32.5). The right-hand column and the pane under the map or waterfall (Subjects, Bits, Transcript, Jobs) should both be resizable by the operator. Today all three sizes are fixed: the column is `--side-w` (360 px, a theme token), the right dock is `--dock-share` (40% of the column), and the bottom pane is a literal 40% of the main view's height in `style.css`, not even a token. A wide table such as the ADS-B Subjects table scrolls sideways in the column, and nothing on the page widens it.

Direction: the sizes are the operator's layout, not a theme's look, so they must not mean editing every theme. Express each as a share of the screen: the side column as a percentage of the page's width, the bottom pane as a percentage of the main area's height, and the right dock as a percentage of the column's height. Set them by dragging the boundary, with a `view set` for each (so the agent and the CLI can set them too), kept with the other view policies. A theme may still give defaults; the operator's setting wins. Clamp each to a usable range (neither the main view nor the pane may vanish), and keep the narrow footprint's own layout. This is the sizing half of the canvas-layout direction in the node-editor gist.

## Modes: MIAM and ARINC 622 on plain ACARS

From the plan 34 UAT (2026-11-10). A plain-ACARS downlink with label `MA` carries a MIAM-compressed payload, which often wraps an ARINC 622 message: an ADS-C position report, or CPDLC. dumpvdl2 and dumphfdl decode these through libacars, so their events get the ADS-C fix; the in-process `acars_decode` stage publishes the compressed text as is, so the same aircraft's position on plain ACARS is lost. Ideas: run libacars on the block (its MIAM and ARINC 622 decoders; behind a `cfg` as `soapy` is, check its licence), or a Rust MIAM core decoder (the framing plus deflate) feeding the ADS-C shapes the VDL2 row already reads. Either way the decoded basic report fills `lat`, `lon` and `alt_ft` as structured fields, so it wins over the text derive of plan 34.

## AIS: first decode on air, positions not yet seen

2026-11-15 on the field host's B210: `plan_start ais_vhf` with `ais_decode` gave a CRC-clean frame on channel B within three minutes, the first AIS frame off air, and four in eight minutes. All four read as type 12 with noise for text: the decoder unpacked each frame byte least significant bit first. Unpacked most significant bit first they are type 3 position reports (one vessel at anchor, one under way), which is how the decoder now reads them. Still open: the fixed decoder seen on the field host with positions on the map (UAT plan 29 item 1).

The generator had the mirrored error, so `zeta modes check` and the tests could not see it. Wanted: the synthesised AIS frame checked by a decoder from outside the crate (as `flex_decode` is against multimon-ng), or a short off-air capture kept as a fixture with its sentences from another decoder.

The same session showed why the decoder looked missing. Asked for AIS, the agent started a bare `watch` on channel A, which reported no signals for six minutes on a channel carrying traffic: the detector announces a signal after `persist_ms` (3000 by default) and an AIS message is one burst of about 27 ms. The `ais` set and its field-craft line now steer to the decoder. Ideas for the watch itself: a row could carry the detector policy its signal needs (a burst mode's `persist_ms`), so a watch with `modes` naming it sets it; or a watch over a band where every plausible row is a burst mode could say so in its context instead of reading as an empty band.

The first run also listed one MMSI twice, once per channel's job; the row now merges on `mmsi` (one table row per vessel). The map does not merge: it keeps a track per job and key, so a vessel heard on both channels draws two markers and two half-density tracks. Wanted: the map draws the merged group the Subjects table shows (the same holds for an aircraft on two ACARS channels).

The earlier note, for the record:

From the 2026-11-08 live acceptance: 15 min on the HackRF (indoor antenna) and 11 min on the B210 at 161.975/162.025 MHz gave no events; a ring cut showed one 25 ms burst about 12 dB over the floor in 9.5 s, which did not decode. The channels are nearly empty at the field host, so this says little about the decoder. Decode the kept cut with another AIS decoder offline, and retry from a site in view of shipping.

## Feature: SatNOGS support

From the operator, 2026-11-07. SatNOGS (Libre Space Foundation) is the open network of satellite ground stations. SatNOGS DB holds the transmitters (frequency, mode, baud) and the TLEs. SatNOGS Network schedules observations onto stations, and `satnogs-client` with its `gr-satnogs` flowgraphs records each pass and uploads the waterfall, the audio and the decoded frames. Three layers, smallest first:
- **The DB as a catalogue.** Read transmitters and TLEs the way the register is read (`knowledge_lookup`), predict passes for the station, and run a pass job that follows Doppler by retuning its channel inside a held capture. Nothing tracks a moving carrier today; the lease already lets a channel move within its band.
- **Decoders as rows.** The common amateur downlinks: AFSK1200 and G3RUH 9600 AX.25 beside the APRS decoder, GMSK, CW beacons, and NOAA APT from the digital-modes gist, fed by the pass job.
- **The node as a SatNOGS station.** Either take scheduled observations from the Network API and upload the artefacts and frames (an API token and the station id in config, like the SondeHub feed), or run `satnogs-client` against the node's source as an external program.

Antenna caveat: the field host's 2 m / 70 cm vertical hears strong LEO passes only. Spec first; layer 1 is a plan on its own.

## Feature: SatDump as an external decoder

From the operator, 2026-11-15. SatDump is the satellite data suite: a few hundred pipelines
(weather imagery, Inmarsat, Orbcomm) defined as JSON, GPL-3.0, C++ only with no C API or
bindings. It fits as an operator-installed program a row feeds live IQ on stdin, as
`dvbt_decode` runs `dvbt-rx`; it is never linked or shipped (`docs/reference/licensing.md`).
Plan 56's phase 56.5 built the first two rows, `lrpt_decode` and `apt_decode`, on SatDump 1.2.x.
The trial run of 2026-12-10 and the measurements of 2026-12-15 are recorded in the plan and in
the rows' notes. What is left:

- **Passes and Doppler.** No TLEs, pass prediction or Doppler following exist: layer 1 of the
  SatNOGS gist's station stack. The rows end on a `timeout_s` option the operator sets to the
  pass; a job a pass starts would set it itself, and would never need a stop.
- **Pictures from a stopped run.** A stop keeps the node's 5 s bound, and SatDump needs longer
  than that to turn a Meteor pass into pictures, so a stopped job leaves none. The idea kept
  here, beside pass prediction: a job that goes on finishing after its stop, its lease released
  at once and its program given its `finish` grace. It is a new state for the job's record, the
  page, `replace`, a retune and the shutdown.
- **A clean decoder exit with a downstream stage.** A live job on a source whose decoder has an
  outgoing edge and no `finish` block does not drain (`launch.rs`, `drains`). The decoder's own
  exit cancels the job at once and the consumer is cut off mid-buffer. No shipped SatDump row
  has a downstream edge; a `graph put` of one shows it. The fix is to drain when a program has
  a downstream edge, not only on a leaseless job or a declared finish.
- **`apt_decode` needs the network at its start.** SatDump's `noaa_apt` pipeline downloads its
  orbit data when none is cached, and each run starts from an empty home. With the server not
  answering (2026-12-20) SatDump got no further than the download, and after 30 s `zeta modes check apt_decode --strict`
  failed with `exited with signal 15`; `lrpt_decode` passed the same night. A node with no route
  out cannot run the row. Give the launcher's config copy a setting that skips the download, or
  a cached orbit file, and make the failure say what it waited for.
- **The LRPT composites.** SatDump 1.2.2 segfaults while making the false-colour composites when
  no TLE is cached (2026-12-15). The rows' launcher gives SatDump a config copy with automatic
  product processing off, so the job stores the channel pictures and no composites. A row that
  keeps the composites needs a TLE before the run, or a SatDump release that survives without
  one. The config copy is the first row that changes a program's own settings; a general way to
  name one belongs here if another needs it.
- **Versions.** 1.2.2 (2024-11) is the last stable release, and the one proved. The 2.0 alpha
  moved live mode to `satdump legacy live`, and its stats and timeout are partly broken. A block
  has no version ceiling, so the rows say 1.2.x in their notes; a ceiling in the schema is a
  line here.
- **The 80k Meteor pipeline.** It was built as the `pipeline` option after a generated 80k
  signal decoded (deframer lock, RS clean, pictures; 2026-12-15). Its 36-branch interleaver needs
  about 16 s of signal before the first picture, and no real 80k pass has been seen.
- **A real downlink.** The fixtures are generated, so fading, Doppler and a weak pass are proved
  only by the field check (`UAT.md`, 56.5).
- **The L-band rows.** GOES and Elektro write deeper directories than one for each instrument;
  the patterns take four parts.
- **Rows from SatDump's own list.** The pipeline files carry names, frequencies and default
  sample rates, so rows could be generated from them; many of the files hold comments a strict
  JSON parser refuses. Each pipeline reports under its own module names, so each row's status
  fields must be read from a run.
- **The `.cadu`, telemetry and a frame count.** The store takes no `.cadu`, so a stopped run's
  frames are lost with its run directory. A `.cadu` kept would let the pictures be made
  afterwards with SatDump's offline form (`satdump meteor_m2-x_lrpt cadu <file> <dir>`). A frame
  count is the `.cadu`'s size over 1024; the status has none, and a mechanism to read one would
  serve this program only.

What is on air in 2026, to order the rows:

- **137 MHz:** Meteor-M N2-3 and N2-4 LRPT only. NOAA-15, 18 and 19 were decommissioned in 2025,
  so APT is over and the APT entries in the digital-modes and SatNOGS gists serve recordings
  only.
- **L-band with a patch antenna:** Inmarsat STD-C and Aero. Their output is text, so these rows
  need no image path.
- **L-band with a dish:** GOES and Elektro HRIT, then Meteor and Metop HRPT, which need tracking.

## Feature: GEO DVB-S2 reception and measurement

**Built by plan 57 (Phase A, 2026-12-20):** a `dvbs_decode` broadcast row, first-generation DVB-S only, with no range (run only when named) and no decoder of its own. OnAir's receiver runs it through `onair-rx` 0.6.0 at 10 MHz of IQ, so carriers up to about 5.7 Msym/s. Events: `locked`, `standard`, `symbol_rate_baud`, `code_rate`, `esno_db`. A fixture generator, `modes/fixtures/make-dvbs-test.py`, writes a carrier from EN 300 421, and `zeta modes check dvbs_decode --strict` reads `ok`. Proved on that generated carrier only: no dish yet, so a real carrier is an open check (`UAT.md`, plan 57), and so is a second, independent receiver decoding the capture (the receiver stays locked with the randomisation wrong or I and Q swapped). The how-to is `docs/how-to/receive-dvb-s.md`. Plan: `docs/superpowers/plans/2026-12-20-dvbs-broadcast.md`.

**Built by plan 57 (Phase B, 2026-12-20):** the row's OnAir entry passes `--standard dvbs` and `--ts-port`, so `onair-rx` 0.7.0 gives the carrier's transport stream to the node's service list, pictures and sound, unchanged from DVB-T's path, and a DVB-S2 carrier no longer locks. The events gain `mer_db`, `roll_off` with `roll_off_source`, `offset_hz`, `inverted` and the Reed-Solomon counts, and `code_rate` is the program's own. A handler file's entry may now name its own least version (`"version": {"min": ...}`), so the entry needs 0.7.0 while the file's other 28 entries keep 0.6.0. Proved on the generated carrier through the shipped entry (the strict check, and a scratch node listing the four services, refusing the scrambled one and showing ZETA TEST 1's picture). Open: `onair-rx` 0.7.0 is built locally, not pushed, tagged or installed for the node's account; live checks 57.6-57.9 in `UAT.md`.

**Phase C, not built.** The decoder question is settled (operator, 2026-12-20: support any and all, since none is known to be the better one): every candidate comes in as a handler of `dvbs_decode` beside OnAir's (a `dvbs-rx` wrapper on DecSAT, and modemdvb in `dvbt-rx` or a sibling), the handler policy picks, and one replay of the generated carrier compares them. No one of them is made the row's own decoder until that comparison, and a real carrier, say which. Still waiting on the operator: symbol rates above about 5.7 Msym/s (a row's input rate that follows the job's band, a new node mechanism); the L-band front end (a source-level record of a converter's local oscillator and inversion, so a range is possible); the `dvbs2_measure` row below; and `dvbs_ip_decode` against the scope line below.

- `symbol_rate_baud` and `offset_hz` are integers only because `onair-rx` prints them so; the entry does not convert them.
- A DVB-S2 carrier cannot be told from no carrier on `dvbs_decode`: both read `locked: false`. A `dvbs2_measure` row (Phase C) is where it gets named; an identify match on a field value is no longer needed for it.
- After about 2 s of full-scale noise, OnAir's search sometimes misses the carrier that follows (seen in the wrapper's tests, 2 of 32 runs, in 0.6.0 too): an upstream receiver matter.
- The page's box menu offers `dvbs_ip_decode` but not `dvbs_decode` (`crates/zeta-ui/web/actions.js`, the `handled(...)` list).

From the operator, 2026-11-15. Motivated by "Don't Look Up: There Are Sensitive Internal Links in the Clear on GEO Satellites" (Zhang, Dai, Ryan, Levin, Heninger, Schulman; ACM CCS '25, https://doi.org/10.1145/3719027.3765198), a passive scan of 39 GEO satellites / 411 transponders with ~US$600 of consumer kit that found about half of GEO IP links carry cleartext third-party traffic (cellular backhaul with call audio, SMS, IMSIs and keys; banking; grid; military tracking). The lesson is that operators should encrypt; the receive-and-measure half of that is a clean capability for this node, on the same L-band front end as the GOES/Inmarsat work in the SatDump gist.

Scope is the signal, not other people's payloads:

- **L-band dish front end.** A dish + LNB downconverts Ku/C to an L-band IF the B210 can take; shared with the GOES/Elektro HRIT and Inmarsat rows. A source concern, not a decoder one.
- **A `dvbs2_measure` row.** SatDump's DVB-S2 pipelines or `gr-dvbs2rx` as an external program (the same operator-installed, never-linked model as `dvbt-rx`): lock, MODCOD, symbol rate, roll-off and Es/No as events. "What is on this transponder and how strong", stopping at the signal boundary — no GSE/MPE decapsulation, no IP reassembly. This is the part worth building first and it needs no new output path.
- **Public content on the same dish.** The HRIT/Inmarsat SatDump pipelines are the legitimate decoded content; those already sit in the SatDump gist above.

Deliberately not built: a general "decapsulate GSE/MPE and reassemble every IP flow on the transponder" stage. A transponder multiplexes dozens of independent networks into one downlink, so such a stage intercepts all of them at once; that is interception of third-party communications regardless of their lack of encryption (and, for the field host, an offence under the AU Telecommunications (Interception and Access) Act and the Radiocommunications Act's provisions on intercepted content, encryption or not). An ACL on which node caller may run it does not change what it captures when run, so a login does not turn it into a self-audit.

The one defensive case that is legitimate, if it is ever wanted, is narrower and is a different feature: verifying that **a carrier the operator is authorised over** (an own or leased forward link, not a shared transponder) is not carrying the operator's own data in the clear. That version is scoped by authorisation over the carrier and by filtering to the operator's own identifiers before anything is stored or shown, and it would ride the restricted-row ACL work (`## Access: ACLs on restricted rows`), not stand in front of a general harvester. Spec on its own, with the authorisation story first, if it is ever picked up. Until then this section is the measurement row and the dish, nothing that reassembles payloads.

## Feature: packet capture output for Wireshark

Spec: `docs/superpowers/specs/2026-11-19-packet-capture-wireshark-design.md`. Phase A, the stored capture, is built by plan 41 (`docs/superpowers/plans/2026-11-19-packet-capture-wireshark.md`): the APRS row and frame rows write pcapng files served at `/captures/<id>.pcapng`. What remains is phase B, the live feed (GSMTAP over UDP first, then extcap, each with its own plan), the `.ts` egress for a DVB-T multiplex's transport stream, and capture of restricted rows behind access control.

From the operator, 2026-11-19: Wireshark support, for lawful, research and education use. Nothing writes a packet capture today: a decoder's frame leaves the node as a JSON event, and a stream's payload has no kind for a packet's bytes. The idea is one shared output, not one per decoder: any job whose decoder cuts frames can also give them as a pcapng stream, each packet with the frame's own time, the job, the source and the frequency in its comment.

- **What it carries first.** The frames the node already decodes: AX.25 from the APRS row, the frame rows' cut frames (`bytes` is already in each event), the transport stream of a DVB-T multiplex once `dvbt-rx` delivers one (the service-list step above), and the signalling of the digital voice rows. That is the research and teaching case as it stands: open a live amateur packet channel or a broadcast multiplex's tables in a dissector.
- **Two ways out.** A stored capture (the stored-artefact path the SatDump and DVB-T gists both want, served by id) and a live one: Wireshark's extcap interface runs a small program that lists a node's jobs as capture interfaces and pipes one job's packets in, so the node needs only a stream to read and Wireshark is never started by the node.
- **Link types.** To be chosen per row from the registered ones (AX.25, MPEG-2 transport stream, raw IP, the user-defined range for a frame row with no dissector). GSMTAP over UDP is the other candidate for radio protocols and takes no file format at all. Which dissectors exist for which of our rows is unchecked.
- **A stream kind for bytes.** The same gap the DVB-T gist records for the transport stream: a `packet` (or byte) payload beside `event`, which a program row may also write. One design should serve both.
- **Restricted rows.** A capture of a row marked `access: restricted` (pager text) is restricted the same way, and waits on the ACL work like the row's events.

What the purpose does not change: the boundary in the DVB-S2 gist above. A capture holds whatever the decoder under it produces, so "research only" on the output decides nothing; the decoder's scope does. The output is built for the rows above, and the general GSE/MPE decapsulation stage stays unbuilt. The authorised-carrier check described there would write its filtered result through this same output. Whether a research mode goes further than that is the operator's ruling to make in that section, with the authorisation and storage story written first; it is not implied by this one.

DecSAT (GPL-3.0-or-later, read 2026-11-19 at its v1.11.0, not run) is the reference for the live form: it starts Wireshark itself with a pipe on stdin and the RTP heuristic on, and writes PCAP in parts for tools that read finished files. Spec first; the stream kind is the first question.

## Worker: a deployed worker's restart count ran into the thousands

Found by the sweep spike on the field host's B210 (plan 36, spec section 8, item 5): the deployed node's worker record for the radio showed 2395 restarts. The cause was not looked into. Read the worker's own stderr lines in the journal (prefixed `zeta-soapy-worker[<id>]: `) and the node's `soapy worker for <id>:` lines to see whether the count is a driver crash loop, the clock guard's stream restarts or a respawn loop on a faulted device, and when it climbs; plan 36.1 ships the worker's new protocol and ring, so measure the count again after the deploy first.

## Soapy: the reader's read length while a scan holds the source

A tune waits up to one read of the Soapy reader (10 ms: `max(16384, rate/100)` samples) before it can run, and a scan tunes every few tens of milliseconds. A shorter read while a time-shared lease holds the source would let the tune in sooner, but each shorter read costs a ring slot (a slot holds a whole block whatever its size), so the ring fills sooner. Measure the sweep with the read at 2 and 5 ms against the ring's drops before changing it.

## Sources: widen a held capture by dropping its depth

What was asked: a source's capture held by narrowband jobs widened by dropping its sample depth to a lossy one. The depth belongs to the whole stream, so every holder would get the coarser samples, and a sweep of the extra band would tune away from the jobs. The form that works is one wider capture at a depth that sustains it, with the jobs fed through the channel bank. It waits on plan 36.1's live numbers (`UAT.md` "Plan 36.1" check 5: each depth's measured rate, and a narrowband demodulator and a decoder compared at the source's own depth and at the lossy one).

## Soapy: probe a lossy depth on first use

Plan 36.1 probes every depth the link carries at open, the lossy ones included, because a source's capability record cannot change while it runs. Probing a lossy depth on its first use (a scan's `bits`) would keep a first start short, but needs a capability record that can change under a running source (and a `Port::capabilities` that is not read once).

## Node: measure a struggling link again by itself

The deferred half of plan 36.1's link diagnostics (spec 4.6a): the node notices recurring sample loss while streaming at a rate it measured clean (devices added around the radio on the same bus, a cable gone marginal) and measures again when the source is free, saying why. Today a measure again is the operator's call (`source_measure`, the page's "Run link diagnostics") or a change of the link's negotiated speed. `PortStats.tune_gaps` is what makes the steady-streaming loss countable: a tune's own overflows no longer count as `overflows`. It belongs with "Node: a baseline of the host's capabilities" below.

## Worker: pack small blocks into one ring slot

Each block takes a whole 2 MiB slot, so a B210's 10 ms blocks fill the 64 MiB ring in about 155 ms at 30.72 Msps; packing several small blocks into one slot (or sizing slots to the block) would buffer the full ring's worth of samples.

## Test: three real-time tests failed once each on a loaded host

Seen 2026-11-14 in full workspace runs with the host's load average between 20 and 30 (other builds running); each passed three single reruns, and none is near the code under change that day:
- `modes_check::an_operator_parser_row_is_checked_over_the_framing_family`: `dnp3_link: fail: no event within 10000 ms`.
- `mix::both_tones_are_heard_and_a_continuous_tone_has_no_gaps_at_100_ms_blocks` (`mix.rs:241`).

Each waits a fixed time on a real-time source or an external program. Reproduce under load (`taskset -c 0,1` plus a busy loop on each CPU) before widening a margin.

Checked 2026-12-06 (cleanup round 6), each test looped under `taskset -c 0,1` with a busy loop on each CPU, 40 runs: the parser-row check passed 40 of 40 (about 0.6 s a run; its 10 s is the row's own `within_ms`, which the test writes) and the mix test at 100 ms blocks passed 40 of 40. Neither reproduced, so both lines stay open and both tests are unchanged. The mix's playout was rebuilt after the failure was seen (plan 51, `50c3a104` to `24664b64`, 2026-12-06), so the mix line may already be fixed; the "no gaps" check measures frame spans (signal time), not wall time. Seen at a load average of 20 to 30, which two busy loops do not match.

Seen again during plan 38 (2026-11-14 to 2026-11-16), each passing when re-run alone: `mix::both_tones_are_heard_and_a_continuous_tone_has_no_gaps_at_100_ms_blocks`, the composite video test `a_gap_in_the_input_time_keeps_the_lock_costs_a_field_and_counts` (`zeta-dsp/tests/composite.rs`), and the page scenario `job_row_two_lines` (it now waits for the row to be laid out before measuring, cleanup round 0).

The ACARS oracle test (`acars::tests::acarsdec_decodes_our_fixture`) was fixed on 2026-11-29 by `6f59df00` (acarsdec is fed on a pipe until it writes the block, so its exit at the end of a file no longer races its decoder) and its failure message carries the program's stderr; it passed 60 of 60 under load on 2026-12-06 (cleanup round 6), so its lines are gone. The composite test `a_gap_in_the_input_time_keeps_the_lock_costs_a_field_and_counts` was checked 2026-12-06 with `--features test-fixtures` under `taskset -c 0,1`: 40 of 40 passed beside two busy loops (run beside a second loop set, so about four loops on the two CPUs) and 20 of 20 beside six; it did not reproduce, the test is unchanged and the line stays open (the failure was seen at a load average of 20 to 30).

## Test: the UI suite's shards against their deadline

The suite runs in five shards at once (`SHARDS` in `crates/zeta/tests/ui.rs`), cut where `SHARD_STARTS` in `crates/zeta-ui/tests/e2e/ui.py` says each begins; a shard still running after the deadline in `crates/zeta/tests/ui.rs` (450 s with five shards, 450 s times five over the shard count with fewer; or `ZETA_UI_DEADLINE_S`) is killed. On a push CI runs only the `SMOKE` set in `.github/workflows/ci.yml`, in one shard with `ZETA_UI_DEADLINE_S` at 900 s; the whole suite runs there only from "Run workflow". The cuts went from two shards to three (cleanup round 3), four (plan 44, 262 scenarios) and five (plan 49, 283 scenarios at 232 s to 280 s a shard on a loaded 12-CPU host), each time to keep every shard under the deadline; there are 321 scenarios now. When new scenarios eat the margin, move the cuts from a `ZETA_UI_PROFILE` run, or add a shard, before raising the deadline.

Open: pinned to two CPUs (`taskset -c 0,1`) the whole suite was CPU-bound, and `scan_looks_and_sweep_time`, which passes alone, failed under that load; what starves it is not known. (`wide_view_keeps_the_view_while_its_scan_takes_the_radio`, seen with it, was the scenario reading its scan's id before the last zoom step's scan replaced it, fixed in cleanup round 6.) The `ui` job prints the runner's CPU count (`runner CPUs:`): read it from a run to confirm the 2 that AGENTS.md assumes.

## Page: pointer movement over the page is costly

From the operator, 2026-11-09: the desktop mouse lags, worst while the pointer is over the node's page in the browser (the browser held about a third of a core with the page open; the host itself was idle). Cleanup round 3 profiled the page's pointer handlers in headless Chromium (four rigid jobs, 4 s of pointer moves, 60 moves a second): pointer moves outside a drag cost no script time (the hover readout, `hot` outline and tooltips are CSS and enter/leave handlers; no redraw per move), and an idle page spends about 4 % of a core in tasks, 3 % more with the pointer moving (the browser's own event dispatch). A drag's moves are now coalesced to one piece of work per animation frame. So the page's handlers are not what held a third of a core on the operator's desktop; what is left is the canvas path, which headless Chromium cannot show (no GPU):
- The waterfall's main canvas is made with `willReadFrequently: true` (software canvas) although `getImageData` is never called on it; it scrolls with a `drawImage` of itself and one `putImageData` per column. Whether a GPU canvas is cheaper for that pattern is unmeasured; try it on the operator's desktop with the browser's performance panel (a one-line change in `waterfall.js`), and compare the browser's CPU with the page open on a waterfall with several live jobs, pointer still and moving.
- The overlay canvas is cleared and drawn in full on each drag frame (a full-canvas `clearRect` and two rect draws); cheap beside a column paint, and only during a drag.

## Origins: which site sent this burst

Plan 37 gives each candidate an expected level (power, distance and a simple path-loss model), so the first option below has its per-site side; the per-burst comparison is still unbuilt.

From the operator, 2026-11-09: when several licensed sites share one channel, the map lights every candidate and nothing says which one sent a given burst. Options, cheapest first:
- **Per-burst strength against each candidate.** Compare a burst's received level with each candidate site's expected level (power, antenna height, distance, a simple path-loss model) and rank the sites per burst, not per band. Uses only what the register and the detector already give.
- **Bearing from a two-channel coherent receiver** (the B210 has two). Two antennas half a wavelength apart give an angle of arrival per burst from the phase difference; front/back ambiguity is resolved against the register's candidates. The map draws one bearing line per burst. Needs a phase-calibration step and a second antenna.
- **Time difference of arrival with a second synchronised receiver.** A fix without directional antennas; needs GPS-disciplined clocks on both (see "Station: discipline the B210 to its GPS module") and a federated node.
- **A directional antenna**, swept or fixed, judged by burst strength.
- **An identity in the frame** (station ID), only where the protocol is a clear, standards-based one the node may decode; never for payloads the field craft says to report, not decode.

Keep live examples out of the repository: no site names, frequencies, distances or bearings from real observations of infrastructure.

## Sets and plans: the operator's own, kept on the host

From the operator, 2026-11-22, parked. A node already reads the operator's sets from `--sets-dir`, but two things an operator's set needs still mean a code change or a step by hand after every `set_start`.

- **A `job_start` member cannot carry an attach.** Only `Member::PlanStart` has `attach` and `language` (`sets.rs`), and a plan is a numbered raster. A set of single-frequency voice members, the usual shape of an operator's set built from licensed or measured centres, starts its demodulators and decoders and leaves every `transcribe` to `job_attach` by hand, lost again at `set_stop`. Give the member `attach`, `language` and, for a kind with several voices, `stream` (a list, so one member can have both slots transcribed), checked at load as `job_attach` checks them, started with the member, recorded in the set's instance and stopped with it.
- **Channel plans are compiled in.** `plans.rs` holds each `ChannelPlan` as a constant in `PLANS`, so an operator cannot add one without a build. Read operator plans from a `--plans-dir` (default `$XDG_CONFIG_HOME/zetasdr/plans`), one `*.json` file each, with the mode registry's rules as sets have them: read after the built-in ones, an operator plan with a built-in's `id` replaces it, a file that does not parse or validate is listed `broken` and never stops the node. A plan file lists its channels either as segments on a raster or as explicit centres with their own numbers, since an operator's channels are often assignments that share no raster; `no_voice`, `deviation_hz`, notes and groups as the built-in plans have them. `channel_plans`, `plan_start`, `jobs_stop` and a set's `plan_start` member then take them as they take a built-in plan.

Both are data on the host, never in the repository: the files name the operator's own frequencies.

## Plans: a `pocsag_au` channel plan

From the operator, 2026-11-09: there is no POCSAG channel plan, only the `pagers_au` set (a span watch that starts decoders on carriers it detects). An always-on plan (one pocsag_decode per register-assigned pager channel in the region, as `acars_vhf` does for ACARS) would decode a quiet channel's first page without waiting for detection. Build it from the register's assignments rather than a hand list, and keep the set as the default.

## Station: USB 3 noise near a 2.4 GHz mouse receiver

Field note, 2026-11-09: the desktop's wireless mouse receiver shares the room with the B210's USB 3 link (5 Gbps), a known 2.4 GHz noise source. If drop-outs return with the B210 streaming, move the receiver onto an extension lead away from USB 3 cables, or put the B210 on a ferrite-clipped or USB 2 cable. Not a node change; recorded so the cause is known.

## Access: APRS station movements are personal data

From the operator, 2026-11-09: aircraft and radiosonde positions are fine to keep, but an APRS station's position reports are a person's movements, even when the ham chose to beacon them. Today `aprs_decode` writes every position into `events.log` and the map keeps a track per station. Treat them like pager text: mark the row `access: "restricted"` (the marker plans 29 and 31 introduced) so the coming ACLs can gate them, add a retention limit for APRS positions in the event log, and let the map show a station's latest fix without keeping a trail by default. Never commit real APRS tracks or callsign positions to the repository (fixtures stay synthetic, as they are now: `VK3ABC`, the APRS specification's example positions, the demo station).

## Sources: attach and detach a radio on a running node

From the operator, 2026-11-09. Sources exist only as flags on the node's command line (`--source-soapy`, `--source-kiwi`, `--source-node`, `--source-vrt`, `--source-file`) and are not persisted, so adding a radio or taking one away means editing the service unit and restarting the node: every running job drops and resumes from state, the page reconnects, and a one-shot cannot do it at all. The day's example: detaching an unplugged HackRF, which the worker had been faulting every 5 s, was a unit edit and a restart. Wanted, as one mechanism for every source kind:
- `source_attach` (`id`, `kind`, the kind's args as the flag takes them, optional `position`) and `source_detach` (`id`), applied by `Node::apply` like every other op, on the CLI (`zeta source attach soapy hackrf driver=hackrf,gain=45`), HTTP, MCP and the agent. Attach validates as the flag does (gain range, device present or seen before, id unused) and starts the worker; detach refuses while a job holds or follows the source, naming the jobs, and takes `replace` for the ones the operator says may stop (the agent never decides that itself). A detached Soapy source's `sources/<id>.json` stays, so a later attach keeps its cap, pin and gain.
- Persist the set of sources in the state directory beside the jobs, pins and gain, so `serve` resumes them and the flags become the first seeding, not the truth; `source list` is the truth. Decide what a flag and a persisted record disagreeing means (the flag wins and is logged, or is refused as a duplicate id).
- Secrets: a Kiwi password or a node secret must not land in `ops.log` or the persisted record as an op payload would; the op takes an environment variable name (`ZETA_KIWI_PASSWORD_<ID>`, as the flag does without `/PASSWORD`) or a reference into a secret store, never the secret.
- Page: a Radios menu with Add (kind, id, args) and Remove on the source's tab, behind confirmation, as the Jobs pane's Clear all is.
Not the same as the worker's healing (plan 20), which keeps an unplugged device attached and faulted until it returns: that is the device's state, this is the operator's intent.

## Sources: a source that delivers spectrum rows (a Kiwi's waterfall, an FPGA front end)

From the operator, 2026-11-09, attaching a KiwiSDR: "the Kiwi has a wideband RF view; are you sure we cannot tap into that?" Today the node takes only IQ from a source and runs its own `fft`, so a Kiwi source is its 12 kHz IQ channel and nothing else. The Kiwi's waterfall is a second websocket (`W/F` beside `SND`, which `zeta-source-kiwi` recognises and ignores) that streams its own FFT of the whole 0-30 MHz: 1024 bins of 8-bit dB per frame at the chosen zoom (zoom 0 is the whole band, about 29 kHz a bin; each zoom level halves the span; up to about 23 rows a second), with `SET zoom=.. start=..`, `SET maxdb/mindb` and `SET wf_speed`. It is a spectrum, not IQ: nothing can be demodulated from it, but it is exactly what a `spectrum` job's `fft` node produces and what the page's waterfall and a `watch`'s `detect` consume. A waterfall takes one of the Kiwi's waterfall-capable channels, fewer than its receiver channels on many Kiwis (the status page's `mode=rxN.wfM`). Wanted, as one mechanism and not a Kiwi special: a source capability `spectrum: {min_hz, max_hz, bins, rows_per_s}` for a source that can deliver spectrum rows itself; `spectrum` (and a span `watch`) on such a source expands to a `source_spectrum` node in place of `fft`, publishing `spectrum` rows with the source's `center_hz`/`bandwidth_hz` and a calibration offset, and the band it asks for picks the zoom and start; `measure`, the demodulators and the decoders still take the IQ channel. The same shape serves a future FPGA/PFB front end that computes its spectrum on the device and a `--source-node` forwarding another node's rows. The page then shows the Kiwi's whole HF band on its tab while one 12 kHz channel is worked on it.

Built in plan 36.2: a `scan` on a source whose `capabilities.sweep` holds the span is swept by the source itself (`Port::sweep`; a KiwiSDR's waterfall stepped through zoom and centre), its rows forwarded as scan rows beside the source's other jobs. Still wanted: a `spectrum` job (and a span `watch`) reading a source's rows instead of running `fft`, and a `--source-node` forwarding a far source's rows (today a scan on it steps).

From the KiwiSDR server source (jks-prv/Beagle_SDR_GPS, read 2026-11-09), what the stream is and where its limits sit:
- Each `W/F` frame is a 16-byte header (`W/F` tag and a pad byte, then `x_bin_server`, `flags_x_zoom_server`, `seq` as little-endian u32) and 1024 unsigned bytes, one per display pixel: `dB = byte - 255`, nominally dBm at the antenna (the server maps 0..-200 dBm to 255..55; `MSG wf_cal=` carries the operator's calibration offset, applied by the client). Frames with the compression flag are IMA ADPCM, 2 pixels a byte and 10 tail samples to drop; `SET wf_comp=0` turns it off (zoom 0 is never compressed). `SET wf_speed=1..4` picks 1, 5, 13 or 23 frames a second. `SET zoom=Z cf=KHZ` (servers from v1.329) places the view: span is 30 MHz / 2^Z, Z 0..14; `SET interp=` picks how the server's FFT bins (8192 points, 4096 used at zoom 0, about 8 kHz each) fold into the 1024 pixels (max, min, last, drop, cma; 13 is drop with CIC compensation); `SET window_func=` picks the window. The first 2 to 4 bins of each frame are zeroed for DC. A `W/F` connection needs a waterfall-capable channel, and the connection's `MSG wf_chans=0` says none was free (an audio-FFT channel instead).
- The 1024-pixel width is a server constant (`WF_WIDTH`), so the 29 kHz-per-pixel full-band view cannot be sharpened from our side at zoom 0. It can be sharpened the way our `scan` already does on a local radio: step one `W/F` connection through zoom and centre (`SET zoom= cf=`, a dwell for the CIC to settle, 23 frames a second), and assemble `spectrum` rows per step. That is the same job shape as `scan` with the Kiwi's own FFT in place of ours, with a calibrated dBm scale our local radios do not have. Changing the width itself would mean running a forked Kiwi server.
- The same tree carries an unreleased wideband IQ mode: a `wb` FPGA configuration (one receiver, one waterfall, IQ at 72, 108, 144, 192, 204, 240 or 300 kS/s as 16-bit little-endian over `/wb/<ts>/SND`; kiwiclient already has `--wb`), an experimental SpyServer-protocol server on port 5555 for SDR++, and a browser refusal ("configured for non-web, wideband connections only"). It is hidden: the admin page's selector is compiled out (`var wb = 0`), the `wb.*.bit` bitstreams are not installed by the Makefile and the changelog has no entry. It would turn a Kiwi into a single-user 300 kHz receiver, so it is not for a shared one; watch the releases, and if it ships, a `--source-kiwi` with `wb` is a sample-rate change, not a new source kind.

## Spike: wideband views from the Kiwi and from custom B210-clone gateware

From the operator, 2026-11-09. Two wanted outcomes, both through the spectrum-rows source above: (a) the Kiwi's wideband view on the page, one `W/F` connection stepped through zoom and centre as `scan` steps a radio; (b) custom gateware for the station's B210 clone (a larger FPGA than the original; UHD 4.6 sees it as a stock B210 today) that computes a wideband spectrum on the device and delivers rows beside the IQ, shown on the page the same way. Spike first, no spec yet: confirm the clone's FPGA part, how its image is loaded and built, and how rows would reach the host; then decide. Start with (a), which needs no hardware.

Outcome (a) is closed by plan 36.2: a scan on a KiwiSDR sweeps its whole range over one `W/F` socket stepped through zoom and centre. Outcome (b) stays open.

## Video: the audio subcarrier stage

`subcarrier_demod` per spec 5.4 of `docs/superpowers/specs/2026-11-06-video-decode-design.md` (the 6.5 MHz sound of a TV-style carrier). It takes its input from the demodulator before decimation when the composite rate is under 2 x 6.5 MHz, so the subcarrier survives the decimation.

## Video: a true chroma notch and chroma decode

The luma path's 3 MHz low-pass stands in for a chroma notch, and colour is not decoded. Add the notch at the subcarrier of the detected standard, then PAL and NTSC chroma decode.

## Video: fixtures of the four bench transmitters

Recorded 2026-11-10 (UAT 28.2) under a private path, kept out of the repository, with a note beside them.
- What: 0.5 s IQ cuts at 30.72 Msps cf32 (about 123 MB each).
  - The analog 1.3 GHz VTX in the 23 cm amateur band: clean at its rated 12 V, distorted when undervolted at 5 V.
  - Two digital links, for a later layer-4 look that is parked: a 2.4 GHz frequency-hopping reversing camera (linked and idle), and a 5 GHz Wi-Fi-based HDMI sender's beacons.

Still to do: point the composite tests at the analog cuts. A test reads them through an environment variable and skips when they are absent, as `bits_chain.rs` does for private captures. Decimate to the composite rate in the test, rather than keeping a second copy.

## Video: a thin rail tag hides its thumbnail

A live thumbnail rides a video job's tag on the waterfall, but the rail gives a tag `.thin` when it overlaps the tag above it (`layoutRail` in `overlays.js`), and the rule `#rail .job-tag.thin > *` (in the page's `style.css`) hides a thin tag's children, so the thumbnail canvas is hidden (and holds no socket). That is common in the narrow footprint's short rail; a lone tag there is a full tag and shows it. The Video tab and the full view always work. Give a thin tag's feed a place (the tab's strip, or a taller tag).

## Video: PAL line numbering

The decoder counts line 1 from the pre-equalising pulses; real PAL counts from the first broad pulse, so a real VTX's picture may sit about 2.5 lines low. Check on the bench fixtures and shift the count if so.

## Video: odd and even field rows are not tested for alignment

Fields are shown one at a time. Weaving the two fields into a frame is later, and needs a test that odd and even rows line up.

## Video: B210 overflows at 30.72 Msps since plan 28.1

UAT 28.2 (2026-11-10) found the field host's B210 overflowing about 15 times a minute at 30.72 Msps, where plan 28.1's probe measured none. On the 20.48 rung it was about 6 a minute. Each overflow costs the decoder a field, which the operator sees as ripping.

The B210 sits on a chipset USB controller, shared with a webcam and an idle second SDR, while the CPU's own USB controller is empty. To do:
1. Move the B210 to a CPU-attached port, or to a USB card of its own.
2. Run the rate probe again (re-probe a radio: stop the node, drop the `capabilities` key from its source record, start it), and count the overflows a minute against today's.
3. Report the overflow rate on the source (`stats.overflows` is cumulative), so a regression shows without a stopwatch.

The same question at lower rates: the field host's B210 also overflowed every few seconds at 10 and 30 Msps (found while recording a multiplex for plan 39, 2026-11-14). The IQ history no longer loses what it held to each overflow (it keeps it as segments), so this is now only about the lost samples: `stats.overflows` counts them.

## Video: `sharp` runs at about 1 frame a second

UAT 28.2: `sharp` (full width) showed about 1 frame a second on the bench, which is a slideshow. The spec's profile allows up to 5 a second, and `smooth` keeps up.

Find where the rate goes: the full-width PNG encode on `spawn_blocking`, the newest-frame slot dropping under a slow encode, or the page's credit (`ws_credit_skipped` and `video_frames_skipped` on `/health`). Then either reach the profile's rate or make `sharp` an explicit stills mode.

## Video: line timing jitter at modest SNR

UAT 28.2: at 16-23 dB SNR the picture tears between the fields lost to overflows, presumably from line syncs misread in noise. Tune the line PLL (its gain and how it rejects an outlier edge) against the private 1.3 GHz fixtures, and add a test with noise added to a real cut.

## Kiwi: pair the waterfall socket with the IQ session to save a user slot

A scan's `W/F` socket stands alone and costs one more user slot while it runs (plan 36.2). Paired with the IQ session's timestamp it would share the session's channel. The server ends a pair together (closing the `W/F` stops the `SND`), so the socket would have to be parked, not closed, at a sweep's end. To settle on the live Kiwi's server version: UAT 36.2 check 2 (V1, V3, V4).

## Sources: the HackRF's firmware sweep behind `Port::sweep`

The HackRF's `hackrf_sweep` firmware mode is a second self-sweeping source: a span in one pass at a much higher rate than stepped tunes. Its `Capabilities.sweep` and `Port::sweep` would reuse the scan's source path; the open questions are its bin widths and the gaps between its steps.

## Page: a self-sweep's rows as the coarse layer under the same source's fine capture

Today the waterfall follows the scan and hides the fine rows of a capture on the same source. A self-sweep's rows could draw as the coarse layer beneath the fine capture, as another source's scan does for a source with a scanner.

## Scan: a `source` scan left waiting

A `source` scan left waiting retries every 16 s for as long as it runs; an operator stops it.

## Follow-ups from the live view and the plan 36 run (2026-11-12)

From the first live run of plan 36 and the live-view fixes after it. Each is small.

- **The rate probe under-measures on a busy host.** On the field host the probe at a node's start put all three link depths at the same cap, and a `source measure` on the idle radio an hour later put the lossy depth at twice that. A probe taken while the host is starting other work should not be cached as the radio's figure: probe when the host is quiet, or keep the best of two.
- **`slow_tunes` under-counts calibrating tunes.** The rule is ten times the median tune; through the node a tune's median is about four times the device's own, so a calibrating tune (about eight times the median on the field host's radio) is not counted. Count against the fastest tunes, or a fixed multiple of the lower quartile.
- **Two pages on one self-sweeping source share its one scan.** Both adopt it and each moves the other's view. Give each page its own view where the source allows a second waterfall connection, or show who moved it.
- **A KiwiSDR pauses its own waterfall** for about two seconds every quarter of a minute under load (seen with a raw connection too). The stream rides through it; the page could mark the gap rather than stretch the last row.
- **The wide view leaves a stopped `scan` row a gesture.** The page restarts its own scan (tagged AUTO) over each new view, and every one stays in the jobs pane as `stopped`. Re-aim one scan where the node can, or keep the page's own ended scans out of the pane.
- **A view of several gigahertz fills slowly, and the canvas clears on the way back in.** The first sweep of a wide view paints step by step from blank, and zooming back in to one capture starts the waterfall over. Keep what was painted under the new rows in both directions.
- **Inside one capture, near its edge, the wheel is not exactly on the pointer.** The view is moved inside the capture; staying on the pointer would cost a retune a notch. The operator's call, not yet made.
- **The held radio's buttons are thinly tested in the browser.** The suite covers `move capture to <f> MHz` on a recording; `widen capture to <W> MHz` needs a source with more than one rate, and "Fit capture to jobs" under the radio's tab has no scenario. Give the harness a source with a rate ladder.

## Policies: one place for the operator's choices, and the waterfall behind the map as the first

From the operator, 2026-11-12. While the map is shown in the waterfall's place the page drops every spectrum row (`waterfall.js` `behindMap`), so the waterfall's history has a gap for as long as the map was up. Job events are not affected: they come over the source's event feed. Make it a policy the operator sets and can make their default, for example `view set behind_map pause|paint`: `pause` is today's behaviour, `paint` keeps drawing into the hidden canvas at the browser's cost.

Not built on its own, because more such choices are coming and they want one home: the page's `view set` policies, the agent's radio policy and its allow gates (stops, replace, widen, capture deletes, signatures), the per-source capture policy (`source_set_capture`) and the handler ranking (`handler_policy_set`, kept in `handler-policy.json` in the state directory) are each kept in a different place today. Design them together, possibly as part of a permissions and authorisations framework: who may set a policy, where its default lives (a page, a node, a source, an operator), and how a caller without the right is refused. The `view set` policies are now kept for the browser (shared across tabs, navigation states per tab).

## Register answer: later stages (plan 37)

From the operator, 2026-11-12, while settling plan 37 (`docs/superpowers/specs/2026-11-12-register-answer-design.md` section 6). Not built by that plan; each is a gist, not a spec:
- **A context menu on a map site:** any operation that applies, including starting a decoder for the site's channel and emission, and turning a directional antenna that covers the band toward the site's bearing where it is on a rotator.
- **A moving observer:** position from a live feed (a vehicle, an aircraft), and candidates ranked by how well each fits the level measured along the track.
- **Register labels on scan rows**, and smarter decoder placement in a watch from the candidates' rank.
- **Licence condition text and "new since" history** in the answer.
- **Terrain** in the propagation estimate, and live conditions for ducting and skywave.
- **Fleet questions** (which node is best placed for an emitter), **calibration references** (known frequency, power and position), **training labels** from the register, and **publishing observations outwards**.
- **Other regulators' registers and non-regulator sources** behind the same answer type, each with its own register queries.
- **A larger antenna azimuth database** in the register service as a refinement of the beam term; it multiplies the service's footprint, so it is the operator's to schedule.
- **Offering proven register queries to the register service's sample-query catalogue**, and any new function there that its other clients would also use.
- **A per-signal absolute level** from a calibrated source, to feed the verdict's level term.

## Register answer: follow-ups from the plan 37 build

- **The search box clamps at the antimeridian** instead of splitting into two longitude ranges.
- **Area-wide devices are ordered by frequency**, not by nearness to the signal.
- **Selected and matched site styling hides the confirmed ring.**
- **The off-site partner frequency of a signal's licence is not marked on the waterfall.**
- **The station antenna's azimuth weighs the origin score but not the candidate rank** that Identify and the page's top three use.
- **The identify verdict event and the job context carry the whole register answer**: cap what the event carries.
- **A ground-wave candidate gets a free-space level.**
- **`matched` counts raw rows after the query's limit**, not the devices that matched.
- **`link_far_end` compares quoted ids through a view**, so `zeta registers check` may print `ok 0 rows` for it: check it by hand against a known link.
- **A possible flake in the CLI test `job_start_takes_dwell_ms_and_average`** under parallel load: not reproduced on 2026-12-06 (40 runs pinned to `taskset -c 0,1` beside four busy loops, 0 failures), so the test is unchanged and the line stays open.
- **The origin summary names the register's status only when nothing is lit**: when the licence list failed but an area-wide row lights a site, it lists the site without saying the list was incomplete.
- **The `candidates` register query still reads every device row** (about 0.6 s whatever the band or the box, measured against the live register on 2026-11-14; it was 0.4 s on a small box and 1.9 s on the whole globe before the query was made to start from the device table). A frequency prefilter cannot be exact: the register's widest bandwidth is far wider than any band, so "widened by the widest licensed bandwidth" filters nothing. The real fix is an index in the register service on a device's band edges, which its other clients would use too.
- **A same-frequency network is counted by callsign, else by the holder's name** (with the centre and the emission): a network whose sites carry different callsigns and holders is not seen as one, and only an `agrees` verdict names the count. The count is unit-tested and wired into the provider, not yet seen on a live "What is this?".
- **`knowledge lookup` prints rows only:** it has no verdict and no candidate list, so the network count is not in its output.
- **The test stub hid a difference from the live service** until the first live run: the service names no columns for a query that matches no row. The stub now does the same; when the service's answer shape is relied on again, check it live first.
- **Half of the wide-view race fix has no test.** The waterfall ignores a "capture moved" reading while the page's own scan holds the source (tested by `wide_view_keeps_the_view_while_its_scan_takes_the_radio`) and while that scan's `job_start` is still unanswered (`wf.coarseStarting`, not tested: the window cannot be forced without a hook in the page). Cover it if the page gains a test seam there.
- **The page suite's status polls can land anywhere in a gesture.** The race above hid for two days because it needs a poll inside a half-second window; other scenarios that drive the wide view may hold the same kind of window. When one flakes, run it under load (`taskset -c 0,1` plus a busy loop on each CPU) before calling it a flake.
- **The watch's register wording has no case for an answer with no verdict whose licence list failed** (the page has one); not reachable while Identify always attaches a verdict.

## DVB-T: picture, sound and services (signalling is done, plan 39)

From the operator, 2026-11-14. Plan 39 reads a multiplex's signalling: the `dvbt_decode` row runs the external `dvbt-rx`, a small GPL wrapper kept in its own repository around SDRangel's `modemdvb`, and reports the channel width, carriers, guard interval, constellation, code rate and cell id. On a capture from the field host's B210 it locked in about 0.2 s and used a quarter of one core once locked; the operator asked for signalling first, picture and sound later.

Left, roughly in order:

- **The service list, picture and sound through `dvbt-rx`.** The first slice of `docs/superpowers/plans/2026-11-26-dvb-picture-and-sound.md` built them on OnAir's transport (what that left is in "Left from the DVB-T first slice") and deferred them in `dvbt-rx`. `modemdvb`'s full receiver (`dvbt::Receiver`) delivers 188-byte transport stream packets; it needs the error correction stages built too (Viterbi, Reed-Solomon; one Qt-free stand-in more, for `util/reedsolomon.h`).
- **A check for the row.** `dvbt_decode` has no `test`: a real capture is over 100 MB and names a real transmission. `modemdvb` has a modulator, so `dvbt-rx` could write a short synthetic multiplex for a fixture, if a few megabytes of fixture are acceptable.
- **DVB-T2.** `modemdvb` receives it (`dvbt2receiver`); `dvbt-rx` does not look for it, so a T2 multiplex reads as `locked: false`.
- **A same-frequency network's sites.** The multiplex measured sends no cell id, so the cell id cannot tell its sites apart there. The receiver also estimates the channel's impulse response (`getImpulseResponse`), which shows each site's arrival as a path: a way to count the sites heard, to look at later.
- **After the three fixes of the first live run** (2026-11-15: `dvbt-rx` low-passes its input to the channel width it tries, an identify verdict compares the register with what was decoded, and each event adds `ripple_db` and `resyncs`; UAT 39.8 and 39.9 are run). Open: the thirty-minute run (39.10), and the job on the page.
- **A neighbour folded into the capture.** A 7 MHz job on a radio whose capture is barely wider than the channel sees the next multiplex aliased across the wanted one (seen at about 10 Msps beside a block 20 dB stronger). The program's filter cannot remove what is already folded in. Where the radio has the rate, a capture a step wider for a wide program row (or the radio's own analog filter set to the job's band) would keep it out.
- **The verdict's emission words.** A multicarrier licence reads as `pulse mixed` in the register's summary; with a proved decoder the row's label could stand there.
- **`classify` has the same blind spot.** "What is this?" judges the register against the first-layer measurement only; a row with a quick attempt that proves there could feed the comparison as identify's proof now does. DVB-T has no quick attempt, so on a multiplex the page's answer still reads `disagrees` until identify has run.
- **The row's default width.** A job started with no width takes the row's 8 MHz, the widest raster's, on a multiplex of any width; harmless to the decode (the program finds the width) but the page's outline is then wider than the signal. The outline could follow the event's `bandwidth_hz`.
- **Samples lost on the way in.** `resyncs` now counts what the receiver recovered from; the source's `overflows` step up at every retune and rose by 9 in a ten-minute run with one loss of lock. With both in the events and the source's stats, a longer run can say whether lost samples or the signal cost the lock.
- **More speed for the direct path, if it is needed again** (the operator asked about vector instructions and the GPU, 2026-11-15; the AVX2 and FMA filter is done). Left: a NEON build of the filter for ARM (the baseline build runs there today; nothing here was compiled for ARM, only guarded by `cfg`), a polyphase or frequency-domain filter for a decimating cut (the program's own 1025-tap channel filter costs about 7 % of a core that way, and the node could then afford a sharp one), and mixing after the decimation where the offset allows. What was learned on the way: a closure does not inherit the CPU features of the function it is written in, so a kernel built for a wider CPU must be plain loops or explicit instructions, and the filter's sum is bounded by its chain of additions before it is by vector width. The GPU is the wrong tool for one channel: a short filter over a stream pays more in transfers and latency than it saves; it earns its place on the full-rate spectrum, the bank, or many wide channels at once, and the GPU FFT here is a proof of concept.
- **Identify centres a multiplex badly** (worked round 2026-11-15). On an uneven multiplex the first layer measured only the stronger half (half the width, the centre over a megahertz off) and every trial was moved there, so the row was handed a band that cut the multiplex and never locked, on any capture. A row can now say `identify.as_asked` (tried on the band as asked, never re-centred), and the DVB-T row does; `dvbt-rx` recentres itself within a tenth of the width. Still open: the measurement itself (a block that fills its band, with a fade through it, is one signal), the page's outline following the decode, and the other rows that are tried on the moved band for nothing (each costs its dwell before the verdict).
- **A stopped identify looks like a failed one.** An identify stopped before its verdict (from the page, here) is `stopped` with no verdict in its context, and the trial it was on is stopped with it; in `job list` and on the page that reads as a run that found nothing. It could keep what it had tried, with `stopped by request` where the verdict would be.
- **A watch on a multiplex finds nothing.** The operator's "watch this band" over one multiplex ended with no signals listed. Not looked into: whether the detector treats a block that fills the band as the floor.

The other receivers surveyed stay candidates for the later steps, each for the reason the operator gave (read from source at commits of 2026-11-13, shallow clones under `scratch/upstream/`; none was run):

- **GNU Radio (`gr-dtv`), for flexibility.** Receive blocks since 2015 (symbol acquisition, reference signals, demap, Viterbi, Reed-Solomon), no ready receiver, and a signalling (TPS) decoder only out of tree. A flowgraph is the closest match to a patch-graph layout the operator can rearrange, and its file, pipe and UDP ends are easy to control. Risk: it has to be assembled and validated here, and acquisition problems were reported upstream. GPL-3.0.
- **SDR-- (sdrmm), for the same flexibility and for performance.** A Rust receiver of about 2,400 lines for DVB-T (acquisition, channel estimate, a Wiener filter, mapping, a separate TPS module) beside DVB-T2 and DVB-S/S2, inside a patch-graph application; its own docs call DVB-T/T2 experimental. No documented way to pipe IQ in and take a transport stream out. AGPL-3.0-or-later.
- **SDRangel (`modemdvb`), for ease of dropping in.** A self-contained C++ library under the `demoddvb` plugin: DVB-T 2K and 8K, QPSK to 64-QAM, hierarchical modes, 6, 7 and 8 MHz channels, the mode found from the guard interval and the TPS; also DVB-T2 and DVB-S/S2/S2X. The plugin sends the transport stream over UDP. The headers read pull in no GUI toolkit, so a small wrapper (IQ on stdin, transport stream and TPS events out) looks feasible. GPL-3.0.
- **OnAir, for its rate of change.** A receiver with tests for frequency offset, lock, quantisation and combined impairments, several releases in the first half of November touching DVB-T and DVB-T2, a headless server its own docs say is untried on a real radio, and no documented pipe form. GPL-3.0-or-later.

A copyleft receiver runs as a separate program the operator builds, never linked into the node, shipped with it or kept in this repository (`docs/reference/licensing.md`).

## Left from plan 48 (2026-11-25)

From UAT 48, run live 2026-11-25 (`UAT.md`):
- **Layer 1 on a keyed FM channel:** it no longer reads `am` (plan 49); a real over with no FM licence and no FM channel plan at its centre can still answer `cannot_tell` (in "Left from plan 49").
- **A released transcript line draws its waterfall ribbon when it arrives, not at its own time.** A held transcriber releases its lines late; the page should place the ribbon at the line's own time.
- **Plan 48.5, borrow.** A trial on an idle radio under a lease that yields, for a capture no job holds.
- **The layer-3 fast model.** The slot exists: the shared vocabulary, a weights row and the training records the settled trials keep.
- **Replay a capture into a demodulator to listen to it.** `capture_decode` replays into a decoder row only.
- **A watch's child `choose` skips superseding signatures.** A seeded child takes the watch's step 1 and so never calls `supersede_proved`; a step-1 proof on the watch path does not supersede an overlapping accepted signature (rare: a proved step 1 starts no child).

## Left from plan 49 (2026-11-26)

From the plan's run (spec `docs/superpowers/specs/2026-11-25-choice-follow-through-design.md`), one line each:
- **Riding for a row's external handlers:** an attached rider runs the row's in-process graph only; OnAir's RDS, say, rides once the external adaptor can take a `stream_in`.
- **`rides.stream: audio`:** reserved and refused; a subtone or selcall row reading what the listener hears needs it built.
- **A capability probe for handlers:** the version floor stands in for asking a program which modes it serves (spec 49 ruling 4, not chosen).
- **A channel plan's own emission field:** a plan says only `deviation_hz`, so only an FM plan weighs against the label; an emission per plan or channel would let an AM or digital plan weigh too.
- **`iq_read` cut to its selection:** it still records at the ring's rate; the cutter could serve it as it serves a trial slice.
- **A fading FM over reads `unknown` at layer 1:** its envelope moves beyond the noise's, so rule 10 cannot answer `fm`; letting the phase-against-envelope motion decide `fm` whatever the CV is the next step, once a fixture shows what else would then read `fm`.
- **A window whose off part is a second, weaker signal stays ungated:** gating only on an off part of noise leaves it read whole (it now reads `unknown`, no longer `am`); gating onto the stronger of two levels would read the over.
- **Weak AM speech reads `carrier` or `unknown` under about 6 dB** in a 12.5 kHz channel; from 6 dB it reads `am`.
- **A 1 kHz AM tone at index 0.9 reads `ook`** (rules 2 and 4 fit its troughs as chips), at base and after plan 49.
- **A real FM over with dips of 5 ms or more is not gated by the slow gate** (it looks like a frame train); the fast gate's reading stands.
- **The layer-1 thresholds rest on few generator families:** the fading rule on one Doppler (30 Hz) and one keying family; `WEAK_FM_MOTION` (1.6) about 20 % from each side (AM with incidental FM or overmodulation under 10 dB has no generator); rule 10's 10 dB step; `CLICK_MARGIN` exercised by no generator.
- **No generator for a noise floor higher under the carrier than beside it**, which uses up the noise correction's budget on the FM side.
- **Detrending over joined runs:** two runs with a 1 to 1.5 kHz offset between them leak 29 to 44 Hz of deviation and could read `fm`; untested.
- **The receiver's LO phase noise is unmeasured** against rule 10's 40 Hz floor.
- **The `choose` gives the capture string for other causes too:** rows that left the registry, or a climb that disagrees with the step after a policy change, read `not tried: the capture does not hold ...`; and the cut re-reads the policy's `slice_s` where the caller's value would avoid a race.
- **A watch waits for the cut before its step-1 job starts:** at 20 MS/s that is time on every new signal.
- **Program rows (FLEX, M20, RS41, ADS-B) are not proved through a cut slice** in the tests: the test node registers no programs; `zeta modes check` covers them otherwise.
- **The cutter's last stage:** a last decimation of 2 or 3 loses more than 6 dB at a full-rate band's edge, and only one stage plan is tested.
- **A proved rider near the capture's edge** may answer a demodulator whose band (1.25 times the occupied width, at least the rider's `min_hz`) the capture does not hold; nothing tests the demodulator's band against the capture.
- **A step-3 proof of a rider stops its trial job before the demodulator starts:** a short gap in RDS, and under `widen` the capture may give way meanwhile; start before stop.
- **The training record of a slice a rider proved names the demodulator,** not the rider that proved it: which a classifier should learn is the operator's call.
- **`context.choose.attach_error` is one joined string,** not a list.
- **A set file's watch member `attach` is checked only at the start,** no longer at load; and the `detect` stage alone no longer refuses an `attach` entry, so a graph checked offline passes any.
- **A rider attached to a watch's job by someone else** is not in `watch.decoding[].attached` and is not stopped by the watch (it ends with its input).
- **A running step 2 can finish after the signal is `gone`,** and a choosing watch's try ends at `gone`, so a repeater idle longer than `gone_ms` loses its try.
- **A `choose`'s step-3 trial hides an overlapping new signal** (it is skipped as another job's); a transitive owner check would let the watch see it.
- **The version probe blocks a runtime worker** up to 2 s per file at a node's open and at a signature's reload of the modes (`spawn_blocking`; `modes_reload` and a start's probe run off the workers), runs once per row that names it, and keeps no inode in its stamp. A signature's reload also waits on that worker while a `modes_reload` probes its programs, for seconds.
- **A job whose row was removed still restarts on its stored graph,** after a `modes_reload` as at a node start: a graph row's job runs on, and a program row's job fails in its stage with `unknown mode <id>`. A restart refused with the row's reason needs the job record to say which row its graph came from, and then a node start must agree.
- **The trial slice write's failure branches are untested.**
- **The step-2 line (`zeta classify`, the page's hover) can still misstate what step 2 replayed** when step 3 was asked: it overstates when step 2 spent the budget and step 3 noted `not tried: budget` on every row, and understates when step 3 starts no trial but notes it on only some rows. The answer does not say which step noted it; mainly `zeta classify` with step 3, since the menu stops at step 2.
- **Small index and meta rewrites of the burst store** still take the index lock on the runtime.
- **The menu's choose after a hole in its feed:** the tap stays and answers are applied twice (harmless), and a hole after the choose's record has gone cannot be recovered unless the job's own stream delivered the verdict.
- **Page scenarios wanted:** a refused rider attach on Start, the greyed no-choice entry, the `, USB` and `, LSB` forms, and a click between two answers (it starts the newer answer's job); the `trying` wording can show briefly when step 2 is about to be skipped.
- **The broadcast page fixture's cost on the suite is unmeasured.**
- **`scan_look_on_a_source_with_depths` (`graph_get re-read 2 times in the steady state`):** fixed in plan 49. A job row's overlapping refreshes both read `graph_get`; the page now refreshes one at a time (12 of 12 runs on two CPUs, where the old code failed 6 of 12).
- **UI suite flakes:** `ribbons_keep_the_newest_strip_clear` failed once. Checked 2026-12-06 (cleanup round 6) with `ZETA_UI_ONLY` pinned to two CPUs (`taskset -c 0,1`): 12 of 12 runs passed, and 8 of 8 beside two busy loops on those CPUs. It did not reproduce, so the scenario is unchanged and the line stays open.
- **The whole five-shard suite ran green on the reviewed tree** (284 scenarios then; `ui.py` defines 321 now), after earlier whole runs each had a flake.
- **The choose suite's 20 MS/s case is costly:** measured 2026-12-06 on two CPUs (`taskset -c 0,1`, unloaded, test binary built): peak resident memory 1.5 GB (1,574,080 kB) and 21.9 s of wall time; the earlier 70 s on a runner included the build and the suite's other cases. The claim is a narrowband slice cut from a 20 MS/s ring under the trial quota, which a lower ring rate would not prove, so the rate stays.
- **A P25 decoder on what looked like FM voice:** a test watch over a voice band (an identify watch) kept `p25_decode` on a signal that was likely FM voice; a mis-proof or a real P25 user, not looked into.
- **A choosing watch on a voice band with no plan tries the digital rows on `unknown` voice reads,** `p25_decode` among them, and a P25 false proof on FM voice was seen once live (above). A false proof starts a decoder `via: choose`, which UAT 49.2 would count as a pass: look into it before reading 49.2's result.
- **A weak real over with no licence and no plan at its centre still answers `cannot_tell`:** layer 1 reads `fm` on 16 of 38 real overs, and the rest answer `fm_demod` only where an FM licence or an FM channel plan holds the centre. The choice was not run end to end on the captures: only layer 1 was swept.
- **A `steps_run`-only change publishes no `choice` event,** and `context.choose.choice` keeps the old `steps_run` until the verdict.
- **An operator row serving both the label and the expected emission** gets both the expectation's credit and the contradicted label's discount.
- **A 6 kHz AM licence keeps the label** for a 30 kHz `am` read against a fitting FM plan.
- **An FM licence on an ACARS centre gives `acars_decode` as the runner-up,** rather than `am_demod`.
- **Riders are visible to code that looks for "a running job of row X":** a rider is a running job of its row, attached to a demodulator.
- **`rides_on` ignores the proved job's kind.**

## Left from the DVB-T first slice (2026-11-27)

The first slice of `docs/superpowers/plans/2026-11-26-dvb-picture-and-sound.md` (spec `docs/superpowers/specs/2026-11-26-dvb-picture-and-sound-design.md`) is on main: a handler's `transport` output (TCP, MPEG-TS, the marks in `docs/handler-mpegts.md`), the service list from PAT, PMT and SDT, `job_attach` `kind: service`, `ts_service`, `av_decode` through an external ffmpeg, JPEG frames on the Video tab and OnAir's DVB-T entry through `onair-rx` 0.5.0 (`--ts-port`, `--width`). Not run against a live multiplex yet. Left, one line each:
- **Decoder definition:** no `handlers/ffmpeg.json` and no operator override; the ffmpeg arguments are fixed in `av_decode.rs`.
- **Decoder health:** no 5 s input-without-output watchdog and no three-exits-in-ten-seconds rule.
- **Timing:** a picture or sound frame takes the provenance of the latest input frame, not ffmpeg's timestamps; no flash/beep skew test.
- **`$width_hz`** is the job band, not the last locked width, and no lock update is persisted.
- **The service list waits for every PMT and an SDT:** a multiplex missing one never lists (the plan: an ID and its PID mapping suffice).
- **Part F, adaptive picture load:** not built; `picture.rate` is a fixed parameter.
- **Part G, the page:** no `video_strip` setting, no Watch-via action, no dimmed last frame, no Playwright scenarios.
- **Part H:** `content: broadcast` is noted on the service job but not carried to its descendants; no recipe or UAT section.
- **Part I:** CI installs no ffmpeg, so `dvb_service.rs` passes without its positive path there; no generator-to-picture integration test.
- **Tests wanted:** node-level `job_attach kind: service` (by name, ambiguous, scrambled, undecodable, sound off, restart, two services on one multiplex), split sections, a bad CRC, a PMT version change, the mix's per-job mute.
- **Q10 of the spec** is recorded as an operator decision on 2026-11-26; confirm with the operator.
- **UI suite on the field host:** with the live node beside it, the five-shard suite flaked on a different scenario each run (`theme_hooks`, `an_unknown_box_says_what_it_is_trying`, `a_decode_entry_falls_elsewhere_off_its_band`, `heard_sites`), main as well; each passed alone, and the whole suite in three shards (`ZETA_UI_SHARDS=3`) passed (284 scenarios then). `wide_view_keeps_the_view_while_its_scan_takes_the_radio`, also seen then, was fixed in cleanup round 6.

## Smooth pictures, many at once (2026-11-28)

From the operator, 2026-11-28: a service's picture and its sound through the mix stutter, and many services at once are wanted. Spec `docs/superpowers/specs/2026-11-28-smooth-pictures-design.md`, plan 50 `docs/superpowers/plans/2026-11-28-smooth-pictures.md` (a pacer and one playout clock, sound in its own process, a compressed picture by Media Source or WebCodecs, encoder pipelines as rows chosen by trial with reserved devices, a `host` op as the first slice of "Node: a baseline of the host's capabilities", optional HTTPS). It takes over "Decoder definition", "Timing" and "Part F" of "Left from the DVB-T first slice".

## Left from plan 52 (2026-11-28)

From the plan's run (spec `docs/superpowers/specs/2026-11-28-source-input-selection-design.md`), one line each:
- **A policy for the input:** an optional rule in the source's record (beside `capture_policy`) that picks the input, by band or as the better of two antennas for a job; the op stays the one writer, and nothing is built.
- **Inputs of a source relayed from another node:** its `input` is `null` and `source_set_input` is refused; the owning node's operator switches it there.
- **A second stream for two channels at once:** a switch moves the one stream; receiving on both channels (coherent pairs) is not built.
- **A switch slower than 5 s:** it still reports a timeout although it then takes effect; the worker's next status corrects `source_list`, but no record is written until the operator sets the input again.
- **A change of channel takes about 2 s on the two-channel radio** (UAT 52.2): the device is opened again so that no sample rate is left on the channel it leaves. Slower than the first build's few milliseconds, and the only cure found: moving both channels' rates together does not free the driver's clock once both were set. A driver whose channels are independent pays the same 2 s; a per-driver choice would need the driver to say so.
- **What an input can do is assumed equal to channel 0's:** the rate ladder, the tune range and the link figures are read once, on channel 0. On the two-channel radio the second channel gave the same wide rate when asked on a fresh device; a radio whose channels differ would list capabilities its other input lacks.
- **The heal's count of relaunched jobs** (UAT 52.4): after the worker was killed with one job running, the node logged `16 jobs relaunched`; scans that had failed minutes earlier with `unsupported` (a refusal, not the fault) may have been among them. To check against `recover.rs`'s rule for which records a heal takes.
- **The worker child keeps the item it was spawned with:** a respawn after the unit's item changed still opens on the old item until the node itself restarts (seen in UAT 52.4, harmless: the record is applied after).
- **No node-level gate around a source setting and its record:** `source_set_input` and `source_set_gain` take no node-level gate, so two concurrent calls can write their records in the other order than their port calls; holding the source's lease gate across the call and the write closes it.
- **A driver that lists no antenna ports refuses an explicit item:** with `channel=` or `antenna=` in the `--source-soapy` item, the open asks the driver to list the channel's ports and refuses when it lists none or the listing fails, even when the port asked for is the one in use; accepting a request that matches the device's current input would cure it.
- **The UI suite on a loaded host:** with the host at load 20 and over, one run had its longest of three shards killed at the 450 s deadline (`ZETA_UI_DEADLINE_S` is the way round that).
- **Two transcript lines for one click:** a click in the box writes the page's own result line and the ops stream's generic line on a live node, as `source_measure` does today.

## CI: the test gate leans on programs the project does not own

From the operator, 2026-12-01. The gate's `cargo test --workspace` (`.github/workflows/ci.yml`, job `test`) runs without `--all-features`, and the operator feared that left the test targets behind `required-features` (`test-fixtures`, `test-fake`) built by clippy and run by nothing. Checked 2026-12-06: they do run. Feature unification across the workspace's dev-dependencies turns `test-fixtures` on for `zeta-core` and `zeta-dsp` and `test-fake` on for `zeta-agent` (`cargo tree --workspace -e features,dev -i <crate>` lists them), so `watch`, `identify`, `transcripts_log`, `voices`, `input` and the `cfg`-gated `zeta-dsp` tests are in the workspace run. A separate job would only rerun them.

Left open: the operator's idea to stop gating on non-native components, the external programs the job needs for `zeta modes check`. Today it installs `multimon-ng` and `codec2` from the runner's packages and fails if the `flex_decode` or `m17_decode` check skips (`--strict`), and the host-gated tests in the workspace run use them too; the vocoder is never installed or built in CI, so `p25_decode` and `dmr_decode` are checked without it and not strictly. Open: where the external-program rows get checked instead.

## Spike: digital voice is quiet (2026-11-28)

From the operator, 2026-11-28: DMR speech is hard to hear with every volume slider at its top. Cause, read from the source and not yet measured on a call: `zeta-mbe` scales the codec library's float speech by a fixed 4 (`ZETA_MBE_GAIN`, chosen without a listen, UAT 38.7), where the library's own 16-bit path uses 7 and the players built on it add an automatic gain of 25 to 50 on top; the vocoder seat published that as it came, while AM and SSB are levelled to an RMS of 0.2. The spike levels speech in the seat (`zeta-dsp/src/vocoder.rs`, `Leveller`): each 20 ms frame is scaled so a call's loud frames sit at 0.2 RMS, at most 30 dB up and 20 dB down, pauses are not measured, and an output keeps its level from call to call. It serves every vocoder program (P25 and M17 as well) and needs no new `zeta-mbe`. Heard on the air the same day: the first cut (level = the loudest frame, 3 s to fall) left a quiet talker under a loud one's gain for seconds, so the level now rises over 100 ms, falls 6 dB a second and settles on each call's talker over its first 15 measured frames; with that the frame peaks run 0.5 to 0.95 and 5 frames in 700 met the clamp, and no FM speech came for a comparison. The cutting out that remained is the `mix` job, not the level: over about 15 s of speech it counted 500 ms dropped and 2 underruns for the DMR job (its 200 ms queue cap and 40 ms prebuffer against a vocoder's speech arriving in bursts), the same cap the DVB-T sound stutter points at; a jitter buffer that adapts to an input's burstiness is built as plan 51. Plan 53 made the level a setting, `speech_level` `auto` or `off` (a row's default, a job's or a set's own; DMR and P25 `auto`, M17 `off`), so what is built is the choice and the context shows the gain; M17's listen stays open, and with it which default M17's row should ship. The mix's lumpy-input fix is plan 51 (`docs/superpowers/plans/2026-11-28-mix-lumpy-inputs.md`, spec beside it): built (the mix plays each input at its own time). Open: the operator's listen beside an FM channel (the target and the 30 dB cap); whether M17's `c2dec` speech, already near full scale, is better left alone; and, if a fixed factor is wanted as well, `ZETA_MBE_GAIN` in a `zeta-mbe` 1.0.1.

## Left from plan 51

- Stages that stamp spans per frame from the system clock (`zeta-ext`'s external stages, `external.rs` `now()`) still shift when the system clock steps, so a lumpy external input can gain a hole and extra delay at a clock step. The radio sources and the mix itself no longer do.
- **The delay of an input that never falls silent: a policy setting, default off (the operator, 2026-12-06).** An input's delay falls back only while it is silent (the spec's rule), so an always-open input (a broadcast, an unsquelched channel, a DVB-T service's sound) keeps for good the delay one late burst of its own gave it, up to 600 ms. A late tick of the mix itself no longer counts (cleanup round 5). Decided: this becomes a policy the operator sets, off by default (today's behaviour, the spec's rule). On, it would let the delay of an input that plays without a break fall back once the last 10 s support a lower one (one cut at a quiet moment, or a slow trim), against the spec's "falls back only while the input is silent". Until then the page's `MIX_LAG_NS` (`audio.js`) holds only for an input at the 40 ms floor, and a DVB-T picture can lead the sound heard through the mix by the extra delay (UAT K9). UAT 51.3 reads it on the field host.
- A backward step of an input's signal time under 2 s (a source that reads its clock again) leaves the rest of the over unclocked: it plays as it comes, not at its time, and the input is listed `unclocked`.
- The `active` set (the event and the page's speaking mark) follows an input's last arrival with the 500 ms hangover, not what its playout still holds: a lumpy input with a 400 ms delay reads silent while its audio still plays, and active that long before it is heard. Make it active while the playout holds samples, then the hangover; field craft's "stays active for 500 ms after its last audio" then stays true.

## Licensing: open decisions

Moved from `docs/reference/licensing.md` ("To decide"), 2026-12-05. Not settled; each stays open until the work exists.

- **FPGA gateware:** CERN-OHL-P (permissive) or CERN-OHL-S (strongly reciprocal). Any vendor IP the design uses would be listed with its own licence, not relicensed.
- **Models and datasets:** a base model under an OSI-open licence; released weights with a model card; a licence for the dataset; and the dataset to hold amateur transmissions only.

## Federation: a one-shot job on a remote source produced no events

In a two-host test against a USRP B210, the one-shot form (`job start ... --then-tail`) on a remote source streamed for 10 s but produced no events in two runs, while the same job under `serve` did. On one machine with a file source the one-shot form works. Until it is resolved the how-to ([Federate two nodes](docs/how-to/federate-two-nodes.md)) tells the reader to prefer a federating `serve`. Next: reproduce on two hosts, then find where the one-shot form drops the remote stream's frames.
