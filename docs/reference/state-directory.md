# The state directory

This page lists every file and folder in a node's state directory, the order in which a restart reads them, and what to back up.

## Where it is

| Setting | Path |
|---|---|
| `--state-dir PATH` | `PATH` |
| No flag, `XDG_STATE_HOME` set | `$XDG_STATE_HOME/zetasdr` |
| No flag, no `XDG_STATE_HOME` | `$HOME/.local/state/zetasdr` |
| The Raspberry Pi service in [deploy/pi](../../deploy/pi/README.md) | `/var/lib/zetasdr` |

The node makes the directory and its folders when they are missing. It writes each JSON file to
a `.tmp` file first, then renames it over the old one. In `jobs/`, `sources/`, `set-instances/`
and `signatures/`, a leftover `.json.tmp` file is removed at the next start.

![Left: the files and folders of the state directory, in four groups. Right: what zeta serve does with them when it starts, in seven steps.](../diagrams/state-dir.svg)

## The node's own state

These files hold what you set and what runs. Back them up.

| Path | What it holds | Written by |
|---|---|---|
| `jobs/<id>.json` | One record per job: its kind, source, band, state, context and handler. The node keeps the 50 jobs that ended last, beside every live one. | Every job start, stop and state change |
| `sources/<id>.json` | The source record: `pin`, `gain`, `input`, the capture policy `capture` (written only when `widest`), and a radio's cached `capabilities` with `measured_at_speed` | `source_pin`, `source_unpin`, `source_set_gain`, `source_set_input`, `source_set_capture`, a radio worker's hello |
| `station.json` | The station's position | `station_set`, `station_clear` |
| `handler-policy.json` | The handler policy | `handler_policy_set` |
| `choice-policy.json` | The choice policy | `choice_policy_set` |
| `set-instances/<set>.json` | One file for each running set | `set_start`, `set_stop` |
| `modes-checked.json` | When each program row last passed `zeta modes check` | `zeta modes check` |

A source is not stored: you name it on the command line at every start. Its record keeps only
what the operations set, so a source that is not named again leaves its record unused.

## Stores that expire by themselves

| Path | What it holds | Limits |
|---|---|---|
| `bursts/` | Stored captures, each a SigMF pair `<id>.sigmf-meta` and `<id>.sigmf-data`, with `index.json`. A `capture` job, `iq read` and a `choose` job's trial slices write them. With `--bursts-dir`, the samples of unpinned captures are in that directory instead, and `volatile-dir` names it. Each record's `store` says where its samples are: `state` or `volatile`. An index that could not be read is kept as `index.json.unread-<id>`, and one that did not parse as `index.json.broken-<id>`. | 256 MiB of unpinned captures and 7 days (`--bursts-keep-mb`, `--bursts-keep-days`); 64 MiB of trial slices (`--bursts-trial-mb`) |
| `packets/` | Packet files, each `<id>.pcapng`, with `index.json`. A `packets` job writes them. | One file grows to 256 MiB, then a new one starts. The store keeps 4 GiB and the same days as `bursts/`. |
| `artefacts/` | The files a program writes under its run's output directory, each stored as `<id>.<ext>` (the extension of its name under that directory), with `index.json`. A row's `decoder.artefacts` names them by glob; a file is taken once it has stopped changing (`when: settled`, the default) or at the program's clean exit (`when: exit`). A restricted row's program stores none: its files stay in the run directory until it is dropped. | 1 GiB and the same days as `bursts/` (`--artefacts-keep-bytes`); one file is at most 64 MiB and settles for 2000 ms, both set per row |
| `signatures/<id>.json` | One learned signature each | None: `signature_delete` removes one |
| `sessions/<job id>.json` | What one exploration job (`capture`, `bits`, `graph`, a frame row's job) saw and what came of it | `zeta serve` removes it when it starts, once none of the captures it lists is left in `bursts/`. It also removes one that ended over 24 hours ago and holds nothing. A capture, a live proposal, a signature that names its job or proposal, or a proved outcome keeps a session. |

An `index.json` that does not parse is moved aside as `index.json.broken-<id>`. The burst store then
rebuilds its index from the `.sigmf-meta` files, and reads each capture's pin from its
`zeta:pinned` record. A missing `index.json` is rebuilt the same way. A capture written before
that record existed comes back unpinned, so the start that rebuilds such an index expires
nothing.

`zeta serve` expires the stores when it starts and after each write. A one-shot command expires
nothing unless you give it a `--bursts-*` flag. Beside a running `zeta serve`, a one-shot reads
the packet store and never changes it.

## Logs

Each log is JSON lines. Past its size limit, the file is renamed to `<name>.1`, which replaces
any older `.1` file. So at most two files of each log exist.

| Path | One line per | Fields | Rotated |
|---|---|---|---|
| `<state-dir>/ops.log` | Applied operation | The op's payload plus `t_ns` and the `transport` that asked. A read-only op that succeeds, such as `source list` or `stream tail`, is logged without its result. | To `ops.log.1` past 8 MiB |
| `<state-dir>/events.log` | Event of every job on every source: what the source's feed carries, every decoded frame, detection or transcript, whether or not a page or a `stream tail` is open. An `fft`'s rows stay out. | `t_ns`, `source`, `job`, `channel`, `center_hz`, `bandwidth_hz`, `start_ns`, `end_ns`, and the event itself under `event`; `replay: true` on a replay's line | To `events.log.1` past 32 MiB |
| `<state-dir>/transcripts.log` | Transcript event of an attached `transcribe` job | `t_ns`, `job`, `input`, `source`, `center_hz`, `bandwidth_hz`, `start_ns`, `end_ns`, `text`, `language`, `dropped`, `error` | To `transcripts.log.1` past 8 MiB |

Three commands read the logs. Each reads the local state directory only, and is a usage error
with `--node`:

```bash
./target/debug/zeta ops tail --lines 20                       # the last applied ops (default 50)
./target/debug/zeta events tail --lines 200 --protocol acars   # also --job ID, --source ID
./target/debug/zeta transcripts tail --lines 20 --job job-7    # default 50 lines
```

`events tail [--job ID] [--source ID] [--protocol NAME] [--replay]` keeps only the lines that match each filter
given. A replay's lines carry `replay: true` and the recording's time in `t_ns`. They are left out unless `--job` names a replay job, `--source replay` or `--replay` is given. A log that cannot be written never fails an operation.

## Working files

These hold nothing to keep. Leave them out of a backup.

| Path | What it holds |
|---|---|
| `serve.lock` | The pid of the `zeta serve` that owns the directory. It is removed when `serve` exits. |
| `run/` | One private folder (mode 0700) for each run of an external program, holding its fifo, its program files (`files/`) and its output directory (`out/`). `--run-dir PATH` or `ZETA_RUN_DIR` moves it. [The run directory](#the-run-directory) gives its rules. |
| `stt/` | Audio files handed to the local speech daemon, each removed after its answer |
| `av-trial.json` | The video trials' cached record, used while the programs, rows, devices and policy are unchanged |
| `av-trial/` | The sources the video trials generate |

## The run directory

A program row that reads IQ through a fifo (`input.via` `fifo`), or whose block names `files` or
`$out_dir`, makes one subdirectory per run: `external-<random>`.

- The subdirectory has mode 0700 and is created exclusively: an existing name is never reused.
- The subdirectory is removed when the run ends.
- Its layout is fixed: `input` is the fifo, `files/<name>` a program file the block declares,
  `out` the output directory a `$out_dir` names. No file can meet another.
- They go under `<state-dir>/run` unless `--run-dir PATH` (or `ZETA_RUN_DIR`) names another
  directory. `zeta modes check` honours the flag and the variable too.
- The default is never guessed from where the binary lives. A packaged install passes the flag or
  sets the variable in its unit file, for example `/opt/<package>/var/run`, or the system temp
  directory.
- A missing run directory is made with mode 0700. An existing one keeps its mode, because the
  system temp directory is shared. The run's own subdirectory inside it stays 0700.
- `zeta serve` checks the directory at startup. It exits, naming the directory, when the directory
  exists but is not a directory, or cannot be created or written.

A run directory other users can write to should carry the sticky bit: mode 1777, as the system
temp directory does. Otherwise it should be private to the node's user. Without either, another user can rename or
delete the node's subdirectories, though not read them.

A run's paths are written into a program file's body as plain text, with no escaping by format.
A run directory whose absolute path holds a character outside `A-Za-z0-9/._+-` is refused
before anything is made, and the error names the path. The rule covers only a block that
declares `files` (direwolf, say), whose program reads a file written there. `zeta serve` warns
of such a run directory once at startup, naming the path.

A node that crashes leaves its subdirectories behind. Nothing clears them at startup, under either
the default or another directory. Remove stale `external-*` ones by hand.

## `serve.lock` and one-shot commands

While `zeta serve` runs, it holds `serve.lock` (its pid) in the state directory. A second
`zeta serve` on the same directory exits with `zeta serve (pid N) already owns <dir>`.

A one-shot command that changes the state then exits 2 with `{"error": "other", "message":
"zeta serve (pid N) owns this state dir"}`. Such commands include `job start`, `job attach`,
`job retune`, `job stop`, `graph put`, `source ensure`, `source pin`, `station set`,
`capture delete`, `iq read` and `zeta modes check`. Send them to the running node with `--node`
instead.

A lock whose pid is no longer alive is stale, and the next `serve` replaces it. The node checks
liveness through `/proc/<pid>`, so the check works on Linux only.

A one-shot command opens the node, applies one operation and exits. It resumes no job. It does
restore the pins and the gain of the sources it attaches, so even a one-shot `source list` tunes
a pinned radio.

## What a restart does, in order

`zeta serve` reads the directory in this order:

| Order | What happens |
|---|---|
| 1 | Take `serve.lock`, check `run/`, and load the modes with `modes-checked.json`. |
| 2 | Read `jobs/`. Drop leftover temp files and transient records. Mark stopped each running `packets` job, replay and `choose`: these never resume. |
| 3 | Read `station.json`, the two policies and `sources/`. |
| 4 | Open `bursts/`, `packets/`, `artefacts/`, `signatures/` and `sessions/`. Load the sets and `set-instances/`. |
| 5 | Attach each source. Restore its capture policy, then its input, its gain and its pin. |
| 6 | Tune each unpinned source to the band bounding its rigid jobs, when the radio can capture it. |
| 7 | Relaunch the jobs, in the order of the next table. |
| 8 | Start watching each radio's worker, so a source that heals relaunches the jobs that failed with it. |

The jobs relaunch in this order:

| Order | Jobs |
|---|---|
| 1 | Rigid jobs on a source, the widest band first, ties oldest first |
| 2 | Elastic jobs, on whatever capture window the rigid jobs left |
| 3 | Scans, however wide. A stepped scan waits if the others hold the radio. |
| 4 | Jobs on no source, such as a `mix` or a `graph_start` job |
| 5 | Attached jobs, on their inputs' streams |

The node relaunches a job that was running, and a job that failed only because its source was
absent and now is present. A built-in graph is expanded again when the capture rate differs from
the one its record holds (`capture_rate_hz`). A job that fails to relaunch keeps its record,
marked failed with the reason.

At the start, `zeta serve` prints one `zeta: warning:` line for each file it cannot read. A job
record in a newer format reads `zeta: warning: unreadable job record <file>: format N newer than
supported M`. The node skips that file and leaves it on disk. The run directory (under the state
directory, or where `--run-dir` points) whose absolute path holds a character outside
`A-Za-z0-9/._+-` prints
`zeta: warning: run directory <path> holds <character>: handlers whose programs read files
refuse to run in it`.

## What to back up

Stop `zeta serve` before you copy, so no file changes during the copy.

| Back up | Optional | Leave out |
|---|---|---|
| `jobs/`, `sources/`, `set-instances/`, `signatures/`, `station.json`, `handler-policy.json`, `choice-policy.json`, `modes-checked.json` | `bursts/`, `packets/` and `sessions/` for the captures and what was seen in them; `artefacts/` for the files a program wrote; the logs for an audit trail | `serve.lock`, `run/`, `stt/`, `av-trial.json`, `av-trial/` |

[Upgrade and roll back](../how-to/upgrade-and-roll-back.md) gives the commands, and says when an
older build cannot read a newer state directory.

## Related

- [Sources](sources.md): pins, gain, the input and the capture policy that `sources/<id>.json` keeps.
- [Transports](transports.md): one-shot commands and commands to a running node.
- [Upgrade and roll back](../how-to/upgrade-and-roll-back.md): back up the directory before an upgrade.
- [Troubleshoot a node](../how-to/troubleshoot.md): the warnings a start prints about this directory.
