# Changelog

## Unreleased

- A handler file's mode entry may name its own least version of the file's program,
  `"version": {"min": "0.7.0"}`, above the file's. One run asks the version, as before. An
  entry under its own floor is unavailable with `<program> <version> is older than <min>`, and
  the file's other entries stay ready. `handlers/onair.json` uses it for `dvbs_decode`, which
  needs `onair-rx` 0.7.0, while its other 28 entries keep 0.6.0.
- A new mode row `dvbs_decode` locks on a first-generation DVB-S carrier and reports what it
  measures, through OnAir's receiver in the `onair-rx` handler (0.7.0): `locked`, `standard`,
  `symbol_rate_baud` and `offset_hz` (integers), `code_rate`, `esno_db`, `mer_db` (a copy of
  `esno_db`: OnAir measures no MER of its own), `roll_off`
  with `roll_off_source`, `inverted`, and the Reed-Solomon counts `rs_clean`, `rs_corrected`
  and `rs_failed`. It gives the carrier's transport stream to the node, so the job lists the
  carrier's services and `job_attach` of `service` decodes one, picture and sound, as for DVB-T.
  It writes no packets; `dvbs_ip_decode` is unchanged. It has no range, since the node holds no
  record of an LNB's local oscillator, and identify, classify and a watch try it only when
  named. The entry asks the receiver for DVB-S alone (`--standard dvbs`), so a DVB-S2 carrier
  reads `locked: false` and is not proof for the row. The row's test is a made-up carrier from
  `modes/fixtures/make-dvbs-test.py`. `docs/how-to/receive-dvb-s.md` gives the steps and the limits.
- A new mode row `meters_decode` decodes ERT utility meters in 902-928 MHz by running rtlamr
  (AGPL-3.0-or-later, installed by the operator with Go) through the node's rtl_tcp bridge, its
  first user. rtlamr asks for 2,359,296 Hz (`-symbollength=72`), the row's `input.rate_hz`, so
  the rate it is served is the rate it times its symbols from. One event is one message of one
  meter; the subject is the meter's id across the message types, and the option `msgtype`
  picks them (`scm` by default, or `scm+`, `idm`, `netidm`, `r900`, `r900bcd`, `all`). The
  events carry `access: "restricted"`, and identify tries the row only when named.
  `docs/how-to/decode-utility-meters.md` gives the rates, the message types and the check
  against the row's own test recording, one made-up meter's SCM.
- A `replace` of a watch that keeps a decoder on another radio no longer hangs. A watch that
  ends stops such a decoder without waiting on that radio's gate, and the radio is idled a
  moment later. A `set_start` with `replace` across two radios could hang on its own before.
  A `job_stop` is unchanged: the job's own radio is idle when it answers.
- A `replace` that names a `choose` with `start`, while it settles a proved trial, no longer
  hangs: the choose stops its trial and starts no job. A cancel that comes while the verdict's
  job is already waiting on the radio's gate can still hang (in `TODO.md`).
- The page's Subjects tab scrolls when its jobs no longer fit: a job's section keeps its
  height. Jobs that have heard nothing share one line, `listening, nothing yet: 24 ISM, 6
  Zigbee`, which opens to the list.
- The page's Jobs pane keeps a failed job's row until it is dismissed with its `×`. Other
  finished rows move into an `ended: n` fold after `finished_rows_s`, each with its Restart
  button, where they were dropped before. A row shows its context notes: `stopped after:` with
  the reason a stopped job had failed with, `forced`, `released from watch`, `kept by watch`
  and the input a handler skipped.
- With `--bursts-dir`, a signature's accept copies its captures into the state directory
  before it takes the signature gate, off the node's workers. A watch's proofs no longer wait
  for the copy.
- The node makes a missing `--bursts-dir` for its account only (mode 0700). A directory that
  exists keeps its mode.
- **Rollback barrier:** A job started with options keeps them in its record (`options`,
  `options_given`), and an older build refuses a record with a field it does not know. A job of
  a mode row or handler new in this build also has nothing to run it there. Before rolling back,
  stop and clear the jobs that carry `options` and the jobs of those rows and handlers. A job
  with no options writes neither field, so it rolls back.
- A new mode row `remote_id_decode` reads the drone Remote ID (ASTM F3411) of the Wi-Fi and
  Bluetooth LE packets a job gives. It is a packet rider: `job_attach` it to a running
  `wifi_decode` or `ble_decode` job, whose handler must give packets (`onair-rx` runs both, so
  the row needs it too). A Wi-Fi beacon or probe response's vendor element, a NAN service
  discovery frame and a Bluetooth LE legacy advertisement each carry Basic ID, Location, System
  or Operator ID messages. One event is one message. A Basic ID event carries the ID in its own
  message, so a drone that alternates a session-ID and a serial-number Basic ID gives events
  under both. A Location, System or Operator ID event takes the cached ID, a drone's serial
  number once it has sent one. A map point needs a valid position, and a Location sent with no
  ID after a parent retune or recovery is not added to its drone's track when the next Basic ID
  arrives. The row is checked on three `pcap` fixtures (`zeta modes check remote_id_decode
  --strict`) and is unverified against a real parent: `onair-rx` is not on the build host, so no
  real parent packet has gone through it.
- A row that rides a job's packets now proves it with `test: {"kind": "pcap", "cases": [...]}`:
  each case names a packet file, its link type, the parent mode and the event it expects. The
  checker runs a scratch parent whose handler is the node's own `zeta pcap-replay`, attaches
  the rider with `job_attach` and compares its event. The replay is paced at 5 ms a packet, which
  keeps a normal run inside the node's 256-frame packet bus; a rider stalled for about 1.3 s can
  still lose frames. A case whose rider lagged is retried once: it passes if the retry keeps up
  and matches, and fails naming the frames it skipped if it lags again. The lag is read only
  once an event has arrived, so a lost packet that was the case's only event times it out with
  no retry. A feed too long for the case's `within_ms` (or the
  checker's 30 s cap) fails at once, naming the packet count and the limit. A `pcap` test on
  another decoder kind, or a `synth` or `fixture` test on a packets row, is refused.
- `zeta modes check` replays a `pcap` test with the node that runs the check, whatever its file
  is called. It looked for a file named `zeta` beside it, so a deployed build under another name
  failed the check, or ran an older `zeta` that lay there.
- A mode row may ride a job's packets: `rides.stream: packet` names the modes it attaches
  to, and its decoder is `{"kind": "packets", "parser": <name>}`, an in-process parser of
  the parent's packet stream. Attach it with `job_attach` to a running job of a listed
  mode whose handler gives packets. `job_start` of such a row is refused, naming
  `job_attach`. The rider ends with its parent, and follows it under its id through a
  retune and a source's recovery.
- A program block can poll its own status over HTTP while it runs: `decoder.status` names
  `$status_port`, a path, an interval and the JSON pointers that fill the job's
  `external.status`, and publishes an event when a named field changes value (the first value
  counts). A failed poll is noted once and never fails the job.
- Two mode rows run [SatDump](https://github.com/SatDump/SatDump) 1.2.x, the operator's own
  GPL-3.0-or-later program, as a separate process on the job's IQ: `lrpt_decode` (Meteor-M LRPT,
  72k and 80k pipelines, 137.9 and 137.1 MHz) and `apt_decode` (NOAA APT, 137.1, 137.62 and 137.9125
  MHz). A job ends on its `timeout_s` option (10 to 3600 s, 900 by default), stores the pictures
  SatDump writes, and reports `lock`, BER and SNR from its status port. A launcher links the
  installed plugins without the hardware drivers, so SatDump opens none of the host's radios, and
  gives it a config copy with automatic product processing off (its composites need a TLE, and
  1.2.2 crashes without one). `modes check` plays an `ends` row's fixture once, so a program that
  finishes on its input's end can be checked. `docs/how-to/receive-weather-satellite-pictures.md`
  covers a pass and a replay.
- A program block's input can carry a gain before its sample conversion: `input.gain` is a fixed
  `{"db": N}` or an AGC (`target_dbfs`, `attack_ms`, `release_ms`) that holds each block's level
  at the target. It applies to every input format, IQ and audio. The job's context carries
  `external.gain` (`db`, `clipped`, `level_dbfs`), and a level the program reports is after it.
- A program block whose input is IQ can be served its band on a loopback TCP port the way
  `rtl_tcp` serves one: `input.via: "rtl_tcp"` writes the 12-byte greeting and then `cu8`
  samples, and reaches the block's `args` as `$iq_port`. One client holds it; a client that does
  not connect within 10 s fails the job. The job's context carries `external.rtl_tcp`: the band
  the lease gave the job, the rate the bridge writes, and the client's own requests, with those
  ignored.
- A new mode row `ism_decode` decodes the ISM remotes and sensors of one whole band by running
  rtl_433 (`rtl-433`, GPL-2.0-or-later, installed by the operator) over the node's IQ, on-off
  keying or frequency shift, centred on 315, 433.92, 868.3 or 915 MHz. One event is one decoded
  row of one device; its subject key `device` joins the program's `/model` and `/id` with the
  joined field path, so every remote, doorbell and sensor keeps one entry in the Subjects tab.
  The row's input carries an AGC holding the level at -6 dBFS (attack 200 ms, release 2 s), and
  its events carry `access: "restricted"`. `docs/how-to/decode-ism-sensors.md` gives the
  centres, the check against the row's own synthesised press, the input-gain comparison and
  the licence terms.
- `ism_decode` passes a weather sensor's readings through: `temperature_c`, `humidity` and
  `battery_ok`, with a column each in the Subjects tab. It also decodes a short tap of a 25-bit
  remote, as `Remote-25bit`: rtl_433's Kerui decoder wants nine repeats of the code and knows six
  buttons, so the row turns it off and reads the same codes from three repeats. A Kerui sensor is
  a `Remote-25bit` too, its command the `button`.
- `ism_decode` has a second handler, OnAir's Sub-GHz sensors mode, through `onair-rx` 0.6.0.
  **Upgrade the wrapper first:** 0.6.0 is now the least version `handlers/onair.json` takes, so an
  older `onair-rx` leaves every mode's OnAir handler `unavailable`.
- Four handler files ship in `handlers/`, each a second decoder of a mode the node decodes
  itself: `direwolf.json` (Dire Wolf 1.7 or later, APRS), `multimon.json` (multimon-ng 1.5.0
  or later, POCSAG), `ais_catcher.json` (AIS-catcher 0.71 or later, AIS, built from its
  source) and `acarsdec.json` (acarsdec's f00b4r0 fork, 4.3 or later, ACARS). The programs
  are the operator's to install; none is linked or shipped, and a missing one leaves its
  handler `unavailable`. Dire Wolf has no bind option, so its KISS port (a free one below
  49152) listens on every interface while its job runs; a node job configures no transmit
  (TX) device.
- Five mode rows have no decoder of their own and run through `handlers/intercept.json`
  (`intercept-rx` 0.2.3 or later, which the operator installs): `dsc_decode` (DSC, VHF
  channel 70 only, `access: restricted`), `morse_decode` (Morse code, its band at least twice
  the entry demodulator's audio bandwidth), `sstv_decode` and `sstv_fm_decode` (slow-scan
  television, SSB and narrowband FM) and `wefax_decode` (HF weather fax, with `ioc` and `lpm`
  options). The SSTV and WeFax entries store the picture the wrapper writes as an artefact;
  the row's test waits for the event carrying it and reads the stored file. A WeFax job is a
  monitor: after a page's stop tone it keeps listening for the next one until its input ends,
  and its events carry the `ioc` and `lpm` the start chose. One version floor covers the file,
  so DSC and Morse need 0.2.3 too. The wrapper is Apache-2.0 and lives outside this
  repository; the node ships only the handler file.
  `docs/how-to/decode-with-intercepts-decoders.md` gives what each mode gives, where to put the
  job's centre for each, the recordings the rows' tests use, and the wrapper's measured cost.
- A program row or handler entry can declare `artefacts`, and the node then stores the files its
  program writes under the run's output directory: `artefacts_list`, `artefacts_delete`,
  `GET /artefacts/<id>.<ext>`, and a row in the page's Explore pane with a thumbnail, a download
  and a delete. The block names the files by path glob and says when they are taken: a settled
  file (`when: settled`, the default) or one at the program's clean exit (`when: exit`). A
  picture is stored once, and the latest line that names it carries its id. `artefact` is an
  output kind, so `job_start` with `needs: ["artefact"]` asks for the files a row stores. The
  store keeps `--artefacts-keep-bytes` (1 GiB by default) and the burst store's keep days,
  longest-stored first; one file is at most 64 MiB by default. A restricted row stores none: its
  files stay in the run directory until it is dropped.
- A row's `test` can name a completing event (`until`): the check then waits up to 300 s for an
  event that carries the named fields, and reads the stored artefact when `until.present` names
  `artefact`. A picture's test therefore passes on the event that carries its stored file, not
  on a start line. A test without `until` ends at its first event, as before.
- A program's lines are published in print order: a line naming no file, and every
  later line, waits behind the oldest line still held, so a progress line never arrives
  before the start line that named the file. A line that names a file being written
  under its `<name>.part` name (the handler README's in-progress contract) is published
  as it stands: no `artefact` field, no error. A line whose file was never seen is
  published as it stands at its deadline too, with no error, whether or not a file or
  part appears later — a picture's phasing may take longer than the settle and the
  grace; a file that was seen keeps its line waiting until it settles, a file seen and
  then removed publishes as it stands at that deadline, and no held line waits past
  30 seconds. A label a line named but the store never took is counted once in the
  job's context
  (`external.artefacts.missing`, with `last_missing`), not on an event. A skipped or
  refused file still carries `artefact_error` saying why.
- The artefact store removes a file no record names only in the process that holds
  the state directory's `serve.lock`, and only after reading a whole `index.json`.
  Before, a one-shot that opened the store before `zeta serve` started could unlink a
  picture the live index named, a malformed index read as empty could delete one, and
  a name outside a ULID's range could be swept. A mutating one-shot takes no lock and
  sweeps nothing; the lock is created with its pid already written, and a guard removes
  it only while it still holds that guard's pid.
- An artefact line's `file` can be the full path of the file the program wrote, inside the
  run's output directory. The node reads it as the name under that directory, so the line is
  held and joined to the stored file. A path outside the directory, or one with a `..` part, is
  published as the line stands. When several held lines name one file and the sweep stores
  it, only the latest claims the artefact id; the earlier ones are published without one.
- A program block (a mode row's or a handler entry's) declares `options`: what a
  `job_start` may set for it, either a closed list of values or a number range. An option
  is named in the block's `args` or a file's body as `$opt.<name>` and nowhere else. The
  resolved options are part of the job's identity, so two starts that differ only in an
  option are two jobs, and a start naming an option's default duplicates one that named
  nothing. An unknown option, a value outside its list or range, or an option on a kind
  whose block declares none, is refused before any lease is taken. A `beside` start, a
  replay, a set's `job_start` member and every relaunch path (resume, restart, recover,
  retune) carry the resolved options with them.
- An audio-input program row or handler entry demodulates with `am` or `ssb` beside `nbfm`.
  An `ssb` block names its `sideband`, `audio_rate_hz` and `audio_bandwidth_hz` (500 to
  6000 Hz); the job's centre is the suppressed carrier, so the job's band holds the
  sideband whole. A start of such a row may name `sideband`, which replaces the chosen
  handler's own; the sideband is kept through restart, retune and recovery, and two starts
  differing only in it are two jobs.
- A new example for `--modes-dir`, `docs/examples/option-check/`, holds one row whose
  program is the script beside it. Its row carries one option, `mark`, and its events name
  the value its start gave it, so a job start's options can be checked on a live node with
  nothing of the later phases' mechanisms present. Start the node with the example's
  directory on `PATH` (its README gives the steps and the override variable).
- A program block (a mode row's or a handler entry's) can declare `files`, written into the
  run's directory before the program starts (mode 0600, under `files/`). Each body takes
  every placeholder the arguments take, plus `$file.<name>` (a declared file's path) and
  `$out_dir` (the run's output directory); `$$` writes a literal `$`. A run directory whose
  absolute path holds a character outside `A-Za-z0-9/._+-` is refused, naming the path, and
  `zeta serve` warns of such a run directory at startup.
- A program block (a mode row's) can set `ends: true`: the program's exit 0 while its input
  is still open is then the run's normal end, not a failure. The run's output is drained,
  its last artefact sweep runs, the job's record becomes `stopped` with its context noting
  the end (`ended`), and its lease is released. Without `ends`, or on a non-zero exit, the
  job fails with the program's exit text, as before. A `stopped` record is neither resumed
  at a restart nor recovered after a source fault.
- A program block can carry `finish`, `{"signal": "term", "grace_ms": N}` (or `"int"`): when its
  input ends, the node sends that signal to the program's whole process group and gives it
  `grace_ms` (1000 to 600000) to end by itself, then kills it. A row's launcher can trap the
  signal while it prepares the run, and the SatDump launchers do. A stop still gives its program
  at most 2 s, and a node shutdown waits 3 s in all. Without `finish`, a program that writes its
  last files only once signalled is killed as before.
- A program block (a mode row's or a handler entry's) can set `launch: "<name>"`, naming one of
  its `files`, a POSIX shell script: the node starts `sh <the file's path> <the program's path>
  <the block's arguments...>` in place of the program, in the run's own `work` directory (mode
  0700, dropped with the run). The script does its preparation and ends with `exec "$$@"`. Its
  body takes no placeholder: everything that varies reaches it as an argument. Without `launch`,
  the command line and the working directory are unchanged, and the block's program stays what a
  failure names.
- A program block can set `port_max` (at least 1024): its ports are then picked from
  `1024..=port_max`, below the kernel's ephemeral range, and must bind on every interface.
  A block with no free port in that range fails its run.
- A new output parser, `kiss_frames`, reads binary KISS frames from a socket, as Dire Wolf
  serves them: a frame is bounded at 4096 bytes, and frames dropped for being over the bound
  are counted in the job's context (`external.kiss.oversize`).
- A program block can set `output.missing: "null"`: a mapped field its program leaves out of a
  line then reads `null`, so its events list every mapped field. The default leaves the field
  out, as the row's own decoder's event does (`handlers/ais_catcher.json` opts in). A number
  outside the bounds its row's event schema declares reads `null`, whatever decoder forwarded
  it, so a raw out-of-range value (an AIS heading of 511) never becomes a position or a summary
  of its own.
- The page's job menu: Send to now leads between a demodulator and the modes that ride with it.
  On FM broadcast audio it lists RDS, which attaches the rider; this replaces Next, Decode: RDS.
  On an `rds_decode` job running on its own it lists FM broadcast audio, which starts a
  `wfm_demod` on the job's centre and band and leaves the job running.
- A watch takes `on_restart`: what a `job_restart` of a decoder it lists does. Under `release`,
  the default, the restarted decoder becomes the operator's, with the jobs attached to it, and the
  watch never stops it; `keep` leaves it the watch's, and `refuse` refuses the restart. Before,
  the watch could stop a decoder the operator had restarted. **Rollback:** an older binary refuses
  a watch graph carrying `on_restart`, so remove an explicit `on_restart` from a watch's graph
  before rolling back to it.
- A `job_stop` of a failed job now writes it `stopped`, with the reason it failed kept in its
  context as `stopped_after`, so a heal of its source no longer relaunches it.
- A job's stop waits at most 5 s for its stages to end. A stage still running then is abandoned,
  with its lease and streams released, and the job's context notes `forced`.
- A replay's events (`capture_decode`) are kept in `events.log` under the replay's job, marked
  `replay: true`. A plain `zeta events tail` hides them; `--replay`, `--job` of the replay or
  `--source replay` shows them.
- A handler whose program reads its input too slowly counts the frames it lost in the job's
  context: `input.skipped_frames`, `skipped_ms` and `last_skip_ns`.
- A set's `plan_start` member may name a `group` of its channel plan in place of `channels`. An
  older binary reads a set file that does so as broken.
- The node's own agent may change the handler ranking (`handler_policy_set`) only under a new
  allowance, `allow.handler_policy` (`zeta ask --allow-handler-policy`), off by default. Reading the
  policy stays open, and the operator's own `handler_policy_set` is unchanged.
- `modes_reload` (`zeta modes reload`, with `--node` for a serving node) reads the mode rows and
  handler files again and probes their programs again, with no restart. It answers the rows
  added, removed and changed, and each row and handler whose state moved. Running jobs are not
  touched. A one-shot beside a running `serve` is refused.
- `--bursts-dir PATH` (env `ZETA_BURSTS_DIR`) keeps the samples of unpinned stored captures and
  trial slices in `PATH`, such as a tmpfs, off the state directory's disk (`PATH` must be outside
  the state directory). The index and the metas
  stay in the state directory, and each record's `store` says where its samples are. A pin moves
  the samples into the state directory. A start after a reboot drops the unpinned captures whose
  samples were lost. `capture_pin` and `capture_unpin` (`zeta capture pin|unpin --capture <id>`)
  are the operator's own pin; the agent needs `allow.delete_captures` to unpin. An older node
  reads such an index, but its pin leaves the samples in `PATH`.
- The shipped `zetasdr.service` sets `KillMode=mixed`, so `systemctl stop` signals the node only and the node ends its radio worker itself. Add the same line to a unit you copied.
- Model bench (`scripts/agent-check.py`, no node change): the agent check runs the agent cases
  and typed decision cases across several models and system-prompt wordings on any
  OpenAI-style endpoint, and `--report` prints the comparison as tables. It reads model
  profiles (`--models`), loads each model through the operator's `--ensure-cmd`, and keeps the
  operator's profiles, ensure script and own cases in untracked files. `--make-decide-cases`
  builds the tracked decision cases from the captures `zeta modes check --keep` leaves, and
  `--from-capture` adds a case from one of the operator's own captures. The bench reports the
  classifier's first answer as the baseline.
- `zeta ask --guide-file FILE` reads the operating guide (the system prompt and the tool
  notes) from a file instead of the node's.
- `zeta modes check --keep DIR` copies each capture a row's test ran on into `DIR`, with a
  `kept.json` index.
- The agent's and the MCP server's tool schemas write a free-form field (a graph node's
  `params`) as `{}` instead of a bare `true`. Endpoints that build a grammar from the tools
  refused every request carrying the bare `true` ("Unrecognized schema: true").
- A job whose restart (a `graph_put`, or a watch restarting a decoder's sink) is cut short by the
  node stopping or crashing resumes at the next start with its new graph, or is recorded as failed
  with the reason. Before, it stayed stopped.
- `zeta serve` now removes, when it starts, each session record that ended over 24 hours ago and
  holds nothing: no capture, no proposal still stored, no signature that names it and no proved
  mode. A removed session cannot be brought back.
- The first start that owns the state directory writes each capture's pin into the capture's own
  meta file (`zeta:pinned`), once. A capture index that is missing or unreadable is then rebuilt
  with its pins kept.
- Stopping `zeta serve` waits up to 3 s in all for the jobs' run-end work, such as their station
  counts and their last transcript lines. It names in one line the jobs it gave up on.
- Watches: a `job_stop` of a failed watch ends the decoders it placed. A failed decoder a watch
  placed leaves the job list at the watch's bound, or when the watch drops it for a fault of the
  decoder's own source.
- Messages: the source measure line gives the usual time and the worst time. A required
  vocoder's own error is reported as `vocoder_failed`, not `no_vocoder`. A failing speech answer
  over the size cap reports its status. The LTE and GSM-R summaries leave a label out with its
  field. The GSM-R row covers 918 to 925 MHz.
- The SoapySDR source no longer ends a tune's settle window early while samples taken in the
  settle are still queued.
- `modes_list` reads a missing `family` or `state` as `null` (any), as it already read `role`, instead of refusing the request with `invalid operation: missing field`.
- A capture under 2 Msps gets a channel bank once it carries 20 channel jobs (a `plan_start` or a
  set counts all its channels first, and a restart resumes them on it), so 80 UHF CB channels at
  1 024 000 Hz share one bank instead of each filtering the whole capture. Fewer channels still
  filter directly, which costs less there.
- A channel within half a bin of the top edge of a capture with a channel bank came out of the
  bank's last bin, 20 to 40 dB down. It now reads the edge bin, which holds both edges of the
  capture, as a channel at the bottom edge already did. This affects captures of any rate.
- A block of the old band still queued behind a retune no longer drops the new capture's channel
  bank, so its jobs keep their bins. A `plan_start` that moves a capture under 2 Msps now takes
  the bank it made for its channels.
- Channel jobs on the shared channel bank now survive a widen or fit of their capture (and a
  `job_retune` that moves it). Before, most failed with "capture band changed". A capture under
  2 Msps decides its bank once at the move, from the channel jobs the new capture holds.
- The mix plays each input at its own time, held back by the spread of its arrivals, so a job
  whose audio comes in lumps (a DMR or P25 vocoder's) no longer cuts out, and an over that starts
  while another channel talks is heard whole from its start. `job_context.mix`
  gains `delay_ms` (per job, listed above 40 ms, up to 600) and `unclocked` (jobs whose frames
  carry no usable span); `dropped_ms` now counts audio more than 200 ms ahead of or behind its
  time, and `underruns` frames that came too late.
- Stopping the node no longer fails a running set's jobs: `serve` begins the shutdown at its
  signal, and a SoapySDR worker closes its stream before it exits. A `job_stop` during a job's
  restart now holds, and a watch that stays failed for ten minutes stops the decoders it placed
  on other radios.
- The Raspberry Pi service unit (`deploy/pi`) serves 127.0.0.1 by default; set
  `--listen 0.0.0.0:7979` in it to serve the LAN.
- A stopped or failed job runs again under its id: `job_restart`, `zeta job restart`, and a
  Restart button on its row in the Jobs pane.
- A mode row's proof now removes an accepted signature's generated `learned_<id>` row: it leaves
  `modes_list`, and an operator's or edited row file stays. A signature superseded before this
  build keeps its row until a `signature_delete`.

## 0.3.0 - 2026-12-05

- Alternative handlers: a mode may be decoded by more than its row's own decoder. A handler
  file names a program (OnAir first, through the `onair-rx` wrapper), a policy picks one, and
  Send to (`job_start`'s `beside`) runs another beside a running job, with their subjects merged
  and marked.
- OnAir decodes ten more modes, eleven modes of its own, and events for RDS, DMR, P25, M17 and
  DVB-T.
- Packets for Wireshark: `job_attach` of `packets` writes a job's frames to a packet file, and
  programs can give packets too.
- Replay: `capture_decode` plays a stored IQ capture through a mode's handler.
- Classify chooses the job to start, and the choice follows through.
- DVB-T: with OnAir's handler, a job lists the multiplex's services, and `job_attach` of
  `service` decodes one, picture and sound. It has not yet been tested on a live multiplex.
- A radio's receive input is set while the node runs.
- Vocoder speech (DMR, P25) is levelled in the node, as the `speech_level` setting.
- A named set started with no radio named goes to the radio in front of the operator
  (`set_start`'s `prefer`).
- The documentation is rewritten end to end: tutorials, how-tos, reference and concepts, with a
  glossary, concept diagrams and a lint. The operating guide's text for agents follows the same
  rules.
- Compatibility: a client built before 0.3.0 refuses this node's `channel_plans` answer, its
  `signature_*` answers and a modes answer holding a several-range row (new fields on strict
  types).
- Read the rollback barriers below before deploying over 0.2.0.

### Changes in detail

- A vocoder's speech is levelled in the node, and the level is a setting. DMR and P25 speech
  is scaled frame by frame to the level AM and SSB are given (at most 30 dB up and 20 dB
  down), where `zeta-mbe`'s fixed factor left it quiet. `speech_level` is `auto` or `off`: a
  mode row gives the default (DMR and P25 `auto`, M17 `off` until its speech has been heard),
  and a `job_start` or `plan_start` field (`--speech-level`), a set's top-level field or a
  set member's own overrides it. A kind with no vocoder speech refuses it
  (`speech_level: <kind> has no vocoder speech`), the job's record keeps it, and its
  `job_context` and the page's job row show the setting and the gain. A record or an operator
  row from before the field loads and runs on its row's default. **Rollback barrier:** an
  older build refuses the `level` param in a stored DMR, P25 or M17 graph, so clear those jobs
  before rolling back.
- A named set started with no radio named goes to the radio in front of the operator.
  `set_start` takes `prefer`, sources to try first for a role mapped to `null`: a role takes
  the first of them that is free for its band beside the roles already on it, so several
  roles share one preferred radio's capture when their bands fit, and a role none can take is
  picked as before (`zeta set start --prefer ID,ID`). Through `ask` the run fills `prefer`
  with the request's default radio and then its radios in preference order, and completes
  `radios` with the set's own roles from `set_list`, as the command line does: a role left
  out is added as `null`, another set's role sent as `null` is dropped, and an empty
  `members` list, which would start nothing, is sent as `null`. `prefer` is left
  out of the wire form when empty, so this build still starts a set on an older node.
- The agent's token budget for one model turn is 4096 by default (it was 1024;
  `--llm-max-tokens` sets it). A turn that runs out of budget inside a tool call now ends the
  run saying so, `the model's <tool> call was cut off at its <n>-token budget`, where it used
  to pass the half-written call on and report its arguments as bad JSON.
- The operating guide has its own name. The file generated from the operation schema and the
  field craft, which the node gives its own model (`zeta ask`, `POST /ask`), its MCP clients and
  the skill, is `OPERATING.md`: `zeta operating-guide [--check] [--skill]` prints or checks it,
  a node serves it at `GET /operating-guide`, and `zeta-mcp` lists it as
  `zeta://operating-guide`. `AGENTS.md` is now the hand-written guide to working on the code in
  the repository, and `CLAUDE.md` points at it. The older names still work: `zeta agents-md`
  runs the command, a node also answers `GET /agents-md`, `zeta-mcp` still reads
  `zeta://agents-md`, and a client asks an older node at `/agents-md` when `/operating-guide`
  is not found.
- A radio's receive input is set while the node runs (plan 52). An input is a receive channel
  (counted from 0) and one of that channel's antenna ports, under the driver's own names.
  `source_set_input {source, channel, antenna}` applies it, `source_list` shows `input`
  (`current` and `options`, or `null` for a radio with fewer than two options, where the op is
  refused with `source has one input`), `zeta source input --source <id> --channel <n> --antenna
  <name>` sets it, and the page's box under a radio's tab has an "Input" group, with `in` among
  the tab's health figures and the command `source input <channel> <antenna>`. A switch takes no
  lease, restarts no job and leaves a short gap in the capture; it counts in the source's
  `restarts` figure but not toward the limit on stream restarts. The choice is kept in the
  source's record (`sources/<id>.json` gains `input`) and applied again at open and after the
  device heals; an older node ignores a record's `input`, and drops it the next time it writes
  that record. `--source-soapy` items take `channel=N` beside `antenna=NAME`, and the recorded
  input wins over them at open. The worker protocol is version 4 (`set_input`, and the hello and
  each status name the input); a node and its `soapy-worker` child are the same binary, so this
  matters only to someone running a worker of another build. A change of channel opens the
  device again inside the worker, so the gap is a second or two where an antenna change on the
  same channel takes milliseconds: a B210's driver derives its one clock from every channel
  whose rate was ever set, and a rate left on the channel no longer listened to stopped wide
  captures on the other.
- P25 packet data units are read as far as their header block: `p25_decode` gives a
  `type: packet` event for each, naming the radio (`llid`), the direction (`outbound`) and
  what the packet carries (`sap`, `service`) or, for a response, its answer (`response`,
  `status`), with `format`, `confirm`, `mfid` and `blocks`. The data blocks are not read. The
  header's coding was compared with OnAir's and passes its check on packets received on the
  air. A confirmed packet's data blocks (rate 3/4 trellis, a block check) and an unconfirmed
  one's (rate 1/2) are reassembled and checked against the packet CRC-32; on a pass the event
  carries the payload (`bytes`, `payload` as hex, and `message`, an IPv4 reading where the
  packet carries IP), and marks an encryption-sync header (`encrypted`). The data-block coding
  and the two checks were taken from sdrangel's `dvp25`; the node holds no keys and decodes no
  encrypted payload.
- Choice follow-through (plan 49). Layer 1 labels a window over the samples where its carrier
  is up, and its gate finds an off part of noise at any duty, so a keyed FM over reads `fm` (or
  `fsk`), a pause `carrier`, and `duty` is the on share (a 100 ms hole in 2 s reads 0.95); the
  channel noise's share is taken out of the envelope, so a weak or fading FM over reads `fm` or
  `unknown`, not `am`; the evidence says `over <on> s of <window> s`. The emission the register
  or an FM channel plan expects at the measured centre can outweigh a contradicted label
  (`weights.json` `contradicted`, 0.15), with `register: ...` and `plan: ...` evidence lines. A
  decoder row may ride with a demodulator (`rides`; `rds_decode` with `wfm_demod`): its proof
  answers the demodulator with the rider in `job.attach`, `job_attach` takes a rider row on a
  running demodulator (`zeta job attach --kind <row>`; `zeta classify`'s `choice:` line ends
  ` + <row>` for each), and the page's Start, a `choose` with `start` and a watch attach it. An
  `unknown` signal's fitting decoder rows are tried (on a watch, event `choosing`). A trial runs
  at its row's own band on a slice cut to the band its rows need, so step 2 runs on a wide
  capture and a narrow box keeps its decoders. The answer lists the steps that ran
  (`steps_run`), the page's entry names the deviation and what step 2 did, and is revised in
  place. Replays go before live trials, and no trial slice is written under a blocking lock. A
  handler file may name its program's least version (`version`; `onair.json` names `onair-rx`
  0.4.0): an older program, or one whose version cannot be read, is `unavailable` (an unread
  version is probed again at the next reload). A plan's `no_voice` data channel expects no FM
  voice. A trial slice left pinned by a crash is unpinned when `zeta serve` starts. The UI
  suite runs in five shards.
- Compatibility: a strict older client refuses the new members: `Choice.steps_run`,
  `ChoiceJob.attach`, `ModeInfo.rides`, `ModeInfo.label` and `ModeInfo.builtin`, the watch
  context's `cap.choosing` and `choosing`, `watch.decoding[].attached` (now a list of job ids,
  where it was one id), the `choosing` watch event, the `stream_in` stage's `iq` output and the
  `stream_in.lagged_frames` context key. An operator's file still loads: `weights.json` without
  `contradicted` takes 0.15, and a handler file or program block without `version` is probed as
  before, with nothing run. A row or handler file written for this build (`rides`, `version`)
  is refused by an older node.
- **Rollback barrier:** Deploy: no rollback past this build without clearing each watch job whose
  `watch.decoding[].attached` is not empty: an older node reads that stored list as one id,
  fails, and drops every decoder that watch had adopted (an empty `attached` is not written, so
  such a watch rolls back). A rider job (`rds_decode` attached to a `wfm_demod`) fails at
  resume on an older node, whose `stream_in` refuses `iq`. The embedded `onair.json` names
  `onair-rx` 0.4.0 as its least version, so on an install with an older wrapper the OnAir
  handlers are `unavailable` until it is upgraded.

- Classify chooses the job. `classify` answers `choice` (the job to start, its evidence and a
  runner-up) and `features`; `choose` is a job that climbs the proof ladder (classify, a trial
  of the decoders that could prove the signal, then more of the capture) and ends with a verdict;
  `choice_policy_set` and `choice_policy_get` bound it (trial budget, confidence stop, whether a
  trial may widen a held capture); a watch's `on_signal: choose` starts the choice on each signal,
  on probation until its `choose`'s step 2 has proved nothing (a step-3 proof still replaces the
  job); the box menu's first entry is the choice of a `choose` over the box's own `span`
  (`zeta job start --kind choose` takes `--up-to`, `--start`, `--transient` and a span), and
  `budget.concurrent` caps the trials of every `choose` on the node together. `fm_demod`,
  `wfm_demod`, `am_demod` and `ssb_demod` are now mode rows (`role: demodulator`,
  `decoder_kind: builtin`), and `modes_list` takes a `role` filter (`zeta modes list --role`).
  Jobs may be held (`job_list` shows `held`) or transient (hidden from `job_list` unless
  `all: true`, never resumed). `iq read` writes its recording into the burst store, where it
  expires with the others, and is refused beside a running `zeta serve`.
- Compatibility: a strict older client refuses the new shapes: `modes_list`'s builtin
  demodulator rows and their `role`, the classify answer's `features` and `choice`,
  FeatureRecord's new members, `job_list`'s `all` and the new ops. **Rollback barrier:** A
  rollback past this branch leaves stored FeatureRecords (signatures, identify output) that an
  older node refuses, and, since a job record admits no unknown field, an older node refuses
  the record of a held job (the job is lost) and any transient or `choose` record.

- The two wrappers have public homes, and the install pointers name them: `onair-rx` at
  https://github.com/ciphernaut/onair-rx (OnAir's handler file) and `dvbt-rx` at
  https://github.com/ciphernaut/dvbt-rx (the `dvbt_decode` row).
- Modes only OnAir decodes: eleven rows with no decoder of their own, run by OnAir through
  `onair-rx` 0.4.0 and by nothing else: `zigbee_decode`, `thread_decode`, `wisun_decode`,
  `ble_decode`, `lorawan_decode`, `zwave_decode`, `wifi_decode`, `tetra_decode`, `gsmr_decode`,
  `lte_decode` and `dvbs_ip_decode`. A row may now have `decoder: null`: it reads `ready` while a
  handler file's entry for it is, and `unavailable` otherwise with the reason `no decoder of its
  own, and no handler for it is ready` (then each entry's own reason); `zeta modes check <id>`
  checks the handler the policy picks, on a SigMF pair that `scripts/onair-fixtures.sh` has
  OnAir's generator make. Each gives events and packets for Wireshark (Z-Wave's are
  `LINKTYPE_USER2`, 149, since 148 is the node's Mode S), has a Decode entry in the page's box
  menu (greyed with the row's reason when nothing can run it), and carries a new row field,
  `content` (`network_traffic`), shown on `modes_list`, in a job's context and in a packet
  capture's record; nothing reads it yet. A program's arguments take `$bandwidth_hz`, the job's
  band width (the DVB-S IP entry passes it as `--width`). A row may set `identify.when_named`,
  so that identify, classify's candidates and a watch's default modes pass over it unless named
  (DVB-S IP, which has no range). LTE is listed with `--drop` because it does not keep real time
  without it; a `capture_decode` replay of the generated 20 MHz capture (0.9 s, and 7.2 s of it
  looped) gave one event with the cell whole and no input dropped, measured on the build host,
  and a short replay is read from its first 0.2 s block. A node with no `onair-rx` lists the
  rows `unavailable`, and nothing else changes. The dev profile now optimises `zeta-ext`, whose
  input conversion fell behind real time at 4 and 20 MHz.
- Deploy: install `onair-rx` 0.4.0 before deploying a node with these rows: an older wrapper is
  probed `ready` and the new modes then fail at launch with `onair-rx: no mode <m>`.
- **Rollback barrier:** Deploy: no rollback past this build without clearing jobs: a job it stores whose graph runs a
  program (`external_decode`: dump1090, multimon-ng, OnAir and the other handlers) has
  `bandwidth_hz` in that stage's params, which an older node's graph check refuses under
  `deny_unknown_fields`, so an older node resumes such a job as `failed`.
- Sets: a serving node reads its operator sets directory (`--sets-dir`) again whenever the files
  there have changed, so a set file added, edited or removed is in force at the next `set_list`,
  `set_start` or `set_stop` with no restart. A set that is running keeps the jobs it started:
  `set_stop` stops them whatever its file now says, and the next `set_start` runs the file as it
  stands. A set an edit breaks is listed `broken` and reported on stderr once.
- OnAir serves ten more modes: `handlers/onair.json` gains entries for `pocsag_decode`,
  `flex_decode`, `acars_decode`, `vdl2_decode`, `hfdl_decode` and the sonde rows `rs41_decode`,
  `dfm_decode` and `m20_decode` (events), and for `aprs_decode` (AX.25) and `ais_decode` (NMEA
  over UDP port 10110), which also give packets for Wireshark. Each entry runs `onair-rx` on the
  row's narrow channel resampled up to the receiver's own minimum rate (1 MHz for the pagers and
  ACARS, 2 MHz for the sondes, 250 kHz for AIS and VDL2, 240 kHz for APRS, 24 kHz for HFDL), so a
  job by OnAir costs more CPU than the row's own decoder; one `modes check` run of
  `pocsag_decode` took 0.36 s of user CPU by OnAir against 0.06 s by the row, a total of one
  run and not a rate. `zeta modes check <id> --handler onair --strict` passes for every one of
  them but `hfdl_decode` and `dfm_decode`, which have no fixture or test to check against.
  `onair-rx` 0.2.0 is needed: an older wrapper (0.1.0) has no `--freq`, which every new entry
  passes, so such a job ends at launch with the wrapper's usage text and exit 2, while `handlers
  list` still says `ready` (read from the 0.1.0 source, not run). A node with no `onair-rx` is
  unchanged.
- A handler entry may carry `const`: row event fields given a constant value on every event, after
  the field map (see `handlers/README.md`). A constant for a key the event envelope sets
  (`protocol`, `handler`, `summary`, ...), for the subject key, for a field the program also
  gives, or of a type the row's schema refuses fails that entry alone. OnAir's ACARS entry sets
  `crc_ok` true: OnAir publishes a message only when its CRC fitted.
- Replay: `capture_decode` plays a stored IQ capture's whole set, once and in real time, into a
  decoder mode's handler, to check a decoder against a recording or compare two handlers on it.
  CLI `zeta capture decode --capture <id> --kind <mode> [--handler <id>] [--packets]`. The job
  holds no lease and tunes no radio, ends with a note of what it decoded, never resumes, and
  proves nothing live (no signature, session, station tally or upload). Its events go to the
  `replay` feed, which no source may be named, carrying `replay` and the recording's own times;
  `packets` writes a packet capture from the first sample. The packet reader of a program job
  now drains what its decoder wrote before it stopped, which a short burst needs.
  **Rollback barrier:** A node rolled back past this build reads every record that is not a
  replay.
- Send to: `job_start` takes `beside`, a running job of a mode, and starts a sibling on the same
  band and source by another handler, to compare two decoders on one signal or to capture packets
  from a handler that gives them. Nothing is tuned or stopped; both records carry `group`, a
  `job_retune` of either moves the whole group under one gate, `job_stop` stops one, and a
  relaunch never puts two members on one handler. CLI `zeta job start --beside <job> --handler
  <id>`, which reads the kind and band from the job. **Rollback barrier:** A node rolled back
  past this build resumes no jobs (records carry `group`).
- Packet capture for Wireshark (phase A): `job_attach` of `packets` writes an APRS job's AX.25
  frames (`LINKTYPE_AX25_KISS`) or a frame row's frames (`LINKTYPE_USER0`) to a pcapng under the
  state directory, each packet with the frame's own time and a comment naming the job, source and
  frequency. `packets_list` and `packets_delete` (CLI `zeta packets`), a download at
  `/captures/<id>.pcapng` while the file is written, a Capture packets entry on a capable job's
  menu and a list in Explore. A capture does not resume on a restart.
- Every APRS or frame-row job now lists a `packet` stream at `/streams`, which an older
  `zeta-client` cannot decode: upgrade the peers that read this node's streams (another node's
  `--source-node`, `zeta-mcp`) together with it.
- Handlers: a mode may be decoded by more than its row's own decoder. A handler file
  (`handlers/*.json`, and the operator's from `--handlers-dir`) adds a program to each mode it
  lists, its output mapped onto the row's events plus fields of its own (`extra`); a broken file
  or entry is reported at startup and never stops the node. A handler policy picks one
  (`handler_policy_get`/`handler_policy_set`, CLI `zeta handlers policy`, kept across restarts),
  and `job_start` takes `handler` to name one and `needs` (`["packet"]`) to pass over handlers
  without that output. `zeta handlers list` prints each mode's handlers, and `zeta modes check
  --handler <id>` checks one.
- `modes_list` and `modes_show` gain each mode's `handlers` and `handler` (the policy's pick now);
  the mode is `ready` when any handler is, its `program`, `reason` and `missing` describe that
  pick (or the row's own decoder when none is ready) and its `outputs` are the union over the
  ready handlers, so a mode with one handler reads as before. Job records gain `handler`,
  `handler_named` and `needs`, every decoder event gains `handler`, and a packet capture's comment
  names it.
- Packets from programs: a program row's or handler entry's `packets` block reads a second
  output, a pcap stream or dump1090's Beast output, into the job's packet stream. The ADS-B row
  reads dump1090's Beast output, so an `adsb_decode` job takes a packet capture: each Mode S frame
  is a packet under the private link type `mode_s` (`DLT_USER1`, 148), which
  `docs/wireshark/zetasdr.lua`, a small Lua dissector, reads in Wireshark. A link type is now any
  link-layer number, the ones the node knows by name.
- OnAir for ADS-B: `handlers/onair.json` ships with the node and runs `onair-rx`, a wrapper the
  operator installs (GPL-3.0-or-later, kept outside this repository), for events and packets
  beside dump1090.
- Peers older than this refuse the link types they do not know (`mode_s`, a number without a
  name) in a stream's frames and the new fields of `modes_list`'s answer: upgrade them together
  with the node.
- Every `adsb_decode` job now opens a second local port to dump1090 (`--net-bo-port`) for its
  Beast output, which matters to an operator whose own ADS-B row passes dump1090 its ports. An
  older CLI or peer does not know the `no_handler` error or the `handler_policy` result; this
  build's CLI still reads an older node's `modes list` and `modes show` (as no handlers).
- **Rollback barrier:** Rolling back past this build loses state. Once this build has run, the previous build resumes
  no jobs: every job record this build writes carries `handler`, `handler_named` and `needs`
  (every launch, resumes included, rewrites the record), and the previous build skips a record
  with fields it does not know, naming its file. One packet capture whose link type the previous
  build has no name for (`mode_s`, so any ADS-B capture, `ax25` or any other number) makes it
  move the whole packet index aside (`index.json.broken-<id>`, with one `index unreadable` line):
  every capture stops being listed, though the files stay on disk. `handler-policy.json` and the
  `<mode>@<handler>` keys of `modes-checked.json` are harmless: the previous build ignores them.

## 0.2.0 - 2026-11-17

- More decoders as rows: AIS in-process; FLEX over multimon-ng; M17 with its speech through
  `c2dec`; the VDL2 and HFDL aircraft data links as program rows, with fields mapped from a row's
  `output`; DVB-T signalling through `dvbt-rx`, a separate GPL wrapper (not yet published) around
  SDRangel's `modemdvb`.
- Digital voice: P25 phase 1 and DMR (both time slots, with an audio policy) report each call's
  talkgroup, radios and encryption. Their speech needs `zeta-mbe`, a small wrapper around
  mbelib-neo in [its own repository](https://github.com/ciphernaut/zeta-mbe), which
  `tools/install-vocoders.sh` builds on the operator's machine. No codec is shipped, and
  encrypted calls are never decoded.
- Layer 4: `frame_decode`, thin serial-protocol rows, and signatures the operator accepts written
  back.
- Positions: ACARS positions read from a message's text, ground stations as origins, a position
  per source (a KiwiSDR's own, and a remote node's through a node source), and a Map tab with the
  register's origins and tiles from five providers.
- Span decoding: a watch with `modes` decodes every channel of a band, and named sets (`pagers_au`,
  `airband`, `airband_vhf`, `airband_vhf_and_sos`) start across radios in one operation.
- The register's answer for a band: expected levels from EIRP, and network sites.
- The agent's radio follows the page's focus, under a selection policy the user sets.
- Sources: a shared-memory ring between the SoapySDR worker and the node, a probed rate ladder
  and the narrowest lossless sample depth; a fast stepped sweep on any IQ source, and sweeps a
  source runs itself (a KiwiSDR's own waterfall, live on its tab).
- Analog video: `video_decode` (wide FM, line lock), watched live on the page.
- A per-source event feed.
- Jobs: a job a running controller started can't be retuned, replaced or stopped from outside,
  and the refusal names its owner; `job_start` on an unheld radio tunes it once; channel plans
  carry their FM deviation (UHF CB at 2500 Hz).

## 0.1.0 - 2026-11-05

The first public release.

- A node that owns its sources and leases their tuning to jobs: SoapySDR devices in a supervised
  worker process that recovers from unplugs and driver crashes, KiwiSDR receivers, SigMF
  recordings, VITA 49.2 senders over UDP, and the radios of other nodes (federation).
- 36 typed operations, the same from the `zeta` CLI, an authenticated HTTP and websocket API, an
  MCP server (`zeta-mcp`) and an agent (`zeta ask`, `POST /ask`) over any OpenAI-compatible LLM;
  `AGENTS.md` is generated from the schema.
- Jobs as graphs of stages: channelisers and a shared polyphase filter bank, spectrum and wideband
  scan, NBFM, WFM, AM and SSB demodulators with squelch, an adjacent-channel guard and denoising.
- Decoders as data rows: APRS, POCSAG, RDS and ACARS in-process; ADS-B (dump1090) and RS41, DFM and
  M20 radiosondes (rs1729) as external programs; operator rows and `zeta modes check`.
- Measurement and classification: layer-1 features (burst-aware), a 594-signal catalogue, the
  ACMA licence register as a knowledge provider, `identify` and a band `watch` that keeps the
  decoder that proves.
- Unknown signals: burst captures to a SigMF store and a bit chain (demodulator, clock recovery,
  slicer, framing hypotheses) for working them by hand.
- Speech: transcription of any demodulator through a local speech daemon, channel plans (AU UHF
  CB) with one-operation starts, and a mix of every talking channel.
- A web page served by the node: waterfall, job outlines you drag to retune, box menu, map and
  subjects table for positioned events, captures and bits panes, and themes.
- Plugins as external stage processes speaking a small wire protocol, with a Python SDK.
- Uploads to SondeHub only with a callsign; a Raspberry Pi deployment example.
- The layer-3 stub classifier is named `layer3-slot` (it was `sigint-slot`) in `classify` results.
- ROADMAP, GOVERNANCE, a licensing note and a CITATION file.
