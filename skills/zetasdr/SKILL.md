---
name: zetasdr
description: Use when driving a ZetaSDR node (sources, jobs, IQ captures, classification, knowledge lookup) through the zeta CLI or the zeta-mcp tools.
---

# ZetaSDR agent guide

ZetaSDR is an agentic SDR runtime. You drive it through a small typed operation set. The CLI form and the JSON form of every operation are equivalent: `zeta <group> <verb> --flag value` and `{"op": "<name>", ...}` do the same thing.

## Rules

- One unit per field. Frequencies and bandwidths are integers in hertz, in fields ending `_hz`. Rates are in baud, in fields ending `_baud`. Times are integer nanoseconds since the UNIX epoch, in fields ending `_ns`. Durations are integer milliseconds, in fields ending `_ms`. Gains are decibels, in fields ending `_db`.
- Every field is required, and unknown fields are rejected.
- Call operations, do not explain.
- A `why` of `insufficient bandwidth: ...` names the source's measured ceiling, not a decoder gap. Narrow the request or move to a wider radio, rather than wait for a mode. Report it to the operator, who can pin or re-measure the cap.
- Never delete or edit the node's state files.
- Unknown signals are reported as unknown, never guessed.
- Ids are never invented: `source` values come from `source list`, `job` values from `job list`.
- Radios: when the request names a radio (a source id as a whole word), use it. Otherwise use the default radio that the request's context names, under `## This request` in the system prompt. With no default radio, follow that section's paragraph. Under `focus` with no radio in focus, list the free radios and ask; under `focus-fallback`, use the first free one. Without that section (an MCP client), use the first free id that `source_free` gives.
- When the default radio cannot take the band, the policy decides. It cannot take a band it does not cover, one a job or a pin holds, or any band while it is faulted. Under `focus`, the default policy, use only the default radio. Start nothing, say why, name the free radios and ask which to use. Never start on another unnamed radio: the gate answers `policy`.
- Under `focus-fallback`, use the first free radio in the preference order, and say which and why. Under `free-first`, use the first free radio. Under `ask`, ask before starting.
- Never stop or replace a job to free a radio.
- Jobs belong to the operator. Never `job_stop` a job or put one in `replace` unless the request names it or the run allows it. For `job_stop` there is one more exception: you started it in this run. A `conflict` is reported with its holders; the operator decides.
- For a job kind on every channel of a channel plan, use `plan_start`, never one `job_start` per channel.
- Plan ids come from `channel_plans`: read it before naming a plan. A band with no plan takes one `job_start` per measured station; never invent a plan.
- To stop every job, or every job of a source, job kind or channel plan, use `jobs_stop`, never one `job_stop` per job.
- For a named set, use `set_start`, never its members by hand. Set ids come from `set_list`.

## Errors

A failed operation answers with one error object. Errors carry `error` and, where it applies, the offending `field`, the acceptable range and `suggested`, which is set when the value looks like dropped zeros. Use them. Each error below gives what it means, then what to do.

- `out_of_range`: A number is outside the range that its field accepts. Send a number from `min` to `max`, or `suggested` when it is set. When `why` starts `insufficient bandwidth`, the source cannot stream that wide. Narrow the request or use a wider source.
- `conflict`: The source is held at `current`, and the request does not fit inside that capture window. Report the conflict, its holders and `options`; the operator decides. A band inside `current` needs no stop. Use another source only as the request and the radio policy allow. Stop a holder (`job_stop`), or name it in `replace`, only when the request names that job or the run allows it. `job_stop` also takes a job you started in this run.
- `unknown`: A name or an id matches nothing that the node knows, such as a source, a job, a mode or a channel plan. Choose a value from `known`. Ids come from the operations that list them, such as `source_list` and `job_list`. Never invent an id.
- `ring`: A read of a source's recent samples, its IQ history, cannot be served. Read `detail.cause`, then call the operation again yourself, on a span inside the history that the source keeps. For `too_old`, start at or after `detail.earliest_ns`; for `gap`, keep to one side of the gap.
- `graph`: A graph does not validate. Read `detail.cause`, then fix the node or the edge that it names. The stage kinds and their params are in `schema`.
- `other`: Any other refusal or failure. Read `message` and act on it. Report it to the operator when it names a fault of the node, a source or the host. A `message` that starts `invalid operation: missing field` names a field the call left out, such as `kind`. Send the call again with that field, as every field is required. Never send a refused call again unchanged.
- `duplicate`: A start matches the running job `job`. Use the running job. Stop `job`, or name it in `replace`, only when the request names that job or the run allows it. `job_stop` also takes a job you started in this run.
- `no_handler`: No handler of `mode` can serve the start. Read each `why`. Install a missing program, name another handler in `handler`, or change the policy with `handler_policy_set`. `modes_list` shows what this node can run.

## Running the node

Every command takes these global flags:

- `--state-dir PATH`: where jobs and captures persist. The default is `$XDG_STATE_HOME/zetasdr`, else `~/.local/state/zetasdr`. Pass the same directory on every invocation.
- `--source-file ID=PATH.sigmf-meta[,tune_min_hz=N,tune_max_hz=M]`: attach a SigMF recording as source `ID`. With the range, it plays as a radio tunable over `N`-`M` Hz, its `tune_min_hz` and `tune_max_hz` in `source list`. A band inside the range moves the capture window's centre there, while the samples stay the recording's: a test and demo aid. Without the range, only the recording's own band is accepted.
- `--source-kiwi ID=HOST:PORT[/PASSWORD]`: attach a KiwiSDR receiver as source `ID`: 0-30 MHz, at most 12 kHz wide. The port is required, and the password is never printed. Without `/PASSWORD`, the password comes from `ZETA_KIWI_PASSWORD_<ID>`, which keeps it out of `ps`. In that name, `ID` is upper-cased, and other characters become `_`. The flag wins when both are given.
- `--source-position ID=LAT,LON[,ALT_M]`: where source `ID` is, in degrees and metres; repeatable. A source that reports its own position, such as a KiwiSDR with GPS, overrides it. The station (`station_set`) stays the node's.
- `--source-node ID=SOURCE@URL[,max_bandwidth_hz=N]`: use source `SOURCE` of another ZetaSDR node as source `ID`. `URL` is that node's `http://HOST:PORT`, a `zeta serve --listen` node. Its secret comes from `ZETA_NODE_SECRET_<ID>`, with `ID` mapped as for Kiwi passwords, and is never printed. Without the secret, the command is a usage error (exit 1).
  - A remote source ships narrowband by default. `bandwidth_hz` is capped at 250 000 Hz, or at the remote source's own maximum when that is smaller. `max_bandwidth_hz=N` (1-20 000 000) widens it explicitly.
  - Each tune holds a `passthrough` job on the other node, so its `source list` and `job list` show who is using the source. The job is stopped when the tuning changes, or when this process exits normally. A killed process leaves it running: stop it there with `job stop`.
- `--source-vrt ID=udp://ADDR:PORT`: receive VITA 49.2 (VRT) packets on `ADDR:PORT` as source `ID`, one per UDP datagram. `ADDR` must be a LAN address; `0.0.0.0` listens on every interface. Packets that do not decode are skipped.
  - The sender sets the frequency and rate. A job's band must lie inside the sender's last context packet, which `source list` shows as `current`. A job started before any context packet waits up to 1.5 s for one. Otherwise the job fails with `unsupported`, saying where the sender is: retune the sender, not the job.
- `--source-soapy ID=ARGS`: attach a SoapySDR device as source `ID`. `ARGS` are SoapySDR device arguments, such as `driver=hackrf,serial=...`. The device runs in a `zeta soapy-worker` child that the node spawns and respawns. A driver crash or an unplugged device faults the source, and never ends the node. Field craft gives the faults and the recovery ("A radio that comes back"). It gives the rate probe and the sample depths ("A radio's ceiling", "Measuring a radio's link").
  - `worker` in `source list` shows the child's pid, and how many times it was respawned. Its `transport` has `path` (`shm`, a shared-memory ring the node creates per spawn, or `pipe`) and `format` (`cf32` or `sc16`). A device whose samples are 16-bit puts them on the ring unconverted: half the bytes, and twice the time in the same ring. The node converts them. A worker of another protocol or ring version is refused, with a fault naming both.
  - `worker` also gives `transport_dropped`, `attachment` and `link_measure`. `attachment` is `usb:<bus>-<path>@<speed>`: the link's negotiated speed in Mb/s, `null` where it cannot be told. `link_measure` holds the figures of the latest hello, and the speed they were measured at. The measured figures are cached in `sources/<id>.json` with that speed (`measured_at_speed`).
  - zeta reads some `ARGS` items itself. `max_rate_hz=N` asserts a cap and skips the probe; it is read from `ARGS` at every start, never cached. `bits=N` asks for another sample depth than the one the node picks, and is the only way to a lossy one. `settle_ms=N` (0-10000) is how long a tune takes to settle after the device returns from it. It replaces the radio's own figure: 1 ms on the B2xx family, 10 ms for a radio zeta has not measured. `usable=F` (0.5-1) is the part of a capture window the front end passes flat, in place of 0.9.
  - `antenna=NAME` picks the receive port by the device's own name for it, such as a LimeSDR's `LNAW` or a B2xx's `RX2`. `channel=N` picks the receive channel, counted from 0; with only `antenna=` given, it is channel 0. Both are the input at open unless `source_set_input` recorded another. Both are set when the device opens, logged as `zeta: input for <id>: ch <n> <NAME>`. A channel or name the device does not offer refuses to attach the source. The error ends in `input ch <n> <NAME>: not one of ...`, naming the inputs it has.
  - Without `antenna=` or `channel=`, the driver chooses the port, which is not always the one the antenna is on. A radio that hears nothing on a band another radio hears is the sign.
  - `gain=DB` turns automatic gain off, and sets the overall receive gain to `DB` dB when the device opens. The log line `zeta: gain for <id>: ...` gives the device's range. A `DB` outside that range refuses to attach the source (exit 1). Without it, the driver's default gain is used, which on a USRP is its minimum. A gain set live with `source_set_gain` is persisted, and wins over `gain=` on the next start.
  - `ppm=N` corrects the device's frequency error. The hardware is tuned `N` parts per million higher than every frequency zeta reports. So a device that reads high by `N` ppm reads true: with `ppm=3`, a carrier on 150 MHz seen at 150.00045 MHz reads 150 MHz.
  - A device absent at startup is attached faulted when the host has seen it before. Otherwise the flag is refused (exit 1).
  - `zeta soapy-worker --id ID --args ARGS` is what the node spawns; it is not run by hand. The worker inherits the node's environment, which the driver reads (`UHD_IMAGES_DIR`, `SOAPY_SDR_PLUGIN_PATH`), minus the secrets. Those are every `ZETA_*` variable whose name contains `SECRET`, `PASSWORD` or `KEY`. `ZETA_SECRET`, `ZETA_NODE_SECRET_<ID>`, `ZETA_KIWI_PASSWORD_<ID>`, `ZETA_STT_NODE_SECRET` and `ZETA_LLM_KEY` are among them.
  - `zeta soapy find [--filter ARGS]` lists the devices attached to this machine as JSON. It and `--source-soapy` work only in a zeta built with `RUSTFLAGS="--cfg soapy"`, which needs libsoapysdr-dev. Otherwise both exit 1, saying so.
- `--soapy-in-process`: open `--source-soapy` devices inside the node, instead of in a worker child. It is for diagnosis only, as a driver crash then ends the node.
- `--ring-budget-mb N` (env `ZETA_RING_BUDGET_MB`): the memory budget for one source's IQ history, by default a quarter of RAM and at most 4 GiB. The ring keeps 10 s at narrow rates, and shrinks to as little as 1 s at wide ones. A ring holds 8 bytes per sample, so 16 Msps gets 8 s of a 1 GiB budget. `iq read` and `classify` spans older than that fail `too_old`. The size chosen is logged to stderr as `zeta: ring for <source>: <s> s at <rate> Hz (<MB> MB)`.
  - A gap in the capture window's samples, where the source lost samples, does not clear the history: it is kept in segments. A span that crosses a gap fails `gap`, with its `gap_start_ns` and `gap_end_ns`: the last sample before, and the first after. So read either side of it.
  - `source_list`'s `ring` gives `seconds` (the size), `held_s`, `run_s` and `gaps`. `held_s` is the seconds of samples held: at most `seconds`, and less while the ring fills. `run_s` is the seconds in the newest contiguous run, after the last gap: the longest span ending now that an `iq read` can serve. `gaps` is how many gaps are in the history.
- `--bursts-keep-mb N` (env `ZETA_BURSTS_KEEP_MB`) and `--bursts-keep-days N` (env `ZETA_BURSTS_KEEP_DAYS`): how much the burst capture store keeps. The defaults are 256 MiB and 7 days, and zero is a usage error. Expiry removes the oldest unpinned captures, until the unpinned rest fit the megabytes. Then it removes every unpinned capture written more than the days ago. A pinned capture is never expired.
  - Expiry runs when `zeta serve` opens, and after each write; a capture is spared by its own write. A one-shot expires at open only when given one of these flags while no serve owns the state directory. A plain one-shot never expires on write either. So a plain one-shot never drops what serve's policy keeps.
  - `--bursts-trial-mb N` (env `ZETA_BURSTS_TRIAL_MB`, default 64 MiB) is the separate budget of the trial slices a `choose` job records. They expire oldest first against it alone, and neither kind ever expires the other.
  - `--bursts-dir PATH` (env `ZETA_BURSTS_DIR`) keeps the samples of unpinned captures and trial slices in `PATH`, off the state directory's disk. Point it at a tmpfs: the node neither mounts nor sizes one, and makes a missing directory for the node's account only (mode 0700). An existing directory keeps its mode, and the unit's `RequiresMountsFor=` should name the path. It must be outside the state directory: a path inside it, however spelled, stops the start. The index and each `.sigmf-meta` stay in the state directory's `bursts/`. Each record's `store` says where its samples are, `state` or `volatile`, and the two budgets above bound the unpinned captures wherever they are.
  - A pin (`capture_pin`, or a signature's accept) moves the samples into the state directory, so the capture outlives a reboot. At start, a record whose volatile samples are gone is dropped with its meta. The log reads `zeta: bursts: <n> captures' samples were gone from the volatile directory (emptied by a reboot?); dropped`. The path is kept in `bursts/volatile-dir`, so a one-shot beside `serve` finds the samples without the flag. At start the log names the directory in use: `zeta: bursts: unpinned captures' samples are kept in <path> (--bursts-dir)`.
  - A broken `bursts/index.json` is rebuilt from the `.sigmf-meta` files, each capture's pin read back from its meta's `zeta:pinned`. One that does not parse is moved aside as `index.json.broken-<ulid>`, logged `zeta: bursts: index unreadable (<e>); moved aside`. One that cannot be read is moved aside as `index.json.unread-<ulid>` at the first write, logged `zeta: bursts: index could not be read (<e>); rebuilt from the captures`. A capture written before the pin record rebuilds unpinned, so that open expires nothing. These four flags belong to the serving node: with `--node` they are a usage error (exit 1).
- `--artefacts-keep-bytes N` (env `ZETA_ARTEFACTS_KEEP_BYTES`, default 1 GiB): the budget of the artefact store, `artefacts/`. That store keeps the files a program writes under its run's output directory once they settle; a row's `decoder.artefacts` names them. Expiry removes the longest-stored first, and a file over the whole budget is refused rather than kept. This flag expires only the artefact store: no other store's expiry is switched on by it, nor is this store's by another's. A restricted row's program stores no artefacts, so its files stay in the run directory until it is dropped. This flag belongs to the serving node: with `--node` it is a usage error (exit 1).
- `--knowledge-acma URL[,reach_km=N][,propagation=PATH]` (env `ZETA_KNOWLEDGE_ACMA`): attach the ACMA licence register service, an MCP server over HTTP. `URL` is the service's `http://HOST:PORT`; a trailing `/mcp` is accepted. It becomes the `acma` knowledge provider of `knowledge_lookup` and `classify`. `reach_km=N` (a positive number) replaces the search bound's kilometres. The options come in any order, each once. It needs `station set` for distances.
  - `propagation=PATH` names a JSON file, read at start, that holds any of the propagation estimate's assumptions. They are `k_factor`, `beyond_horizon_db_per_km`, `off_beam_default_db`, `ground_wave_km`, `skywave_min_hz`, `skywave_max_hz`, `in_range_floor_dbm`, `search_margin` and `assumed_site_height_m`. The rest keep their defaults. Every register answer echoes the assumptions it used, in `assumptions`.
  - A file that cannot be read or parsed is a usage error naming the file and the field. So is one that names another field, or breaks a rule. Every number must be finite, and `k_factor` and `ground_wave_km` above 0. `beyond_horizon_db_per_km`, `off_beam_default_db` and `assumed_site_height_m` must be at least 0, and `search_margin` at least 1. `skywave_min_hz` must not be above `skywave_max_hz`.
  - The service is probed once at startup; one-shot commands pay at most 5 s when the host is unreachable. An unreachable one is logged as `zeta: knowledge acma: <url> unreachable: <e>`. The provider still attaches, and gives no allocations until it answers. It belongs to the serving node: with `--node` it is a usage error (exit 1).
- `--run-dir PATH` (env `ZETA_RUN_DIR`): the directory under which each external program run makes its own `external-<random>` subdirectory. Such a run is a program row fed through a fifo. The subdirectory has mode 0700, and is removed when the run ends. The default is `<state-dir>/run`; a packaged install sets it in its unit file, for example `/opt/<package>/var/run` or the system temp directory. The directory is made with mode 0700 when missing. `serve` exits at startup naming it when it is not a directory, or cannot be written.
- `--registers-dir DIR` (env `ZETA_REGISTERS_DIR`): the operator's register queries, one `<provider>/<id>.json` file each, read after the built-in ones. There is no default, and a missing directory is no error. A query with a built-in query's provider and `id` replaces it. A directory with a file that does not load is reported at startup as `zeta: registers: <file>: <field>: <error>; using the built-in register queries`.
  - A query is a row like those in `registers/acma/`: `id`, `provider`, `name`, `call`, `sql`, `params`, `limit` and the result `columns` it must return. `call` is only `execute_sql`. `sql` is a `SELECT` or `WITH`, with `{name}` placeholders and no `;`. Each of `params` is a `name` and a `kind`, `number` or `id`: only numbers and register ids are ever substituted.
  - `zeta registers check [PROVIDER] [--center-hz HZ] [--bandwidth-hz HZ]` runs every query against the `--knowledge-acma` register, with sample values. It is local only, and needs no radio. The sample is a signal at 400.5 MHz, 1 MHz wide, unless the flags give another. It uses the station's position when one is set in the state directory. A query that takes a register id gets the ids of the first `candidates` row.
  - It prints a line for each query: `<provider>/<id>: ok <rows> rows <ms> ms`, `<provider>/<id>: fail: <reason>` or `<provider>/<id>: skipped: <reason>`. When any was skipped, it then prints `<provider>: skipped <n> of <total> queries (<q> quiet band, <d> not runnable)`. A quiet band, with no `candidates` row to take a register id from, is no failure. A skip the check cannot run fails it, such as a `candidates` row without the id column. Last comes `<provider>: answer <ms> ms of <deadline> ms`, for one whole answer.
  - A register that does not answer prints `<provider>: unreachable: <reason>` alone, and with no register it prints `no register configured`. It exits 0 only when nothing failed.
- `--plugin KIND=PATH`: register the program at absolute `PATH` as stage kind `KIND`, lowercase and not a built-in kind. It is probed at startup. A failed probe exits 1 naming the kind and the reason; a `hello` of a protocol other than 1 or 2 is refused. A plugin runs with a cleared environment: only `PATH`, `HOME`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TERM` and `PYTHONPATH` pass through. Each `ZETA_PLUGIN_ENV_<NAME>` variable reaches it as `<NAME>`; nothing else, such as `ZETA_SECRET`, does.
- `--modes-dir PATH`: the operator's decoder mode rows, one `*.json` file each, read after the built-in ones, at startup and at each `modes_reload`. The default is `$XDG_CONFIG_HOME/zetasdr/modes`, else `~/.config/zetasdr/modes`; a missing directory is no error. A row with a built-in mode's `id` replaces it. A row that does not parse or validate never stops the node. `modes list` lists it `broken`, and startup reports it as `zeta: mode <id> (<file>): <field>: <error>`. A broken file that meant to replace a built-in row leaves that row in force.
- `--handlers-dir PATH`: the operator's handler files, one `*.json` file each, read after the built-in ones. The default is `$XDG_CONFIG_HOME/zetasdr/handlers`, else `~/.config/zetasdr/handlers`; a missing directory is no error. Each adds an external program as a handler of the modes it lists (`handlers/README.md`). A file with a built-in file's `id` replaces it.
  - A file, or a mode entry, that does not load never stops the node; a bad entry breaks only itself. Startup reports it as `zeta: handler <id> (<file>): <reason>`. The file's program is looked up at startup, and on a reload that reads a new or edited file. The log reads `zeta: handlers: <program>: found <path> (handler <id>)`. Or it reads `zeta: handlers: <program>: missing (<hint>; <url>) — modes: <ids>`, and the handler is then unavailable.
  - Without a `version` block, nothing is run. A file with one, `{"args": [...], "match": "<regex with one group>", "min": "<dotted>"}`, has its program run once with those arguments. The embedded `onair.json` names `onair-rx` 0.6.0 this way. The run has a cleared environment, as a plugin's, and at most 2 s and 4096 bytes of its stdout and stderr. The found line then adds `, version <v>`.
  - A program older than `min` leaves the handler unavailable: `<program> <version> is older than <min> (<hint>; <url>)`. So does a version that cannot be read: `<program>: its version could not be read (<what happened>)`. That is no answer within 2 s, a non-zero exit, or nothing matched. With `"exit": 1` in the block, the run must end with that status instead, as one that prints its version with its usage does. `zeta modes check` gives that reason as a skip.
  - A mode entry can name its own least version, `"version": {"min": "<dotted>"}`, above the file's. `dvbs_decode`'s entry names 0.7.0 this way. The same run holds that entry alone to it. Under it, that entry is unavailable with the same words, on a log line of its own. The file's other entries stay ready.
  - `modes_reload` (`zeta modes reload`) reads the rows and handler files again, and probes every program again, with no restart. So run it after installing a program. An accepted, retracted or superseded signature reloads the modes too, but probes again only a file that changed, or whose version could not be read. It also probes when the program found is another: its path, size or modified time.
- `--sets-dir PATH`: the operator's named sets, one `*.json` file each, read after the built-in ones. The built-in sets are `airband`, `airband_vhf`, `airband_vhf_and_sos`, `ais` and `pagers_au`. The default is `$XDG_CONFIG_HOME/zetasdr/sets`, else `~/.config/zetasdr/sets`; a missing directory is no error. A set with a built-in set's `id` replaces it. A set names roles (`radios`), never sources, and never carries `source` or `replace` on a member.
  - A serving node reads the directory again whenever its files have changed. A file added, edited or removed is in force at the next `set_list`, `set_start` or `set_stop`, with no restart. A set already running keeps the jobs it started. `set_stop` stops them, whatever its file now says; the next `set_start` runs the file as it stands.
  - A set that does not parse or validate never stops the node. `zeta sets` (`set_list`) lists it `broken`. It is reported on stderr as `zeta: set <id> (<file>): <field>: <error>`, at startup and when an edit breaks it. A broken file that meant to replace a built-in set leaves that set in force.
- `--themes-dir PATH`: the operator's themes, one folder each, read after the built-in ones. The default is `$XDG_CONFIG_HOME/zetasdr/themes`, else `~/.config/zetasdr/themes`; a missing directory is no error. A theme with a built-in theme's `id` replaces it. A folder that does not validate never stops the node. `themes list` lists it `broken`, and startup reports it as `zeta: theme <id> (<path>): <field>: <error>`. A broken folder that meant to replace a built-in theme leaves that theme in force.

Sources and plugins are not persisted: repeat the flags, with the same ids and kinds, on every invocation, `serve` included. Use each source id once across all the source flags. `source list` shows each source's capability record. `remote` is true for a KiwiSDR, a `--source-node` and a `--source-vrt` source, and `push` is false for SoapySDR devices. `fault` names a source that has failed, such as a full Kiwi or an unplugged device. A job on a faulted source fails with that reason.

There are two ways to run:

- One-shot, `zeta <group> <verb> ...`: it opens the node, applies one operation, prints the JSON result and exits. The exit status is 0 on success, and 2 with a JSON error. It never resumes jobs. A job started one-shot is persisted as `running`, and runs once `zeta serve` starts.
  - `job start --then-tail MAX_FRAMES,TIMEOUT_MS` keeps that one-shot node up after the start, and tails the job. It tails the job's audio output when it has one (a demodulator). Otherwise it tails its decoder's event stream: the event output of its downstream-most decoder node, never a demod's `squelch` events. Then it stops the job, and prints `[job_result, frames_result, {"stopped": true}]`. Add `--keep` to leave it running (`{"stopped": false}`).
  - If the job is not running, because it failed for example, it prints `[job_result, job_record]` and exits 2. The record's `state` carries `status` and `reason`.
  - `stream tail` on its own sees only streams of jobs running in the same process. `job attach` needs its input job running in the same node. So attach against `zeta serve` (`--node`).
  - A one-shot `iq read` or `classify` reads the ring that the command itself fills from the source. It waits up to 5 s for the ring to cover the span.
  - One-shot commands, read-only ones included, restore the pins and the gain of the sources they attach. So even a one-shot `source list` tunes a pinned radio. One-shot commands, like `zeta serve`, start and probe every `--plugin` program at startup. So with plugins configured, even a one-shot `source list` costs one process start per plugin.
- `zeta serve`: resumes persisted jobs, and keeps them running until Ctrl-C.
- Against a running node: `zeta --node URL --secret SECRET <group> <verb> ...`, or the `ZETA_NODE` and `ZETA_SECRET` variables. The operation is sent to that node over HTTP and applied there, so jobs started this way keep running. Start that node with `zeta serve --listen PORT` (binds 127.0.0.1) or `--listen ADDR:PORT` (a LAN address), and a secret.
  - Some flags belong to the serving node, and are rejected as a usage error (exit 1). They are `--state-dir`, the `--source-*` flags, `--plugin`, `--modes-dir`, `--handlers-dir`, `--themes-dir`, `--sets-dir`, `--registers-dir`, `--run-dir`, `--knowledge-acma`, `--bursts-keep-*`, `--bursts-trial-mb` and `--bursts-dir`.
  - Some belong to it too, but are ignored: `--stt-socket`, `--stt-node`, `--stt-url`, `--stt-url-model`, `--stt-url-languages` and `--soapy-in-process`. So are `ZETA_KNOWLEDGE_ACMA`, `ZETA_REGISTERS_DIR`, `ZETA_RUN_DIR`, `ZETA_BURSTS_KEEP_MB`, `ZETA_BURSTS_KEEP_DAYS`, `ZETA_BURSTS_TRIAL_MB`, `ZETA_BURSTS_DIR` and `ZETA_RING_BUDGET_MB` from the environment.
  - `zeta soapy find` always runs locally. `zeta modes check` and `zeta registers check` are refused (exit 1). `zeta handlers list` lists the serving node's handlers, from its `modes_list`. `--then-tail` is not supported with `--node` yet, a usage error (exit 1): start the job, then `stream list` and `stream tail` against the node.
  - `--max-streams N` (env `ZETA_MAX_STREAMS`, default 64) bounds the stream websockets the node holds open at once. Past that, a stream is refused `too many stream connections`. `zeta-mcp --node URL` offers the same operations as MCP tools, and `zeta ask "REQUEST"` lets a local model call them.
- `zeta serve --listen PORT --llm-url URL --llm-model NAME` enables `POST /ask`; the other `--llm-*` flags of `zeta ask` apply too. Its body is `{"request": "TEXT", "max_turns": 8, "allow": {"stop_jobs": false, "replace": false, "delete_captures": false, "accept_signatures": false, "handler_policy": false}}`, with `max_turns` 1-32, default 8. The node runs the agent against itself, so every operation it applies appears on the `ops` stream.
  - `allow` is optional, and all false by default. Without it, the agent's `job_stop` and non-empty `replace` calls are refused as `not_allowed`. So are its `capture_delete`, `packets_delete` and `artefacts_delete`, its `capture_unpin`, its `signature_accept`, `signature_reject`, `signature_retract` and `signature_delete`, and its `handler_policy_set`.
  - `page_tools` is optional, false by default. The web page sends `true`, which adds the page-only `view_set` tool. The agent answers that tool itself, and the page applies it, never the node.
  - The answer is the transcript as `zeta ask` prints it: `request`, `answer`, `calls` and `turns`. It adds `allow` as the run had it, and `turn_log`: one entry per model completion, with its reasoning, content and call count. One run goes at a time: 409 while one is in progress, and 503 when serve has no `--llm-url`. A failed run is 502, with the error and the transcript so far; 504 comes after 300 s.
- `zeta serve --listen PORT --stt-socket PATH` enables `POST /stt?lang=CODE`, with `lang` defaulting to `en`. The env is `ZETA_STT_SOCKET`, and the default is `$XDG_RUNTIME_DIR/voiced.sock` when that file exists. The body is a 16 kHz mono `audio/wav`, at most 4 MiB. The node hands it to the speech daemon at that Unix socket, and answers `{"text": "TRANSCRIPT"}`.
  - The daemon is `local-voice`, or any daemon speaking its protocol: one line per connection. `file:<absolute wav path>` is answered `ok:<text>` or `error:<message>`. `languages` is answered `ok:en,de,...`; a daemon answering `error:` there is taken to know English only.
  - `--stt-node URL` forwards each request to that node's `POST /stt`, instead of a daemon. Its env is `ZETA_STT_NODE`, and its secret is in `ZETA_STT_NODE_SECRET`, never printed. A forwarded request carries `X-Zeta-Stt-Hop: 1`. A node that would forward it again answers 508 (`stt forwarding loop`).
  - `--stt-url URL` posts each utterance as a multipart `file` to a Whisper server's full endpoint URL, so the audio leaves the host. That is an OpenAI-compatible `/v1/audio/transcriptions`, or whisper.cpp's `/inference`. Its env is `ZETA_STT_URL`, with any bearer in `ZETA_STT_URL_KEY`, never printed. `--stt-url-model NAME` and `--stt-url-languages en,de` go with it. The three backend flags are exclusive, for every command (exit 1).
  - `GET /stt/languages` answers `{"backend": NAME, "languages": [CODES]}`, or 503 without a backend. `POST /stt` answers 415 when the body is not WAV, and 413 when it is too large. It answers 422 `{"error": "unsupported", "language", "supported"}` for a language the backend lacks, and 502 when the daemon reports an error. It answers 503 when serve has no backend or cannot reach it. It answers 504 when the daemon does not answer within 30 s of its turn.
  - It answers 503 `{"error": "busy", "message", "wait_ms"}` when every one of the daemon's 4 slots stayed taken for 30 s. A node forwarding with `--stt-node` reports that as a `busy` drop, not an error.

`zeta stream save --stream ID --path FILE [--timeout-ms N] --node URL` writes the next video frame to arrive on a stream as a full-width PNG, such as a `video_decode` job's `video` stream. It needs a running node. An audio or IQ stream is refused, with a pointer to `zeta iq read`.

A video stream of whole pictures goes on the stream websocket as PNG in binary mode: `GET /stream/ID?format=binary&video=smooth|sharp|thumb`. A JPEG stream's frames go as they are, except under `thumb`. `smooth`, the default, is 360 px wide with every line of the field, one frame per field. For PAL that is 360 x 288: a field is already anamorphic, so its height is not scaled. `sharp` is full width, at most 5 a second. `thumb` is 120 px wide with a third of the lines (120 x 96), at most 2 a second.

Only the newest frame is sent, and `lagged.missed` counts the frames skipped. A stream of compressed video is sent as it is, and in order. That is `format` `fmp4`: a service's picture on a row whose output is `fmp4`. Each frame's header has `part`: `init`, `key` or `delta`. `init` is the initialisation segment, with `mime`, such as `video/mp4; codecs="avc1.64001f"`; `key` and `delta` are one fragment of one picture.

Each program the node runs for the stream is a new `generation`: a restart, a step down, or another row. Its `init` and every `key` carry that number. A key is played only after the init of its own generation, and a player starts afresh on a new one. A socket gets the stream's newest `init` first, then every piece from the next `key` on, one credit each.

A socket can fall more than two seconds behind, or the bus can outrun it. It is then told `lagged` with the count let go, gets the init of the next key's generation, and goes on from that `key`. A `thumb` socket on such a stream is closed: `this stream is compressed video; open the job's thumb stream`. Open the job's video stream whose role is `thumb` instead.

While `zeta serve` runs, it owns the state directory: it holds `serve.lock` there. Mutating one-shot commands are then refused, with an `other` error naming the server's pid; read-only commands still work. Use `--node` to change a node that `zeta serve` owns. The mutating commands are these:

- jobs: `job start`, `job attach`, `job retune`, `job stop`, `jobs stop`, `plan start`, `set start`, `set stop`, `mix start`, `bits start`;
- graphs, the station and handlers: `graph put`, `graph start`, `station set`, `station clear`, `handlers policy set`;
- stored captures and signatures: `capture delete`, `packets delete`, `artefacts delete`, `signature propose`, `signature accept`, `signature reject`;
- sources: `source ensure`, `source pin`, `source unpin`, `source measure`, `source gain`;
- `origin lookup` with `--job`, and `iq read`, which writes a capture into the burst store.

Every operation the node applies is appended to `ops.log` in the state directory, rotated at 8 MiB, with its caller's transport. Read-only operations are logged without their result. `zeta ops tail --lines N` prints the last N (local only).

Every `transcript` event of a `transcribe` job is appended to `transcripts.log` in the state directory, rotated at 8 MiB. A line has the job, its input, the source and the channel's centre. `zeta transcripts tail --lines N [--job ID]` prints the last N (local only).

Every event of every job on a source is appended to `events.log` in the state directory, rotated at 32 MiB. That is what the source's feed carries, whether or not a page or a `stream tail` is open. It covers every decoded frame, detection and transcript, a `watch`'s and an `identify`'s own events, and an `origin_lookup`'s `origin` answer; an `fft`'s rows stay out. A line has `t_ns`, `source`, `job`, `channel`, `center_hz`, `bandwidth_hz`, `start_ns`, `end_ns` and the event itself under `event`. `zeta events tail --lines N [--job ID] [--source ID] [--protocol NAME] [--replay]` prints the last N (local only), without a replay's `replay: true` lines unless `--job` names the replay, `--source replay` or `--replay` is given. So "what did ACARS hear overnight" is `zeta events tail --protocol acars --lines 500` after the fact, and the sites lit for a job are `zeta events tail --protocol origin --job ID`.

## Operations

### source_list

List the sources. Each source has these fields:

| Field | What it holds |
|---|---|
| `id`, `capabilities` | The source's id, and what it can do. `capabilities.sweep` is set when the source can sweep for itself: `min_hz`, `max_hz`, `bin_hz_min`, `rows_per_s_max` and `calibrated` (the levels in dBm). It is `null` for a source that cannot sweep for itself. |
| `current` | The band the source is tuned to now. |
| `holders` | The rigid lease holders' job ids. |
| `elastic` | The jobs that follow the capture window (see `job_start`). |
| `pin` | The band `source_pin` holds the source at; `null` for none. |
| `fault` | The source's unrecoverable failure; `null` when healthy. A healed fault stays until recovery has seen the jobs end, normally up to one poll after the worker's hello. A `job_start` in that hold is accepted: its job can fail, and is then relaunched under its id. |
| `bank` | The channel bank the capture window's channels share: `bin_hz`, `consumers`, and `dropped`, the input blocks it dropped because it could not keep up. `null` for none. |
| `gain` | The overall receive gain: `db` (`null` while automatic), `min_db`, `max_db`, `automatic` and `automatic_available`. `null` for a source without adjustable gain. |
| `input` | The receive input: `current` and `options`, each a `channel` and an `antenna`. `null` for a source with one input. |
| `stats` | The stream's counters since it opened; `null` for a source that keeps none. `measured_rate_hz` is the rate delivered over the last 10 s, `null` before any. `overflows` and `timeouts` count those events. `restarts` counts streams reopened because their samples ran ahead of the clock, or for an input change on another channel; an input change does not count toward the limit on restarts. `tune_gaps` counts the overflows the reader's own blocked tune caused, which are not in `overflows`. |
| `depth` | The sample depth in force on a link that carries more than one: `bits`, `lossless` and `max_bandwidth_hz`, one of `capabilities.depths`. `null` for a source with one depth. |
| `worker` | The child process the source runs in; `null` for a source that runs in the node. Its fields are below. |
| `ring` | The IQ history: `seconds` (its size), `held_s` (held now), `run_s` (the part in the newest run) and `gaps`. `null` before the first block. A `classify` or `iq_read` span older than the ring fails `too_old`, and one across a gap in the capture fails `gap`. |
| `position` | `{lat, lon, alt_m, from}` where the source knows where it is, else `null`. `from` is `status` when the source reported it, and `configured` when it came from `--source-position`. |
| `sweeps` | The scans the source sweeps for by its own means. They hold no band, and are never among `holders`. Always an array, empty when none. |

`worker` holds `pid`, `restarts` and `since_ns`, and these:
- `transport`: how its blocks reach the node: `path` (`shm` or `pipe`), `format` and `ring_bytes`. `null` while no worker runs, or from an older worker.
- `transport_dropped`: what the worker could not hand over. That is ring pieces (2 MiB) the node had not released, or whole blocks its own pump could not take (pipe queue full, broadcast lagging).
- `attachment`: where its device is attached, `usb:<bus>-<path>@<speed>`; `null` where it cannot tell.
- `link_measure`: the figures the latest hello measured (`max_bandwidth_hz`, `depths`), with the link speed they were measured at (`at_speed`). They are cached for the next start (see `source_measure`).
- `starting`: what a worker not yet live is doing: `what` (`measuring`), `detail`, `step` of `of`, and `eta_ms`, the most time left. `null` otherwise.

Jobs on a faulted source fail with `source ID: FAULT` as their reason. A successful tune (`source_ensure`, `job_start`) clears the fault. A channelised job's `job_context` holds `channel.path`: `bank` (with `bin_hz`), or `direct` (with `reason`, why not the bank).

JSON: `{"op":"source_list"}`

CLI: `zeta source list`

### source_ensure

Check a band against the source, and tune the source when no job holds it. It takes no lease. An unheld source is tuned directly, and a later `job_start` can retune it. A held source is not retuned without `widen`: the request either fits the current band (`Tuning`) or is a `Conflict`. It runs under the lease manager's per-source gate, so it never interleaves with a job's lease-and-tune. Elastic jobs do not hold the source: a tune relaunches them on the new capture window.

- source: string; an id from `source list`
- center_hz: integer (Hz)
- bandwidth_hz: integer (Hz)
- replace: array; ids from `job list` (strings), `[]` for none
- widen: boolean; `true` moves a held capture and restarts every job holding the source on it; `false` never retunes a held source

JSON: `{"op":"source_ensure","source":"<id>","center_hz":144800000,"bandwidth_hz":12500,"replace":[],"widen":false}`

CLI: `zeta source ensure --source <id> --center-hz 144800000 --bandwidth-hz 12500`

`replace` names job ids that hold the source and can be stopped to make room. They are stopped under the source's gate right before the request, so nothing can take the radio in between. A `conflict` lists the holders. Name them in `replace` only when the request names those jobs or the run allows it. Otherwise report the conflict and its holders: the operator decides.

The page's elastic job is never a holder. A stepped scan never makes a conflict, because it gives way and waits (see `scan` under `job_start`). So there is no need to name one.

`widen: true` moves a held source's capture window to the band, wider or shifted. It does so when every holder's band, and the pin's, still lie inside the new one. A `conflict` lists `widen the capture to <centre>/<width> Hz` when the radio could capture both the request and what it holds. The source is retuned, and every job holding it restarts on the new capture window under its id. Each stream has a short gap, and each decoder loses its state. An external decoder's process starts again, and a transcription or other attached job is relaunched on its input.

A widen is the operator's decision, as a stop is. Through `ask` the run must allow stops, else the call is refused as `not_allowed`: report the option, do not retry. A widened capture window lasts until the node restarts; the jobs then resume on their own capture window. `source_set_capture` makes the wide capture window the source's habit. On the CLI, `--widen`.

### source_pin

Pin the source at a band: a rigid lease held by no job. `source_list` shows it as `pin`, never among `holders`. It is granted like a rigid `job_start`. Inside the capture window other rigid jobs hold, it is leased without a tune. Elsewhere it tunes when only elastic jobs hold the source, and they are relaunched on the new capture window. Otherwise it is a `conflict`.

A pin replaces any pin the source had; a conflict keeps the old one. It is persisted in the state directory. On a restart it is restored before anything else, any job included. The result is the capture window.

- source: string; an id from `source list`
- center_hz: integer (Hz)
- bandwidth_hz: integer (Hz)
- replace: array; ids from `job list` (strings), `[]` for none

JSON: `{"op":"source_pin","source":"<id>","center_hz":144800000,"bandwidth_hz":12500,"replace":[]}`

CLI: `zeta source pin --source <id> --center-hz 144800000 --bandwidth-hz 12500`

A pin holds a lease but is not a job, so it is never one of the holders. `replace` cannot name it, and a `conflict` offers `unpin source <id> (source_unpin)`. A pin retunes the source to its band, and the page's spectrum follows. When a decoder holds the source inside that band, the pin joins the current capture window instead. Put `center_hz` between two channels of the grid you listen to, so the receiver's DC spike falls in a guard band. For example, the UHF CB plan's midpoint 476918750 Hz with 1000000 Hz holds all 80 channels.

### source_unpin

Release the source's pin (see `source_pin`). The source idles if nothing else holds it.

- source: string; an id from `source list`

JSON: `{"op":"source_unpin","source":"<id>"}`

CLI: `zeta source unpin --source <id>`

### source_measure

Drop the source's cached rate figures, and measure its link again. The worker is ended and respawned to probe each sample depth's clean rate, as at a first start. That takes about a minute or more, and the host is busy meanwhile. While it runs, the source is faulted `measuring the link again`, and `source_list` shows `worker.starting` with the probe's steps. The new worker's hello heals the source, and relaunches what failed. The result is `ok` once the respawn is under way.

The new figures govern tunes at once (`depth`). They show in `worker.link_measure` (`max_bandwidth_hz`, `depths`, `at_speed`), and are cached for the next start. `capabilities` is set once a run: the first hello of the run that differs from it replaces it, and later hellos leave it. So read `depth` and `worker.link_measure` for the figures in force.

A source with no worker (a recording, a KiwiSDR, another node) is refused: `source <id> has no worker`. A source that a rigid or time-shared job (a decoder, a scan) or a pin holds is a `conflict` naming them. Elastic jobs, such as the page's spectrum, never hold it: they fail with the fault, and are relaunched at the heal.

- source: string; an id from `source list`
- replace: array; ids from `job list` (strings), `[]` for none

JSON: `{"op":"source_measure","source":"<id>","replace":[]}`

CLI: `zeta source measure --source <id>`

This is link diagnostics: the page's "Run link diagnostics" on a source with a `worker`. The figures belong to the link's speed (`worker.attachment`, `usb:<bus>-<path>@<speed>`). A source measures again by itself only when its link speed changed, as when its USB link came back at another speed. So this is for a system that stutters after devices were added around the radio.

It is the operator's call: run it only when asked. Send `replace` only when the request names those jobs or the run allows it. Report each depth's rate against the one before.

### source_free

The sources that could take the band now. It takes no lease.
- `free` lists, in id order, every source that covers the band and is not busy. A source covers the band when its `tune_min_hz..=tune_max_hz` holds both edges of the band, and its `max_bandwidth_hz` holds the width. It is not busy when it has no rigid holder, no fault, and no pin unless the pin's band holds the whole band. A pin admits jobs inside it. Elastic jobs never make a source busy.
- `busy` lists every other source that covers the band, with why: `holders`, `elastic`, `pin` and `fault`, as `source_list` gives them.

A source that cannot cover the band is in neither list.

- center_hz: integer (Hz)
- bandwidth_hz: integer (Hz)

JSON: `{"op":"source_free","center_hz":144800000,"bandwidth_hz":12500}`

CLI: `zeta source free --center-hz 144800000 --bandwidth-hz 12500`

Ask which radio could take a band before you start a job on it. Then start the job on one of the `free` ids. The id order is no preference: the request's default radio and preference order (`## This request`) come first. A free source is a suggestion, not a reservation. Nothing is leased, and the next `job_start` can still conflict.

A source that a stepped scan holds is free, because the scan gives way. For a `scan`, a source whose `capabilities.sweep` holds the span can be used while a job holds it, whatever `source_free` says. A source on another node (`--source-node`) can look free here while that node runs its own jobs on it. That surfaces as a `conflict` on `job_start`.

### source_set_gain

Set the source's overall receive gain, live. The result is the gain after the change, which `source_list` shows as `gain`. The gain is persisted in the state directory, and re-applied when the node opens.

- source: string; an id from `source list`
- gain_db: number or null (dB)

JSON: `{"op":"source_set_gain","source":"<id>","gain_db":null}`

CLI: `zeta source gain --source <id> --db 40`

`gain_db` is in dB, within `source list`'s `gain.min_db..=max_db`. `null` turns on the driver's automatic gain, where `gain.automatic_available` is set. The persisted gain wins over `gain=` in the device args. A source without adjustable gain (a recording, a KiwiSDR, another node) answers `source has no adjustable gain`. On the CLI, `--auto` passes `null`.

### source_set_input

Set which receive channel and antenna port the source listens on, live: one of `source_list`'s `input.options`. `input` is `null` for a source with no choice. Every job on the source hears the new input after a short gap; none is restarted. The input is persisted, and re-applied when the node opens.

- source: string; an id from `source list`
- channel: integer
- antenna: string

JSON: `{"op":"source_set_input","source":"<id>","channel":0,"antenna":"<id>"}`

CLI: `zeta source input --source <id> --channel 1 --antenna RX2`

Use it when a signal is expected and absent on a radio with a second input, or when the operator names a port. Note the input before you change it. Set it back when the signal does not appear: the change stays, and every job on the radio hears it.

### source_fit

Narrow a held source's capture window to the jobs holding it. The source is retuned to its narrowest rate that holds the band bounding every holder and its pin. Each holder restarts on that capture window under its id, as after a `source_ensure` with `widen`. Every stream has the same short gap, and each decoder loses its state.

It is the way back from a widened capture window, and less work for the host. When the source already runs at that capture window, nothing restarts. A source nothing holds is refused. A source under a scan that does not give way is a `conflict`. The result is the capture window.

- source: string; an id from `source list`

JSON: `{"op":"source_fit","source":"<id>"}`

CLI: `zeta source fit --source <id>`

Use it when the wide view is no longer wanted, and the host should work less. Restarting the holders is the operator's decision. Through `ask` the run must allow stops, else the call is refused as `not_allowed`: report that, do not retry.

### source_set_capture

Set how the source's capture window is chosen when a rigid job, or a set, tunes the free source.
- `fit`, the default, takes the narrowest rate that holds the job's or the set's bounding band. It costs the least CPU and memory.
- `widest` takes the source's whole `max_bandwidth_hz` about the same centre. The page can then zoom out to the radio's full instantaneous width beside the running jobs. A later job megahertz away, and a wider view, fit beside it without a retune or a restart. The source then runs at its full rate all the time. That costs CPU (the channel bank) and memory (the IQ history) in proportion.

It never moves a capture window that jobs hold; `source_ensure` with `widen` does that. It applies from the next tune of the free source for a job, a restart's resume included. So stop and start the set, or restart the node. An elastic job, a pin, `source_ensure` and a scan's steps tune to their own band, whatever it says. It is persisted in the state directory, and `source_list` shows it as `capture_policy`.

- source: string; an id from `source list`
- policy: string (CapturePolicy: fit|widest)

JSON: `{"op":"source_set_capture","source":"<id>","policy":"fit"}`

CLI: `zeta source capture --source <id> --policy fit`

For the wide view, send `policy: widest`; on the CLI, `--policy widest`.

### job_start

- kind: string (JobKind: passthrough|spectrum|fm_demod|wfm_demod|am_demod|ssb_demod|aprs_decode|pocsag_decode|rds_decode|acars_decode|adsb_decode|measure|scan|identify|choose|watch|transcribe|mix|capture|packets|service|ais_decode|apt_decode|ble_decode|dfm_decode|dmr_decode|dsc_decode|dvbs_decode|dvbs_ip_decode|dvbt_decode|flex_decode|gsmr_decode|hfdl_decode|ism_decode|lorawan_decode|lrpt_decode|lte_decode|m17_decode|m20_decode|meters_decode|morse_decode|p25_decode|remote_id_decode|rs41_decode|sstv_decode|sstv_fm_decode|tetra_decode|thread_decode|vdl2_decode|video_decode|wefax_decode|wifi_decode|wisun_decode|zigbee_decode|zwave_decode; the built-in kinds and the embedded mode rows, a node's own `schema` adds its operator rows)
- source: string; an id from `source list`
- center_hz: integer (Hz)
- bandwidth_hz: integer (Hz)
- deviation_hz: integer or null (Hz)
- sideband: string or null
- dwell_ms: integer or null; `scan` only, in ms (1-5000)
- average: integer or null; `scan` only, sweeps averaged (1-64)
- bits: integer or null; `scan` only, bits per sample: one of `capabilities.depths[].bits` in `source list`
- method: string or null; `scan` only, `stepped` or `source`; `null` lets the node choose
- bin_hz: integer or null (Hz); `scan` only, the bin width in Hz asked of a source that sweeps for itself (1-1000000)
- audio_policy: string or null; a mode whose row lists `voices` only: `first_active`, `follow` or `all`; `null` is `first_active`
- speech_level: string or null; a mode whose row has vocoder speech only (`modes_list`'s `speech_level` is not `null`): `auto` or `off`; `null` is the row's default
- dwell_scale: integer or null; `identify` only: each tried row's dwell times this (1-6); `null` is 1
- elastic: boolean
- replace: array; ids from `job list` (strings), `[]` for none
- handler: string or null; a mode row's kind only: a handler id of the mode (`modes list`'s `handlers[].id`); `null` for the handler policy's choice
- needs: array; a mode row's kind only: the stream kinds the job must output, among `event`, `packet`, `audio` and `artefact`. `[]` unless the request asks for packets, audio or artefacts. `["packet"]` for a job to capture. A caller who wants the pictures or files a program row stores asks for `["artefact"]`
- options: object or null; a program row's kind only: the row's or chosen handler's `options`, each with its default; `{}` leaves each at its default
- beside: string or null; a running job of a mode row (`job_list`), to start a sibling on its band by another `handler` (required). `kind`, `source`, `center_hz` and `bandwidth_hz` must equal that job's; `null` for an ordinary start
- choose: object or null; `choose` only: `{up_to, surface, start, transient}`; `null` for any other kind, and for a `choose` asking its surface's default

JSON: `{"op":"job_start","kind":"passthrough","source":"<id>","center_hz":144800000,"bandwidth_hz":12500,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"speech_level":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":[],"options":null,"beside":null,"choose":null}`

CLI: `zeta job start --kind passthrough --source <id> --center-hz 144800000 --bandwidth-hz 12500`

#### Voice demodulators

- `fm_demod` is narrowband FM voice.
- `wfm_demod` is wideband broadcast FM: 50 us de-emphasis and 15 kHz audio. Give it a band of about 200000 Hz.
- `am_demod` is AM voice: an envelope detector, 5 kHz audio and a slow AGC. Give it a band of about 10000 Hz.
- `ssb_demod` is SSB voice: 2800 Hz audio and a slow AGC. `center_hz` is the suppressed-carrier (dial) frequency, not the middle of the voice band. The band must cover both sides of it: give it about 6000 Hz.

All four output 48 kHz audio, mono unless a `wfm_demod` has `stereo: true`. An audio frame's payload is `{"sample_rate_hz", "channels", "samples": N, "peak"}`. `channels` is 1 here, and 2 for a stereo `wfm_demod`; a frame without `channels` means 1. The samples are interleaved, and `samples` is the per-channel count. An attached `transcribe` downmixes a stereo stream. A `mix` skips it, and lists it in `job_context.mix.skipped`.

`wfm_demod` is mono by default. `stereo: true` on its `wfm_demod` node makes its audio two channels, L and R, for the whole run. Set it with `graph put`; it is kept through a retune. The channels carry decoded L and R while the 19 kHz pilot is present and strong. Otherwise both carry the mono L+R, as receivers fall back. Stereo needs about 20 dB more signal than mono for the same audio SNR.

`job_context.wfm` holds these, noted when `stereo` switches and every 5 s:
- `pilot_db`: the locked pilot's power against the multiplex's. Over -30 dB the pilot is present; under -36 it is gone. A clean station reads -24 or more.
- `pilot_snr_db`: the pilot's power against the noise beside it. It falls dB for dB as the station weakens. Stereo needs it over 35 dB, and drops to mono under 30.
- `stereo`: true while L and R are decoded.

The two figures are `null` when the band is too narrow to carry stereo. A run without `stereo` clears the record (`wfm: null`). Read them together. `stereo: false` with a low `pilot_db` means no pilot: a mono station, or nothing received. With `pilot_db` over -30 and a low `pilot_snr_db`, the pilot is too weak for clean stereo. The job then plays mono until the signal improves.

`fm_demod` shapes its audio as a voice receiver does: a 3.4 kHz low-pass and a 530 us de-emphasis after the discriminator. They are `audio_lowpass_hz` and `deemphasis_us` on its node; `null` gives the flat audio a decoder wants.

Every voice demodulator (`fm_demod`, `am_demod`, `ssb_demod`) takes `denoise: true` on its node, to run RNNoise on its audio output. It is off by default, and for speech only. It adds one 10 ms frame of delay, which the frames' spans account for. Set it with `graph put`; it is kept through a retune. A `transcribe` attached to such a job skips its own `denoise` stage.

#### Squelch

`fm_demod` and `am_demod` carry an automatic squelch. It opens 6 dB over the channel's tracked noise floor, and closes after 300 ms under it. The floor is never taken above -40 dBFS: with no fixed threshold, `floor_db` reads at most -40. While the squelch is closed, the job publishes no audio. An attached transcriber idles, and `--then-tail` tails the audio, so an idle channel's tail is empty. The first block and each change publish a `squelch` event (`open`, `power_db`, `floor_db`) on the job's event stream.

Set it in the demod node's params, with `graph get` and `graph put`. `squelch_db` is an absolute threshold in dBFS, -120..=0; `null`, the default, is the automatic one. A value outside the range fails the job with `squelch_db <v> out of range -120..=0`. `squelch: false` turns the squelch off. `aprs_decode`'s demodulator runs with the squelch off.

`fm_demod` on a channel of a plan (`channel_plans`) carries an adjacent-channel guard. Its squelch stays closed while a channel `guard_hz` away is more than `guard_db` (12) dB stronger. So a transmission on ch20 does not open ch59 or ch60. The `squelch` event carries `adjacent_db` and `guarded`. Once guarded, the gate stays held until the neighbour falls 2 dB under `guard_db`. `graph put` with `guard_hz: null` on the demod node turns the guard off.

The job's `job_context` keeps the last `squelch` event under `squelch`, so a client that subscribes after the gate changed reads it there. A run with the squelch off removes it.

#### Deviation and sideband

`deviation_hz` is the FM peak deviation for `fm_demod` and `wfm_demod`, 100-75000 Hz. Every other kind takes `null`. `null` means the kind's default:
- 5000 Hz for `fm_demod`, right for standard voice FM. Use 2500 for narrow 12.5 kHz channels. A channel plan that carries a `deviation_hz` (`channel_plans`; UHF CB 2500) gives `plan_start`'s `fm_demod` that one when you pass `null`.
- 75000 Hz for `wfm_demod`, right for broadcast FM.

`sideband` is `usb` or `lsb` for `ssb_demod`; `null` means `usb`. A program row whose chosen handler demodulates `ssb` takes one too; `null` means the handler's own. The amateur convention is `lsb` below 10 MHz, and `usb` above. Every other kind takes `null`. On the CLI, omit `--deviation-hz` and `--sideband` for `null`.

#### Decoders

- `pocsag_decode` decodes POCSAG pagers from a 12.5 kHz FM channel; 512, 1200 and 2400 baud are detected automatically. It gives one event per message: `address`, `function`, `kind`, `text`.
- `flex_decode` runs multimon-ng on the node's host over a 25 000 Hz channel at the measured centre. It gives one event per page, like POCSAG. Its events carry `access: 'restricted'`.
- `rds_decode` reads the RDS data of a broadcast FM station: give it the same 200000 Hz band as `wfm_demod`. Its events carry `pi`, `ps` (station name) and `rt` (radio text) as they complete. The first event takes a few seconds.
- `adsb_decode` decodes Mode S / ADS-B at 1090000000 Hz with `bandwidth_hz` 2400000, by running dump1090 on the node's host. Anything under 2000000 is refused. It gives one event per decoded message: `icao`, `callsign`, `altitude_ft`, `lat`, `lon`, `ground_speed_kt`, `track_deg`. Position and identity arrive in separate messages.
- `acars_decode` decodes ACARS (VHF, AM, 2400 baud MSK) from a 10000 Hz channel. The channels are 131550000 Hz (worldwide primary), 131725000 / 131825000 (Europe), 130025000 / 130450000 / 131125000 (North America) and 131450000 (Asia). It gives one event per CRC-clean block: `reg`, `flight`, `label`, `text`, and `downlink`, true for a downlink. A downlink whose text is a position report (labels H1, 80, 16, 3L, QQ) also carries `lat`, `lon`, sometimes `alt_ft`, and `position`.
- `vdl2_decode` decodes VDL Mode 2 (VHF data link, D8PSK) from a 25000 Hz channel, by running dumpvdl2 on the node's host. The channel is 136975000 Hz worldwide, and 136725000 / 136775000 / 136825000 / 136875000 in Europe. It gives one event per AVLC frame, keyed on the ICAO address `icao`; `addr_type` tells an aircraft from a ground station. Events carry the ACARS fields (`reg`, `flight`, `label`, `text`), and a `position` on ADS-C reports. Pin the radio first beside the ACARS jobs: `source_pin`, then `plan_start`, then the job. Otherwise it is a `conflict` naming them.
- `hfdl_decode` decodes HFDL (HF data link) on an HF source such as a KiwiSDR, by running dumphfdl on the node's host. `center_hz` is the listed dial frequency from the operator's frequency list (dumphfdl's `etc/systable.conf` upstream), not a raster. `bandwidth_hz` is 6000, and the signal is 1440 Hz above the dial. A ground-station squitter within 40 s proves the channel.
- `ais_decode` hears one AIS channel (A or B), and emits one event per message, with vessels as subjects by MMSI. `plan_start ais_vhf` runs both.
- `rs41_decode` decodes a Vaisala RS41 radiosonde anywhere in 400050000-406000000 Hz, by running the rs1729 decoder on the node's host over NBFM audio. `dfm_decode` and `m20_decode` decode a Graw DFM and a Meteomodem M20 alike. Start it on the sonde's measured centre with `bandwidth_hz` 12500, one sonde per job. Its frequency varies by flight, so never use a raster. Each event carries `id`, `position`, and the frame's GPS time as `t_ns`.
- `m17_decode` decodes M17 digital voice (4FSK 4800 baud) on any 2 m or 70 cm channel, at the measured centre. Its band is 12 500 Hz. Its audio is ordinary job audio: play it, or `job_attach` transcribe. Its events name the stream's callsigns. It needs `c2dec` (package codec2) on the node's host.

When the host has no dump1090, the node's startup handler report names it: `zeta: handlers: dump1090: missing (apt install dump1090-fa; <url>) — modes: adsb_decode`. The one command comes from the row's `install` entries, chosen by the package managers on the host's `PATH`. The order is `apt`, `dnf`, `brew`, `snap`, `flatpak`, and a row's `script` comes first. `modes_list` then shows `adsb_decode` `unavailable`, with that line as its `reason`. `job_start` fails with `mode adsb_decode is unavailable: <reason>`.

`kind` also takes the id of any ready mode row (`modes_list`), an operator's own rows included. Any other id fails with an `unknown` error: `field: "kind"`, with `known` the built-in kinds and every row id. A row that is not ready fails with `mode <id> is <state>: <reason>`.

#### Scans

`scan` sweeps a span wider than one capture window. The node steps the source across it in captures of its whole `max_bandwidth_hz`. Each step advances by the capture's usable part, `usable_fraction` in the source's capabilities:
- 0.9 on a SoapySDR device; `usable=F` in its args changes it;
- a `--source-node` takes its remote's;
- 1.0 on the other kinds.

Each step takes `dwell_ms` of samples: 20 ms unless `job_start` asks otherwise, 1-5000. The dwell is at least four FFT frames, and never more than the source's ring holds. `scan.dwell_ms` in its context is the dwell in force, and `scan.dwell_ms_asked` the one asked when they differ. The scan emits `spectrum` rows whose `center_hz` is that step's (frame `channel` `scan/<step index>`), wrapping until stopped.

With `average` N (1-64, default 1), each row is the mean power of its step's last N sweeps of the same grid. An even step averages with the even sweeps of its centre. N is lowered to what an eighth of the node's ring budget holds for every step's rows. Then `scan.average` is the one in force, and `scan.average_asked` the one asked. Every row carries `sweeps`, how many it averages so far: 1 without averaging. The averages start over when the scan restarts or its grid changes.

The look is the operator's choice:
- Many quick looks averaged (20 ms × 16) lower the noise ripple as one 320 ms dwell does, while each step is still revisited every sweep.
- A long look (250 ms × 1) sees a faint steady signal in one dwell.
- The default (20 ms × 1) is the fastest sweep.

`bits` is one of the source's `capabilities.depths[].bits`; `null`, the default, is the source's own `depth`. With it, the scan holds the source's link at that sample depth for its run, and steps at that depth's `max_bandwidth_hz`. It puts the source's own depth back before anything else is granted the source. `scan.bits` and every row's `bits` say the depth in force, on a source with depths. A `bits` the source does not carry is refused, naming its depths.

Such a scan does not give way (below). A lossy depth (8 bits on a B210) sweeps faster. But a weak signal beside a strong one in the same capture window is lost in its quantisation noise. So it is for a coarse survey of occupancy, never for faint signals, and never the default.

Alternate sweeps shift the step grid down by a quarter of the stride, `step_hz`; the odd sweep has at most one more step. So a step's centre and edges in one sweep fall a quarter of the way into a row of the next. Every frequency is then seen clean in one of two sweeps, whatever edge mask is under `(1 - u) / 2 + u / 8` for the usable fraction `u`. That bound is 0.1625 at 0.9, and 0.125 at 1.0. `scan.alternate` in the job context gives `shift_hz` and `steps_shifted`; it is `null` for a one-step span.

A scan on a local hardware receiver masks each row's centre notch (`notch_hz`, 50000 Hz). Every scan masks each row's outer edges that the usable fraction leaves unused: `edge_mask`, `(1 - usable_fraction) / 2` of the bins each side. That is 0.05 on a SoapySDR device, and none where the whole capture is usable. The mask is never less, whatever `edge_mask` its stored node says. A row with masked bins carries `masked: [[lo, hi], ...]`: bin index ranges, `lo` inclusive, `hi` exclusive. Those bins are no data, not low power; their `q` is still present.

`scan.mask` reports the values in force. A step narrower than four notches gets no notch. A span no wider than one capture's usable part is one step. It asks for the span divided by the usable fraction, so the unused edges it masks lie outside the span. It does not alternate, and masks no more than those edges, since nothing could fill a wider mask in.

To change the masks, `graph get`, edit the `fft` node's `notch_hz`/`edge_mask`, and `graph put`. Keep `edge_mask` under that bound, 0.1625 on a SoapySDR device, or the two grids' masks overlap. Of the scan's stored `fft` node, only `notch_hz`, `edge_mask`, `dwell_ms`, `average` and `bits` are read. `graph put` changes the look as it changes the mask, and the scan restarts. The node's `size`, `window` and `rows_per_s` are information only: the scan derives them per step. A `graph put` whose graph has no `fft` node is not refused: it is re-expanded with the default mask on the next launch.

A stepped scan time-shares the radio, but never blocks anything: it is secondary, and gives way. While it steps, `source_list` lists it among `holders`, and shows the step it is on as `current`. Any other request on the source is granted as if the scan were not there. That is a rigid or elastic `job_start`, `source_ensure`, `source_pin`, `job_retune`, `plan_start`, `set_start`, `source_measure` or another stepped scan. The scan then stops tuning and waits, and no job is stopped. It stays `running`, `timing` keeps its last figures, and `source_list` lists it under `scans_waiting`, not `holders`.

`job_context.scan.waiting` says who holds the source: `source <id> is held by <kind> <id>, ...`, or `pin` for a pin. It is `null` while the scan steps.

The scan takes the source back by itself, starting a new sweep, once no rigid job, no pin and no other scan holds it. It then stops the source's elastic jobs, as its start does. So an elastic job started beside a running scan is granted, and ends at once. A stepped scan started on a source that a rigid job or a pin holds returns its id, and waits the same way. With `replace` naming the holders, it stops them and steps at once.

To decode where a scan runs, start the decoder: never stop or `replace` the scan for it. The exception is a scan whose `bits` is a lossy depth, or another depth than the one in force. It changes the samples every holder gets, so it is still the source's sole holder. On a held source it is refused as a `conflict` naming the holders, and a job started beside it is a `conflict` naming it. A source that sweeps for itself is the other exception (below).

A stepped scan's `job_context` holds these keys:

| Key | What it holds |
|---|---|
| `scan.steps` | How many captures one sweep takes. |
| `scan.step_hz` | The stride. |
| `scan.rate_hz` | Each capture's width. `step_hz` and `rate_hz` are rewritten at a sweep's start when the source's capture window, usable fraction or depth changed: a rate cap measured after the scan started, or a scan's `bits` taking another depth's width. |
| `scan.dwell_ms`, `scan.average`, `scan.bits`, `scan.alternate`, `scan.mask` | As above. |
| `scan.timing` | The cost of the pace, rewritten about once a second (below). |

Report step counts from it, never from guesswork. `scan.timing` holds these:
- `sweep_ms`: the last whole sweep;
- `step_ms`: the median step;
- `tune_ms`: `median` and `max`;
- `slow_tunes`: tunes over ten times the median, such as the AD9361's calibrating tunes on a B210;
- `skipped`: steps whose samples did not arrive. `slow_tunes` and `skipped` count since the last write.
- `fft_wait_ms`: the time the loop waited on the FFT;
- `hz_per_s`: the span over the sweep;
- `at_ns`.

Report how long a sweep takes from `scan.timing.sweep_ms`, never from step counts or the dwell. The radio sets the pace. A step is its tune and the dwell's samples, with the FFT running beside the next tune. The step is the source's whole capture window, not a fixed width. A scan started before the source's rate cap was measured sweeps at the asserted width until the cap arrives.

A source delivers only settled samples after a tune: the first block of a new centre is taken after the radio settled. So a step's first row is as good as its later ones. A `--source-node` source takes its far node's settling, and a KiwiSDR drops the frames still in flight at the old frequency.

A source whose `capabilities.sweep` holds the span sweeps for a `scan` itself; a KiwiSDR's waterfall is the first. `capabilities.sweep` (`source_list`) is `null` for a source that cannot sweep for itself. Else it holds `min_hz`, `max_hz`, `bin_hz_min`, `rows_per_s_max` and `calibrated`. Such a scan has `context.scan.method` `source`. It takes no lease and no IQ, and leaves the source's capture window and its holders alone. It runs beside any demodulator on the source, and is listed under `sweeps` in `source_list`, never under `holders`.

`method` `stepped` forces the stepped scan; `source` never steps; `null` lets the node choose. `bin_hz` asks the source for that bin width, and the source picks its zoom and step count from it. The default is the coarser of 6000 Hz and the source's `bin_hz_min`. `dwell_ms` and `average` apply to the source's rows as they do to a stepped scan.

`bits` beside `method: source` or beside `bin_hz` is refused: `bits applies to a stepped scan`. A non-empty `replace` beside `method: source` is refused too: `replace applies to a stepped scan`. `replace` on a scan is honoured only if the scan has to step: a scan the source sweeps for itself stops nothing. If a refusal makes the scan step, the named jobs are stopped before it takes the radio. Pass `replace` only when the request names those holders or the run allows it; a `conflict` naming them is not enough.

A `source` scan has these `context.scan` keys: `method`, `steps`, `step_hz`, `bin_hz`, `dwell_ms` (`dwell_ms_asked`), `average` (`average_asked`), `alternate`, `mask`, `calibrated`, `waiting` and `timing`. Its `timing` has the stepped scan's keys without tune time, and `rows_per_s`. That is the rows a second since the last write, the figure to read for a one-view sweep. It is rewritten at most once a second, re-aims included. While the scan is `waiting`, it holds only `method`, `mask`, `calibrated` and `waiting`. The plan's keys arrive when the source grants the sweep, and `timing` after its first sweep.

A `source` scan has no `rate_hz` and no `bits`. The source masks its own rows: the first pixels of each view are masked as `masked`. Its rows carry `calibrated`. True means absolute dBm at the antenna, which a local radio's rows are not: never compare levels across the two.

A sweep the source refuses at a first start makes the scan step instead, and `context.scan.fallback` says why. When the source's IQ channel is held, that is the usual `conflict` carrying the source's reason, as the stepped scan cannot have the radio. A refusal while another scan already sweeps the source is the start's error instead, naming that scan. A KiwiSDR has one waterfall connection, so the page's own scan of its tab holds it. Re-aim that scan with `job_retune`, or ask `method: stepped` to step the source's IQ channel.

A scan that ran as `source` never falls back when it is restarted, by a node restart, a `graph_put` or a look change. If the source refuses then, the scan stays up with `context.scan.waiting` set to the reason. It asks again after 1, 2, 4, 8 and 16 s, then every 16 s, and clears `waiting` when granted. A source's sweep start is bounded at 5 s; `sweep start timed out` reads as a refusal.

On a KiwiSDR, a sweep takes one more user slot while it runs (its waterfall socket), and none otherwise. It paints the whole band about once a second at the default. A second scan on one KiwiSDR runs stepped, or is a `conflict` (one waterfall connection). A `--source-node` source does not forward a far source's sweep, so a scan on it steps. Run the same version on both ends of a `--source-node` pair, and upgrade them together.

#### Identify

`identify` is the thorough answer to "what is this?": start it like a decoder, `job_start` with `kind: identify` on the box's centre and band. It holds a rigid lease on that band, and measures it for 1000 ms (layer 1). It scores every mode row against the band. It tries each row that fits and that can be proved in a trial, one at a time. Each trial is an ordinary child job on the same band, in score order. `job_list` shows the child, and `source_list.holders` shows both while it runs.

Each try lasts the row's `identify.dwell_ms`. That is 5000 ms for APRS, POCSAG and the sonde rows, and 10000 for RDS and ACARS. It is 15000 for ADS-B and VDL2, and 40000 for HFDL. Each row it considers publishes one `candidate` event on its event stream: `mode`, `score`, `outcome`, `evidence`, `summary` (`<mode>: <outcome>`) and `job`. `job` is the child's id, `null` when none ran. `outcome` is `proved`, `no_frame`, `skipped_band` (a row wider than the band) or `unavailable` (a row whose program is missing, or whose job would not start).

A proof ends the job `stopped` with `job_context.identify` = `{"verdict": {"mode", "label", "summary", "evidence", "job"}, "attempts": n}`. It leaves that mode's job running under the id in `verdict.job`, already decoding: stop it with `job_stop` when done. A list exhausted with no proof ends the job `stopped`, with `verdict` `{"mode": null, "label": <layer-1 name>, "features": <the layer-1 record>}`. Report that as unknown, with those measured features.

Either way the verdict is also the stream's last event: one `verdict`, with `mode`, `label`, `center_hz` (the measured centre), `job`, `allocations` and `summary`. The summary reads `<label> at <MHz>: <the decoder's summary>`. For an unknown it reads `unknown at <MHz>: <label> <features>; register says ...`, as a watch's `unknown` reads.

Both verdicts and that event also carry `register`: the register's whole answer for the measured band, asked once per run. It is `null` when no provider describes the band, as without `--knowledge-acma`. `allocations` and `origins` are read from the same answer. With one, an unknown's summary ends with the register verdict's `summary`, in place of `register says ...`.

`register` holds these fields:

| Field | What it holds |
|---|---|
| `provider`, `region` | The provider that answered, and the region. |
| `status` | `state` `ok`; `partial`, with the queries that failed in `failed`; or `unreachable`, with its `reason`. |
| `as_of` | The register's data date: quote it. |
| `plan` | The band plan segments and their services. |
| `candidates` | The candidates in rank order (below). |
| `area_candidates` | Area-wide licences. |
| `matched`, `truncated` | How many assignments matched, before the cap, and whether the list was cut to it. |
| `assumptions` | The assumptions the estimate used. |
| `verdict` | The node's reading of the answer against the measurement (below). |

Each candidate holds:
- a `device`, its `site`, `licence` and `holder`;
- the `geometry` from where it was heard: `distance_km`, `bearing_deg` and `horizon_km`;
- the `expected` reception: path `mode`, `level_dbm`, `in_range` (`yes`, `no` or `possible`) and the `unknown` inputs;
- `related` channels, for the top three;
- `network_sites`: how many of the answer's sites send the same thing on the frequency. Over 1 is a same-frequency network, whose sites the register cannot tell apart. Name the count and the site's `polarisation`, instead of naming one site as the source.

The verdict's `kind` is one of these:

| `kind` | Meaning |
|---|---|
| `agrees` | A candidate in range fits the measured width and modulation. |
| `disagrees` | Candidates are in range, and none fits. The summary names what is licensed and what was measured. In an `identify` verdict whose decoder proved, the comparison is with what was decoded instead: the row's `modulation`, and the width the proving event names as `bandwidth_hz` when it has one. The first-layer measurement has no label for many signals, and under-reads a wide flat one. |
| `unlicensed` | No candidate is in range. The summary gives the band's primary services, and how many area-wide licences cover it. |
| `unknown` | The register could not be asked. Nothing is known, which is not the same as nothing licensed. |

The verdict's `weak` is true when range cannot be bounded: a skywave band, or no position to measure from. Its `summary` is one plain line.

An `expected` level is the register's estimate from its records and the `assumptions`, never a measurement: say "expected about -95 dBm". The node measures only a signal-to-noise ratio, so the verdict does not compare levels. A row's `power_w` is the transmitter's power, and `eirp_w` its radiated power. Each is `null` when the register holds none. A broadcast licence holds only the EIRP: say "50 kW EIRP", never "0 W". `knowledge_lookup` and `origin_lookup` rows carry both, with `expected_level_dbm`; sites that tie on score are ordered by it, strongest first.

Stopping an `identify` job stops the child it is trying. A source that faults fails it, with the fault as its reason.

`dwell_scale` (`identify` only, 1-6, `null` is 1) multiplies each tried row's `identify.dwell_ms`. It is for a signal whose frames come only now and then: a weak sonde gives one in tens of seconds. No row then waits over 60 s unless its own dwell is longer. The run takes as many times longer for every row it tries. A `watch` passes 1, 3 and 6 on its first, second and later tries of one signal. It identifies one signal at a time, and starts nothing else meanwhile, so a long retry holds back every other new signal until it ends.

With `--then-tail`, an `identify` that ends with a verdict during the tail is a success. The candidates are printed. The proved job (`verdict.job`) is stopped, or left running with `--keep` (`{"stopped": false}`).

#### Watch

`watch` keeps an eye on a band, and decodes what appears in it. Start it with `job_start` and `kind: watch` on the band: 400-406 MHz is `center_hz: 403025000`, `bandwidth_hz: 5950000`. Put the centre off any channel of interest: the receiver's DC spike sits there. The field craft describes the rest:
- "Decoding every channel of a band": `modes` on its `detect` node, to decode every channel of the span. Then `max_decoders`, `hold_ms`, `cooldown_ms`, `confirm_ms`, `seed_known`, and a `lost` event's `why`. That is one of `gone and silent`, `not seen again`, `unproven` and `relaunch failed`.
- "A watch that chooses each signal's job": `on_signal: choose`, `attach` (`transcribe` and the rows that ride with a demodulator) and `probation`. Such a watch starts the node's choice for each signal, held on probation while its own `choose` settles.

The watch holds a rigid lease on the band like `identify`, and runs `fft → detect` over the capture window. `detect` publishes a `signal` event for each run of bins that persists: `state` (`new` or `gone`), `center_hz`, `bandwidth_hz`, `snr_db`, `first_ns` and `last_ns`. At most 10 `signal` events go out a second, and the rest are delayed. Each new signal that no other job's band overlaps gets an `identify` run on its measured centre. The runs go one at a time, best-scoring first. Each is on the band the best-scoring fitting row expects (12500 Hz for the sondes).

A proof leaves the decoder running. With `decode_on: capture`, the default, it runs inside the watch's capture window, so one radio does both. With `decode_on: free` it runs on a free source other than the watch's (`source_free`), the ids in `prefer` first. When no source takes it, it runs back in the capture window.

`on_unknown: capture` (with `capture: {bursts, window_ms, pre_ms, post_ms, timeout_ms}`) captures an unknown signal's bursts once per run, as a `capture` child. It publishes `capturing` and `captured`, and `job_context.watch.signals[].captures` lists the captures. A signal no row proves is identified again after 60000 ms while it persists, at most 3 times. A decoder whose signal is `gone`, and that has sent no event for 120000 ms, is stopped (a landed sonde).

The watch's own events, `protocol: watch`, go on the same event stream. Each has a `state`, a `summary` and `t_ns`. The states:
- `identifying`: `signal`, and `job`, the identify run.
- `decoding`: `mode`, `job`, `source`, and `placed` (`capture` or `free`). The `summary` says why it fell back to the capture window.
- `unknown`: `features`, the layer-1 record. Report it as unknown, with them.
- `choosing`: `signal`, `job` (the watch's own `choose`), `source` and `rows`. With `on_signal: choose`, this is a signal the choice cannot tell, whose `could_prove` rows that `choose` tries. Nothing is kept meanwhile.
- `lost`.
- `released`: `job`, a decoder the operator restarted under `on_restart: release` (or a job attached to it). `riders` lists the jobs attached to a released decoder, which went with it. They are the operator's now.
- `ended`: `job` and `why`, a decoder the watch ended while it did not run.

`job_context.watch` holds these:
- `signals`, each with `tries`, `next_retry_ns` and `handled`;
- `decoding`: `mode`, `job`, `source`, `signal`, `since_ns` and `placed`. With `on_signal: choose` it also has `attached`, a list of job ids, absent when none.
- `choosing`: the signals its `choose` children try with nothing kept, each holding a decoder slot;
- `current`: the identify run in progress, else `null`;
- `ended`: the decoders the watch ended while they did not run, each `{job, why, t_ns}`, the newest 32. Their records leave the job list, so this is their trace.

`detect` also honours a row's `masked` ranges: those bins take no part in a run. It keeps to the watch's own band. In a wider capture window (a pin, a shared one) the bins outside it take no part either. So a narrow watch announces only signals inside its box.

Tune it with `graph get`, an edit of the `detect` node's params, and `graph put`:

| Param | Default and meaning |
|---|---|
| `threshold_db` | 6, over the row's median bin. |
| `energy_db` | 30: the least sum over a run's bins of dB over that median. |
| `persist_ms` | 3000. A signal also needs 3 sighting rows before `new`. |
| `width_hz` | `[4000, 30000]`. |
| `dc_mask_hz` | 25000. |
| `edge_mask` | 0.05. |
| `spurs_hz` | `[]`. |
| `gone_ms` | 30000. |
| `decode_on`, `prefer`, `sink`, `sondehub`, `capture` | The policy. |
| `on_unknown` | `report`, the default, or `capture`. |
| `on_restart` | What a `job_restart` of a decoder the watch lists does: `release`, the default, `keep` or `refuse`. |

`sink` (`{kind, params}`, or a list of them) appends a node of stage `kind` with `params` to every decoder the watch keeps, fed by its events. `kind` is a stage with one `event` input and no outputs: `sink_sondehub` today. The schema's `stages` lists every stage's inputs and outputs. Each sink is its own node: its id is the kind, then `<kind>_1` and on for more of one kind. Without a sink, nothing leaves the node.

`sondehub` (`{callsign, lat, lon, alt_m, batch_ms, url}`) is shorthand for `sink: {kind: sink_sondehub, params: <it>}`; giving both is refused. Its last two fields are optional: 5000 ms, and SondeHub's telemetry endpoint. Each sink is checked like the detect params. A bad one is refused at `job_start` and `graph put`, before anything starts or restarts. The refusal names `sink.kind` (not a registered stage, or not a sink) or `sink.params.<field>`. In a list it reads `sink[<i>].`; the `sondehub` shorthand's errors read `sink.params.<field>` too.

If the sinks cannot be added to a kept decoder, it runs without them; they restart and fall back as one set. The `decoding` event's `summary` then says `sink refused: <why>`, and its `decoding` entry carries `sink_error`. A decoder that cannot be relaunched at all is `lost`.

`sink_sondehub` can be put on any sonde job with `graph put`, with an `event` edge from the decoder's event node. It sends the `rs41`, `dfm` and `m20` events that carry a `position` (with a numeric altitude), a `datetime` and a `frame` to SondeHub. It sends them in a `PUT` every `batch_ms`, and sends what it holds when the job stops or restarts. `job_context.sondehub` holds `sent`, `failed` and `last_error`. A failed batch is counted and dropped, not retried.

The identify runs and their trial jobs are the watch's: `owner` is its id in `job_list`, and they leave no history. The decoders it keeps are ordinary jobs. `job_stop` on the watch stops its identify run and every decoder it keeps, and so does a watch that ends `failed` for its own reason. A `graph put` on it, or a node restart, re-adopts them instead, and stops any whose signal does not reappear within `gone_ms`. A re-adopted decoder whose sinks differ from the watch's is restarted with the watch's; that follows a `graph put` that changed `sink` or `sondehub`. A kept decoder stays its row's expansion, its sinks stored beside it, so a retune or another capture rate re-expands it with them.

A fault of the watch's source fails it and leaves its decoders. The source's recovery relaunches the watch, which re-adopts them. A watch still failed 10 minutes after the fault ends those it placed on other sources. One that runs ends `stopped`, with the note `watch <id> failed` in its context. One that failed too leaves the job list, and its source's recovery does not relaunch it.

A `job_stop` of the failed watch ends all its decoders at once. One that runs ends `stopped`, without the note. One that failed leaves the job list. The watch itself stays `failed`, and its source's recovery relaunches it; stop it again then. A decoder that fails because its own source faults is dropped by the watch, and leaves the job list too. The watch starts one again when it next sees the signal.

A `job_restart` of a decoder the watch still lists follows `on_restart`. Under `release`, the default, the decoder leaves the watch's list and is the operator's. The watch and its bound never stop it, it frees its slot, and the watch starts no second decoder on its signal. Its attached jobs go with it, and the watch ends its `choose`. Under `keep` it stays the watch's, and the bound can stop it. Under `refuse` the restart is refused.

These are refused at `job_start` or `graph put`, naming the field, before anything starts or restarts:
- an `edge_mask` outside 0..0.5;
- a `width_hz` not ordered `[min, max]`;
- a bad `sink`, or a bad `sondehub` (naming `sink.params.<field>`);
- a bad `capture` (naming `capture.<field>`);
- a `prefer` naming a source not in `source_list` (`prefer[<i>]: unknown source <id>`).

#### Transcribe and capture

`transcribe` is not started on the radio: `job_start` refuses it, so use `job_attach`.

`capture` writes a signal's bursts to disk as SigMF windows (`burst_capture`: `bursts`, `window_ms`, `pre_ms`, `post_ms`, `timeout_ms`, `whole`). A signal already on when it starts makes no burst edge. It is cut into back-to-back windows after 500 ms, and `job_context.capture.whole_auto` is true. The job ends `stopped` with `job_context.capture`. One started by hand classifies its first window at its end, into `job_context.capture.classified` (`labels`, `tried`, `allocations`).

The job can end with a features-only signature proposed from its captures (confidence 0.3). `job_context.capture.proposal` then holds the proposal's id; `signature_show` gives its name, confidence and evidence. It waits for the operator (`signature_list`, `signature_accept`).

#### Elastic jobs, replace and duplicates

`elastic: true` (spectrum only) makes the job follow the source's capture window instead of holding it. It never conflicts, is relaunched on every retune, and is listed under `elastic` in `source_list`. A rigid request inside the capture window that elastic jobs follow is granted on it without a retune; one outside it retunes the source. The web page's own spectrum job is elastic.

`replace` names job ids that hold the source and can be stopped to make room. They are stopped under the source's gate right before the request, so nothing can take the radio in between. A `conflict` lists the holders. Name them in `replace` only when the request names those jobs or the run allows it. Otherwise report the conflict and its holders: the operator decides. The page's elastic job is never a holder.

An identical rigid start on a running job is refused as `duplicate`, naming that job. Identical means the same source, kind, band, `deviation_hz`, `sideband`, handler and resolved `options`. Use it. Stop it, or name it in `replace`, only when the request names it or the run allows it. The same mode on the band with another handler is another job.

#### Voices and speech level

A mode whose row lists `voices` decodes every voice at once (`modes_list`: a DMR row's `slot1` and `slot2`, two conversations on one channel). Each voice is on an audio stream of its own, with the voice's role. Beside them is the job's main audio stream (no role), which the play button, the mix and a plain `job_attach` read. `audio_policy` says what the main stream carries:
- `first_active`: the call that started first, until it ends. A call that began meanwhile never joins it. `null` is this.
- `follow`: that call, then whichever is still going when it ends, from that moment.
- `all`: every call, mixed.

The policy is set at the start only. The job's record keeps it as `audio_policy`, so a restart or a retune resumes it. A second start on the same channel with another policy is refused as identical. To change it, start the job again with `replace` naming the running one. On any other kind, a policy is refused: `audio_policy: <kind> has one voice`. A set's `job_start` member takes the same `audio_policy`; its `set_list` summary ends `audio_policy <name>`.

On the CLI, `--audio-policy first_active|follow|all`.

`speech_level` (`auto` or `off`) says whether the vocoder seat levels the speech it publishes, on a mode whose row lists one. `modes_list`'s `speech_level` is the row's default, and `null` on a row without vocoder speech. `auto` scales each 20 ms frame so a call's loud frames sit near the level AM and SSB are given. `off` publishes the vocoder's speech as the program wrote it. `null` is the row's default.

It is set at the start only, and the job's record keeps it, so a restart or a retune resumes it. `job_context` shows it per mode as `speech_level: {setting, gain_db}`. `gain_db` is the gain the leveller held when the last call ended. It is decided per row: on a mode run by an external events-only handler (`handler`), it is accepted and has no effect. On any other kind it is refused: `speech_level: <kind> has no vocoder speech`.

A set takes it at the top level and on a member. A member's own value wins over the set's. The set's top-level value applies only to members whose row takes it; the others start untouched. On the CLI, `--speech-level auto|off`.

#### Handlers

A mode can have more than one handler (`modes_list`'s `handlers`): the row's own, `builtin` or its program, and each handler file's. All decode into the row's events. A row with no decoder of its own (`decoder_kind` `null`) has only its handler files'. `handler` names the one to run, an id from the mode's `handlers`. `null` takes the handler policy's choice (`modes_list`'s `handler`; `handler_policy_set`). A row with no decoder of its own and no ready handler is refused as `mode <id> is unavailable: <reason>`, its `modes_list` reason.

A start that names a handler still sends every field: `kind` is the mode's id (`aprs_decode`), and `handler` the handler's id (`relay`).

Name a handler only when the operator asks for it, or when two jobs must differ. The same mode on one band by two handlers is two jobs. Otherwise leave it `null`.

`needs` is what the request requires, never a copy of a handler's or the mode's `outputs`. Leave it `[]` unless the request asks for packets or audio. `["packet"]` asks for a job to capture; `["audio"]` for one to hear or transcribe. The policy passes over a handler without them before it reads any ranking. A named handler lacking a needed output is refused as `<mode>: handler <id> outputs no <kind>`.

Once the job runs, read which handler it runs from its record's `handler`; `handler_named` says whether it was asked for. Read what it outputs from that handler's `outputs`, never the mode's. Its events carry `handler`. A packet file of it records `handler` in its `packets_list` entry, and in each packet's comment (`handler=<id>`). On the CLI, `--handler ID` and `--needs packet[,audio]`.

#### Options

A program row, or a handler file's entry, declares what a start of it can set. Each option is a lower-case name with its `default` and either a closed list of `values` or a `min` and `max` range. `modes_list` and `modes_show` list each handler's `options`.

`job_start`'s `options` gives them by name. The value is one of the option's `values`, or a number within its range. An option left out takes its default. The resolved values reach the program as `$opt.<name>` in its `args` or a file body, nowhere else.

A start of a kind whose chosen handler declares none is refused an option, naming it. So is an unknown name, or a value the option does not take, before any lease is held. The job's record keeps the resolved `options`, and they are part of its identity: equal ones are one job, a `duplicate`. Naming an option's default value is naming nothing. Another value is a second job, and the lease decides whether both fit. On the CLI, `--option name=value`, repeatable; a value that is a number reads as one.

Over HTTP or MCP, send word values that read as numbers (`1.50`) as strings: a JSON number is the number, not the text.

#### Beside

`beside` names a running job of a mode, and starts a sibling on the same band by another handler. Use it to compare two decoders on one signal. Or use it to capture packets from a handler that gives them, when the running one gives none. The start must match the named job:
- `kind`, `source`, `center_hz` and `bandwidth_hz` must equal that job's (its record's `tuning`);
- `deviation_hz` and `sideband` must be `null`, `elastic` false and `replace` empty;
- `handler` is required. Without one, the start is refused naming the free ids: `beside needs a handler: one of <ids>`, or, when the group runs them all, `the group already runs <them>`. The second-sibling advice is given only when the mode's program declares options.

The named job must be running, not attached, not owned by a controller, not elastic, and of a mode row. A handler the group already runs, with the start's resolved options, is a `duplicate` naming that member: `handler <h> already runs beside job <beside> as job <member>`. Another option value is a second sibling. A job outside the group running that handler on the band is the ordinary `duplicate`. Nothing is tuned, and nothing is stopped.

Both records carry `group`, the id of the job the first start was beside. The first job gets it once its sibling has launched. So `job_list` shows who runs together. `job_stop` stops one job, and leaves the others. Read each job's events and compare.

On the CLI, `--beside JOB --handler ID`. The kind, `--source`, `--center-hz` and `--bandwidth-hz` are read from that job when left out, and a value given is sent as given. A node rolled back past this build resumes no jobs, as its records carry `group`.

#### Choose

`choose` climbs the proof ladder for its band, and takes no lease. So `replace` must be `[]` and `beside` `null`.

Step 1 classifies the band at once, as `classify` does. It reads the newest `budget.slice_s` seconds of its `span` that the source's ring still holds, else of the ring.

Step 2 writes that same slice into the burst store as a trial capture. `capture_list` shows it with `trial: true`, and it is pinned while the job runs. A slice a trial settled carries `training`: `{sources: [{source, guess, confidence}], settled: {row, step, settled}}`, each source's guess and the answer. It expires under the trial quota.

Step 2 replays the slice through the answer's `could_prove` rows, each at its own trial band. That is the row's width on the measured centre, or the selection as asked for an `as_asked` row. Each replay is judged by its row's identify rule.

The first decode that passes settles it: `settled: proved`, `step: 2`, and the step-1 answer is its `runner_up`. The slice is cut before it is written, to the smallest band that holds every `could_prove` row's trial band. It takes the lowest rate the ring's rate divides into that holds that band, centred on it. So a wide capture window still gives a slice of `slice_s` seconds. A row as wide as the capture window gains nothing.

Trials run within `budget.trial_s` (`choice_policy_get`). At most `budget.concurrent` trials run at once, across all the node's chooses. Step 3's live trials count too, but hold at most every slot but one, and at least one. A waiting replay is served before a waiting live trial. A trial waits for a slot, and one the budget's time runs out on is `not tried: budget`.

A proved row that rides with a demodulator (`modes_list`'s `rides`) answers the demodulator instead, at any step, as `classify`'s `choice` says.

Step 3 tries the rows still in `could_prove` on the live band, one at a time in score order, within what is left of `budget.trial_s`. Each runs as its row's job on the measured centre, for the row's dwell.

Under the lease setting `share`, it runs only where a running capture already holds the row's band untuned. Otherwise the row is `not tried: no running capture covers it`. Under `widen` it also runs for a band outside the capture window. It first grows a capture window that rigid jobs hold to hold the band, the holders keeping their bands and restarting on it. The answer's `evidence` then says `widened the capture to <centre>/<width> Hz for a trial` when the capture moved.

Under `widen`, step 3 also tries the rows step 1 set aside as `not tried: the capture does not hold <row>'s <width> Hz here`. Step 3 never stops a job, retunes a held radio away or tunes an unheld one. A live trial gives way: its lease is no holder a request must respect. Any foreground request that changes the capture window is granted as if the trial were not there. That is a `job_start`, a `job_retune`, a `source_ensure`, a pin, the page moving its view or a scan. The trial job is then stopped, and its row noted `not tried: a foreground request took the capture`.

The `choose` field is set on the CLI with `zeta job start --kind choose --up-to N --start --transient --span-start-ns NS --span-end-ns NS`:

| Field | Meaning |
|---|---|
| `up_to` | 1-3; `null` is the surface's default. It is cut to the surface's cap, with `not tried: capped at step <n> for <surface>` in `not_tried`. |
| `surface` | `menu`, `watch`, `agent` or `client`; `null` is the caller's. Over the agent transport it is always `agent`, and a surface named there is noted in `job_context.choose.surface_note`. |
| `start` | Start the final answer's job on the source when the choose ends. |
| `transient` | A short-lived job. It is never resumed after a restart, and its record is dropped as soon as it stops. It is left out of `job_list` unless that is asked with `all: true` (`zeta job list --all`). `job_context` and `job_stop` still take its id. |
| `span` | `{start_ns, end_ns}`, the selection's span, as the page sends its box; `null` is the ring's newest. A span the ring no longer holds answers `cannot_tell` with `the ring no longer holds the span`. One under 1 s skips step 2 with `not tried: the selection's span is under 1 s`. |

These cases skip a step or a row, with these entries in `not_tried`:

| Case | Entry |
|---|---|
| A policy `slice_s` under 1 s skips step 2. | `not tried: the policy's slice_s is under 1 s` |
| A ring holding under 1 s once its oldest 100 ms are set aside skips step 2. | `not tried: the ring holds under 1 s once its oldest 100 ms are set aside` |
| The trial quota cannot hold a second of the slice, beside the slices other running chooses have pinned. Otherwise the slice is shortened to what the quota can hold. | `not tried: the slice exceeds the trial quota` |
| The budget leaves no time for a row. | `not tried: budget` |
| Layer 1 measures nothing, which skips the trials. | `not tried: layer 1 did not measure the band` |

A step skipped whole is a `not_tried` entry with `row: null`. The answer's `steps_run` lists the steps of which at least one trial started: `[1]`, `[1, 2]`, `[1, 3]` or `[1, 2, 3]`. So a verdict says whether step 2 ran and proved nothing, or never ran. `step` stays the step that settled it.

Its trial jobs (replays and live trials) are its own (`owner`). `job_stop` of one is refused while it runs, and stopping the `choose` stops them. They leave `job_list` once they end. With `start`, a step-3 proof's job is kept running as the started job, an ordinary job from then on. A proved rider's trial job is stopped, and its demodulator started.

Its events are `choice` (`step`, `choice`), when step 1 answers and whenever the answer changes, then `verdict` (`choice`). `job_context.choose` holds `choice`, `slice`, `trials` and `verdict`. Each trial is `{step, row, job, outcome, evidence}`, with `outcome` one of `proved`, `no_frame`, `unavailable` or `stopped`.

With `start` it also holds `started` (the job) or `start_error`. Then each of the answer's `job.attach` rows is attached to the started job with `job_attach`. That gives `attached` (the riders' job ids), or `attach_error`: `<row> did not attach: <why>`, one string, joined with `; `. The job keeps running.

A choose ends `stopped`, a `cannot_tell` too. A source with no ring answers `source <id> is not capturing`. A `choose` never resumes after a restart. One left running is `stopped` with the note `a choose does not resume: ask again`, and its trial jobs are forgotten: ask again. Report a `best_guess` as what to listen with, never as an identification.

### job_attach

Attach a job of an attachable `kind` to the running job `job`: `transcribe`, `packets`, or a decoder row that rides a demodulator's IQ. A decoder row can also ride a job's packets.

It reads one of that job's output streams instead of the radio, and holds no lease. It copies the job's `source` and `tuning`, and records the job as its `input`. It follows its input through a `job_retune` or a `graph_put` restart. Once the input runs again, it is relaunched under its own id on the input's new stream, or is `failed` with the reason. It ends `stopped` when the input job stops, or fails for its own reason.

`transcribe` reads the audio of a job whose kind emits audio: the voice demodulators, and any mode row whose `outputs` lists `audio`. With several audio outputs, it reads the last in graph order; audio passed between two of the row's stages does not count. On a node restart it resumes after its input. It is `failed` with `input job <id> not running` when the input does not run.

`packets` captures the frames of a decoder job whose row's `outputs` lists `packet` (`aprs_decode`, a frame row). It writes them into a pcapng file that Wireshark opens, one packet per decoded frame:
- the link type is `ax25_kiss` for APRS, and `user0` for a frame row;
- each packet is stamped with the frame's start;
- its comment is `job=<decoder job> handler=<its handler> source=<id> freq_hz=<centre>`, with no `handler=` for a kind of no mode row.

The job's context names the file as `capture`, with `packets` and `bytes` so far. `packets_list` lists it with its `handler`. Fetch it at `GET /captures/<id>.pcapng`, also while it is written. A retune of the input closes the file, and opens a fresh one at the new centre. `language` is ignored, and `stream` must be `null` (`packets reads the job's packet stream: pass stream null`).

A `packets` attach is refused, and nothing started, for:
- a job with no packet stream: `job <id> has no packet stream: its kind's outputs list no packet (modes_list)`. When another handler of its mode gives packets, it reads `...: handler <id> outputs none (<other> does)`: start that one with `needs: ["packet"]`.
- an attached job: `packets: job <id> is an attached job: attach to its input <input>`;
- a job whose row cannot be read now, say after a modes reload: `packets: <kind> has no readable mode row: its access cannot be checked`;
- a row with `access: restricted`: `packets: <row> is restricted: its capture waits on access control`;
- a job already captured: `job <id> is already captured by <packets job>`.

A row can be edited to restricted, or made unreadable, after the attach (and a modes reload). That ends a running capture at its next relaunch: the input's retune, graph put or heal. The `packets` job is then `failed` with the same reason, and its input runs on. A capture of a restricted row is never served: it answers `404`, as an unknown id does. A capture does not resume across a node restart. It is listed `stopped` with the note `packet capture does not resume: attach again`, and its file is kept.

A rider of a job's IQ is a decoder row whose `rides.with` names the job's demodulator. For example, `rds_decode` on a `wfm_demod`, or on a variant row of it. `modes_list` gives each row's `rides`. A rider runs the row's own in-process graph on the IQ that the demodulator's channel already cuts. That is the stream leaving the root `channel` node of the job's graph, at the job's centre, width and channel rate.

Its record has the row's id as its kind, the job as its `input`, and the row's own `handler` (`builtin`). Its events are the row's, and the demodulator's audio is untouched.

A row that rides IQ can also be started by hand, as its own job. A rider of a job's packets cannot. Its `rides.with` names the job's mode (a mode id) and its `rides.stream` is `packet`; its decoder is `{"kind": "packets", "parser": <name>}`, run in process. Such a rider reads the job's packet stream, so the job must run a handler that gives packets; else the attach is `job <id> runs handler <h>, which gives no packets`.

It can read a packet stream of a job that is itself attached too (a packet rider of an IQ rider). A `job_start` of such a row is refused, naming `job_attach`: it has no band or stream of its own. Its record is the row's id, the job its `input`, its own `handler` (`builtin`), and its own `access` goes on its events.

A retune of the job, or a capture change that relaunches it, relaunches the rider under its id on the new channel or packet stream. The jobs attached to the rider follow after it, each on its parent's new stream. It runs at the new rate when the width changed.

A stop of the job ends the rider `stopped`, and it resumes after the job on a node restart. A rider never stops, retunes or replaces its job. A rider slower than the job loses the frames it could not read in time: a gap, not a reset. The count is in its context as `stream_in.lagged_frames`.

A row's handler files (an external program) never ride: started as its own job, they run as before. `language` is ignored, and `stream` must be `null` (`<row> reads the job's channel IQ: pass stream null`, or `<row> reads the job's packets: pass stream null` for a packet rider). An IQ rider is refused, nothing started, as `<row> cannot ride on job <id>: ...` when:
- the row is not ready: `mode <row> is <state>: <reason>`;
- the job runs a kind it does not ride with: `it rides with <kinds>, and the job runs <kind>`;
- the job's band is under the row's `min_hz`: `it needs a band of at least <min> Hz, and the job's is <bw> Hz`;
- a running job of the row already rides on it: `<row> job <id> already rides on it`;
- the job's graph has no root channel, as an operator's graph can: `its graph has no root channel node`;
- its root channel gives no output rate: `its root channel node gives no out_rate_hz`;
- its channel is between runs: `it has no channel stream now`. Attach again once it runs.
- the job is not running.

A relaunch ends an IQ rider `failed`, with the same words, after a retune under the row's `min_hz`. So do a graph put without a root channel, and the row no longer ready. So does a row that no longer rides: `mode <row> no longer rides with a demodulator` (or `with a job's packets`), when its `rides` was dropped or its file removed.

- kind: string (JobKind: passthrough|spectrum|fm_demod|wfm_demod|am_demod|ssb_demod|aprs_decode|pocsag_decode|rds_decode|acars_decode|adsb_decode|measure|scan|identify|choose|watch|transcribe|mix|capture|packets|service|ais_decode|apt_decode|ble_decode|dfm_decode|dmr_decode|dsc_decode|dvbs_decode|dvbs_ip_decode|dvbt_decode|flex_decode|gsmr_decode|hfdl_decode|ism_decode|lorawan_decode|lrpt_decode|lte_decode|m17_decode|m20_decode|meters_decode|morse_decode|p25_decode|remote_id_decode|rs41_decode|sstv_decode|sstv_fm_decode|tetra_decode|thread_decode|vdl2_decode|video_decode|wefax_decode|wifi_decode|wisun_decode|zigbee_decode|zwave_decode; the built-in kinds and the embedded mode rows, a node's own `schema` adds its operator rows)
- job: string; an id from `job list`
- language: string or null
- stream: string or null; a voice of the job, one of its row's `voices` in `modes_list`; `null` for its main audio stream
- service: integer or string or null
- picture: object or null
- sound: string or null

JSON: `{"op":"job_attach","kind":"transcribe","job":"<id>","language":null,"stream":null,"service":null,"picture":null,"sound":null}`

CLI: `zeta job attach --kind transcribe --job <id>`

#### Transcribe

`transcribe` reads the job's audio, such as `m17_decode`'s. It cleans it (denoise, voice gate), and emits one `transcript` event per utterance: `text`, `language`, `start_ns`, `end_ns`. It also emits `vad` events as speech starts and stops. `language` is a BCP-47 code: `null` means `en`, and the backend's languages are in `GET /stt/languages`. To transcribe a station, `job_start` a `wfm_demod` on it, then `job_attach` with `kind: transcribe` and that job's id. The attached job fails with a reason naming the speech backend, when the node has none or it cannot serve the language.

Every other kind runs on the radio, and is refused here as `<kind> is not attachable`: `identify`, `watch`, the demodulators, and the decoders that do not ride. On a broadcast station, attach `rds_decode` to the running `wfm_demod` as an IQ rider (`language: null`, `stream: null`). Do not start a second job on the station. The IQ rider reads the demodulator's channel IQ, and stops with it. A row that rides a job's packets is attached to a job that gives packets, never started on its own (`job_start` refuses it, naming `job_attach`). An attach to a job a `graph put` is restarting is refused `job <id> is restarting: attach again when it is running`.

A stage output marked `role: composite` (a video demodulator's composite) is never a job's audio. `job_attach`, the mix and `--then-tail` skip it; a `stream tail` on it still reads it.

`stream` names the voice to read of a job whose row lists `voices` (`modes_list`: `slot1`, `slot2`). Each voice is on an audio stream with its role; `null` reads the job's main stream. To transcribe both slots of a DMR channel, attach twice, once per slot. A role the job lacks is refused, naming those it has: `stream: <job> has no voice <role> (it has: slot1, slot2)`. A job with no voices answers `stream: <job> has one voice`.

The attached job's record keeps the role as `stream`. Each `transcript` event and `transcripts.log` line carries it, `null` for the main stream. A relaunch, after a retune or a restart, reads the same voice. On the CLI, `--stream ROLE`.

#### Packets

`packets` captures a decoder's frames for Wireshark. `job_start` an `aprs_decode`, or a frame row, on the channel. Then `job_attach` with `kind: packets`, that job's id, `language: null` and `stream: null`. The job's context `capture`, or `packets_list`, gives the id to fetch at `GET /captures/<id>.pcapng`.

The file rolls at 256 MiB into a fresh capture, and is downloadable while it is written. It does not resume after a node restart: attach again. Stop the `packets` job to close the file; the decoder runs on.

#### Services

`service` decodes one programme of a digital television multiplex on the node, with the node's ffmpeg:
1. `job_start` a `dvbt_decode` with a handler that gives its transport stream (`needs: ["ts"]`): OnAir's, with `onair-rx` 0.6.0. Or a `dvbs_decode`, whose only handler, OnAir's, gives it with `onair-rx` 0.7.0.
2. Wait for its context's `ts.services`.
3. `job_attach` with `kind: service`, that job's id, `language: null`, `stream: null`, and `service`.

Each entry of `ts.services` has `id`, `name`, `scrambled`, `video`, `audio`, `decodable` and `why`; `audio` gives each track's `pid`, `codec` and `language`. `service` is the chosen one's `id`, a number (`1`), or its `name`, a string (`"Test One"`). A name matches exactly, else ignoring case. `sound` is `null` (the first audio track), a track's `language` (`"en"`) or `off`.

`picture` is `null` or `{width, rate, pipeline}`. `null` means 640 pixels wide, with the node's rate and row.
- `width` is 2 to 4096 pixels.
- Give a `rate` only to hold it: `full`, `half` (every second frame), `keys` (key frames only) or `off` (no picture). Else leave it out, or `null`: the full rate, stepped down when the host cannot keep it.
- `pipeline` left out or `null` is placed by the node. It takes the first row of its trial's order that passed for the service's codec, and has room on its device. It is `jpeg` while the trials run at start. With `--av-no-trial` the order is `--av-prefer`, then `jpeg`.
- Otherwise `pipeline` names a picture pipeline: a row of the decoder's `av` file. That is `handlers/ffmpeg.json`, with the operator's rows from `--handlers-dir` over it. A named row is held as named, even when its trial failed.
- A named row whose devices the operator reserved (`--av-reserve`) fails at start saying so, and opens nothing. So does a device row that cannot name its device while any device is reserved.

The job's context `pipeline` (`row`, `device`) says where its picture runs. A picture whose program exits never ends the job or stops its sound; only the sound's program exiting fails the job. Each exit is noted as `pipeline_failed` (`row`, `device`, `reason`, the program's words). It is published on the job's event stream as `{type: picture, row, device, state: failed, why}`, with `state: started` at each start. The context's `picture` says what follows:
- The same row starts again after 1, 2, then 4 s; a run of 30 s starts the count again.
- A placed picture moves to the next row in the order after its third restart dies. It moves at once when its card fails it within two seconds. There is no `pipeline_failed` when other services on that card show it full.
- It also moves at once when its card was lost (`context is lost` and the like). Every row on that card is then not `ok` in the record, and none is placed there, until the next trial.
- When `jpeg` too keeps exiting, the picture is given up (`picture: none (jpeg exited: ...)`, `state: none`), and the sound plays on.
- A named `pipeline` is never moved, only started again every 4 s, and never on a lost card. It waits (`picture: <row> waits for <device> (lost: ...; a new trial clears it)`, `state: waiting`). It starts again once a trial has cleared the card.

A picture also follows its load. Once a second the node measures the media time of the pictures it published, and its program's CPU. Under real time for 3 s, it steps down (`full`, `half`, `keys`).

Then it moves to a row the trial measured at least a quarter cheaper for the service's codec. It never moves to a dearer row, a lost card or a reserved card, and stays at its lowest step when there is none. After a minute on time with its program under half a core, it tries back up. An Up that falls behind is undone, and not tried again for ten minutes.

A held `rate` never steps, and a named `pipeline` never changes row. Its words are then `picture: <row> at <rate>, held, dropping pictures (<r> of real time)`. Once it keeps real time again, they are `<row> at <rate>, held; fell behind at times in the last minute (<r> of real time at worst)`, until a minute has passed without.

A picture program can run and be fed, with its input clean, and publish no picture for 15 s after its own start. It then counts as one that exited. Its `pipeline_failed` reason is `no picture in 15 s ...`, and it is restarted and moved as above. With its input damaged it waits: `picture: <row> at <rate>, waiting for a key picture (reception damaged)`.

A program is judged, and blamed, only while it is fed the picture's packets in clear. A feed in lumps a second apart is a feed. When the packets stop, nothing is blamed on the picture: it is not stepped or moved, and only a program that exits is started again. The words are `picture: <row> at <rate>, no input from the multiplex`. They are `... the service is sending no picture` when only the picture's packets are missing, or `... the picture is scrambled`. The picture goes on by itself when the packets come again.

A second whose input was damaged (packets flagged or lost) is not judged. The context's `reception` is `damaged` while that lasts. `picture_missing` is `true` while no picture has been published for 4 s.

The context's `sound_start` says once what the service's first sound waited for before it played: `waited 200 ms for even sound`. When its input came in lumps, it says `waited 1.2 s for even sound (it came in lumps); the service plays that much later`. Its picture and sound then play that much behind the broadcast, for as long as the job runs.

Services placed while the trials ran move once, to a row they measured cheaper, when the trials finish. Each step or move restarts the picture's program alone, and its sound plays on. The context's `pipeline` gains `rate`. Events say `state` `stepped`, `moved` or `held`, with `rate` and `why`.

Whenever the picture is not on its first row at the full rate, the context's `picture` says where it is and why. For example: `x264 at half rate (vaapi on /dev/dri/renderD129 kept 0.70 of real time)`, `jpeg at full rate (x264 on the CPU kept 0.60 of real time at key pictures only)`, or `x264 at key pictures only, no cheaper row, dropping pictures (...)`. It is removed when the picture is back. Say these words as they are.

A service attach is refused, nothing started, for:
- no list yet: `waiting for the multiplex service list`;
- no `service`: `choose a service from <id> <name>, ...`;
- one that matches none or several: `unknown or ambiguous service; choose an ID from ...`;
- a scrambled service, or one this ffmpeg cannot decode (its `why`);
- a `sound` language no track has: `no audio track for <lang>`;
- a width out of range;
- a `pipeline` that is no row: `unknown picture.pipeline "<name>"; known: jpeg, ...`;
- a choice with neither picture nor sound.

The service job's picture, its thumbnails and its sound are its streams, as a `video_decode` job's picture is. The picture comes as the row gives it: JPEG frames on `jpeg`, and compressed video (`format` `fmp4`) on `x264`, `vp9` and `vaapi`. The thumbnails are always JPEG, 120 pixels wide and two a second, on a second video stream whose role is `thumb`. The page's Video pane lists each multiplex's services to watch. Two services of one multiplex are two attachments. `service`, `picture` and `sound` on any other kind are refused: `service, picture and sound apply to service attachments`.

### job_retune

Retune a running job on the radio to a new band, under the same id. Under the source's gate, its lease moves to `center_hz`/`bandwidth_hz`:
- inside the current capture window it is granted without a tune, whether or not another rigid job's band overlaps it;
- outside it, the source is tuned when no other rigid job or pin holds it;
- otherwise it is a `conflict` naming the holders, and the job is left as it was.

The job's graph is then expanded again for the new band at the capture window's rate. The job is relaunched, and `tuning` updated. The result is the job's id, as `job_start` answers.

It applies to a `running` job the node expanded and can re-expand: the four demodulators, the decoders, `measure`, `passthrough` and the mode rows. It is refused, naming the kind, for:
- a stepped `scan`; a `scan` its source sweeps is re-aimed (below);
- `watch`, `identify`, `spectrum` (elastic or rigid), and `mix` (it has no band);
- a `graph_start` job, which runs on no radio;
- `transcribe`, which is attached: retune its input;
- a job whose graph an operator `graph_put` replaced. It launches as stored: put a new graph, or start a new job.

A job a controller started (its `owner`: a watch's identify run or its trial) is refused naming the owner: `job <id> is run by <kind> <owner>: stop that job, or start a new one`. Once the owner has ended, it reads `job <id> was started by <kind> <owner>, which is not running: stop it, or start a new job`. A `replace` naming such a job while its owner runs is refused as `job <id> is run by <kind> <owner>: stop that job`. A job that is not running is `job <id> is <state>`; an unknown id is `unknown`.

A job of a Send to group (its `group`, from `job_start` with `beside`) moves with the whole group, when another member is running. That is one lease move under the source's gate:
- Every member's handler is settled first. A member whose named handler is no longer ready refuses the retune, naming it: `job <id>, a member of the retuned job's group: <reason>`. Nothing moves.
- Every member's lease moves to the band together, with one tune at most. A `conflict` names only the holders outside the group, and every lease is put back.
- Each member is relaunched on the band, the job named first.

A member whose relaunch fails is `failed` with its reason, and the others run on. A relaunch never puts two members on one handler. Each member's attached jobs follow it. A `replace` naming a member is refused: `replace names job <id>, a member of the retuned job's group`. So is a group with a member whose graph an operator `graph_put` replaced. The result is the id of the job named.

A `scan` its source sweeps for itself (`job_context.scan.method` `source`) is re-aimed instead, not restarted. Under the source's gate, the source's running sweep moves to the new span, without ending it. It moves on what it already holds: the Kiwi's open waterfall socket. `bin_hz` (`--bin-hz`) asks the source for a new bin width with it; `null` keeps the scan's. The job keeps its id, its event stream and its sweep claim.

`tuning` and `job_context.scan` follow the source's new plan (`steps`, `step_hz`, `bin_hz`, `alternate`; `timing` is kept). The rows of the old span are gone, and the averages start afresh: each row's `sweeps` counts from 1.

A source that cannot re-aim has its sweep ended, and a new one asked for under the same id. A span the source's `capabilities.sweep` does not hold is refused naming its range, and the scan runs on as it was. A non-empty `replace` is refused (`replace applies to a stepped scan`), as the sweep takes no lease. `bin_hz` is refused on any other job. A stepped scan is `scan is not retunable`: stop it and start a new one.

- job: string; an id from `job list`
- center_hz: integer (Hz)
- bandwidth_hz: integer (Hz)
- bin_hz: integer or null (Hz)
- replace: array; ids from `job list` (strings), `[]` for none

JSON: `{"op":"job_retune","job":"<id>","center_hz":144800000,"bandwidth_hz":12500,"bin_hz":null,"replace":[]}`

CLI: `zeta job retune --job <id> --center-hz 144800000 --bandwidth-hz 12500`

`replace` works as on `job_start`: the holders that can be stopped to make room, stopped under the gate right before the request. A `conflict` offers `retry with replace: [<ids>]`, and the page shows the same retry buttons. On the CLI, `--replace ID[,ID]`.

A demodulator keeps its `squelch`, `squelch_db`, `deviation_hz` and `sideband` through a retune. Its adjacent-channel guard is derived again from the channel plan at the new band, never carried: `guard_hz`, `guard_db`, `channel_hz`, and the channel node's `wide_hz`. So a width preset changes what the filter passes, and a move to a neighbouring channel takes that channel's geometry. A guard turned off with `graph_put` (`guard_hz: null`) comes back on a retune onto a plan channel.

Every attached job (`job_attach`) reading the retuned job is relaunched under its own id, once the input runs again. One that cannot relaunch is `failed` with the reason, and the retune still succeeds.

Centre the band on the signal's measured centre (`measure`, `classify`), never on a raster: see Fitting a demod to a signal under Field craft. A one-shot `zeta job retune` cannot reach a job that `zeta serve` runs (`job <id> is not running in this node`): use `--node`.

### mix_start

Start a mix: a job that sums the audio of every other job with an audio output on `sources`, and plays it as one stream. So whatever is talking is heard. It takes no lease, tunes nothing and blocks no job: its record's source is `node`, and its band is 0. Jobs started or stopped later join and leave by themselves, within a second.

It outputs `audio` and `event` streams. Each change of who is talking publishes `{"protocol": "mix", "active": [{"job", "source", "center_hz"}], "t_ns", "summary"}`, with a hangover after a channel falls silent. Attached jobs, a `watch`'s or `identify`'s own jobs and other mixes are not mixed. Nor are jobs centred on a plan channel that carries no voice (UHF CB ch22 and ch23).

With a mix of the same set of sources already running, the result is its id. `null` matches only `null`, so a list naming every source is another mix. A mix runs until stopped, and a node restart resumes it after the jobs it mixes.

- sources: array or null; ids from `source list` (strings), `null` for every source

JSON: `{"op":"mix_start","sources":null}`

CLI: `zeta mix start`

To mute a channel, `graph get` the mix, and edit `muted` on the `mix` node: a list of `{source, center_hz}`. Then `graph put`, which restarts the mix under its id.

### station_set

Set the node's station: its position, region and antennas, persisted in `station.json`. It is a node-level record, set once: where the node listens from. The ACMA provider's distance and reach, `sink_sondehub`'s defaults and the page's home read it. The result is the station as stored.

`antennas` is `null` for the defaults: a 0-30 MHz dipole and a 30 MHz-6 GHz discone, both 5 m up. An antenna is `{id, kind, min_hz, max_hz, height_m, azimuth_deg, elevation_deg}`. `kind` is one of `discone`, `dipole`, `skyloop`, `vertical`, `yagi`, `dish` and `other`. The two angles are `null` for an omnidirectional antenna.

Values are checked before anything is written: `lat` -90..=90, `lon` -180..=180, each antenna's `min_hz` < `max_hz`, `azimuth_deg` 0..360, `elevation_deg` 0..=90, and unique ids. A bad value is refused naming the field (`lat`, `antennas[<i>].<field>`), with nothing written.

- lat: number
- lon: number
- alt_m: number
- region: string; free-text region code such as `AU`
- antennas: array or null

JSON: `{"op":"station_set","lat":null,"lon":null,"alt_m":null,"region":"AU","antennas":null}`

CLI: `zeta station set --lat -27.38 --lon 153.12 --alt-m 4 [--region AU] [--antenna KIND=MIN_HZ-MAX_HZ[,height_m=N,azimuth_deg=N,elevation_deg=N]]...`

On the CLI, `--region` defaults to `AU`. Each `--antenna KIND=MIN_HZ-MAX_HZ[,height_m=N,azimuth_deg=N,elevation_deg=N]` adds one antenna to the defaults; its id is the kind, numbered when taken. A declared antenna wins over a default on its own band. `station_get` answers the station or `null`; `station_clear` forgets it.

### station_get

The station, or `null` when none is set.

JSON: `{"op":"station_get"}`

CLI: `zeta station get`

### station_clear

Forget the station (`station.json` is removed).

JSON: `{"op":"station_clear"}`

CLI: `zeta station clear`

### capture_list

The stored captures in the node's burst store, written by `capture` jobs, newest first. Each record has `id`, `source`, `center_hz`, `bandwidth_hz`, `sample_rate_hz`, `start_ns`, `end_ns`, `bytes`, `features`, `signal`, `job`, `watch`, `allocations`, `pinned`, and the two paths on the node's host. `features` is the window's layer-1 record. The record's `signal` is the signal as a watch detected it, else `null`.

The request's `signal` (`{center_hz, bandwidth_hz}`) narrows the list to the captures whose band overlaps that band; `null` lists every capture.

- signal: object or null

JSON: `{"op":"capture_list","signal":null}`

CLI: `zeta capture list [--center-hz C --bandwidth-hz B]`

On the CLI, give `--center-hz` and `--bandwidth-hz` together to narrow. Through `ask` (the agent transport) only the newest 20 are returned, each without `allocations` and the two paths; `capture_show` has them. The answer then has `count`, how many the store holds.

### capture_show

One stored capture's record, and its SigMF `meta` (the `.sigmf-meta` as written). An unknown `capture` is an `unknown` error (`field: "capture"`, `known` the store's ids): take ids from `capture_list`, never invent them.

- capture: string

JSON: `{"op":"capture_show","capture":"<id>"}`

CLI: `zeta capture show --capture <id>`

The record's `meta_path` and `data_path` are the node's own files, on its host, for a local caller. A remote caller fetches the same files from the node's HTTP port, with the bearer:
- `GET /captures/<id>.sigmf-meta` (`application/json`);
- `GET /captures/<id>.sigmf-data` (`application/octet-stream`, `cf32_le`).

Another name or an unknown id is 404.

### capture_classify

Run the classifiers over a stored capture's whole window, as `classify` does over the ring. The record's stored `allocations` take part. The answer is `{labels, tried, allocations, origins}`. `origins` is `origin_lookup`'s answer for the capture's band and source, scored on the measured layer-1 label. A hand `capture` job's `job_context.capture.classified` carries the same.

- capture: string

JSON: `{"op":"capture_classify","capture":"<id>"}`

CLI: `zeta capture classify --capture <id>`

A `no_frame` does not prove the protocol absent. A window shorter than a row's `identify.min_span_ms` is `skipped_span`.

### capture_delete

Delete a stored capture and its files. A pinned capture is refused: `capture <id> is pinned`.

- capture: string

JSON: `{"op":"capture_delete","capture":"<id>"}`

CLI: `zeta capture delete --capture <id>`

Deleting is the operator's decision. Through `ask` the run needs `allow.delete_captures` (`zeta ask --allow-delete`; on the page, `allow deletes on`). Else the call is refused as `not_allowed`: report that, do not retry. Never delete a capture the request did not name.

### capture_pin

Pin a stored capture: it is never expired nor deleted until `capture_unpin`, and pinning it again changes nothing. The answer is `capture_show`'s.

With `--bursts-dir`, the node keeps unpinned samples in that directory. The pin moves them into the state directory first, so the capture outlives a reboot. It answers once the record says so. A failed move leaves the capture unpinned, and answers the error.

- capture: string

JSON: `{"op":"capture_pin","capture":"<id>"}`

CLI: `zeta capture pin --capture <id>`

Pin a capture the request wants kept: a signal worth replaying later, or a wide capture before it expires. Through `ask` it needs no allowance: it only keeps data. On the CLI, `zeta capture pin --capture <id>`.

With `--bursts-dir`, the pin copies the samples into the state directory before it answers, so a wide capture takes a moment. A failed copy (a full disk, say) is `other`, `capture <id>: io: <error>`, and the capture stays unpinned and readable where it was. The answer's `record.store` is `state` once the samples are moved.

### capture_unpin

Unpin a stored capture: it expires with the rest again, under `--bursts-keep-mb` and `--bursts-keep-days`. Its samples stay where they are (the record's `store`). Unpinning an unpinned capture changes nothing. The answer is `capture_show`'s.

- capture: string

JSON: `{"op":"capture_unpin","capture":"<id>"}`

CLI: `zeta capture unpin --capture <id>`

An unpinned capture expires with the rest, so unpinning is the operator's decision, as deleting is. Through `ask` the run needs `allow.delete_captures`; else the call is refused as `not_allowed`: report that, do not retry. Never unpin a capture the request did not name. It also unpins a capture an accepted signature pinned. On the CLI, `zeta capture unpin --capture <id>`.

### packets_list

The packet files that `packets` jobs wrote (`job_attach` with `kind: packets`), newest first. Each record has `id`, `job` (the decoder job captured), `source`, `center_hz`, `link_type` and `mode` (its row). It also has `access`, `created_ns`, `last_ns` (its last packet), `bytes`, `packets`, and `writing` while a job appends to it.

A file is a pcapng that Wireshark opens, one packet per decoded frame. `link_type` is `ax25_kiss` for APRS, and `user0` for a frame row. Each packet is stamped with its frame's start, and commented `job=<decoder job> source=<id> freq_hz=<centre>`. A mode row's job adds `handler=<its handler>` after the job.

Fetch one with the bearer at `GET /captures/<id>.pcapng` (`application/vnd.tcpdump.pcap`), also while it is written (`writing: true`). The download holds every whole packet so far. A file rolls to a fresh id at 256 MiB: it is closed, and a fresh one opened, as on a retune of the decoder.

The store keeps 4 GiB of packet files, a fixed budget of its own, apart from `capture_list`'s; `--bursts-keep-mb` does not change it. The closed files written longest ago go first. Then any not written to for the burst store's `keep_days` go: `--bursts-keep-days`, 7 by default, each aged by its last packet. One being written is never expired.

A capture does not resume across a node restart. Its file is kept and listed, closed, and the `packets` job is listed `stopped` with the note `packet capture does not resume: attach again`. Attach again to go on.

JSON: `{"op":"packets_list"}`

CLI: `zeta packets list`

### packets_delete

Delete a packet capture and its file. One being written is refused: `capture <id> is being written by job <packets job>: stop the packets job first`. An unknown id is `unknown`, with the ids the store holds.

- capture: string

JSON: `{"op":"packets_delete","capture":"<id>"}`

CLI: `zeta packets delete --capture <id>`

Deleting is the operator's decision. Through `ask` the run needs `allow.delete_captures` (`zeta ask --allow-delete`; on the page, `allow deletes on`). Else the call is refused as `not_allowed`: report that, do not retry. Never delete a capture the request did not name.

### artefacts_list

The artefacts the node's jobs stored (`artefacts/`), in the order they were stored. Each is a file a program row wrote under its run's output directory, kept once it settled (the row's `decoder.artefacts`). Each record has `id`, `job` (the decoder job), `mode` (the row) and `handler` (the handler that ran). It also has `center_hz` and `file`, the program's own name for the file (`picture.png`, `MSU-MR/MSU-MR-1.png`). And `media_type`, `time_ns`, `bytes` and `access`.

Delete one with `artefacts_delete`. The store keeps its own byte budget (`--artefacts-keep-bytes`, 1 GiB by default) and the burst store's `keep_days`; the longest-stored records go first. A restricted row stores no artefacts: its files stay in the run directory until it is dropped.

JSON: `{"op":"artefacts_list"}`

CLI: `zeta artefacts list`

Each record's `file` is the program's own name for the file (`picture.png`, `MSU-MR/MSU-MR-1.png`), a label only: fetch and delete by the record's `id`. Fetch one with the bearer at `GET /artefacts/<id>.<ext>` (its record's `media_type`). A `needs: ["artefact"]` start picks a handler that stores them; its events name the artefact's `id`.

A file over the whole budget is refused rather than kept. The sweep hands a file to the store only once it has settled: unchanged for the row's `decoder.artefacts.settle_ms`.

### artefacts_delete

Delete an artefact and its file. An unknown id is `unknown`, with the ids the store holds.

- artefact: string

JSON: `{"op":"artefacts_delete","artefact":"<id>"}`

CLI: `zeta artefacts delete --artefact <id>`

Deleting is the operator's decision. Through `ask` the run needs `allow.delete_captures` (`zeta ask --allow-delete`; on the page, `allow deletes on`). Else the call is refused as `not_allowed`: report that, do not retry. Never delete an artefact the request did not name. On the CLI, `zeta artefacts delete --artefact <id>`.

### signature_list

The learned signatures (`state_dir/signatures`), newest first, narrowed to `state`: `proposed`, `accepted`, `rejected`, `superseded`, or `null` for all. Each record has these fields:
- `id`, `name` and `state`;
- the waveform: `min_hz`, `max_hz`, `bandwidth_hz`, `modulation`, `order`, `symbol_rate_baud`, `tone_spacing_hz`, `burst` `{duty, burst_ms, period_ms}`;
- `framing`: `null`, or the `frame_decode` params that checked;
- `decoder`, `decoder_file` and `decoder_note`;
- `confidence`: 0.3 for features only, 0.6 with a framing, 0.9 with a CRC that checks on at least 5 frames;
- `evidence`;
- `provenance`: `source`, `station`, `captures`, `jobs`, `allocation`, `proposed_ns`, `proposed_by`, `accepted_ns`, `accepted_by`, `superseded_by`, `superseded_ns`;
- `matches` and `last_matched_ns`.

- state: string or null

JSON: `{"op":"signature_list","state":null}`

CLI: `zeta signature list [--state S]`

A learned signature is what the node, or the operator by hand (`signature_propose`), proposes about a signal no mode row knows. It waits as `proposed` until the operator accepts or rejects it. `state` `null` lists every record. Take ids from here, never invent them.

### signature_show

One learned signature's record. An unknown `id` is `unknown` (`field: "id"`, `known` the store's ids).

- id: string; an id from `signature list`

JSON: `{"op":"signature_show","id":"<id>"}`

CLI: `zeta signature show --id <id>`

One record by `id`. An unknown `id` is an `unknown` error (`field: "id"`, `known` the store's ids): take ids from `signature_list`.

### signature_propose

Propose a signature by hand from a capture. The record draws on its feature record and layer-1 label; a `noise` capture is refused. It also draws on every capture of its set, the nearest `tx` assignment it kept, and the station. `name` `null` gives the node's `<modulation> <width> kHz at <MHz>`. `framing` is the `frame_decode` params that checked, `null` for none; it is refused when the stage refuses them. The record is `proposed`; a proposal is harmless: it waits for the operator.

- capture: string
- name: string or null
- framing: object or null

JSON: `{"op":"signature_propose","capture":"<id>","name":null,"framing":null}`

CLI: `zeta signature propose --capture <id> [--name NAME] [--framing-file FILE]`

On the CLI, `--framing-file FILE` holds the `framing` JSON: the params of the `frame_decode` stage (under Stage kinds). For example `{"sync": {"hex": "2dd4", "bits": 16}, "length": {"fixed_bits": 272}, "crc": "crc16-ccitt"}`. A framing the stage refuses is `other`, with `framing: <reason>` naming the field.

An unknown `capture` is `unknown`. These propose nothing: a capture without a feature record (`capture <id> has no feature record`), or one labelled `noise` (`capture <id> is noise: nothing to propose`). The confidence is 0.3 without a framing, and 0.6 with one. Report the proposal's `id`, `name` and `confidence`.

### signature_accept

Accept a proposed signature: `name` `null` keeps the proposed one. Its provenance captures are pinned. A record not `proposed` is refused: `signature <id> is <state>, not proposed`. Accepting or rejecting is the operator's decision.

Through `ask` the run needs `allow.accept_signatures` (`zeta ask --allow-signatures`; on the page, `allow signatures on`), else `not_allowed`: report the proposal, do not retry.

- id: string; an id from `signature list`
- name: string or null

JSON: `{"op":"signature_accept","id":"<id>","name":null}`

CLI: `zeta signature accept --id <id> [--name NAME]`

Through `ask` without `allow.accept_signatures` the call is refused as `not_allowed`. Report the proposal (its `id`, `name`, `confidence` and `evidence`), and do not retry. Never accept a proposal the request did not name. The captures it was learned from are pinned: never expired nor deleted. With `--bursts-dir` the accept copies the proposal's captures into the state directory before it answers, so a wide set takes a moment. A record not `proposed` is `other` (`signature <id> is accepted, not proposed`).

Accepting a framed signature (a `framing` with a `crc`, and a `symbol_rate_baud`) also writes its decoder row, `learned_<id>`, the id lowercased. It goes to `learned_<id>.json` in the operator's modes directory: `--modes-dir`, else `$XDG_CONFIG_HOME/zetasdr/modes` or `~/.config/zetasdr/modes`. The rows are reloaded. The row is a frame row of the signature's band, demodulator and framing, with the `opaque` parser. One CRC-clean frame proves it, and `modes_list` lists it at once.

The record's `decoder` names the row, and `decoder_file` its file. Start it as `kind` the record's `decoder`: use that field, never build the id. A file already there is never overwritten (`decoder_note`: `row learned_<id> already present: kept as is`). So the operator is free to edit the row, adding a parser or a subject. The signature is still accepted, and `decoder` stays `null`, in two cases: with no modes directory (`no modes directory: row not written`), or after a failed write (`row not written: <error>`). A features-only signature writes no row.

A built-in or operator row can later prove its band: a `proved` in `classify` or `capture_classify`, an `identify` verdict, or a mode job's first proof. An accepted signature is then `superseded` when its band holds the proved centre, and the proved band is 0.5 to 2 times its bandwidth. `superseded_by` is the row's id, and its captures stay pinned. It no longer labels matches. A `learned_*` row never supersedes.

A superseded signature's `learned_<id>` row leaves `modes_list` too. Its file is deleted unless it is the operator's or was edited. The record's `decoder` and `decoder_file` become `null` (`decoder_note`: `row learned_<id> removed: the signature was superseded by <mode>`).

### signature_reject

Reject a proposed signature: the record stays, `rejected`. A record not `proposed` is refused: `signature <id> is <state>, not proposed`. Accepting or rejecting is the operator's decision.

Through `ask` the run needs `allow.accept_signatures` (`zeta ask --allow-signatures`; on the page, `allow signatures on`), else `not_allowed`: report the proposal, do not retry.

- id: string; an id from `signature list`

JSON: `{"op":"signature_reject","id":"<id>"}`

CLI: `zeta signature reject --id <id>`

Through `ask` without `allow.accept_signatures` the call is refused as `not_allowed`: report the proposal, do not retry. Never reject a proposal the request did not name. The record stays, `rejected`, and its captures are not pinned.

### signature_retract

Take back an accept. The accepted record becomes `retracted`: it stays, with its provenance and `retracted_ns`. On the running node, these follow:
- its `learned_<id>` row leaves the registry. The file the accept wrote is removed, unless it was there before the accept or has been edited since.
- the next classify no longer labels with it;
- its captures are unpinned, unless another accepted (or superseded) record lists them.

Once the record is retracted, nothing fails the op. A row file kept or that cannot be removed, or a capture that cannot be unpinned, is a warning in the answer's `decoder_note`. A kept row file reads `... it now outlives its record`. A record not `accepted` is refused: `signature <id> is <state>, not accepted`. A retracted record cannot be accepted again, only deleted. It is gated as `signature_accept` is: through `ask` the run needs `allow.accept_signatures`, else `not_allowed`.

- id: string; an id from `signature list`

JSON: `{"op":"signature_retract","id":"<id>"}`

CLI: `zeta signature retract --id <id>`

It takes back a wrong accept on the running node, with no restart. The record stays, `retracted`, with its provenance kept and `retracted_ns` set. It labels no later classify. Its `learned_<id>` row leaves `modes_list` (`decoder_note`: `row learned_<id> removed: the signature was retracted`).

A row file that was there before the accept, or that has been edited since, is the operator's and stays. So does one that cannot be removed. The call still succeeds, and `decoder_note` warns that the row `now outlives its record`. A capture that cannot be unpinned is a warning there too. Its captures are unpinned unless another accepted or superseded record lists them.

A record not `accepted` is `other` (`signature <id> is proposed, not accepted`). A retracted one is never accepted again, only deleted. Through `ask` without `allow.accept_signatures` the call is refused as `not_allowed`: report it, do not retry. Never retract a signature the request did not name.

### signature_delete

Delete a signature record in any state, its file with it. For an accepted (or superseded) one, what the accept did is undone as `signature_retract` undoes it. What a retract of it could not undo is tried again. The answer is the record as it stood, but for its `decoder_note`. That says what became of its row, and carries any warning (a row that `now outlives its record`), as `signature_retract`'s does. It is gated as `signature_accept` is.

- id: string; an id from `signature list`

JSON: `{"op":"signature_delete","id":"<id>"}`

CLI: `zeta signature delete --id <id>`

Prefer `signature_retract` to take back an accept: it keeps the record. Through `ask` without `allow.accept_signatures` the call is refused as `not_allowed`: report it, do not retry. Never delete a signature the request did not name.

### plan_start

Start `kind` on every channel of the channel plan `plan` (`channel_plans`), or on the channels numbered in `channels`, or on a named `group` of them. Each starts at its channel's `center_hz`, with the plan's `bandwidth_hz`, and `attach` is attached to each started job. Under the source's gate, the steps run in this order:
- Everything is checked first, and nothing has happened yet. An unknown `plan` or channel is `unknown`. A channel listed twice is `other`, and so is a non-attachable `attach`. So is a kind that does not run per channel: `spectrum`, `scan`, `watch`, `identify`, `mix`, an attachable kind.
- A channel where an identical rigid job already runs is `existing`, and skipped.
- With `attach`, its stage must be ready, else the op is refused with the stage's reason.
- The `replace` jobs are stopped.
- One lease decision is taken for the band bounding the channels to start, from the lowest channel edge to the highest. It is checked as a rigid `job_start` of that band would be: inside the capture window, no tune. Outside it, the source is tuned when only elastic jobs hold it. Otherwise it is a `conflict` naming the holders, and nothing starts. A band wider than the source is `out_of_range` on `bandwidth_hz`.
- Each channel is started in channel-number order, inside that capture window. One that fails is listed under `refused` with its error, and the rest go on.

With `attach`, each started job gets one attached, and so does each `existing` one without one. A channel that carries no voice gets none: UHF CB ch22 and ch23, and every ACARS and AIS channel. Its demodulator starts, untranscribed, and a warning names it. A failed attach is that channel's `attach_error`, and the job is kept.

The result has `capture`, and these lists:
- `started`: `channel`, `center_hz`, `job`, `attached`, `attach_error`;
- `existing`: `channel`, `center_hz`, `job`, `attached`;
- `refused`: `channel`, `center_hz`, `error`;
- `warnings`: strings to repeat to the operator, empty when there is nothing to say.

The jobs are ordinary jobs. Running the same request twice starts only what is missing, so nothing doubles.

- plan: string; an id from `channel_plans`
- channels: array or null; channel numbers of the plan (integers), `null` for all (or for `group`'s)
- group: string or null; a group id of the plan from `channel_plans` (`lower40_voice`), in place of `channels`; `null` for none
- kind: string (JobKind: passthrough|spectrum|fm_demod|wfm_demod|am_demod|ssb_demod|aprs_decode|pocsag_decode|rds_decode|acars_decode|adsb_decode|measure|scan|identify|choose|watch|transcribe|mix|capture|packets|service|ais_decode|apt_decode|ble_decode|dfm_decode|dmr_decode|dsc_decode|dvbs_decode|dvbs_ip_decode|dvbt_decode|flex_decode|gsmr_decode|hfdl_decode|ism_decode|lorawan_decode|lrpt_decode|lte_decode|m17_decode|m20_decode|meters_decode|morse_decode|p25_decode|remote_id_decode|rs41_decode|sstv_decode|sstv_fm_decode|tetra_decode|thread_decode|vdl2_decode|video_decode|wefax_decode|wifi_decode|wisun_decode|zigbee_decode|zwave_decode; the built-in kinds and the embedded mode rows, a node's own `schema` adds its operator rows)
- source: string; an id from `source list`
- deviation_hz: integer or null (Hz)
- sideband: string or null
- speech_level: string or null; as on `job_start`, for every channel: `auto` or `off` on a mode with vocoder speech; `null` is the row's default
- attach: string or null
- language: string or null
- replace: array; ids from `job list` (strings), `[]` for none

JSON: `{"op":"plan_start","plan":"uhf_cb_au","channels":null,"group":null,"kind":"passthrough","source":"<id>","deviation_hz":null,"sideband":null,"speech_level":null,"attach":"transcribe","language":null,"replace":[]}`

CLI: `zeta plan start --plan uhf_cb_au --kind fm_demod --source <id> [--channels 1,2,5-8 | --group lower40_voice] [--attach transcribe] [--language de] [--replace ID,ID]`

Check `source_list` first. A scan or a rigid holder elsewhere is a `conflict` naming the holders, with nothing started. `kind` must run on the radio: not `transcribe`, `spectrum`, `scan`, `watch` or `identify`. `deviation_hz` and `sideband` are passed to every start as on `job_start`: `null` is the kind's default, so give 2500 for `fm_demod` on 12.5 kHz channels. `replace` works as on `job_start`.

`attach` is `null` or `transcribe`. It needs a ready stage (a speech backend for `transcribe`): when it is refused, start without `attach`. `language` must be `null` without `attach`. Repeat the `warnings` to the operator. Run the request again to complete a partial set: running channels are `existing`.

Name a group, never a list: "transcribe the lower 40" is `group: lower40_voice`, with `channels: null` and `attach: transcribe`. UHF CB's groups:
- `lower40_voice`: 1-40, less the data channels 22 and 23;
- `upper40_voice`: 41-80, less the reserved 61-63;
- `voice`: both;
- `repeater_outputs`: 1-8 and 41-48;
- `data`: 22 and 23.

`channels` and `group` together are refused, naming the plan's groups. An unknown group is `unknown`, listing them.

### job_list

List the jobs, oldest first. A transient job (a `choose` started with `transient`) is left out unless `all` is true; `job_context` and `job_stop` take its id regardless.

- all: boolean

JSON: `{"op":"job_list","all":false}`

CLI: `zeta job list`

Stopped and failed jobs are kept as history, newest 50 only, and older ones are forgotten with their files. A re-run (the same kind on the same source and band) takes its predecessor's place, rather than a slot of its own. A running job is never dropped. Through `ask` (the agent transport) each record is returned without its `graph`: `graph_get` fetches one.

### job_stop

Stop a job: its record is written `stopped`, and its lease and streams are released. A stop waits at most 5 s for the job's stages to end. A stage still running then is abandoned, and the job's context notes `forced: "a stage did not end within 5 s"`; the stop still succeeds.

- job: string; an id from `job list`

JSON: `{"op":"job_stop","job":"<id>"}`

CLI: `zeta job stop --job <id>`

Stopping a job is the operator's decision: never `job_stop` a job the request did not name, except one you started in this run. That is a job from `job_start`, `plan_start`, `job_attach`, `graph_start` or `bits_start`, or the `verdict.job` of your own `identify` once you have read it. Stop your own `measure` and `identify` leftovers when done.

Through `ask` any other stop needs the run to allow stops, else it is refused as `not_allowed`: report that, do not retry. A job a running controller started (its `owner`: a watch's identify run or its trial) is refused naming the owner: `job <id> is run by <kind> <owner>: stop that job`. It ends with its owner.

A `forced` note in the stopped job's context means one of its stages did not end within the stop's 5 s. Report it to the operator.

### job_restart

Run a stopped or failed job again under its id, from the record `job_list` keeps of it. It keeps its id, so its colour on the page, its transcripts and its Send to group carry on. It is launched as a node restart resumes a job. A handler the policy chose is chosen again, and the graph is expanded again for the capture it gets. The result is the job's id.

`replace` works as on `job_start`. A held source is a `conflict` naming the holders, and an identical job already running is a `duplicate` naming it. A restart that fails changes nothing: the job stays as it ended. The new run starts without the last run's `stopped_after`, `forced` and `input` notes, or the `note: "watch <id> failed"` of a failed watch's bound.

A decoder a `watch` still lists, or a job attached to it, follows the watch's `on_restart`:
- `release`, the default: the job leaves the watch's list and runs as the operator's, noted `released: {from, by: "job_restart", t_ns}`. The watch never stops it, and it no longer counts against `max_decoders`. A decoder's attached jobs go with it, noted the same, and the watch ends its `choose`. A job attached to a decoder that stays the watch's is released alone, and still ends when the watch stops that decoder.
- `keep`: the job stays the watch's, noted `kept_by: <watch id>`. The watch can stop it.
- `refuse`: the restart is refused.

These are refused:
- a running job, or a job a `watch` or an `identify` started;
- a `packets` capture (attach again), a `choose`, or a replay (decode the capture again);
- an attached job whose input is not running;
- a `replace` on a job that holds no radio;
- a job a watch lists under `on_restart: refuse`.

- job: string; an id from `job list`
- replace: array; ids from `job list` (strings), `[]` for none

JSON: `{"op":"job_restart","job":"<id>","replace":[]}`

CLI: `zeta job restart --job <id>`

Use it when the operator asks to run a stopped or failed job again. The job keeps its id, so its transcripts and its colour carry on. Prefer it to a fresh `job_start` of the same band. Read a failed job's reason first: a restart into the same fault fails the same way. A `conflict` or a `duplicate` leaves the job as it ended; `replace` works as on `job_start`, under the same allowance.

A decoder a `watch` still lists follows the watch's `on_restart`. Under `release`, the default, the restarted job is the operator's, noted `released`: the watch never stops it, so it runs until the operator stops it. The jobs attached to a released decoder go with it, noted the same. A job attached to a decoder that stays the watch's is released alone, and still ends when the watch stops that decoder as `lost`. Under `keep` it stays the watch's, noted `kept_by`, and the watch can stop it. Under `refuse` the restart is refused as `job <id> is listed by watch <watch id> (on_restart: refuse): restart the watch, or start a new job`: report that.

### jobs_stop

Stop every running job that matches all the filters given, in one operation: `source`, `kind` and `plan`. Each is `null` for any, and all three `null` is every job. A job matches `plan` when its centre lies on one of that plan's channels; with `group`, on one of that group's channels. A job on no radio (`graph_start`, `bits_start`, a mix) never matches a `plan`.

Elastic jobs (the page's spectrum) are never named: they follow the capture. Nor are jobs another job owns, a `watch`'s or an `identify`'s trial jobs: they follow their owner. Jobs on a radio are stopped first, then those attached to them. An attached job that ended with its input counts as stopped.

The result lists `stopped` (ids) and `failed` (`job`, `error`; the others go on). No match is an empty `stopped`, not an error.

- source: string or null; an id from `source list`
- kind: string or null
- plan: string or null; an id from `channel_plans`
- group: string or null; a group id of `plan` from `channel_plans`: only its channels' jobs; `null` for the whole plan

JSON: `{"op":"jobs_stop","source":null,"kind":null,"plan":null,"group":null}`

CLI: `zeta jobs stop [--source ID] [--kind KIND] [--plan ID [--group ID]]`

One call stops however many jobs match, and the page's elastic spectrum keeps running. `group` (with `plan`) narrows a plan to one of its `channel_plans` groups: "stop the data channels" is `plan: uhf_cb_au, group: data`.

Stopping jobs is the operator's decision. Use it only when the request asks for all of them, or names the source, kind, plan or group. Through `ask` the run must allow stops, else the call is refused as `not_allowed`: report that, do not retry. Report how many stopped, and any `failed`. A mix stops only with no filter, or with `kind: mix`.

### job_context

A job's record: what it is doing now, kept by the job itself (`scan`, `watch`, `identify`, `squelch`, `channel`, ...).

A `scan`'s `scan` key holds `method` (`stepped` or `source`), `steps`, `step_hz`, `dwell_ms` (`dwell_ms_asked`), `average` (`average_asked`), `alternate`, `mask` and `timing`.
- A stepped scan adds `rate_hz`, `bits` and `fallback`: why a source's own sweep was refused at the start.
- A `source` scan adds `bin_hz`, `calibrated` and `waiting`. `waiting` is the source's reason while it refuses a restarted sweep, `null` otherwise. It has no `rate_hz` and no `bits`.

- job: string; an id from `job list`

JSON: `{"op":"job_context","job":"<id>"}`

CLI: `zeta job context --job <id>`

A program row's job also carries its program's record under `external`:
- `external.gain`: `db` (the gain in force), `clipped` (samples over full scale after it) and `level_dbfs` (`null` on silence). A level a row reports from its program is after this gain, never at the antenna.
- `external.rtl_tcp`: `leased_hz`, `delivered_hz`, the client's `requested_hz` and `requested_center_hz`, and `ignored` for a request the bridge did not follow. The bridge serves one client on a loopback port (`$iq_port`). When the input ends the bridge closes its socket. A client that exits on that close still ends the run normally, whatever its status.
- `external.status`: the mapped fields of the last poll and `at`, the time it answered. A failed poll is noted once and never fails the job. The first good answer clears the note (`failed: null`, with `recovered_at`); a run that never answers keeps it.
- `external.artefacts`: `missing` and `last_missing` for files a line named but the store never took, and `left` when a sweep was cut short and files remain.

A job that stops by itself reads `stopped`, with `ended: "the program finished"` in its context, when its block sets `ends: true`. Its lease is released, and it is neither resumed at a restart nor recovered after a source fault. Report that as the program's own end, not a fault. A non-zero exit is still `failed`, but for a client that exits after the rtl_tcp bridge closed.

### iq_read

Save a selection into the burst store. It writes the whole ring bandwidth over the span as a SigMF pair. It also writes a `capture_list` record (`capture` in the answer), whose band is the selection's. So `capture_classify` and `capture_decode` read the selection from it. It expires under the burst policy (`--bursts-keep-mb`, `--bursts-keep-days`) unless pinned. The file is labelled with the ring's centre, and the selection band must lie inside the ring's band.

- selection: object (Selection: source, span{start_ns,end_ns: integer (ns since epoch)}, center_hz, bandwidth_hz)

JSON: `{"op":"iq_read","selection":{"source":"<id>","span":{"start_ns":1760000000000000000,"end_ns":1760000001000000000},"center_hz":144800000,"bandwidth_hz":12500}}`

CLI: `zeta iq read --source <id> --start-ns 1760000000000000000 --end-ns 1760000001000000000 --center-hz 144800000 --bandwidth-hz 12500`

Its recording goes into the burst store, and counts against `--bursts-keep-mb` like any capture. It writes the ring's whole width, whatever the selection's band. So a long span on a wide capture expires the oldest unpinned captures to make room, the operator's included. Read only the span you need.

### stream_list

List the streams: id, kind and provenance.

One is always the node's own `ops` event stream, with provenance source `node` and no `job`. A mix's streams have source `node` too, with their `job`. The `ops` stream holds one event per applied operation, with its outcome and caller (`transport`: `local`, `http`, `ui` or `agent`). It is logged after the operation completes.

One more per source is its feed: kind `event`, provenance that source, and no `job`. It holds every event frame of every job on the source, each with its own `job`, `channel` and span, spectrum rows excepted. `stream_tail` a feed to see what a radio is doing in one call.

JSON: `{"op":"stream_list"}`

CLI: `zeta stream list`

### stream_tail

Collect frames from a stream until `max_frames` (1..=1000) arrive or `timeout_ms` (1..=10000) passes, whichever is first; frames published before the call are not seen. Frames skipped because the caller fell behind are dropped and counted in the result's `missed`.

- stream: string; an id from `stream list`
- max_frames: integer
- timeout_ms: integer

JSON: `{"op":"stream_tail","stream":"<id>","max_frames":1,"timeout_ms":5000}`

CLI: `zeta stream tail --stream <id> --max-frames 1 --timeout-ms 5000`

### graph_get

- job: string; an id from `job list`

JSON: `{"op":"graph_get","job":"<id>"}`

CLI: `zeta graph get --job <id>`

### graph_put

Replace a job's graph; restarts a running job under the same id with the new graph. A job a controller started (its `owner`) is refused naming the owner, as on `job_retune`.

- job: string; an id from `job list`
- graph: object (Graph: id, nodes[Node: id, kind, params], edges[Edge: from, to, kind])

JSON: `{"op":"graph_put","job":"<id>","graph":{"id":"<id>","nodes":[{"id":"<node-id>","kind":"passthrough","params":{"kind":"iq"}}],"edges":[]}}`

CLI: `zeta graph put --job <id> --file graph.json`

Fetch the current graph with `graph get`, edit it, and put it back. Stage kinds and their params are listed under Stage kinds below, and by `schema`.

Some puts keep the job re-expandable: a later capture change (another rate after a restart) re-expands it, with the new values carried. Those are the puts that change only these:
- a demodulator's `squelch`/`squelch_db`;
- its guard's `guard_hz`/`guard_db`/`channel_hz`;
- its audio: `denoise`, `audio_lowpass_hz`, `deemphasis_us`, `wfm_demod`'s `stereo`;
- the channel node's `wide_hz` (or `deviation_hz`/`sideband`).

Any other change launches the graph as stored from then on.

### graph_start

Start a job from a graph whose first node has no inputs: `capture_in`, `stream_in` or `mix`. The record's kind is `graph`, and its source `node`. Its band is the first `capture_in`'s first capture's, or 0/0 without one, so the page can place it. It takes no lease, and tunes nothing.

A first node that takes input is refused, and so is a node with an unfed input (no edge into it): `other`, naming the node. A `capture_in` whose capture is not in the store is `unknown`, naming `captures[<i>]`.

It launches the graph as stored, as after a `graph_put`. It is persisted and resumed like any job, after the jobs on a radio. A `capture_in` job whose capture was expired since fails `capture <id> not found`. It has no band to retune. The result is the job's id, as `job_start` answers.

- graph: object (Graph: id, nodes[Node: id, kind, params], edges[Edge: from, to, kind])

JSON: `{"op":"graph_start","graph":{"id":"<id>","nodes":[{"id":"<node-id>","kind":"passthrough","params":{"kind":"iq"}}],"edges":[]}}`

CLI: `zeta graph start --file graph.json`

### bits_start

Work a capture's bits. It takes every capture of the named capture's `set`, in time order, and starts `capture_in → resample → <demod> → clock_recover → slicer → bit_view`. The chain comes from the named capture's feature record, and each `null` is taken from the features:
- `modulation` is one of `fsk`, `psk` and `ook`, from the layer-1 label: `fsk` and `fm` give `fsk`, and `psk` and `ook` give themselves.
- `symbol_rate_baud` and `order` come from the record. `order` is 2 when it has none: fsk takes 2 or 4, psk 2, 4 or 8, and ook 2.

The capture is resampled to about 8 samples per symbol for fsk and ook. For psk it is resampled to the smallest multiple of 4 times the baud that also covers a carrier offset of 2000 Hz. The coarse estimate is unambiguous only within the rate over twice the order. The rate is moved to one the resampler serves exactly.

A signal off the capture's centre can have a recorded band reaching past the resampler's passband. That is its offset plus half its `bandwidth_hz`, over 0.45 times that rate. It is then shifted to its recorded `center_hz` first, unless layer 1 labels the capture `noise`. The chain is then `capture_in → channel [→ resample] → <demod> → ...`.

The `channel` stage sits at the measured centre, with the measured bandwidth × 1.25. That is at least 4 × the baud, and at most what the capture holds about that centre: its rate less twice the shift. Its output rate is the capture rate over a whole divisor, and the resampler follows unless that is already the chain rate.

4-fsk and ook take the `early_late` clock. fsk's demodulator is given the record's measured `tone_spacing_hz`, and tracks the tones itself when the record has none. `capture_in` loops, paced, with a 500 ms pause between passes, and the job runs until stopped.

These are refused with `other`:
- a field neither the request nor the features give: `no symbol rate measured; give symbol_rate_baud`, `no modulation measured (label <x>); give modulation`;
- a rate the capture cannot hold, at least 4 samples per symbol: `symbol_rate_baud <r> needs <n> Hz; the capture holds <rate> Hz`. A rate of 0 is `symbol_rate_baud: at least 1`.
- a measured centre the capture holds under 4 × the baud about: `the measured centre <c> Hz leaves <room> Hz of the capture <lo>..=<hi> Hz about it, under the <floor> Hz the chain needs (4 x <baud> Bd)`;
- a set whose captures differ in rate or centre: `capture <id>: <rate> Hz differs from <first>'s <rate> Hz`.

An unknown `capture` is `unknown`.

The record's kind is `bits`, its source `node`, and its band the capture's. `job_context.bits` is the plan:
- `captures`, `modulation`, `symbol_rate_baud`, `order`, `tone_spacing_hz`, `rate_hz` and `bandwidth_hz`;
- `center_hz`, the centre the chain runs on, and `shift_hz`, its offset from the capture's;
- `padded_bandwidth_hz`, the channel band uncut, and `clamped`, whether it was cut to the capture;
- `channel_rate_hz`. It is `null`, and `padded_bandwidth_hz` `null` too, when the chain does not shift.

The slicer's `bits` events are on `job_context.slicer.stream`, and `bit_view`'s latest hypotheses in `job_context.bit_view`. Change a running chain with `graph_get`, edit, `graph_put`. The result is the job's id, as `job_start` answers. One-shot `--then-tail` tails the `bits` events. The agent's own `bits_start` jobs count as jobs it started.

- capture: string
- modulation: string or null
- symbol_rate_baud: integer or null
- order: integer or null

JSON: `{"op":"bits_start","capture":"<id>","modulation":null,"symbol_rate_baud":null,"order":null}`

CLI: `zeta bits start --capture <id> [--modulation fsk|psk|ook] [--symbol-rate-baud N] [--order N] [--then-tail MAX_FRAMES,TIMEOUT_MS] [--keep]`

### capture_decode

Replay a stored IQ capture into a decoder mode's graph: check a decoder against a recording, or compare two handlers on the same one. The whole set of `capture` is replayed once, paced in real time, each capture in start order. It goes into the mode row `kind`, expanded for the capture's centre, width and sample rate (no channel bank), behind a `capture_in` node.

The job is leaseless: it holds no lease, tunes no radio, and its record's source is `node`. Its kind is the mode's id and its band the first capture's. `handler` and `handler_named` are as `job_start` writes them, and its `replay` field is the capture named. `job_context.replay` gives these:
- `capture`, and `captures`, the set's ids by start time;
- `source`, the radio that recorded it;
- `start_ns`, the first capture's start, and `end_ns`, the last one's end.

Every decoded event (each event a decoder gives in the mode's envelope) carries `replay: <capture>`, and the recording's own times (`t_ns`). Its events go only to the `replay` feed, never to a radio's feed. That is the event feed of the source `replay`, a name no radio can take. They are also in `events.log`, under the job's id and marked `replay: true`, with the recording's time as the line's `t_ns`. The job ends `stopped` once the set has played and the decoder has drained, and never resumes.

A job attached to it (`job_attach`) is a replay too. Its `replay` is its input's, and its events go only to the `replay` feed. No transcript of it reaches `transcripts.log`, no mix reads it, and it never resumes. The result is the job's id, as `job_start` answers.

These are refused, with nothing started:
- an unknown `capture` is `unknown`, naming the known ones;
- a `kind` that is no mode row is `<kind> has no handlers`;
- a handler that is not ready, or lacks packets when asked, is refused as by `job_start`: `<mode>: handler <id> is unavailable: <reason>`, `<mode>: handler <id> outputs no packet`, `no_handler`;
- a mode the recording cannot hold is refused by its expansion. That is `out_of_range` on `bandwidth_hz`, for a band narrower than the mode's handler needs, or wider than its channel rate.
- a mode whose band meets none of its `band.range_hz` is `<kind> works <lo>–<hi>[, …] MHz; the recording is <lo>–<hi> MHz`. A recording cannot be moved.
- an option the row's `decoder.options` does not declare, or a value it does not take, is refused as `job_start` refuses both;
- a replay of the same recording (any capture of its set), mode, handler and resolved options (decision 14) while one runs is a `duplicate`. It names the capture asked for: `capture <id> is already replaying as <kind> via <handler>: job <job>`. One that differs only in an option's value runs beside the first.

- capture: string; an id from `capture list`: its whole set is replayed, from the first capture
- kind: string; a mode row's id (`modes list`), not a built-in job kind
- handler: string or null; a handler id of the mode (`modes list`'s `handlers[].id`); `null` for the handler policy's choice
- options: object or null; the row's or chosen handler's `options`, each with its default; the resolved values are part of the replay's identity
- packets: boolean; `true` writes the handler's packets to a capture file from the recording's first sample (it must output `packet`); `false` for none

JSON: `{"op":"capture_decode","capture":"<id>","kind":"aprs_decode","handler":null,"options":null,"packets":false}`

CLI: `zeta capture decode --capture <id> --kind aprs_decode [--handler ID] [--option NAME=VALUE]... [--packets]`

### knowledge_lookup

Band-plan allocations in `region` and known signatures overlapping the band, from every registered knowledge provider.

- region: string; free-text region code such as `AU`
- center_hz: integer (Hz)
- bandwidth_hz: integer (Hz)

JSON: `{"op":"knowledge_lookup","region":"AU","center_hz":144800000,"bandwidth_hz":12500}`

CLI: `zeta knowledge lookup --region AU --center-hz 144800000 --bandwidth-hz 12500`

Three providers answer:
- the built-in seed signatures;
- `catalogue`, the 594-signal iNTERCEPT catalogue (Apache-2.0). It gives one signature per frequency range of each signal overlapping the band. Its `bandwidth_hz` is the signal's widest bandwidth, and `modulation` the first it lists.
- `learned`: the operator's accepted signatures (`signature_accept`) whose band overlaps, with `tier: learned`.

Every signature also carries `order`, `tone_spacing_hz`, `burst` (`duty`, `burst_ms`, `period_ms`), `sync` (the framing's sync word, hex), `encoding`, `crc`, `confidence` and `tier`. Each is `null` for the seed and the catalogue. So is what a learned record lacks: a features-only one has no `sync`, `encoding`, `crc` or `decoder`.

A learned signature is the operator's own description of a signal heard before, not a decode. `classify` and `identify` label a later match `learned <name>`, at layer 2, with confidence the record's times its score. That is consistent with that signal, never proof of it.

A signature's `decoder` is the id of the mode (`modes_list`) that proves it: the `kind` to start on the band to decode it. `null` means no mode row proves it yet. `classify` runs only the modes with a quick attempt as decode-to-identify: APRS, POCSAG, ACARS, RDS, AIS, and frame rows with `identify.quick: frame`.

The built-in three have no allocations. With `--knowledge-acma` a fourth provider, `acma`, answers with the register's plan services and assignments overlapping the band. Each has licensee, site, distance and bearing from the station, power, role, the decoded emission designator and `reach`. `reach` says whether a signal from that site can plausibly arrive here. It needs the station (`station set`): without one it gives no distances.

One register lookup gives the rows, the reach, and the answer's `status` and `as_of` (the register data's date). `status` is one of these:
- `ok`: every register query answered, so no assignment means nothing is licensed there;
- `partial`: `failed` names each register query that failed, and why. With `candidates` among them, the licences could not be listed, which is not "nothing licensed".
- `unreachable`, with its `reason`: no allocations at all, which says nothing about the band.

`status` and `as_of` are `null` when no provider describes the band.

### origin_lookup

The licensed transmitters a signal can come from, scored against the band and modulation, seen from the source's vantage. Give `job`, or `source`, `center_hz` and `bandwidth_hz`, never both.

- job: string or null; an id from `job list`
- source: string or null; an id from `source list`
- center_hz: integer or null (Hz)
- bandwidth_hz: integer or null (Hz)
- modulation: array or null

JSON: `{"op":"origin_lookup","job":"<id>","source":null,"center_hz":null,"bandwidth_hz":null,"modulation":null}`

CLI: `zeta origin lookup --job ID | --source S --center-hz N --bandwidth-hz N [--modulation fm,fsk]`

Anything but the two forms is refused: `origin_lookup: give job, or source, center_hz and bandwidth_hz`.

By job, the band is the job's. An attached job's is its input's, and a `bits` job's is its capture's, seen from the capture's source. `modulation: null` is read from the job:
- a decoder row's `modulation` labels (`modes_list`);
- a demodulator's kind: `fm_demod` reads `fm`, `am_demod` `am`, `ssb_demod` `ssb`, `wfm_demod` `wfm`;
- a `bits` chain's demodulator (`fsk`, `psk`, `ook`);
- else none.

The answer is also published as one `origin` event on the job's event stream, so on its source's feed and in `events.log`. It is kept as `job_context.origins`, the last answer only. A `bits` job's `origin` event stays on the job's own stream, not on a radio's feed or in `events.log`. A `mix`, `spectrum` or `scan` job has no band, and is refused naming the kind.

By band, a band of no width is refused (`origin_lookup: a band of no width`). The answer is returned only: nothing is published or kept, and `modulation: null` reads as unknown. The op never measures, so run `classify` on the band to score against a measurement.

The answer's `origins` holds at most 50 lit sites, best first, each `{allocation, score, agree, terms, confirmed, heard}`:
- `allocation`: the register row, as `knowledge_lookup` gives it;
- `score`: 0..1, the sum of `terms`, or 1 once `confirmed` by a decoded identity;
- `agree`: `fits`, `disagrees` or `unknown` (no designator, or no label).

The `terms`:

| Term | Score |
|---|---|
| `width` | 0.4 when the row's width is 0.5-1.5 times the band's, 0.2 within 0.25-4, and 0.1 for a row with no width. Each is scaled by how far inside the band the row's centre sits: in full on the band's centre, falling to 0 for a row that only overlaps the band's edge. So the on-channel site scores above its neighbours. |
| `modulation` | 0.4 when the designator fits a label, 0 when it disagrees, 0.2 unknown. |
| `reach` | 0.2 at the station, falling linearly to 0.1 at the reach limit, and 0 beyond; 0.1 with no distance. So the nearer of two otherwise equal sites scores higher. |

`from` is where the query was made from. It is `{lat, lon, kind: station}` for a local radio or a recording. For a remote source (a KiwiSDR) with a `position` (`source_list`), it is `{lat, lon, kind: source, source}`. The rows are then cut to the reach around that receiver, and the distances and bearings are from it, not the station. `from` is `null` with `from_note` saying why: `no station set`, or `remote source without a position`. There is then no reach cut: the rows are the nearest in frequency across the region.

The answer also has:
- `providers`: the providers asked;
- `register_rows`: the rows the register returned, `null` with no register attached;
- `receivers` and `plans`: the rows seen and not scored;
- `register_status`: the status of the register answer the origins were scored from, `{state, reason, failed}`. It is `ok`, `partial` naming the failed register queries, or `unreachable` with the reason. It is `null` when no provider describes the band, and in an answer kept before it was carried.

The `origin` event carries the answer's fields, with `job` and a `summary`. The summary reads `<n> sites on <MHz> MHz: <licensee>, <site> <d> km <agree> <score>; ...`. With no site lit, it is one of these:
- `register unreachable: <reason>`;
- `register could not list licences: <reason>; partial answer: <query>, ... failed`, when its `candidates` query failed;
- `no licensed transmitter on <MHz> MHz`;
- `register gave no rows`;
- `no register provider`.

A job whose mode row declares `subject.identity` confirms a lit site itself: `aprs_decode` matches `src` against the `callsign`, the SSID stripped. One of its events can carry a callsign equal to a kept origin's, trimmed and case ignored. That origin then gets `confirmed` `{field, value}` and score 1, and `job_context.origins` is updated. The `origin` event is published again, with `summary` `confirmed <value>: <licensee>, <site>`. A callsign matching no origin changes nothing, as many stations share a channel. Only origins already kept are matched, so look the job up first.

`heard` is `null` or `{last_ns, grade}`. It is set only for a job whose mode row declares `subject.station`:
- `vdl2_decode`: a ground station's own frames, named by `icao`; any other frame's `dst` names the station it is sent to.
- `acars_decode`: an uplink is a station's own frame, anonymous `*`.

`grade` is `from` when any station's own frame was heard on the channel. Else it is `to`: an aircraft heard here is talking to a station of that address.

A heard site means the register's transmitter is on air on this channel. Or it means an aircraft heard here is talking to a station of that address. The site is consistent, but which co-sited transmitter it is stays unknown. It is still not `confirmed`, and the score is never changed by it. `from` is stronger evidence than `to`: the station itself was received, not only an aircraft addressing it.

The answer and the `origin` event also carry `stations`, the job's tally: `{key: {from, to, first_ns, last_ns}}`. It counts the frames the station sent, and the frames addressed to it; `last_ns` is stream time, the wall time on a live radio. The `summary` then reads like `2 ground stations on <MHz> MHz: <key> heard <n> frames, <key> addressed by <n> frames; <sites>`. The anonymous station `*` (a row whose uplinks carry no station identity, ACARS) reads `uplinks heard <n> frames`. A count of one reads `1 frame`.

The tally is flushed at the run's end and seeded at launch, so a restart continues the counts. The same tally is kept as `job_context.stations`. It is written at once on a new station, or on a station's first own frame. Otherwise it is written about once a minute, whether or not a lookup has run. So a fresh `origin_lookup` with `job` answers `heard` and `stations` at once. The band form has no job, and reports neither.

A lit site is a hypothesis, not an identification. Report it as "consistent with Example Water Authority at Example Hill", never "it is", unless `confirmed`.

### register_site

Every channel a licence register holds at one of its sites, read from the register now.

- provider: string; a register's provider name (`acma` with `--knowledge-acma`)
- site_id: string; an allocation's `site_id` (from `knowledge_lookup` or `origin_lookup`)

JSON: `{"op":"register_site","provider":"acma","site_id":"<id>"}`

CLI: `zeta register site <provider> <site_id>`

The answer holds these:
- `provider` and `site_id`;
- `channels`, by frequency. Each has a `channel`, `licence_no` and `licensee`, `null` where the register holds none. The `channel` holds `center_hz`, `bandwidth_hz`, `role` (`tx` or `rx`) and `emission`, as the register stores it.
- `as_of`: the register's data date.

It reads the register live, every call, so it costs a register lookup. It needs the register attached: `--knowledge-acma`, provider `acma`. `site_id` is an allocation's `site_id`, from `knowledge_lookup`, `origin_lookup`, or a register answer's candidate `site.id`; never invent one. An empty `channels` means the register holds nothing at that id, not that the register failed.

These are refused:
- a provider the node does not have is `unknown`: field `provider`, with `known` listing the registers it has;
- an id that is not a register id (1-64 letters, digits, `/`, `_`, `.` or `-`) is `other`, beginning `site_id:`. It is refused before the register is asked.
- a register that fails or does not answer is `other`, beginning `register_site: <provider>:` with the reason. Report it as the register being unreachable, never as an empty site.

### channel_plans

The channel plans the node knows, each with its channels expanded and sorted by frequency.

JSON: `{"op":"channel_plans"}`

CLI: `zeta plans [--plan ID]`

The plans:
- `uhf_cb_au`: Australian UHF CB, 80 channels, two rasters 12.5 kHz apart;
- `acars_vhf`: the seven VHF ACARS channels, 130.025-131.825 MHz, 10 kHz each;
- `ais_vhf`: the two AIS channels, 161.975 and 162.025 MHz, 25 kHz each.

Name a channel by its number to the user ("ch20"). Start jobs at its `center_hz`, with the plan's `bandwidth_hz`.

### modes_list

The decoder modes the node knows, one row each: `modes/*.json` built in, then the operator's `--modes-dir`. They are sorted by id, and narrowed to `family`, `state` and `role` when given (`null` for any). A request without `family`, `state` or `role` reads each as `null`.

- family: string or null
- state: string or null
- role: string or null

JSON: `{"op":"modes_list","family":null,"state":null,"role":null}`

CLI: `zeta modes list [--family F] [--state S] [--role decoder|demodulator]`

Each row has these fields:

| Field | What it holds |
|---|---|
| `id` | The `kind` a decoder job starts with. |
| `name` | The row's name. |
| `label` | The row's short label: the layer-2 label its proof produces (`RDS`, `APRS`). A demodulator row's is its layer-1 label (`wfm`). `""` from an older node. |
| `builtin` | For a demodulator row, the built-in kind it runs: `wfm_demod` for the built-in row and every variant of it. A riding row's `rides.with` names it. `null` for a decoder row. |
| `family` | One of `tv`, `broadcast`, `aviation`, `maritime`, `satellite`, `two_way`, `cellular_rail`, `pagers`, `iot`, `weather_science`, `amateur_digital`, `amateur_voice`, `hf_utility`, `general`. The `family` filter takes the same. |
| `band` | `bandwidth_hz`, the band the decoder expects; well-known `centers_hz`; `min_hz`, the narrowest band it accepts, or `null`; `range_hz`, where identify and classify try it. `range_hz` is one span `[lo, hi]`, a list of spans `[[lo, hi], ...]`, or `null` for anywhere. A row of one span is always written `[lo, hi]`. |
| `modulation` | The layer-1 labels it presents as. |
| `decoder_kind` | `graph` (run in-process), `program` (an external decoder), `frame` (an in-process frame chain), `packets` (an in-process parser of a parent job's packets) or `builtin` (a demodulator the node runs itself). `null` for a row with no decoder of its own, which only a handler file's entry runs. |
| `file` | `modes/<id>.json` for a built-in row, the path for an operator row. A broken row's `file` is the file to fix. |
| `program` | The program a program row runs. |
| `checked` | UNIX seconds at which `zeta modes check` last passed the row on this host, with every handler found. `null` if never, or for a graph or frame row with no handlers. |
| `subject` | The event field naming what events are about, its table columns, and how the page folds it. `null` for none. |
| `role` | `decoder`, or `demodulator` for a built-in `fm_demod`, `wfm_demod`, `am_demod` or `ssb_demod` row. A demodulator row carries no decoder, and a `width_rule`. |
| `state`, `reason` | `state` is ready, broken or unavailable; `reason` is `null` when ready. A broken row's `reason` names the field (`<field>: <error>`); an unavailable one names the program it lacks. |
| `missing` | On a ready row: the optional programs it runs without, each `<program>: missing (<hint>; <url>) — <what is lost>` (`voice silent` for a vocoder). `[]` when it lacks none. |
| `outputs` | The stream kinds a job of the row emits: `event`, `audio`, `packet`, `artefact`. Empty for a broken row. |
| `handlers` | Every handler of the mode (below). |
| `handler` | The handler the policy would pick now; `null` when none is ready. |
| `voices` | The voices a job of the row has beside its main audio stream, each on an audio stream of its own (a DMR row's `slot1` and `slot2`). `[]` for a row with one voice. |
| `access` | `'restricted'` on a row whose events carry content a later access control can gate (pager text). Such events carry `access: 'restricted'`. |
| `rides` | `{with, stream}` on a decoder row that rides a demodulator's IQ or a job's packets, `null` on the rest (below). |
| `content` | `'network_traffic'` on a row that carries data-network traffic, `null` on the rest (below). |

A row listing `audio` in `outputs` gets play and Transcribe on the page, and `job_attach` can attach `transcribe` to its job. A row listing `packet` publishes each frame it decodes as a packet, beside its event. That is an AX.25 frame for `aprs_decode`, and the frame's bytes for a frame row. Those are the frames a `job_attach` of `packets` captures. A graph row's outputs are its terminal stages'. A program row's are `event`, plus `artefact` when its block keeps files, and a frame row's `event` and `packet`.

`handlers` lists the row's own handler first. That is `builtin` for a graph or frame row, named `built-in`. For a program row it is its first program's file name, such as `dump1090`. A row with no decoder of its own has no own handler. Then come each handler file's handlers (`--handlers-dir`), by id. Each handler has:
- `id`: what `job_start`'s `handler` and `handler_policy_set` take;
- `name`, `in_process`, `outputs`, `state` with `reason`, `missing`, `program` and `file`;
- `checked`: for a handler file's handler, from `zeta modes check --handler <id>`;
- `extra`: the event fields that handler adds beside the row's;
- `options`: the options a `job_start` on the handler can set, each with its default (below). `{}` when it declares none.

With more than one handler, the mode's own fields summarise them:
- `state` is `ready` when any handler is.
- `program`, `reason` and `missing` describe the handler that `handler` names, or the row's own when none is ready.
- `outputs` is the union over the ready handlers. A capture is possible on the mode, but not on every job of it: a job's outputs are its own handler's.
- `checked` is the row's own.

A row with no decoder of its own (`decoder_kind` `null`) is `ready` while one of its handler files' handlers is. Otherwise it is `unavailable`, with `reason` `no decoder of its own, and no handler for it is ready`. Then comes `; <id>: <reason>` for each of its handlers, such as the missing program. Its `outputs` are its ready handlers' (`[]` with none). A start of it always runs, and records, one of them.

`voices` is what `job_attach`'s `stream` can name, and marks the rows that `job_start`'s `audio_policy` applies to.

`rds_decode` has `rides` `{with: ["wfm_demod"], stream: "iq"}`. `with` names built-in demodulator kinds. Each matches the built-in row and every operator variant whose `builtin` is that kind. `stream` is `iq`: the demodulator's channelised IQ at its centre, width and rate. `audio` is reserved, and refused until a row needs it.

A row can also ride a job's packets. Its `rides` is `{with: [<mode ids>], stream: "packet"}`, and its decoder is `{"kind": "packets", "parser": <name>}`. The parser runs in process, in `zeta-ext`. Attach it with `job_attach` to a running job of a listed mode.

That job's handler must give packets: otherwise the attach is refused as `job <id> runs handler <h>, which gives no packets`. A `job_start` of such a row is refused, naming `job_attach`. The rider ends with its job, and follows it through a retune or a recovery.

A row that rides IQ needs an in-process graph whose root `channel` node has one leaving edge, of kind `iq`. A demodulator row, a program row or any other graph is broken, naming `rides`.

An IQ riding row's proof answers the demodulator, with the row in `choice.job.attach`. A job of it attaches to a running demodulator (`job_attach`). An IQ riding row started by hand runs as its own job, as before. 

A packet riding row has no proof of its own: `rides.stream: packet` gives it no demodulator to answer for, so a choice never proves it. It is proved only by attaching it to a running job with `job_attach`. A `job_start` of it by hand is refused, naming `job_attach`. Its handler files never ride. It takes no `identify.quick`: a quick test would prove a row no `job_start` can run.

Its `test` is a list of packet files, `{"kind": "pcap", "cases": [{"path": "<file>", "link_type": 127, "parent": "wifi_decode", "expect": {...}, "within_ms": N}]}`. A case's file is a classic pcap, or pcapng of one section and one interface. `parent` is one of `rides.with`. `zeta modes check` runs each case through a job of its `parent`, with the rider attached. The file's packets are held until the rider reads them, and the rider's event is compared with `expect`. Every case must pass, and a failure names the case's file.

A file that is not there is skipped (a failure with `--strict`). A file whose link type is not the case's fails, naming both numbers.

`content` says what the row carries. Nothing reads it yet, and it is not put on events. A job of such a row has `content` in its `job_context` from launch, and a packet file of its job records it.

On the CLI:
- `--family` and `--state` narrow the list.
- `zeta handlers list` prints one line per handler of each mode, `<mode> <id> <state> <outputs>`, then `checked=<UNIX seconds>` when a check passed it. It lists this machine's rows and handler files, or with `--node` the serving node's (its programs and checks).
- `zeta modes check [ID] [--strict] [--handler H] [--keep DIR]` runs each row's test on a node, over a synthesised capture (a packet rider's over its pcap cases). It is local only, not with `--node`. It prints `<id>: ok`, `<id>: fail: <reason>` or `<id>: skipped: <reason>`. A row with no test, or with its program missing, is skipped; `--strict` makes that a fail. It exits 0 when no row failed.
- `--keep DIR` leaves each capture a test ran on in `DIR`, passed or failed, as `<id>.sigmf-data` and `<id>.sigmf-meta`, listed in `DIR/kept.json`.
- With `--handler H`, it runs the test of each mode that has handler `H` (of `ID` only, when given), by a job of that handler. A handler file's result is printed and recorded as `<id>@<H>`.
- A row with no decoder of its own is checked by the handler the policy picks, printed and recorded the same way. It is `<id>: skipped: no decoder of its own and no handler ready` when none is ready.

#### Frame rows

A row with `decoder.kind: frame` decodes framed bursts in-process, with no program. Its `decoder` names these:
- the demodulator, `demod: {modulation, symbol_rate_baud, order, tone_spacing_hz}`. `modulation` is `fsk`, `psk` or `ook`. `order` is 2 when left out; 2 or 4 for fsk, 2, 4 or 8 for psk, and 2 for ook. `tone_spacing_hz` is `null` for the demodulator's own estimate.
- the `framing`: the `frame_decode` stage's params (under Stage kinds), that is sync, length, CRC, line code, whitening and bit order;
- the `parser`: `opaque`, the default, gives the frame's bytes as they are.

A job of the row runs `channel → resample → <demod> → clock_recover → slicer → frame_decode`, on a band no narrower than `band.min_hz` (else `band.bandwidth_hz`). It publishes one event per cut frame (`sync`, `length_bytes`, `bytes` in hex, `crc_ok`, `payload`), under the row's `protocol` and `summary`. `clock_recover`'s `timing` events go on a separate output.

With `identify: {proof: field, field: crc_ok, quick: frame}`, a CRC-clean frame proves the row. `classify` runs the chain over the span, with evidence `frame <n> B, <crc> ok (<ok>/<frames>)`; a framing without a `crc` never proves. `identify` runs the row as a child job. `quick: frame` is refused on any other row, and a frame row's `quick` is `frame` or `null`. A bad framing leaves the row broken, naming `decoder.framing.<field>`.

`zeta modes check` checks a frame row over the `framing` synthesiser family: `test: {kind: synth, family: framing, modulation, symbol_rate_baud, deviation_hz, frames, body_bytes, framing, repeat, expect: {crc_ok: true}, within_ms}`.

### themes_list

The themes the page can use, one row each (built-ins, then the operator's `--themes-dir`), sorted by id.

JSON: `{"op":"themes_list"}`

CLI: `zeta themes list`

Each row has these fields:
- `id`, `name`, `description` and `builtin`;
- `color_scheme`: `dark` or `light`, `null` for a broken theme;
- `replaces_builtin`: an operator theme with a built-in's id;
- `file`: `themes/<id>` for a built-in, the folder's path for an operator theme;
- `state`, ready or broken, with `reason`: `null` when ready. A broken theme's `reason` names the field, `<field>: <error>`.

A theme is a folder holding `theme.json`, an optional `style.css`, and the fonts and images it names. On the CLI, `zeta themes list`.

### set_list

The named sets the node knows (`sets/*.json` built in, then the operator's `--sets-dir`), sorted by id. A set names the jobs of a daily setup by radio role, never by source. `radios` holds each role, with a `note` saying what radio it needs. Each `members` entry is a `job_start` or `plan_start` (`op`) of a `kind` on a role, with a one-line `summary`.

A set that does not parse or validate is `broken`, with its `reason`: `<field>: <error>`, such as `members[0].params.hold_ms: ...`. It never stops the node. An operator set with a built-in's `id` replaces it. A broken one that meant to is listed as `<id>@<file name>`, and the built-in stays in force. A member's kind need not be a ready row here: a set can name a decoder this host lacks.

`running` is the set's running instance, `null` when it does not run. It holds `radios` (the source each role runs on), `since_ns`, and one `members` entry per job it started. Each entry has `id` (the member), `job`, and `state`: the job's state, `ended` once it no longer runs. An instance none of whose jobs runs reads `null`.

JSON: `{"op":"set_list"}`

CLI: `zeta sets`

Read it before naming a set: set ids, their roles and members come from here, and it only reads. A set that does not load is `broken`, and names the field: report it, never work round it. `running` says whether a set runs, on which sources, and each of its jobs' state (`ended` for one stopped or failed since).

### set_start

Start a named set from `set_list`: each member on the source its role is mapped to. There is one lease decision per source, as `plan_start` takes for one source. The steps run in this order.

First, everything is checked. An unknown `set` or member id is `unknown`. A broken set is `other`, and so is a role a chosen member uses that `radios` leaves out (`radios.<role>: unmapped`). So are two roles on one source whose members that source cannot capture at once. An unknown source is `unknown` on `radios.<role>`. A set that already runs on another mapping is `other`: `set_stop` it first.

A role mapped to `null` gets a source, roles in the file's order. It gets the first source, in `source_list` order, that `source_free` lists for the band bounding the role's members. No other role of the request can name that source. While the set runs, that is the source the set runs that role on.

When none is free, it is a `conflict`: `source` is the first source covering the band, and `holders` every covering source's holders. Its `options` first holds `radios.<role>: no free source covers <center> Hz ± <half> Hz; busy: <id> (holders [...]), ...`. Then comes `unpin source <id> (source_unpin)` for each pinned one. When no source covers the band at all, it is `other` with that text.

These members are set aside, and the rest go on; a role left with no member is neither tuned nor in the result:
- a member whose kind is a mode row that is not ready: `refused` `other`, `<state>: <reason>`;
- a member whose kind this node does not know: `refused` `unknown` on `members[<i>].kind`;
- a `watch` member whose `params.modes` names a row this node cannot run, or one wider than its band: `refused` `other`, `members[<i>].params.modes[<j>]: ...`.

A `plan_start` member whose `attach` stage is not ready starts without it, and a warning says so: `members[<i>]: <attach>: <reason>; started without attach`.

Second, the band bounding each source's members is checked against the source's ranges (`out_of_range` on `radios.<role>`). Third, the gates of every source in use are taken in source-id order, and held to the end.

Fourth, a member whose identical rigid job already runs is `existing`; for a `plan_start` member, that is per channel. A `watch` member is `existing` only when that watch's `detect` params are the member's `params`. A key either leaves out is compared at its default. A watch on its band with another policy is `other` (`watch <id> holds this band with other policy; stop it or graph_put it`), with nothing started. A `watch` member starts with its `params` on its `detect` node, with no restart.

Fifth, the `replace` jobs, each holding one of the sources in use, are stopped. Sixth, every source is decided before any is tuned. A `conflict` on any source is the whole answer, naming the role and the source (`radios.<role> (<source>) is held by [...]`). Nothing is then tuned or started anywhere. Otherwise each source is leased, and tuned when needed, for its bounding band.

Seventh, the members start source by source, in the set's role order, each inside its capture window. A member's own failure is its `refused` entry. Eighth, the instance is recorded (`set_list.running`), and `attach` follows each started channel.

The result has `radios` (each role's `source` and `capture`), and these lists:
- `started`: `member`, `channel` for a plan member, `center_hz`, `job`, `attached`, `attach_error`;
- `existing`: `member`, `channel`, `center_hz`, `job`, `attached`;
- `refused`: `member`, `channel`, `error`;
- `warnings`.

Running the same request twice starts only what is missing.

- set: string; an id from `set_list`
- radios: object; each role of the set (from `set_list`) to an id from `source list`
- members: array or null; member ids of the set (strings), `null` for every member
- replace: array; ids from `job list` (strings), `[]` for none
- prefer: array

JSON: `{"op":"set_start","set":"airband","radios":{"second":"<id>","wide":"<id>"},"members":null,"replace":[],"prefer":[]}`

CLI: `zeta set start --set airband [--radio wide=<id>,second=<id>] [--members acars,adsb] [--replace ID,ID] [--prefer ID,ID] (no --radio: every role null, the node picks, trying --prefer first)`

One call starts a whole set: never start its members by hand. Map every role the chosen members use to a source from `source_list` that can capture the role's band; the role's `note` says what it needs. Or map it to `null` to let the node pick, and report the picks from the result's `radios`. A `null` role keeps the source it picked while the set runs.

A `null` role goes first to the sources `prefer` lists, in order. It takes the first that is free for its band beside the roles already on that source. So several roles share one preferred radio's capture window when their bands fit it. A role none of them can take gets the first free source. Through `ask` the run fills `prefer` with the request's default radio, then its radios in preference order. It completes `radios` with the set's own roles, so send every role as `null` unless the request names a radio for it.

A watch member on a band another watch holds with another policy is `other`, naming that watch. Report it: never stop or `graph_put` that watch unasked. A `conflict` names the role and the source with the holders, and nothing started anywhere. A `null` role the node could not fill is a `conflict` too, with `options[0]` `radios.<role>: no free source covers ...`. Report it: the operator decides, and `members` narrows the next request to what is free. `replace` works as on `job_start`: only jobs the request names, or any the run allows.

Read the four lists:
- `started`;
- `existing`: already running, skipped;
- `refused`: a member this node cannot run (`unavailable` or `unknown`, such as a decoder whose program is missing), or a start that failed. The others went on.
- `warnings`: repeat them.

A set's watch member decodes every channel of a span. Its `job_context.watch` (`cap`, `known`, `cooled`) and `decoding` events say how: see "Decoding every channel of a band" in the field craft. Run the set again to complete a partial set: running members are `existing`.

### set_stop

Stop the jobs of a set's running instance that still run, and drop the instance. Those on a radio stop first, then those attached to them. Jobs the instance did not start are left alone.

The result lists `stopped`, `ended` and `failed`. `ended` holds jobs that no longer ran when asked, such as one stopped by hand. `failed` holds `job` and `error`, and the others go on. When a stop fails the instance is kept, so a second `set_stop` can finish it. A set that does not run stops nothing.

- set: string; an id from `set_list`

JSON: `{"op":"set_stop","set":"airband"}`

CLI: `zeta set stop --set airband`

Jobs started by hand on the same radios keep running. Stopping a set is the operator's decision. Use it only when the request names the set, or you started it whole in this run. A `set_start` that answered `existing` members leaves `set_stop` to the operator. Through `ask` the run must allow stops, else the call is refused as `not_allowed`: report that, do not retry. Report how many stopped, those that had already `ended`, and any `failed`.

### modes_show

One mode's row as loaded, with its `state` and `reason`.

- id: string; an id from `modes list`

JSON: `{"op":"modes_show","id":"<id>"}`

CLI: `zeta modes show <id>`

The answer's `row` is the full row:

| Field | What it holds |
|---|---|
| `band` | As in `modes_list`. |
| `decoder` | The decoder graph or program block. An audio program row adds its `demod` and `input.container`. `null` for a row with no decoder of its own, whose handler files' entries decode it. |
| `decoder.args` | Placeholders: `$port`; `$rate_hz`; `$center_hz`; `$center_khz`, the centre in kHz, an integer when it divides, else up to three decimals; `$fifo`; `$iq_port`, the loopback port the node serves the band's `cu8` iq on, the way `rtl_tcp` does (`input.via: rtl_tcp`); `$packet_port`, the port of a `packets` block's `tcp` output; `$bandwidth_hz`, the job's band width in Hz, a whole number; `$opt.<name>`, the option of that name (`options`, below). |
| `decoder.options` | The options a `job_start` of the row can set, read as `$opt.<name>`. `{}` for none. |
| `decoder.output.fields` | Each event field <- the JSON pointer(s) into the program's JSON line it is read from. Unmapped rows emit the line as is. |
| event schema, `summary` | The `summary` template: `{field:.N}` and `{field:+.N}` format numbers. |
| `identify` | The identify rule. |
| catalogue ids | The catalogue entries the row lists. |
| `subject` | `key`, `name`, `waterfall` (`summary` or `fold`), `columns` (of `field`, `label` and `unit`), `heading`, `label` and `identity`. |
| `subject.identity` | How a subject matches the licence register: `{field, register, strip}`. The event `field`'s value, after `strip` (`ssid` removes an AX.25 `-N`; `null` for nothing), confirms a kept origin whose `register` field (only `callsign`) equals it. `null` for none. |
| `subject.merge` | The event fields whose equal values mean the same subject across rows sharing `subject.name`, so the page draws one table. `[]` for none. |
| `subject.merge_skip` | Field = value pairs naming the subjects that keep a row of their own, such as a VDL2 ground station. `{}` for none. |
| `subject.station` | `{when, key, addressed}`, below. `null` for no stations. `origin_lookup` reads it. |
| `position` | The event fields of a fix, added to each event as `position: {lat, lon, alt_m}`. `alt_unit` `ft` converts a feet field. |
| `derive` | A list of `{when, from, extract, into}`, below. `[]` for none. |
| `time` | The event field whose ISO 8601 UTC time becomes `t_ns`. |

Each is `null` for none, unless the table says otherwise.

In `subject.station`, an event matching every `when` pair is a data link's fixed station's own frame. It is named by its `key` field (`null`: the anonymous `*`). Any other event's `addressed` field names the station it is sent to. So it should be a station identity, never a per-aircraft field, since every distinct value becomes a key of the tally.

In `derive`, the event fields `into` are filled from the text of field `from` by the named extractor. That happens only on events matching every `when` pair. It is skipped whole when any `into` field already holds a value, so a decoder's structured fix always wins. `acars_position` is the one extractor, giving `lat`, `lon` and `alt_ft`.

Beside `row`, the answer has its `state`, `reason`, `file`, `program`, `checked`, `missing`, `voices`, `outputs`, `handlers` and `handler`, each as in `modes_list`. `missing` is the optional programs a ready row runs without, `[]` for none.

An unknown id is an `unknown` error (`field: "id"`), listing the known ids in `known`. Take ids from `modes list`, never invent them.

### modes_reload

Read the mode rows and handler files again, and look up their programs again, with no restart. It reads the built-in rows, the operator's `--modes-dir` (the learned rows with it) and `--handlers-dir`, as a start does. Each program is looked up again, and each version a file names is asked again. A file that does not load is listed `broken`, as at a start, and never fails the reload. A configured directory that cannot be read loads as empty, and `report` names it first. A missing one is named only when the rows in force held a file of it.

Running jobs are not touched: each keeps the graph it was started with, even on a row the reload removed. A job started after the reload reads the new rows, and so does one restarted or relaunched after it. A job whose row was removed is the exception: a restart or relaunch runs the graph it was started with, as a node start does. A program row's job then fails in its stage with `unknown mode <id>`. Named sets are not read again here.

The answer lists the row ids `added`, `removed` and `changed`. `states` holds each row and handler whose state changed: `mode`, `handler` (`null` for the row as `modes_list` reports it), `was`, `now` and `reason`. A handler new to a row has `was` `null`, and one the row lost has `now` `null`. `report` holds the lines a start prints: each broken file, then each program found or missing.

JSON: `{"op":"modes_reload"}`

CLI: `zeta modes reload`

After a program is installed, or a row or a handler file edited, call `modes_reload`, then read `modes_list`. It starts and stops nothing, so a run needs no allowance for it. Report what `states` says moved, with its reason. A `broken` row's line in `report` names the file to fix. On the CLI, `zeta modes reload`, with `--node` for a serving node; a one-shot beside a running `zeta serve` is refused.

### handler_policy_set

Rank the handlers of mode `mode`, or with `mode: null` of every mode (the node-wide ranking). The ranking feeds the policy that picks a mode's handler (`modes_list`'s `handler`). Among the mode's ready handlers, the policy orders them so:
- one lacking an output the start needs is passed over;
- then the mode's ranking leads;
- then the node-wide one, only for a handler giving every output the row's own decoder gives. One giving less (an events-only handler on a voice mode) is ordered as if the ranking did not name it.
- then an in-process handler goes before a program;
- then the row's own goes before the handler files' (by id).

`order` lists handler ids (`modes_list`'s `handlers[].id`), first preferred. An id it leaves out goes after those it names, and an empty `order` clears that ranking. A ranked handler that is not ready is passed over, never an error.

It is checked before anything is written. A `mode` naming no mode is `unknown` on `mode`. An id the mode has no handler of (with `mode: null`, every mode) is `unknown` on `order`, listing the ids it has. The policy is kept in `handler-policy.json` in the state directory across restarts. The result is the whole policy as stored.

- mode: string or null; a mode id from `modes list`; `null` for the node-wide ranking
- order: array; handler ids of the mode (`modes list`'s `handlers[].id`), first preferred; `[]` clears the ranking

JSON: `{"op":"handler_policy_set","mode":"adsb_decode","order":["dump1090"]}`

CLI: `zeta handlers policy set --mode adsb_decode dump1090 [HANDLER]... (no --mode: the node-wide ranking; no handlers: clears it)`

The ranking is the operator's choice, as a job is. Set it only when the request asks for it. Through `ask` the run needs `allow.handler_policy` (`zeta ask --allow-handler-policy`); else the call is refused as `not_allowed`: report the ranking you would set, do not retry. Read the ids from `modes_list`'s `handlers` first, and report the policy it leaves. It changes which handler a later start with `handler: null` runs: a set's, a watch's and an identify's decoders included. It never changes a running job's.

Rank such a handler (one lacking an output the row's own decoder gives) for the mode, or name it in `job_start`'s `handler`, to run it. Nothing is excluded, and it still runs when it is the only one ready. Nothing says a node-wide ranking was passed over: the result is the policy as stored. So report what a plain start runs from `modes_list`'s `handler`, not from the ranking. A capture needs no ranking: start the job with `needs: ["packet"]`.

### handler_policy_get

The handler policy: `modes`, each mode's ranking by mode id (`{}` for none), and `all`, the node-wide ranking (`[]` for none).

JSON: `{"op":"handler_policy_get"}`

CLI: `zeta handlers policy get`

What `modes_list`'s `handler` is chosen from. A mode with no ranking of its own, and no node-wide ranking, runs an in-process handler before a program. It runs the row's own before a handler file's.

### choice_policy_set

Change the choice policy. Give exactly one of `lease` and `policy`: both, or neither, is `other`.
- `lease` (`share` or `widen`) changes only step 3's lease setting, and keeps every other value. The node merges it into its current policy.
- `policy` replaces the whole value.

The value holds these:
- per surface (`menu`, `watch`, `agent`, `client`), how far a `choose` goes: the `default` step when none is asked for, never past `cap`. Both are 1 to 3, with `default` at most `cap`. A surface left out takes its built-in ceiling.
- `lease`: whether step 3 can `widen` a held capture, or only `share` a running one;
- the trial `budget`: `trial_s` and `concurrent` at least 1, and `slice_s` above 0;
- `confidence_stop`: `null` for none, else 0 to 1.

It is checked before anything is written: a value that fails is `other`, naming the surface or field. The policy is kept in `choice-policy.json` in the state directory across restarts. The result is the policy as stored.

- policy: object (ChoicePolicy: budget{concurrent,slice_s,trial_s}, confidence_stop, lease, surfaces{}) or null
- lease: string (LeaseSetting: share|widen) or null

JSON: `{"op":"choice_policy_set","policy":null,"lease":"widen"}`

CLI: `zeta choice policy set --lease share|widen (the lease alone), or --file policy.json (the whole policy)`

The policy is the operator's choice, as a job is. Set it only on the operator's word, never to get a deeper trial for yourself. Give `lease` alone for the common change. Give `policy` alone to replace the whole value: read `choice_policy_get` first, and send it back with the one change.

The surfaces are `menu` (the page's box menu), `watch`, `agent` (you) and `client` (the CLI, HTTP and MCP). For each, `default` is the step taken when none is asked for, and `cap` the deepest step it can ask for. A request past the cap runs to the cap and says `not tried: capped at step <n> for <surface>`.

`lease` `share` lets step 3 use only a running capture that covers the band. `widen` also lets it grow a held capture without moving any holder's band. `budget` holds `trial_s`, the seconds in all; `concurrent`, the trials at once; and `slice_s`, the seconds of the ring one trial replays. A value that fails is refused naming the surface or field, and nothing is written.

### choice_policy_get

The choice policy as stored (the built-in one when never set).

JSON: `{"op":"choice_policy_get"}`

CLI: `zeta choice policy get`

The policy a choice reads: the ceilings, the lease setting and the trial budget. Read it before telling the operator why a choice stopped at a step.

### classify

Run every registered classifier over the selection's band and span of the source ring (no upstream features).

- selection: object (Selection: source, span{start_ns,end_ns: integer (ns since epoch)}, center_hz, bandwidth_hz)

JSON: `{"op":"classify","selection":{"source":"<id>","span":{"start_ns":1760000000000000000,"end_ns":1760000001000000000},"center_hz":144800000,"bandwidth_hz":12500}}`

CLI: `zeta classify --source <id> --start-ns 1760000000000000000 --end-ns 1760000001000000000 --center-hz 144800000 --bandwidth-hz 12500`

#### Layer 1

Layer 1 labels the measured band: `wfm`, `fm`, `am`, `ssb`, `fsk`, `psk`, `ook`, `carrier`, `noise` or `unknown`. An `ssb` label's evidence gives the dial frequency. A window whose carrier is off for part of it (a key-up, a key-down, a drop-out) is labelled over the on-time it was measured over.

`features.duty` is the on share, and the evidence ends `over <on> s of <window> s`. The channel noise's share is taken out of the envelope (`<cv> beyond the noise's at <snr> dB`). So a keyed FM over reads `fm` (or `fsk`), and an over in a pause with no modulation `carrier`. A weak or fading one reads `unknown`, and none of them reads `am`.

`features` is layer 1's measurement as fields: `bandwidth_hz`, `center_hz`, `snr_db`, the burst shape and `symbol_rate_baud`. When measured, it also has `power99_hz` (the width holding 99 % of the power), `audio_rms_hz` (the audio's rms deviation) and `ssb: {sideband, dial_hz}`. It is `null` when layer 1 could not measure the band.

#### Layer 2

Layer 2 first sweeps the decoder modes (`modes_list`) as decode-to-identify; the demodulator rows (`role: demodulator`) are never in it. Each ready or unavailable row is scored against the layer-1 measurement:
- 0.4 for the measured centre within `band.bandwidth_hz` of one of its `band.centers_hz`. For a row that lists no centres, the centre must be inside one of its `band.range_hz` spans. A row with neither always scores it. A row with a `range_hz` is not tried at a centre outside every span and away from its centres.
- 0.3 for a measured bandwidth within 0.5-1.5 times its `band.bandwidth_hz`;
- 0.3 for the layer-1 label in its `modulation`;
- plus its best catalogue score (below).

The best 5 are considered in score order; ties go by `identify.priority` (highest first), then `family`, then `id`. A graph row with no quick attempt (`m17_decode`) is not considered at all, since only `identify` can try it. A row whose `identify.when_named` is true (`dvbs_ip_decode`) is passed over unless the caller names it. That holds for this sweep, for `identify`'s own choice of rows, and for a `watch` with default modes. A caller names it in a `watch`'s `modes`, a set or plan member, or the `candidates` a watch hands its identify run. A job started by hand is unchanged.

A row that cannot be proved in a trial (`identify.proof: none`, as `apt_decode` says) is passed over always, and naming it changes nothing.

`tried` lists those 5 as `{mode, score, outcome}`. `outcome` is one of these:

| `outcome` | Meaning |
|---|---|
| `proved` | Its quick decode passed its CRC/BCH check. |
| `no_frame` | Tried, nothing decoded. |
| `skipped_span` | The span is shorter than the row's `identify.min_span_ms`, 1000 ms for the built-in rows. |
| `skipped_quick` | The row has no quick attempt. A program row such as `adsb_decode` is tried only by identify, never by `classify`: use `adsb_decode`. |
| `skipped_band` | The selection is narrower than the row's `band.min_hz`, else its `band.bandwidth_hz`: `rds_decode` needs 150000 Hz, `adsb_decode` 2000000. On a whole block the measured occupied band counts, read as 150000 Hz once it reaches 100000. |
| `unavailable` | Its program is missing. |

A proof adds a layer-2 label named by the row's `label` (`APRS`, `POCSAG`, `ACARS`, `RDS`, `AIS`), at confidence 1.0, with evidence `decode <mode>: ...`. A protocol is labelled only then. A `no_frame` does not prove the protocol absent: perhaps the span held no frame.

Layer 2 also adds up to three signal names from the catalogue, with evidence `catalogue <id>: ...`. Each scores 0.4 for the measured centre lying in one of the signal's frequency ranges, which is required. It adds 0.3 for a matching bandwidth (required for signals wider than 50 kHz), and 0.3 for a matching layer-1 modulation. Layer 3 is an empty slot.

#### The answer

The result is `{labels, tried, allocations, origins, register, features, choice}`. `origins` is `origin_lookup`'s answer for the band, scored on the measured layer-1 label (`[]` when none). `register` is the register's whole answer for the band (`null` when no provider describes it). `allocations`, `origins` and `register` are read from one register lookup per run.

`register` holds these fields:

| Field | What it holds |
|---|---|
| `provider`, `region` | The provider that answered, and the region. |
| `status` | `state` `ok`; `partial`, with the queries that failed in `failed`; or `unreachable`, with its `reason`. |
| `as_of` | The register's data date: quote it. |
| `plan` | The band plan segments and their services. |
| `candidates` | The candidates in rank order (below). |
| `area_candidates` | Area-wide licences. |
| `matched`, `truncated` | How many assignments matched, before the cap, and whether the list was cut to it. |
| `assumptions` | The assumptions the estimate used. |
| `verdict` | The node's reading of the answer against the measurement (below). |

Each candidate holds:
- a `device`, its `site`, `licence` and `holder`;
- the `geometry` from where it was heard: `distance_km`, `bearing_deg` and `horizon_km`;
- the `expected` reception: path `mode`, `level_dbm`, `in_range` (`yes`, `no` or `possible`) and the `unknown` inputs;
- `related` channels, for the top three;
- `network_sites`: how many of the answer's sites send the same thing on the frequency. Over 1 is a same-frequency network, whose sites the register cannot tell apart. Name the count and the site's `polarisation`, instead of naming one site as the source.

The verdict's `kind` is one of these:

| `kind` | Meaning |
|---|---|
| `agrees` | A candidate in range fits the measured width and modulation. |
| `disagrees` | Candidates are in range, and none fits. The summary names what is licensed and what was measured. In an `identify` verdict whose decoder proved, the comparison is with what was decoded instead: the row's `modulation`, and the width the proving event names as `bandwidth_hz` when it has one. The first-layer measurement has no label for many signals, and under-reads a wide flat one. |
| `unlicensed` | No candidate is in range. The summary gives the band's primary services, and how many area-wide licences cover it. |
| `unknown` | The register could not be asked. Nothing is known, which is not the same as nothing licensed. |

The verdict's `weak` is true when range cannot be bounded: a skywave band, or no position to measure from. Its `summary` is one plain line.

An `expected` level is the register's estimate from its records and the `assumptions`, never a measurement: say "expected about -95 dBm". The node measures only a signal-to-noise ratio, so the verdict does not compare levels. A row's `power_w` is the transmitter's power, and `eirp_w` its radiated power. Each is `null` when the register holds none. A broadcast licence holds only the EIRP: say "50 kW EIRP", never "0 W". `knowledge_lookup` and `origin_lookup` rows carry both, with `expected_level_dbm`; sites that tie on score are ordered by it, strongest first.

#### The choice

`choice` is the one job the band answers: `{job, row, step, settled, evidence, runner_up, could_prove, not_tried, reason, steps_run}`.
- `job` is `{kind, center_hz, bandwidth_hz, params, attach}`, what to `job_start`: `kind`, and centre and width as given. `params` holds `deviation_hz`, `sideband` and the row's other defaults. `attach` holds the rows to `job_attach` to it once it runs: `[]` but for a proved rider.
- `row` is the mode row it is of, `step` 1, and `steps_run` `[1]`.
- `settled` is one of `proved`, `best_guess` or `cannot_tell`.

A row a quick decode proved wins (`settled: proved`), with the row's own width on the measured centre. A proved row that rides with a demodulator (`modes_list`'s `rides`: `rds_decode` with `wfm_demod`) answers that demodulator instead, `settled: proved`. It is sized by the demodulator's width rule on the measured centre, and no narrower than the rider's `min_hz`. `job.attach` is then `[<rider>]`, and `evidence` holds the rider's `decode <rider>: <summary>` line (a station's name). The rider is never its demodulator's runner-up, and stays in `could_prove`. A row that rides a job's packets is no candidate at all: `job_attach` to a job that gives packets proves it.

Start the job, then `job_attach` each `attach` row to it. On a broadcast station, start the answer's `wfm_demod` and attach `rds_decode`, never `rds_decode` alone. Only a proved rider is in `attach`: attach another ready rider to a running demodulator by hand (`job_attach`).

Otherwise the demodulator row whose `modulation` holds the label is the job (`settled: best_guess`). That is `fm_demod` for `fm`, and for an `fsk` no wider than 25000 Hz; or `wfm_demod`, `am_demod` or `ssb_demod`. Each is sized and centred by its `band.width_rule`, and given its `decoder.params` (`modes_show <id>`).

The emission expected at the measured centre weighs against the label. The register expects one through its `tx` licences whose band holds the centre, by their designator's letter. A plan expects one through a voice channel of an FM plan of the station's region at the centre. An FM plan is one with a `deviation_hz`, and its `no_voice` data channels do not count. A demodulator row that serves an expected emission is a candidate though it does not serve the label, only where it fits the measured width.

When no expectation at the centre agrees with the label, the label's term counts at `contradicted` of itself. `contradicted` is in `weights.json`: a factor from 0 to 1, 0.15 embedded, which a file without the key takes. So `am`, `carrier` or `unknown` on a channel licensed or planned as FM answers `fm_demod`. An `am` read on a channel licensed as AM still answers `am_demod`. The evidence then has `register: <designator> expected here (layer 1 read <label>)` or `plan: <id> is an FM plan (layer 1 read <label>)`. The register and a plan only rank: the answer is still `best_guess`, and decoder rows rank as before.

With no demodulator for the label (`ook`, `psk`, a wider `fsk`), the best ready decoder row that fits is the job. It is still `best_guess`: say it is not proved. Otherwise it cannot tell: `job: null`, and `reason` says why. The reasons are `the band holds noise only`, `no row serves <label>`, `layer 1 did not measure the band`, and `no row the capture holds serves <label>`. The last comes when the rows that would serve it reach past the capture.

The centre is the measured one (the dial for `ssb_demod`), never a channel raster's. A channel plan of the station's region at the centre gives `fm_demod` its deviation. It also gives the channel's width, when the measured width is under the row's floor and not trusted.

`evidence` holds `<source>: <line>` lines: `layer 1: <label> <width> Hz`, `plan: <id> deviation <d>`, `register: <designator> expected here (layer 1 read <label>)`, `plan: <id> is an FM plan (layer 1 read <label>)`, `decode <row>: <summary>`, and `catalogue: <name>`. A `catalogue:` line is for a catalogue entry the row lists. A catalogue name only ranks: it never proves a row, nor overturns the label.

`could_prove` lists, in score order, the ready decoder rows that could still prove the band: start one, or `identify`, to try. Each fits the label and the measured width, and the capture holds its own trial band (the row's width on the measured centre). The selection need not be as wide as a row's channel. For `unknown` the label is waived. A ready decoder row is listed when its width window holds the occupied width, `power99_hz` or the selection's width. It is tried, but never made the `best_guess` job, so the answer stays `cannot_tell` (or a demodulator by the expected emission) with `could_prove` filled.

`runner_up` (`{job, row, evidence}`, or `null`) is the first of them when it scores within the weights table's margin of the demodulator, else the next demodulator row. `not_tried` lists `{row, reason}`. A fitting row that is not ready is `not tried: <row> is not ready: <reason>`. One whose band the capture does not hold is `not tried: the capture does not hold <row>'s <width> Hz here`.

Report a `best_guess` as what to listen with, never as an identification. `capture_classify` answers `choice: null`.

On the CLI, `zeta classify` prints a line on stderr before the JSON answer: `choice: <kind> <center> Hz <width> Hz (<settled>, step 1)`, or `choice: cannot tell: <reason>`. A job that attaches riders adds ` + <row>` for each of its `attach` rows: `zeta job attach --kind <row> --job <id>` once the job runs. A second line, `step 2 did not run: <reason>`, comes when the answer holds a step skipped whole.

#### Ring errors

A span older than the source's ring fails `ring`, with `detail.cause` `too_old` and `detail.earliest_ns`, the ring's first retained sample. `source_list` gives its `ring.seconds`. Re-issue on a span at or after it, never guess. A span that crosses a gap in the capture fails `ring` with `detail.cause` `gap`, `detail.gap_start_ns` and `detail.gap_end_ns`: re-issue on one side of it.

### host

The node's measured view of its host.

`cpu` holds `model`, `cores`, `threads` and `features`: those present of `sse4_2`, `avx`, `avx2`, `fma`, `avx512f` and `neon`.

`av` is what the trials found of the picture pipelines a service's picture runs on, `null` on a node with no trials. It holds these:
- `program`, and its version;
- `probed`: when the trials last finished. It is `null` while they run again, or with `--av-no-trial`.
- `devices`: each render node's `device` path, `driver` and `state`. The state is `free`, `busy`, `reserved by the operator`, or why the node cannot open it.
- `pipelines`: each row on each device it can use, or on the CPU. A row has `ok`, `reason`, `output`, `sources` (with `speed` and `cpu` per generated source), `proven`, `running` and `full_at`.
- `order`: the rows a service is placed on, best first;
- `notes`: an `--av-reserve` entry that matches no device, or that the record was read from the cache, on a one-shot command.

The record names devices by path and driver. It holds nothing about the network or the station.

- probe: boolean

JSON: `{"op":"host","probe":false}`

CLI: `zeta host [--probe]`

Read it before starting several services (`job_attach` of `service`) at once. `av.order` is where each new picture goes: first the row with room. A row's `running` and `full_at` say how many it holds.

Say what it says in words, with device paths as given:
- the first rows of `order`, and where they run;
- a device `reserved by the operator`: never opened, by the node or by you;
- a device's `state` or a row's `reason` as it stands, such as `the node's account may not open <device> (permission denied; ...)`. Pictures then go to the CPU rows. When it adds that the process was started before the account joined the group, the operator restarts the node's service, nothing else.
- `its device was lost under a service (...)`: no service is placed there until the next trial.

Repeat every `notes` entry: an `--av-reserve` entry that matches no device holds nothing.

`probed` `null` with rows `not tried: the node runs with --av-no-trial` is a node that never measures. Its `order` is the operator's `--av-prefer`, then `jpeg`. `probed` `null` otherwise is a trial running, at start or because a reload changed the picture rows. Services are placed by the last record meanwhile.

`probe: true` runs the trials again, and waits for them: tens of seconds with the host busy. After 25 s it answers with `probed` `null`, and the trials go on: read `host` again later. Probe only when the operator asks, or after a card was freed or its group changed.

On the CLI without `--node`, the record is read from the state directory's cache when it holds one, and a note says so. `av` is `null` otherwise. `--probe` there is refused, because the trials must run in the serving node's own process.

### schema

JSON: `{"op":"schema"}`

CLI: `zeta schema`

## Stage kinds

A graph node's `kind` names one of these. Its `params` must match the listed fields; an optional field can be left out, and then takes its default.

### acars_decode

- inputs: iq
- outputs: event

### adsb_decode

- inputs: iq
- outputs: event, packet

### ais_decode

- inputs: iq
- outputs: event

### am_demod

- inputs: iq
- outputs: audio, event
- params.audio_rate_hz: integer
- params.denoise: boolean (optional, default false)
- params.squelch: boolean (optional, default true)
- params.squelch_db: integer or null (optional, default null)

### aprs_decode

- inputs: audio
- outputs: event, packet

### av_decode

- inputs: ts
- outputs: video, video, audio, event
- params.service: integer
- params.name: string
- params.video: boolean
- params.video_codec: string or null (optional, default null)

### bit_view

- inputs: event
- outputs: event
- params.window_bits: integer (optional, default 65536)

### burst_capture

- inputs: iq
- outputs: event
- params.allocations: any (optional, default null)
- params.bandwidth_hz: integer or null (optional, default null)
- params.bursts: integer (optional, default 32)
- params.post_ms: integer (optional, default 20)
- params.pre_ms: integer (optional, default 20)
- params.signal: any (optional, default null)
- params.timeout_ms: integer (optional, default 120000)
- params.watch: string or null (optional, default null)
- params.whole: boolean (optional, default false)
- params.window_ms: integer (optional, default 2000)

### capture_in

- inputs: 
- outputs: iq, event
- params.captures: array
- params.lead_ms: integer (optional, default 0)
- params.loop: boolean (optional, default false)
- params.loop_pause_ms: integer (optional, default 500)
- params.realtime: boolean (optional, default true)

### channel

- inputs: iq
- outputs: iq
- params.center_hz: integer
- params.bandwidth_hz: integer
- params.out_rate_hz: integer
- params.wide_hz: integer or null (optional, default null)

### clock_recover

- inputs: audio
- outputs: audio, event
- params.symbol_rate_baud: integer
- params.algorithm: string (Algorithm: mm|gardner|early_late) or null (optional, default null)
- params.loop_bw: number (optional, default 0.01)
- params.max_ppm: integer (optional, default 2000)

### composite_decode

- inputs: audio
- outputs: video, event
- params.report_s: integer (optional, default 5)
- params.scale: string (Scale: full|half|quarter) (optional, default "full")
- params.standard: string (StandardChoice: auto|pal|ntsc) (optional, default "auto")

### correlate

- inputs: event
- outputs: event
- params.pattern: string
- params.bits: integer
- params.max_errors: integer (optional, default 0)

### denoise

- inputs: audio
- outputs: audio

### detect

- inputs: event
- outputs: event
- params.attach: array (optional, default [])
- params.capture: any (optional, default null)
- params.confirm_ms: integer (optional, default 0)
- params.cooldown_ms: integer (optional, default 30000)
- params.dc_mask_hz: integer (optional, default 25000)
- params.decode_on: string (DecodeOn: capture|free) (optional, default "capture")
- params.edge_mask: number (optional, default 0.05)
- params.energy_db: number (optional, default 30.0)
- params.gone_ms: integer (optional, default 30000)
- params.hold_ms: integer (optional, default 120000)
- params.max_decoders: integer (optional, default 16)
- params.modes: array or null (optional, default null)
- params.on_restart: string (OnRestart: release|keep|refuse) (optional, default "release")
- params.on_signal: string (OnSignal: identify|choose) (optional, default "identify")
- params.on_unknown: string (OnUnknown: report|capture) (optional, default "report")
- params.persist_ms: integer (optional, default 3000)
- params.prefer: array (optional, default [])
- params.probation: boolean (optional, default true)
- params.seed_known: boolean (optional, default false)
- params.sink: any or null (optional, default null)
- params.sondehub: any (optional, default null)
- params.spurs_hz: array (optional, default [])
- params.threshold_db: number (optional, default 6.0)
- params.width_hz: array (optional, default [4000,30000])

### dmr_decode

- inputs: iq
- outputs: event, audio, audio, audio
- params.audio: string (AudioPolicy: first_active|follow|all) (optional, default "first_active")
- params.level: string (Levelling: auto|off) (optional, default "auto")
- params.level_max_cut_db: number or null (optional, default null)
- params.level_max_gain_db: number or null (optional, default null)
- params.level_target_rms: number or null (optional, default null)

### external_decode

- inputs: iq, audio
- outputs: event, packet, ts
- params.mode: string
- params.options: object (optional, default {})

### fft

- inputs: iq
- outputs: event
- params.size: integer
- params.window: string (Window: hann|rect)
- params.average: integer or null (optional, default null); `scan` only, sweeps averaged (1-64)
- params.bin_hz: integer or null (optional, default null); `scan` only, the bin width asked of a source that sweeps for itself
- params.bits: integer or null (optional, default null); `scan` only, bits per sample, one of the source's depths
- params.dwell_ms: integer or null (optional, default null); `scan` only, in ms (1-5000)
- params.edge_mask: number (optional, default 0.0)
- params.method: string or null (optional, default null); `scan` only, `stepped` or `source`; `null` lets the node choose
- params.notch_hz: integer (optional, default 0)
- params.row_frames: integer or null (optional, default null)
- params.rows_per_s: integer (optional, default 20)

### frame_decode

- inputs: event
- outputs: event, packet
- params.sync: object (Word: hex, bits)
- params.length: any
- params.bit_order: string (BitOrder: msb|lsb) (optional, default "msb")
- params.crc: any or null (optional, default null)
- params.encoding: string (LineCode: nrz|nrzi|manchester|differential) (optional, default "nrz")
- params.max_errors: integer (optional, default 0)
- params.preamble: object (Word: hex, bits) or null (optional, default null)
- params.whitening: any (optional, default "none")

### frame_parse

- inputs: event
- outputs: event
- params.parser: string

### fsk_demod

- inputs: iq
- outputs: audio
- params.symbol_rate_baud: integer
- params.order: integer (optional, default 2)
- params.tone_spacing_hz: integer or null (optional, default null)

### m17_decode

- inputs: iq
- outputs: event, audio
- params.level: string (Levelling: auto|off) (optional, default "auto")
- params.level_max_cut_db: number or null (optional, default null)
- params.level_max_gain_db: number or null (optional, default null)
- params.level_target_rms: number or null (optional, default null)

### measure

- inputs: iq
- outputs: event
- params.bandwidth_hz: integer or null

### mix

- inputs: 
- outputs: audio, event
- params.sources: array or null
- params.muted: array (optional, default [])

### nbfm_demod

- inputs: iq
- outputs: audio, event
- params.deviation_hz: integer
- params.audio_rate_hz: integer
- params.audio_lowpass_hz: integer or null (optional, default null)
- params.channel_hz: integer or null (optional, default null)
- params.deemphasis_us: integer or null (optional, default null)
- params.denoise: boolean (optional, default false)
- params.guard_db: integer or null (optional, default null)
- params.guard_hz: integer or null (optional, default null)
- params.squelch: boolean (optional, default true)
- params.squelch_db: integer or null (optional, default null)

### ook_demod

- inputs: iq
- outputs: audio
- params.symbol_rate_baud: integer

### p25_decode

- inputs: iq
- outputs: event, audio
- params.level: string (Levelling: auto|off) (optional, default "auto")
- params.level_max_cut_db: number or null (optional, default null)
- params.level_max_gain_db: number or null (optional, default null)
- params.level_target_rms: number or null (optional, default null)

### packet_capture

- inputs: packet
- outputs: 
- params.job: string
- params.center_hz: integer
- params.mode: string or null
- params.access: string or null
- params.content: string (Content: network_traffic|broadcast) or null (optional, default null)
- params.handler: string or null (optional, default null)

### packet_rider

- inputs: packet
- outputs: event
- params.parser: string

### passthrough

- inputs: iq, audio, video, text, event, sink, packet
- outputs: iq, audio, video, text, event, sink, packet
- params.kind: string (StreamKind: iq|audio|video|text|event|sink|packet|ts|artefact)

### pocsag_decode

- inputs: iq
- outputs: event

### psk_demod

- inputs: iq
- outputs: audio
- params.symbol_rate_baud: integer
- params.loop_bw: number (optional, default 0.02)
- params.order: integer (optional, default 2)
- params.rolloff: number (optional, default 0.35)

### rds_decode

- inputs: iq
- outputs: event

### resample

- inputs: iq
- outputs: iq
- params.out_rate_hz: integer

### sink_sondehub

- inputs: event
- outputs: 
- params.callsign: string
- params.alt_m: number or null (optional, default null)
- params.batch_ms: integer (optional, default 5000)
- params.lat: number or null (optional, default null)
- params.lon: number or null (optional, default null)
- params.url: string (optional, default "https://api.v2.sondehub.org/sondes/telemetry")

### slicer

- inputs: audio
- outputs: event
- params.chunk_bits: integer (optional, default 4096)
- params.constellation: string (Constellation: bpsk|qpsk|8psk) or null (optional, default null)
- params.differential: boolean (optional, default false)
- params.levels: integer (optional, default 2)
- params.mapping: string (Mapping: natural|gray) (optional, default "natural")

### ssb_demod

- inputs: iq
- outputs: audio
- params.sideband: string (Sideband: usb|lsb)
- params.audio_rate_hz: integer
- params.audio_bandwidth_hz: integer
- params.denoise: boolean (optional, default false)

### stream_in

- inputs: 
- outputs: audio, packet, iq, ts
- params.job: string
- params.kind: string (StreamKind: iq|audio|video|text|event|sink|packet|ts|artefact)
- params.stream: string

### transcribe

- inputs: audio
- outputs: event
- params.gap_ms: integer (optional, default 300)
- params.language: string (optional, default "en")
- params.max_utterance_s: integer (optional, default 15)
- params.min_utterance_ms: integer (optional, default 700)
- params.stream: string or null (optional, default null)

### ts_service

- inputs: ts
- outputs: ts
- params.service: integer

### vad

- inputs: audio
- outputs: audio, event
- params.hangover_ms: integer (optional, default 300)
- params.min_speech_ms: integer (optional, default 200)
- params.threshold_db: number (optional, default 6.0)

### video_fm_demod

- inputs: iq
- outputs: audio
- params.composite_max_hz: integer (optional, default 16000000)
- params.deemphasis: string (optional, default "ccir405")
- params.deviation_hz: integer (optional, default 8000000)
- params.standard: string (VideoStandard: pal|ntsc) or null (optional, default null)

### wfm_demod

- inputs: iq
- outputs: audio
- params.deviation_hz: integer
- params.audio_rate_hz: integer
- params.deemphasis_us: integer
- params.stereo: boolean (optional, default false)

## Mode rows

The built-in decoder rows with notes (`modes_show` has every row in full; an operator row's notes reach `modes_show` only):
- `acars_decode`: A downlink whose text is a position report carries lat, lon, sometimes alt_ft, and a position. A downlink has a digit block id and downlink true. The position labels are H1, 80, 16, 3L and QQ. The position is the aircraft's own report, typically a few minutes old by the time it is relayed. Uplinks are never parsed. An uplink lights the register's transmitter sites on the channel as `heard`, and `job_context.stations` counts uplinks under `*`.
- `ais_decode`: AIS on 161975000 Hz (channel A, 87B) and 162025000 Hz (channel B, 88B), with a 25000 Hz band and one job per channel. A moving class A ship reports every 2-10 s, one at anchor every 3 min, and class B every 30 s. Names arrive in separate static messages, so a vessel's row fills over a few minutes.
- `am_demod`: The AM demodulator a choice falls back to when no decoder is proved: it turns the signal to audio and proves nothing.
- `aprs_decode`: APRS at 145 175 000 Hz in AU, 144 800 000 Hz in EU and 144 390 000 Hz in the US. Its band is 12 500 Hz, and one job hears every station on the channel. Identify tries it on 2 m only from half a channel below the lowest centre to half a channel above the highest. On 70 cm it tries the catalogue's 430.3375-434.6625 MHz; these ranges are its `band.range_hz`. Positions in the three common formats (uncompressed, compressed, Mic-E) land on the map. Objects and items are named, not placed.
- `apt_decode`: NOAA-15, 18 and 19's APT, the weather satellites' analogue picture downlink, decoded by SatDump's `noaa_apt` pipeline. SatDump is a separate program the operator installs (GPL-3.0-or-later). The node feeds it IQ on stdin and never links or ships it. The row runs SatDump 1.2.x.

  One job produces the pass's pictures. Set `timeout_s` to the pass. SatDump reads for that long, ends by itself, and writes its products at the top of its output directory. The job stores `APT-A.png`, `APT-B.png`, `raw_sync.png`, `raw_unsync.png`, `product.cbor` and `dataset.json` when it exits.

  Start it on 137.1, 137.62 or 137.9125 MHz with a 60 kHz band, the row's minimum. SatDump's decoder resamples to 50 kHz and refuses less: 50 kHz is its internal floor, not the row's minimum. The 60 kHz band leaves room for the carrier's drift.

  The APT row passes SatDump no `--finish_processing`. Version 1.2.2 adds APT composites for it and then crashes at exit (SIGSEGV) after writing them. Without it the products are whole at the exit.

  NOAA-15, 18 and 19 were decommissioned in 2025. A live pass is unlikely; the row is proved by its fixture and by a recording. Identify cannot prove it in a trial: its pictures come when the run ends, after any 30 s dwell. It is offered on the three centres only.

  `unsynced_lines` counts the lines the decoder could not phase. It makes no event. The status is polled every second. `remaining_s` is SatDump's countdown to its timeout. There is no lock field: the APT decoder reports none.

  The row starts SatDump through a launcher. The launcher links the installed plugins into the run's own directory, from their real paths. It stages only regular, non-empty shared objects that export SatDump's `loader` entry point. It leaves out the hardware SDR drivers, so SatDump opens none of the host's radios. A set with no loadable plugin, or without `libanalog_support`, stops the run.

  IQ that arrives while the launcher stages (1 to 4 s) is dropped, and the job's context counts it.

  The launcher also gives SatDump a config home of the run's own. Its settings turn automatic product processing off and the log file off, and set `tle_update_interval` to `Never`. The operator's `settings.json` is not read, so it cannot turn any of them back on. The operator's TLE cache is copied in when there is one. Without one, every run fetches and discards the download.

  Its files are taken only when it has exited (`artefacts.when: exit`). A stopped job leaves no picture, a pass being longer than the stop's 2 s. `timeout_s` is the proper end.

  SatDump still asks celestrak on every run with no TLE cache, even with `Never`: the download lands in the run's home and is discarded. It retries while a network-denied node refuses it; `docs/how-to/secure-a-node.md` says how to pre-seed the cache. The how-to `receive-weather-satellite-pictures.md` covers a pass end to end.
- `ble_decode`: Bluetooth Low Energy advertising (LE 1M PHY, GFSK), decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. One job reads one advertising channel: start it on 2402, 2426 or 2480 MHz (channels 37, 38 and 39) with a band of 2 MHz. The handler takes 4 MHz of IQ (OnAir's own minimum, a decimation to 4 samples a bit), so the node resamples to it.

  Each event is a good advertising packet naming a device. `mac` is the advertiser's address, or the scanner's for a scan or connection request, in lower-case hex without separators. `name` is the packet's own name, null when it has none: a device names itself in some of its packets only. `rssi_db` is the packet's level in dB below full scale, not calibrated.

  Advertising only: connections are not followed and nothing is decrypted. The packets go to a packet file: the access address, the dewhitened PDU and its CRC (link type 251). An extended advertisement, which names no device, is among them. Ranges and bands: the advertising channels and the 2400 to 2483.5 MHz ISM band are the Bluetooth Core Specification's. Identify and classify try the row anywhere in that band, and a job started by hand runs anywhere.
- `dfm_decode`: Graw DFM-06/09/17 radiosondes anywhere in 400.05-406 MHz; start the job on the measured centre. One job decodes one sonde. `dfm09mod` 1.8.1 (sonde-decoders) takes `--json` and `--ecc` (Hamming ECC on the frames, wanted). It has no `--crc`: an unknown option is read as the input file (error: open). It has no `--dist` or `--auto` either, so the id comes from the frames as decoded.
- `dmr_decode`: DMR digital voice (4FSK, 4800 baud, AMBE+2) on any 12500 Hz channel: a repeater's two time slots or a handheld's bursts. Start it on the measured centre. Each call gives two events: one when its link control is in hand, and one at its end (`eot`). The first comes at the call's header, or within a superframe when the job joins mid-call. Both name the calling radio (`src`), the talkgroup or called radio (`dst`) and the call type. They also carry the colour code (`color_code`), the slot (`slot`, null for a handheld) and `origin`.

  An idle or control-only repeater gives one `type: channel` event instead. Both slots are decoded at once, and the job has two voices, `slot1` and `slot2`; a handheld's speech is on `slot1`. Attach transcribe to one voice with `stream`. The job's main audio stream is what play, the mix and a plain attach hear, and it follows the job's `audio_policy`. `first_active` (the default) plays the call that started first, until it ends. `follow` plays that call, then the one still going when it ends, and `all` mixes both.

  Each call event's `stream` names its slot's voice, and `program` says whether it is on the main stream. The speech needs zeta-mbe, which the operator builds with `bash tools/install-vocoders.sh` from a source checkout. Without it, the calls are still reported with `audio: false` and `silent: no_vocoder`, and `job_context.dmr.vocoder` says how to install it. Encrypted calls are reported (`silent: encrypted`), never decoded. The speech is levelled by default: `speech_level` `auto`, or `off` to publish it as the vocoder wrote it, set at the job's start.
- `dsc_decode`: Digital selective calling, the maritime distress and calling protocol of ITU-R M.493. It is decoded by iNTERCEPT's decoder through the intercept-rx handler. The row has no decoder of its own, so only a handler runs it.

  One job reads one channel: start it on the channel's centre with a band of 25 kHz. The demodulator in the handler's entry turns the channel to audio for the decoder. The row covers VHF channel 70 only; MF and HF channels are not covered.

  Each event is a call whose check bits passed. It has the format (`format_text`, `INDIVIDUAL`, `ALL_SHIPS`, `DISTRESS`, ...) and the category (`category`). It carries the caller's MMSI (`source_mmsi`) and, on a selective call, the called station's (`dest_mmsi`). A distress alert has the nature of distress (`nature_text`) and the time it was sent (`time_utc` in UTC). Its position goes on the map, its telecommands under `extra`, and `eos_text` names the end-of-sequence symbol.

  Ranges and bands: 156.525 MHz is VHF channel 70, the DSC channel of ITU-R M.493 on VHF. The channel is 25 kHz wide; the row's least band is 9.6 kHz, the 2.5 kHz deviation's Carson bandwidth.
- `dvbs_decode`: A first-generation DVB-S carrier (ETSI EN 300 421, QPSK) on a dish's intermediate frequency, locked and measured by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it, and OnAir's entry needs onair-rx 0.7.0. With an older onair-rx the node refuses this row's handler, naming the version it needs, while OnAir's other modes keep running on 0.6.0.

  One job locks to the carrier nearest the centre of its band, reports what it measures and gives its transport stream to the node (`needs: ["ts"]`). The job then lists the carrier's services, and `job_attach` of `service` decodes one, picture and sound, as for DVB-T. It writes no packets. The row `dvbs_ip_decode` runs the same program for the IP datagrams a carrier holds.

  An event comes at first lock (or after 2 s), then when `locked`, `standard`, `symbol_rate_baud` or `code_rate` changes, and at least every 2 s. `locked` says the error correction delivers. The entry passes `--standard dvbs`, so the receiver looks for DVB-S alone: a DVB-S2 carrier does not lock, and its events read `locked` false. While locked, `standard` is `dvbs`.

  `symbol_rate_baud` is in symbols a second, to 1 ksym/s. `code_rate` is the inner code's rate, `2/3` for example. `esno_db` is Es/N0 from the symbols. `mer_db` is a copy of it: OnAir measures no MER of its own.

  `roll_off` is the filter's roll-off, and `roll_off_source` says where it came from. `measured` is read from the spectrum. `assumed` is OnAir's default of 0.35, used when the carrier is under 15 dB above the noise. `offset_hz` is the carrier's offset from the job's centre, an integer, and `inverted` says the spectrum is inverted. `rs_clean`, `rs_corrected` and `rs_failed` count transport packets through the Reed-Solomon decoder: clean, corrected, and beyond correction. They count since the decoder last started (a relock can start them again).

  None of these measurements, nor `esno_db` and `mer_db`, makes an event of its own: each rides on the next one. An unlocked event carries `locked` alone.

  The job's band is passed to the wrapper as `--width`, and what lies outside it is filtered off before the receiver. The carrier must lie inside the band. The handler takes 10 MHz of IQ, so a carrier is bounded at about 5.7 Msym/s.

  Ranges and bands: none. The operator's LNB and radio decide the intermediate frequency. The node holds no record of an LNB's local oscillator, so a range would offer the row over terrestrial signals. Amateurs send DVB-S on other bands too. A job started by hand runs anywhere.

  Identify, classify and a watch's default modes pass over the row (`identify.when_named`). An eight-second trial with a heavy decoder is worth it only when asked. Name the row in identify's `candidates`, a watch's `modes`, or a set or plan. Its identify rule is DVB-T's (`min_span_ms` 0: the dwell is what a lock needs). OnAir prints one line on stderr that its GPU decoder is switched off. That is expected: the wrapper runs the decoders on the CPU.
- `dvbs_ip_decode`: IP carried over DVB-S and DVB-S2 satellite links, decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. It is a status row, as DVB-T's is. One job locks to the carrier nearest the centre of its band and reports its state. That band is an intermediate frequency from a dish's LNB, which is the operator's. The IP datagrams the carrier holds are the packets.

  An event comes at first lock (or after 2 s), then when a member changes and at least every 2 s. `locked` says the error correction delivers. While locked, `standard` is `dvbs`, `dvbs2`, or `dvbs2x` when OnAir sees S2X signalling. `symbol_rate` is in symbols a second, to 1 ksym/s. `modcod` is as OnAir spells it, for example `QPSK 2/3`, with short or medium frames, pilots and VCM added. `snr_db` is Es/N0 from the symbols and `datagrams` counts the IP datagrams so far; neither makes an event of its own.

  The job's band is passed to the wrapper as `--width`, and what lies outside it is filtered off before the receiver. OnAir cannot bound its symbol rate search, so the carrier it can take has a symbol rate of at most the band's width. Give a band that holds the whole carrier: a wider carrier is narrowed and does not lock. The handler takes 10 MHz of IQ. For MPE and ULE, 4 MHz is enough. DVB-S2X beyond OnAir's own is not decoded.

  GSE is read from the DVB-S2 frames, and MPE and ULE from the transport stream. Each whole IP datagram goes to a packet file as it is (link type 101). A transport stream with no IP is decoded and dropped (no service list). Encrypted payloads are given as received, and nothing is decrypted. OnAir prints one line on stderr that its GPU decoder is switched off. That is expected: the wrapper runs the decoders on the CPU.

  Ranges and bands: none. DVB-S and DVB-S2 (ETSI EN 300 421 and EN 302 307) are carried on a dish's intermediate frequency. The operator's LNB and radio decide it, so no radio-frequency range is given. A job started by hand runs anywhere.

  Identify, classify and a watch's default modes pass over the row (`identify.when_named`). An eight-second trial with a heavy decoder is worth it only when asked. Name the row in identify's `candidates`, a watch's `modes`, or a set or plan. Its identify rule is DVB-T's (`min_span_ms` 0: the dwell is what a lock needs).
- `dvbt_decode`: DVB-T terrestrial television, signalling only. The external `dvbt-rx` locks to one multiplex and reports what the multiplex signals about itself. `dvbt-rx` is a separate GPL program the operator builds from the install pointer: a small wrapper around the modemdvb receiver of SDRangel. It reports the channel width it locked at (8, 7, 6 and 5 MHz are tried in turn), 2K or 8K carriers and guard interval. It also reports the constellation, the code rate, the hierarchy and the cell id when the multiplex sends one. Many do not, and `cell_id` is then null.

  This row's own handler gives no picture, sound or service names. With OnAir's handler (needs ts), the job also lists the multiplex's services, and `job_attach` of `service` decodes one, picture and sound. Identify and classify offer the row between 174 and 862 MHz, the broadcast bands DVB-T is used in across regions. A job started by hand runs anywhere.

  Start the job with a band that covers the whole multiplex. It need not be centred exactly: the program finds the multiplex within a tenth of the channel width and recentres itself. `offset_hz` says by how much. Identify tries the row on the band as it was asked, not on its measured centre. The capture window must be at least as wide.

  An event comes when lock is gained or lost, and every 2 s while locked. `locked` false means no DVB-T multiplex was found at any width; DVB-T2 is not looked for. `offset_hz` is the multiplex's carrier offset from the job's centre and `clock_ppm` the sample clock error, both as the receiver measured them. `snr_db` is the mean error of the equalised pilot carriers, unweighted, so carriers in a fade drag it down. A strong multiplex with multipath reads low, even below 0 dB while locked. It is not the level over the noise floor.

  `ripple_db` is the spread of the channel's response across the multiplex. A few dB is flat; tens is multipath or a second site of a same-frequency network. `resyncs` counts timing jumps recovered without losing lock since the last acquisition, usually samples lost on the way in. The node hands the program the capture unfiltered when the band is most of it, and the job's context says filter none. `dvbt-rx` low-passes to the width it tries itself, so neighbouring multiplexes do not reach the receiver.
- `flex_decode`: FLEX pagers at 1600, 3200 or 6400 bps (2- or 4-level FSK, ±4800 Hz), with a 25000 Hz band. They are at 929-932 MHz in the US and 151.8-153.4 MHz elsewhere, per the catalogue. Identify tries it only in the catalogue's two ranges, 151.837-153.363 MHz and 927.278-936.598 MHz (`band.range_hz`). Start it on the measured centre. One event per page, like POCSAG. It runs multimon-ng on the node's host.
- `fm_demod`: The narrow FM demodulator a choice falls back to when no decoder is proved: it turns the signal to audio and proves nothing.
- `gsmr_decode`: GSM-R base stations (GSM for railways, 3GPP GSM), decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. It reads what each cell broadcasts on its BCCH, not calls. A job takes 2 MHz of IQ, and the receiver reads 1 MHz at the least. It searches the IQ for 200 kHz carriers: the strongest 12, outside 4 percent of each edge.

  Each event is a cell, first when it is read and again when a member changes. Its members are `freq_hz`, `arfcn`, `bsic`, `mcc`, `mnc`, `lac`, `cell_id` and `snr_db`. `snr_db` and a measured `freq_hz` change without a new event. `freq_hz` is the carrier as measured, off the raster. `arfcn` is set when the carrier is on the raster of GSM 850, 900, DCS 1800 or PCS 1900. `bsic` is NCC times 8 plus BCC.

  `mcc`, `mnc`, `lac` and `cell_id` come from System Information 3 or 4, and are null until read. The receiver decodes a stretch of 2.2 s at a time, so an event comes up to one stretch after the signal. Paging and access blocks are counted and not published; traffic is not decoded. Each BCCH block goes to a packet file as GSMTAP (type 1, Um) in IPv4 and UDP to port 4729 (link type 101).

  Ranges and bands: GSM-R's downlink is 921-925 MHz in 3GPP TS 45.005's R-GSM, with its uplink at 876-880 MHz. ER-GSM extends both down by 3 MHz, to 918-925 MHz and 873-880 MHz. The row's range is the whole of 918-925 MHz. Other railway allocations exist. The receiver reads any GSM 850, 900, 1800 or 1900 MHz carrier, and a job started by hand runs anywhere. The scene the check uses has two cells 1.6 MHz apart, so its centre is 923.0 MHz.
- `hfdl_decode`: HFDL (PSK on a 1440 Hz subcarrier, 300-1800 bit/s) between airliners and ground stations at 2.8-22.1 MHz, decoded by dumphfdl. It typically runs on a KiwiSDR's 12 kHz band. Start the job with `center_hz` on the listed (dial) frequency: the signal sits 1.44 kHz above it, inside the 6 kHz band. Take the frequencies from a list (dumphfdl's system table, or the operator's own), not a raster; they change with the hour. Each ground station sends a squitter every 32 s. So a squitter (`pdu` absent, `gs_id` set) within a minute proves the channel even when no aircraft is heard.

  An aircraft is keyed on its ICAO address once dumphfdl has heard its logon. `src_type` is the LPDU's source as dumphfdl prints it, Aircraft or Ground station. Without a structured `pos`, an Aircraft frame whose ACARS text is a position report carries lat, lon and a position, with no altitude. The position labels are H1, 80, 16, 3L and QQ. The position is the aircraft's own report, typically a few minutes old by the time it is relayed. A ground station's uplinks are never parsed.

  Neither dumpvdl2 nor dumphfdl is in Debian or Ubuntu. The OpenWebRX+ apt repository packages dumpvdl2, dumphfdl and libacars2, and both build from source (libacars first).
- `ism_decode`: ISM remotes and sensors on 315, 433.92, 868.3 and 915 MHz, decoded by rtl_433 (253 of its 290 protocols on by default). One job reads a whole band: start it on a centre with the row's 250 kHz. The decoder demodulates the envelope (OOK) or the discriminator (FSK) across its whole input band. A SAW fob's frequency drift inside the band changes nothing. With `-M level` each event carries its measured frequency, RSSI and SNR, so the drift is reported per press rather than fought.

  Each event is one decoded row of one remote or sensor: a remote press, a sensor reading, a meter's report. The subject is that remote or sensor: the model and the id joined, or the model and the channel when the line carries no id. A multichannel remote stays one row as it moves channel. Two sensors of one model on different channels stay apart even when they carry no id. Every remote, doorbell and sensor keeps one row in the Subjects tab, whatever it says on its case. A decoder such as TPMS gives `id` as a hex string, so the field takes a string or an integer.

  The row's input carries an AGC holding the level at -6 dBFS. A fob at the edge of the radio's reach is scaled up to where the demodulator sees it; the quantisation noise is not. `rssi` and `snr` are measured after this gain, so they describe the level the demodulator saw, not the antenna. On a real radio the AGC raises the noise between presses to about -6 dBFS. Its silence freeze engages only on an input of exact zeros. With no gain a weak remote spans a few counts of cs16 and decodes nothing.

  A weather sensor's event carries `temperature_c`, `humidity` and `battery_ok` (1 good, 0 low), where the sensor sends them. `-C si` makes rtl_433 give Celsius for every model.

  rtl_433's Kerui decoder (protocol 68) is off, and a decoder for the same 25-bit remotes and sensors stands in its place, `Remote-25bit`. Kerui's wants nine repeats of the code, so a short tap of a remote decodes nothing. It also knows only six commands, and drops any other button. This one wants three repeats and gives the 20-bit `id` and the 4-bit `button` of any of them. A real Kerui door or motion sensor is therefore a `Remote-25bit` with its command as the button. The code has no checksum: its repetition is the only proof.

  Identify proves the row on any two events of its protocol in one trial, whatever remotes or sensors they come from. A fixed-code remote's only proof is its own repetition; rtl_433's own sync and timing checks have passed twice.
- `lorawan_decode`: LoRaWAN, decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. One job reads every channel of one regional plan that lies inside its band. Start it with a band of 2 MHz on the plan's channels; the handler takes 2 MHz of IQ. The handler exits at start when no regional plan has a channel inside the band. The plan used is the one with the most channels inside.

  Each event is a frame with a good CRC, or a downlink that OnAir reads as LoRaWAN. `devaddr` is eight lower-case hex digits on a data frame; a join request has none, and its EUIs are in `hex`. `hex` is the PHY payload as OnAir's bus spells it, upper-case byte pairs separated by spaces. `kind` is always `lorawan`, and `modulation` is `lora` or `fsk`. `sf` is the spreading factor, 0 for an FSK frame. `snr_db` is in the LoRa bandwidth, and `freq_hz` is the channel's centre.

  Nothing is decrypted and no MIC is checked. The PHY payloads go to a packet file behind a LoRaTap header (link type 270). Ranges and bands: the regional plans OnAir decodes are EU868, US915, AU915, AS923-1 to 4 and EU433. Their ranges, 433.05 to 434.79, 863 to 870 and 902 to 928 MHz, are the LoRa Alliance's Regional Parameters (RP002). The channels are 125, 250 and 500 kHz wide, so a job can be as narrow as one 125 kHz channel. A regional plan the receiver does not carry (IN865, KR920) is not decoded.
- `lrpt_decode`: Meteor-M N2-3 and N2-4's LRPT downlink, decoded by SatDump's `meteor_m2-x_lrpt` pipeline. SatDump is a separate program the operator installs (GPL-3.0-or-later). The node feeds it IQ on stdin and never links or ships it. The row runs SatDump 1.2.x. Version 2.0 moved the live command line to `satdump legacy live`. TODO.md holds the version ceiling.

  One job produces the pass's pictures. Set `timeout_s` to the pass. SatDump reads for that long, ends by itself, and writes its products. The job stores the channel pictures under `MSU-MR/`, `product.cbor` and `dataset.json` when it exits.

  Start it on 137.9 MHz (primary) or 137.1 MHz (backup) with a 160 kHz band. The 72k pipeline needs at least 144 kHz of IQ. The 80k pipeline's 120 kHz fits the same band. `pipeline` picks `meteor_m2-x_lrpt` (72k) or `meteor_m2-x_lrpt_80k`.

  The 80k mode interleaves its coded stream over 36 branches. Its first pictures come about 16 s after the start. A real downlink is continuous, so a pass loses nothing to that.

  `lock` is `deframer_lock`: frames are being deframed. `ber` is the Viterbi decoder's bit error rate. `snr_db` and `peak_snr_db` are the demodulator's. There is no frame count. The `.cadu`'s size would be one, and the store keeps no `.cadu`.

  An event comes when `lock` changes. The status is polled every second. The values stop moving while SatDump writes its pictures after its timeout. It reads no input then.

  The row starts SatDump through a launcher. The launcher links the installed plugins into the run's own directory, from their real paths. It stages only regular, non-empty shared objects that export SatDump's `loader` entry point. It leaves out the hardware SDR drivers, so SatDump opens none of the host's radios. A set with no loadable plugin, or without `libmeteor_support`, stops the run.

  IQ that arrives while the launcher stages (1 to 4 s) is dropped, and the job's context counts it.

  The launcher also gives SatDump a config home of the run's own. Its settings turn automatic product processing off and the log file off, and set `tle_update_interval` to `Never`. The operator's `settings.json` is not read, so it cannot turn any of them back on. The operator's TLE cache is copied in when there is one. Without one, every run fetches and discards the download.

  Automatic product processing is off, so no composites are made and no TLE is needed. SatDump writes its channel pictures and `product.cbor` in place as it finishes, some only at its exit. So the row takes its files only when the program has exited (`artefacts.when: exit`).

  A stopped Meteor job leaves no pictures. A stop gives SatDump 2 s, and a pass takes longer. `timeout_s` is the proper end; stop only to abandon a run.

  SatDump still asks celestrak on every run with no TLE cache, even with `Never`: the download lands in the run's home and is discarded. It retries while a network-denied node refuses it; `docs/how-to/secure-a-node.md` says how to pre-seed the cache. The how-to `receive-weather-satellite-pictures.md` covers a pass end to end.
- `lte_decode`: LTE base stations (E-UTRA downlink), decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. It reads what each cell broadcasts, not traffic: the cell search, the MIB and the system information. Nothing is decrypted.

  Each event is a cell, first when it is found and again when a member changes. `freq_hz` is the raster frequency: the nearest channel of TS 36.101's table, else the 100 kHz grid. `pci` is the physical cell id; a cell whose MIB is not read yet has `freq_hz` and `pci` only. `bandwidth_hz` is the MIB's, and `mcc` and `mnc` are numbers. `tac` and `cell_id` come once SIB1 is read. `sibs` lists the SIB numbers decoded so far, and the event also has `snr_db`.

  The handler takes 20 MHz of IQ, OnAir's usual. It holds a carrier of any width whole, so a 20 MHz cell's system information is read as well as a 5 MHz one's. A 5 MHz cell needs 4.6 MHz of input at the least, and a job on a narrower band is resampled up to 20 MHz. Each system information message goes to a packet file as GSMTAP (type 13, LTE RRC) in IPv4 and UDP to port 4729 (link type 101).

  Ranges and bands: the spans are downlinks of E-UTRA operating bands in 3GPP TS 36.101 (Table 5.5-1), across regions, with neighbouring bands merged. They are 460-470 MHz (bands 31, 72, 73), 617-652 MHz (71) and 728-821 MHz (12, 13, 14, 17, 20, 28). Then 852-894 MHz (5, 18, 19, 26, 27), 925-960 MHz (8) and 1452-1559 MHz (11, 21, 24, 32). Then 1805-1995 MHz (2, 3, 25, 33, 35, 36, 37, 39), 2010-2025 MHz (34) and 2110-2200 MHz (1, 4, 10, 23, 65, 66). Then 2300-2400 MHz (30, 40), 2496-2690 MHz (7, 38, 41) and 3400-3800 MHz (22, 42, 43, 48). Carriers are 1.4 to 20 MHz wide.

  The table has other bands these spans leave out, 29, 52 and 53 among them. Identify does not try the row there, and a job started by hand runs there as anywhere.

  **The entry runs onair-rx with `--drop`, so a replay can miss.** OnAir's LTE search is slower than real time, so without `--drop` the job would fall behind. With it, the receiver decodes the blocks it has time for, and reads a cell that stays on the air within a few blocks. `capture_decode` replays paced in real time, in blocks of 50 ms. A short replay is read from its first 0.2 s block, since the blocks that come while it is decoded are skipped. A feed faster than real time loses most of its input under `--drop`.
- `m17_decode`: M17 (4FSK, 4800 baud, Codec 2) on any 2 m or 70 cm simplex or repeater channel, with a 12500 Hz band. Start it on the measured centre. Its audio is ordinary job audio: listen to it or attach transcribe. Encrypted streams are reported, not decoded. Its speech needs c2dec (package codec2) on the node's host; without it the row still runs and reports every stream, with no audio. The speech level is `off` by default, until its speech has been heard on the air; `speech_level` `auto` levels it, set at the job's start.
- `m20_decode`: Meteomodem M20 radiosondes anywhere in 400.05-406 MHz; start the job on the measured centre. One job decodes one sonde. `m20mod` 1.8.1 (sonde-decoders) takes `--json` only. It has no `--ecc` or `--crc`: an unknown option is read as the input file (error: open).
- `meters_decode`: ERT utility meters in 902-928 MHz, decoded by rtlamr, a North American system: expect none outside region 2. The program reads only from an rtl_tcp server. So the row serves its band through the node's rtl_tcp bridge on a loopback port (`$iq_port`).

  The program times its symbols from the rate it asks for: 32768 samples a second for each sample of a chip. The row passes `-symbollength=72`, so it asks for 2,359,296 Hz, the row's `input.rate_hz`. The bridge always delivers that rate and ignores rtlamr's own tuning. The job's context shows the rate asked for, the band leased and the rate delivered (`external.rtl_tcp`).

  Start a job on 912.6 MHz, the row's 2,359,296 Hz wide. A band down to 100 kHz is resampled to the same rate. A meter hops across the span, so a narrow band hears fewer messages.

  Each event is one message of one meter. The subject is the meter's id, whatever message type carried it. An SCM and an IDM of one meter are one row in the Subjects tab. The types do not share one id space, so under `all` two meters with the same number would share a row. `type` names the message, `ert_type` the commodity, and `consumption` the reading in the meter's own units. The option `msgtype` picks the messages: `scm` (rtlamr's default), `scm+`, `idm`, `netidm`, `r900`, `r900bcd`, or `all` for scm, scm+, idm and r900.

  A meter's id and reading belong to a household: the events carry `access: restricted`. Identify tries the row only when named. A meter's messages come seldom, each on one hop of the span, so a trial rarely ends.
- `morse_decode`: Morse code, the keyed continuous wave of ITU-R M.1672. It is decoded by iNTERCEPT's decoder through the intercept-rx handler. The row has no decoder of its own, so only a handler runs it.

  One job reads one signal. The default handler entry demodulates the upper sideband, so set the job's centre about 700 Hz below the carrier. The keyed carrier then reads as a 700 Hz beat note. A job centred on the carrier itself puts the tone at DC, and the decode is garbled. The demodulator in the handler's entry turns the channel to audio for the decoder.

  Each event is one run of text, the words between long gaps. It has the text itself, the decoder's measured speed (`wpm` in words a minute) and tone (`tone_hz`), a whole number of hertz. A wrapper older than 0.2.1 reports the tone with a decimal. Its signal-to-noise ratio (`snr_db`) is under `extra`, measured after the decoder's own filtering.

  Ranges and bands: no centre is fixed; Morse is heard on every band, so the row is started wherever a signal is. The row's band is 6 kHz, twice the entry demodulator's audio bandwidth, so both sidebands fit.
- `p25_decode`: P25 phase 1 digital voice (C4FM, 4800 baud, IMBE) on any 12500 Hz channel; start it on the measured centre. Each call gives two events: one when its link control is in hand, and one at its end (`eot`). The first comes at the first link control after the call's header, or within a superframe when the job joins mid-call. Both name the calling radio (`src`), the talkgroup or called radio (`dst`), the network access code (`nac`) and the call type. A control channel gives one `type: channel` event instead.

  A packet data unit gives a `type: packet` event from its header. It names the radio (`llid`), the direction (`outbound`) and what it carries (`sap`, `service`). For a response it gives the answer and the packet number it acknowledges (`response`, `status`). A packet's data blocks, confirmed or unconfirmed, are decoded and checked. When they pass, the payload is read: `bytes`, `payload` (hex), `message` (an IPv4 reading where the packet carries IP) and `encrypted` (an encryption-sync header). The node accepts no keys; an encrypted payload is marked, never decoded.

  Its audio is ordinary job audio: listen to it or attach transcribe. The speech needs zeta-mbe, which the operator builds with `bash tools/install-vocoders.sh` from a source checkout. Without it, the calls are still reported with `audio: false` and `silent: no_vocoder`, and `job_context.p25.vocoder` says how to install it. Encrypted calls are reported (`silent: encrypted`), never decoded. The speech is levelled by default: `speech_level` `auto`, or `off` to publish it as the vocoder wrote it, set at the job's start.
- `remote_id_decode`: Drone Remote ID (ASTM F3411), read from the packets of a Wi-Fi or Bluetooth LE job. The row has no decoder and no receiver of its own: start `wifi_decode` or `ble_decode`, then attach it with `job_attach`. It needs `onair-rx`, which runs both parents; without it no parent job gives packets to attach to. The rider holds no lease, follows a retune and stops with its parent.

  A Wi-Fi beacon or probe response walks its information elements by their declared lengths. Its vendor specific element (OUI FA-0B-BC, type 0x0D) holds a one-byte message counter and then a message pack. A NAN service discovery frame is a public action frame: category 4, action 9, OUI 50-6F-9A and type 0x13. Its NAN attributes are walked by their declared lengths. The messages sit in a service descriptor attribute for Open Drone ID's service id, 88-69-19-9D-92-09, whose service info is a counter and then the messages.

  A Bluetooth LE legacy advertisement carries one message. The message follows its service data's UUID 0xFFFA and app code 0x0D, after a counter. A message is 25 bytes: Basic ID, Location, System or Operator ID. A message pack carries one to nine. Each event names its message in `message_type` and carries the message's `protocol_version`. The other message types' fields are absent.

  Basic ID gives `uas_id`, `id_type` and `ua_type`. Location gives `status`, `height_type`, `heading_deg`, the speeds, the position and three altitudes. The height type is above takeoff or above ground. The heading is the direction of travel, 0 to 359 degrees. The speed runs to 255 m/s, in 0.25 m/s steps or, above 63.75 m/s, 0.75 m/s steps. The altitudes are metres to 0.5 m.

  System gives the operator's position, the area count, radius, ceiling and floor; the radius is the wire's 10 m steps, multiplied out. Operator ID gives `operator_id` and `operator_id_type`.

  One drone is one subject. A Location, System or Operator ID message carries no UAS ID of its own. So the rider resolves a Basic ID anywhere in a Wi-Fi frame before emitting that frame's events. It remembers each transmitter's Basic ID: a Wi-Fi frame's source address or a Bluetooth advertiser's. An entry lasts a minute after its transmitter was last seen, and the rider keeps at most 256. Every message from one drone then names its `uas_id`: two drones' tracks stay two, and an unknown transmitter's message has none.

  The cache lives in the rider's stage, so a parent retune or recovery starts it empty. That drone's Location messages then carry no `uas_id` until its next Basic ID.

  A NAN frame alone is `fixtures/remote-id-nan.pcap`, and the row's test has a case on it. So NAN is covered by a pcap case. Whether `wifi_decode` and `ble_decode`'s real packets carry NAN action frames is unverified. `onair-rx` is not on the build host, and `UAT.md` 56.6 carries the check. Whole beacons with vendor elements and BLE advertising data are unverified too.

  Authentication and Self-ID messages are not read, and neither is an unknown message type. The node never guesses a Remote ID message it cannot parse.
- `rs41_decode`: Vaisala RS41 radiosondes (GFSK, 4800 baud, one frame a second) anywhere in 400.05-406 MHz. The frequency varies by flight, so start the job on the measured centre, not a raster. One job decodes one sonde.
- `ssb_demod`: The single-sideband demodulator a choice falls back to when no decoder is proved: it turns the signal to audio and proves nothing.
- `sstv_decode`: Slow-scan television, the picture modes of amateur radio (ITU-R SM.2210's SSTV). It is decoded by iNTERCEPT's decoder through the intercept-rx handler. The row has no decoder of its own, so only a handler runs it.

  One job stores each picture it hears. Start it on the suppressed carrier itself. The handler's entry demodulates the upper sideband, so the audio frequencies are the tones about the carrier. A signal 1500 Hz above the carrier reads as a 1500 Hz tone, from the 1100 Hz VIS bits to the 2300 Hz white. A job centred above or below the carrier shifts every tone. Past about 250 Hz the decoder finds no header.

  The event names the picture's mode (`mode`, Robot 36 and its family) and its file (`file`). It gives the picture's `width`, `height` and `bytes` from the wrapper's line, not from the artefact store.

  Both SSTV rows share this protocol and this event schema, so their subjects and pictures read alike.

  Ranges and bands: the 20 m calling frequency 14.230 MHz is listed, but the row is startable on any band. The row's band is 6 kHz, twice the entry demodulator's audio bandwidth, so both sidebands fit.
- `sstv_fm_decode`: Slow-scan television sent over narrowband FM, the 2 m form of the amateur picture modes. It is decoded by iNTERCEPT's decoder through the intercept-rx handler. The row has no decoder of its own, so only a handler runs it.

  One job stores each picture it hears. Start it with the FM channel centred on the carrier, the rest frequency the picture's tones swing about. The job's band holds the swing: the 2.3 kHz deviation's Carson bandwidth, 9.2 kHz at least.

  The event names the picture's mode (`mode`, Robot 36 and its family) and its file (`file`). It gives the picture's `width`, `height` and `bytes` from the wrapper's line, not from the artefact store.

  Both SSTV rows share a protocol and an event schema, so their subjects and pictures read alike.

  Ranges and bands: 144.5 MHz is the 2 m SSTV frequency. The row's band is 12.5 kHz, the 2 m channel, its least band 9.2 kHz.
- `tetra_decode`: TETRA base stations (ETSI EN 300 392, voice plus data), decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. It reads what each cell broadcasts in the clear on its downlink, not calls. A job takes 2 MHz of IQ, the handler's rate; the receiver reads 200 kHz at the least. It searches the middle 72 percent of the IQ for 25 kHz carriers, each its own cell.

  Each event is a cell, first when it is read and again when a member of it changes. A measured value (`snr_db`, `freq_hz` as measured, or the network time's value) changes without a new event. `freq_hz` is the main carrier the cell announces, else the carrier as measured. `mcc` and `mnc` are numbers, so a leading zero is lost; `colour_code` comes from the synchronisation burst. `la` is the location area, and `network_time` is OnAir's text of the network time, when the neighbour broadcast carries one. `neighbours` counts the neighbour cells the cell has broadcast, and the event also has `snr_db`.

  The receiver decodes a stretch of 2.3 s at a time, so an event comes up to one stretch after the signal. Nothing addressed to a terminal is decoded. Encrypted signalling is given as received, and no key is loaded. Each synchronisation burst and signalling block goes to a packet file as GSMTAP (type 5, TETRA I1). It travels in IPv4 and UDP to port 4729 (link type 101).

  Ranges and bands: the TETRA bands 380-400, 410-430, 450-470, 870-876 and 915-921 MHz are those of ETSI's TETRA standards (EN 300 392 series), across regions. Carriers are 25 kHz wide, so a job can be as narrow as 25 kHz of the 2 MHz the handler reads.
- `thread_decode`: Thread frames on IEEE 802.15.4, decoded by OnAir's receiver (the Zigbee receiver in its Thread mode) through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. One job reads one channel: start it on a 2.4 GHz channel's centre with a band of 2 MHz. The handler takes 4 MHz of IQ, OnAir's minimum.

  Each event is a frame whose check sequence passed. It has `frame_type`, `seq` and `pan` (4 hex digits). `src` and `dst` are 4 hex digits for a short address and 16 for an extended one, and null on a frame with none. `secured` says the link layer is secured: MAC security, or an AES-CCM level OnAir says is encrypted. `kind` is OnAir's own sentence for what the frame is: opaque text, not a vocabulary. Examples are a beacon with its network name, an encrypted data frame, and a 6LoWPAN IPHC frame with its MLE command.

  Thread has no Zigbee network layer, so there is no `nwk_src` or `nwk_dst`. Nothing is decrypted and no key is loaded. Each PSDU with its FCS goes to a packet file (link type 195). Ranges and bands: Thread runs on IEEE 802.15.4's 2.4 GHz channels 11 to 26 only (2405 MHz plus 5 MHz a channel, 2 MHz wide). These are also OnAir's Thread tuning. Identify and classify try the row inside 2400 to 2483.5 MHz.
- `vdl2_decode`: VDL Mode 2 (D8PSK, 10.5 kbaud) in 25 kHz channels at 136.725-136.975 MHz, decoded by dumpvdl2. Every AVLC frame is an event keyed on its source address. An ADS-C report riding an ACARS downlink carries the aircraft's position. Without one, an aircraft frame whose ACARS text is a position report carries lat, lon, sometimes alt_ft, and a position. The position labels are H1, 80, 16, 3L and QQ. The position is the aircraft's own report, typically a few minutes old by the time it is relayed.

  A ground station's uplinks are never parsed. A ground station gets its own row, whose ACARS columns name the aircraft of each uplink. A ground station's frames, and the aircraft frames addressed to it (`dst`), light the register's transmitter sites on the channel as `heard`. `job_context.stations` counts them.

  Beside ACARS on one radio the order matters, because a running capture window cannot widen. First pin the radio at 133 500 000 Hz with 8 000 000 Hz. Then start the ACARS plan, then the VDL2 job (136 975 000 Hz, 25 000 Hz). Started the other way round, VDL2 is a conflict naming the ACARS jobs.

  Neither dumpvdl2 nor dumphfdl is in Debian or Ubuntu. The OpenWebRX+ apt repository packages dumpvdl2, dumphfdl and libacars2, and both build from source (libacars first).
- `video_decode`: Analog FM video (FPV, reverse cameras, analog HDMI senders): luma only, sync negative. A digital link (OFDM, no line structure) never locks and is reported as not yet decodable.
- `wefax_decode`: HF weather fax, the coordinated broadcast of meteorological offices (the WMO's HF radiofax). It is decoded by iNTERCEPT's decoder through the intercept-rx handler. The row has no decoder of its own, so only a handler runs it.

  The job keeps listening and stores each page it receives. Start it on the suppressed carrier itself. The handler's entry demodulates the upper sideband, so the audio frequencies are the tones about the carrier. Black is 1500 Hz and white is 2300 Hz. A signal 1500 Hz above the carrier reads as a 1500 Hz tone. The page starts after three seconds of 300 Hz start tone and ends at a 450 Hz stop tone.

  The event names the page's chart (`ioc`, its index of cooperation, and `lpm`, its line rate) and its file (`file`). It gives the page's `width`, `height` and `bytes` from the artefact store.

  Ranges and bands: no centre is fixed; fax is heard on many HF frequencies. The row's band is 6 kHz, twice the entry demodulator's audio bandwidth, so both sidebands fit.
- `wfm_demod`: The wideband FM demodulator a choice falls back to when no decoder is proved: it turns the signal to audio and proves nothing.
- `wifi_decode`: Wi-Fi access points (IEEE 802.11), decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. One job reads one 20 MHz channel: start it on a channel's centre with a band of 20 MHz. The handler takes 20 MHz of IQ, the receiver's minimum, and the frequency picks the band.

  An event is a beacon, a probe response or a FILS discovery frame: the frames an access point is read from. It has `frame_type`, `bssid` (12 hex digits), `ssid` (null for a hidden network), `freq_hz` and `len`. `channel` is the beacon's own channel element, else the radiotap frequency's. `security` is OnAir's word: `Open`, `WEP`, `WPA`, `WPA2`, `WPA2/WPA3`, `WPA3`, `OWE (Enhanced Open)`, or an enterprise one with `-Enterprise`. It is null on a FILS discovery frame, which has none. There is no data rate: OnAir's radiotap header has none, so the rate a frame was received at is not known.

  Every frame whose FCS passed, data frames too, goes to a packet file: a radiotap header and the 802.11 frame (link type 127). Nothing is decrypted. Ranges and bands: the 2.4, 5 and 6 GHz bands (2400-2483.5, 5150-5895 and 5925-7125 MHz) are IEEE 802.11's, across regions. A 20 MHz channel is the narrowest an 802.11 receiver reads.

  Only the 2.4 GHz scene has a test signal. The 5 GHz path has been read on the air, from one end of a busy link. The job wrote good control and data frames to its packet file, with no lagged input. Still unread at 5 GHz: a beacon, a probe response and an access point. The other end of that link was under the noise. The 6 GHz band and several channels in a wide input are unread too.

  A quiet link sends a burst of frames only every 5 to 15 s. A look of 10 s at a channel can miss it, and a stepped scan does not show it.
- `wisun_decode`: Wi-SUN FAN (IEEE 802.15.4g SUN FSK), decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. One job reads every channel of the band plan inside its band at once: nodes hop, and nothing is followed. Start it with a band of 2 MHz; the handler takes 2 MHz of IQ, the receiver's minimum. That holds a few channels: at 921.5 MHz, the four 400 kHz channels and the 200 kHz ones around them. The receiver picks the plan for the centre frequency, and the job exits at start when that plan has no channel inside the band.

  Each event is a frame whose FCS passed. `frame_type` is a Wi-SUN frame type such as `pan_advert`, `pan_config`, `eapol`, `data` or `ack`, else the MAC's. It also has `seq`, `pan` (4 hex digits) and `len`. `src` and `dst` are 16 hex digits (the EUI-64), or 4 for a short address; a broadcast has no `dst`. `freq_hz` (the channel's centre) and `rate_bps` (50000, 100000 or 150000) are read from the receiver's own frame log. They are null where it has not yet got the frame.

  Bit rates of 200 and 300 kbit/s (600 kHz channels) are not demodulated. PAN configurations and data frames stay encrypted: no key is loaded. The MPDUs, without their FCS, go to a packet file (link type 230). Ranges and bands: the spans are the Wi-SUN FAN PHY band plans as OnAir carries them, across regions. They are 470-510 MHz (CN470), 779-787 (CN779), 863-876 (EU), 902-928 (NA, ANZ, JP, KR and the rest) and 2400-2483.5 (the worldwide 2.4 GHz plan). Channels are 100 to 600 kHz wide, and the narrowest the table carries is 100 kHz.
- `zigbee_decode`: Zigbee frames on IEEE 802.15.4, decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. One job reads one channel: start it on a channel's centre with a band of 2 MHz. The handler takes 4 MHz of IQ, OnAir's minimum. The frequency picks the PHY: O-QPSK at 2.4 GHz, the BPSK PHY below 1 GHz.

  Each event is a frame whose check sequence passed. `frame_type` is `beacon`, `data`, `ack`, `command`, or OnAir's names for the 2015 types. It also has `seq` and `pan` (4 hex digits). `src` and `dst` are 4 hex digits for a short address and 16 for an extended one. They are null on a frame with none, such as an ack. `nwk_src` and `nwk_dst` are set when the Zigbee network header is in the clear.

  `secured` says the MAC, NWK or APS layer is secured. Nothing is decrypted and no key is loaded. Each PSDU with its FCS goes to a packet file (link type 195).

  Ranges and bands: the sixteen 2.4 GHz channels 11 to 26 (2405 MHz plus 5 MHz a channel) are IEEE 802.15.4's channel page 0. Each is 2 MHz wide. The sub-GHz ranges (868-868.6 MHz, 902-928 MHz) are its BPSK PHY's channels 0 to 10. The sub-GHz BPSK PHY has no test signal and is untested, so the row's check proves the 2.4 GHz PHY only.
- `zwave_decode`: Z-Wave frames (ITU-T G.9959), decoded by OnAir's receiver through the onair-rx handler. The row has no decoder of its own, so only a handler runs it. One job reads every channel of one region inside its band: start it with a band of 2 MHz. The handler takes 2 MHz of IQ; EU's three channels, 868.42, 868.40 and 869.85 MHz, fit around 869.13 MHz. The job exits at start when no region has a channel inside the band.

  Each event is a frame. `home_id` is 8 hex digits, the network. `src` and `dst` are node ids as integers; 255 is the broadcast, and a multicast has no `dst`. `frame_type` is `singlecast`, `multicast`, `ack` or `routed`, and `rate_bps` is 9600, 40000 or 100000. `secured` marks an S0 or S2 payload, which stays encrypted; the event also has `freq_hz` and `len`. OnAir's packet carries the data rate and not the channel, so `freq_hz` is inferred from the region and the rate.

  `freq_hz` is null where the band holds two channels of one rate (Japan, Korea). Nothing is decrypted. The MPDUs go to a packet file: a byte for the data rate, then the frame. OnAir writes them as link type 148 (USER1), which the node names for Mode S, so the entry remaps them. The node's captures carry Z-Wave as USER2 (149). For that type, Wireshark needs its DLT_USER table pointed at OnAir's Z-Wave dissector (`onair-rx --lua`).

  Ranges and bands: the regions are EU, US, ANZ, HK, IN, RU, CN, IL, JP and KR. Their ranges, 865 to 870 and 908 to 927 MHz, are the channel tables of the ITU-T G.9959 regional frequencies as OnAir carries them. The channels at 9.6, 40 and 100 kbit/s fit a 100 kHz band.

## Field craft

Measured facts first, then method. Verify against the node's `knowledge lookup` before you rely on any of this.

### Where to look

- Radiosondes: 400-406 MHz. RS41 is GFSK at 4800 baud, about 10 kHz wide.
- APRS: 145.175 MHz in AU, 144.800 MHz in EU, 144.390 MHz in the US. AFSK at 1200 baud. On 2 m, identify tries `aprs_decode` only in 144.38375-145.18125 MHz, the centres ± half its 12.5 kHz channel. On 70 cm it tries the catalogue's 430.3375-434.6625 MHz. Its `band.range_hz` lists both.
- POCSAG: the preamble is 576 bits of alternating 1/0, then the 32-bit sync word 0x7CD215D8. Common rates are 512, 1200 and 2400 baud.
- ADS-B: 1090 MHz, PPM at 1 Mbaud, 112-bit extended squitter.
- AIS: 161.975 MHz (channel A, 87B) and 162.025 MHz (channel B, 88B), worldwide. GMSK at 9600 baud, 25 kHz channels; HDLC frames with a CRC-16.
- Digital video links (WHDI, WiFi HDMI kits, DJI): a 20-40 MHz OFDM carrier at 5 GHz with no line structure. `video_decode` never locks on it. Report it as not yet decodable, and do not try another demod. That answer differs from `insufficient bandwidth`, which names the source's cap.
- MeshCore: LoRa around 915 MHz in AU and 869 MHz in EU, 250 kHz wide. It is not decodable without the network key: classify and report, and do not try to decode.

In a licensed band, with the ACMA register attached (`--knowledge-acma`) and a station set (`station_set`):

1. Call `knowledge_lookup` on the band first, before you demodulate anything.
2. Report the nearest `tx` assignment's `licensee`, `site`, `distance_km`, `power_w` and decoded emission.
3. Report the answer's `as_of`: the register is as fresh as its last sync. Say so when `as_of` is `null` or old.
4. Read `status` before you report an empty band. Only an `ok` answer with no assignment means nothing is licensed there.

An assignment whose `reach` says the site cannot plausibly arrive here is context, not an explanation. A register match is a hypothesis about who transmits, never a proof of what a signal is. Only a CRC-clean decode proves a protocol.

For a running job, ask `origin_lookup` with its `job` before you guess who transmits. The page lights the answer's sites on the map. Report a lit site as "the register's Example Water Authority at Example Hill is consistent with this signal", never "it is". Quote its `agree`: `fits`, `disagrees` or `unknown`.

A site with `heard` is consistent with the channel's decode, and still not identified. A VDL2 or ACARS job sets it: grade `from` for a station's own frame, grade `to` for a frame addressed to a station. `job_context.stations` counts them. Say "consistent with, and heard", and treat `from` as the stronger.

A site `confirmed` by a decoded identity is still a register match. An example is an APRS packet whose source callsign equals the register's callsign. Say "consistent with, and the packet's callsign matches", not "it is". The register can lack callsigns: the acma provider then reads them as null, and nothing is ever confirmed. An unconfirmed site is the normal case.

An `origin` summary of `no licensed transmitter on <MHz> MHz` is a finding: the register lists none there. `register gave no rows` and `no register provider` are not findings: the register was empty or absent. Nor are `register unreachable: ...` and `register could not list licences: ...`: the register could not be asked, or could not list its licences. A `bits` job's `origin` event is on no radio's feed: read the op's answer, or `job_context.origins`, rather than wait on a feed.

`classify` and an `identify` verdict carry `register`, the register's answer with the node's `verdict` on it. Report `agrees` as "consistent with the register's Example Water Authority at Example Hill". Report `disagrees` as what the register licenses there, beside what was measured. An `unlicensed` verdict is not evidence of wrongdoing. Class-licensed devices and mobile or portable stations are not in a register by site. So say "nothing in the register in range", never "an unlicensed transmitter".

### Decoding APRS and reading measurements

To decode APRS from a source, start the job and tail its events in one call: `zeta job start --kind aprs_decode --source S --center-hz 144800000 --bandwidth-hz 12500 --then-tail 1,5000`. It prints `[job_result, frames_result, {"stopped": true}]`. The job is stopped after the tail; add `--keep` to leave it running. Each frame's `payload` is one decoded packet (`src`, `dst`, `info`, `fcs_ok`).

A packet with a position in any of the three common formats carries `lat`, `lon`, `alt_m`, `course_deg`, `speed_kt` and `position`. The station then lands on the map and in the Subjects table. `data_type` says what the packet was. An empty frame list means no packet arrived within the timeout, not that none exist. Exit 2 with `[job_result, job_record]` means the job is not running. Read `state.reason`, such as a stage that failed on the source's blocks.

A `measure` job emits one event per second of IQ:

- `center_hz` and `bandwidth_hz`: the occupied band. That is the spectrum bins at least 6 dB above the noise floor, the band's 15th-percentile bin.
- `snr_db`: the peak above that floor.
- `burst`: true when the loudest 10 ms is more than 3 times the median 10 ms power.
- `symbol_rate_baud`: the keying rate when a symbol-rate line stands out, else `null`.
- `label.name`: `noise`, `carrier`, `fm`, `fsk`, `psk`, `ook` or `unknown`. `noise` is SNR under 6 dB. `carrier` is a steady envelope with no modulation, and `fm` one with deviation. `fsk` is two tones 500-3000 Hz apart, on RF or in FM audio.

Report `unknown` as unknown, with the measured fields. A `measure` event with `partial: true` covers a window cut short by a gap, lag or retune, and spans only its samples. `partial: false` is a full second. `classify` and `measure` analyse only the selection or job band. A `measure` event's `center_hz` is absolute RF, within that band. `spectrum` covers the whole source band.

A `spectrum` event is one row of power-averaged spectrum, 20 per second of signal time. It has `size` bins lowest frequency first, `bin_hz`, `center_hz` and the levels quantised as `q` (0-255 per bin). The dB of bin k is `floor_db + q[k] * step_db`. `floor_db` sits 5 dB under the row's 2nd-percentile bin. So a `q` near 10 is the noise floor, and 255 means at least 127.5 dB above `floor_db`.

A row can carry `masked: [[lo, hi], ...]`: bin index ranges (`lo` inclusive, `hi` exclusive) the receiver could not see honestly. Examples are a scan step's DC notch and its band edges. Read them as no data, never as a quiet band. The `q` under them is present only so an older reader sees a whole row. A scan's steps alternate between two grids a quarter step apart. A step's notch and edges in one sweep fall a quarter of the way into a row of the next, clear of its mask.

So judge a frequency from two consecutive sweeps.

A `measure` event always carries the burst features:

- `duty`: the share of the window the signal is on. A carrier keyed up for all but a 100 ms hole of a 2 s window reads 0.95, not 1.00.
- `bursts`, `burst_ms` and `period_ms`: `null` when there is no burst train.
- `power99_hz`: the width that holds 99 % of the excess power over the noise floor, in the band around the strongest line. It counts the bins at least 3 dB over the floor, and not a separate neighbour. It is `null` when no bin clears that, and absent from an older node.
- `order` (the FSK or PSK order: 2, 4, 8) and `tone_spacing_hz`, when a keying line or tone clusters stand out.

A burst train is at least two on-runs, or one of 3 ms or more, with the signal off between them. Off means the quiet chunks lie within 6 dB of the in-band noise floor, so clicks over a continuous signal do not count. In a burst train, the band, SNR, label, `symbol_rate_baud` and `order` are measured over the on-time only. They are not averaged into the silence.

A carrier up for most of the window, with an off part of noise, is gated the same way at any duty. The off part can be a key-up, a key-down or a drop-out between words. Its label is read over the samples where it is up. A keyed FM over reads `fm` (or `fsk`), and an over caught in a pause with no modulation reads `carrier`. The label's evidence then ends `over <on> s of <window> s`.

The envelope's spread is read beyond what the channel noise gives it at the SNR found. The evidence reads `<cv> beyond the noise's at <snr> dB`. So a weak FM over, a few dB over the noise, reads `fm`, or `unknown` while it fades, not `am`. Dense keying stays ungated.

So a low `duty` means the features were measured over the bursts. Report the burst timing (`duty`, `burst_ms`, `period_ms`) with them, and say the measurement is over the bursts. Never call the band quiet or `noise` on the strength of a whole-window average.

`symbol_rate_line` says where `symbol_rate_baud` came from: `runs`, `cyclo` or `keying`, and `null` without a rate.

- On-off keying whose envelope sits at two levels gets its rate from its run lengths. That rate is the chip: the unit every on and off run is a whole multiple of. So pulse-width keying, such as a 433 MHz remote, reads its chip rate, not its bit rate.
- The run-length rate is fitted over the whole window, even when it gated as bursts. It uses the measured band or, for a weak signal whose measured band is mostly noise, a narrower one. Such a window labels `ook` with no tones.
- Otherwise the rate comes from a cyclostationary line: the |x|^2 spectrum, or the envelope edges for on-off keying.
- A run-length rate is dropped for the other lines when its off runs are signal, not noise, as a PSK burst's envelope dips are. It is also dropped when twice its band holds FSK tones, or when the band carries a PSK order.

A rate is a hypothesis about the keying rate, and a short burst can give none (`null`).

### Decoding pagers, aircraft and FM data

Each of these is a mode row. `zeta modes list` gives its id (the `kind` to start), the `band` it expects with well-known `centers_hz`, and whether it is `ready`. `zeta modes show ID` prints the whole row. Read the band from the row, not from memory. The built-in rows say:

- POCSAG (`pocsag_decode`): 148-149 MHz in AU (148 637 500 Hz among them), 466 075 000 Hz in much of Europe, 929-932 MHz in the US. The band is 12 500 Hz. Identify tries it only in the catalogue's 138-175, 450-470 and 927.34-936.66 MHz (its `band.range_hz`).
- FLEX (`flex_decode`): 1600, 3200 or 6400 bps pagers. 929-932 MHz in the US, and 151.8-153.4 MHz elsewhere per the catalogue. It has no built-in centre: start it on the measured one. Identify tries it only in the catalogue's two ranges, 151.837-153.363 MHz and 927.278-936.598 MHz (its `band.range_hz`). 25 000 Hz band. It needs multimon-ng on the node's host.
- ACARS (`acars_decode`): the worldwide primary is 131 550 000 Hz. Europe adds 131 725 000 and 131 825 000 Hz, and North America 130 025 000, 130 450 000 and 131 125 000 Hz. Asia's is 131 450 000 Hz. Each band is 10 000 Hz.
- ACARS positions: a downlink whose text carries a position report (labels H1, 80, 16, 3L and QQ) carries `lat`, `lon`, sometimes `alt_ft`, and `position`. An uplink never does. That is the aircraft's own report, minutes old.
- VDL Mode 2 (`vdl2_decode`): 136 975 000 Hz worldwide. Europe adds 136 725 000, 136 775 000, 136 825 000 and 136 875 000 Hz. 25 000 Hz band. It needs dumpvdl2 on the node's host: the install hint names it, and the OpenWebRX+ apt repository packages it. An event is one AVLC frame keyed on the ICAO address `icao`; `addr_type` tells an aircraft from a ground station. Report its `summary`.
- VDL2 frames: a ground-station row's ACARS columns (`reg`, `flight`, `label`, `text`) name the aircraft of each uplink. An ADS-C report gives the frame a `position`. An aircraft frame whose ACARS text carries a position report (labels H1, 80, 16, 3L, QQ) gets `lat`, `lon`, sometimes `alt_ft`, and `position` too. That is the aircraft's own report, minutes old, and never placed over a decoder's structured fix.
- HFDL (`hfdl_decode`): see "Remote HF receivers (KiwiSDR)". 6 000 Hz band at a listed dial frequency, 2 800 000-22 100 000 Hz.
- AIS (`ais_decode`): 161 975 000 Hz (channel A) and 162 025 000 Hz (channel B), 25 000 Hz band, one job per channel. Identify tries it only there: its `band.range_hz` is 161.9625-162.0375 MHz. `plan_start` with `plan: "ais_vhf"` runs both channels. They share one 75 000 Hz capture window. "Decode AIS" or "track the ships" is the named set `ais` (`sets/ais.json`), that channel plan stored. Start it with `set_start`, `set: "ais"` and `radios` mapping `radio` to a source (see "Starting a named set"). It runs in-process, with nothing to install.
- AIS and the watch: never start a `watch` here. An AIS message is one burst of about 27 ms, too short for the watch's detector to announce. So a watch on these channels reports no signals and starts no decoder, however busy the channel is.
- AIS events: an event is one message keyed on the vessel's `mmsi`. It has `msg_type`, `channel`, `nmea` (the `!AIVDM` sentences) and, per type, the position, `sog_kt`, `cog_deg`, `name`, `callsign` and `destination`. Vessels land on the map and in the Subjects table, one row per vessel across both channels' jobs: the row merges on `mmsi`. A moving class A ship reports every 2-10 s, one at anchor every 3 min, and class B every 30 s. Names arrive in separate static messages, so a vessel's row fills over a few minutes.
- RDS (`rds_decode`): any FM broadcast station, 200 000 Hz band. The first event takes a few seconds.
- ADS-B (`adsb_decode`): 1 090 000 000 Hz with a 2 400 000 Hz band; under 2 000 000 Hz is refused. It needs dump1090 on the node's host. When dump1090 is missing, the startup handler report names it with its package. `modes_list` then shows `adsb_decode` `unavailable` with the reason.

"Set up a background decoder for all ACARS and ADS-B activity" is the named set `airband` (`sets/airband.json`; see "Starting a named set"). Call `set_list`, then `set_start` with `set: "airband"` and `radios` mapping two roles to sources. `wide` is a radio that captures 130-137 MHz at once, and `second` takes 1090 MHz, 2.4 MHz. The set starts one `acars_decode` on each of the seven channels, and `vdl2_decode` at 136 975 000 Hz in the same capture window. It starts `adsb_decode` on the second radio. Without dump1090 or dumpvdl2 on the host, that member is `refused` and the rest start.

By hand, `plan_start` with `plan: "acars_vhf"` and `kind: "acars_decode"` is the ACARS part alone. `channels` narrows it: `[5]` is 131 550 000 Hz. VDL2 on the same radio needs the pin first, in this order:

1. `source_pin` at 133 500 000 Hz / 8 000 000 Hz.
2. `plan_start`.
3. `job_start --kind vdl2_decode --center-hz 136975000 --bandwidth-hz 25000`.

Started the other way round, it is a `conflict` naming the ACARS jobs. A radio serves one band at a time, so ADS-B waits for a second radio.

With one radio, use the named set `airband_vhf` (`sets/airband_vhf.json`): `airband` without its ADS-B member. It has one role, `wide`, and starts the seven ACARS channels and VDL2 in one `set_start` with `members: null`. It is the set for "aircraft telemetry on VHF". It is also the one to start when `airband`'s `second` role has no radio. `set_start airband` is then a `conflict` on `radios.second`, or `other` when both roles name one source.

`airband_vhf_and_sos` adds the 121.5 MHz distress (guard) channel as an `am_demod` to listen to, in a 16 MHz capture window instead of 8. That channel is voice, not a data link: nothing from it reaches the map.

When rows declare `subject.merge`, as `acars_decode` and `vdl2_decode` both do, the page shows one aircraft table across the links. Its `Via` column lists the protocols heard. `merge_skip` names the subjects a row keeps apart, such as a VDL2 ground station, whose `reg` is the last uplink's aircraft. The seven `acars_vhf` jobs share that one table too. An aircraft heard on two ACARS channels is one row, and the heading lists the jobs.

`classify` never runs a program row such as ADS-B (`skipped_quick`: use `adsb_decode`). A CRC-clean decode is the strongest layer 2 evidence there is. A signature match without one is a guess: say so.

### Decoding modes

A decoder is a row, not code. `zeta modes list [--family F] [--state S]` shows every row with its `state`:

- `ready`: the node can start it. `job_start --kind <id>` takes the row's id.
- `unavailable`: the row is fine, but its program is not on this host. `reason` names the program.
- `broken`: the row did not parse or validate. `file` is the file to fix, and `reason` is `<field>: <error>`. A broken row never stops the node. It is reported at startup as `zeta: mode <id> (<file>): <field>: <error>`, and starts nothing.

Never invent an id. A `job_start` kind that is neither a built-in nor a row's id fails with an `unknown` error. Its `field` is `"kind"`, and `known` lists the built-in kinds and every row id. A row that is not ready fails `mode <id> is <state>: <reason>`.

**Handlers.** A program row needs an external program: `adsb_decode` runs dump1090, `flex_decode` runs multimon-ng, and others run their own. At startup the node prints one line per program:

- `zeta: handlers: <program>: found <path> (<version>)`, or
- `zeta: handlers: <program>: missing (apt install <pkg>; <url>) — modes: <ids>`.

A missing handler is not an error, and zeta never fetches or builds one. To install it, run the package command from the line, such as `apt install dump1090-fa` for dump1090. After installing a program or editing a row, call `modes_reload`, then read `modes_list`: the row turns `ready` with no restart. Name a program outside `PATH` with `ZETA_HANDLER_<PROGRAM>`, such as `ZETA_HANDLER_DUMP1090`; `ZETA_DUMP1090` still works. Programs run with a cleared environment, as plugins do.

A graph row can list helper programs (`decoder.handlers`): programs a stage of it needs on the host. A missing one makes the row `unavailable`, as a program row's missing program does. A helper program is not a handler of the mode (next section). The row's own decoder still runs, with the program inside one of its stages.

**Audio-input rows.** A program row can take demodulated audio instead of IQ. Its `decoder.demod` (`{kind: nbfm, deviation_hz, audio_rate_hz}`) names the demodulator. `input.container` (`raw` or `wav`) says how the audio reaches the program. The node expands it to `channel → nbfm_demod (squelch off) → external_decode`.

The sonde rows are the example. `rs41_decode`, `dfm_decode` and `m20_decode` run the rs1729 decoders `rs41mod`, `dfm09mod` and `m20mod`, from the package `sonde-decoders` (<https://github.com/rs1729/RS>). Each takes a 12 500 Hz channel anywhere in 400.05-406 MHz (`band.range_hz`, no `centers_hz`). A sonde's frequency varies by flight, so start the job on the measured centre. One sonde per job.

Their rows map the decoder's fields to `position` (`lat`, `lon`, `alt_m`), and name the GPS-time field in `time`. So events carry `position` and `t_ns`, and `summary` reads `{id} {lat?:.4},{lon?:.4} {alt?:.0} m {vel_v?:+.1} m/s`. A `?` field the decoder left out is dropped with its separator. `zeta modes check --strict` passes `rs41_decode` and `m20_decode` against the real `rs41mod` and `m20mod`, on a host that has them. `dfm_decode` has no synthesised test yet, so it prints `skipped: no test`, and `--strict` fails a row without one.

**Checking a row.** `zeta modes check [ID] [--strict]` runs each row's test on a local node, over a synthesised capture. It prints `<id>: ok`, `<id>: fail: <reason>` or `<id>: skipped: <reason>`. Skipped means no test, or the program is missing; `--strict` makes that a fail. It exits 0 when no row failed. Run it after you write a row, and before you trust it.

The synthesised captures are these:

| Capture | Its fields |
|---|---|
| APRS, POCSAG, RDS, ACARS, mode S identity, NBFM tone | — |
| RS41 (`rs41`) | `serial`, `lat`, `lon`, `alt_m`, `vel_v`, `frames` |
| Graw DFM (`dfm`) | `serial` as `DFM-<n>`, `lat`, `lon`, `alt_m`, `vel_v`, `frames`. `dfm_decode` has no row test yet, since `dfm09mod` never reads the serial back |
| Meteomodem M20 (`m20`) | `serial` as `M20-YMM-S-NNNNN`, `lat`, `lon`, `alt_m`, `vel_v`, `frames` |
| AIS (`ais`) | `mmsi`, `lat`, `lon`, `sog_kt`, `cog_deg`, optional `name`, `repeat`, optional `gap_ms` |
| FLEX (`flex`) | `capcode`, `text`, `baud` (1600 only), `repeat` |
| M17 (`m17`) | `src`, `dst` (callsigns of at most nine base-40 characters, `ALL` for broadcast), `can` 0-15, `frames` 1-250 of 40 ms |
| P25 phase 1 (`p25`) | `nac` 0-4095, `src` 24 bits, `dst` a talkgroup of 16 bits, `superframes` 1-20 of 360 ms, `encrypted`, `control` for a control channel |
| DMR (`dmr`) | `color_code` 0-15, `src` and `dst` 24 bits each, `superframes` 1-20, `origin` `repeater` or `handheld`, `second` (a call on slot 2), `encrypted`, `idle`, `control`, `talker_alias` |
| the generic `fsk`, `psk` and `ook` families | `bits`, hex or `pattern:<hex>` |
| impairments, on any capture | `snr_db`, `offset_hz`, `ppm` and `echo` `{delay_us, gain_db}` |

A pass is recorded (`checked` in `modes list`) for program rows, and for graph rows with helper programs. `--handler H` checks the mode's handler `H` instead of the row's own; without an `ID`, it checks every mode that has it. A handler file's result prints and records as `<id>@<H>`, its `checked` in `modes list`'s `handlers`. Some rows miss only optional helper programs: `p25_decode` and `dmr_decode` without `zeta-mbe`, `m17_decode` without `c2dec`. Such a row runs its test without them and passes, records no `checked`, and fails only with `--strict`. The check is local only: it is refused with `--node`, and while `zeta serve` owns the state directory.

**Writing a row.** Put one `*.json` file in the operator directory: `--modes-dir PATH`, default `$XDG_CONFIG_HOME/zetasdr/modes`, else `~/.config/zetasdr/modes`. The node reads it at startup and at each `modes_reload`. A row whose `id` matches a built-in replaces it; a new `id` adds a mode. Every field is required unless the schema marks it optional, and unknown fields are rejected. The simplest row is a copy of a built-in with a changed centre:

1. Take `zeta modes show pocsag_decode`, and keep the whole row.
2. Give it a new `id` and `name`.
3. Put the centre you measured in `centers_hz`. 148 812 500 Hz below is only a placeholder.

```json
{
  "id": "pocsag_local",
  "name": "POCSAG, local pager channel",
  "family": "pagers",
  "band": { "bandwidth_hz": 12500, "centers_hz": [148812500] },
  ...every other field of pocsag_decode unchanged...
}
```

Then `zeta modes list --state broken` must not list it, and `zeta modes check pocsag_local` must print `ok`. Centre the row on the measured signal, not on a raster. A graph row like this one reuses a built-in decoder at another centre. A program row declares its program, input format and output parser (`json_lines`, `sbs`, `nmea`, `kiss`, `text`, `multimon`). Read `adsb_decode`'s row for the shape.

**What the events look like.** Every decoded event carries `protocol`, `t_ns` and `summary`, the row's one-line rendering (`{address}: {text?}` for POCSAG). Report `summary`; the other fields are the decoder's own. An event can carry `access: "restricted"`: content a later access control can gate, such as pager text. Treat it as you would a private message, and report what the operator asks for, not every word.

**Subjects.** A row can name what its events are about with `subject`:

| Field | Meaning |
|---|---|
| `key` | The event field naming the subject: `icao` for an aircraft, `id` for a sonde, `src` for an APRS station. The page keeps one table row per key, rather than one ribbon per event |
| `name` | The plural noun, such as "aircraft" |
| `waterfall` | `summary` (one line for the job) or `fold` (one line per subject) |
| `columns` | The event fields shown, each with a `label` and a `unit` (`ft`, `m`, `kt`, `km_h`, `m_s`, `deg` or `null`) that the page shows as the operator reads it |
| `heading`, `label` | The event fields holding the heading in degrees and the name it is called by, or `null` |
| `track_points`, `track_min_m` | Shape the subject's track on the map: `track_points` is 100 when left out, at least 4; `track_min_m` is 0 when left out, not negative |

A fix joins the track when it is at least `track_min_m` metres from the last kept point, altitude counted where both have one. It also joins when `heading` has turned more than 10 degrees from that point's. The marker and the line's end are always at the latest fix. At `track_points`, the older half loses every other point, its first kept.

A bad `track_points` or `track_min_m` makes the row `broken`, naming `subject.track_points` or `subject.track_min_m`. Every named field must be in the event schema. Otherwise the row is `broken` naming it: `subject.key`, `subject.columns[<i>].field`, `subject.heading` or `subject.label`. A word outside `summary|fold`, the unit words or `m|ft` is `broken` too. It names `subject.waterfall`, `subject.columns[<i>].unit` or `position.alt_unit`.

A mode that reports altitude in feet says so in its `position`, with `alt_unit: "ft"` (`m` when left out). The event keeps its field, and `position.alt_m` is converted. A row without `subject` keeps one ribbon per event. An operator row can add one, as it can add a `position`.

**Quick answer or thorough.** `classify` is the quick answer. It scores every row against the layer-1 measurement, and tries the best 5 with a short decode. It lists each under `tried` with `proved`, `no_frame`, `skipped_band`, `skipped_span`, `skipped_quick` or `unavailable`. It never runs a program row, and it leaves out `m17_decode` (no quick decode), which only `identify` tries. A `no_frame` means nothing decoded in that span, not that the protocol is absent.

Use `identify` when `classify` leaves the answer open, or when the signal can be ADS-B. Start it with `job_start --kind identify` on the box, or one-shot with `zeta job start --kind identify ... --then-tail 3,10000`. The tail is capped at 10 000 ms; a larger timeout is `out_of_range`. So a one-shot `--then-tail` sees only a verdict that lands inside that window. The dwells run in sequence: 5 s for APRS, POCSAG and the sondes, 10 s for RDS and ACARS, 15 s for ADS-B.

For anything longer, start `identify` against `zeta serve` (`--node`). Then read `job_context` (`identify.verdict`), or `stream tail` the `candidate` events. `identify` holds the radio and measures 1 s. Then it runs each fitting ready row as a child job, in score order, for the row's dwell. Read its `candidate` events in order: each has `mode`, `score`, `outcome`, `evidence`, `summary` and the child's `job`.

A `proved` candidate ends the job, with the verdict in `job_context.identify`. It leaves that decoder running under `verdict.job`: stop it with `job_stop` when done. `--then-tail` already stops it, unless `--keep`. An exhausted list ends with `verdict.mode: null` and the layer-1 features. Report that as unknown, with those features. Do not guess a protocol from a `no_frame` list.

### More than one decoder for a mode

A mode can have several handlers, each decoding the same signal into the row's events. One is the row's own decoder: `builtin` for a graph or frame row, its program for a program row, `dump1090` for `adsb_decode`. Each handler file that lists the mode (`--handlers-dir`) adds one. `modes_list` gives each mode's `handlers` (`id`, `name`, `outputs`, `state`, ...) and `handler`, the one a start with no `handler` runs now. `zeta handlers list` prints them one line each. Handlers differ in what they output: one can give packets (`outputs` lists `packet`) where another gives only events.

- Leave `handler` `null` unless the operator names one or asks to compare two. The policy then picks a ready one. It takes the operator's ranking for the mode, then the node-wide one. Then it takes an in-process handler before a program, then the row's own.
- The node-wide ranking counts only for a handler that gives every output the row's own decoder gives. So on a voice mode it does not put OnAir's events-only handler first. What a plain start will run is `modes_list`'s `handler`, not the ranking as stored. Two jobs of one mode on one band with different handlers are two jobs, not a duplicate.
- To capture a decoder's packets, start it with `needs: ["packet"]` (`--needs packet`). The policy then passes over every handler without a packet output, whatever the ranking. When none is left, the start is refused, naming each handler and why. Then `job_attach` `packets` to it (see "Open decoded frames in Wireshark"). A job started without it can run a handler that gives none: `job_attach` then says which handler of the mode does.
- An `adsb_decode` packet file, from dump1090's Beast output or OnAir's, has `link_type` `mode_s` (`DLT_USER1`, 148). Each packet is one Mode S frame as received: 7 or 14 bytes with its parity. Wireshark reads it with the node's dissector, `docs/wireshark/zetasdr.lua` (downlink format, address, type code, parity).
- To compare two decoders on one signal, start the second beside the first: `job_start` with `beside: <the running job>` and the other `handler`. On the CLI that is `zeta job start --beside <job> --handler <id>`. It takes the same band and source, tunes and stops nothing, and both records carry a `group`. Read each job's events side by side: a decoder silent beside a busy one is the decoder, not the band.
- When the running handler gives no packets, the same start gets a packet file from one that does. Add `--needs packet`, and attach `packets` to the sibling. A retune of either moves both; `job_stop` stops one.
- A row with no decoder of its own (`decoder_kind` `null`; `decoder: null` in the file) runs only through a handler file's entry. These rows are `zigbee_decode`, `thread_decode`, `wisun_decode`, `ble_decode`, `lorawan_decode`, `zwave_decode`, `wifi_decode`, `tetra_decode`, `gsmr_decode`, `lte_decode` and `dvbs_ip_decode`. All are OnAir's, through `onair-rx`. Such a row is `ready` while an entry is. Otherwise it is `unavailable` with `no decoder of its own, and no handler for it is ready` and each entry's reason, and a start is refused with that text. A job of it always records its handler.
- Each of these rows carries `content: network_traffic`, on `modes_list`, the job's context and a stored capture's record. Nothing reads it yet, so do not treat it as a restriction. The packets are the point: start with `needs: ["packet"]`, and read the packet file in Wireshark. These rows give events for what a receiver reads, not decoded payloads. No key is loaded, and traffic to a terminal on TETRA, GSM-R and LTE is not decoded.
- Z-Wave's packet file is link type `USER2` (149), since 148 is the node's Mode S. It needs Wireshark's DLT_USER table pointed at OnAir's Z-Wave dissector (`onair-rx --lua`). One job reads one channel for Bluetooth LE, Zigbee and Thread; a second channel is a second job. Wi-Fi and LTE need 20 MHz, and a source that holds that rate without dropping samples. Read the dropped count and `input lagged` on the node's stderr.
- LTE's entry runs `--drop`, since it cannot keep real time without it. So a replay is read at real time, and a faster feed misses. `dvbs_ip_decode` is tried by identify, classify and a watch only when named (`identify.when_named`); started by hand, it runs anywhere. Install `onair-rx` 0.6.0, the least version `handlers/onair.json` names, before you start the node. An older wrapper is `unavailable` with `onair-rx <version> is older than 0.6.0`. `dvbs_decode`'s entry alone needs 0.7.0: with 0.6.0 it reads `onair-rx 0.6.0 is older than 0.7.0`, and the other rows stay ready.
- A job's record names what runs: `handler`, and `handler_named` (asked for, or the policy's). Its events carry `handler`. Judge what a job outputs by that handler's `outputs`, not the mode's: the mode's `outputs` are the union over its ready handlers. A handler without `audio`, such as OnAir's on DMR, P25 and M17, gives the calls as events only. They cannot be heard, and a transcriber attached to that job is refused (`job <id> has no audio stream`). To listen or transcribe, start the mode with `needs: ["audio"]` (`--needs audio`), which passes over such a handler.
- `handler_policy_set` is the operator's standing choice, kept across restarts: set it only on their word. Through `ask` the run needs `allow.handler_policy` (`zeta ask --allow-handler-policy`); else the call is refused as `not_allowed`: report the ranking you would set, do not retry. On the CLI it is `zeta handlers policy set --mode <mode> <id>...`; no ids clears it, and no `--mode` is the node-wide ranking. A running job keeps its handler. A restarted job whose chosen handler is no longer ready is chosen again, and its context says why.
- To check a decoder, or two handlers, against a stored capture instead of the air, replay it with `capture_decode`. Give `capture` (an id from `capture_list`), `kind` (a mode id from `modes_list`), `handler` (`null` for the policy's) and `packets`. On the CLI: `zeta capture decode --capture <id> --kind <mode> [--handler <id>] [--packets]`. The replay holds no lease and tunes no radio, so it never disturbs a live job. It ends `stopped`, with a note of how many events it decoded. A replay never resumes: run it again after a restart.
- A local `zeta capture decode` waits for the replay to end, and prints its record, note included. With `--node` it answers the job at once. A replay proves nothing live: it supersedes no signature, keeps no session, tallies nothing at the station and uploads nothing. Its events carry the recording's own time in `t_ns`: read them against the stored capture's `start_ns`, not the clock. A silent replay says the decoder found nothing in that recording, not that the band is empty.
- To compare two handlers, replay the same stored capture once per handler, and read each job's events. To get a packet file of a replay, ask with `packets: true` (`--packets`). That packet file starts before the first sample, whereas a `job_attach` of `packets` to a running replay misses what was already decoded. The handler must output `packet`; a mode with none is refused.
- A program that reads its input too slowly loses frames, and the job says so. `job_context.input` holds `skipped_frames`, `skipped_ms` (the time those frames spanned) and `last_skip_ns`, counted for the run and noted once a second. A job that lost nothing has no `input`. A wide band, such as a DVB-S one, loses frames sooner: read this before you blame the signal for a decoder that goes quiet. A `job_restart` starts the count again.
- A row's `decoder.handlers` are helper programs, not handlers. They are programs one stage of the row's own decoder needs, such as `zeta-mbe` for DMR and P25 voice. They do not appear in `handlers`.

### Frame rows and signatures

A frame row (`decoder.kind: frame`) decodes a framed burst in-process. Its `decoder` has `demod` (`{modulation, symbol_rate_baud, order, tone_spacing_hz}`), `framing` and `parser`. `framing` holds the `frame_decode` params: `sync`, `length`, `crc`, `encoding`, `whitening`, `bit_order`. `parser` is `opaque` by default: the frame's bytes in hex, with `crc_ok`. Each cut frame is one event.

`zeta modes check` tests a frame row over the `framing` family. It synthesises a framed capture from the row's own demod and framing, and expects a CRC-clean frame back.

A learned signature is such a row, written by the operator's accept. It is named `learned_` and the id lowercased, in the node's modes directory; the record's `decoder` field names it. A node with no modes directory writes no row, and says so. An existing row is kept as it is. A built-in or operator row that proves an overlapping signal supersedes the learned one. The learned row then leaves `modes_list`, and the record's `decoder` and `decoder_file` become `null`; its file goes unless the operator's or edited.

Parsers read a frame's bytes into fields, each behind the protocol's own check. They publish an event only when the check passes. Four exist, named by `decoder.parser` of an operator frame row:

- `dnp3`: every CRC-16/DNP.
- `iec101`: the repeated length, the checksum and the end byte; the variable-length frame only.
- `iec104`: the APCI and the ASDU header.
- `modbus_rtu`: CRC-16/MODBUS.

No built-in rows ship for them. A row with no well-known centre would be tried on every band, and `iec104` has no check strong enough to keep noise from proving it. The operator names the band, the centre and the framing in use.

Modbus RTU frames carry no sync word of their own: they are UART characters delimited by silence. So its row names the modem framing. For `dnp3`, `iec101` and `iec104`, the frame starts with the framing's sync word (`05 64`, `68`). The parser is handed the sync and the frame's bytes together.

The boundary the parsers keep is the spec's:

This decodes clear, unencrypted, standards-based framing that the node is lawfully receiving. It never attempts to break encryption, never targets a specific operator's link as the deliverable, and emits no transmit path. An encrypted or proprietary payload is reported as `framed, opaque` with its length and CRC status, not decoded.

### Watching a band for sondes

Radiosondes are rare. Brisbane Airport launches about twice a day: the synoptic 00Z and 12Z releases, roughly 10:00 and 22:00 local, a flight of two to three hours. A sonde on 400-406 MHz is there for that flight only. Nobody sits watching for one; a `watch` job does. It holds a band, spots a new signal in it, runs `identify` on the signal, and keeps the decoder that proves.

With one radio, pin or start the watch on the band, and let the decoder share the capture window:

1. Start the watch: `job start --kind watch --source S --center-hz 403025000 --bandwidth-hz 5950000` (400-406 MHz). The centre sits off any channel of interest, because the receiver's DC spike is there. The watch holds a rigid lease on the band, so other jobs on that source conflict until it stops.
2. Call `stream list`, then `stream tail` the watch's event stream. A `signal` event (`state` `new` or `gone`, `center_hz`, `bandwidth_hz`, `snr_db`) says something appeared. The watch's own events follow it: `identifying`, then `decoding` (`mode`, `job`, `placed`), or `unknown` with the layer-1 `features`. Report an `unknown` as unknown, with those features. The watch tries the signal again after a minute, three times at most.
3. Read `job context --job WATCH`. It holds `watch.signals`, `watch.decoding` (the kept decoder's `mode`, `job`, `source`, `since_ns`) and `watch.current` (the identify run in progress). The decoder is an ordinary job in `job list`; its events carry `id`, `position` and `summary`. The watch owns its own identify runs (`owner` in `job list`), and they leave no history.
4. `job stop` on the watch stops its identify run and every decoder it keeps. The watch itself stops a decoder whose signal is `gone` and silent for 120 s, such as a landed sonde.

A decoder the watch listed and the operator restarts with `job restart` is the operator's until they stop it, under the watch's default `on_restart: release`. For a signal that comes and goes, that is how a decoder is parked on it; a watch would stop it as `lost` between bursts.

The detector counts a bin occupied when it stands `threshold_db` (6) over the row's median bin, not its floor. It counts a run as a signal only when its energy reaches `energy_db` (30). The energy is the sum over the run's bins of dB over that median. A synthesised RS41 at 6 dB channel SNR clears both. On a noisy receiver, raise `energy_db` before `threshold_db`, with `graph put` on the `detect` node.

`--then-tail` on a watch tails its event stream: frame 1 is the `signal new`, frame 2 the watch's own event.

The identify run is tuned on the detector's centre, which is good to about one FFT bin: about 1.5 kHz at 6 MHz. `rs41mod` decodes only within about 1 kHz of the sonde's centre. Measured on synthesised frames, it is ok at ±1000 Hz and gives nothing at ±1500 Hz. So `identify` re-centres each trial on the layer-1 measured centre, and the verdict and the `unknown` record carry `recentred`. It does so only when the shifted band still fits inside the capture window, and the label is not `noise`.

When a sonde shows as `signal new` and still ends `unknown`, run a `measure` job on the signal's band. Then start `identify` (or `rs41_decode`) yourself on the measured `center_hz`.

With two radios, the watch keeps the first on the band and puts the decoder on the other. An example second source is the field host's B210, attached as `--source-node b210=b210@http://field-host:7374,max_bandwidth_hz=...`. Set it up in four steps:

1. `zeta source free --center-hz C --bandwidth-hz B` lists the sources that could take a band now. It is a suggestion, not a reservation.
2. `graph get` the watch.
3. On its `detect` node, set `decode_on` to `free`, and `prefer` to the source ids you want first.
4. `graph put`.

The decoder lands on a free source. When none takes it, the decoder falls back to the watch's capture window, and the `decoding` event's `summary` says so. `prefer` takes ids from `source list` only: an unknown one is refused (`prefer[<i>]: unknown source <id>`).

A limitation: the watch skips a new signal that another job already decodes only when that job holds a band on the watch's own source. It does not see a decoder you started yourself on the second radio. So the watch can identify the same sonde again, and start a second decoder on it.

The page shows a watch and its findings in these places:

- The waterfall shows a watch as an outline, with its signals marked. "Watch this band" in the box menu starts one. A `signal` is a mark, not a ribbon. The watch's owned identify jobs are hidden.
- A watch's `unknown`, `decoding` and `lost` events, and an `identify` job's `verdict`, are also kept as transcript lines. They read `<kind> <id tail>: <summary>`, with the register's nearest transmitter in an unknown's.
- What is this on a box ends with the register's answer. First comes its verdict, with the register data's date: `register agrees:`, `register disagrees:`, `nothing licensed in range;` or `register unreachable:`. `register unreachable:` is never "nothing licensed". Then come the band's purpose (`band: …`) and the top three transmitter candidates. Each candidate gives the holder, the site, the distance and bearing, the emission in words, and `expected about <n> dBm`. It adds `pointed away` when the station is off the antenna's beam.
- What is this then says what the first candidate belongs to: `belongs to: licence …, paired with … MHz`. On a stored capture it ends with the verdict line.
- The map is a tab beside the radio tabs, in the waterfall's place while it is selected (`view set main map|rf`; `view set map on|off` is the alias). Events with a `position` appear on it, whichever source their job runs on, the decoder on the second radio included. A row that names a subject gets a marker and track per subject, and other jobs one per job. The track is thinned by the row's `track_points` and `track_min_m`. The marker is turned to its heading, and labelled with its name and altitude.
- `view set home LAT,LON` sets home, and `none` clears it. While it is `none`, the page uses the station's position, read once at page load, when `station_set` gave one. The jobs pane then shows distance and bearing from home for a job with one marker.
- A row with `subject` columns also shows on the Subjects tab of the pane strip, beside the radio tabs. One pane shows at a time under the waterfall, chosen by its tab or `view set pane subjects|none`. `view set subjects on|off` is the same choice, and `auto` shows the tab only while such a job runs. The table has one row per subject, in metres and km/h, with the climb rate in m/s.
- A subject silent for `subject_dim_s` (60) dims, and one silent for `subject_drop_s` (300) goes. A click on a table row selects its marker, and the reverse. This state lives on the page, so a refresh refills from live traffic.
- The map uses vendored Leaflet, and fetches its tiles only when the browser is online. `map_tiles` picks the provider. `auto` is the theme's choice, else OpenStreetMap darkened by a filter under a dark theme, and plain OpenStreetMap under a light one.
- The Origins button, on a running job's row and in the Bits header, runs `origin_lookup` for that job and lights the sites on the map. Each register site gets one circle, its brightness the site's score times its freshness. Freshness counts from the later of the signal's last activity and the lookup, fading to nothing over `origin_fade_s` (300 s).
- A line runs to each site that fits or is unknown. It starts where the query was made: at the station, or at the Kiwi, marked with its id. A site whose emission disagrees with the measured modulation gets a dashed ring with no fill. A confirmed site has its own ring.
- A click on a lit site selects it, as a subject is selected: one selection for the page, cleared by a second click or Escape. The Subjects tab then names it under `Site`, with its holders and the register's count of its channels. That count comes from `register_site`, asked once per site. It reads `no channel list` for a site without an id, or a lookup that failed. The waterfall marks those of its channels inside the band shown.
- Selecting a subject marks the sites its job's answer matched. A lit site is a hypothesis. Read its tooltip (licensee, site, emission, score and agree, distance and bearing) before you say anything about it, and say "consistent with".
- The selected pane docks under the main view. With `view set dock right`, it docks as a third folding section of the side column; `auto` follows the theme's `layout.dock`.
- The box menu's "Capture bursts" starts a `capture` job on the box, fitted to the signal first, as a demodulator is. The Explore tab of the pane strip (`view set pane explore`) shows once a stored capture exists, and is selected the first time one appears. It lists the stored captures newest first, with What is this (`capture_classify`), Download (both SigMF files) and Delete. Delete needs a second click within 3 s. Delete all, above the rows, removes every stored capture not pinned, also on a second click within 3 s.
- The Jobs pane's Clear all (a second click within 3 s) is the typed `stop all`. It is one `jobs_stop` that keeps the page's spectrum, and then drops the finished rows, the ended fold's too. Clear stale beside it only drops those rows, as the typed `view clear` does, and stops nothing. A row that failed stays in the list, with its Restart button, until the operator dismisses it with `×`. Other finished rows move into the `ended: <n>` fold after `finished_rows_s`.

SondeHub is a feed out of the node, so nothing uploads unless the operator gave a callsign. Put `sondehub: {callsign}` on the watch's `detect` node, with `lat`, `lon` and `alt_m` only to override the station. `batch_ms` and `url` are optional. It is shorthand for `sink: {kind: sink_sondehub, params: {callsign}}`. Every decoder the watch keeps then gains a `sink_sondehub` node. Or `graph put` a `sink_sondehub` node on any sonde job yourself.

With no station set and no position given, the watch keeps the decoder without the sink. Its `decoding` entry carries `sink_error`, and the summary says `no station set`. A hand-placed sink in that state idles: `job_context.sondehub.idle` is true, with `last_error`. It never fails its job.

`job_context.sondehub` counts `sent` and `failed`, and keeps `last_error`. Events SondeHub would reject are skipped, not counted: no position, no `datetime`, no `frame`, or no numeric altitude. So `failed` means transport trouble. `lat`, `lon` and `alt_m` can be left out: the node's station (`station_get`) supplies them. With no station, the sink fails `sink.params.lat: no station set`. Do not invent a callsign or a position.

### Decoding every channel of a band

A watch can decode every channel that carries a signal across a span, not only identify one signal at a time. An example is the pager carriers of 148-149 MHz. It is a watch with `modes` on its `detect` node: the list of mode ids it can start. A watch without `modes` behaves as "Watching a band for sondes" says.

Start one in either of two ways:

- The set: `set_start` with `set: "pagers_au"` and one radio that captures 148.0-149.0 MHz (see "Starting a named set"). Its `pocsag_decode` watch is stored in `sets/pagers_au.json`, with the detector's policy set.
- By hand: `job_start` with `kind: watch` on the span, then `graph_get` the watch. On the `detect` node, set `modes` (`["pocsag_decode"]`), `persist_ms` (500 for a pager's bursts) and `width_hz` (`[6000, 25000]`). Set any of `gone_ms`, `hold_ms`, `cooldown_ms`, `confirm_ms` and `max_decoders` too. Then `graph_put`.

The page's "Decode across this band" in the box menu does the same. It sets `width_hz` to 0.5x to 2x of the first listed row's channel width. A bad `modes` entry is refused naming it, before anything starts or restarts. It can be an entry the node cannot run, a row the watch's band is narrower than, or a bad field.

What the watch does, and what you read of it:

- A signal is matched to the listed rows by width. It fits a row when its measured width is within 0.5x to 2x of the row's channel width. A strong signal reads wider than its channel, which is why the fit is tolerant. A signal read at the detector's `width_hz` floor (within 10 % of it) fits from 0.4x instead. The detector drops narrower runs, so a clean pager that reads narrow shows at the floor. A 6 kHz floor then still reaches a 12.5 kHz row.
- The nearest ratio starts a decoder directly, on the signal's measured centre, never on a raster or a register centre. The `decoding` event then says `via: modes`, and no `identify` run starts. Rows tied for nearest run an `identify` restricted to them. A signal no row fits is `unknown` with its measured features, and is retried as for any watch.
- A steady spur at a fixed RF reads as a signal the watch keeps starting a decoder on. Centre the capture window on it, so the DC mask hides it. `pagers_au` sits on the B210's 148.500 MHz spur for this reason.
- `decode_on` stays at `capture` (the default) for a span: the radio does both. `decode_on: free` is honoured, and the cap bounds it. But a span's decoders are many, and a free source holds few: leave it.
- A watch never retunes, widens or pins the radio, and never stops a job it did not start. A decoder you started by hand inside the band is left alone. A signal it already decodes is not started again.
- At most `max_decoders` (16) decoders run at once, on any source. A signal over the cap is `waiting`, with one event per signal. A slot freed by a `lost` decoder goes to the present waiting signal that ranks highest: a known channel first, then score, then SNR. Nothing is pre-empted. `jobs_stop` of the decoders' job kind frees the slots.
- A decoder is `lost` with a `why` from a closed set. `gone and silent`: its signal is gone, and it sent no event for `hold_ms` (120 000 ms by default). `not seen again`: a known channel seeded at start that no signal appeared on within `hold_ms`. `unproven`: a direct start that published no event within `confirm_ms` while its signal was present; `confirm_ms` 0 turns this off. And `relaunch failed`.
- A lost decoder's channel, and that of one you stopped, is cooled for `cooldown_ms` (30 000 ms; `job_context.watch.cooled`). A signal on it is tracked, but not started until the cooldown passes. A signal still present after a loss the watch raised counts a try. So does one whose decoder failed (`cooled` `why: "failed"`), while a decoder you stopped counts none. After 3 tries, a carrier no decoder proves is left alone until it goes and comes back. These cooldown and retry rules apply to span watches only.
- `job_context.watch` holds `cap`, `known` and `cooled`, beside `signals`, `decoding` and `current`. `cap` holds `max`, `decoding`, `waiting` and `choosing`. `choosing` is the signals a choosing watch tries with nothing kept, each holding a slot; the `waiting` summary then ends `, <n> choosing`. `cooled` is the channels in cooldown.
- `known` is `{providers, assignments, channels}`. `providers` is what the knowledge providers were asked and answered. `assignments` is the licensed transmitters whose emission fits a listed row. `channels` is the listed rows' centres in the band. An unreachable register cannot be told from an empty one. So say "the register gave none", not "nothing is licensed".
- A known channel ranks first for a slot. `seed_known: true` on `detect` starts a decoder on each at once. A known channel never moves a decoder.
- A node restart or `graph_put` re-adopts the decoders. One whose signal does not reappear within the longer of `gone_ms` and `hold_ms` is stopped.
- `job_stop` on the watch stops its decoders too; that is the operator's call, as for any stop. The page folds the decoders under the watch's row. It merges their subjects into one table with a Channel column.
- The pager rows (`pocsag_decode`, `flex_decode`) carry `access: restricted`, and the watch does not change it. Treat their text as "What the events look like" says. Whether pager traffic can be received lawfully depends on local law, and that is the operator's responsibility.

### A watch that chooses each signal's job

`on_signal: choose` on a watch's `detect` node starts the node's choice for each new signal, instead of an identify run. The default is `identify`. `choose` needs `modes: null`; `modes` beside it is refused.

The choice is the answer `classify` would give for the signal's centre, over the newest `slice_s` of the ring. On a voice channel that is a demodulator row such as `fm_demod`, with the channel plan's deviation. It is a decoder row when a quick proof settles it. It starts on its measured centre, its band kept inside the capture window.

`attach` lists what the watch attaches to each job it starts, each where it applies. `transcribe` goes to a job with audio. A row that rides with a demodulator, such as `rds_decode`, goes to each job whose row it rides with; `modes_list` gives each row's `rides`. Any other entry is refused at the start, naming it. A rider the choice proved is attached whether or not `attach` names it. So a watch on a broadcast station keeps `wfm_demod` with `rds_decode` riding on it.

A rider that does not attach is noted in the summary (`<row> did not attach: <why>`), and the job runs on. The `decoding` event says `via: choose`, and the summary names the choice (`choice: best_guess at step 1`). `job_context.watch.decoding[]` carries `attached`, `held` and `choose`. `attached` is a list: the transcriber, then the riders. `choose` is the watch's own `choose` child, until it settles.

- Probation (`probation`, default true) applies when the answer is an unproved demodulator, and a ready decoder row could still prove otherwise (`could_prove`). An example is DMR or P25 on an FM voice channel. The job then starts held: its record carries `held: {reason: "probation", since_ns}`. It runs and shows its squelch, the mix leaves it out, and its transcriber keeps its lines.
- The watch's `choose` then settles it. That `choose` is owned and transient, of surface `watch`, and runs up to step 3 by default. It takes the watch's own classification of the signal and the samples it read, so the band is classified once. The hold lasts only through its step 2: the watch's slice replayed through those rows, a few seconds. A proof there replaces the job.
- Step 2 proving nothing lifts the hold: the job joins the mix, and the kept lines are published with their own times. The `choose` goes on to step 3, where a proof still replaces the job. The summary says `its choose's step 2 proved nothing (step 3 goes on)` when step 2 ran. When it did not run, it says `its choose's step 2 did not run (<reason>); step 3 goes on`, such as for a slice the trial quota cannot hold. The hold is lifted either way.
- A proof of a rider of the kept job's row, such as `rds_decode` on its `wfm_demod`, does not replace the job. The rider is attached and the hold lifted, and the job keeps its id. Only a proof of another job replaces the job. If a decoder proves, the transcriber and the job are stopped, and kept lines still held are dropped. The decoder starts in its place, with the transcriber on its audio when it has any. A proved row that does not start leaves the signal `unknown`, retried later.
- Anything else, such as the same demodulator or can't tell, lifts the hold if it still stands. A summary that names the hold names the rows it waits on. `probation: false` starts every answer unheld, and the `choose` can still replace it.
- An answer with nothing in `could_prove` starts unheld, with no `choose`: an AM voice channel, or a plain FM channel no ready decoder fits. Every proved answer starts unheld too.
- An answer with no job but rows in `could_prove` starts nothing to listen to. An example is a weak digital carrier that reads `unknown`, whose width fits DMR or P25. The watch starts its `choose` with nothing kept, and publishes `choosing` (`signal`, `job` the `choose`, `source`, `rows`). The summary reads `choosing at <MHz>: can't tell (<reason>); its choose tries <rows>`. The signal is listed in `job_context.watch.choosing`, where it holds a decoder slot.
- A proof then starts the proved job, unheld, `via: choose`. No proof, or a proved job that does not start, is an unknown try as before. The try ends when the signal is `gone`.
- A node restart while a job is held brings the job back held, and its `choose` does not resume. The watch lifts the hold, and the first answer stands.
- A demodulator's liveness is its squelch. It is stopped `gone and silent` once its signal is gone and its squelch has stayed shut for `hold_ms`. A row that publishes nothing (`wfm_demod`, `ssb_demod`) is stopped once its signal has been gone for `hold_ms`. The transcriber is stopped before its job.
- `decode_on` does not apply: a chosen job runs in the watch's capture window. A band the choice cannot tell, with nothing in `could_prove`, is `unknown` and retried as an identify's unknown. So is a job that does not start.
- `held` is not a mute: mutes stay per channel. A held job's row on the page reads `held`.

### Remote HF receivers (KiwiSDR)

A KiwiSDR source covers 0-30 MHz and delivers 12 kHz of IQ per connection, so `bandwidth_hz` is at most 12 000. Work one HF channel at a time, with `measure` jobs or `classify` selections inside the band you tuned. An example is 7 100 000 Hz with 10 000 Hz for 40 m. Do not run wide `spectrum` sweeps.

A Kiwi has a limited number of user slots. With all of them taken, the source faults with `too_busy`, and the job fails with that reason. Report it, and do not retry in a loop.

The connection opens on the first tune, and holds a slot until the node exits. Reception depends on the site. The receiver's location, antenna, local noise and the time of day decide what is audible. So an empty band on one Kiwi says nothing about the band elsewhere.

`source_list` gives each source a `position` `{lat, lon, alt_m, from}`. `from` is `status` when the source reported it: a Kiwi with GPS reads `gps=` and `asl=` from its status page, once per connection. `from` is `configured` when the position came from `--source-position ID=LAT,LON[,ALT_M]`. `position` is `null` otherwise. A signal heard through a Kiwi was received there, not at the station. Do not measure its range or bearing from the station.

HFDL (`hfdl_decode`) needs dumphfdl on the node's host. It works on a Kiwi unresampled: `center_hz` is the listed (dial) frequency, and `bandwidth_hz` 6 000. The signal sits 1.44 kHz above the dial frequency, so a `measure` box on the carrier reads 2.4 kHz of PSK offset up. A ground-station squitter every 32 s proves the channel; an identify dwell of 40 s holds one. Frequencies come from a list, not a raster: dumphfdl's `etc/systable.conf` upstream, or the operator's own.

HFDL events are keyed on `icao`, known once the aircraft's logon was heard. They carry `gs` (the ground station), `pdu`, `flight`, and a `position` from performance-data PDUs.

### Sources on another node (federation)

A `--source-node` source is a receiver attached to another ZetaSDR node, typically a Raspberry Pi at the antenna. That node ships narrowband IQ by default, 250 kHz at most, which a LAN or WiFi link carries comfortably. Work one channel at a time with `measure`, `aprs_decode` or `classify` inside it. Widen it only when the job needs it, with `max_bandwidth_hz=N` on the flag. Expect a slow link to drop blocks rather than slow down. A `bandwidth_hz` over the cap is `out_of_range`, with `suggested` set to the cap.

Each tune runs a `passthrough` job on the remote node, so that node's `source list` and `job list` show the source as held. Another caller there sees the lease conflict, instead of a silent retune. If the remote node goes away, the local source faults naming its URL, and the job fails with that reason. Report it, and do not retry in a loop.

### External stages

A plugin registered with `--plugin KIND=PATH` is a stage kind like any other. `schema` lists it under `stages`, with its `params_schema`. Use it by adding a node of that `kind` to a job's graph: `graph get`, edit, `graph put`. No job kind starts it on its own. A plugin that crashes or misbehaves fails its job, with a reason naming the plugin.

A plugin speaks wire protocol 1 or 2. Its `hello` names the version, and the node answers `run` with the same one. Protocol 2 adds the `video` stream. A frame carries one image: `{"width", "height", "format", "frame": N}` in its header, and the raw bytes as its body. `format` is `rgb8`, `gray8` or `png`, and `N` is the body's byte count. The body is `width x height x 3` bytes for `rgb8`, `width x height` for `gray8`, and any non-zero length for `png`.

A body that does not fit its format is refused. Neither protocol carries compressed video (`fmp4`) or `sink`. A protocol-1 plugin that declares a `video` port is refused at startup. A `stream tail` of a video stream shows each frame as `{"width", "height", "format", "bytes": N}`. It adds `"part"` (`init`, `key`, `delta`) on `fmp4`, and `"mime"` on an `init`. A tail of a compressed stream starts with its newest `init`.

### Bit streams

A layer-4 decoder, for a signal with no known decoder worked by hand, reports the bits it sliced as `event` frames of this shape: `{"protocol": "bits", "rate_baud": N, "bits": "<hex>", "count": N, "t_ns": N}`. `bits` is the sliced bits, packed most significant bit first and written in hex. `count` is how many bits it holds; the last byte is padded with zeros. `rate_baud` is the symbol rate it was sliced at, and `t_ns` the time of the first bit. An event is at most 64 KiB. No stage emits it yet; it is the shape a layer-4 stage will emit.

### Transcribing a channel

Start the demodulator, then attach the transcription to it. The attached job reads the demodulator's audio, holds no radio lease, and ends when that job stops:

1. Start the demodulator: `job start --kind wfm_demod --source S --center-hz 100500000 --bandwidth-hz 200000`. For a voice channel, use the demodulator row for its layer-1 label. That is `classify`'s `choice.job` when it names a demodulator row, or a row of `modes_list` with `role: demodulator`. Note the job id.
2. Attach: `job attach --kind transcribe --job THAT_ID`. Its chain is `stream_in → denoise → vad → transcribe`. It has no `denoise` when the demodulator already denoises its own audio (below).
3. `stream list` shows two event streams on the attached job, `vad`'s and `transcribe`'s; `stream tail` them. A `transcript` event is one utterance (`text`, `language`, `start_ns`, `end_ns`). `vad` events mark where speech starts and stops. An empty tail means no utterance ended in the window, not that nothing was said.

`stream_tail` the source's feed to see every transcript, `vad` and `squelch` event of every job on the radio in one call. The feed is the `event` stream with that source and no `job` in `stream_list`. Each frame names its job.

The node needs a speech backend (`--stt-socket` or `--stt-node`). Without one, the attached job fails naming it: report that, and do not retry. The attached job transcribes `en` unless it was attached with `language`. A language the backend does not list fails the job, naming the languages it has; `GET /stt/languages` lists them. Do not guess a language from the band.

Music and noise are gated, not separated: `vad` passes any loud audio. So a music station, or a broadcast with a bed under the voice, yields poor or empty text. Say so, rather than report the text as the speech. Separation is a slot: an external audio-to-audio plugin replaces the `denoise` node, such as `--plugin separate=PATH`, a Demucs wrapper. Put it in with `graph get` of the attached job, edit, `graph put`; the job restarts on `graph put`. `examples/python/separate_stub.py` is that plugin with a pass-through body, and the how-to page on setting up a speech backend gives the daemon install.

`queued_ms` on a transcript is how long it waited for the speech daemon, which takes at most 4 calls at once. `dropped` with `reason: busy` means the daemon had no slot for 30 s. `reason: queue` means the job's own queue of 4 was full. Utterances under `min_utterance_ms` (700) are not sent at all. The job's context counts them under `transcribe.short`.

An `fm_demod` shapes its audio as a voice receiver does. After the discriminator, a 3.4 kHz low-pass (`audio_lowpass_hz`) and a 6 dB per octave de-emphasis (`deemphasis_us`, 530) take out the hiss above the voice. A weak signal carries that hiss. The audio-input decoder rows keep the flat discriminator they decode from (`null` for both).

Every voice demodulator (`fm_demod`, `am_demod`, `ssb_demod`) also takes `denoise: true` on its node. Set it with `graph get`, edit, `graph put`; the page's outline menu offers "Denoise on/off". RNNoise then runs on its audio output, so the page, a `--then-tail` and any attached transcriber all get the cleaned audio. A `transcribe` attached to such a job runs without a `denoise` stage of its own. It is a speech model: off by default, and never on a decoder row, since a tone or a data burst comes out mangled. It adds one 10 ms frame of delay, which the audio frames' spans account for, so transcripts and ribbons keep their time.

These params are carried like the squelch. A `graph put` that changes only them keeps the job re-expandable, and a `job retune` keeps them.

A `fm_demod` or `am_demod` has an automatic squelch: an idle channel publishes no audio, so a quiet transcript is normal. `squelch` events say why a row is quiet: idle, or open. It opens 6 dB over the tracked noise floor (`squelch_db: null`, the default), and closes after 300 ms under it. To fix or disable it, `graph get`, set `squelch_db` or `squelch: false` on the demodulator's node, then `graph put`. `squelch_db` is an absolute threshold in dBFS, -120..=0, not dB above the floor. Such a put keeps the job re-expandable at later capture window changes.

A `--then-tail` of an idle squelched channel is empty: that is the squelch, not a fault.

### Decoding digital voice

Three rows decode digital voice in the node: `m17_decode`, `p25_decode` (P25 phase 1) and `dmr_decode`. Each takes a 12.5 kHz channel on the measured centre, with no band or channel raster assumed. For example, `job start --kind p25_decode --source S --center-hz HZ --bandwidth-hz 12500`, and the same with `m17_decode` or `dmr_decode`. All three are 4FSK at 4800 baud, so a measurement does not tell them apart. When the mode is not known, `identify` tries them: P25 and DMR dwell 2 s each, after any row whose centre matches. D-STAR, NXDN and System Fusion have no decoder row.

M17 runs on a 2 m or 70 cm channel. Each stream gives two events. The first comes when its link setup is in hand. That is at its first frame or, when the job joins mid-stream, within six frames from the LICH. `frame` says which. The second comes at its end (`eot: true`, the last frame number).

Both events name `src`, `dst`, `can`, `type`, `encryption` and `codec`, and `lat`/`lon` when the stream carries a GNSS position.

Its speech is ordinary job audio: the page plays it, and `job attach --kind transcribe --job THAT_ID` transcribes it, as it does a demodulator's. An encrypted stream (`encryption` not null) is reported with its fields and never decoded, so it has no audio. The speech comes from `c2dec` (package codec2) on the node's host.

`c2dec` is optional, as `zeta-mbe` is for P25 and DMR. Without it, the row stays `ready`, and lists `c2dec` in `missing`. Every stream is then reported with its events and no audio. `job context` says so once under `m17.vocoder`, with how to install it. The job looks for `c2dec` when it starts, so restart a job to use one installed meanwhile.

When `c2dec` exits mid-stream, the events keep coming, and that stream's audio stops. `job context` says why under `m17.vocoder`, and the next stream starts it again.

**P25 and DMR calls.** Each call gives two `type: call` events. The opening one comes when the call's link control and its encryption are both in hand. On P25 that is the first LDU1 after the header; on DMR, the first burst after the voice header. A job that joins mid-call gives it later.

On P25 that is within about one and a half superframes: an LDU2 for the encryption, then an LDU1 for the radio. That is about 540 ms at worst. On DMR it is within one superframe (360 ms) of the first sync heard on the channel, of any kind. On a DMR repeater, that is up to about 420 ms. The closing event (`eot: true`) comes at the terminator, or when nothing has come for more than a superframe. Both events name these fields:

| Field | Meaning |
|---|---|
| `src` | The calling radio's ID |
| `dst` | The talkgroup or the called radio |
| `call` | `group` or `private` |
| `encrypted`, `emergency` | Whether the call is encrypted, and whether it is an emergency call |
| `frames` | Voice frames so far |
| `errors` | Bits the protocol's own codes corrected so far |
| `audio`, `silent` | Whether the call is heard, and why not (see "Their speech") |
| `stream`, `program` | Its slot's stream, and whether its speech is on the main stream (see "Two slots") |
| P25 only: `nac`, `mfid`, `algid`, `kid` | `algid` and `kid` are null on an opening event that only the link control marked encrypted |
| DMR only: `color_code`, `slot`, `origin`, `fid` | `slot` is 1 or 2, null for a handheld; `origin` is `repeater` or `handheld` |

A channel that carries no call gives one `type: channel` event instead: a P25 control channel, or an idle or control-only DMR repeater. It comes when its network is first decoded, and again only when it changes. It holds `nac` or `color_code`, `control: true` once trunking signalling has been seen, and `network`. `network` is the line its summary shows (`control channel, NAC 291`). It has no `src`, so it adds no row to the Subjects table.

P25 trunking and packet units are counted in `job_context.p25`, not parsed. A P25 call whose link control is itself encrypted names no radio, and gives no event.

A P25 packet data unit gives a `type: packet` event from its header block, whether or not a call is open. Its fields:

- `llid`: the radio it is for when `outbound` is true, else the radio it is from.
- `sap` and `service`: what it carries, such as `packet data`, `registration and authorisation` or `key management`. `service` is null for a number the node has no name for.
- `response` and `status`: a response packet (format 3) has these in place of `sap` and `service`. Their values are `ack` with the number of the packet acknowledged, `nack` or `selective retry`. A run of `ack` events counting up to one radio is the fixed station acknowledging packets that radio sends on the input frequency.
- When the data blocks decode and the packet CRC-32 checks: `bytes`, `payload` (hex), and `message`, an IPv4 line where the packet carries IP.
- `encrypted` (an encryption-sync header; the node holds no keys), `format`, `confirm`, `mfid` and `blocks` (the data blocks after the header).

A packet whose data blocks or CRC-32 fail still gives the header event, without the payload fields. A header that fails its check is only counted; `job_context.p25.packet_units` counts both.

**Their speech.** It is ordinary job audio, as M17's: the page plays it, and `job attach --kind transcribe --job THAT_ID` transcribes it. It needs `zeta-mbe`, a small program the operator builds on the node's host. Build it with `bash tools/install-vocoders.sh` from a source checkout. The how-to page on building the vocoder gives the steps, and what the build leaves to the operator.

Like M17's `c2dec`, `zeta-mbe` is optional. Without it, both rows are `ready`, `modes_list` names it under `missing`, and every call is still reported. `job_context.p25.vocoder` or `job_context.dmr.vocoder` says how to install it. It is looked up at each call, while M17's `c2dec` is looked up only when its job starts. So one installed while a job runs is used from the next call.

A call event's `audio` says whether the call is heard. When it is `false`, `silent` says why: `no_vocoder`, `encrypted`, or `vocoder_failed`. `vocoder_failed` means the vocoder exited, or gave nothing for 2 s, mid-call; the next call starts it again. The row's summary and the Subjects table's Silent column show it. A clear call's speech starts once its encryption is known, so a P25 call joined mid-call is heard from its first LDU2.

**Encrypted calls** are reported with both events, and never decoded. On P25 that is an algorithm other than `0x80`, or a protected link control. On DMR it is the privacy bit in the link control's service options, or a privacy header. The node accepts no keys of any kind, DMR basic privacy included.

On DMR, a clear voice header licenses the call's speech from the next burst. A link control that turns the call encrypted mid-superframe stops it from that burst. By then, at most bursts A to D of that superframe have reached the vocoder, as ciphertext, never decrypted.

On P25, an encrypted transmission can follow a clear one on the same network within 10 ms. With no terminator or header between them, and a first link control that does not decode, it is taken as the same call. Up to nine frames of it (180 ms) then reach the vocoder, as ciphertext, before its encryption sync stops it.

A radio that scrambles its speech without marking it (no privacy bit, no algorithm) cannot be told from a clear one. Its speech is fed and heard as noise, which is not a fault of the node.

**Two slots.** A DMR repeater can carry a call in each time slot, and both are decoded, each by its own vocoder. A `dmr_decode` job has three audio streams: `slot1`, `slot2` and the main stream. A handheld's speech is on `slot1`. Play, the mix and a plain `job attach` read the main stream. `job start --audio-policy` says what the main stream carries:

- `first_active` (the default): the call that started first, until it ends. A call that began meanwhile never joins it.
- `follow`: that call, then the one still going when it ends, from that moment.
- `all`: both calls, mixed. A call whose speech is held waits in the mix at most its hold (about 250 ms), and loses none of it.

A call with no audio (encrypted, or no vocoder) never holds the main stream. So an encrypted call does not keep a clear one off it. Each call event's `stream` names its slot's stream, and `program` says whether its speech is on the main stream. The policy is set at the start. A second start on the same channel with another policy is refused as identical. To change it, start the job again with `--replace` naming the running one.

To transcribe a slot, use `job attach --kind transcribe --job THAT_ID --stream slot1` (or `slot2`). Transcribing both slots is two attached jobs. On the page, the picker beside the job's play button chooses the stream that Play plays and Transcribe attaches to.

**Delays and the receiver.** A call's first speech can wait a little. Once per call, the receiver holds up to about 98 ms of symbols at a P25 call's start. At a DMR call's start it holds about 67 ms.

After one lost burst, a DMR call's speech is released superframe by superframe for the rest of the call. Each superframe waits for its own link control: about 240 ms of added latency from then on. Talker alias and GPS embedded messages are recognised, and do not split a call.

`job_context.p25.receiver` and `job_context.dmr.receiver` count `locks`, `false_locks`, `losses` and `off_deviation`. One or two `false_locks` near a call's start are normal: about 1 call in 500 at 15 dB. Only a count that keeps rising with no calls points to noise or a bad antenna. A rising `off_deviation` means a transmitter far off its declared deviation. A weak transmitter well off its deviation (about 20 % under, at 10 dB) loses about 0.5 % of its bursts. Lone very short bursts there lose more.

### Reading transcripts

Every transcript event of an attached job is also written to the node's `transcripts.log`. `zeta transcripts tail --lines N --job ID` reads the last lines: default 50, one JSON line each. A line holds `job`, `source`, `center_hz`, `bandwidth_hz`, `start_ns`, `end_ns`, `text`, `language`, `dropped` and `error`. So you can answer "what was said on 476.4 MHz" after the fact, without a live `stream tail`. It reads the state directory, so it does not work with `--node`. A line with `error` set is a failed utterance, not silence.

### Reading past events

Every event of every job on a source is also written to the node's `events.log`. That is every decoded frame, detection or transcript the source's feed carried, whether or not a page or a `stream tail` was open. `zeta events tail --lines N [--job ID] [--source ID] [--protocol NAME] [--replay]` reads the last lines: default 50, one JSON line each. A line holds `t_ns`, `source`, `job`, `channel`, `center_hz`, `bandwidth_hz`, `start_ns`, `end_ns` and the event under `event`. So "what did ACARS hear overnight" is `zeta events tail --protocol acars --lines 500` after the fact. "Which aircraft were up on 131.450" is the same, filtered by `--job`. A replay's events are marked `replay: true` and shown only for `--job` of the replay, `--source replay` or `--replay`.

It reads the state directory, so it does not work with `--node`. The log holds the last 32 MiB plus one rotated file; a job's events before that are gone.

### Taking the radio from another job

A source holds one tuning, so a second job that needs a different one gets a `conflict` error. Read it before you act: it names the holders (job ids, kinds and what each is doing) and lists options. The last option is `retry with replace: [<ids>]`. Report the conflict and its holders, and stop: the operator decides whether they go. Retry the same request with `--replace ID[,ID]` only when the request names those holders or the run allows it. A request for the new job does not name the jobs that hold its radio.

`--replace` works on `job start` and `source ensure`; `replace` is an array in the op. The named jobs are stopped and the new job started in one step under the source's gate, so nothing else can slip in between. Replace is not transactional. If a holder you did not name still conflicts, the jobs you named stay stopped, and the new conflict names the remaining holders. Every id must hold that source as a rigid lease. Otherwise the error is `unknown_job`, or `job <id> does not hold source <src>`.

Naming an elastic job is that error: nothing is stopped, and the elastic job keeps running. Never replace a holder you have not read, and say in the report what you stopped. Stopping or replacing a job is the operator's explicit decision. Hand-made jobs survive any request that did not name them.

The web page's own `spectrum` job is elastic (`job start --elastic`, `spectrum` only). It never conflicts, never blocks a retune, and follows each retune of its source. So it is not a holder to wait for or replace. `source list` shows such jobs under `elastic`, not `holders`. A scan on the source stops it, and the page restarts its view afterwards.

After a node restart, the capture window is restored: the band bounding a source's rigid jobs, when the radio can capture it. The jobs resume in it, widest first, the elastic ones next and a scan last. The scan waits for the radio if the others hold it. `zeta ops tail --lines N` (default 50) shows the last applied ops, with the transport that sent them: `local`, `http`, `ui` or `agent`. Use it to see who changed the radio.

### Holding a band

To keep many channels running on one radio, pin the capture window instead of letting each job retune it: `source pin --source S --center-hz C --bandwidth-hz B`. Add `--replace ID` for the jobs in the way. Centre the pin between the channels you want, not on one of them, so no channel sits on the DC spike. For example, UHF CB (80 channels) is held by `--center-hz 476918750 --bandwidth-hz 1000000`. The lease can round up (1 024 000 Hz), and every channel fits.

Jobs started inside the pin run on it without a retune. The pin and the gain are saved, and come back after a restart. Set the gain with `source gain --source S --db N`, or `--auto`. One-shot commands, read-only ones included, restore the pins and the gain of the sources they attach.

A pin admits jobs inside it. `source_free` lists a pinned source as free for a band the pin holds whole, when no job holds it. A set's `null` role can pick it. A start outside the pin is a `conflict` offering `unpin source S (source_unpin)`. It offers `stop one of the holders` only when jobs hold the source. A pin is not a holder, and is not in `--replace`.

Unpinning frees the radio for other work, and does not stop the jobs that were inside it; they conflict with the next retune. Read the conflict, and unpin only when the user wants the pinned channels given up.

### Channel plans

The AU UHF CB channel plan interleaves two rasters. Channels 1-40 sit 25 kHz apart, and channels 41-80 fall halfway between them. So every channel has neighbours 12.5 kHz either side. A strong ch20 transmission leaks into ch59 and ch60. It used to open both squelches, and echo the same words three times.

So an `fm_demod` on a channel plan's channel carries a guard. Its squelch stays closed while a neighbour `guard_hz` away is more than `guard_db` stronger. The `squelch` event says so, with `guarded: true` and `adjacent_db`. When a quiet channel shows `squelch` and no transcripts, read `guarded` before you conclude it is broken. The guard needs the squelch on; it is inert with `squelch: false`. A `graph put` with `guard_hz: null` turns it off.

Broadcast FM has no channel plan. Measure the band, and start on each station found the job its `classify` `choice` names.

To run demodulators on active channels only, not on all 80, use `examples/python/cb_watch.py`; `--dry-run` shows which channels the capture window holds. It keeps one elastic `spectrum` job. It starts `fm_demod` plus `transcribe` on a channel that stands 10 dB over the floor, and stops them after 60 s of quiet. For every channel at once, use `plan_start`.

### Stopping many jobs

"Stop all jobs" is one `jobs_stop` with `source`, `kind` and `plan` all `null`, not one `job_stop` per job: there are not enough turns for that. Name a `source`, `kind` or `plan` when the request does.

### Starting a whole plan

"Transcribe all the UHF CB channels" is one operation, not 80 starts:

1. Call `source_list`, and note the holders on the source you will use, other than `elastic`. The page's spectrum job is not a holder. A holder outside the channel plan's band makes the start a `conflict`.
2. Call `plan_start` with the channel plan, the `kind`, the `source` and `channels: null`. Give the channel numbers asked for instead of `null`, or a named `group` of the channel plan in their place. Add `attach: "transcribe"` when transcripts are wanted. Leave `deviation_hz` `null`: an `fm_demod` then takes the channel plan's own deviation (`uhf_cb_au` 2500).
3. Read all four lists of the result (`started`, `existing`, `refused`, `warnings`), and report them. Repeat the `warnings` to the operator; the speech backend's capacity is among them.
4. A `conflict` names the holders and starts nothing: report it and stop. The operator decides whether those jobs go. Do not retry with `replace`, or `job_stop` them, unless the request names them or the run allows it.
5. Complete a partial set by running `plan_start` again: running channels come back as `existing`.

A `not_allowed` result means the run cannot do that. The agent is not allowed to stop jobs, or to put any in `replace`, unless the operator unlocked it for the run. Do not retry, and do not work around it with other calls. Tell the operator to say `allow stops on` (`allow deletes on` for a refused `capture_delete`), or to press the retry button, then ask again.

### Starting a named set

"Start the airband set" or "decode every pager carrier" is one `set_start`, not its members by hand. A set is a stored file: roles (`radios`), never sources, and members that are `job_start`, `plan_start` or a watch.

1. Call `set_list` first. It gives the ids, each role's `note` (what radio it needs), the members and `running`. `running` says on which sources, and each job's state; `ended` marks one stopped or failed since. A set that is `broken` names the field: report it, and never work round it. `set_list` only reads.
2. Call `source_list`, and note the holders other than `elastic` on the sources you would use.
3. Call `set_start` with `set`, `radios`, `members` and `replace`. Map every role the chosen members use to a source that can capture the role's band, or to `null`. With `null` the node picks; report the picks from the result's `radios`. When the request names no radio, send every role as `null`. `members` is `null` for all; `replace` is `[]` unless the request named jobs.
4. Put only that set's roles in `radios`, exactly as its own `set_list` entry lists them. Never use a role of another set. `members` is `null` or a list of member ids (`["acars", "vdl2"]`), never the member records `set_list` shows.
5. Read the four lists, `started`, `existing`, `refused` and `warnings`, and repeat the warnings.
6. A `conflict` names the role, the source and the holders, and nothing started anywhere: report it and stop. The operator decides. `members` narrows the next request to what is free. Never retry with `replace`, or `job_stop` the holders, unless the request names them or the run allows it.
7. Run it again to complete a partial set: running members are `existing`.
8. `set_stop` is the operator's. Use it only when the request names the set, or you started the whole set in this run.

A set file never names a source. The operator's own sets (`--sets-dir`) are refused at load when they carry `source`, `replace` or `params.prefer`. A row the host lacks does not break a set at load; that member is refused at start.

A `job_start` member of a row with several voices (`dmr_decode`) can carry `audio_policy`, as `job_start` takes it; absent, it is `first_active`. Its job's record keeps it. On a job kind with one voice, the set is broken at load (`members[<i>].audio_policy: <kind> has one voice`).

A `plan_start` member takes `channels` or a `group` of its plan, as `plan_start` does. A file with no `group` key is as it was. Both together, or a `group` the plan lacks, break the set at load (`members[<i>].group: ...`, naming the plan's groups).

A set can carry a top-level `speech_level` (`auto` or `off`). Each member whose row levels its vocoder speech starts with it, and a member of any other job kind is left alone. A member's own `speech_level` wins. On a job kind with no vocoder speech, a member's `speech_level` breaks the set at load (`members[<i>].speech_level: <kind> has no vocoder speech`). A top-level one that no member takes breaks it at load too (`speech_level`).

### Listening to many channels

"Let me hear everything" is one `mix_start`, not a player per channel. One mix spans any set of tuners, and you can start it whenever.

1. Call `mix_start`, then play the job's audio or `stream tail` its streams. `stream list` shows an `audio` and an `event` stream with provenance source `node` and the mix's `job`. The `ops` stream is the one with no `job`.
2. Its `event` stream publishes `active` whenever the channels being heard change. Each entry has the channel's `job`, `source` and `center_hz`. A channel stays active for 500 ms after its last audio. `job_context.mix` holds `inputs` (how many jobs it mixes), `active`, `last` (the last channel heard) and `muted`. It also holds `dropped_ms`, `underruns` and `delay_ms`, each per job, `unclocked`, and `skipped`: jobs whose audio is not 48 kHz mono, each named once.
3. Each job's audio plays at its own time. `delay_ms` is how far behind its own stream a job is heard. It is absent at 40 ms and reaches 600 for a job whose audio arrives in lumps, such as a vocoder's. `dropped_ms` counts audio thrown away because a job ran more than 200 ms ahead of or behind its time. `underruns` counts frames that came too late to play on time, and `unclocked` lists jobs whose frames carry no usable span. A `dropped_ms` or `underruns` count, per job, means the mix could not keep time with that job: report it with the job.
4. A mute is a channel, `{source, center_hz}`, not a job. To mute, `graph get` the mix, add the channel to `muted` on the `mix` node, and `graph put`; that restarts the mix under its id. A mute matches any job on that source centred within 1 kHz, so it outlives the job. A channel muted and restarted stays muted, a fit that moves the centre a little keeps it, and a retune elsewhere is heard again. Mutes live in the mix, so stopping the mix (`stop all` included) forgets them.
5. `wfm_demod` and `ssb_demod` have no squelch: they always produce audio. So a mix holding one is open all the time, until that channel is muted. Say so, rather than calling the mix broken.

On the page, many idle plan channels fold into one `<n> idle <kind> on <plan>` group, when more than 8 are idle.

The page folds only on evidence it has. A job kind with no squelch is such evidence. So is a job on the shown source whose squelch is known closed for 60 s; the page watches every job there through its feed. On other sources, it is a job the playing mix covers and has not heard for 60 s. So idle plan channels on the shown source fold on their own squelch evidence, with no mix playing. Only jobs on other sources need the mix's evidence.

An unfolded idle channel is not broken. `view set side both|transcript|jobs|none` picks which side panes show; `jobs` gives the job list the whole column. `view set theme <id>` picks the look, the ids being the ready themes of `themes_list` (`console` the default). In `console`, job tags sit on a rail left of the frequency axis; in `plain`, on the outlines.

View settings live on the page, for the tab that asked. `radio_policy` and `radio_prefer` are the exception: they are kept in the browser for every tab. View settings are not node operations. From the page, change one with the `view_set` tool, such as `{"key": "theme", "value": "terminal"}`. Read `themes_list` first for a theme, and never invent an id. Never change a view setting with a `graph_put` or any job operation.

`view_set` takes the presentation keys only: `theme`, `side`, `dock`, `main`, `map`, `pane`, `subjects`, `finished_rows_s`, `subject_dim_s`, `subject_drop_s`, `plan`, `follow`, `origin_fade_s`, `map_tiles`, `video`, `dir` and `time_flow`. `map_tiles` picks the map's tiles: `auto`, `osm`, `osm-dark`, `opentopo`, `esri-street` or `esri-imagery`. `dir` takes `ltr`, `rtl` or `auto`, and `time_flow` takes `left` or `right` (the side the newest column is on).

`zoom_out`, `scanner`, `auto_scan_stop` (they drive the page's scans) and `home` are the operator's to type. Any other key is refused with the list. A `view_set` takes effect only when the run's answer reaches the page: a failed run applies nothing. Without that tool (`zeta ask`, MCP), answer with the command to type, for instance `view set theme terminal`.

The default radio is the one the page has focused. Its tab carries an accent dot, on the RF view and on the Map's kept tab; its hover reads `default radio for the agent (policy <p>)`. `view set radio_policy focus|focus-fallback|free-first|ask` chooses what the agent does with it (default `focus`). `view set radio_prefer none|a,b` sets the preference order for the fallback. Both are saved in the browser across tabs and restarts, and `view reset` clears them. The agent cannot set them: they are the operator's to type.

The box menu's Send to agent names its radio (`... on <source>, from ...`). After an answer, the page notes `ran on <src> (<tool>), not the default radio <radio> (<policy>)` when the run used another radio. Changing a view setting never needs a job stopped or replaced: running jobs do not block it. When the operator says the map is blank or black, its tiles are not loading; the map says so in its corner. Set `map_tiles` to another provider, such as `osm` or `esri-imagery`.

Transcription happens per demodulator. Starting a mix attaches no transcript, and a `mix` is not transcribed unless the operator asks for it. `job_attach` a `transcribe` to each channel you want transcribed, as under "Transcribing a channel". Attaching a `transcribe` to the mix's output is the operator's option, beside the per-demodulator ones. It runs overlapping voices together and names no channel; its log shows `node` and 0 Hz. So attach it there only when asked.

### Fitting a demod to a signal

A box drawn by hand over a 12.5 kHz channel is about 100 kHz wide. That gives 10 dB of extra noise in the audio, and a centre a little off the signal. Fit the band to the signal, never to a raster. Channels do not sit on a grid, and a channel plan's channel numbers are names, not truth:

1. Measure the box: `job start --kind measure --source S --center-hz C --bandwidth-hz B --then-tail 1,3000`. Read `label.name`, `center_hz` (the occupied band's centre, absolute RF) and `bandwidth_hz` (the occupied width) from the event. An `ssb` label's `evidence` carries the dial frequency (`dial ≈ N Hz`). Started without `--then-tail`, the `measure` keeps running: `job_stop` it when you have read it.
2. A `noise` label, or `unknown` under 6 dB SNR, means nothing to fit. Start at the box as drawn, and say so.
3. Otherwise, start the job that `classify`'s `choice.job` names on the box: its kind, centre, width and `params`. A demodulator row's job was sized by that row's `band.width_rule` (`modes_show fm_demod`). The rule takes the measured centre; for an `ssb_demod` that is the SSB dial. It takes the occupied width, scaled and floored. A weak voice signal measures only its carrier line, since the occupied band is the bins 6 dB over the floor. So when the measured width is under the floor and not trusted, the rule takes a channel plan's width, `power99_hz` or the box.
4. Move a running job the same way with `job retune --job ID --center-hz C --bandwidth-hz B`; it keeps its id.

An `ssb_demod`'s channel passes half its 6000 Hz band either side of the dial. USB voice reaches 2.7 kHz above it.

The receiver's DC spike sits at the centre of the capture window. On a local device, `measure` skips the bins within 25 kHz of it when the box contains the centre but is not centred on it. `job context` shows the mask as `measure.dc_mask_hz`, 0 when none. A box the radio was tuned for, as a lone job's is, is centred on the DC and is measured as today, spike included. So a box beside the DC spike in a wider capture window measures the signal. But a box that contains the centre cannot fit a signal within 25 kHz of it.

Under the UHF CB pin at 476 918 750 Hz, that is ch20, ch21, ch60 and ch61. Fit such a channel from a box that does not contain the centre. Or use the outline menu's "Fit to signal" on a job whose band excludes it. A 12.5 kHz band on ch20 holds no DC, and is measured unmasked.

That fit measures a box of twice the job's width. It measures only the job's own band where the wider box would take the centre in, or when the wider box finds no signal. Pin the capture window between the channels you listen to, and box away from its centre.

The web page fits on its own. A demodulator started from a box is fitted first, and the transcript says `fitted <kind> to <centre> MHz, <width> kHz (<label>, <rule>)`. `<rule>` is one of these:

- `occupied`;
- `plan <id> ch <n>`, with `, capped by the capture` or `, capped by the box` when that cut the channel's width;
- `99 % power`;
- `kept`. On a running job it reads `kept: the signal reaches past the job's band`, or `kept: the signal fills the band` when the signal is at least as wide as the job.

With no signal, the transcript says `no signal found in <lo>-<hi> MHz; started <kind> at the box as drawn`. When the box holds a local radio's capture centre, `(the capture centre <mhz> MHz is in the box: the 50 kHz around it are not measured)` comes before the `;`.

A running job's outline is dragged by its edges or its body, and retuned on release. A demodulator's outline menu offers Fit to signal. Fit never widens a running job, except to a channel plan's width, and its centre stays in its band. Under Width, the menu offers the 2.5, 5, 6.25, 12.5 and 25 kHz widths about the current centre. Every job's menu offers its next steps under Next, What is this?, Identify, a measure job and Watch on its band, and Stop. The job's row opens the same menu from its ⋯.

### Reading a source's health

`source list` gives each Soapy source a `stats` record. It is `null` for a recording, a KiwiSDR, a `--source-node` and a `--source-vrt` source.

- `measured_rate_hz`: the samples per second the device delivered, an integer, `null` until two blocks have arrived. Compare it with the pinned rate: within 1 % is healthy.
- `restarts`: clock-guard stream restarts. Each is logged as `zeta: soapy <id>: samples ran <n> ms ahead of the clock; stream restarted`. More than 5 in 60 s fault the source with `soapy: samples arrive faster than <rate> Hz`.
- `overflows` and `timeouts`: zeta's counts of the driver's read results, not the device's own.
- `bank.dropped`: input blocks the shared channel bank dropped under load. A number that climbs means the node cannot keep up, so drop jobs or narrow the pin.

`worker` shows the child that owns the device: `pid`, `restarts`, `since_ns`, `transport` and `transport_dropped`. It is `null` when the source runs in the node. `worker.transport.path` is `shm` when the worker hands its blocks over through a shared-memory ring (`ring_bytes` long). It is `pipe` when they travel in the pipe itself, and `null` from a worker of an older build.

`worker.transport_dropped` counts what the worker could not hand over. On the ring, that is 2 MiB pieces the node had not yet released. On the pipe, or when the worker's own broadcast lags, it is whole blocks its pump could not take. Like `bank.dropped`, a number that climbs means the node cannot keep up. It starts again from 0 when the worker is respawned.

`GET /health` carries `stages_running`, the live stage tasks. That is every graph stage, plus one IQ forwarder per job on the radio. An attached job has none, and a scan has one loop whatever its graph. A number that keeps climbing after jobs are stopped is a leak. Report it with the job history, and do not restart quietly.

A `measure` job's `job context` carries `measure: {discarded, partial, last}`: windows discarded, windows emitted short, and the last cause (`gap`, `lag` or `retune`). A `measure` event with `partial: true` spans only the samples it held, at least 250 ms. Read its fields with that in mind.

### A radio that comes back

A Soapy device runs in a `zeta soapy-worker` child that the node spawns. So a driver crash or a pulled cable faults the source, and never ends the node. Expect this on a cable pull, within about a second:

- `source list` shows `fault` as `no samples for 1000 ms (device unplugged?)`, the worker's exit 5.
- Every job on the source fails with `source <id>: <fault>`.
- `job_start` is refused with `source <id>: <fault>`; `source_ensure` and `source_pin` still answer `io: <fault>`.

Other faults read differently. A driver crash reads `soapy worker for <id> died: signal 11 (SIGSEGV)`, or `exit code N`. A device that is not there reads `device not found: <args>`. An open that fails reads `soapy open failed: <last stderr line>`.

Nothing needs restarting. The node respawns the worker: 1 s doubling to 5 s, reset after 60 s alive, and every 5 s while the device is absent. It logs `zeta: soapy worker for <id>: <fault>; waiting for the device` once. When the device is back, it logs `zeta: soapy worker for <id>: back after <n> attempts, <s> s`.

Then it restores the input, the gain and the pin, and relaunches every job that failed with that fault, under its own id. The order is widest first and a scan last; an attached `transcribe` follows its input, and the `watch` re-adopts its decoders. It logs `zeta: source <id>: recovered: pin <c>/<bw> Hz, input ch <ch> <antenna>, gain <g> dB, <n> jobs relaunched`, with only the parts it restored (`gain auto` for automatic gain). Jobs you stopped stay as they are. So do jobs that failed for their own reason, and jobs that failed in an earlier episode.

A healed fault stays in `source list` until recovery has seen the jobs end. That is normally up to one poll (200 ms) after the hello. During that hold a `job_start` is accepted, and its job can fail with the fault and be relaunched under its id.

The node awaits the worker's hello for up to 150 s (`soapy worker for <id>: no hello in 150 s`). On the field host, the B210 says hello in 2-4 s from cached figures. A first start that measures every sample depth takes about 70-110 s. A live worker writes its status every second. One that writes none for 10 s, such as a driver stuck under its status task, reads `soapy worker for <id>: no status for 10 s`. It is killed, then respawned and recovered as above.

The worker hands its IQ to the node through a shared-memory ring that the node creates for each spawn. The ring is 64 MiB by default, in slots of 2 MiB, and the child inherits it as fd 3. A slot holds `cf32` or, from a device whose samples are 16-bit, `sc16`: twice the samples, so twice the time. `worker.transport.format` says which. The node converts `sc16` with the one function a stored capture's `cf32` uses. The pipe carries only control and small block descriptors, so a burst of samples never delays a fault or a status.

A worker without a ring (`memfd_create` unavailable) sends the blocks on the pipe. `worker.transport.path` says which: `shm` or `pipe`.

`worker` in `source list` is `{pid, restarts, since_ns, transport, transport_dropped, starting, attachment, link_measure}`. It is `null` for a source that runs in the node; "Measuring a radio's link" gives the last three. `restarts` counts respawns since the node started, and `since_ns` is when the live worker said hello. A `restarts` that climbs while the device is healthy means the driver keeps crashing. Read the worker's own stderr lines, prefixed `zeta-soapy-worker[<id>]: `. A source that stays faulted while `restarts` rises is waiting for a device that is not on the bus.

A device absent at startup attaches faulted (`device not found: <args>`) when an earlier start saw it. Otherwise the flag is refused, with exit 1: `device not found: <args> (never seen on this host; plug it in once)`. A worker can crash opening a device an earlier start saw, such as when UHD is still releasing it from a node that has stopped. It reads `soapy worker for <id> died: signal 11 (SIGSEGV)`, faults the source the same way, and is respawned with backoff. `--soapy-in-process` opens the device in the node as before, only to diagnose the worker: a crash then ends the node.

### A radio's ceiling

A radio can be asked for more than it can stream. A B210 tunes 61.44 Msps over USB 3, then falls 16 % short with more than a thousand overflows a minute. Every job in the capture window then sees gaps. So at open, the worker probes the device's rate candidates from the top. The candidates are a UHD ladder's rungs, at most 6, or `max`, `max/2` and `max/4` for a range device.

Each rung gets a 1.5 s settle after the retune, then a 1.5 s dwell. A device can drop and overflow for a second or two after a rate change, a B210's master-clock switch among them. The worker reports the first rung with at most one overflow in the dwell, and at least 98 % of the nominal rate delivered. It reports it as `capabilities.max_bandwidth_hz: {measured: N}`. One overflow is allowed because a healthy B210 still overflows now and then, at every rate. A rung rejected for overflows gets one more settle and dwell before the probe moves down.

The probe runs for every sample depth the link carries (below), inside the worker's 150 s to say hello. It logs `zeta-soapy-worker[<id>]: rate cap <N> Hz measured (<k> rungs tried)`. If no rung is clean, nothing is measured, and the worker keeps the driver's asserted cap. It logs `rate cap not measured: no rung clean (<k> rungs tried, lowest <hz> Hz); set max_rate_hz=<hz> to pin one`, and probes again at every respawn. A rung that loses the device ends the probe with `rate probe: device lost at <rate> Hz: ...` in the journal. The worker then keeps the asserted cap too.

A request wider than a measured cap is refused `out_of_range`, with `why: "insufficient bandwidth: <source> delivers at most <N> Hz (measured at open)"`. `why` is `null` for other refusals. The radio cannot do it, so narrow the request or take a second radio. That differs from a digital link the node reports but does not yet decode, which is not a bandwidth problem. A measured cap is kept with the capabilities in `sources/<id>.json`, and passed to every respawn (`--rate-cap-hz N`). So healing never probes again, and a respawn that measures a cap where the first open could not replaces the asserted one.

To state a ceiling yourself and skip the probe, put `max_rate_hz=N` among the `--source-soapy` args. It is zeta's own item, stripped before the driver sees it, like `gain=` and `ppm=`. It is the remedy for `no rung clean`, and for a top rung that reliably kills the device (`rate probe: device lost at <rate>` at every open).

An asserted cap is never cached: it is read from the args at every start. So changing or removing the item takes effect at the next start. To probe again instead, the operator runs `source_measure`, such as after a new cable, a faster host or devices added around the radio. There is no state file to edit.

An agent that meets `insufficient bandwidth` reports it to the operator, with the source and the cap. It never deletes or edits the node's state files.

### Measuring a radio's link

A link that carries more than one sample depth is probed at each depth at open. A B2xx over USB carries `sc16`, `sc12` and the lossy `sc8`. `source list` then shows `capabilities.depths`: `bits`, `lossless` and `max_bandwidth_hz` for each, with a `measured` claim once probed. It also shows `depth`, the one in force, whose cap is the top-level `max_bandwidth_hz`.

The source runs the narrowest lossless depth that measures as wide as the widest. A B210's `sc12` carries all its 12-bit converter gives, in fewer bytes than `sc16`, so it wins when it measured as wide. A depth that measured narrower, or was never measured clean, does not win. So the source's bandwidth never shrinks under a resumed job. `bits=N` among the `--source-soapy` args names another depth. A lossy depth is chosen only that way, or for a `scan`'s run.

The probe streams the radio flat out, so a start with no cached figures says so first, in the journal. It logs `measuring what this radio's link can sustain (up to about <N> s; the host will be busy; max_rate_hz= skips it)`, then `measured in <N> s`. A node's first start shows only those two lines: it serves after its sources' first hello.

A respawn that measures, after a replug onto another link speed or `source_measure`, shows more. It shows `worker.starting` (`what`, `detail`, `step`, `of`, `eta_ms`) in `source list`, and a notice on the source's tab. It sends `measuring` and `measured` events on the source's feed. Its line then opens the parentheses with `link speed changed (<old> to <new>)` or `as asked`.

Tell an operator whose system stalls for a minute right after a start that this is the cause. `max_rate_hz=N` skips the probe.

The figures belong to the link's speed. `worker.attachment` is `usb:<bus>-<path>@<speed>` (Mb/s, `null` where the source cannot tell). `worker.link_measure` holds the latest hello's figures, with `at_speed`. A source measures again by itself only when its negotiated speed differs from the one its figures were measured at. An example is a USB 3 radio now on a USB 2 port, or the reverse; another port at the same speed keeps the cache.

`source_measure` measures again on request, in about a minute; the page's "Run link diagnostics" on the radio's tab runs it. Use it when the system stutters after devices were added around the radio, and only when the operator asks.

`stats.tune_gaps` counts the overflows the reader's own blocked tune caused. They fall among the samples a tune discards, so `overflows` stays the figure for loss while streaming. Compare `overflows` at a rate measured clean: a climb there is the system, not the sweep.

### Sweeping a span

`scan` steps the source across a span wider than one capture window, and paints one spectrum row per step (`job start --kind scan`). The `job_start` note gives the pace, the look and `context.scan`. Report how long a sweep takes from `context.scan.timing.sweep_ms`, not from step counts or a guess. Report a calibrating tune from `timing.slow_tunes`. A B210's AD9361 calibrates about every fourth tune, and such a tune costs over ten times a plain one. The node reports it, and does not remove it.

A source settles for `settle_ms` after a tune: 1 ms on a B2xx, and `settle_ms=N` among the args changes it. The first row of a step should match its later ones.

A stepped scan is secondary: it never blocks anything. Start the decoder (or pin, retune, start a set) on the source as if the scan were not there. So never stop or `replace` a scan to decode. Report a waiting scan as waiting, naming its holder, not as stuck.

Choose the look by what the operator wants to find. The default (`dwell_ms` 20, `average` 1) is the fastest sweep, and catches a burst. `average` 16 at 20 ms shows a weak steady carrier. `dwell_ms` 250 sees a faint steady signal in one dwell, and sweeps slowly. Change the look of a running scan with `graph put` on its `fft` node (`dwell_ms`, `average`, `bits`); the page's scan row has a select for it.

`bits` takes a lossy depth for the scan's run (8 on a B210). A `bits` the source does not carry is refused, naming its depths.

A source that sweeps for itself, such as a KiwiSDR's waterfall, sweeps for a `scan` without the stepping. Read `source_list`: its `capabilities.sweep` is not `null`, and must hold the span. A demodulator on the same source keeps playing. Pass `replace` only when the request names those holders or the run allows it. Its rows are `calibrated` (absolute dBm at the antenna), which a local radio's rows are not: never compare levels across the two.

A span that fits one of the source's views is one step that holds still (`alternate` `null`). A Kiwi then sends a row every frame of its waterfall, about 23 a second. To look elsewhere on such a scan, `job_retune` it; a Kiwi re-aims on its open waterfall socket, with no reconnect.

A scan that ran as `source` and is restarted never steps. If the source refuses then, report `waiting` and the reason. Never start a stepped scan to get round it.

A HackRF at `usable=1.0` shows its edge spur at every capture window's +-fs/2; the default 0.9 masks it. A row's `masked` ranges are no data, not low power.

Running a second node that owns the radio, and attaching it with `--source-node`, is federation (a radio on another host), not crash protection. For a local HackRF, use one node with `--source-soapy hackrf=driver=hackrf,gain=32`.

### Watching analog video

Analog video is wide FM carrying a composite signal. Examples are an FPV VTX, a reverse camera, a 1.3 GHz or 5.8 GHz link, and an HDMI sender that is really analog. `video_decode` (family `tv`) is `channel`, then `video_fm_demod`, then `composite_decode`. It centres where it is started, so centre it on the measured carrier (`classify`, or the waterfall's box), never on a channel grid. The default band is 24 MHz, and at least 6 MHz.

On the field host's B210, a 24 MHz band lands on the 30.72 Msps rung, the cap measured on that radio. A 20 MHz band keeps the 20.48 rung. A source that cannot carry the band refuses it `insufficient bandwidth`, naming its cap. The page greys Decode › Video with those words: take a second radio, or narrow the band.

The job's `event` stream carries `protocol: "video"` with `system`, `lock` (`locked` or `no lock`), `standard`, `line_hz`, `fields`, `snr_db` and `dropped`. `dropped` counts input the decoder lost: blocks its own queue or input dropped. It adds one per gap in the composite's time, from a block lost upstream in the `channel` stage or the demodulator. Each costs a field, not the lock. `locked` with a sensible `snr_db` is a picture.

`no lock` looks like a noise thumbnail, with an `snr_db` roughly under 10 dB. That is a rule of thumb, not a threshold the node applies. The carrier can be off-centre, too weak, in too narrow a band, or not analog at all. Brightness is referenced to the measured sync depth, so the `deviation_hz` setting does not dim the picture.

To look, open the pane's tab, labelled `video` and shown only while a `video_decode` job runs on some radio. Or click the live thumbnail in the job's tag on the waterfall. The thumbnail is hidden whenever the rail collapses the tag to a thin segment. That happens when tags overlap, and is common in the narrow footprint's short rail; a hidden thumbnail holds no socket. The full view fills the main area with the selected feed, a status line and a strip of every running feed across radios.

`view set video smooth|sharp` picks the profile. `smooth` follows every field at 360 x 288: every line, since a field is already anamorphic and the page stretches it to 4:3. `sharp` is full width at a few frames a second, and the tag's thumbnail is 120 x 96. To keep a still, run `zeta stream save --stream <id> --path still.png --node URL`. Take the id from `stream list`; it writes the next frame as a `sharp` picture.

A digital video link never locks; see the verdict under "Where to look". The audio subcarrier is not decoded yet.

### Reading a DVB-T multiplex

A DVB-T multiplex is a flat-topped block 5 to 8 MHz wide, usually the strongest thing in a broadcast band. `dvbt_decode` (family `tv`) reads its signalling only through its own handler: that handler gives no picture, sound or service list. With OnAir's handler (`needs: ["ts"]`) the job also lists the multiplex's services, and `job_attach` of `service` decodes one, picture and sound. The row's own handler needs the external `dvbt-rx` on the node's `PATH`; without it the row is `unavailable`. `dvbt-rx` is a small wrapper the operator builds around SDRangel's `modemdvb`, which `modes_show` points at. `identify` and `classify` offer the row only between 174 and 862 MHz; started by hand, it runs anywhere.

Centre the job on the measured middle of the block (`classify`, or the waterfall's box), never on a channel raster. Give it a band that covers the block; the default is 8 MHz. The capture window must be at least that wide, so a narrow radio refuses it `insufficient bandwidth`. The channel width is not a parameter. The receiver tries 8, 7, 6 and 5 MHz in turn, and reports the one that locks as `bandwidth_hz`.

The job's `event` stream carries `protocol: "dvbt"`. It gives one event when lock is gained or lost, one every 2 s while locked, and one every 5 s while searching. `locked: true` comes with `mode` (`2K` or `8K` carriers), `guard` (the guard interval, such as `1/16`), `constellation` and `code_rate`. It also gives `hierarchy`, `lp_code_rate` (`null` unless the multiplex is hierarchical) and `cell_id`. Many multiplexes send no cell id, and `cell_id` is then `null`: that is the broadcaster's choice, not a fault.

Lock normally takes under a second on a clean signal. So `locked: false` after ten seconds means no DVB-T at any width. The block can be DVB-T2 (not looked for), another standard, or off-centre by more than the receiver follows.

`offset_hz` is how far the multiplex's carriers sit from the job's centre, and `clock_ppm` the sample clock error. Both are mostly the radio's own reference error, so `clock_ppm` agrees across the multiplexes one radio hears. Three fields say how good the reception is, and none of them is the level over the noise floor:

- `snr_db` is the mean error of the equalised pilot carriers, unweighted across the multiplex. Carriers in a fade count as much as the rest. So a strong multiplex with multipath reads low, and can read below 0 dB while still locked. It moves by several dB from event to event on a steady signal. Compare it between multiplexes only together with `ripple_db`.
- `ripple_db` is the spread of the channel's frequency response across the multiplex. A few dB is a flat channel; 15 dB or more is multipath, or two sites of a same-frequency network arriving together. A low `snr_db` beside a high `ripple_db` is the channel, not a weak signal.
- `resyncs` counts the timing jumps the receiver recovered from without losing lock, since it last acquired. Each is usually samples lost before the program; compare the source's `stats.overflows` and the job's `channel.dropped`. A count that climbs while `overflows` stands still points at the signal instead.

The job's context reads `channel.filter: none` when the band is most of the capture window. The node then hands the program the capture window as it is, neighbouring multiplexes included. That is expected. `dvbt-rx` low-passes its input to the channel width it is trying, sharply enough to remove a neighbour 40 dB stronger. So a weak multiplex beside a strong one still locks cleanly. A `dvbt-rx` older than that filter mis-times on such a neighbour, and shows it as a very low `snr_db` with `resyncs` climbing.

Report the signalled parameters as measured facts about the transmission; the register says who is licensed there. `identify` on a multiplex proves this row by its lock. Its verdict then judges the register against what was decoded (`ofdm` at the locked width), not against the first-layer measurement.

That measurement has no label for a multiplex, and reads it far narrower than it is. The page's What is this still uses the measurement. So it can say `disagrees ... measured unknown` on a licensed multiplex. Run identify before you report a disagreement there.

Identify re-centres its trials on the measured centre. On an uneven multiplex, that can be the middle of the stronger half, a megahertz or more from the multiplex's own. So this row is marked `identify.as_asked`, and identify tries it on the band as it was asked. Draw or give the band over the whole block, then: about the channel width, roughly centred.

### Open decoded frames in Wireshark

A running APRS job (`aprs_decode`) or a frame row's job can write its frames to a pcapng packet file that Wireshark opens. Attach the packet file to the decoder's job; it is its own job, with its own id:

```json
{"op":"job_attach","kind":"packets","job":"<decoder job id>","language":null,"stream":null}
```

From the CLI, against a running `zeta serve` (`--node`): `zeta job attach --kind packets --job <decoder job id>`, then `zeta packets list` and `zeta packets delete --capture <id>`. Read the packet file's id from `packets_list`, or from the new job's context. The file is served while it is still written, so download it at any time:

```bash
curl -O -H "Authorization: Bearer $ZETA_SECRET" http://<node>/captures/<id>.pcapng
```

APRS packets are written as `LINKTYPE_AX25_KISS` (202), so Wireshark dissects AX.25 and APRS with no setup. A frame row's frames are `LINKTYPE_USER0` (147). Their bytes are visible, and Wireshark shows them as data until a user dissector is bound. Bind it under Edit, Preferences, Protocols, DLT_USER: a `USER0` entry naming the dissector for that row's frames. Each packet carries the frame's own time and its comment.

Stop the packet file with `job_stop` on the packets job. The packet store keeps 4 GiB of packet files, its own budget apart from the stored captures'. It drops the closed files written longest ago first. Then it drops any not written to for the burst store's `keep_days` (7 by default). A file is aged by its last packet, so one that ran for days is kept from its end. A file being written is never dropped.

`packets_delete` removes a file once it is no longer written. A live feed into Wireshark is not built: download the file and open it.

### Exploring an unknown signal

A signal nobody has named goes up a ladder. Stop at the first rung that answers, and report what each rung found.

1. Direct: layer 1 measures the band (`measure`, `classify`) and labels it. Layer 2 scores the catalogue, the seed signatures and every mode row. `classify` tries the quick rows. `identify` runs each fitting row a trial can prove for its dwell, in score order, and publishes a `candidate` event as it reaches each row. A proof (a CRC-clean decode) ends the ladder, and leaves the decoder running under `verdict.job`.
2. The register, and the decoders it suggests. With the register attached, `knowledge_lookup`, `classify` and `identify` list the licensed assignments overlapping the band, nearest first. A row whose width fits the licensed channel scores 0.2 higher, so the decoder that fits is tried before one that does not. The allocations ride along in the result, whatever happens next. The answer's `reach` (`km`, `class`, `antenna`, `note`) says how far a site can plausibly be heard on the station's antenna. Skywave is not cut, while tropo and UHF are: give the reach when the register is empty, or the nearest site is out of reach.
3. Features and the register, as an `unknown`. With no proof the answer is `unknown`, never a guess: `verdict.mode` is `null`, and the verdict carries the layer-1 features and `allocations`. The watch's `unknown` summary pairs the measurement with the register as `register says <EMISSION> (<bw> kHz <modulation> <info>) <licensee>, <site>, <d> km`. Report both together, as in `unknown at 412.5875 MHz: burst fsk, 12 kHz, 2400 Bd, 2 % duty every 5.0 s; the register says 12K0F1D (12 kHz FM data) Example Water Authority, Example Hill site, 12 km`. Say which numbers were measured over the bursts (a low `duty`). A match between the measurement and the register's emission is a coincidence of features, not a decode: say "consistent with", never "is".

   When the measurement matches a signature the operator accepted, the unknown verdict says so. That is layer 2's `learned <name>`, at a match score of 0.5 or more, features-only signatures included. `verdict.label` is then `learned <name>`, and `verdict.learned` gives its `id`, `name` and `confidence`. That confidence is the label's, the signature's confidence times the score; it is `null` otherwise. The watch's summary reads `learned <name> at <MHz>: <measurement>`. The watch neither captures nor proposes that signal again, though it keeps retrying identify.

   Report such a match as "matches the learned signature <name>", still not a decode.
4. Captures. A watch's explore policy, `on_unknown: capture` on its `detect` node (default `report`), writes an unknown signal's bursts to disk. It does so once per run, as a `capture` child; the count resets when the watch restarts. It publishes `capturing` and `captured`, and `job_context.watch.signals[].captures` lists the ids. By hand, `job_start` a `capture` job on the signal's measured band, or use the box menu's "Capture bursts".
5. A signature. The node proposes one, and the operator accepts or rejects it; the last step of "Working layer 4" gives how. The operator takes a wrong accept back with `signature_retract`, which keeps the record as `retracted`. A retracted signature labels nothing more, and its `learned_` row and capture pins are undone on the running node. `signature_delete` removes a record. The ladder ends here.

`capture_list` shows the store of stored captures newest first, and `capture_show` one record. `capture_classify` classifies the band a stored capture recorded, so a signal gone before anyone looked can still be asked "what is this?". `capture_delete` removes one; an agent run needs `allow.delete_captures`. The store keeps 256 MiB and 7 days by default (`--bursts-keep-mb`, `--bursts-keep-days`), and never expires pinned captures. `capture_pin` keeps one the request wants kept; `capture_unpin` lets it expire, and an agent run needs `allow.delete_captures` for it. The page's Explore tab (`view set pane explore`) lists them with What is this, Download and Delete.

When `classify` answers `too_old`, the ring has moved on. The error carries the ring's earliest start in its detail. Call `classify` again yourself, on the latest span the ring still holds, and say so. When it answers `gap`, the span crosses a break where the source lost samples. The detail's `gap_start_ns` and `gap_end_ns` are the last sample before the break and the first after it, so call it again on either side.

For a "last N seconds" read, check `source_list`'s `ring.run_s` first. It is the length of the newest run with no gap, and N above it will cross one.

The playbook ends at classification and, when the operator accepts one, the signature written back. The next encounter is then a layer 2 match or, for a framed signature with a CRC and a symbol rate, a decode. It stops before decoding the content of a third-party transmission. Measuring, classifying, capturing a few bursts to identify the signal, and saying who the register says is licensed are in scope. Recovering and reading the messages of someone else's link is not. Interception law varies by country, so that is the operator's decision and legal responsibility.

State this legal line once when a request goes that way, and do not repeat it.

A known public protocol with a decoder row is the ordinary use of the radio. The line does not hold it back. Those are APRS, POCSAG, ADS-B, ACARS, AIS, radiosondes, M17, P25 and DMR. The P25 and DMR rows decode clear speech on public protocols. Whose traffic it is, and whether listening is lawful where the node sits, is the operator's responsibility. Say so once when a request goes that way.

Bits and frame hypotheses use the ops below, and so does the signature write-back.

### Working layer 4

When a signal has no known decoder and a stored capture of it exists, work its bits with the ops, in this order:

1. Call `capture_list`, narrowed with `signal` when the band is known. Take the stored capture's id from it; never invent one. With no stored capture, start a `capture` job on the signal's measured band first.
2. Call `bits_start` with `capture`, `modulation`, `symbol_rate_baud` and `order`, each `null` to take it from the capture. Short FSK bursts, real or synthesised, often have no measured rate: give it. On a refusal, report it and the features; do not guess a rate.
3. A chain you build by hand for 4-FSK or OOK must take `clock_recover` `algorithm: early_late`. `bits_start` sets it. The default Mueller and Müller mistimes 4 levels, and reads no timing across an OOK pulse's flat top.
4. A one-pass chain (`loop: false`) drains to its end, its last chunk delivered, and ends `stopped`. The `bits_start` replay loops instead, paced, until stopped. An unpaced loop (`loop: true`, `realtime: false`) needs `loop_pause_ms` of at least 100.
5. Read `job_context`: `bit_view`, `clock` and `slicer`. `bit_view` holds the hypotheses over the whole set: line code, frame period, sync-word candidates and CRC candidates, each with its counts. Its window spans the set's captures, each a segment no word or frame crosses, and the counts are summed over them. A looping replay's next pass starts it afresh, so a pass is never counted twice. `clock` holds `rate_est_baud` and `locked`; a clock not locked, or an estimate far from the rate, means the rate or the modulation is wrong. `slicer` holds `symbols`, `events` and `stream`.
6. Never tail the whole bits stream: `stream_tail` `job_context.slicer.stream` with `max_frames` at most 4. A CRC candidate with `period_bits` 0 means the frames run from each sync to the next; frame it with `length: {to_next_sync: true}`.
7. Change a running chain with `graph_get`, edit, `graph_put`. Use a `slicer` with `differential: true` or another `mapping`, or a `correlate` node (`{pattern, bits, max_errors}`) between the slicer and `bit_view`. `correlate` forwards every event and adds `sync` hits, so the hypotheses keep coming. A node's output feeds one edge: there is no fan-out. When a hypothesis checks (a sync word, a length rule, a CRC), `graph_put` a `frame_decode` node (`{sync, length, crc, encoding}`) after the slicer. Read `job_context.frame_decode` (its counters) and the `frame` events' `crc_ok`.
8. PSK's phase ambiguity is not resolved: a BPSK stream can come out inverted, and a QPSK stream rotated. `slicer` `differential: true` is the answer; try it before you call a PSK stream noise.
9. Report the hypotheses with their counts: `sync` hits, matching frames out of tried, CRC passes. Say which are guesses. When nothing checks, stop at "unknown" with the measured features. Do not claim a protocol, a framing or a payload from a hypothesis without a CRC-clean check.
10. For a chain of your own, `graph_start` runs a graph that has no radio, on the node source. Its root is a `capture_in`, `stream_in` or `mix`; on the CLI, `zeta graph start --file`. `graph` and `bits` are reserved kind names, so `job_start` refuses them. An operator mode row with either id cannot be started.
11. You can stop your own `bits_start` and `graph_start` jobs when done (`job_stop`). Never stop one you did not start.
12. The node proposes a signature itself, in two cases. A capture job that ends with features only proposes one at confidence 0.3. A bits or graph job proposes one at 0.9, on five CRC-clean frames. A mode row's job proposes nothing, a frame row's or a `learned_` row's included: its CRC-clean frames prove the row, and its session says `proved`. The node publishes a `signature` event, and sets `job_context.proposal` to the proposal's id. A capture job's is `job_context.capture.proposal`.

A hand `signature_propose` with a framing is 0.6; use it when the operator names a framing by hand. `signature_list {state: "proposed"}` lists the proposals, and `signature_show` gives one's evidence. Report a proposal to the operator with its confidence and evidence. `signature_accept` and `signature_reject` are the operator's (`allow.accept_signatures`): never call them unasked.

An accepted framed signature (a CRC and a symbol rate) becomes a `learned_` mode like any other. The record's `decoder` field names it: take it from `signature_show`, and never build it from the id. The next encounter is proved by `identify`, or decoded by `job_start --kind <decoder>`. A features-only one labels later encounters `learned <name>`: an identify verdict with `learned`, or the watch's summary. That is a layer-2 match, not a decode: say so.

### The rule

When nothing matches, say "unknown" and report the measured features: centre, bandwidth, modulation, symbol rate and burst timing. Do not guess.
