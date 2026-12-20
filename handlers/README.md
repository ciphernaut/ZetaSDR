# Handler files

This page gives the format of a handler file, and of the decoder's file `ffmpeg.json`.

A handler file adds an external program to each decoder mode it lists, beside the mode row's own
decoder.

## Where handler files live

- The node embeds the `*.json` files here.
- It reads the operator's from `--handlers-dir`. The default is `$XDG_CONFIG_HOME/zetasdr/handlers`,
  else `~/.config/zetasdr/handlers`.
- An operator file replaces the embedded one of its `id`.
- A broken file, or an entry naming no mode or failing validation, is reported at startup. It never
  stops the node.

## The file

- `id`: the handler's id, `^[a-z0-9][a-z0-9_-]*$`; never `builtin` or `none` (reserved), nor a
  mode's own program.
- `name`: its name for people.
- `programs`, `install`: as a program row's [`decoder`](../modes/adsb_decode.json) has them.
- `version` (optional): the least version the program must report. [`version`](#version) gives it.
- `modes`: the entries, by mode id. [`modes`](#modes) gives them.

### `version`

`version` is as a program row's `decoder.version`. For example:
`{"args": ["--version"], "match": "^onair-rx (\\d+(?:\\.\\d+)*)", "min": "0.6.0"}`.

- `match` is a regular expression with exactly one group, the version. `min` is dotted numbers.
  Either wrong breaks the file at load.
- With the block, the probe runs the program found once with `args`. It uses no shell and no input,
  and a 2 s timeout. It reads at most 4096 bytes of its stdout and of its stderr.
- The probe takes the group of the first match, in stdout then stderr.
- Versions compare number by number (`0.10.0` is over `0.4.0`, `0.4` is `0.4.0`). What follows the
  numbers is ignored (`0.4.0-rc1` reads `0.4.0`).
- Lower than `min`, every handler of the file is `unavailable`:
  `<program> <version> is older than <min> (<hint>; <url>)`. An entry can ask a higher one of
  its own ([an entry's `version`](#an-entrys-version)).
- No version read (no answer within the timeout, a non-zero exit, nothing matched) is also
  `unavailable`: `<program>: its version could not be read (<what happened>)`.
- `exit` (optional, 0 to 255): the exit status the probe's run must end with. Name it for a
  program that prints its version only with its usage text and then ends non-zero:
  `"exit": 1`, as `acarsdec.json` does. Any other status is then no version read, 0 included.
  A value that is not a whole number from 0 to 255 breaks the file at load.
- With `exit` named, the probe waits for the program to end. What the program prints past
  4096 bytes is read and dropped. A program that does not end within the timeout gave no
  answer, whatever it printed.
- Without `exit`, the status is 0, and a program stopped at 4096 bytes is read as it stands.
  The node reports a block's `exit` only when the block names it.
- The startup line names the version read (`found <path> (handler <id>, version <v>)`).
  `zeta modes check` prints that line, and skips a refused handler with its reason.
- Without the block nothing is run: the program is only looked up.
- After installing a program, or editing a handler file, run `zeta modes reload` (`modes_reload`):
  it reads the files again and probes every program again, with no restart.
- The reload an accepted, retracted or superseded signature brings carries a probe over while
  the program found has the same path, size and modified time. So a newer one installed is
  probed again at that reload too.

### `modes`

`modes` maps a mode id to a program block, as a program row's: `args`, `input`, `output`, and the
optional `packets`, `demod` and `status`. It also takes a program row's `files`, `launch`,
`artefacts`, `finish` and `port_max` ([program files and the run directory](#program-files-and-the-run-directory),
[an entry's finish](#an-entrys-finish) and [an entry's status](#an-entrys-status)). An entry can
name its own least version ([an entry's `version`](#an-entrys-version)).

- The block's `output.fields` maps the mode row's subject key.
- `extra`: fields the handler adds that the mode row's event schema lacks.
- `const`: mode row event fields given a constant value on every event, after the field map
  (`{"crc_ok": true}`). The value is a string, number, boolean or null that the schema's `type`
  accepts.
- A `const` field is not a key the event envelope sets (`protocol`, `handler`, `summary`, `t_ns`,
  `position`, `access`). It is not the subject key, nor a field the program also gives.

A field's path in `output.fields` or `extra` is one of four forms:

- one JSON pointer (`/mmsi`);
- a list of pointers tried in order (`["/shipname", "/name"]`), the first that resolves to a
  non-null value winning;
- `{"pointers": [...], "trim": "."}`: the list, with the characters of `trim` stripped from
  both ends of a string result;
- `{"join": [...], "sep": " "}`: the pointers' values as text, joined on `sep`, for a program
  whose device is split over fields (a model and an id). An entry of the list is one pointer, or
  a list tried in order (`["/id", "/channel"]`). The first pointer resolving to a non-null value
  gives that part.

Two rules read a handler's event as the row's own decoder would:

- A mapped field the program leaves out of its line reads `null` when the block's `output`
  sets `missing: "null"` (as `ais_catcher.json` does). The event then lists every mapped
  field, never drops one. The default leaves the field out.
- A number outside the bounds its row's event-schema property declares (JSON Schema's `minimum`,
  `maximum`, `exclusiveMinimum`, `exclusiveMaximum`) reads `null` before the summary is filled.
  A value the message marks unavailable publishes no position of its own. A `position` the
  line carries is dropped when the row's own map writes none.

An entry's `args` take the placeholders of a program row's: `$port`, `$packet_port`, `$iq_port`,
`$rate_hz`, `$center_hz`, `$center_khz`, `$fifo`. They also take `$bandwidth_hz`: the job's band
width in Hz, a whole number. A retune to a new width relaunches the program with the new one.

### An entry's `version`

An entry can hold the program to a least version of its own, above the file's:
`"version": {"min": "0.7.0"}`. Use it for an entry that needs a newer mode or flag than the rest.
Then a node with an older program keeps the file's other entries.

- `min` is dotted numbers, compared as the file's `min` is. It is the only key.
- The entry needs the file's [`version`](#version) block, which asks the program. Without it, or
  with `min` not dotted numbers, the entry is broken at load.
- The probe still runs the program once for the whole file. An entry whose `min` is above the
  version read is `unavailable`: `<program> <version> is older than <min> (<hint>; <url>)`. The
  startup line names it on its own, ending ` — modes: <ids>`. The file's other entries are ready.
- A `min` at or below the file's changes nothing: the file's holds.
- `zeta modes check` skips the entry with that reason, and fails it under `--strict`.

### An entry's `options`

An entry's block, as a program row's, can declare the options a `job_start` takes:

```json
"options": {"gain": {"default": "mid", "values": ["low", "mid", "high"]}}
```

- An option's name matches `^[a-z][a-z0-9_]*$`. Its value takes one of two forms, and a
  declaration names one form only. A closed list is `values`, its `default` one of them, each a
  plain word. A number range is `min`..=`max`, its `default` within. A block that names both
  is refused.
- The block's `args` and its files' bodies name one as `$opt.<name>`. Nowhere else takes one.
- A start's options are resolved against the entry the handler policy picks for it, or the one
  the start names, with defaults filled in. An unknown option, a value outside its list or
  range, or an option on a kind whose block declares none, is refused. The refusal comes before
  any lease is taken.
- The resolved options are part of the job's identity. Two starts that differ only in a resolved
  option are two jobs, and the lease decides whether both fit. A start that names an option's
  default explicitly duplicates one that named nothing.

### An entry's `input`

An entry's `input` is a program row's. Two of its fields need their own words:

- `input.gain` scales the samples before the program's converter clips them at full scale, as
  a fixed `{"db": N}`. An AGC is `{"agc": {...}}`: it holds the input's level at
  `target_dbfs` in dBFS. `attack_ms` is its time constant when the gain must fall, `release_ms`
  when it must rise. On silence (a level under -120 dBFS) the gain is frozen where it is. The
  job's context carries it as
  `external.gain`. Its members are the gain in force, the samples over full scale after it
  (`clipped`), and the input's own level (`level_dbfs`, `null` on silence).
- `input.via: "rtl_tcp"` serves the band's IQ on a free loopback TCP port the way `rtl_tcp`
  does: the 12-byte greeting, then `cu8` samples. One client holds it, the first to connect,
  and the listener closes with the run. The port reaches the entry's `args` as `$iq_port`, and
  an argument must name it. The job's context carries the bridge's rates as `external.rtl_tcp`:
  the band the lease gave the job and the rate it writes. The client's own requests are beside
  them, the rate and centre it asked for. [Secure a
  node](../docs/how-to/secure-a-node.md) says who can read the port.
- When the input ends, the bridge closes its socket. A client that exits non-zero on that
  close, as rtl_433 (3) and rtlamr (1) do, still ends the run normally, whatever its status. An
  exit while the input still flows fails the run.

### An entry's `demodulators` and the job's `sideband`

An audio-input entry's `demod` names the demodulator its channel runs through. The kinds, each as
a program row's own `decoder.demod`:

| `kind` | Stage | Parameters |
|---|---|---|
| `nbfm` | `nbfm_demod` | `deviation_hz`, `audio_rate_hz` |
| `am` | `am_demod` | `audio_rate_hz` |
| `ssb` | `ssb_demod` | `sideband`, `audio_rate_hz`, `audio_bandwidth_hz` (500 to 6000 Hz) |

- An `ssb` job's centre is the suppressed carrier. The job's band holds the sideband whole: at
  least twice the entry's `audio_bandwidth_hz`.
- A start of an entry whose demodulator is `ssb` can name `sideband` (`usb` or `lsb`), which
  replaces the entry's own. A start that names none keeps the entry's own: a Morse start
  without one uses `usb`. A start naming `sideband` for an entry of another kind is refused.
  The readback reports the sideband the job runs.


### An entry's `finish`

- `finish` names the signal that asks the program to finish its work: `"term"` or `"int"`. The
  node sends it when the entry's input ends. The program then has `grace_ms` (1000 to 600 000)
  to end by itself, and the node kills it at that deadline.
- The program must install its handler for the signal as its first act. The input's end can
  arrive while the program is still starting. A signal that lands before the handler is
  installed ends the program at once.
- A row's launcher file can hold the signal itself. The SatDump launcher records INT and TERM
  while it stages its plugins, and ends cleanly if one arrived. After it resets the traps, and
  before SatDump installs its own handler, a brief window remains.
- The signal goes to the program's process group, so it reaches the program's children too.
- A stop gives the program at most 2 s to finish, inside the node's stop bound.
- At a node shutdown the node waits 3 s in all for a run to end. A program still finishing then
  is killed with its stage, and its files are lost.

### An entry's `ends`

A program block's `ends: true` makes the program's exit 0, while its input is still open, the
run's normal end. The run's output is drained, its last artefact sweep runs, the job's record
becomes `stopped` with its context noting `ended: "the program finished"`, and its lease is
released. A non-zero exit fails the job, unless the input had ended behind the rtl_tcp bridge
(see `input` above). Without `ends`, an exit 0 with the input open fails the job, as before. A
`stopped` record is not resumed at a restart, nor recovered after a source fault.

A program that ends at the end of its input, or on its `finish` signal, needs no `ends`: that is
the run's normal end already. `ends` is for a program whose own limit ends the run while its
input is still open, such as a program's `--timeout`.

A handler entry's block takes no `ends`: its program runs with `ends: false`, and an entry that
names `ends` is refused at load. A handler's job ends on the operator's stop, not the program's
own exit.

### An entry's `status`

- A program that reports its own state over HTTP is polled while it runs. The block is a
  program row's `decoder.status`: `via: http`, `port: "$status_port"`, a `path`, an
  `interval_ms`, `fields` and `events`.
- The port is picked as the block's other ports are. An argument names it as
  `127.0.0.1:$status_port`; SatDump aborts on a bare port.
- A field maps a context field to one JSON pointer. A list form tries pointers in order; the
  first non-null value wins. A pointer that resolves to nothing, or to `null`, maps to `null`;
  that is not a failure.
- The mapped fields are kept under the job's `external.status`, with `at`, the time of the last
  answer. An event is published through the entry's protocol when a field named in `events`
  changes value. The first value counts as a change.
- Each request is bounded at 2 s to connect and 2 s for the whole answer. It follows no
  redirect, reads at most 64 KiB and waits for the previous request. A failed poll is noted once and
  retried at the next interval; it never fails the job. The first good answer clears that note:
  `failed` reads `null`, with `recovered_at`. A run that never answers keeps it. A response in
  which no declared field resolves is noted once (`external.status.unmatched`).
- A poll cannot tell a stale value from a steady one. SatDump's values stop moving while it
  writes its pictures; the context's `at` says when the last answer came.

### The `kiss_frames` parser

`output.parser` is `kiss_frames` for a program that serves binary KISS frames on a TCP port, as
Dire Wolf does. Only `output.via: tcp` takes it. It reads the frames the socket holds, not text
lines: a FEND-delimited frame, its first byte (the TNC port and command) read, escapes undone.

- A frame is bounded at 4096 bytes. Bytes past the bound since the last FEND are dropped up to
  the next FEND and counted, so an unterminated stream cannot grow the buffer.
- The count is noted in the job's context as `external.kiss.oversize`, each time it moves.
- The same frame as `kiss` (hex text) and as `kiss_frames` gives the same event: the two parsers
  share one AX.25 reader.
- A complete last frame is delivered at the child's exit; a partial one is dropped.

## Program files and the run directory

A program block (a row's or an entry's) can name files the node writes before the program
starts: `files: [{"name": "prog.conf", "body": "…"}]`. Each body takes every placeholder the
program's `args` take, plus two of their own:

| Placeholder | Value |
|---|---|
| `$file.<name>` | The path of the file named `<name>`, under the run's `files` directory |
| `$out_dir` | The run's output directory, for a program that writes files |

A literal `$` in an argument or a file's body is written `$$`: `$100` is `$1` followed by an
unknown placeholder, `$$100` is `$100`. A placeholder's value is written out and never scanned
again, so a path that holds `$out_dir` text reaches the program as it is.

- A file's name matches `^[a-z0-9]([a-z0-9_.-]*[a-z0-9_-])?$`: lowercase letters, digits, `_`
  and `.` and `-`. A name never ends in a dot, which `$file.<name>` reads as a full stop
  after the name.
- Two files of one name are refused at validation, before any launch.
- Files are written mode 0600 into the run's `files` directory (0700). The program is given
  their paths, never their bodies.
- A port named only in a file's body (a `KISSPORT $port` line) is allocated as an argument's
  `$port` is.

A block's `launch: "<name>"` names one of its `files`, a POSIX shell script. The node starts it
in place of the program, in `<run>/work` (mode 0700, dropped with the run), as
`sh <the file's path> <the program's path> <the block's arguments...>`. A program that needs its
working directory or its environment prepared (a directory of links, a variable set) then runs
beside a row. The script ends with `exec "$$@"`, handing the program its arguments.

A launcher's exit is read as its program's. One that exits 0 without starting its program
ends the run as a clean exit does. On a block that also sets `ends: true`, such an exit ends
the job `stopped` with `ended: "the program finished"`, not a failure. A launcher either
`exec`s its program or runs it and waits for it itself.

The launcher's body takes no placeholder at all. Everything that varies (a path, a port, an
option's value) reaches it as an argument, so no value becomes shell text. `$$` writes a literal
`$`, as in any file's body. Without `launch`, the command line and the working directory are
unchanged, and the block's program stays what a failure names.

The run directory is the run's own, made per program job and removed when the run ends, however
it ends. Its layout is fixed, so no file can meet the pipe, another file or the output
directory. `<run>/input` is the fifo (a `via: fifo` input), `<run>/files/<name>` a program file,
`<run>/work` a launcher's working directory, `<run>/out` the output directory. [The state
directory](../docs/reference/state-directory.md) gives where it lives and its lifetime.

A row or entry with an `artefacts` block takes the files its program writes under its output
directory. The block names the files by path glob and says when they are taken. A line's
`file` field names the file the program wrote: its path under `<run>/out`, with `/` between
parts. A program commonly prints the file's full path instead. A `file` that is an absolute
path inside `<run>/out` is read as the part under it: `/…/out/pic/a.png` is `pic/a.png`. Any
other absolute path, and any `..` part, names no file of the run and is published as the line
stands.

A file is complete when its name matches a pattern. A program writes to a name no
pattern matches (`<name>.part`) and renames it when the file is whole.

A line that names a file whose `<name>.part` exists is published as it stands: no
`artefact` field and no error. Every line is published in print order: a line naming
no file, or any later line, waits behind the oldest line still held. A picture's start
and progress lines arrive while it is still being written, so they come as soon as the
line before them is released. A line held before its part appeared is published the
same way.

A line whose file was never seen is published at its deadline as it stands. It carries
no `artefact_error`, whether or not a file or its part appears later. A file that was
seen keeps its line waiting until it settles. A file that was seen and then removed
publishes as it stands at that deadline, and no held line waits past 30 seconds. A
label a line named but the store never took is counted once in the job's
context (`external.artefacts.missing`, with the last such label in `last_missing`). A
file the sweep skipped (a symbolic link, an unmatched name, an oversized file) or the
store refused still carries `artefact_error`.

Several lines commonly name one file: a wrapper's start, progress and final lines all
name the picture it is writing. When a sweep stores that file, only the latest of the
lines held for it claims it. That event carries `artefact` and is joined to the record.
The earlier ones are published as they stand, without an `artefact` field. One stored
file makes one event carrying its id, not one per line.

> [!WARNING]
> A run's paths are written into a program file's body as plain text, with no escaping by
> format. A newline breaks a line-based config; a quote breaks JSON. A run directory whose
> absolute path holds a character outside `A-Za-z0-9/._+-` is refused before anything is
> made, naming the path. `zeta serve` warns of such a run directory at startup.

`port_max` (at least 1024, `null` for the default) is the highest port the block's ports can
be. With a value, every port the block takes (`$port`, `$packet_port`, `$ts_port`) is picked
from `1024..=port_max`. That sits below the kernel's ephemeral range, for a program that binds
only a low port. Without one, ports are picked above the ephemeral range.

> [!WARNING]
> A `port_max` port is picked to bind on every interface: a program that asks for a low port
> (Dire Wolf) has no bind option. Its KISS port listens on all of them for as long as the run
> lasts. An operator who cares blocks inbound connections to the node at its firewall.
> Nothing is transmitted: the node's run configures no transmit (TX) device.

## The embedded `acarsdec.json`

`acarsdec.json` runs acarsdec's f00b4r0 fork for `acars_decode`, on the channel's audio from
`am` (s16, 48 kHz). It runs it with `-A`, so it gives aircraft messages only.

- Its least version is 4.3, with or without a `v` before the number (a build from a tagged
  checkout prints `v4.4.1`). The fork prints its version only before its usage text, on a run
  that ends 1 (`-h`), so the file's `version` block names `"exit": 1`. Its `match` needs the
  fork's second author in the banner, so the original acarsdec reads `unavailable`.
- The handler drops uplinks. The row's own decoder beside it still reports them.
- Mapped from the program's line: `reg`, `mode`, `label`, `block_id`, `msg_no`, `flight` and
  `text`.
- Constants: `downlink` true (`-A` prints no uplink) and `crc_ok` true. The program prints
  only a block whose check fits, as received or after its own repair. It repairs up to three
  bytes with a parity error, or two wrong bits. It does not mark a repaired block.
- Not mapped, because the program never gives them: `lat`, `lon` and `alt_ft`. The row reads
  them from the text, as for its own decoder.
- A block with no text part has no `text` in the program's line, and none in the event. The
  entry does not set `missing: "null"`, as the row's `text` is a string.
- Not mapped: `ack`. The program writes `false` for no acknowledgement, which the row's `ack`
  (a string or null) cannot hold. Its value is `ack_raw` in `extra`.
- `extra`: `sublabel`, `mfi`, `level_db`, `noise_db`, `errors` (bytes with a parity error), `ack_raw`,
  and `libacars`, the object of fields libacars decoded from the text.

## A mode row with no decoder of its own

A mode row can have no decoder of its own (`"decoder": null`). Only a handler file's entry runs it.

- Such a row is listed `ready` while one of its entries is ready, and `unavailable` otherwise.
- The reason is `no decoder of its own, and no handler for it is ready`, then `; <id>: <reason>`
  for each entry (the missing program, say).
- Its `decoder_kind` is `null`, and its `handlers` are its entries only.
- A job of it always records its handler: the policy's pick when the start names none.
- Its entry's `output.fields` can map the program's line. It then names every field of the row's
  event schema that no `const` or row `derive` fills, but the envelope's (`protocol`, `summary`,
  `t_ns`, `position`).
- Nothing else fills those fields
  (`output.fields: <name> is not mapped, and the row has no decoder of its own to fill it`).
- The row takes no `identify.quick`.
- Its `test` is a fixture, which `zeta modes check <id>` runs through the handler the policy picks
  (`<id>@<handler>: ok`). With none ready, it prints
  `<id>: skipped: no decoder of its own and no handler ready`.

## A row that rides a job's packets

A mode row can read a job's packets instead of the radio. Its `rides` names the modes it attaches
to, and its decoder is an in-process parser:

```json
"rides": {"with": ["wifi_decode", "ble_decode"], "stream": "packet"},
"decoder": {"kind": "packets", "parser": "remote_id"}
```

- It starts no parent and holds no lease. Attach it with `job_attach` to a running job of one of
  its `rides.with` modes. `job_start` of it is refused, naming `job_attach`.
- The attach reads the running parent's handler, not its mode's union of outputs. A parent of a
  listed mode whose handler gives no packets is refused: `job <id> runs handler <h>, which gives
  no packets`.
- One rider of a mode row per parent. Two attaches sent at once make one rider, and the other is
  refused as a duplicate. A rider and a `packets` capture of one parent can run together.
- The rider follows its parent, as an IQ rider does. It is `stopped` with the parent's stop, and
  relaunched under its own id on the parent's new packets after a retune or a recovery. A
  relaunched parent on a handler with no packets fails the rider with the sentence above.
- A packet rider on a restricted parent is refused as a `packets` job is. The rider's own `access`
  goes on its events.
- A set cannot attach one: its members are `job_start` and `plan_start`. Attach the rider once its
  parent runs.

## A packet rider's test

A row whose decoder is `{"kind": "packets", "parser": <name>}` does not run on its own: it is
attached to a job that gives packets (`job_attach`). Its `test` is therefore a list of packet
files, one case each, not a capture:

```json
"test": {"kind": "pcap", "cases": [
  {"path": "fixtures/remote-id-wifi.pcap", "link_type": 127, "parent": "wifi_decode",
   "expect": {"message_type": "basic_id", "uas_id": "ZETA-UAS-0001"}, "within_ms": 10000}
]}
```

- A case's `path` is a classic pcap, or pcapng of one section and one interface. The checker tells
  them apart by the first four bytes; anything else fails that case with the reason.
- `parent` is one of the row's `rides.with`: the mode whose job runs while the rider is attached.
  A case naming another mode breaks the row at load (`test.cases[<n>].parent`).
- `link_type` is the number the file's own header must carry. It is checked when `zeta modes
  check` opens the file, never at row validation, so a missing or wrong fixture only fails or
  skips the check. A mismatch fails that case, naming both numbers.
- `path` is relative to `$ZETA_FIXTURES_DIR` (else `./modes`) for an embedded row, and absolute
  for an operator's. A file that is not there is `skipped`, a failure with `--strict`.
- Each case runs through the path a live job uses. The checker starts a scratch node and a
  scratch handler for `parent`, whose program is the node's own `zeta pcap-replay`. That
  replayer serves the file's packets as the handler's packet output. It holds them until the
  rider has attached and reads its stream, then writes one record every 5 ms. The checker
  attaches the row with `job_attach` and compares its event with `expect`.
- The pacing lowers the risk of overflow, but does not remove it. Packet loss is a risk once a
  file holds more than the 256-frame buffer. A rider stalled for about 1.3 s can fall that far
  behind, and it skips the frames the bus could not hold.
- The feed's length is known when the file is opened. A case whose packets take longer to replay
  than its `within_ms`, or than the checker's 30 s cap on that wait, fails at once:
  `<file>: <packets> packets take <seconds> s to replay at 5 ms each, beyond within_ms <ms>`. Past
  the cap the last part reads `beyond the 30000 ms cap (within_ms <ms>)`.
- A case whose rider lagged compared nothing, because its first event is a later packet. It runs
  once more in a fresh scratch node; it passes if that run keeps up and matches. If it lags again
  the case fails as `<file>: the rider fell behind and skipped <frames> packets: the check is
  not conclusive`, and the row does not read `ok`. The lag is read only after an event arrives.
  A lost packet that was the case's only event then times the case out, with no retry.
- Every case must pass for the row to read `ok`. A failure names the case's file.
- `expect` and `within_ms` belong to each case. A pcap test on any other decoder kind is refused,
  and so is a `synth` or `fixture` test on a packets row.

## What a handler job outputs

- A handler job outputs events, and packets when its entry has `packets`. It never outputs audio or
  pictures.
- The mode row can say on each event whether speech is produced. The entry then gives that as a
  `const` (OnAir's DMR and P25: `{"audio": false}`).
- A transcriber attached to a handler job is refused (`job <id> has no audio stream`).

## The handler ranking

- The operator's node-wide handler ranking does not prefer a handler whose `outputs` lack a kind
  the mode's own decoder gives. An example is events but no audio, on a voice mode.
- That handler is ordered as if the ranking did not name it. So one entry cannot take speech away
  from every voice job.
- To run it, rank it for the mode, or name it when starting a job.
- Nothing is excluded: it runs when it is the best one ready.

## The embedded `onair.json`

- `onair.json` runs OnAir's receivers through `onair-rx` 0.6.0, a program the operator installs.
- It names 0.6.0 as its least version. `ism_decode`'s entry runs the `sensors`
  mode, which 0.6.0 added. The file's floor is what any entry without a least version of its own needs.
- `dvbs_decode`'s entry names 0.7.0 as its own least version
  ([an entry's `version`](#an-entrys-version)). It passes `--standard dvbs` and `--ts-port`,
  which 0.7.0 added. With 0.6.0 that entry alone is `unavailable`.
- An older one is `unavailable` (`onair-rx 0.4.0 is older than 0.6.0 (...)`), and so is one that
  does not know `--version`.
- An entry has no notes field. [Run a second decoder beside a job](../docs/how-to/run-a-second-decoder.md)
  gives what OnAir gives for each mode. It also gives how OnAir differs from the mode row's own
  decoder, and what it was measured to cost.
- [Decode the modes only OnAir runs](../docs/how-to/decode-modes-only-onair-runs.md) gives the
  twelve mode rows only OnAir decodes, with no row decoder behind them. Eleven write packets;
  `dvbs_decode` does not. It gives its transport stream instead, as `dvbt_decode`'s entry does.

## The embedded `intercept.json`

- `intercept.json` runs `intercept-rx` for the five mode rows with no decoder of their own:
  `dsc_decode`, `morse_decode`, `sstv_decode`, `sstv_fm_decode` and `wefax_decode`.
- It names 0.2.3 as its least version, one floor for the whole file. An older build reads
  `unavailable`, with the version it reported. Install it, then run `zeta modes reload`.
- Its DSC entry demodulates the channel (NBFM, s16 at 48 kHz). Its Morse, SSTV and WeFax entries
  demodulate the upper sideband (SSB); its FM SSTV entry demodulates narrowband FM. A Morse,
  SSTV or WeFax start names the other sideband.
- The two SSTV entries and the WeFax entry run the wrapper with `$out_dir` and declare
  `artefacts: {"patterns": ["*.png"]}`, so the picture the wrapper writes is stored. The wrapper
  prints the picture's full path, and the node reads a path inside `$out_dir` as the name under
  it.
- The WeFax entry declares `ioc` (576 or 288) and `lpm` (120 or 60) as options. It passes
  them to the wrapper, and maps the shape the wrapper echoes back, so its events carry the
  chosen pair. A WeFax job keeps listening after a page. The row's test finishes on the event
  that carries the picture while the job still runs.
- [Decode DSC, Morse, SSTV and WeFax with intercept-rx](../docs/how-to/decode-with-intercepts-decoders.md)
  gives what each mode gives and where to put the job's centre. It also names the recordings the
  rows' tests use and the wrapper's measured cost.


## The decoder's file (`"kind": "av"`)

`ffmpeg.json` is not a handler file. Its `"kind": "av"` marks it as the file of the `av_decode`
stage, which decodes a DVB-T service's picture and sound (`job_attach` with `kind: service`). A
file with that `kind` is read as one, and any other as a handler file. That holds for the embedded
files and for `--handlers-dir` alike.

### Its keys

- `id`, `name`: as a handler file's; `kind`: `"av"`.
- `programs`: names tried on `PATH` in order (or an absolute path), the first found used.
  `ZETA_HANDLER_FFMPEG` overrides it as for a handler.
- `sound`: the sound program's arguments after its track is chosen, ending in its output. The
  output names `$sound_address`: the loopback `host:port` the stage reads it from, new at each
  start.
- `thumb`: the thumbnail output's arguments, naming `$thumb_address` (the loopback `host:port` the
  stage reads it from).
- `pipelines`: the **picture pipelines**, one pipeline row each.

The `thumb` arguments follow the pipeline row's `picture` as a second output of the picture
program, so they start with their own `-map`. The output is multipart JPEG (`-f mpjpeg`),
published unpaced on the job's video stream whose role is `thumb`. The embedded one cuts the rate
to two a second first, then scales to 120 wide, with no deinterlacing. At that size the fields
average out, and a deinterlacer before the cut would run on every full-size picture.

### A pipeline row

| Key | Meaning |
|---|---|
| `name` | `^[a-z0-9][a-z0-9_-]*$`, unique in the file. A service's `picture.pipeline` names it, and `jpeg` is what one naming none runs. |
| `device` | What it opens: `none` (the CPU), `drm_render` (a `/dev/dri/renderD*` node) or `nvidia` |
| `needs` | The program's `hwaccels`, `encoders` and `filters` it uses, each a list |
| `output` | `"jpeg"` (whole JPEG pictures in MP4 fragments, published one by one), or `{"fmp4": "<codec>"}`. The second is compressed video, published as an init and then one fragment per picture. So the row asks for one fragment per picture, `frag_every_frame`, no reordered pictures and a key picture every `$key_interval`. The row named `jpeg` gives `jpeg`, the pictures every host can make. An operator's `jpeg` row of another output breaks its file. |
| `input` | By the source's codec (`h264`, `mpeg2video`, as the multiplex's service list names it), the arguments placed before the transport's `-i`; `"*"` for any codec not named |
| `picture` | The arguments after it: the stream, filters, encoder and output |
| `thumb` (optional) | The row's own thumbnail output, in place of the file's, for a row whose decoded pictures stay on a card. The file's CPU filters cannot take them. The `vaapi` row scales its thumbnails on the card and brings them down with `hwdownload`. |
| `proven` | `false` for a row written from the program's documentation and not yet run |
| `notes` (optional) | Why its arguments are as they are |

### The arguments every program runs with

Every program starts with `-nostdin -hide_banner -loglevel warning -threads 1`. It reads the
transport from its stdin with `-copyts -f mpegts -analyzeduration <probe> -i pipe:0`. A pipeline
row's `input` goes between the two, and its `picture` after them. The sound's track is chosen with
`-map 0:i:<pid>` before the file's `sound`.

The probe is short, so a program starts as soon as it can:

| Program | Probe | Why |
|---|---|---|
| The picture's | A fifth of a second | What a CPU decode of an H.264 or MPEG-2 picture needs to start cleanly from the middle of a stream |
| The sound's | A tenth | It is given only the sound's track of the service (the stage leaves the other streams' packets out), so its probe reads the sound alone. It starts within a fraction of a second however far the picture leads the sound. A sound that begins after the picture is still found. |

A second's probe was a second of delay at every start, and the stage kept it for as long as the
service played. The sound program's log says once at its start that it could not find the
picture's parameters: that is the picture it is not given.

Keep `-avoid_negative_ts disabled` and `frag_discont` on an output. With them, each fragment's
time is the broadcast's: the clock the stage paces pictures and sound by. With `empty_moov` no edit
list can be meaningful, so `-use_editlist 0` writes the same bytes without ffmpeg's warning about
it.

### Placeholders

| Placeholder | Value |
|---|---|
| `$device` | The device the pipeline row opens (only in a row whose `device` is not `none`) |
| `$width` | The picture's width in pixels |
| `$select` | Empty, or `,select=not(mod(n\,2))` at the half rate. It goes inside a filter, never as an argument of its own, which would be empty. |
| `$skip` | No argument, or `-skip_frame nokey` at key pictures only. It is a whole argument, in `input`. |
| `$bitrate` | 1250 bits a second for each pixel of width (800000 at 640) |
| `$key_interval` | A key picture each second in the pictures the encoder is given: `25` at the full rate, `13` at half, `1` at key pictures only |

Any other `$name` in a pipeline row breaks the file at load, naming the row and the placeholder.
That includes `$Width` and `$rate2`: a name is letters, digits and `_`, and only these lower-case
ones are placeholders. A placeholder in `sound` or `thumb` other than its own address breaks the
file too.

### The embedded pipeline rows

| Row | Where it runs | What it does |
|---|---|---|
| `jpeg` | The CPU | Whole JPEG pictures |
| `x264` | The CPU | H.264 by `libx264` |
| `vp9` | The CPU | VP9 by `libvpx-vp9` |
| `vaapi` | A render node's card: AMD and Intel alike | Decode, deinterlace, scale and H.264 encode |
| `nvenc`, `qsv` | — | Unproven: written from FFmpeg's documentation; their `notes` say what to check |

### The trial and the order

At start, `zeta serve` tries each pipeline row on each device of its class that the node can open.
It runs the trials in the background, one run at a time under `nice`. It places a service whose
picture names no row on the first row in the **order** that passed. Until the trials finish, that
is `jpeg`.

A device is a `/dev/dri/renderD*` node. Its class is `nvidia` for the `nvidia` driver, and
`drm_render` for any other.

A trial does these, in order:

1. It checks the row's `needs` against the program's listings.
2. It runs one picture through the row on the device.

   A refusal is recorded in words, with the device's group.

3. It runs generated interlaced sources through the row's real arguments, thumbnails included, at 640 wide.

   The sources are 1920 by 1080 and 720 by 576, H.264 and MPEG-2: half a second to warm up and
   three seconds measured. The program makes them once, in the state directory's `av-trial/`.

4. It checks the output: an init naming the row's codec, and a key picture among the first 26.

- A run has 20 s; a program that takes longer is killed and recorded so.
- A row passes when it runs faster than 1.5 times real time on a 1920 by 1080 source.
- The order is `--av-prefer`'s rows, then the rest by the CPU each took per service on the larger
  H.264 source, least first.
- The record is kept in the state directory's `av-trial.json`. It is used again while the program,
  the rows, the devices and the policy are the same.
- A record holding a failure that can clear is not kept: the next start tries again. These
  failures can clear:
  - a listing that failed;
  - a run killed at its deadline;
  - a source not made;
  - a device the node's account is not allowed to open.
- The record's key also holds the node's account and its groups. So joining a device's group is
  enough for the next start to try it again.
- A service is placed on a device only for a source codec the trial measured passing there.
- A service's `picture.pipeline` names one row and holds it, tried or not.
- A named device row whose devices are all reserved fails at start, saying so, and opens nothing.
  For a row that cannot name its device, any reserved device of its class has the same effect.

| Flag | Effect |
|---|---|
| `--av-reserve <device>` | Repeatable: a render node's path, a PCI address or a driver name such as `nvidia`. It names devices the node never opens, not even to try or to read their memory. They are recorded `reserved by the operator`. |
| `--av-busy-ok` | Keeps a `busy` device's rows in the order |
| `--av-prefer <row>[,<row>]` | Puts those rows first |
| `--av-no-trial` | For tests and constrained hosts: runs no trial. The order is `--av-prefer` then `jpeg`, untried. |

### Reserved devices

- A device row's arguments for a source can fail to name its device. That is a row with no
  `$device` in the input for that codec (else `"*"`), nor in `picture` or `thumb`, such as
  `nvenc`.
- Such a row lets its program pick a device. A program's pick follows neither the class nor what
  the node has found: VAAPI with no device opens the first render node, whatever its driver.
- So while any `--av-reserve` is given, matching a device or not, such a row is neither tried nor
  run.
- A service naming such a row fails at start: `row nvenc
  cannot name its device (no $device in the arguments it runs), and the operator has
  reserved nvidia (/dev/dri/renderD128)`.
- In a trial, a row is judged on every input it has.
- As a last check, while anything is reserved, a device row's program is not started unless its
  arguments name the device it was placed on. Whatever the row says, they must name no other path
  under `/dev/`.
- The paths that open no device do not count: `/dev/null`, `/dev/zero`, `/dev/stdin`,
  `/dev/stdout`, `/dev/stderr` and `/dev/fd/<n>`.
- A path under `/dev/` is any text from `/dev/` on, unless a letter, a digit, `_` or `-` comes
  directly before it. So `/home/dev/x` is not one, and `//dev/...`, `/./dev/...` and
  `x+/dev/...` are.
- The paths are compared whole, as they are written. A longer path, or another spelling under
  `/dev/` of the same node, is another device.
- An `--av-reserve` entry can match no device found (a misspelt driver, say). It is then said at
  start on stderr and in the record's `notes`, with the devices found. It still holds back the rows
  that cannot name their device.
- A device the node's account can never open is tried again at every start, until the operator
  reserves it. Each try is some seconds to tens of seconds of low-priority work.

### What the node can police

It judges what a pipeline row declares (its `device` class) and the arguments it can see. A row of
device `none` (or the file's `sound` and `thumb`) must declare its device class for reservations to
apply to it. So it is refused at load when its arguments hold any of these:

| Kind | Refused texts |
|---|---|
| A device option | `-hwaccel` (and `-hwaccel_device`, `-hwaccel_output_format`, `-hwaccel_flags`), `-init_hw_device`, `-filter_hw_device`, `-vaapi_device`, `-qsv_device`. `-hwaccel none` is taken, since it asks for no device; `-hwaccel auto` is not. |
| A device codec, by the end of its name | `_vaapi`, `_nvenc`, `_cuvid` (NVIDIA's decoders, which open a card with no device option at all), `_qsv`, `_amf`, `_v4l2m2m`, `_omx`, `_mmal`, `_rkmpp`, `_videotoolbox`, `_mediacodec`, `_mf` |
| A device filter or input | A name with `_vaapi`, `_qsv`, `_cuda`, `_npp`, `_vulkan`, `_opencl` or `_vdpau`, and `libplacebo`, `hwupload`, `hwmap`, `hwdownload`, `kmsgrab`, `ddagrab` |

A row that opens a device through arguments this list does not know is the operator's own doing.
What the node does not see or stop:

- The list matches its text anywhere in an argument. A file name, a `drawtext` string or a
  `-metadata` value can hold a listed text. It then makes a row of device `none` fail to load.
- A device-class row is checked for the device path it names, not for other hardware families in
  its arguments.
- A `drm_render` row that also uses an NVIDIA family (`_nvenc`, `_cuvid`, `hwupload_cuda`,
  `-init_hw_device cuda`) can open that card, and the node does not stop it. Such a row is the
  operator's own doing.
- Relative paths, and links to a device from outside `/dev/` (including `/proc/self/root/dev/...`),
  are not seen by the node.

### A device lost under a service

A device row's program can end with last words that say its device was lost or reset. These are
the words, matched without case:

- `context is lost`, `VRAM is lost`, `device lost`, `Failed to end picture
  encode`;
- the word `ring` and then `timeout`, on one of its last stderr lines.

That program loses the device until the next trial:

- Every row's record on the device shows not `ok`, with the words, and no row is placed there.
- The picture moves at once to the next row off it.
- Nothing starts on a lost device again before that trial, whichever service lost it.
- Another service's picture there that exits (in any words) moves at once too.
- A named row (`picture.pipeline`) waits, even one attached while the device is lost; its sound
  starts alone.
- The waiting row's context says `picture: <row> waits for
  <device> (lost: <words>; a new trial clears it)` (event `"state": "waiting"`). It starts again by
  itself once a trial has cleared it.
- The next trial tries them all again on its own clean sources.
- The words are read once the program's stderr has been read to its end. If something else holds
  stderr open, they are read for half a second from its exit. So a program that says them and
  aborts at once is not missed.
- The list is kept short on purpose. A program that dies in other words is started again on the
  same device, unless it is lost.

### A busy device

- A device with less than a tenth of its memory free is `busy`. Its rows are left out of the order
  unless `--av-busy-ok`.
- The node reads the free memory where the driver says: `amdgpu`'s sysfs figures, and `nvidia-smi`
  for an NVIDIA card.
- It does not ask `nvidia-smi` while any NVIDIA card is reserved, since that attaches every one.

### When a picture program exits

A picture program that exits while its service runs never ends the service or touches its sound.
Only the sound's program exiting fails the job.

Each exit is recorded in the job's context as `pipeline_failed` (`row`, `device`, `reason`: the
program's words). On its event stream it is
`{"type": "picture", "row", "device", "state": "failed", "why"}`; each start is
`"state": "started"`. The context's `picture` says what follows:

- The same row starts again after 1 s, then 2 s, then 4 s. A run that lasts 30 s starts the count
  again.
- A placed picture moves to the next row in the order (excluding those it left) when its third
  restart dies too.
- It moves at once when its device fails it within two seconds of its start. With other services
  running there, the device is then full at their count until the next trial. No
  `pipeline_failed` is noted.
- It moves at once when its device was lost ([above](#a-device-lost-under-a-service)).
- When `jpeg` itself dies through its three restarts, the picture is given up
  (`picture: none (jpeg exited: ...)`, `"state": "none"`). The sound plays on.
- A named row (`picture.pipeline`) is never moved. It starts again every 4 s for as long as the
  service runs, and the context says so.
- A picture that will not start is handled the same way, as a run of no length. Either its program
  cannot be run, or the last check refuses it. The same holds after a clock step's restart of both
  programs. The sound is started again and plays on.

Each start is a fresh init, then pictures from a key one, on the same streams.

### An operator's `av` file

An operator's `av` file in `--handlers-dir` needs `id`, `name`, `kind` and `pipelines`.

- Its rows replace the rows of the same name, and are added after the others.
- `programs`, `sound` and `thumb`, where it gives them, replace the embedded file's.
- A file that does not load is listed broken with its reason at startup, and changes nothing. The
  embedded rows still serve.
