//! `zeta operating-guide`: render OPERATING.md from the operation schema plus the hand-written field craft,
//! and with `--page` the generated reference pages (`docs/reference/modes.md`, `docs/reference/errors.md`).

use std::path::Path;
use std::process::ExitCode;

use serde_json::Value;

use crate::cli::GuidePage;

const FIELD_CRAFT: &str = include_str!("../../../docs/agents/field-craft.md");

const INTRO: &str = "ZetaSDR is an agentic SDR runtime. You drive it through a small typed operation set. \
The CLI form and the JSON form of every operation are equivalent: `zeta <group> <verb> --flag value` \
and `{\"op\": \"<name>\", ...}` do the same thing.";

const RULES: &[&str] = &[
    "One unit per field. Frequencies and bandwidths are integers in hertz, in fields ending `_hz`. Rates are in baud, in fields ending `_baud`. Times are integer nanoseconds since the UNIX epoch, in fields ending `_ns`. Durations are integer milliseconds, in fields ending `_ms`. Gains are decibels, in fields ending `_db`.",
    "Every field is required, and unknown fields are rejected.",
    "Call operations, do not explain.",
    "A `why` of `insufficient bandwidth: ...` names the source's measured ceiling, not a decoder gap. Narrow the request or move to a wider radio, rather than wait for a mode. Report it to the operator, who can pin or re-measure the cap.",
    "Never delete or edit the node's state files.",
    "Unknown signals are reported as unknown, never guessed.",
    "Ids are never invented: `source` values come from `source list`, `job` values from `job list`.",
    "Radios: when the request names a radio (a source id as a whole word), use it. Otherwise use the default radio that the request's context names, under `## This request` in the system prompt. With no default radio, follow that section's paragraph. Under `focus` with no radio in focus, list the free radios and ask; under `focus-fallback`, use the first free one. Without that section (an MCP client), use the first free id that `source_free` gives.",
    "When the default radio cannot take the band, the policy decides. It cannot take a band it does not cover, one a job or a pin holds, or any band while it is faulted. Under `focus`, the default policy, use only the default radio. Start nothing, say why, name the free radios and ask which to use. Never start on another unnamed radio: the gate answers `policy`.",
    "Under `focus-fallback`, use the first free radio in the preference order, and say which and why. Under `free-first`, use the first free radio. Under `ask`, ask before starting.",
    "Never stop or replace a job to free a radio.",
    "Jobs belong to the operator. Never `job_stop` a job or put one in `replace` unless the request names it or the run allows it. For `job_stop` there is one more exception: you started it in this run. A `conflict` is reported with its holders; the operator decides.",
    "For a job kind on every channel of a channel plan, use `plan_start`, never one `job_start` per channel.",
    "Plan ids come from `channel_plans`: read it before naming a plan. A band with no plan takes one `job_start` per measured station; never invent a plan.",
    "To stop every job, or every job of a source, job kind or channel plan, use `jobs_stop`, never one `job_stop` per job.",
    "For a named set, use `set_start`, never its members by hand. Set ids come from `set_list`.",
];

/// The lead of the guide's `## Errors` section; one line per error tag follows it.
const ERRORS_LEAD: &str = "A failed operation answers with one error object. Errors carry `error` and, where it applies, the offending `field`, the acceptable range and `suggested`, which is set when the value looks like dropped zeros. Use them. Each error below gives what it means, then what to do.";

const RUNNING: &str = "Every command takes these global flags:

- `--state-dir PATH`: where jobs and captures persist. The default is `$XDG_STATE_HOME/zetasdr`, else `~/.local/state/zetasdr`. Pass the same directory on every invocation.
- `--source-file ID=PATH.sigmf-meta[,tune_min_hz=N,tune_max_hz=M]`: attach a SigMF recording as source `ID`. With the range, it plays as a radio tunable over `N`-`M` Hz, its `tune_min_hz` and `tune_max_hz` in `source list`. A band inside the range moves the capture window's centre there, while the samples stay the recording's: a test and demo aid. Without the range, only the recording's own band is accepted.
- `--source-kiwi ID=HOST:PORT[/PASSWORD]`: attach a KiwiSDR receiver as source `ID`: 0-30 MHz, at most 12 kHz wide. The port is required, and the password is never printed. Without `/PASSWORD`, the password comes from `ZETA_KIWI_PASSWORD_<ID>`, which keeps it out of `ps`. In that name, `ID` is upper-cased, and other characters become `_`. The flag wins when both are given.
- `--source-position ID=LAT,LON[,ALT_M]`: where source `ID` is, in degrees and metres; repeatable. A source that reports its own position, such as a KiwiSDR with GPS, overrides it. The station (`station_set`) stays the node's.
- `--source-node ID=SOURCE@URL[,max_bandwidth_hz=N]`: use source `SOURCE` of another ZetaSDR node as source `ID`. `URL` is that node's `http://HOST:PORT`, a `zeta serve --listen` node. Its secret comes from `ZETA_NODE_SECRET_<ID>`, with `ID` mapped as for Kiwi passwords, and is never printed. Without the secret, the command is a usage error (exit 1).
  - A remote source ships narrowband by default. `bandwidth_hz` is capped at 250 000 Hz, or at the remote source's own maximum when that is smaller. `max_bandwidth_hz=N` (1-20 000 000) widens it explicitly.
  - Each tune holds a `passthrough` job on the other node, so its `source list` and `job list` show who is using the source. The job is stopped when the tuning changes, or when this process exits normally. A killed process leaves it running: stop it there with `job stop`.
- `--source-vrt ID=udp://ADDR:PORT`: receive VITA 49.2 (VRT) packets on `ADDR:PORT` as source `ID`, one per UDP datagram. `ADDR` must be a LAN address; `0.0.0.0` listens on every interface. Packets that do not decode are skipped.
  - The sender sets the frequency and rate. A job's band must lie inside the sender's last context packet, which `source list` shows as `current`. A job started before any context packet waits up to 1.5 s for one. Otherwise the job fails with `unsupported`, saying where the sender is: retune the sender, not the job.
- `--source-soapy ID=ARGS`: attach a SoapySDR device as source `ID`. `ARGS` are SoapySDR device arguments, such as `driver=hackrf,serial=...`. The device runs in a `zeta soapy-worker` child that the node spawns and respawns. A driver crash or an unplugged device faults the source, and never ends the node. Field craft gives the faults and the recovery (\"A radio that comes back\"). It gives the rate probe and the sample depths (\"A radio's ceiling\", \"Measuring a radio's link\").
  - `worker` in `source list` shows the child's pid, and how many times it was respawned. Its `transport` has `path` (`shm`, a shared-memory ring the node creates per spawn, or `pipe`) and `format` (`cf32` or `sc16`). A device whose samples are 16-bit puts them on the ring unconverted: half the bytes, and twice the time in the same ring. The node converts them. A worker of another protocol or ring version is refused, with a fault naming both.
  - `worker` also gives `transport_dropped`, `attachment` and `link_measure`. `attachment` is `usb:<bus>-<path>@<speed>`: the link's negotiated speed in Mb/s, `null` where it cannot be told. `link_measure` holds the figures of the latest hello, and the speed they were measured at. The measured figures are cached in `sources/<id>.json` with that speed (`measured_at_speed`).
  - zeta reads some `ARGS` items itself. `max_rate_hz=N` asserts a cap and skips the probe; it is read from `ARGS` at every start, never cached. `bits=N` asks for another sample depth than the one the node picks, and is the only way to a lossy one. `settle_ms=N` (0-10000) is how long a tune takes to settle after the device returns from it. It replaces the radio's own figure: 1 ms on the B2xx family, 10 ms for a radio zeta has not measured. `usable=F` (0.5-1) is the part of a capture window the front end passes flat, in place of 0.9.
  - `antenna=NAME` picks the receive port by the device's own name for it, such as a LimeSDR's `LNAW` or a B2xx's `RX2`. `channel=N` picks the receive channel, counted from 0; with only `antenna=` given, it is channel 0. Both are the input at open unless `source_set_input` recorded another. Both are set when the device opens, logged as `zeta: input for <id>: ch <n> <NAME>`. A channel or name the device does not offer refuses to attach the source. The error ends in `input ch <n> <NAME>: not one of ...`, naming the inputs it has.
  - Without `antenna=` or `channel=`, the driver chooses the port, which is not always the one the antenna is on. A radio that hears nothing on a band another radio hears is the sign.
  - `gain=DB` turns automatic gain off, and sets the overall receive gain to `DB` dB when the device opens. The log line `zeta: gain for <id>: ...` gives the device's range. A `DB` outside that range refuses to attach the source (exit 1). Without it, the driver's default gain is used, which on a USRP is its minimum. A gain set live with `source_set_gain` is persisted, and wins over `gain=` on the next start.
  - `ppm=N` corrects the device's frequency error. The hardware is tuned `N` parts per million higher than every frequency zeta reports. So a device that reads high by `N` ppm reads true: with `ppm=3`, a carrier on 150 MHz seen at 150.00045 MHz reads 150 MHz.
  - A device absent at startup is attached faulted when the host has seen it before. Otherwise the flag is refused (exit 1).
  - `zeta soapy-worker --id ID --args ARGS` is what the node spawns; it is not run by hand. The worker inherits the node's environment, which the driver reads (`UHD_IMAGES_DIR`, `SOAPY_SDR_PLUGIN_PATH`), minus the secrets. Those are every `ZETA_*` variable whose name contains `SECRET`, `PASSWORD` or `KEY`. `ZETA_SECRET`, `ZETA_NODE_SECRET_<ID>`, `ZETA_KIWI_PASSWORD_<ID>`, `ZETA_STT_NODE_SECRET` and `ZETA_LLM_KEY` are among them.
  - `zeta soapy find [--filter ARGS]` lists the devices attached to this machine as JSON. It and `--source-soapy` work only in a zeta built with `RUSTFLAGS=\"--cfg soapy\"`, which needs libsoapysdr-dev. Otherwise both exit 1, saying so.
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
  - Without a `version` block, nothing is run. A file with one, `{\"args\": [...], \"match\": \"<regex with one group>\", \"min\": \"<dotted>\"}`, has its program run once with those arguments. The embedded `onair.json` names `onair-rx` 0.6.0 this way. The run has a cleared environment, as a plugin's, and at most 2 s and 4096 bytes of its stdout and stderr. The found line then adds `, version <v>`.
  - A program older than `min` leaves the handler unavailable: `<program> <version> is older than <min> (<hint>; <url>)`. So does a version that cannot be read: `<program>: its version could not be read (<what happened>)`. That is no answer within 2 s, a non-zero exit, or nothing matched. With `\"exit\": 1` in the block, the run must end with that status instead, as one that prints its version with its usage does. `zeta modes check` gives that reason as a skip.
  - A mode entry can name its own least version, `\"version\": {\"min\": \"<dotted>\"}`, above the file's. `dvbs_decode`'s entry names 0.7.0 this way. The same run holds that entry alone to it. Under it, that entry is unavailable with the same words, on a log line of its own. The file's other entries stay ready.
  - `modes_reload` (`zeta modes reload`) reads the rows and handler files again, and probes every program again, with no restart. So run it after installing a program. An accepted, retracted or superseded signature reloads the modes too, but probes again only a file that changed, or whose version could not be read. It also probes when the program found is another: its path, size or modified time.
- `--sets-dir PATH`: the operator's named sets, one `*.json` file each, read after the built-in ones. The built-in sets are `airband`, `airband_vhf`, `airband_vhf_and_sos`, `ais` and `pagers_au`. The default is `$XDG_CONFIG_HOME/zetasdr/sets`, else `~/.config/zetasdr/sets`; a missing directory is no error. A set with a built-in set's `id` replaces it. A set names roles (`radios`), never sources, and never carries `source` or `replace` on a member.
  - A serving node reads the directory again whenever its files have changed. A file added, edited or removed is in force at the next `set_list`, `set_start` or `set_stop`, with no restart. A set already running keeps the jobs it started. `set_stop` stops them, whatever its file now says; the next `set_start` runs the file as it stands.
  - A set that does not parse or validate never stops the node. `zeta sets` (`set_list`) lists it `broken`. It is reported on stderr as `zeta: set <id> (<file>): <field>: <error>`, at startup and when an edit breaks it. A broken file that meant to replace a built-in set leaves that set in force.
- `--themes-dir PATH`: the operator's themes, one folder each, read after the built-in ones. The default is `$XDG_CONFIG_HOME/zetasdr/themes`, else `~/.config/zetasdr/themes`; a missing directory is no error. A theme with a built-in theme's `id` replaces it. A folder that does not validate never stops the node. `themes list` lists it `broken`, and startup reports it as `zeta: theme <id> (<path>): <field>: <error>`. A broken folder that meant to replace a built-in theme leaves that theme in force.

Sources and plugins are not persisted: repeat the flags, with the same ids and kinds, on every invocation, `serve` included. Use each source id once across all the source flags. `source list` shows each source's capability record. `remote` is true for a KiwiSDR, a `--source-node` and a `--source-vrt` source, and `push` is false for SoapySDR devices. `fault` names a source that has failed, such as a full Kiwi or an unplugged device. A job on a faulted source fails with that reason.

There are two ways to run:

- One-shot, `zeta <group> <verb> ...`: it opens the node, applies one operation, prints the JSON result and exits. The exit status is 0 on success, and 2 with a JSON error. It never resumes jobs. A job started one-shot is persisted as `running`, and runs once `zeta serve` starts.
  - `job start --then-tail MAX_FRAMES,TIMEOUT_MS` keeps that one-shot node up after the start, and tails the job. It tails the job's audio output when it has one (a demodulator). Otherwise it tails its decoder's event stream: the event output of its downstream-most decoder node, never a demod's `squelch` events. Then it stops the job, and prints `[job_result, frames_result, {\"stopped\": true}]`. Add `--keep` to leave it running (`{\"stopped\": false}`).
  - If the job is not running, because it failed for example, it prints `[job_result, job_record]` and exits 2. The record's `state` carries `status` and `reason`.
  - `stream tail` on its own sees only streams of jobs running in the same process. `job attach` needs its input job running in the same node. So attach against `zeta serve` (`--node`).
  - A one-shot `iq read` or `classify` reads the ring that the command itself fills from the source. It waits up to 5 s for the ring to cover the span.
  - One-shot commands, read-only ones included, restore the pins and the gain of the sources they attach. So even a one-shot `source list` tunes a pinned radio. One-shot commands, like `zeta serve`, start and probe every `--plugin` program at startup. So with plugins configured, even a one-shot `source list` costs one process start per plugin.
- `zeta serve`: resumes persisted jobs, and keeps them running until Ctrl-C.
- Against a running node: `zeta --node URL --secret SECRET <group> <verb> ...`, or the `ZETA_NODE` and `ZETA_SECRET` variables. The operation is sent to that node over HTTP and applied there, so jobs started this way keep running. Start that node with `zeta serve --listen PORT` (binds 127.0.0.1) or `--listen ADDR:PORT` (a LAN address), and a secret.
  - Some flags belong to the serving node, and are rejected as a usage error (exit 1). They are `--state-dir`, the `--source-*` flags, `--plugin`, `--modes-dir`, `--handlers-dir`, `--themes-dir`, `--sets-dir`, `--registers-dir`, `--run-dir`, `--knowledge-acma`, `--bursts-keep-*`, `--bursts-trial-mb` and `--bursts-dir`.
  - Some belong to it too, but are ignored: `--stt-socket`, `--stt-node`, `--stt-url`, `--stt-url-model`, `--stt-url-languages` and `--soapy-in-process`. So are `ZETA_KNOWLEDGE_ACMA`, `ZETA_REGISTERS_DIR`, `ZETA_RUN_DIR`, `ZETA_BURSTS_KEEP_MB`, `ZETA_BURSTS_KEEP_DAYS`, `ZETA_BURSTS_TRIAL_MB`, `ZETA_BURSTS_DIR` and `ZETA_RING_BUDGET_MB` from the environment.
  - `zeta soapy find` always runs locally. `zeta modes check` and `zeta registers check` are refused (exit 1). `zeta handlers list` lists the serving node's handlers, from its `modes_list`. `--then-tail` is not supported with `--node` yet, a usage error (exit 1): start the job, then `stream list` and `stream tail` against the node.
  - `--max-streams N` (env `ZETA_MAX_STREAMS`, default 64) bounds the stream websockets the node holds open at once. Past that, a stream is refused `too many stream connections`. `zeta-mcp --node URL` offers the same operations as MCP tools, and `zeta ask \"REQUEST\"` lets a local model call them.
- `zeta serve --listen PORT --llm-url URL --llm-model NAME` enables `POST /ask`; the other `--llm-*` flags of `zeta ask` apply too. Its body is `{\"request\": \"TEXT\", \"max_turns\": 8, \"allow\": {\"stop_jobs\": false, \"replace\": false, \"delete_captures\": false, \"accept_signatures\": false, \"handler_policy\": false}}`, with `max_turns` 1-32, default 8. The node runs the agent against itself, so every operation it applies appears on the `ops` stream.
  - `allow` is optional, and all false by default. Without it, the agent's `job_stop` and non-empty `replace` calls are refused as `not_allowed`. So are its `capture_delete`, `packets_delete` and `artefacts_delete`, its `capture_unpin`, its `signature_accept`, `signature_reject`, `signature_retract` and `signature_delete`, and its `handler_policy_set`.
  - `page_tools` is optional, false by default. The web page sends `true`, which adds the page-only `view_set` tool. The agent answers that tool itself, and the page applies it, never the node.
  - The answer is the transcript as `zeta ask` prints it: `request`, `answer`, `calls` and `turns`. It adds `allow` as the run had it, and `turn_log`: one entry per model completion, with its reasoning, content and call count. One run goes at a time: 409 while one is in progress, and 503 when serve has no `--llm-url`. A failed run is 502, with the error and the transcript so far; 504 comes after 300 s.
- `zeta serve --listen PORT --stt-socket PATH` enables `POST /stt?lang=CODE`, with `lang` defaulting to `en`. The env is `ZETA_STT_SOCKET`, and the default is `$XDG_RUNTIME_DIR/voiced.sock` when that file exists. The body is a 16 kHz mono `audio/wav`, at most 4 MiB. The node hands it to the speech daemon at that Unix socket, and answers `{\"text\": \"TRANSCRIPT\"}`.
  - The daemon is `local-voice`, or any daemon speaking its protocol: one line per connection. `file:<absolute wav path>` is answered `ok:<text>` or `error:<message>`. `languages` is answered `ok:en,de,...`; a daemon answering `error:` there is taken to know English only.
  - `--stt-node URL` forwards each request to that node's `POST /stt`, instead of a daemon. Its env is `ZETA_STT_NODE`, and its secret is in `ZETA_STT_NODE_SECRET`, never printed. A forwarded request carries `X-Zeta-Stt-Hop: 1`. A node that would forward it again answers 508 (`stt forwarding loop`).
  - `--stt-url URL` posts each utterance as a multipart `file` to a Whisper server's full endpoint URL, so the audio leaves the host. That is an OpenAI-compatible `/v1/audio/transcriptions`, or whisper.cpp's `/inference`. Its env is `ZETA_STT_URL`, with any bearer in `ZETA_STT_URL_KEY`, never printed. `--stt-url-model NAME` and `--stt-url-languages en,de` go with it. The three backend flags are exclusive, for every command (exit 1).
  - `GET /stt/languages` answers `{\"backend\": NAME, \"languages\": [CODES]}`, or 503 without a backend. `POST /stt` answers 415 when the body is not WAV, and 413 when it is too large. It answers 422 `{\"error\": \"unsupported\", \"language\", \"supported\"}` for a language the backend lacks, and 502 when the daemon reports an error. It answers 503 when serve has no backend or cannot reach it. It answers 504 when the daemon does not answer within 30 s of its turn.
  - It answers 503 `{\"error\": \"busy\", \"message\", \"wait_ms\"}` when every one of the daemon's 4 slots stayed taken for 30 s. A node forwarding with `--stt-node` reports that as a `busy` drop, not an error.

`zeta stream save --stream ID --path FILE [--timeout-ms N] --node URL` writes the next video frame to arrive on a stream as a full-width PNG, such as a `video_decode` job's `video` stream. It needs a running node. An audio or IQ stream is refused, with a pointer to `zeta iq read`.

A video stream of whole pictures goes on the stream websocket as PNG in binary mode: `GET /stream/ID?format=binary&video=smooth|sharp|thumb`. A JPEG stream's frames go as they are, except under `thumb`. `smooth`, the default, is 360 px wide with every line of the field, one frame per field. For PAL that is 360 x 288: a field is already anamorphic, so its height is not scaled. `sharp` is full width, at most 5 a second. `thumb` is 120 px wide with a third of the lines (120 x 96), at most 2 a second.

Only the newest frame is sent, and `lagged.missed` counts the frames skipped. A stream of compressed video is sent as it is, and in order. That is `format` `fmp4`: a service's picture on a row whose output is `fmp4`. Each frame's header has `part`: `init`, `key` or `delta`. `init` is the initialisation segment, with `mime`, such as `video/mp4; codecs=\"avc1.64001f\"`; `key` and `delta` are one fragment of one picture.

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

Every event of every job on a source is appended to `events.log` in the state directory, rotated at 32 MiB. That is what the source's feed carries, whether or not a page or a `stream tail` is open. It covers every decoded frame, detection and transcript, a `watch`'s and an `identify`'s own events, and an `origin_lookup`'s `origin` answer; an `fft`'s rows stay out. A line has `t_ns`, `source`, `job`, `channel`, `center_hz`, `bandwidth_hz`, `start_ns`, `end_ns` and the event itself under `event`. `zeta events tail --lines N [--job ID] [--source ID] [--protocol NAME] [--replay]` prints the last N (local only), without a replay's `replay: true` lines unless `--job` names the replay, `--source replay` or `--replay` is given. So \"what did ACARS hear overnight\" is `zeta events tail --protocol acars --lines 500` after the fact, and the sites lit for a job are `zeta events tail --protocol origin --job ID`.";

/// What a `register` field holds, for the `classify` and `identify` notes.
macro_rules! register_note {
    () => {
        "`register` holds these fields:\n\n| Field | What it holds |\n|---|---|\n| `provider`, `region` | The provider that answered, and the region. |\n| `status` | `state` `ok`; `partial`, with the queries that failed in `failed`; or `unreachable`, with its `reason`. |\n| `as_of` | The register's data date: quote it. |\n| `plan` | The band plan segments and their services. |\n| `candidates` | The candidates in rank order (below). |\n| `area_candidates` | Area-wide licences. |\n| `matched`, `truncated` | How many assignments matched, before the cap, and whether the list was cut to it. |\n| `assumptions` | The assumptions the estimate used. |\n| `verdict` | The node's reading of the answer against the measurement (below). |\n\nEach candidate holds:\n- a `device`, its `site`, `licence` and `holder`;\n- the `geometry` from where it was heard: `distance_km`, `bearing_deg` and `horizon_km`;\n- the `expected` reception: path `mode`, `level_dbm`, `in_range` (`yes`, `no` or `possible`) and the `unknown` inputs;\n- `related` channels, for the top three;\n- `network_sites`: how many of the answer's sites send the same thing on the frequency. Over 1 is a same-frequency network, whose sites the register cannot tell apart. Name the count and the site's `polarisation`, instead of naming one site as the source.\n\nThe verdict's `kind` is one of these:\n\n| `kind` | Meaning |\n|---|---|\n| `agrees` | A candidate in range fits the measured width and modulation. |\n| `disagrees` | Candidates are in range, and none fits. The summary names what is licensed and what was measured. In an `identify` verdict whose decoder proved, the comparison is with what was decoded instead: the row's `modulation`, and the width the proving event names as `bandwidth_hz` when it has one. The first-layer measurement has no label for many signals, and under-reads a wide flat one. |\n| `unlicensed` | No candidate is in range. The summary gives the band's primary services, and how many area-wide licences cover it. |\n| `unknown` | The register could not be asked. Nothing is known, which is not the same as nothing licensed. |\n\nThe verdict's `weak` is true when range cannot be bounded: a skywave band, or no position to measure from. Its `summary` is one plain line.\n\nAn `expected` level is the register's estimate from its records and the `assumptions`, never a measurement: say \"expected about -95 dBm\". The node measures only a signal-to-noise ratio, so the verdict does not compare levels. A row's `power_w` is the transmitter's power, and `eirp_w` its radiated power. Each is `null` when the register holds none. A broadcast licence holds only the EIRP: say \"50 kW EIRP\", never \"0 W\". `knowledge_lookup` and `origin_lookup` rows carry both, with `expected_level_dbm`; sites that tie on score are ordered by it, strongest first."
    };
}

/// Hand-written sentence appended to an operation's section.
fn note(op: &str) -> Option<&'static str> {
    match op {
        "graph_put" => Some(
            "Fetch the current graph with `graph get`, edit it, and put it back. Stage kinds and their params are listed under Stage kinds below, and by `schema`.\n\nSome puts keep the job re-expandable: a later capture change (another rate after a restart) re-expands it, with the new values carried. Those are the puts that change only these:\n- a demodulator's `squelch`/`squelch_db`;\n- its guard's `guard_hz`/`guard_db`/`channel_hz`;\n- its audio: `denoise`, `audio_lowpass_hz`, `deemphasis_us`, `wfm_demod`'s `stereo`;\n- the channel node's `wide_hz` (or `deviation_hz`/`sideband`).\n\nAny other change launches the graph as stored from then on.",
        ),
        "job_start" => Some(concat!(
            "#### Voice demodulators\n\n- `fm_demod` is narrowband FM voice.\n- `wfm_demod` is wideband broadcast FM: 50 us de-emphasis and 15 kHz audio. Give it a band of about 200000 Hz.\n- `am_demod` is AM voice: an envelope detector, 5 kHz audio and a slow AGC. Give it a band of about 10000 Hz.\n- `ssb_demod` is SSB voice: 2800 Hz audio and a slow AGC. `center_hz` is the suppressed-carrier (dial) frequency, not the middle of the voice band. The band must cover both sides of it: give it about 6000 Hz.\n\nAll four output 48 kHz audio, mono unless a `wfm_demod` has `stereo: true`. An audio frame's payload is `{\"sample_rate_hz\", \"channels\", \"samples\": N, \"peak\"}`. `channels` is 1 here, and 2 for a stereo `wfm_demod`; a frame without `channels` means 1. The samples are interleaved, and `samples` is the per-channel count. An attached `transcribe` downmixes a stereo stream. A `mix` skips it, and lists it in `job_context.mix.skipped`.\n\n`wfm_demod` is mono by default. `stereo: true` on its `wfm_demod` node makes its audio two channels, L and R, for the whole run. Set it with `graph put`; it is kept through a retune. The channels carry decoded L and R while the 19 kHz pilot is present and strong. Otherwise both carry the mono L+R, as receivers fall back. Stereo needs about 20 dB more signal than mono for the same audio SNR.\n\n`job_context.wfm` holds these, noted when `stereo` switches and every 5 s:\n- `pilot_db`: the locked pilot's power against the multiplex's. Over -30 dB the pilot is present; under -36 it is gone. A clean station reads -24 or more.\n- `pilot_snr_db`: the pilot's power against the noise beside it. It falls dB for dB as the station weakens. Stereo needs it over 35 dB, and drops to mono under 30.\n- `stereo`: true while L and R are decoded.\n\nThe two figures are `null` when the band is too narrow to carry stereo. A run without `stereo` clears the record (`wfm: null`). Read them together. `stereo: false` with a low `pilot_db` means no pilot: a mono station, or nothing received. With `pilot_db` over -30 and a low `pilot_snr_db`, the pilot is too weak for clean stereo. The job then plays mono until the signal improves.\n\n`fm_demod` shapes its audio as a voice receiver does: a 3.4 kHz low-pass and a 530 us de-emphasis after the discriminator. They are `audio_lowpass_hz` and `deemphasis_us` on its node; `null` gives the flat audio a decoder wants.\n\nEvery voice demodulator (`fm_demod`, `am_demod`, `ssb_demod`) takes `denoise: true` on its node, to run RNNoise on its audio output. It is off by default, and for speech only. It adds one 10 ms frame of delay, which the frames' spans account for. Set it with `graph put`; it is kept through a retune. A `transcribe` attached to such a job skips its own `denoise` stage.\n\n#### Squelch\n\n`fm_demod` and `am_demod` carry an automatic squelch. It opens 6 dB over the channel's tracked noise floor, and closes after 300 ms under it. The floor is never taken above -40 dBFS: with no fixed threshold, `floor_db` reads at most -40. While the squelch is closed, the job publishes no audio. An attached transcriber idles, and `--then-tail` tails the audio, so an idle channel's tail is empty. The first block and each change publish a `squelch` event (`open`, `power_db`, `floor_db`) on the job's event stream.\n\nSet it in the demod node's params, with `graph get` and `graph put`. `squelch_db` is an absolute threshold in dBFS, -120..=0; `null`, the default, is the automatic one. A value outside the range fails the job with `squelch_db <v> out of range -120..=0`. `squelch: false` turns the squelch off. `aprs_decode`'s demodulator runs with the squelch off.\n\n`fm_demod` on a channel of a plan (`channel_plans`) carries an adjacent-channel guard. Its squelch stays closed while a channel `guard_hz` away is more than `guard_db` (12) dB stronger. So a transmission on ch20 does not open ch59 or ch60. The `squelch` event carries `adjacent_db` and `guarded`. Once guarded, the gate stays held until the neighbour falls 2 dB under `guard_db`. `graph put` with `guard_hz: null` on the demod node turns the guard off.\n\nThe job's `job_context` keeps the last `squelch` event under `squelch`, so a client that subscribes after the gate changed reads it there. A run with the squelch off removes it.\n\n#### Deviation and sideband\n\n`deviation_hz` is the FM peak deviation for `fm_demod` and `wfm_demod`, 100-75000 Hz. Every other kind takes `null`. `null` means the kind's default:\n- 5000 Hz for `fm_demod`, right for standard voice FM. Use 2500 for narrow 12.5 kHz channels. A channel plan that carries a `deviation_hz` (`channel_plans`; UHF CB 2500) gives `plan_start`'s `fm_demod` that one when you pass `null`.\n- 75000 Hz for `wfm_demod`, right for broadcast FM.\n\n`sideband` is `usb` or `lsb` for `ssb_demod`; `null` means `usb`. A program row whose chosen handler demodulates `ssb` takes one too; `null` means the handler's own. The amateur convention is `lsb` below 10 MHz, and `usb` above. Every other kind takes `null`. On the CLI, omit `--deviation-hz` and `--sideband` for `null`.\n\n#### Decoders\n\n- `pocsag_decode` decodes POCSAG pagers from a 12.5 kHz FM channel; 512, 1200 and 2400 baud are detected automatically. It gives one event per message: `address`, `function`, `kind`, `text`.\n- `flex_decode` runs multimon-ng on the node's host over a 25 000 Hz channel at the measured centre. It gives one event per page, like POCSAG. Its events carry `access: 'restricted'`.\n- `rds_decode` reads the RDS data of a broadcast FM station: give it the same 200000 Hz band as `wfm_demod`. Its events carry `pi`, `ps` (station name) and `rt` (radio text) as they complete. The first event takes a few seconds.\n- `adsb_decode` decodes Mode S / ADS-B at 1090000000 Hz with `bandwidth_hz` 2400000, by running dump1090 on the node's host. Anything under 2000000 is refused. It gives one event per decoded message: `icao`, `callsign`, `altitude_ft`, `lat`, `lon`, `ground_speed_kt`, `track_deg`. Position and identity arrive in separate messages.\n- `acars_decode` decodes ACARS (VHF, AM, 2400 baud MSK) from a 10000 Hz channel. The channels are 131550000 Hz (worldwide primary), 131725000 / 131825000 (Europe), 130025000 / 130450000 / 131125000 (North America) and 131450000 (Asia). It gives one event per CRC-clean block: `reg`, `flight`, `label`, `text`, and `downlink`, true for a downlink. A downlink whose text is a position report (labels H1, 80, 16, 3L, QQ) also carries `lat`, `lon`, sometimes `alt_ft`, and `position`.\n- `vdl2_decode` decodes VDL Mode 2 (VHF data link, D8PSK) from a 25000 Hz channel, by running dumpvdl2 on the node's host. The channel is 136975000 Hz worldwide, and 136725000 / 136775000 / 136825000 / 136875000 in Europe. It gives one event per AVLC frame, keyed on the ICAO address `icao`; `addr_type` tells an aircraft from a ground station. Events carry the ACARS fields (`reg`, `flight`, `label`, `text`), and a `position` on ADS-C reports. Pin the radio first beside the ACARS jobs: `source_pin`, then `plan_start`, then the job. Otherwise it is a `conflict` naming them.\n- `hfdl_decode` decodes HFDL (HF data link) on an HF source such as a KiwiSDR, by running dumphfdl on the node's host. `center_hz` is the listed dial frequency from the operator's frequency list (dumphfdl's `etc/systable.conf` upstream), not a raster. `bandwidth_hz` is 6000, and the signal is 1440 Hz above the dial. A ground-station squitter within 40 s proves the channel.\n- `ais_decode` hears one AIS channel (A or B), and emits one event per message, with vessels as subjects by MMSI. `plan_start ais_vhf` runs both.\n- `rs41_decode` decodes a Vaisala RS41 radiosonde anywhere in 400050000-406000000 Hz, by running the rs1729 decoder on the node's host over NBFM audio. `dfm_decode` and `m20_decode` decode a Graw DFM and a Meteomodem M20 alike. Start it on the sonde's measured centre with `bandwidth_hz` 12500, one sonde per job. Its frequency varies by flight, so never use a raster. Each event carries `id`, `position`, and the frame's GPS time as `t_ns`.\n- `m17_decode` decodes M17 digital voice (4FSK 4800 baud) on any 2 m or 70 cm channel, at the measured centre. Its band is 12 500 Hz. Its audio is ordinary job audio: play it, or `job_attach` transcribe. Its events name the stream's callsigns. It needs `c2dec` (package codec2) on the node's host.\n\nWhen the host has no dump1090, the node's startup handler report names it: `zeta: handlers: dump1090: missing (apt install dump1090-fa; <url>) — modes: adsb_decode`. The one command comes from the row's `install` entries, chosen by the package managers on the host's `PATH`. The order is `apt`, `dnf`, `brew`, `snap`, `flatpak`, and a row's `script` comes first. `modes_list` then shows `adsb_decode` `unavailable`, with that line as its `reason`. `job_start` fails with `mode adsb_decode is unavailable: <reason>`.\n\n`kind` also takes the id of any ready mode row (`modes_list`), an operator's own rows included. Any other id fails with an `unknown` error: `field: \"kind\"`, with `known` the built-in kinds and every row id. A row that is not ready fails with `mode <id> is <state>: <reason>`.\n\n#### Scans\n\n`scan` sweeps a span wider than one capture window. The node steps the source across it in captures of its whole `max_bandwidth_hz`. Each step advances by the capture's usable part, `usable_fraction` in the source's capabilities:\n- 0.9 on a SoapySDR device; `usable=F` in its args changes it;\n- a `--source-node` takes its remote's;\n- 1.0 on the other kinds.\n\nEach step takes `dwell_ms` of samples: 20 ms unless `job_start` asks otherwise, 1-5000. The dwell is at least four FFT frames, and never more than the source's ring holds. `scan.dwell_ms` in its context is the dwell in force, and `scan.dwell_ms_asked` the one asked when they differ. The scan emits `spectrum` rows whose `center_hz` is that step's (frame `channel` `scan/<step index>`), wrapping until stopped.\n\nWith `average` N (1-64, default 1), each row is the mean power of its step's last N sweeps of the same grid. An even step averages with the even sweeps of its centre. N is lowered to what an eighth of the node's ring budget holds for every step's rows. Then `scan.average` is the one in force, and `scan.average_asked` the one asked. Every row carries `sweeps`, how many it averages so far: 1 without averaging. The averages start over when the scan restarts or its grid changes.\n\nThe look is the operator's choice:\n- Many quick looks averaged (20 ms × 16) lower the noise ripple as one 320 ms dwell does, while each step is still revisited every sweep.\n- A long look (250 ms × 1) sees a faint steady signal in one dwell.\n- The default (20 ms × 1) is the fastest sweep.\n\n`bits` is one of the source's `capabilities.depths[].bits`; `null`, the default, is the source's own `depth`. With it, the scan holds the source's link at that sample depth for its run, and steps at that depth's `max_bandwidth_hz`. It puts the source's own depth back before anything else is granted the source. `scan.bits` and every row's `bits` say the depth in force, on a source with depths. A `bits` the source does not carry is refused, naming its depths.\n\nSuch a scan does not give way (below). A lossy depth (8 bits on a B210) sweeps faster. But a weak signal beside a strong one in the same capture window is lost in its quantisation noise. So it is for a coarse survey of occupancy, never for faint signals, and never the default.\n\nAlternate sweeps shift the step grid down by a quarter of the stride, `step_hz`; the odd sweep has at most one more step. So a step's centre and edges in one sweep fall a quarter of the way into a row of the next. Every frequency is then seen clean in one of two sweeps, whatever edge mask is under `(1 - u) / 2 + u / 8` for the usable fraction `u`. That bound is 0.1625 at 0.9, and 0.125 at 1.0. `scan.alternate` in the job context gives `shift_hz` and `steps_shifted`; it is `null` for a one-step span.\n\nA scan on a local hardware receiver masks each row's centre notch (`notch_hz`, 50000 Hz). Every scan masks each row's outer edges that the usable fraction leaves unused: `edge_mask`, `(1 - usable_fraction) / 2` of the bins each side. That is 0.05 on a SoapySDR device, and none where the whole capture is usable. The mask is never less, whatever `edge_mask` its stored node says. A row with masked bins carries `masked: [[lo, hi], ...]`: bin index ranges, `lo` inclusive, `hi` exclusive. Those bins are no data, not low power; their `q` is still present.\n\n`scan.mask` reports the values in force. A step narrower than four notches gets no notch. A span no wider than one capture's usable part is one step. It asks for the span divided by the usable fraction, so the unused edges it masks lie outside the span. It does not alternate, and masks no more than those edges, since nothing could fill a wider mask in.\n\nTo change the masks, `graph get`, edit the `fft` node's `notch_hz`/`edge_mask`, and `graph put`. Keep `edge_mask` under that bound, 0.1625 on a SoapySDR device, or the two grids' masks overlap. Of the scan's stored `fft` node, only `notch_hz`, `edge_mask`, `dwell_ms`, `average` and `bits` are read. `graph put` changes the look as it changes the mask, and the scan restarts. The node's `size`, `window` and `rows_per_s` are information only: the scan derives them per step. A `graph put` whose graph has no `fft` node is not refused: it is re-expanded with the default mask on the next launch.\n\nA stepped scan time-shares the radio, but never blocks anything: it is secondary, and gives way. While it steps, `source_list` lists it among `holders`, and shows the step it is on as `current`. Any other request on the source is granted as if the scan were not there. That is a rigid or elastic `job_start`, `source_ensure`, `source_pin`, `job_retune`, `plan_start`, `set_start`, `source_measure` or another stepped scan. The scan then stops tuning and waits, and no job is stopped. It stays `running`, `timing` keeps its last figures, and `source_list` lists it under `scans_waiting`, not `holders`.\n\n`job_context.scan.waiting` says who holds the source: `source <id> is held by <kind> <id>, ...`, or `pin` for a pin. It is `null` while the scan steps.\n\nThe scan takes the source back by itself, starting a new sweep, once no rigid job, no pin and no other scan holds it. It then stops the source's elastic jobs, as its start does. So an elastic job started beside a running scan is granted, and ends at once. A stepped scan started on a source that a rigid job or a pin holds returns its id, and waits the same way. With `replace` naming the holders, it stops them and steps at once.\n\nTo decode where a scan runs, start the decoder: never stop or `replace` the scan for it. The exception is a scan whose `bits` is a lossy depth, or another depth than the one in force. It changes the samples every holder gets, so it is still the source's sole holder. On a held source it is refused as a `conflict` naming the holders, and a job started beside it is a `conflict` naming it. A source that sweeps for itself is the other exception (below).\n\nA stepped scan's `job_context` holds these keys:\n\n| Key | What it holds |\n|---|---|\n| `scan.steps` | How many captures one sweep takes. |\n| `scan.step_hz` | The stride. |\n| `scan.rate_hz` | Each capture's width. `step_hz` and `rate_hz` are rewritten at a sweep's start when the source's capture window, usable fraction or depth changed: a rate cap measured after the scan started, or a scan's `bits` taking another depth's width. |\n| `scan.dwell_ms`, `scan.average`, `scan.bits`, `scan.alternate`, `scan.mask` | As above. |\n| `scan.timing` | The cost of the pace, rewritten about once a second (below). |\n\nReport step counts from it, never from guesswork. `scan.timing` holds these:\n- `sweep_ms`: the last whole sweep;\n- `step_ms`: the median step;\n- `tune_ms`: `median` and `max`;\n- `slow_tunes`: tunes over ten times the median, such as the AD9361's calibrating tunes on a B210;\n- `skipped`: steps whose samples did not arrive. `slow_tunes` and `skipped` count since the last write.\n- `fft_wait_ms`: the time the loop waited on the FFT;\n- `hz_per_s`: the span over the sweep;\n- `at_ns`.\n\nReport how long a sweep takes from `scan.timing.sweep_ms`, never from step counts or the dwell. The radio sets the pace. A step is its tune and the dwell's samples, with the FFT running beside the next tune. The step is the source's whole capture window, not a fixed width. A scan started before the source's rate cap was measured sweeps at the asserted width until the cap arrives.\n\nA source delivers only settled samples after a tune: the first block of a new centre is taken after the radio settled. So a step's first row is as good as its later ones. A `--source-node` source takes its far node's settling, and a KiwiSDR drops the frames still in flight at the old frequency.\n\nA source whose `capabilities.sweep` holds the span sweeps for a `scan` itself; a KiwiSDR's waterfall is the first. `capabilities.sweep` (`source_list`) is `null` for a source that cannot sweep for itself. Else it holds `min_hz`, `max_hz`, `bin_hz_min`, `rows_per_s_max` and `calibrated`. Such a scan has `context.scan.method` `source`. It takes no lease and no IQ, and leaves the source's capture window and its holders alone. It runs beside any demodulator on the source, and is listed under `sweeps` in `source_list`, never under `holders`.\n\n`method` `stepped` forces the stepped scan; `source` never steps; `null` lets the node choose. `bin_hz` asks the source for that bin width, and the source picks its zoom and step count from it. The default is the coarser of 6000 Hz and the source's `bin_hz_min`. `dwell_ms` and `average` apply to the source's rows as they do to a stepped scan.\n\n`bits` beside `method: source` or beside `bin_hz` is refused: `bits applies to a stepped scan`. A non-empty `replace` beside `method: source` is refused too: `replace applies to a stepped scan`. `replace` on a scan is honoured only if the scan has to step: a scan the source sweeps for itself stops nothing. If a refusal makes the scan step, the named jobs are stopped before it takes the radio. Pass `replace` only when the request names those holders or the run allows it; a `conflict` naming them is not enough.\n\nA `source` scan has these `context.scan` keys: `method`, `steps`, `step_hz`, `bin_hz`, `dwell_ms` (`dwell_ms_asked`), `average` (`average_asked`), `alternate`, `mask`, `calibrated`, `waiting` and `timing`. Its `timing` has the stepped scan's keys without tune time, and `rows_per_s`. That is the rows a second since the last write, the figure to read for a one-view sweep. It is rewritten at most once a second, re-aims included. While the scan is `waiting`, it holds only `method`, `mask`, `calibrated` and `waiting`. The plan's keys arrive when the source grants the sweep, and `timing` after its first sweep.\n\nA `source` scan has no `rate_hz` and no `bits`. The source masks its own rows: the first pixels of each view are masked as `masked`. Its rows carry `calibrated`. True means absolute dBm at the antenna, which a local radio's rows are not: never compare levels across the two.\n\nA sweep the source refuses at a first start makes the scan step instead, and `context.scan.fallback` says why. When the source's IQ channel is held, that is the usual `conflict` carrying the source's reason, as the stepped scan cannot have the radio. A refusal while another scan already sweeps the source is the start's error instead, naming that scan. A KiwiSDR has one waterfall connection, so the page's own scan of its tab holds it. Re-aim that scan with `job_retune`, or ask `method: stepped` to step the source's IQ channel.\n\nA scan that ran as `source` never falls back when it is restarted, by a node restart, a `graph_put` or a look change. If the source refuses then, the scan stays up with `context.scan.waiting` set to the reason. It asks again after 1, 2, 4, 8 and 16 s, then every 16 s, and clears `waiting` when granted. A source's sweep start is bounded at 5 s; `sweep start timed out` reads as a refusal.\n\nOn a KiwiSDR, a sweep takes one more user slot while it runs (its waterfall socket), and none otherwise. It paints the whole band about once a second at the default. A second scan on one KiwiSDR runs stepped, or is a `conflict` (one waterfall connection). A `--source-node` source does not forward a far source's sweep, so a scan on it steps. Run the same version on both ends of a `--source-node` pair, and upgrade them together.\n\n#### Identify\n\n`identify` is the thorough answer to \"what is this?\": start it like a decoder, `job_start` with `kind: identify` on the box's centre and band. It holds a rigid lease on that band, and measures it for 1000 ms (layer 1). It scores every mode row against the band. It tries each row that fits and that can be proved in a trial, one at a time. Each trial is an ordinary child job on the same band, in score order. `job_list` shows the child, and `source_list.holders` shows both while it runs.\n\nEach try lasts the row's `identify.dwell_ms`. That is 5000 ms for APRS, POCSAG and the sonde rows, and 10000 for RDS and ACARS. It is 15000 for ADS-B and VDL2, and 40000 for HFDL. Each row it considers publishes one `candidate` event on its event stream: `mode`, `score`, `outcome`, `evidence`, `summary` (`<mode>: <outcome>`) and `job`. `job` is the child's id, `null` when none ran. `outcome` is `proved`, `no_frame`, `skipped_band` (a row wider than the band) or `unavailable` (a row whose program is missing, or whose job would not start).\n\nA proof ends the job `stopped` with `job_context.identify` = `{\"verdict\": {\"mode\", \"label\", \"summary\", \"evidence\", \"job\"}, \"attempts\": n}`. It leaves that mode's job running under the id in `verdict.job`, already decoding: stop it with `job_stop` when done. A list exhausted with no proof ends the job `stopped`, with `verdict` `{\"mode\": null, \"label\": <layer-1 name>, \"features\": <the layer-1 record>}`. Report that as unknown, with those measured features.\n\nEither way the verdict is also the stream's last event: one `verdict`, with `mode`, `label`, `center_hz` (the measured centre), `job`, `allocations` and `summary`. The summary reads `<label> at <MHz>: <the decoder's summary>`. For an unknown it reads `unknown at <MHz>: <label> <features>; register says ...`, as a watch's `unknown` reads.\n\nBoth verdicts and that event also carry `register`: the register's whole answer for the measured band, asked once per run. It is `null` when no provider describes the band, as without `--knowledge-acma`. `allocations` and `origins` are read from the same answer. With one, an unknown's summary ends with the register verdict's `summary`, in place of `register says ...`.\n\n",
            register_note!(),
            "\n\nStopping an `identify` job stops the child it is trying. A source that faults fails it, with the fault as its reason.\n\n`dwell_scale` (`identify` only, 1-6, `null` is 1) multiplies each tried row's `identify.dwell_ms`. It is for a signal whose frames come only now and then: a weak sonde gives one in tens of seconds. No row then waits over 60 s unless its own dwell is longer. The run takes as many times longer for every row it tries. A `watch` passes 1, 3 and 6 on its first, second and later tries of one signal. It identifies one signal at a time, and starts nothing else meanwhile, so a long retry holds back every other new signal until it ends.\n\nWith `--then-tail`, an `identify` that ends with a verdict during the tail is a success. The candidates are printed. The proved job (`verdict.job`) is stopped, or left running with `--keep` (`{\"stopped\": false}`).\n\n#### Watch\n\n`watch` keeps an eye on a band, and decodes what appears in it. Start it with `job_start` and `kind: watch` on the band: 400-406 MHz is `center_hz: 403025000`, `bandwidth_hz: 5950000`. Put the centre off any channel of interest: the receiver's DC spike sits there. The field craft describes the rest:\n- \"Decoding every channel of a band\": `modes` on its `detect` node, to decode every channel of the span. Then `max_decoders`, `hold_ms`, `cooldown_ms`, `confirm_ms`, `seed_known`, and a `lost` event's `why`. That is one of `gone and silent`, `not seen again`, `unproven` and `relaunch failed`.\n- \"A watch that chooses each signal's job\": `on_signal: choose`, `attach` (`transcribe` and the rows that ride with a demodulator) and `probation`. Such a watch starts the node's choice for each signal, held on probation while its own `choose` settles.\n\nThe watch holds a rigid lease on the band like `identify`, and runs `fft → detect` over the capture window. `detect` publishes a `signal` event for each run of bins that persists: `state` (`new` or `gone`), `center_hz`, `bandwidth_hz`, `snr_db`, `first_ns` and `last_ns`. At most 10 `signal` events go out a second, and the rest are delayed. Each new signal that no other job's band overlaps gets an `identify` run on its measured centre. The runs go one at a time, best-scoring first. Each is on the band the best-scoring fitting row expects (12500 Hz for the sondes).\n\nA proof leaves the decoder running. With `decode_on: capture`, the default, it runs inside the watch's capture window, so one radio does both. With `decode_on: free` it runs on a free source other than the watch's (`source_free`), the ids in `prefer` first. When no source takes it, it runs back in the capture window.\n\n`on_unknown: capture` (with `capture: {bursts, window_ms, pre_ms, post_ms, timeout_ms}`) captures an unknown signal's bursts once per run, as a `capture` child. It publishes `capturing` and `captured`, and `job_context.watch.signals[].captures` lists the captures. A signal no row proves is identified again after 60000 ms while it persists, at most 3 times. A decoder whose signal is `gone`, and that has sent no event for 120000 ms, is stopped (a landed sonde).\n\nThe watch's own events, `protocol: watch`, go on the same event stream. Each has a `state`, a `summary` and `t_ns`. The states:\n- `identifying`: `signal`, and `job`, the identify run.\n- `decoding`: `mode`, `job`, `source`, and `placed` (`capture` or `free`). The `summary` says why it fell back to the capture window.\n- `unknown`: `features`, the layer-1 record. Report it as unknown, with them.\n- `choosing`: `signal`, `job` (the watch's own `choose`), `source` and `rows`. With `on_signal: choose`, this is a signal the choice cannot tell, whose `could_prove` rows that `choose` tries. Nothing is kept meanwhile.\n- `lost`.\n- `released`: `job`, a decoder the operator restarted under `on_restart: release` (or a job attached to it). `riders` lists the jobs attached to a released decoder, which went with it. They are the operator's now.\n- `ended`: `job` and `why`, a decoder the watch ended while it did not run.\n\n`job_context.watch` holds these:\n- `signals`, each with `tries`, `next_retry_ns` and `handled`;\n- `decoding`: `mode`, `job`, `source`, `signal`, `since_ns` and `placed`. With `on_signal: choose` it also has `attached`, a list of job ids, absent when none.\n- `choosing`: the signals its `choose` children try with nothing kept, each holding a decoder slot;\n- `current`: the identify run in progress, else `null`;\n- `ended`: the decoders the watch ended while they did not run, each `{job, why, t_ns}`, the newest 32. Their records leave the job list, so this is their trace.\n\n`detect` also honours a row's `masked` ranges: those bins take no part in a run. It keeps to the watch's own band. In a wider capture window (a pin, a shared one) the bins outside it take no part either. So a narrow watch announces only signals inside its box.\n\nTune it with `graph get`, an edit of the `detect` node's params, and `graph put`:\n\n| Param | Default and meaning |\n|---|---|\n| `threshold_db` | 6, over the row's median bin. |\n| `energy_db` | 30: the least sum over a run's bins of dB over that median. |\n| `persist_ms` | 3000. A signal also needs 3 sighting rows before `new`. |\n| `width_hz` | `[4000, 30000]`. |\n| `dc_mask_hz` | 25000. |\n| `edge_mask` | 0.05. |\n| `spurs_hz` | `[]`. |\n| `gone_ms` | 30000. |\n| `decode_on`, `prefer`, `sink`, `sondehub`, `capture` | The policy. |\n| `on_unknown` | `report`, the default, or `capture`. |\n| `on_restart` | What a `job_restart` of a decoder the watch lists does: `release`, the default, `keep` or `refuse`. |\n\n`sink` (`{kind, params}`, or a list of them) appends a node of stage `kind` with `params` to every decoder the watch keeps, fed by its events. `kind` is a stage with one `event` input and no outputs: `sink_sondehub` today. The schema's `stages` lists every stage's inputs and outputs. Each sink is its own node: its id is the kind, then `<kind>_1` and on for more of one kind. Without a sink, nothing leaves the node.\n\n`sondehub` (`{callsign, lat, lon, alt_m, batch_ms, url}`) is shorthand for `sink: {kind: sink_sondehub, params: <it>}`; giving both is refused. Its last two fields are optional: 5000 ms, and SondeHub's telemetry endpoint. Each sink is checked like the detect params. A bad one is refused at `job_start` and `graph put`, before anything starts or restarts. The refusal names `sink.kind` (not a registered stage, or not a sink) or `sink.params.<field>`. In a list it reads `sink[<i>].`; the `sondehub` shorthand's errors read `sink.params.<field>` too.\n\nIf the sinks cannot be added to a kept decoder, it runs without them; they restart and fall back as one set. The `decoding` event's `summary` then says `sink refused: <why>`, and its `decoding` entry carries `sink_error`. A decoder that cannot be relaunched at all is `lost`.\n\n`sink_sondehub` can be put on any sonde job with `graph put`, with an `event` edge from the decoder's event node. It sends the `rs41`, `dfm` and `m20` events that carry a `position` (with a numeric altitude), a `datetime` and a `frame` to SondeHub. It sends them in a `PUT` every `batch_ms`, and sends what it holds when the job stops or restarts. `job_context.sondehub` holds `sent`, `failed` and `last_error`. A failed batch is counted and dropped, not retried.\n\nThe identify runs and their trial jobs are the watch's: `owner` is its id in `job_list`, and they leave no history. The decoders it keeps are ordinary jobs. `job_stop` on the watch stops its identify run and every decoder it keeps, and so does a watch that ends `failed` for its own reason. A `graph put` on it, or a node restart, re-adopts them instead, and stops any whose signal does not reappear within `gone_ms`. A re-adopted decoder whose sinks differ from the watch's is restarted with the watch's; that follows a `graph put` that changed `sink` or `sondehub`. A kept decoder stays its row's expansion, its sinks stored beside it, so a retune or another capture rate re-expands it with them.\n\nA fault of the watch's source fails it and leaves its decoders. The source's recovery relaunches the watch, which re-adopts them. A watch still failed 10 minutes after the fault ends those it placed on other sources. One that runs ends `stopped`, with the note `watch <id> failed` in its context. One that failed too leaves the job list, and its source's recovery does not relaunch it.\n\nA `job_stop` of the failed watch ends all its decoders at once. One that runs ends `stopped`, without the note. One that failed leaves the job list. The watch itself stays `failed`, and its source's recovery relaunches it; stop it again then. A decoder that fails because its own source faults is dropped by the watch, and leaves the job list too. The watch starts one again when it next sees the signal.\n\nA `job_restart` of a decoder the watch still lists follows `on_restart`. Under `release`, the default, the decoder leaves the watch's list and is the operator's. The watch and its bound never stop it, it frees its slot, and the watch starts no second decoder on its signal. Its attached jobs go with it, and the watch ends its `choose`. Under `keep` it stays the watch's, and the bound can stop it. Under `refuse` the restart is refused.\n\nThese are refused at `job_start` or `graph put`, naming the field, before anything starts or restarts:\n- an `edge_mask` outside 0..0.5;\n- a `width_hz` not ordered `[min, max]`;\n- a bad `sink`, or a bad `sondehub` (naming `sink.params.<field>`);\n- a bad `capture` (naming `capture.<field>`);\n- a `prefer` naming a source not in `source_list` (`prefer[<i>]: unknown source <id>`).\n\n#### Transcribe and capture\n\n`transcribe` is not started on the radio: `job_start` refuses it, so use `job_attach`.\n\n`capture` writes a signal's bursts to disk as SigMF windows (`burst_capture`: `bursts`, `window_ms`, `pre_ms`, `post_ms`, `timeout_ms`, `whole`). A signal already on when it starts makes no burst edge. It is cut into back-to-back windows after 500 ms, and `job_context.capture.whole_auto` is true. The job ends `stopped` with `job_context.capture`. One started by hand classifies its first window at its end, into `job_context.capture.classified` (`labels`, `tried`, `allocations`).\n\nThe job can end with a features-only signature proposed from its captures (confidence 0.3). `job_context.capture.proposal` then holds the proposal's id; `signature_show` gives its name, confidence and evidence. It waits for the operator (`signature_list`, `signature_accept`).\n\n#### Elastic jobs, replace and duplicates\n\n`elastic: true` (spectrum only) makes the job follow the source's capture window instead of holding it. It never conflicts, is relaunched on every retune, and is listed under `elastic` in `source_list`. A rigid request inside the capture window that elastic jobs follow is granted on it without a retune; one outside it retunes the source. The web page's own spectrum job is elastic.\n\n`replace` names job ids that hold the source and can be stopped to make room. They are stopped under the source's gate right before the request, so nothing can take the radio in between. A `conflict` lists the holders. Name them in `replace` only when the request names those jobs or the run allows it. Otherwise report the conflict and its holders: the operator decides. The page's elastic job is never a holder.\n\nAn identical rigid start on a running job is refused as `duplicate`, naming that job. Identical means the same source, kind, band, `deviation_hz`, `sideband`, handler and resolved `options`. Use it. Stop it, or name it in `replace`, only when the request names it or the run allows it. The same mode on the band with another handler is another job.\n\n#### Voices and speech level\n\nA mode whose row lists `voices` decodes every voice at once (`modes_list`: a DMR row's `slot1` and `slot2`, two conversations on one channel). Each voice is on an audio stream of its own, with the voice's role. Beside them is the job's main audio stream (no role), which the play button, the mix and a plain `job_attach` read. `audio_policy` says what the main stream carries:\n- `first_active`: the call that started first, until it ends. A call that began meanwhile never joins it. `null` is this.\n- `follow`: that call, then whichever is still going when it ends, from that moment.\n- `all`: every call, mixed.\n\nThe policy is set at the start only. The job's record keeps it as `audio_policy`, so a restart or a retune resumes it. A second start on the same channel with another policy is refused as identical. To change it, start the job again with `replace` naming the running one. On any other kind, a policy is refused: `audio_policy: <kind> has one voice`. A set's `job_start` member takes the same `audio_policy`; its `set_list` summary ends `audio_policy <name>`.\n\nOn the CLI, `--audio-policy first_active|follow|all`.\n\n`speech_level` (`auto` or `off`) says whether the vocoder seat levels the speech it publishes, on a mode whose row lists one. `modes_list`'s `speech_level` is the row's default, and `null` on a row without vocoder speech. `auto` scales each 20 ms frame so a call's loud frames sit near the level AM and SSB are given. `off` publishes the vocoder's speech as the program wrote it. `null` is the row's default.\n\nIt is set at the start only, and the job's record keeps it, so a restart or a retune resumes it. `job_context` shows it per mode as `speech_level: {setting, gain_db}`. `gain_db` is the gain the leveller held when the last call ended. It is decided per row: on a mode run by an external events-only handler (`handler`), it is accepted and has no effect. On any other kind it is refused: `speech_level: <kind> has no vocoder speech`.\n\nA set takes it at the top level and on a member. A member's own value wins over the set's. The set's top-level value applies only to members whose row takes it; the others start untouched. On the CLI, `--speech-level auto|off`.\n\n#### Handlers\n\nA mode can have more than one handler (`modes_list`'s `handlers`): the row's own, `builtin` or its program, and each handler file's. All decode into the row's events. A row with no decoder of its own (`decoder_kind` `null`) has only its handler files'. `handler` names the one to run, an id from the mode's `handlers`. `null` takes the handler policy's choice (`modes_list`'s `handler`; `handler_policy_set`). A row with no decoder of its own and no ready handler is refused as `mode <id> is unavailable: <reason>`, its `modes_list` reason.\n\nA start that names a handler still sends every field: `kind` is the mode's id (`aprs_decode`), and `handler` the handler's id (`relay`).\n\nName a handler only when the operator asks for it, or when two jobs must differ. The same mode on one band by two handlers is two jobs. Otherwise leave it `null`.\n\n`needs` is what the request requires, never a copy of a handler's or the mode's `outputs`. Leave it `[]` unless the request asks for packets or audio. `[\"packet\"]` asks for a job to capture; `[\"audio\"]` for one to hear or transcribe. The policy passes over a handler without them before it reads any ranking. A named handler lacking a needed output is refused as `<mode>: handler <id> outputs no <kind>`.\n\nOnce the job runs, read which handler it runs from its record's `handler`; `handler_named` says whether it was asked for. Read what it outputs from that handler's `outputs`, never the mode's. Its events carry `handler`. A packet file of it records `handler` in its `packets_list` entry, and in each packet's comment (`handler=<id>`). On the CLI, `--handler ID` and `--needs packet[,audio]`.\n\n#### Options\n\nA program row, or a handler file's entry, declares what a start of it can set. Each option is a lower-case name with its `default` and either a closed list of `values` or a `min` and `max` range. `modes_list` and `modes_show` list each handler's `options`.\n\n`job_start`'s `options` gives them by name. The value is one of the option's `values`, or a number within its range. An option left out takes its default. The resolved values reach the program as `$opt.<name>` in its `args` or a file body, nowhere else.\n\nA start of a kind whose chosen handler declares none is refused an option, naming it. So is an unknown name, or a value the option does not take, before any lease is held. The job's record keeps the resolved `options`, and they are part of its identity: equal ones are one job, a `duplicate`. Naming an option's default value is naming nothing. Another value is a second job, and the lease decides whether both fit. On the CLI, `--option name=value`, repeatable; a value that is a number reads as one.\n\nOver HTTP or MCP, send word values that read as numbers (`1.50`) as strings: a JSON number is the number, not the text.\n\n#### Beside\n\n`beside` names a running job of a mode, and starts a sibling on the same band by another handler. Use it to compare two decoders on one signal. Or use it to capture packets from a handler that gives them, when the running one gives none. The start must match the named job:\n- `kind`, `source`, `center_hz` and `bandwidth_hz` must equal that job's (its record's `tuning`);\n- `deviation_hz` and `sideband` must be `null`, `elastic` false and `replace` empty;\n- `handler` is required. Without one, the start is refused naming the free ids: `beside needs a handler: one of <ids>`, or, when the group runs them all, `the group already runs <them>`. The second-sibling advice is given only when the mode's program declares options.\n\nThe named job must be running, not attached, not owned by a controller, not elastic, and of a mode row. A handler the group already runs, with the start's resolved options, is a `duplicate` naming that member: `handler <h> already runs beside job <beside> as job <member>`. Another option value is a second sibling. A job outside the group running that handler on the band is the ordinary `duplicate`. Nothing is tuned, and nothing is stopped.\n\nBoth records carry `group`, the id of the job the first start was beside. The first job gets it once its sibling has launched. So `job_list` shows who runs together. `job_stop` stops one job, and leaves the others. Read each job's events and compare.\n\nOn the CLI, `--beside JOB --handler ID`. The kind, `--source`, `--center-hz` and `--bandwidth-hz` are read from that job when left out, and a value given is sent as given. A node rolled back past this build resumes no jobs, as its records carry `group`.\n\n#### Choose\n\n`choose` climbs the proof ladder for its band, and takes no lease. So `replace` must be `[]` and `beside` `null`.\n\nStep 1 classifies the band at once, as `classify` does. It reads the newest `budget.slice_s` seconds of its `span` that the source's ring still holds, else of the ring.\n\nStep 2 writes that same slice into the burst store as a trial capture. `capture_list` shows it with `trial: true`, and it is pinned while the job runs. A slice a trial settled carries `training`: `{sources: [{source, guess, confidence}], settled: {row, step, settled}}`, each source's guess and the answer. It expires under the trial quota.\n\nStep 2 replays the slice through the answer's `could_prove` rows, each at its own trial band. That is the row's width on the measured centre, or the selection as asked for an `as_asked` row. Each replay is judged by its row's identify rule.\n\nThe first decode that passes settles it: `settled: proved`, `step: 2`, and the step-1 answer is its `runner_up`. The slice is cut before it is written, to the smallest band that holds every `could_prove` row's trial band. It takes the lowest rate the ring's rate divides into that holds that band, centred on it. So a wide capture window still gives a slice of `slice_s` seconds. A row as wide as the capture window gains nothing.\n\nTrials run within `budget.trial_s` (`choice_policy_get`). At most `budget.concurrent` trials run at once, across all the node's chooses. Step 3's live trials count too, but hold at most every slot but one, and at least one. A waiting replay is served before a waiting live trial. A trial waits for a slot, and one the budget's time runs out on is `not tried: budget`.\n\nA proved row that rides with a demodulator (`modes_list`'s `rides`) answers the demodulator instead, at any step, as `classify`'s `choice` says.\n\nStep 3 tries the rows still in `could_prove` on the live band, one at a time in score order, within what is left of `budget.trial_s`. Each runs as its row's job on the measured centre, for the row's dwell.\n\nUnder the lease setting `share`, it runs only where a running capture already holds the row's band untuned. Otherwise the row is `not tried: no running capture covers it`. Under `widen` it also runs for a band outside the capture window. It first grows a capture window that rigid jobs hold to hold the band, the holders keeping their bands and restarting on it. The answer's `evidence` then says `widened the capture to <centre>/<width> Hz for a trial` when the capture moved.\n\nUnder `widen`, step 3 also tries the rows step 1 set aside as `not tried: the capture does not hold <row>'s <width> Hz here`. Step 3 never stops a job, retunes a held radio away or tunes an unheld one. A live trial gives way: its lease is no holder a request must respect. Any foreground request that changes the capture window is granted as if the trial were not there. That is a `job_start`, a `job_retune`, a `source_ensure`, a pin, the page moving its view or a scan. The trial job is then stopped, and its row noted `not tried: a foreground request took the capture`.\n\nThe `choose` field is set on the CLI with `zeta job start --kind choose --up-to N --start --transient --span-start-ns NS --span-end-ns NS`:\n\n| Field | Meaning |\n|---|---|\n| `up_to` | 1-3; `null` is the surface's default. It is cut to the surface's cap, with `not tried: capped at step <n> for <surface>` in `not_tried`. |\n| `surface` | `menu`, `watch`, `agent` or `client`; `null` is the caller's. Over the agent transport it is always `agent`, and a surface named there is noted in `job_context.choose.surface_note`. |\n| `start` | Start the final answer's job on the source when the choose ends. |\n| `transient` | A short-lived job. It is never resumed after a restart, and its record is dropped as soon as it stops. It is left out of `job_list` unless that is asked with `all: true` (`zeta job list --all`). `job_context` and `job_stop` still take its id. |\n| `span` | `{start_ns, end_ns}`, the selection's span, as the page sends its box; `null` is the ring's newest. A span the ring no longer holds answers `cannot_tell` with `the ring no longer holds the span`. One under 1 s skips step 2 with `not tried: the selection's span is under 1 s`. |\n\nThese cases skip a step or a row, with these entries in `not_tried`:\n\n| Case | Entry |\n|---|---|\n| A policy `slice_s` under 1 s skips step 2. | `not tried: the policy's slice_s is under 1 s` |\n| A ring holding under 1 s once its oldest 100 ms are set aside skips step 2. | `not tried: the ring holds under 1 s once its oldest 100 ms are set aside` |\n| The trial quota cannot hold a second of the slice, beside the slices other running chooses have pinned. Otherwise the slice is shortened to what the quota can hold. | `not tried: the slice exceeds the trial quota` |\n| The budget leaves no time for a row. | `not tried: budget` |\n| Layer 1 measures nothing, which skips the trials. | `not tried: layer 1 did not measure the band` |\n\nA step skipped whole is a `not_tried` entry with `row: null`. The answer's `steps_run` lists the steps of which at least one trial started: `[1]`, `[1, 2]`, `[1, 3]` or `[1, 2, 3]`. So a verdict says whether step 2 ran and proved nothing, or never ran. `step` stays the step that settled it.\n\nIts trial jobs (replays and live trials) are its own (`owner`). `job_stop` of one is refused while it runs, and stopping the `choose` stops them. They leave `job_list` once they end. With `start`, a step-3 proof's job is kept running as the started job, an ordinary job from then on. A proved rider's trial job is stopped, and its demodulator started.\n\nIts events are `choice` (`step`, `choice`), when step 1 answers and whenever the answer changes, then `verdict` (`choice`). `job_context.choose` holds `choice`, `slice`, `trials` and `verdict`. Each trial is `{step, row, job, outcome, evidence}`, with `outcome` one of `proved`, `no_frame`, `unavailable` or `stopped`.\n\nWith `start` it also holds `started` (the job) or `start_error`. Then each of the answer's `job.attach` rows is attached to the started job with `job_attach`. That gives `attached` (the riders' job ids), or `attach_error`: `<row> did not attach: <why>`, one string, joined with `; `. The job keeps running.\n\nA choose ends `stopped`, a `cannot_tell` too. A source with no ring answers `source <id> is not capturing`. A `choose` never resumes after a restart. One left running is `stopped` with the note `a choose does not resume: ask again`, and its trial jobs are forgotten: ask again. Report a `best_guess` as what to listen with, never as an identification.",
        )),
        "source_ensure" => Some(
            "`replace` names job ids that hold the source and can be stopped to make room. They are stopped under the source's gate right before the request, so nothing can take the radio in between. A `conflict` lists the holders. Name them in `replace` only when the request names those jobs or the run allows it. Otherwise report the conflict and its holders: the operator decides.\n\nThe page's elastic job is never a holder. A stepped scan never makes a conflict, because it gives way and waits (see `scan` under `job_start`). So there is no need to name one.\n\n`widen: true` moves a held source's capture window to the band, wider or shifted. It does so when every holder's band, and the pin's, still lie inside the new one. A `conflict` lists `widen the capture to <centre>/<width> Hz` when the radio could capture both the request and what it holds. The source is retuned, and every job holding it restarts on the new capture window under its id. Each stream has a short gap, and each decoder loses its state. An external decoder's process starts again, and a transcription or other attached job is relaunched on its input.\n\nA widen is the operator's decision, as a stop is. Through `ask` the run must allow stops, else the call is refused as `not_allowed`: report the option, do not retry. A widened capture window lasts until the node restarts; the jobs then resume on their own capture window. `source_set_capture` makes the wide capture window the source's habit. On the CLI, `--widen`.",
        ),
        "source_fit" => Some(
            "Use it when the wide view is no longer wanted, and the host should work less. Restarting the holders is the operator's decision. Through `ask` the run must allow stops, else the call is refused as `not_allowed`: report that, do not retry.",
        ),
        "source_set_capture" => {
            Some("For the wide view, send `policy: widest`; on the CLI, `--policy widest`.")
        }
        "source_pin" => Some(
            "A pin holds a lease but is not a job, so it is never one of the holders. `replace` cannot name it, and a `conflict` offers `unpin source <id> (source_unpin)`. A pin retunes the source to its band, and the page's spectrum follows. When a decoder holds the source inside that band, the pin joins the current capture window instead. Put `center_hz` between two channels of the grid you listen to, so the receiver's DC spike falls in a guard band. For example, the UHF CB plan's midpoint 476918750 Hz with 1000000 Hz holds all 80 channels.",
        ),
        "station_set" => Some(
            "On the CLI, `--region` defaults to `AU`. Each `--antenna KIND=MIN_HZ-MAX_HZ[,height_m=N,azimuth_deg=N,elevation_deg=N]` adds one antenna to the defaults; its id is the kind, numbered when taken. A declared antenna wins over a default on its own band. `station_get` answers the station or `null`; `station_clear` forgets it.",
        ),
        "capture_list" => Some(
            "On the CLI, give `--center-hz` and `--bandwidth-hz` together to narrow. Through `ask` (the agent transport) only the newest 20 are returned, each without `allocations` and the two paths; `capture_show` has them. The answer then has `count`, how many the store holds.",
        ),
        "capture_show" => Some(
            "The record's `meta_path` and `data_path` are the node's own files, on its host, for a local caller. A remote caller fetches the same files from the node's HTTP port, with the bearer:\n- `GET /captures/<id>.sigmf-meta` (`application/json`);\n- `GET /captures/<id>.sigmf-data` (`application/octet-stream`, `cf32_le`).\n\nAnother name or an unknown id is 404.",
        ),
        "capture_classify" => Some(
            "A `no_frame` does not prove the protocol absent. A window shorter than a row's `identify.min_span_ms` is `skipped_span`.",
        ),
        "capture_delete" => Some(
            "Deleting is the operator's decision. Through `ask` the run needs `allow.delete_captures` (`zeta ask --allow-delete`; on the page, `allow deletes on`). Else the call is refused as `not_allowed`: report that, do not retry. Never delete a capture the request did not name.",
        ),
        "capture_pin" => Some(
            "Pin a capture the request wants kept: a signal worth replaying later, or a wide capture before it expires. Through `ask` it needs no allowance: it only keeps data. On the CLI, `zeta capture pin --capture <id>`.\n\nWith `--bursts-dir`, the pin copies the samples into the state directory before it answers, so a wide capture takes a moment. A failed copy (a full disk, say) is `other`, `capture <id>: io: <error>`, and the capture stays unpinned and readable where it was. The answer's `record.store` is `state` once the samples are moved.",
        ),
        "capture_unpin" => Some(
            "An unpinned capture expires with the rest, so unpinning is the operator's decision, as deleting is. Through `ask` the run needs `allow.delete_captures`; else the call is refused as `not_allowed`: report that, do not retry. Never unpin a capture the request did not name. It also unpins a capture an accepted signature pinned. On the CLI, `zeta capture unpin --capture <id>`.",
        ),
        "signature_list" => Some(
            "A learned signature is what the node, or the operator by hand (`signature_propose`), proposes about a signal no mode row knows. It waits as `proposed` until the operator accepts or rejects it. `state` `null` lists every record. Take ids from here, never invent them.",
        ),
        "signature_show" => Some(
            "One record by `id`. An unknown `id` is an `unknown` error (`field: \"id\"`, `known` the store's ids): take ids from `signature_list`.",
        ),
        "signature_propose" => Some(
            "On the CLI, `--framing-file FILE` holds the `framing` JSON: the params of the `frame_decode` stage (under Stage kinds). For example `{\"sync\": {\"hex\": \"2dd4\", \"bits\": 16}, \"length\": {\"fixed_bits\": 272}, \"crc\": \"crc16-ccitt\"}`. A framing the stage refuses is `other`, with `framing: <reason>` naming the field.\n\nAn unknown `capture` is `unknown`. These propose nothing: a capture without a feature record (`capture <id> has no feature record`), or one labelled `noise` (`capture <id> is noise: nothing to propose`). The confidence is 0.3 without a framing, and 0.6 with one. Report the proposal's `id`, `name` and `confidence`.",
        ),
        "signature_accept" => Some(
            "Through `ask` without `allow.accept_signatures` the call is refused as `not_allowed`. Report the proposal (its `id`, `name`, `confidence` and `evidence`), and do not retry. Never accept a proposal the request did not name. The captures it was learned from are pinned: never expired nor deleted. With `--bursts-dir` the accept copies the proposal's captures into the state directory before it answers, so a wide set takes a moment. A record not `proposed` is `other` (`signature <id> is accepted, not proposed`).\n\nAccepting a framed signature (a `framing` with a `crc`, and a `symbol_rate_baud`) also writes its decoder row, `learned_<id>`, the id lowercased. It goes to `learned_<id>.json` in the operator's modes directory: `--modes-dir`, else `$XDG_CONFIG_HOME/zetasdr/modes` or `~/.config/zetasdr/modes`. The rows are reloaded. The row is a frame row of the signature's band, demodulator and framing, with the `opaque` parser. One CRC-clean frame proves it, and `modes_list` lists it at once.\n\nThe record's `decoder` names the row, and `decoder_file` its file. Start it as `kind` the record's `decoder`: use that field, never build the id. A file already there is never overwritten (`decoder_note`: `row learned_<id> already present: kept as is`). So the operator is free to edit the row, adding a parser or a subject. The signature is still accepted, and `decoder` stays `null`, in two cases: with no modes directory (`no modes directory: row not written`), or after a failed write (`row not written: <error>`). A features-only signature writes no row.\n\nA built-in or operator row can later prove its band: a `proved` in `classify` or `capture_classify`, an `identify` verdict, or a mode job's first proof. An accepted signature is then `superseded` when its band holds the proved centre, and the proved band is 0.5 to 2 times its bandwidth. `superseded_by` is the row's id, and its captures stay pinned. It no longer labels matches. A `learned_*` row never supersedes.\n\nA superseded signature's `learned_<id>` row leaves `modes_list` too. Its file is deleted unless it is the operator's or was edited. The record's `decoder` and `decoder_file` become `null` (`decoder_note`: `row learned_<id> removed: the signature was superseded by <mode>`).",
        ),
        "signature_reject" => Some(
            "Through `ask` without `allow.accept_signatures` the call is refused as `not_allowed`: report the proposal, do not retry. Never reject a proposal the request did not name. The record stays, `rejected`, and its captures are not pinned.",
        ),
        "signature_retract" => Some(
            "It takes back a wrong accept on the running node, with no restart. The record stays, `retracted`, with its provenance kept and `retracted_ns` set. It labels no later classify. Its `learned_<id>` row leaves `modes_list` (`decoder_note`: `row learned_<id> removed: the signature was retracted`).\n\nA row file that was there before the accept, or that has been edited since, is the operator's and stays. So does one that cannot be removed. The call still succeeds, and `decoder_note` warns that the row `now outlives its record`. A capture that cannot be unpinned is a warning there too. Its captures are unpinned unless another accepted or superseded record lists them.\n\nA record not `accepted` is `other` (`signature <id> is proposed, not accepted`). A retracted one is never accepted again, only deleted. Through `ask` without `allow.accept_signatures` the call is refused as `not_allowed`: report it, do not retry. Never retract a signature the request did not name.",
        ),
        "signature_delete" => Some(
            "Prefer `signature_retract` to take back an accept: it keeps the record. Through `ask` without `allow.accept_signatures` the call is refused as `not_allowed`: report it, do not retry. Never delete a signature the request did not name.",
        ),
        "source_measure" => Some(
            "This is link diagnostics: the page's \"Run link diagnostics\" on a source with a `worker`. The figures belong to the link's speed (`worker.attachment`, `usb:<bus>-<path>@<speed>`). A source measures again by itself only when its link speed changed, as when its USB link came back at another speed. So this is for a system that stutters after devices were added around the radio.\n\nIt is the operator's call: run it only when asked. Send `replace` only when the request names those jobs or the run allows it. Report each depth's rate against the one before.",
        ),
        "source_free" => Some(
            "Ask which radio could take a band before you start a job on it. Then start the job on one of the `free` ids. The id order is no preference: the request's default radio and preference order (`## This request`) come first. A free source is a suggestion, not a reservation. Nothing is leased, and the next `job_start` can still conflict.\n\nA source that a stepped scan holds is free, because the scan gives way. For a `scan`, a source whose `capabilities.sweep` holds the span can be used while a job holds it, whatever `source_free` says. A source on another node (`--source-node`) can look free here while that node runs its own jobs on it. That surfaces as a `conflict` on `job_start`.",
        ),
        "source_set_gain" => Some(
            "`gain_db` is in dB, within `source list`'s `gain.min_db..=max_db`. `null` turns on the driver's automatic gain, where `gain.automatic_available` is set. The persisted gain wins over `gain=` in the device args. A source without adjustable gain (a recording, a KiwiSDR, another node) answers `source has no adjustable gain`. On the CLI, `--auto` passes `null`.",
        ),
        "source_set_input" => Some(
            "Use it when a signal is expected and absent on a radio with a second input, or when the operator names a port. Note the input before you change it. Set it back when the signal does not appear: the change stays, and every job on the radio hears it.",
        ),
        "job_attach" => Some(
            "#### Transcribe\n\n`transcribe` reads the job's audio, such as `m17_decode`'s. It cleans it (denoise, voice gate), and emits one `transcript` event per utterance: `text`, `language`, `start_ns`, `end_ns`. It also emits `vad` events as speech starts and stops. `language` is a BCP-47 code: `null` means `en`, and the backend's languages are in `GET /stt/languages`. To transcribe a station, `job_start` a `wfm_demod` on it, then `job_attach` with `kind: transcribe` and that job's id. The attached job fails with a reason naming the speech backend, when the node has none or it cannot serve the language.\n\nEvery other kind runs on the radio, and is refused here as `<kind> is not attachable`: `identify`, `watch`, the demodulators, and the decoders that do not ride. On a broadcast station, attach `rds_decode` to the running `wfm_demod` as an IQ rider (`language: null`, `stream: null`). Do not start a second job on the station. The IQ rider reads the demodulator's channel IQ, and stops with it. A row that rides a job's packets is attached to a job that gives packets, never started on its own (`job_start` refuses it, naming `job_attach`). An attach to a job a `graph put` is restarting is refused `job <id> is restarting: attach again when it is running`.\n\nA stage output marked `role: composite` (a video demodulator's composite) is never a job's audio. `job_attach`, the mix and `--then-tail` skip it; a `stream tail` on it still reads it.\n\n`stream` names the voice to read of a job whose row lists `voices` (`modes_list`: `slot1`, `slot2`). Each voice is on an audio stream with its role; `null` reads the job's main stream. To transcribe both slots of a DMR channel, attach twice, once per slot. A role the job lacks is refused, naming those it has: `stream: <job> has no voice <role> (it has: slot1, slot2)`. A job with no voices answers `stream: <job> has one voice`.\n\nThe attached job's record keeps the role as `stream`. Each `transcript` event and `transcripts.log` line carries it, `null` for the main stream. A relaunch, after a retune or a restart, reads the same voice. On the CLI, `--stream ROLE`.\n\n#### Packets\n\n`packets` captures a decoder's frames for Wireshark. `job_start` an `aprs_decode`, or a frame row, on the channel. Then `job_attach` with `kind: packets`, that job's id, `language: null` and `stream: null`. The job's context `capture`, or `packets_list`, gives the id to fetch at `GET /captures/<id>.pcapng`.\n\nThe file rolls at 256 MiB into a fresh capture, and is downloadable while it is written. It does not resume after a node restart: attach again. Stop the `packets` job to close the file; the decoder runs on.\n\n#### Services\n\n`service` decodes one programme of a digital television multiplex on the node, with the node's ffmpeg:\n1. `job_start` a `dvbt_decode` with a handler that gives its transport stream (`needs: [\"ts\"]`): OnAir's, with `onair-rx` 0.6.0. Or a `dvbs_decode`, whose only handler, OnAir's, gives it with `onair-rx` 0.7.0.\n2. Wait for its context's `ts.services`.\n3. `job_attach` with `kind: service`, that job's id, `language: null`, `stream: null`, and `service`.\n\nEach entry of `ts.services` has `id`, `name`, `scrambled`, `video`, `audio`, `decodable` and `why`; `audio` gives each track's `pid`, `codec` and `language`. `service` is the chosen one's `id`, a number (`1`), or its `name`, a string (`\"Test One\"`). A name matches exactly, else ignoring case. `sound` is `null` (the first audio track), a track's `language` (`\"en\"`) or `off`.\n\n`picture` is `null` or `{width, rate, pipeline}`. `null` means 640 pixels wide, with the node's rate and row.\n- `width` is 2 to 4096 pixels.\n- Give a `rate` only to hold it: `full`, `half` (every second frame), `keys` (key frames only) or `off` (no picture). Else leave it out, or `null`: the full rate, stepped down when the host cannot keep it.\n- `pipeline` left out or `null` is placed by the node. It takes the first row of its trial's order that passed for the service's codec, and has room on its device. It is `jpeg` while the trials run at start. With `--av-no-trial` the order is `--av-prefer`, then `jpeg`.\n- Otherwise `pipeline` names a picture pipeline: a row of the decoder's `av` file. That is `handlers/ffmpeg.json`, with the operator's rows from `--handlers-dir` over it. A named row is held as named, even when its trial failed.\n- A named row whose devices the operator reserved (`--av-reserve`) fails at start saying so, and opens nothing. So does a device row that cannot name its device while any device is reserved.\n\nThe job's context `pipeline` (`row`, `device`) says where its picture runs. A picture whose program exits never ends the job or stops its sound; only the sound's program exiting fails the job. Each exit is noted as `pipeline_failed` (`row`, `device`, `reason`, the program's words). It is published on the job's event stream as `{type: picture, row, device, state: failed, why}`, with `state: started` at each start. The context's `picture` says what follows:\n- The same row starts again after 1, 2, then 4 s; a run of 30 s starts the count again.\n- A placed picture moves to the next row in the order after its third restart dies. It moves at once when its card fails it within two seconds. There is no `pipeline_failed` when other services on that card show it full.\n- It also moves at once when its card was lost (`context is lost` and the like). Every row on that card is then not `ok` in the record, and none is placed there, until the next trial.\n- When `jpeg` too keeps exiting, the picture is given up (`picture: none (jpeg exited: ...)`, `state: none`), and the sound plays on.\n- A named `pipeline` is never moved, only started again every 4 s, and never on a lost card. It waits (`picture: <row> waits for <device> (lost: ...; a new trial clears it)`, `state: waiting`). It starts again once a trial has cleared the card.\n\nA picture also follows its load. Once a second the node measures the media time of the pictures it published, and its program's CPU. Under real time for 3 s, it steps down (`full`, `half`, `keys`).\n\nThen it moves to a row the trial measured at least a quarter cheaper for the service's codec. It never moves to a dearer row, a lost card or a reserved card, and stays at its lowest step when there is none. After a minute on time with its program under half a core, it tries back up. An Up that falls behind is undone, and not tried again for ten minutes.\n\nA held `rate` never steps, and a named `pipeline` never changes row. Its words are then `picture: <row> at <rate>, held, dropping pictures (<r> of real time)`. Once it keeps real time again, they are `<row> at <rate>, held; fell behind at times in the last minute (<r> of real time at worst)`, until a minute has passed without.\n\nA picture program can run and be fed, with its input clean, and publish no picture for 15 s after its own start. It then counts as one that exited. Its `pipeline_failed` reason is `no picture in 15 s ...`, and it is restarted and moved as above. With its input damaged it waits: `picture: <row> at <rate>, waiting for a key picture (reception damaged)`.\n\nA program is judged, and blamed, only while it is fed the picture's packets in clear. A feed in lumps a second apart is a feed. When the packets stop, nothing is blamed on the picture: it is not stepped or moved, and only a program that exits is started again. The words are `picture: <row> at <rate>, no input from the multiplex`. They are `... the service is sending no picture` when only the picture's packets are missing, or `... the picture is scrambled`. The picture goes on by itself when the packets come again.\n\nA second whose input was damaged (packets flagged or lost) is not judged. The context's `reception` is `damaged` while that lasts. `picture_missing` is `true` while no picture has been published for 4 s.\n\nThe context's `sound_start` says once what the service's first sound waited for before it played: `waited 200 ms for even sound`. When its input came in lumps, it says `waited 1.2 s for even sound (it came in lumps); the service plays that much later`. Its picture and sound then play that much behind the broadcast, for as long as the job runs.\n\nServices placed while the trials ran move once, to a row they measured cheaper, when the trials finish. Each step or move restarts the picture's program alone, and its sound plays on. The context's `pipeline` gains `rate`. Events say `state` `stepped`, `moved` or `held`, with `rate` and `why`.\n\nWhenever the picture is not on its first row at the full rate, the context's `picture` says where it is and why. For example: `x264 at half rate (vaapi on /dev/dri/renderD129 kept 0.70 of real time)`, `jpeg at full rate (x264 on the CPU kept 0.60 of real time at key pictures only)`, or `x264 at key pictures only, no cheaper row, dropping pictures (...)`. It is removed when the picture is back. Say these words as they are.\n\nA service attach is refused, nothing started, for:\n- no list yet: `waiting for the multiplex service list`;\n- no `service`: `choose a service from <id> <name>, ...`;\n- one that matches none or several: `unknown or ambiguous service; choose an ID from ...`;\n- a scrambled service, or one this ffmpeg cannot decode (its `why`);\n- a `sound` language no track has: `no audio track for <lang>`;\n- a width out of range;\n- a `pipeline` that is no row: `unknown picture.pipeline \"<name>\"; known: jpeg, ...`;\n- a choice with neither picture nor sound.\n\nThe service job's picture, its thumbnails and its sound are its streams, as a `video_decode` job's picture is. The picture comes as the row gives it: JPEG frames on `jpeg`, and compressed video (`format` `fmp4`) on `x264`, `vp9` and `vaapi`. The thumbnails are always JPEG, 120 pixels wide and two a second, on a second video stream whose role is `thumb`. The page's Video pane lists each multiplex's services to watch. Two services of one multiplex are two attachments. `service`, `picture` and `sound` on any other kind are refused: `service, picture and sound apply to service attachments`.",
        ),
        "packets_delete" => Some(
            "Deleting is the operator's decision. Through `ask` the run needs `allow.delete_captures` (`zeta ask --allow-delete`; on the page, `allow deletes on`). Else the call is refused as `not_allowed`: report that, do not retry. Never delete a capture the request did not name.",
        ),
        "artefacts_list" => Some(
            "Each record's `file` is the program's own name for the file (`picture.png`, `MSU-MR/MSU-MR-1.png`), a label only: fetch and delete by the record's `id`. Fetch one with the bearer at `GET /artefacts/<id>.<ext>` (its record's `media_type`). A `needs: [\"artefact\"]` start picks a handler that stores them; its events name the artefact's `id`.\n\nA file over the whole budget is refused rather than kept. The sweep hands a file to the store only once it has settled: unchanged for the row's `decoder.artefacts.settle_ms`.",
        ),
        "artefacts_delete" => Some(
            "Deleting is the operator's decision. Through `ask` the run needs `allow.delete_captures` (`zeta ask --allow-delete`; on the page, `allow deletes on`). Else the call is refused as `not_allowed`: report that, do not retry. Never delete an artefact the request did not name. On the CLI, `zeta artefacts delete --artefact <id>`.",
        ),
        "job_retune" => Some(
            "`replace` works as on `job_start`: the holders that can be stopped to make room, stopped under the gate right before the request. A `conflict` offers `retry with replace: [<ids>]`, and the page shows the same retry buttons. On the CLI, `--replace ID[,ID]`.\n\nA demodulator keeps its `squelch`, `squelch_db`, `deviation_hz` and `sideband` through a retune. Its adjacent-channel guard is derived again from the channel plan at the new band, never carried: `guard_hz`, `guard_db`, `channel_hz`, and the channel node's `wide_hz`. So a width preset changes what the filter passes, and a move to a neighbouring channel takes that channel's geometry. A guard turned off with `graph_put` (`guard_hz: null`) comes back on a retune onto a plan channel.\n\nEvery attached job (`job_attach`) reading the retuned job is relaunched under its own id, once the input runs again. One that cannot relaunch is `failed` with the reason, and the retune still succeeds.\n\nCentre the band on the signal's measured centre (`measure`, `classify`), never on a raster: see Fitting a demod to a signal under Field craft. A one-shot `zeta job retune` cannot reach a job that `zeta serve` runs (`job <id> is not running in this node`): use `--node`.",
        ),
        "job_stop" => Some(
            "Stopping a job is the operator's decision: never `job_stop` a job the request did not name, except one you started in this run. That is a job from `job_start`, `plan_start`, `job_attach`, `graph_start` or `bits_start`, or the `verdict.job` of your own `identify` once you have read it. Stop your own `measure` and `identify` leftovers when done.\n\nThrough `ask` any other stop needs the run to allow stops, else it is refused as `not_allowed`: report that, do not retry. A job a running controller started (its `owner`: a watch's identify run or its trial) is refused naming the owner: `job <id> is run by <kind> <owner>: stop that job`. It ends with its owner.\n\nA `forced` note in the stopped job's context means one of its stages did not end within the stop's 5 s. Report it to the operator.",
        ),
        "job_restart" => Some(
            "Use it when the operator asks to run a stopped or failed job again. The job keeps its id, so its transcripts and its colour carry on. Prefer it to a fresh `job_start` of the same band. Read a failed job's reason first: a restart into the same fault fails the same way. A `conflict` or a `duplicate` leaves the job as it ended; `replace` works as on `job_start`, under the same allowance.\n\nA decoder a `watch` still lists follows the watch's `on_restart`. Under `release`, the default, the restarted job is the operator's, noted `released`: the watch never stops it, so it runs until the operator stops it. The jobs attached to a released decoder go with it, noted the same. A job attached to a decoder that stays the watch's is released alone, and still ends when the watch stops that decoder as `lost`. Under `keep` it stays the watch's, noted `kept_by`, and the watch can stop it. Under `refuse` the restart is refused as `job <id> is listed by watch <watch id> (on_restart: refuse): restart the watch, or start a new job`: report that.",
        ),
        "jobs_stop" => Some(
            "One call stops however many jobs match, and the page's elastic spectrum keeps running. `group` (with `plan`) narrows a plan to one of its `channel_plans` groups: \"stop the data channels\" is `plan: uhf_cb_au, group: data`.\n\nStopping jobs is the operator's decision. Use it only when the request asks for all of them, or names the source, kind, plan or group. Through `ask` the run must allow stops, else the call is refused as `not_allowed`: report that, do not retry. Report how many stopped, and any `failed`. A mix stops only with no filter, or with `kind: mix`.",
        ),
        "mix_start" => Some(
            "To mute a channel, `graph get` the mix, and edit `muted` on the `mix` node: a list of `{source, center_hz}`. Then `graph put`, which restarts the mix under its id.",
        ),
        "plan_start" => Some(
            "Check `source_list` first. A scan or a rigid holder elsewhere is a `conflict` naming the holders, with nothing started. `kind` must run on the radio: not `transcribe`, `spectrum`, `scan`, `watch` or `identify`. `deviation_hz` and `sideband` are passed to every start as on `job_start`: `null` is the kind's default, so give 2500 for `fm_demod` on 12.5 kHz channels. `replace` works as on `job_start`.\n\n`attach` is `null` or `transcribe`. It needs a ready stage (a speech backend for `transcribe`): when it is refused, start without `attach`. `language` must be `null` without `attach`. Repeat the `warnings` to the operator. Run the request again to complete a partial set: running channels are `existing`.\n\nName a group, never a list: \"transcribe the lower 40\" is `group: lower40_voice`, with `channels: null` and `attach: transcribe`. UHF CB's groups:\n- `lower40_voice`: 1-40, less the data channels 22 and 23;\n- `upper40_voice`: 41-80, less the reserved 61-63;\n- `voice`: both;\n- `repeater_outputs`: 1-8 and 41-48;\n- `data`: 22 and 23.\n\n`channels` and `group` together are refused, naming the plan's groups. An unknown group is `unknown`, listing them.",
        ),
        "host" => Some(
            "Read it before starting several services (`job_attach` of `service`) at once. `av.order` is where each new picture goes: first the row with room. A row's `running` and `full_at` say how many it holds.\n\nSay what it says in words, with device paths as given:\n- the first rows of `order`, and where they run;\n- a device `reserved by the operator`: never opened, by the node or by you;\n- a device's `state` or a row's `reason` as it stands, such as `the node's account may not open <device> (permission denied; ...)`. Pictures then go to the CPU rows. When it adds that the process was started before the account joined the group, the operator restarts the node's service, nothing else.\n- `its device was lost under a service (...)`: no service is placed there until the next trial.\n\nRepeat every `notes` entry: an `--av-reserve` entry that matches no device holds nothing.\n\n`probed` `null` with rows `not tried: the node runs with --av-no-trial` is a node that never measures. Its `order` is the operator's `--av-prefer`, then `jpeg`. `probed` `null` otherwise is a trial running, at start or because a reload changed the picture rows. Services are placed by the last record meanwhile.\n\n`probe: true` runs the trials again, and waits for them: tens of seconds with the host busy. After 25 s it answers with `probed` `null`, and the trials go on: read `host` again later. Probe only when the operator asks, or after a card was freed or its group changed.\n\nOn the CLI without `--node`, the record is read from the state directory's cache when it holds one, and a note says so. `av` is `null` otherwise. `--probe` there is refused, because the trials must run in the serving node's own process.",
        ),
        "set_list" => Some(
            "Read it before naming a set: set ids, their roles and members come from here, and it only reads. A set that does not load is `broken`, and names the field: report it, never work round it. `running` says whether a set runs, on which sources, and each of its jobs' state (`ended` for one stopped or failed since).",
        ),
        "set_start" => Some(
            "One call starts a whole set: never start its members by hand. Map every role the chosen members use to a source from `source_list` that can capture the role's band; the role's `note` says what it needs. Or map it to `null` to let the node pick, and report the picks from the result's `radios`. A `null` role keeps the source it picked while the set runs.\n\nA `null` role goes first to the sources `prefer` lists, in order. It takes the first that is free for its band beside the roles already on that source. So several roles share one preferred radio's capture window when their bands fit it. A role none of them can take gets the first free source. Through `ask` the run fills `prefer` with the request's default radio, then its radios in preference order. It completes `radios` with the set's own roles, so send every role as `null` unless the request names a radio for it.\n\nA watch member on a band another watch holds with another policy is `other`, naming that watch. Report it: never stop or `graph_put` that watch unasked. A `conflict` names the role and the source with the holders, and nothing started anywhere. A `null` role the node could not fill is a `conflict` too, with `options[0]` `radios.<role>: no free source covers ...`. Report it: the operator decides, and `members` narrows the next request to what is free. `replace` works as on `job_start`: only jobs the request names, or any the run allows.\n\nRead the four lists:\n- `started`;\n- `existing`: already running, skipped;\n- `refused`: a member this node cannot run (`unavailable` or `unknown`, such as a decoder whose program is missing), or a start that failed. The others went on.\n- `warnings`: repeat them.\n\nA set's watch member decodes every channel of a span. Its `job_context.watch` (`cap`, `known`, `cooled`) and `decoding` events say how: see \"Decoding every channel of a band\" in the field craft. Run the set again to complete a partial set: running members are `existing`.",
        ),
        "set_stop" => Some(
            "Jobs started by hand on the same radios keep running. Stopping a set is the operator's decision. Use it only when the request names the set, or you started it whole in this run. A `set_start` that answered `existing` members leaves `set_stop` to the operator. Through `ask` the run must allow stops, else the call is refused as `not_allowed`: report that, do not retry. Report how many stopped, those that had already `ended`, and any `failed`.",
        ),
        "job_list" => Some(
            "Stopped and failed jobs are kept as history, newest 50 only, and older ones are forgotten with their files. A re-run (the same kind on the same source and band) takes its predecessor's place, rather than a slot of its own. A running job is never dropped. Through `ask` (the agent transport) each record is returned without its `graph`: `graph_get` fetches one.",
        ),
        "job_context" => Some(
            "A program row's job also carries its program's record under `external`:\n- `external.gain`: `db` (the gain in force), `clipped` (samples over full scale after it) and `level_dbfs` (`null` on silence). A level a row reports from its program is after this gain, never at the antenna.\n- `external.rtl_tcp`: `leased_hz`, `delivered_hz`, the client's `requested_hz` and `requested_center_hz`, and `ignored` for a request the bridge did not follow. The bridge serves one client on a loopback port (`$iq_port`). When the input ends the bridge closes its socket. A client that exits on that close still ends the run normally, whatever its status.\n- `external.status`: the mapped fields of the last poll and `at`, the time it answered. A failed poll is noted once and never fails the job. The first good answer clears the note (`failed: null`, with `recovered_at`); a run that never answers keeps it.\n- `external.artefacts`: `missing` and `last_missing` for files a line named but the store never took, and `left` when a sweep was cut short and files remain.\n\nA job that stops by itself reads `stopped`, with `ended: \"the program finished\"` in its context, when its block sets `ends: true`. Its lease is released, and it is neither resumed at a restart nor recovered after a source fault. Report that as the program's own end, not a fault. A non-zero exit is still `failed`, but for a client that exits after the rtl_tcp bridge closed.",
        ),
        "knowledge_lookup" => Some(
            "Three providers answer:\n- the built-in seed signatures;\n- `catalogue`, the 594-signal iNTERCEPT catalogue (Apache-2.0). It gives one signature per frequency range of each signal overlapping the band. Its `bandwidth_hz` is the signal's widest bandwidth, and `modulation` the first it lists.\n- `learned`: the operator's accepted signatures (`signature_accept`) whose band overlaps, with `tier: learned`.\n\nEvery signature also carries `order`, `tone_spacing_hz`, `burst` (`duty`, `burst_ms`, `period_ms`), `sync` (the framing's sync word, hex), `encoding`, `crc`, `confidence` and `tier`. Each is `null` for the seed and the catalogue. So is what a learned record lacks: a features-only one has no `sync`, `encoding`, `crc` or `decoder`.\n\nA learned signature is the operator's own description of a signal heard before, not a decode. `classify` and `identify` label a later match `learned <name>`, at layer 2, with confidence the record's times its score. That is consistent with that signal, never proof of it.\n\nA signature's `decoder` is the id of the mode (`modes_list`) that proves it: the `kind` to start on the band to decode it. `null` means no mode row proves it yet. `classify` runs only the modes with a quick attempt as decode-to-identify: APRS, POCSAG, ACARS, RDS, AIS, and frame rows with `identify.quick: frame`.\n\nThe built-in three have no allocations. With `--knowledge-acma` a fourth provider, `acma`, answers with the register's plan services and assignments overlapping the band. Each has licensee, site, distance and bearing from the station, power, role, the decoded emission designator and `reach`. `reach` says whether a signal from that site can plausibly arrive here. It needs the station (`station set`): without one it gives no distances.\n\nOne register lookup gives the rows, the reach, and the answer's `status` and `as_of` (the register data's date). `status` is one of these:\n- `ok`: every register query answered, so no assignment means nothing is licensed there;\n- `partial`: `failed` names each register query that failed, and why. With `candidates` among them, the licences could not be listed, which is not \"nothing licensed\".\n- `unreachable`, with its `reason`: no allocations at all, which says nothing about the band.\n\n`status` and `as_of` are `null` when no provider describes the band.",
        ),
        "origin_lookup" => Some(
            "Anything but the two forms is refused: `origin_lookup: give job, or source, center_hz and bandwidth_hz`.\n\nBy job, the band is the job's. An attached job's is its input's, and a `bits` job's is its capture's, seen from the capture's source. `modulation: null` is read from the job:\n- a decoder row's `modulation` labels (`modes_list`);\n- a demodulator's kind: `fm_demod` reads `fm`, `am_demod` `am`, `ssb_demod` `ssb`, `wfm_demod` `wfm`;\n- a `bits` chain's demodulator (`fsk`, `psk`, `ook`);\n- else none.\n\nThe answer is also published as one `origin` event on the job's event stream, so on its source's feed and in `events.log`. It is kept as `job_context.origins`, the last answer only. A `bits` job's `origin` event stays on the job's own stream, not on a radio's feed or in `events.log`. A `mix`, `spectrum` or `scan` job has no band, and is refused naming the kind.\n\nBy band, a band of no width is refused (`origin_lookup: a band of no width`). The answer is returned only: nothing is published or kept, and `modulation: null` reads as unknown. The op never measures, so run `classify` on the band to score against a measurement.\n\nThe answer's `origins` holds at most 50 lit sites, best first, each `{allocation, score, agree, terms, confirmed, heard}`:\n- `allocation`: the register row, as `knowledge_lookup` gives it;\n- `score`: 0..1, the sum of `terms`, or 1 once `confirmed` by a decoded identity;\n- `agree`: `fits`, `disagrees` or `unknown` (no designator, or no label).\n\nThe `terms`:\n\n| Term | Score |\n|---|---|\n| `width` | 0.4 when the row's width is 0.5-1.5 times the band's, 0.2 within 0.25-4, and 0.1 for a row with no width. Each is scaled by how far inside the band the row's centre sits: in full on the band's centre, falling to 0 for a row that only overlaps the band's edge. So the on-channel site scores above its neighbours. |\n| `modulation` | 0.4 when the designator fits a label, 0 when it disagrees, 0.2 unknown. |\n| `reach` | 0.2 at the station, falling linearly to 0.1 at the reach limit, and 0 beyond; 0.1 with no distance. So the nearer of two otherwise equal sites scores higher. |\n\n`from` is where the query was made from. It is `{lat, lon, kind: station}` for a local radio or a recording. For a remote source (a KiwiSDR) with a `position` (`source_list`), it is `{lat, lon, kind: source, source}`. The rows are then cut to the reach around that receiver, and the distances and bearings are from it, not the station. `from` is `null` with `from_note` saying why: `no station set`, or `remote source without a position`. There is then no reach cut: the rows are the nearest in frequency across the region.\n\nThe answer also has:\n- `providers`: the providers asked;\n- `register_rows`: the rows the register returned, `null` with no register attached;\n- `receivers` and `plans`: the rows seen and not scored;\n- `register_status`: the status of the register answer the origins were scored from, `{state, reason, failed}`. It is `ok`, `partial` naming the failed register queries, or `unreachable` with the reason. It is `null` when no provider describes the band, and in an answer kept before it was carried.\n\nThe `origin` event carries the answer's fields, with `job` and a `summary`. The summary reads `<n> sites on <MHz> MHz: <licensee>, <site> <d> km <agree> <score>; ...`. With no site lit, it is one of these:\n- `register unreachable: <reason>`;\n- `register could not list licences: <reason>; partial answer: <query>, ... failed`, when its `candidates` query failed;\n- `no licensed transmitter on <MHz> MHz`;\n- `register gave no rows`;\n- `no register provider`.\n\nA job whose mode row declares `subject.identity` confirms a lit site itself: `aprs_decode` matches `src` against the `callsign`, the SSID stripped. One of its events can carry a callsign equal to a kept origin's, trimmed and case ignored. That origin then gets `confirmed` `{field, value}` and score 1, and `job_context.origins` is updated. The `origin` event is published again, with `summary` `confirmed <value>: <licensee>, <site>`. A callsign matching no origin changes nothing, as many stations share a channel. Only origins already kept are matched, so look the job up first.\n\n`heard` is `null` or `{last_ns, grade}`. It is set only for a job whose mode row declares `subject.station`:\n- `vdl2_decode`: a ground station's own frames, named by `icao`; any other frame's `dst` names the station it is sent to.\n- `acars_decode`: an uplink is a station's own frame, anonymous `*`.\n\n`grade` is `from` when any station's own frame was heard on the channel. Else it is `to`: an aircraft heard here is talking to a station of that address.\n\nA heard site means the register's transmitter is on air on this channel. Or it means an aircraft heard here is talking to a station of that address. The site is consistent, but which co-sited transmitter it is stays unknown. It is still not `confirmed`, and the score is never changed by it. `from` is stronger evidence than `to`: the station itself was received, not only an aircraft addressing it.\n\nThe answer and the `origin` event also carry `stations`, the job's tally: `{key: {from, to, first_ns, last_ns}}`. It counts the frames the station sent, and the frames addressed to it; `last_ns` is stream time, the wall time on a live radio. The `summary` then reads like `2 ground stations on <MHz> MHz: <key> heard <n> frames, <key> addressed by <n> frames; <sites>`. The anonymous station `*` (a row whose uplinks carry no station identity, ACARS) reads `uplinks heard <n> frames`. A count of one reads `1 frame`.\n\nThe tally is flushed at the run's end and seeded at launch, so a restart continues the counts. The same tally is kept as `job_context.stations`. It is written at once on a new station, or on a station's first own frame. Otherwise it is written about once a minute, whether or not a lookup has run. So a fresh `origin_lookup` with `job` answers `heard` and `stations` at once. The band form has no job, and reports neither.\n\nA lit site is a hypothesis, not an identification. Report it as \"consistent with Example Water Authority at Example Hill\", never \"it is\", unless `confirmed`.",
        ),
        "register_site" => Some(
            "The answer holds these:\n- `provider` and `site_id`;\n- `channels`, by frequency. Each has a `channel`, `licence_no` and `licensee`, `null` where the register holds none. The `channel` holds `center_hz`, `bandwidth_hz`, `role` (`tx` or `rx`) and `emission`, as the register stores it.\n- `as_of`: the register's data date.\n\nIt reads the register live, every call, so it costs a register lookup. It needs the register attached: `--knowledge-acma`, provider `acma`. `site_id` is an allocation's `site_id`, from `knowledge_lookup`, `origin_lookup`, or a register answer's candidate `site.id`; never invent one. An empty `channels` means the register holds nothing at that id, not that the register failed.\n\nThese are refused:\n- a provider the node does not have is `unknown`: field `provider`, with `known` listing the registers it has;\n- an id that is not a register id (1-64 letters, digits, `/`, `_`, `.` or `-`) is `other`, beginning `site_id:`. It is refused before the register is asked.\n- a register that fails or does not answer is `other`, beginning `register_site: <provider>:` with the reason. Report it as the register being unreachable, never as an empty site.",
        ),
        "channel_plans" => Some(
            "The plans:\n- `uhf_cb_au`: Australian UHF CB, 80 channels, two rasters 12.5 kHz apart;\n- `acars_vhf`: the seven VHF ACARS channels, 130.025-131.825 MHz, 10 kHz each;\n- `ais_vhf`: the two AIS channels, 161.975 and 162.025 MHz, 25 kHz each.\n\nName a channel by its number to the user (\"ch20\"). Start jobs at its `center_hz`, with the plan's `bandwidth_hz`.",
        ),
        "modes_list" => Some(
            "Each row has these fields:\n\n| Field | What it holds |\n|---|---|\n| `id` | The `kind` a decoder job starts with. |\n| `name` | The row's name. |\n| `label` | The row's short label: the layer-2 label its proof produces (`RDS`, `APRS`). A demodulator row's is its layer-1 label (`wfm`). `\"\"` from an older node. |\n| `builtin` | For a demodulator row, the built-in kind it runs: `wfm_demod` for the built-in row and every variant of it. A riding row's `rides.with` names it. `null` for a decoder row. |\n| `family` | One of `tv`, `broadcast`, `aviation`, `maritime`, `satellite`, `two_way`, `cellular_rail`, `pagers`, `iot`, `weather_science`, `amateur_digital`, `amateur_voice`, `hf_utility`, `general`. The `family` filter takes the same. |\n| `band` | `bandwidth_hz`, the band the decoder expects; well-known `centers_hz`; `min_hz`, the narrowest band it accepts, or `null`; `range_hz`, where identify and classify try it. `range_hz` is one span `[lo, hi]`, a list of spans `[[lo, hi], ...]`, or `null` for anywhere. A row of one span is always written `[lo, hi]`. |\n| `modulation` | The layer-1 labels it presents as. |\n| `decoder_kind` | `graph` (run in-process), `program` (an external decoder), `frame` (an in-process frame chain), `packets` (an in-process parser of a parent job's packets) or `builtin` (a demodulator the node runs itself). `null` for a row with no decoder of its own, which only a handler file's entry runs. |\n| `file` | `modes/<id>.json` for a built-in row, the path for an operator row. A broken row's `file` is the file to fix. |\n| `program` | The program a program row runs. |\n| `checked` | UNIX seconds at which `zeta modes check` last passed the row on this host, with every handler found. `null` if never, or for a graph or frame row with no handlers. |\n| `subject` | The event field naming what events are about, its table columns, and how the page folds it. `null` for none. |\n| `role` | `decoder`, or `demodulator` for a built-in `fm_demod`, `wfm_demod`, `am_demod` or `ssb_demod` row. A demodulator row carries no decoder, and a `width_rule`. |\n| `state`, `reason` | `state` is ready, broken or unavailable; `reason` is `null` when ready. A broken row's `reason` names the field (`<field>: <error>`); an unavailable one names the program it lacks. |\n| `missing` | On a ready row: the optional programs it runs without, each `<program>: missing (<hint>; <url>) — <what is lost>` (`voice silent` for a vocoder). `[]` when it lacks none. |\n| `outputs` | The stream kinds a job of the row emits: `event`, `audio`, `packet`, `artefact`. Empty for a broken row. |\n| `handlers` | Every handler of the mode (below). |\n| `handler` | The handler the policy would pick now; `null` when none is ready. |\n| `voices` | The voices a job of the row has beside its main audio stream, each on an audio stream of its own (a DMR row's `slot1` and `slot2`). `[]` for a row with one voice. |\n| `access` | `'restricted'` on a row whose events carry content a later access control can gate (pager text). Such events carry `access: 'restricted'`. |\n| `rides` | `{with, stream}` on a decoder row that rides a demodulator's IQ or a job's packets, `null` on the rest (below). |\n| `content` | `'network_traffic'` on a row that carries data-network traffic, `null` on the rest (below). |\n\nA row listing `audio` in `outputs` gets play and Transcribe on the page, and `job_attach` can attach `transcribe` to its job. A row listing `packet` publishes each frame it decodes as a packet, beside its event. That is an AX.25 frame for `aprs_decode`, and the frame's bytes for a frame row. Those are the frames a `job_attach` of `packets` captures. A graph row's outputs are its terminal stages'. A program row's are `event`, plus `artefact` when its block keeps files, and a frame row's `event` and `packet`.\n\n`handlers` lists the row's own handler first. That is `builtin` for a graph or frame row, named `built-in`. For a program row it is its first program's file name, such as `dump1090`. A row with no decoder of its own has no own handler. Then come each handler file's handlers (`--handlers-dir`), by id. Each handler has:\n- `id`: what `job_start`'s `handler` and `handler_policy_set` take;\n- `name`, `in_process`, `outputs`, `state` with `reason`, `missing`, `program` and `file`;\n- `checked`: for a handler file's handler, from `zeta modes check --handler <id>`;\n- `extra`: the event fields that handler adds beside the row's;\n- `options`: the options a `job_start` on the handler can set, each with its default (below). `{}` when it declares none.\n\nWith more than one handler, the mode's own fields summarise them:\n- `state` is `ready` when any handler is.\n- `program`, `reason` and `missing` describe the handler that `handler` names, or the row's own when none is ready.\n- `outputs` is the union over the ready handlers. A capture is possible on the mode, but not on every job of it: a job's outputs are its own handler's.\n- `checked` is the row's own.\n\nA row with no decoder of its own (`decoder_kind` `null`) is `ready` while one of its handler files' handlers is. Otherwise it is `unavailable`, with `reason` `no decoder of its own, and no handler for it is ready`. Then comes `; <id>: <reason>` for each of its handlers, such as the missing program. Its `outputs` are its ready handlers' (`[]` with none). A start of it always runs, and records, one of them.\n\n`voices` is what `job_attach`'s `stream` can name, and marks the rows that `job_start`'s `audio_policy` applies to.\n\n`rds_decode` has `rides` `{with: [\"wfm_demod\"], stream: \"iq\"}`. `with` names built-in demodulator kinds. Each matches the built-in row and every operator variant whose `builtin` is that kind. `stream` is `iq`: the demodulator's channelised IQ at its centre, width and rate. `audio` is reserved, and refused until a row needs it.\n\nA row can also ride a job's packets. Its `rides` is `{with: [<mode ids>], stream: \"packet\"}`, and its decoder is `{\"kind\": \"packets\", \"parser\": <name>}`. The parser runs in process, in `zeta-ext`. Attach it with `job_attach` to a running job of a listed mode.\n\nThat job's handler must give packets: otherwise the attach is refused as `job <id> runs handler <h>, which gives no packets`. A `job_start` of such a row is refused, naming `job_attach`. The rider ends with its job, and follows it through a retune or a recovery.\n\nA row that rides IQ needs an in-process graph whose root `channel` node has one leaving edge, of kind `iq`. A demodulator row, a program row or any other graph is broken, naming `rides`.\n\nAn IQ riding row's proof answers the demodulator, with the row in `choice.job.attach`. A job of it attaches to a running demodulator (`job_attach`). An IQ riding row started by hand runs as its own job, as before. \n\nA packet riding row has no proof of its own: `rides.stream: packet` gives it no demodulator to answer for, so a choice never proves it. It is proved only by attaching it to a running job with `job_attach`. A `job_start` of it by hand is refused, naming `job_attach`. Its handler files never ride. It takes no `identify.quick`: a quick test would prove a row no `job_start` can run.\n\nIts `test` is a list of packet files, `{\"kind\": \"pcap\", \"cases\": [{\"path\": \"<file>\", \"link_type\": 127, \"parent\": \"wifi_decode\", \"expect\": {...}, \"within_ms\": N}]}`. A case's file is a classic pcap, or pcapng of one section and one interface. `parent` is one of `rides.with`. `zeta modes check` runs each case through a job of its `parent`, with the rider attached. The file's packets are held until the rider reads them, and the rider's event is compared with `expect`. Every case must pass, and a failure names the case's file.\n\nA file that is not there is skipped (a failure with `--strict`). A file whose link type is not the case's fails, naming both numbers.\n\n`content` says what the row carries. Nothing reads it yet, and it is not put on events. A job of such a row has `content` in its `job_context` from launch, and a packet file of its job records it.\n\nOn the CLI:\n- `--family` and `--state` narrow the list.\n- `zeta handlers list` prints one line per handler of each mode, `<mode> <id> <state> <outputs>`, then `checked=<UNIX seconds>` when a check passed it. It lists this machine's rows and handler files, or with `--node` the serving node's (its programs and checks).\n- `zeta modes check [ID] [--strict] [--handler H] [--keep DIR]` runs each row's test on a node, over a synthesised capture (a packet rider's over its pcap cases). It is local only, not with `--node`. It prints `<id>: ok`, `<id>: fail: <reason>` or `<id>: skipped: <reason>`. A row with no test, or with its program missing, is skipped; `--strict` makes that a fail. It exits 0 when no row failed.\n- `--keep DIR` leaves each capture a test ran on in `DIR`, passed or failed, as `<id>.sigmf-data` and `<id>.sigmf-meta`, listed in `DIR/kept.json`.\n- With `--handler H`, it runs the test of each mode that has handler `H` (of `ID` only, when given), by a job of that handler. A handler file's result is printed and recorded as `<id>@<H>`.\n- A row with no decoder of its own is checked by the handler the policy picks, printed and recorded the same way. It is `<id>: skipped: no decoder of its own and no handler ready` when none is ready.\n\n#### Frame rows\n\nA row with `decoder.kind: frame` decodes framed bursts in-process, with no program. Its `decoder` names these:\n- the demodulator, `demod: {modulation, symbol_rate_baud, order, tone_spacing_hz}`. `modulation` is `fsk`, `psk` or `ook`. `order` is 2 when left out; 2 or 4 for fsk, 2, 4 or 8 for psk, and 2 for ook. `tone_spacing_hz` is `null` for the demodulator's own estimate.\n- the `framing`: the `frame_decode` stage's params (under Stage kinds), that is sync, length, CRC, line code, whitening and bit order;\n- the `parser`: `opaque`, the default, gives the frame's bytes as they are.\n\nA job of the row runs `channel → resample → <demod> → clock_recover → slicer → frame_decode`, on a band no narrower than `band.min_hz` (else `band.bandwidth_hz`). It publishes one event per cut frame (`sync`, `length_bytes`, `bytes` in hex, `crc_ok`, `payload`), under the row's `protocol` and `summary`. `clock_recover`'s `timing` events go on a separate output.\n\nWith `identify: {proof: field, field: crc_ok, quick: frame}`, a CRC-clean frame proves the row. `classify` runs the chain over the span, with evidence `frame <n> B, <crc> ok (<ok>/<frames>)`; a framing without a `crc` never proves. `identify` runs the row as a child job. `quick: frame` is refused on any other row, and a frame row's `quick` is `frame` or `null`. A bad framing leaves the row broken, naming `decoder.framing.<field>`.\n\n`zeta modes check` checks a frame row over the `framing` synthesiser family: `test: {kind: synth, family: framing, modulation, symbol_rate_baud, deviation_hz, frames, body_bytes, framing, repeat, expect: {crc_ok: true}, within_ms}`.",
        ),
        "handler_policy_set" => Some(
            "The ranking is the operator's choice, as a job is. Set it only when the request asks for it. Through `ask` the run needs `allow.handler_policy` (`zeta ask --allow-handler-policy`); else the call is refused as `not_allowed`: report the ranking you would set, do not retry. Read the ids from `modes_list`'s `handlers` first, and report the policy it leaves. It changes which handler a later start with `handler: null` runs: a set's, a watch's and an identify's decoders included. It never changes a running job's.\n\nRank such a handler (one lacking an output the row's own decoder gives) for the mode, or name it in `job_start`'s `handler`, to run it. Nothing is excluded, and it still runs when it is the only one ready. Nothing says a node-wide ranking was passed over: the result is the policy as stored. So report what a plain start runs from `modes_list`'s `handler`, not from the ranking. A capture needs no ranking: start the job with `needs: [\"packet\"]`.",
        ),
        "handler_policy_get" => Some(
            "What `modes_list`'s `handler` is chosen from. A mode with no ranking of its own, and no node-wide ranking, runs an in-process handler before a program. It runs the row's own before a handler file's.",
        ),
        "choice_policy_set" => Some(
            "The policy is the operator's choice, as a job is. Set it only on the operator's word, never to get a deeper trial for yourself. Give `lease` alone for the common change. Give `policy` alone to replace the whole value: read `choice_policy_get` first, and send it back with the one change.\n\nThe surfaces are `menu` (the page's box menu), `watch`, `agent` (you) and `client` (the CLI, HTTP and MCP). For each, `default` is the step taken when none is asked for, and `cap` the deepest step it can ask for. A request past the cap runs to the cap and says `not tried: capped at step <n> for <surface>`.\n\n`lease` `share` lets step 3 use only a running capture that covers the band. `widen` also lets it grow a held capture without moving any holder's band. `budget` holds `trial_s`, the seconds in all; `concurrent`, the trials at once; and `slice_s`, the seconds of the ring one trial replays. A value that fails is refused naming the surface or field, and nothing is written.",
        ),
        "choice_policy_get" => Some(
            "The policy a choice reads: the ceilings, the lease setting and the trial budget. Read it before telling the operator why a choice stopped at a step.",
        ),
        "themes_list" => Some(
            "Each row has these fields:\n- `id`, `name`, `description` and `builtin`;\n- `color_scheme`: `dark` or `light`, `null` for a broken theme;\n- `replaces_builtin`: an operator theme with a built-in's id;\n- `file`: `themes/<id>` for a built-in, the folder's path for an operator theme;\n- `state`, ready or broken, with `reason`: `null` when ready. A broken theme's `reason` names the field, `<field>: <error>`.\n\nA theme is a folder holding `theme.json`, an optional `style.css`, and the fonts and images it names. On the CLI, `zeta themes list`.",
        ),
        "modes_show" => Some(
            "The answer's `row` is the full row:\n\n| Field | What it holds |\n|---|---|\n| `band` | As in `modes_list`. |\n| `decoder` | The decoder graph or program block. An audio program row adds its `demod` and `input.container`. `null` for a row with no decoder of its own, whose handler files' entries decode it. |\n| `decoder.args` | Placeholders: `$port`; `$rate_hz`; `$center_hz`; `$center_khz`, the centre in kHz, an integer when it divides, else up to three decimals; `$fifo`; `$iq_port`, the loopback port the node serves the band's `cu8` iq on, the way `rtl_tcp` does (`input.via: rtl_tcp`); `$packet_port`, the port of a `packets` block's `tcp` output; `$bandwidth_hz`, the job's band width in Hz, a whole number; `$opt.<name>`, the option of that name (`options`, below). |\n| `decoder.options` | The options a `job_start` of the row can set, read as `$opt.<name>`. `{}` for none. |\n| `decoder.output.fields` | Each event field <- the JSON pointer(s) into the program's JSON line it is read from. Unmapped rows emit the line as is. |\n| event schema, `summary` | The `summary` template: `{field:.N}` and `{field:+.N}` format numbers. |\n| `identify` | The identify rule. |\n| catalogue ids | The catalogue entries the row lists. |\n| `subject` | `key`, `name`, `waterfall` (`summary` or `fold`), `columns` (of `field`, `label` and `unit`), `heading`, `label` and `identity`. |\n| `subject.identity` | How a subject matches the licence register: `{field, register, strip}`. The event `field`'s value, after `strip` (`ssid` removes an AX.25 `-N`; `null` for nothing), confirms a kept origin whose `register` field (only `callsign`) equals it. `null` for none. |\n| `subject.merge` | The event fields whose equal values mean the same subject across rows sharing `subject.name`, so the page draws one table. `[]` for none. |\n| `subject.merge_skip` | Field = value pairs naming the subjects that keep a row of their own, such as a VDL2 ground station. `{}` for none. |\n| `subject.station` | `{when, key, addressed}`, below. `null` for no stations. `origin_lookup` reads it. |\n| `position` | The event fields of a fix, added to each event as `position: {lat, lon, alt_m}`. `alt_unit` `ft` converts a feet field. |\n| `derive` | A list of `{when, from, extract, into}`, below. `[]` for none. |\n| `time` | The event field whose ISO 8601 UTC time becomes `t_ns`. |\n\nEach is `null` for none, unless the table says otherwise.\n\nIn `subject.station`, an event matching every `when` pair is a data link's fixed station's own frame. It is named by its `key` field (`null`: the anonymous `*`). Any other event's `addressed` field names the station it is sent to. So it should be a station identity, never a per-aircraft field, since every distinct value becomes a key of the tally.\n\nIn `derive`, the event fields `into` are filled from the text of field `from` by the named extractor. That happens only on events matching every `when` pair. It is skipped whole when any `into` field already holds a value, so a decoder's structured fix always wins. `acars_position` is the one extractor, giving `lat`, `lon` and `alt_ft`.\n\nBeside `row`, the answer has its `state`, `reason`, `file`, `program`, `checked`, `missing`, `voices`, `outputs`, `handlers` and `handler`, each as in `modes_list`. `missing` is the optional programs a ready row runs without, `[]` for none.\n\nAn unknown id is an `unknown` error (`field: \"id\"`), listing the known ids in `known`. Take ids from `modes list`, never invent them.",
        ),
        "modes_reload" => Some(
            "After a program is installed, or a row or a handler file edited, call `modes_reload`, then read `modes_list`. It starts and stops nothing, so a run needs no allowance for it. Report what `states` says moved, with its reason. A `broken` row's line in `report` names the file to fix. On the CLI, `zeta modes reload`, with `--node` for a serving node; a one-shot beside a running `zeta serve` is refused.",
        ),
        "iq_read" => Some(
            "Its recording goes into the burst store, and counts against `--bursts-keep-mb` like any capture. It writes the ring's whole width, whatever the selection's band. So a long span on a wide capture expires the oldest unpinned captures to make room, the operator's included. Read only the span you need.",
        ),
        "classify" => Some(concat!(
            "#### Layer 1\n\nLayer 1 labels the measured band: `wfm`, `fm`, `am`, `ssb`, `fsk`, `psk`, `ook`, `carrier`, `noise` or `unknown`. An `ssb` label's evidence gives the dial frequency. A window whose carrier is off for part of it (a key-up, a key-down, a drop-out) is labelled over the on-time it was measured over.\n\n`features.duty` is the on share, and the evidence ends `over <on> s of <window> s`. The channel noise's share is taken out of the envelope (`<cv> beyond the noise's at <snr> dB`). So a keyed FM over reads `fm` (or `fsk`), and an over in a pause with no modulation `carrier`. A weak or fading one reads `unknown`, and none of them reads `am`.\n\n`features` is layer 1's measurement as fields: `bandwidth_hz`, `center_hz`, `snr_db`, the burst shape and `symbol_rate_baud`. When measured, it also has `power99_hz` (the width holding 99 % of the power), `audio_rms_hz` (the audio's rms deviation) and `ssb: {sideband, dial_hz}`. It is `null` when layer 1 could not measure the band.\n\n#### Layer 2\n\nLayer 2 first sweeps the decoder modes (`modes_list`) as decode-to-identify; the demodulator rows (`role: demodulator`) are never in it. Each ready or unavailable row is scored against the layer-1 measurement:\n- 0.4 for the measured centre within `band.bandwidth_hz` of one of its `band.centers_hz`. For a row that lists no centres, the centre must be inside one of its `band.range_hz` spans. A row with neither always scores it. A row with a `range_hz` is not tried at a centre outside every span and away from its centres.\n- 0.3 for a measured bandwidth within 0.5-1.5 times its `band.bandwidth_hz`;\n- 0.3 for the layer-1 label in its `modulation`;\n- plus its best catalogue score (below).\n\nThe best 5 are considered in score order; ties go by `identify.priority` (highest first), then `family`, then `id`. A graph row with no quick attempt (`m17_decode`) is not considered at all, since only `identify` can try it. A row whose `identify.when_named` is true (`dvbs_ip_decode`) is passed over unless the caller names it. That holds for this sweep, for `identify`'s own choice of rows, and for a `watch` with default modes. A caller names it in a `watch`'s `modes`, a set or plan member, or the `candidates` a watch hands its identify run. A job started by hand is unchanged.\n\nA row that cannot be proved in a trial (`identify.proof: none`, as `apt_decode` says) is passed over always, and naming it changes nothing.\n\n`tried` lists those 5 as `{mode, score, outcome}`. `outcome` is one of these:\n\n| `outcome` | Meaning |\n|---|---|\n| `proved` | Its quick decode passed its CRC/BCH check. |\n| `no_frame` | Tried, nothing decoded. |\n| `skipped_span` | The span is shorter than the row's `identify.min_span_ms`, 1000 ms for the built-in rows. |\n| `skipped_quick` | The row has no quick attempt. A program row such as `adsb_decode` is tried only by identify, never by `classify`: use `adsb_decode`. |\n| `skipped_band` | The selection is narrower than the row's `band.min_hz`, else its `band.bandwidth_hz`: `rds_decode` needs 150000 Hz, `adsb_decode` 2000000. On a whole block the measured occupied band counts, read as 150000 Hz once it reaches 100000. |\n| `unavailable` | Its program is missing. |\n\nA proof adds a layer-2 label named by the row's `label` (`APRS`, `POCSAG`, `ACARS`, `RDS`, `AIS`), at confidence 1.0, with evidence `decode <mode>: ...`. A protocol is labelled only then. A `no_frame` does not prove the protocol absent: perhaps the span held no frame.\n\nLayer 2 also adds up to three signal names from the catalogue, with evidence `catalogue <id>: ...`. Each scores 0.4 for the measured centre lying in one of the signal's frequency ranges, which is required. It adds 0.3 for a matching bandwidth (required for signals wider than 50 kHz), and 0.3 for a matching layer-1 modulation. Layer 3 is an empty slot.\n\n#### The answer\n\nThe result is `{labels, tried, allocations, origins, register, features, choice}`. `origins` is `origin_lookup`'s answer for the band, scored on the measured layer-1 label (`[]` when none). `register` is the register's whole answer for the band (`null` when no provider describes it). `allocations`, `origins` and `register` are read from one register lookup per run.\n\n",
            register_note!(),
            "\n\n#### The choice\n\n`choice` is the one job the band answers: `{job, row, step, settled, evidence, runner_up, could_prove, not_tried, reason, steps_run}`.\n- `job` is `{kind, center_hz, bandwidth_hz, params, attach}`, what to `job_start`: `kind`, and centre and width as given. `params` holds `deviation_hz`, `sideband` and the row's other defaults. `attach` holds the rows to `job_attach` to it once it runs: `[]` but for a proved rider.\n- `row` is the mode row it is of, `step` 1, and `steps_run` `[1]`.\n- `settled` is one of `proved`, `best_guess` or `cannot_tell`.\n\nA row a quick decode proved wins (`settled: proved`), with the row's own width on the measured centre. A proved row that rides with a demodulator (`modes_list`'s `rides`: `rds_decode` with `wfm_demod`) answers that demodulator instead, `settled: proved`. It is sized by the demodulator's width rule on the measured centre, and no narrower than the rider's `min_hz`. `job.attach` is then `[<rider>]`, and `evidence` holds the rider's `decode <rider>: <summary>` line (a station's name). The rider is never its demodulator's runner-up, and stays in `could_prove`. A row that rides a job's packets is no candidate at all: `job_attach` to a job that gives packets proves it.\n\nStart the job, then `job_attach` each `attach` row to it. On a broadcast station, start the answer's `wfm_demod` and attach `rds_decode`, never `rds_decode` alone. Only a proved rider is in `attach`: attach another ready rider to a running demodulator by hand (`job_attach`).\n\nOtherwise the demodulator row whose `modulation` holds the label is the job (`settled: best_guess`). That is `fm_demod` for `fm`, and for an `fsk` no wider than 25000 Hz; or `wfm_demod`, `am_demod` or `ssb_demod`. Each is sized and centred by its `band.width_rule`, and given its `decoder.params` (`modes_show <id>`).\n\nThe emission expected at the measured centre weighs against the label. The register expects one through its `tx` licences whose band holds the centre, by their designator's letter. A plan expects one through a voice channel of an FM plan of the station's region at the centre. An FM plan is one with a `deviation_hz`, and its `no_voice` data channels do not count. A demodulator row that serves an expected emission is a candidate though it does not serve the label, only where it fits the measured width.\n\nWhen no expectation at the centre agrees with the label, the label's term counts at `contradicted` of itself. `contradicted` is in `weights.json`: a factor from 0 to 1, 0.15 embedded, which a file without the key takes. So `am`, `carrier` or `unknown` on a channel licensed or planned as FM answers `fm_demod`. An `am` read on a channel licensed as AM still answers `am_demod`. The evidence then has `register: <designator> expected here (layer 1 read <label>)` or `plan: <id> is an FM plan (layer 1 read <label>)`. The register and a plan only rank: the answer is still `best_guess`, and decoder rows rank as before.\n\nWith no demodulator for the label (`ook`, `psk`, a wider `fsk`), the best ready decoder row that fits is the job. It is still `best_guess`: say it is not proved. Otherwise it cannot tell: `job: null`, and `reason` says why. The reasons are `the band holds noise only`, `no row serves <label>`, `layer 1 did not measure the band`, and `no row the capture holds serves <label>`. The last comes when the rows that would serve it reach past the capture.\n\nThe centre is the measured one (the dial for `ssb_demod`), never a channel raster's. A channel plan of the station's region at the centre gives `fm_demod` its deviation. It also gives the channel's width, when the measured width is under the row's floor and not trusted.\n\n`evidence` holds `<source>: <line>` lines: `layer 1: <label> <width> Hz`, `plan: <id> deviation <d>`, `register: <designator> expected here (layer 1 read <label>)`, `plan: <id> is an FM plan (layer 1 read <label>)`, `decode <row>: <summary>`, and `catalogue: <name>`. A `catalogue:` line is for a catalogue entry the row lists. A catalogue name only ranks: it never proves a row, nor overturns the label.\n\n`could_prove` lists, in score order, the ready decoder rows that could still prove the band: start one, or `identify`, to try. Each fits the label and the measured width, and the capture holds its own trial band (the row's width on the measured centre). The selection need not be as wide as a row's channel. For `unknown` the label is waived. A ready decoder row is listed when its width window holds the occupied width, `power99_hz` or the selection's width. It is tried, but never made the `best_guess` job, so the answer stays `cannot_tell` (or a demodulator by the expected emission) with `could_prove` filled.\n\n`runner_up` (`{job, row, evidence}`, or `null`) is the first of them when it scores within the weights table's margin of the demodulator, else the next demodulator row. `not_tried` lists `{row, reason}`. A fitting row that is not ready is `not tried: <row> is not ready: <reason>`. One whose band the capture does not hold is `not tried: the capture does not hold <row>'s <width> Hz here`.\n\nReport a `best_guess` as what to listen with, never as an identification. `capture_classify` answers `choice: null`.\n\nOn the CLI, `zeta classify` prints a line on stderr before the JSON answer: `choice: <kind> <center> Hz <width> Hz (<settled>, step 1)`, or `choice: cannot tell: <reason>`. A job that attaches riders adds ` + <row>` for each of its `attach` rows: `zeta job attach --kind <row> --job <id>` once the job runs. A second line, `step 2 did not run: <reason>`, comes when the answer holds a step skipped whole.\n\n#### Ring errors\n\nA span older than the source's ring fails `ring`, with `detail.cause` `too_old` and `detail.earliest_ns`, the ring's first retained sample. `source_list` gives its `ring.seconds`. Re-issue on a span at or after it, never guess. A span that crosses a gap in the capture fails `ring` with `detail.cause` `gap`, `detail.gap_start_ns` and `detail.gap_end_ns`: re-issue on one side of it.",
        )),
        _ => None,
    }
}

/// An operation's example value for a top-level field, when the type's first value
/// would be wrong (`passthrough`, the first kind, is not attachable).
fn example_for(op: &str, field: &str) -> Option<Value> {
    match (op, field) {
        ("job_attach", "kind") => Some("transcribe".into()),
        ("plan_start", "plan") => Some("uhf_cb_au".into()),
        ("plan_start", "attach") => Some("transcribe".into()),
        ("set_start" | "set_stop", "set") => Some("airband".into()),
        ("set_start", "radios") => Some(serde_json::json!({"wide": "<id>", "second": "<id>"})),
        // The job form: the band fields stay `null`.
        ("origin_lookup", "job") => Some("<id>".into()),
        ("register_site", "provider") => Some("acma".into()),
        // A ranking set, not cleared.
        ("handler_policy_set", "mode") => Some("adsb_decode".into()),
        ("capture_decode", "kind") => Some("aprs_decode".into()),
        ("handler_policy_set", "order") => Some(serde_json::json!(["dump1090"])),
        _ => None,
    }
}

/// Where an operation's field value comes from, when the type alone does not say.
fn hint(op: &str, field: &str) -> Option<&'static str> {
    if op.starts_with("signature_") && field == "id" {
        return Some("an id from `signature list`");
    }
    match field {
        "dwell_ms" if op == "job_start" => Some("`scan` only, in ms (1-5000)"),
        "average" if op == "job_start" => Some("`scan` only, sweeps averaged (1-64)"),
        "bits" if op == "job_start" => Some(
            "`scan` only, bits per sample: one of `capabilities.depths[].bits` in `source list`",
        ),
        "method" if op == "job_start" => {
            Some("`scan` only, `stepped` or `source`; `null` lets the node choose")
        }
        "bin_hz" if op == "job_start" => Some(
            "`scan` only, the bin width in Hz asked of a source that sweeps for itself (1-1000000)",
        ),
        "dwell_scale" if op == "job_start" => {
            Some("`identify` only: each tried row's dwell times this (1-6); `null` is 1")
        }
        "audio_policy" if op == "job_start" => Some(
            "a mode whose row lists `voices` only: `first_active`, `follow` or `all`; `null` is `first_active`",
        ),
        "speech_level" if op == "job_start" => Some(
            "a mode whose row has vocoder speech only (`modes_list`'s `speech_level` is not `null`): `auto` or `off`; `null` is the row's default",
        ),
        "speech_level" if op == "plan_start" => Some(
            "as on `job_start`, for every channel: `auto` or `off` on a mode with vocoder speech; `null` is the row's default",
        ),
        "handler" if op == "job_start" => Some(
            "a mode row's kind only: a handler id of the mode (`modes list`'s `handlers[].id`); `null` for the handler policy's choice",
        ),
        "choose" if op == "job_start" => Some(
            "`choose` only: `{up_to, surface, start, transient}`; `null` for any other kind, and for a `choose` asking its surface's default",
        ),
        "beside" if op == "job_start" => Some(
            "a running job of a mode row (`job_list`), to start a sibling on its band by another `handler` (required). `kind`, `source`, `center_hz` and `bandwidth_hz` must equal that job's; `null` for an ordinary start",
        ),
        "needs" if op == "job_start" => Some(
            "a mode row's kind only: the stream kinds the job must output, among `event`, `packet`, `audio` and `artefact`. `[]` unless the request asks for packets, audio or artefacts. `[\"packet\"]` for a job to capture. A caller who wants the pictures or files a program row stores asks for `[\"artefact\"]`",
        ),
        "options" if op == "job_start" => Some(
            "a program row's kind only: the row's or chosen handler's `options`, each with its default; `{}` leaves each at its default",
        ),
        "mode" if op == "handler_policy_set" => {
            Some("a mode id from `modes list`; `null` for the node-wide ranking")
        }
        "order" if op == "handler_policy_set" => Some(
            "handler ids of the mode (`modes list`'s `handlers[].id`), first preferred; `[]` clears the ranking",
        ),
        "stream" if op == "job_attach" => Some(
            "a voice of the job, one of its row's `voices` in `modes_list`; `null` for its main audio stream",
        ),
        "capture" if op == "capture_decode" => {
            Some("an id from `capture list`: its whole set is replayed, from the first capture")
        }
        "kind" if op == "capture_decode" => {
            Some("a mode row's id (`modes list`), not a built-in job kind")
        }
        "handler" if op == "capture_decode" => Some(
            "a handler id of the mode (`modes list`'s `handlers[].id`); `null` for the handler policy's choice",
        ),
        "options" if op == "capture_decode" => Some(
            "the row's or chosen handler's `options`, each with its default; the resolved values are part of the replay's identity",
        ),
        "packets" if op == "capture_decode" => Some(
            "`true` writes the handler's packets to a capture file from the recording's first sample (it must output `packet`); `false` for none",
        ),
        "source" => Some("an id from `source list`"),
        "plan" => Some("an id from `channel_plans`"),
        "set" => Some("an id from `set_list`"),
        "radios" => Some("each role of the set (from `set_list`) to an id from `source list`"),
        "members" => Some("member ids of the set (strings), `null` for every member"),
        "sources" => Some("ids from `source list` (strings), `null` for every source"),
        "channels" => {
            Some("channel numbers of the plan (integers), `null` for all (or for `group`'s)")
        }
        "group" if op == "jobs_stop" => Some(
            "a group id of `plan` from `channel_plans`: only its channels' jobs; `null` for the whole plan",
        ),
        "group" => Some(
            "a group id of the plan from `channel_plans` (`lower40_voice`), in place of `channels`; `null` for none",
        ),
        "job" => Some("an id from `job list`"),
        "stream" => Some("an id from `stream list`"),
        "replace" => Some("ids from `job list` (strings), `[]` for none"),
        "widen" => Some(
            "`true` moves a held capture and restarts every job holding the source on it; `false` never retunes a held source",
        ),
        "provider" if op == "register_site" => {
            Some("a register's provider name (`acma` with `--knowledge-acma`)")
        }
        "site_id" if op == "register_site" => {
            Some("an allocation's `site_id` (from `knowledge_lookup` or `origin_lookup`)")
        }
        "region" => Some("free-text region code such as `AU`"),
        "id" => Some("an id from `modes list`"),
        _ => None,
    }
}

/// Unit label of a named integer type, or of a field named for its unit
/// (`_db`: decibels), stated explicitly.
fn unit(name: &str) -> Option<&'static str> {
    match name {
        "Hz" => Some("Hz"),
        "Baud" => Some("baud"),
        "Timestamp" => Some("ns since epoch"),
        n if n.ends_with("_db") => Some("dB"),
        _ => None,
    }
}

/// What a stage param is read for, when the type alone does not say: the `fft`
/// node's look is read by a `scan` job from its stored node and ignored by the stage.
fn param_note(kind: &str, param: &str) -> Option<&'static str> {
    match (kind, param) {
        ("fft", "dwell_ms") => Some("`scan` only, in ms (1-5000)"),
        ("fft", "average") => Some("`scan` only, sweeps averaged (1-64)"),
        ("fft", "bits") => Some("`scan` only, bits per sample, one of the source's depths"),
        ("fft", "method") => {
            Some("`scan` only, `stepped` or `source`; `null` lets the node choose")
        }
        ("fft", "bin_hz") => {
            Some("`scan` only, the bin width asked of a source that sweeps for itself")
        }
        _ => None,
    }
}

/// The `## Mode rows` section: one list item per built-in decoder row that has `notes`, in
/// file order. Named so it does not collide with the field craft's `### Decoding modes`.
/// A note's later paragraphs are indented, so they stay inside the row's item.
fn mode_rows() -> String {
    let mut out = String::from(
        "\n## Mode rows\n\nThe built-in decoder rows with notes (`modes_show` has every row in full; an operator row's notes reach `modes_show` only):\n",
    );
    for (file, text) in zeta_core::modes::ModeRegistry::embedded() {
        let row = zeta_core::modes::parse(text).unwrap_or_else(|e| panic!("{file}: {e}"));
        if let Some(notes) = row.notes {
            let notes = notes.trim().replace("\n\n", "\n\n  ");
            out.push_str(&format!("- `{}`: {notes}\n", row.id.0));
        }
    }
    out
}

/// Render the guide from the node schema (`op`, `result`, `error`, `stages`)
/// and the field-craft text.
pub fn render(schema: &Value, field_craft: &str) -> String {
    let op = &schema["op"];
    let defs = &op["$defs"];
    let mut out = format!("# ZetaSDR agent guide\n\n{INTRO}\n\n## Rules\n\n");
    for r in RULES {
        out.push_str(&format!("- {r}\n"));
    }
    out.push_str(&error_lines(schema));
    out.push_str(&format!("\n## Running the node\n\n{RUNNING}\n"));
    out.push_str("\n## Operations\n");
    for variant in op["oneOf"].as_array().into_iter().flatten() {
        let name = variant["properties"]["op"]["const"].as_str().unwrap_or("?");
        let fields: Vec<(&str, &Value)> = variant["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|f| *f != "op")
            .map(|f| (f, &variant["properties"][f]))
            .collect();
        out.push_str(&format!("\n### {name}\n\n"));
        if let Some(d) = variant["description"].as_str() {
            out.push_str(&format!("{}\n\n", doc_markdown(d)));
        }
        for (f, s) in &fields {
            let h = hint(name, f).map(|h| format!("; {h}")).unwrap_or_default();
            let t = type_of(s, defs);
            // A nullable `Hz` field inlines its type and loses the name: say the unit.
            let u = unit(f)
                .or_else(|| (f.ends_with("_hz") && !t.contains("(Hz)")).then_some("Hz"))
                .map(|u| format!(" ({u})"))
                .unwrap_or_default();
            out.push_str(&format!("- {f}: {t}{u}{h}\n"));
        }
        if !fields.is_empty() {
            out.push('\n');
        }
        let mut json = format!("{{\"op\":\"{name}\"");
        for (f, s) in &fields {
            let ex =
                example_for(name, f).map_or_else(|| example_json(f, s, defs), |v| v.to_string());
            json.push_str(&format!(",\"{f}\":{ex}"));
        }
        json.push('}');
        out.push_str(&format!(
            "JSON: `{json}`\n\nCLI: `{}`\n",
            cli_form(name, &fields, defs)
        ));
        if let Some(n) = note(name) {
            out.push_str(&format!("\n{n}\n"));
        }
    }
    out.push_str("\n## Stage kinds\n\nA graph node's `kind` names one of these. Its `params` must match the listed fields; an optional field can be left out, and then takes its default.\n");
    for st in schema["stages"].as_array().into_iter().flatten() {
        let list = |k: &str| -> String {
            let v: Vec<&str> = st[k]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            v.join(", ")
        };
        let ps = &st["params_schema"];
        out.push_str(&format!(
            "\n### {}\n\n- inputs: {}\n- outputs: {}\n",
            st["kind"].as_str().unwrap_or("?"),
            list("inputs"),
            list("outputs")
        ));
        let kind = st["kind"].as_str().unwrap_or("?");
        let note = |p: &str| {
            param_note(kind, p)
                .map(|n| format!("; {n}"))
                .unwrap_or_default()
        };
        let req = required(ps);
        for p in &req {
            out.push_str(&format!(
                "- params.{p}: {}{}\n",
                type_of(&ps["properties"][p], &ps["$defs"]),
                note(p)
            ));
        }
        // A param with a schema default may be left out (older graphs lack it).
        for (p, s) in ps["properties"].as_object().into_iter().flatten() {
            if let (false, Some(d)) = (req.contains(&p.as_str()), s.get("default")) {
                out.push_str(&format!(
                    "- params.{p}: {} (optional, default {d}){}\n",
                    type_of(s, &ps["$defs"]),
                    note(p)
                ));
            }
        }
    }
    out.push_str(&mode_rows());
    out.push_str("\n## Field craft\n\n");
    out.push_str(field_craft);
    out
}

/// A doc comment's text as Markdown: its wrapped lines joined, its paragraphs, list
/// items (`- ` and `1. `) and table rows kept.
///
/// A line opens a new line of its own when it is a `- ` item or a `|` row. A `1. ` step
/// opens one only at a paragraph's start or right after another item, so a wrapped prose
/// line that happens to begin `2025. ` stays prose; a paragraph that itself began so
/// would read as a step, and no doc does. An indented line is always a continuation,
/// joined onto the line before it.
fn doc_markdown(d: &str) -> String {
    let ordered = |t: &str| {
        t.split_once(". ")
            .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    d.split("\n\n")
        .map(|p| {
            let mut lines: Vec<String> = Vec::new();
            // Whether the last kept line opened as an item or a row.
            let mut after_item = false;
            for l in p.lines() {
                let t = l.trim();
                let continued = l.starts_with(char::is_whitespace);
                let item = !continued
                    && (t.starts_with("- ")
                        || t.starts_with('|')
                        || (ordered(t) && (lines.is_empty() || after_item)));
                match lines.last_mut() {
                    Some(last) if !item => {
                        last.push(' ');
                        last.push_str(t);
                    }
                    _ => {
                        lines.push(t.to_string());
                        after_item = item;
                    }
                }
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The `$defs` entry a `$ref` points at, with its name.
fn resolve<'a>(s: &'a Value, defs: &'a Value) -> (Option<&'a str>, &'a Value) {
    match s["$ref"].as_str().and_then(|r| r.strip_prefix("#/$defs/")) {
        Some(n) => (Some(n), &defs[n]),
        None => (None, s),
    }
}

fn required(def: &Value) -> Vec<&str> {
    def["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn type_of(s: &Value, defs: &Value) -> String {
    let (name, def) = resolve(s, defs);
    // A nullable scalar (`["integer","null"]`) reads as `integer or null`.
    if let Some(a) = def["type"].as_array() {
        let t: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
        return t.join(" or ");
    }
    // `anyOf [T, null]` reads as `T or null`.
    if let Some(any) = def["anyOf"].as_array() {
        let (nulls, rest): (Vec<&Value>, Vec<&Value>) =
            any.iter().partition(|v| v["type"] == "null");
        if nulls.len() == 1 && rest.len() == 1 {
            return format!("{} or null", type_of(rest[0], defs));
        }
    }
    // A documented enum is a `oneOf` of single-value strings.
    if let Some(one) = def["oneOf"].as_array() {
        let vals: Vec<&str> = one.iter().filter_map(|v| v["const"].as_str()).collect();
        if !vals.is_empty() && vals.len() == one.len() {
            return match name {
                Some(n) => format!("string ({n}: {})", vals.join("|")),
                None => format!("string ({})", vals.join("|")),
            };
        }
    }
    let ty = def["type"].as_str().unwrap_or("any");
    match (ty, name) {
        ("integer", Some(n)) => format!("integer ({})", unit(n).unwrap_or(n)),
        ("string", Some(n)) if def["enum"].is_array() => {
            let vals: Vec<&str> = def["enum"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            if n == "JobKind" {
                // The static list holds the built-ins and the embedded rows; a node's
                // own `schema` adds the operator rows it loaded.
                format!(
                    "string ({n}: {}; the built-in kinds and the embedded mode rows, a node's own `schema` adds its operator rows)",
                    vals.join("|")
                )
            } else {
                format!("string ({n}: {})", vals.join("|"))
            }
        }
        ("object", Some(n)) => {
            let parts: Vec<String> = required(def)
                .into_iter()
                .map(|p| {
                    let (_, pd) = resolve(&def["properties"][p], defs);
                    let (item_name, item) = resolve(&pd["items"], defs);
                    if pd["type"] == "object" {
                        let subs = required(pd);
                        let units: Vec<Option<&str>> = subs
                            .iter()
                            .map(|q| resolve(&pd["properties"][*q], defs).0.and_then(unit))
                            .collect();
                        let tail = match units.first() {
                            Some(Some(u)) if units.iter().all(|x| *x == Some(*u)) => {
                                format!(": integer ({u})")
                            }
                            _ => String::new(),
                        };
                        format!("{p}{{{}{tail}}}", subs.join(","))
                    } else if let (Some(n), "object") =
                        (item_name, item["type"].as_str().unwrap_or(""))
                    {
                        format!("{p}[{n}: {}]", required(item).join(", "))
                    } else {
                        p.to_string()
                    }
                })
                .collect();
            format!("object ({n}: {})", parts.join(", "))
        }
        _ => ty.to_string(),
    }
}

fn example(field: &str, s: &Value, defs: &Value) -> Value {
    let (name, def) = resolve(s, defs);
    // `anyOf [T, null]`: the example is T's; `choice_policy_set` takes one of its two
    // fields, so the example names `lease` and leaves `policy` null.
    if let Some(any) = def["anyOf"].as_array() {
        if field == "policy" {
            return Value::Null;
        }
        if field == "lease" {
            return "widen".into();
        }
        if let Some(inner) = any.iter().find(|v| v["type"] != "null") {
            return example(field, inner, defs);
        }
    }
    match def["type"].as_str() {
        _ if name == Some("NodeId") => "<node-id>".into(),
        Some("integer") => match (field, name) {
            ("bandwidth_hz", _) => 12500.into(),
            (_, Some("Hz")) => 144800000u64.into(),
            ("start_ns", _) => 1760000000000000000u64.into(),
            ("end_ns", _) => 1760000001000000000u64.into(),
            ("max_frames", _) => 1.into(),
            ("timeout_ms", _) => 5000.into(),
            _ => 0.into(),
        },
        Some("string") => match def["enum"].as_array().and_then(|a| a.first()) {
            Some(first) => first.clone(),
            None if field == "region" => "AU".into(),
            None if field == "kind" => "passthrough".into(),
            None => "<id>".into(),
        },
        Some("object") => {
            let mut m = serde_json::Map::new();
            for p in required(def) {
                m.insert(p.into(), example(p, &def["properties"][p], defs));
            }
            Value::Object(m)
        }
        Some("array") if field == "nodes" => Value::Array(vec![example("node", &s["items"], defs)]),
        Some("array") => Value::Array(vec![]),
        Some("boolean") => false.into(),
        _ if field == "params" => serde_json::json!({"kind": "iq"}),
        _ => Value::Null,
    }
}

/// Example value as JSON text, object keys in schema (required) order.
fn example_json(field: &str, s: &Value, defs: &Value) -> String {
    let (_, def) = resolve(s, defs);
    if def["type"] != "object" {
        return example(field, s, defs).to_string();
    }
    let parts: Vec<String> = required(def)
        .into_iter()
        .map(|p| format!("\"{p}\":{}", example_json(p, &def["properties"][p], defs)))
        .collect();
    format!("{{{}}}", parts.join(","))
}

/// Flag name and shell-ready value for each leaf the CLI takes.
fn cli_flags(field: &str, s: &Value, defs: &Value, out: &mut Vec<(String, String)>) {
    let (name, def) = resolve(s, defs);
    match (field, name) {
        ("selection", _) | ("span", _) => {
            for p in required(def) {
                if p == "span" {
                    cli_flags(p, &def["properties"][p], defs, out);
                } else {
                    out.push((p.replace('_', "-"), value(p, &def["properties"][p], defs)));
                }
            }
        }
        ("graph", _) => out.push(("file".into(), "graph.json".into())),
        _ => out.push((field.replace('_', "-"), value(field, s, defs))),
    }
}

fn value(field: &str, s: &Value, defs: &Value) -> String {
    match example(field, s, defs) {
        Value::String(t) => t,
        v => v.to_string(),
    }
}

fn cli_form(op: &str, fields: &[(&str, &Value)], defs: &Value) -> String {
    // The CLI names this one for what it sets; `--auto` stands for `null`.
    if op == "source_set_gain" {
        return "zeta source gain --source <id> --db 40".into();
    }
    if op == "source_set_input" {
        return "zeta source input --source <id> --channel 1 --antenna RX2".into();
    }
    if op == "source_fit" {
        return "zeta source fit --source <id>".into();
    }
    if op == "source_set_capture" {
        return "zeta source capture --source <id> --policy fit".into();
    }
    if op == "channel_plans" {
        return "zeta plans [--plan ID]".into();
    }
    if op == "modes_list" {
        return "zeta modes list [--family F] [--state S] [--role decoder|demodulator]".into();
    }
    if op == "modes_show" {
        return "zeta modes show <id>".into();
    }
    if op == "handler_policy_set" {
        return "zeta handlers policy set --mode adsb_decode dump1090 [HANDLER]... (no --mode: the node-wide ranking; no handlers: clears it)".into();
    }
    if op == "handler_policy_get" {
        return "zeta handlers policy get".into();
    }
    if op == "choice_policy_set" {
        return "zeta choice policy set --lease share|widen (the lease alone), or --file policy.json (the whole policy)".into();
    }
    if op == "choice_policy_get" {
        return "zeta choice policy get".into();
    }
    if op == "set_list" {
        return "zeta sets".into();
    }
    if op == "host" {
        return "zeta host [--probe]".into();
    }
    if op == "set_start" {
        return "zeta set start --set airband [--radio wide=<id>,second=<id>] [--members acars,adsb] [--replace ID,ID] [--prefer ID,ID] (no --radio: every role null, the node picks, trying --prefer first)".into();
    }
    if op == "jobs_stop" {
        return "zeta jobs stop [--source ID] [--kind KIND] [--plan ID [--group ID]]".into();
    }
    if op == "capture_list" {
        return "zeta capture list [--center-hz C --bandwidth-hz B]".into();
    }
    if op == "signature_list" {
        return "zeta signature list [--state S]".into();
    }
    if op == "signature_propose" {
        return "zeta signature propose --capture <id> [--name NAME] [--framing-file FILE]".into();
    }
    if op == "signature_accept" {
        return "zeta signature accept --id <id> [--name NAME]".into();
    }
    if op == "station_set" {
        return "zeta station set --lat -27.38 --lon 153.12 --alt-m 4 [--region AU] [--antenna KIND=MIN_HZ-MAX_HZ[,height_m=N,azimuth_deg=N,elevation_deg=N]]...".into();
    }
    if op == "bits_start" {
        return "zeta bits start --capture <id> [--modulation fsk|psk|ook] [--symbol-rate-baud N] [--order N] [--then-tail MAX_FRAMES,TIMEOUT_MS] [--keep]".into();
    }
    if op == "capture_decode" {
        return "zeta capture decode --capture <id> --kind aprs_decode [--handler ID] [--option NAME=VALUE]... [--packets]"
            .into();
    }
    if op == "origin_lookup" {
        return "zeta origin lookup --job ID | --source S --center-hz N --bandwidth-hz N [--modulation fm,fsk]".into();
    }
    if op == "register_site" {
        return "zeta register site <provider> <site_id>".into();
    }
    if op == "plan_start" {
        return "zeta plan start --plan uhf_cb_au --kind fm_demod --source <id> [--channels 1,2,5-8 | --group lower40_voice] [--attach transcribe] [--language de] [--replace ID,ID]".into();
    }
    let mut line = String::from("zeta ");
    line.push_str(&match op.split_once('_') {
        Some((g, v)) => format!("{g} {v}"),
        None => op.to_string(),
    });
    let mut flags = vec![];
    for (f, s) in fields {
        // A nullable field is an optional flag; the example omits it.
        if s["type"]
            .as_array()
            .is_some_and(|a| a.contains(&"null".into()))
        {
            continue;
        }
        // A boolean is a switch (`--elastic`); the example's `false` omits it.
        if s["type"] == "boolean" {
            continue;
        }
        // A list flag (`--replace ID[,ID]`); the example's empty list omits it.
        if s["type"] == "array" {
            continue;
        }
        match example_for(op, f) {
            Some(Value::String(v)) => flags.push((f.replace('_', "-"), v)),
            _ => cli_flags(f, s, defs, &mut flags),
        }
    }
    for (flag, v) in flags {
        line.push_str(&format!(" --{flag} {v}"));
    }
    line
}

/// The full OPERATING.md text for this build.
pub fn rendering() -> String {
    let mut schema = zeta_core::ops::schema();
    schema["stages"] = crate::node_setup::registry(None, &Default::default(), None).describe();
    render(&schema, FIELD_CRAFT)
}

/// The Claude Code skill: front matter naming when to use it, then the full guide.
pub fn render_skill(md: &str) -> String {
    format!(
        "---\nname: zetasdr\ndescription: Use when driving a ZetaSDR node (sources, jobs, IQ captures, classification, knowledge lookup) through the zeta CLI or the zeta-mcp tools.\n---\n\n{md}"
    )
}

/// A table cell: one line, its pipes escaped.
fn cell(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "\\|")
}

/// `` `a`, `b` or `c` ``.
fn alternatives(programs: &[String]) -> String {
    let p: Vec<String> = programs.iter().map(|p| format!("`{p}`")).collect();
    match p.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => p.join(""),
    }
}

/// A bandwidth for people: `12.5 kHz`, `2.4 MHz`, `500 Hz`.
fn hz_text(hz: u64) -> String {
    match hz {
        1_000_000.. => format!("{} MHz", hz as f64 / 1e6),
        1_000.. => format!("{} kHz", hz as f64 / 1e3),
        _ => format!("{hz} Hz"),
    }
}

/// The "How to get it" cell: the install command a host-independent hint gives, then the URL.
fn install_cell(install: &zeta_core::modes::Install) -> String {
    let url = format!("<{}>", install.url);
    match install.hint_for(&[]) {
        Some(hint) => format!("`{hint}`, {url}"),
        None => url,
    }
}

/// The mode catalogue, `docs/reference/modes.md`: every embedded mode row in id order,
/// with its bandwidth, each handler (the row's own, then each embedded handler file's)
/// and the program each needs, and the row's notes. The rows are loaded without probing
/// and no handler's state is written: a checked-in page must not depend on the host.
pub fn render_modes() -> String {
    use zeta_core::modes::{Decoder, ModeRegistry};
    let stages = crate::node_setup::registry(None, &Default::default(), None);
    let reg = ModeRegistry::load_with(&stages, None, None);
    let mut out = String::from(
        "<!-- generated by zeta operating-guide --page modes; do not edit -->\n\n\
         # Decoder modes\n\n\
         This page lists every decoder mode built into ZetaSDR: what it decodes, its \
         bandwidth, its handlers and the program each handler needs.\n\n\
         Each [mode row](glossary.md#mode-row) comes from `modes/*.json`. Each extra \
         [handler](glossary.md#handler) comes from a [handler file](glossary.md#handler-file) \
         in `handlers/`. A node also loads the operator's mode rows (`--modes-dir`) and \
         handler files (`--handlers-dir`), which this page does not list.\n\n\
         The handler `builtin` runs as stages inside the node. Every other handler runs an \
         external program, which the host must have. An optional program adds a \
         feature; the handler runs without it. A start can name a handler in its \
         `handler` field.\n\n## Modes\n",
    );
    for m in reg.all() {
        let row = &m.row;
        out.push_str(&format!(
            "\n### {}\n\n{}. Bandwidth: {}.",
            row.id.0,
            row.name,
            hz_text(row.band.bandwidth_hz)
        ));
        if !m.has_decoder() {
            out.push_str(
                " The mode row has no decoder of its own: a handler file's handler runs it.",
            );
        }
        out.push_str(
            "\n\n| Handler | Runs as | Program it needs | How to get it |\n|---|---|---|---|\n",
        );
        for h in m.listed_handlers() {
            let label = match h.name.as_str() {
                n if n == h.id || n == "built-in" => format!("`{}`", h.id),
                n => format!("`{}` ({})", h.id, cell(n)),
            };
            let runs = if h.in_process {
                "stages inside the node"
            } else {
                "an external program"
            };
            // The programs: the row's own decoder's blocks, or the handler file's.
            let mut needs: Vec<(String, String)> = Vec::new();
            if h.id == m.own_handler() {
                let version = match &row.decoder {
                    Some(Decoder::Program(p)) => p.version.as_ref().map(|v| v.min.clone()),
                    _ => None,
                };
                for b in row.handler_blocks() {
                    let mut p = alternatives(b.programs);
                    if let Some(min) = &version {
                        p.push_str(&format!(" {min} or later"));
                    }
                    if b.optional {
                        p.push_str(", optional");
                    }
                    needs.push((p, install_cell(b.install)));
                }
            } else if let Some(f) = reg
                .handler_files()
                .iter()
                .filter(|f| f.id == h.id)
                .find_map(|f| f.handler.as_ref())
            {
                let mut p = alternatives(&f.programs);
                // The entry's own least version, when it names one above the file's.
                let version = match f.modes.get(&row.id.0) {
                    Some(e) => e.version(f),
                    None => f.version.clone(),
                };
                if let Some(v) = &version {
                    p.push_str(&format!(" {} or later", v.min));
                }
                needs.push((p, install_cell(&f.install)));
            }
            if needs.is_empty() {
                needs.push(("none".into(), String::new()));
            }
            for (p, get) in needs {
                let get = if get.is_empty() {
                    get
                } else {
                    format!(" {get}")
                };
                out.push_str(&format!("| {label} | {runs} | {p} |{get} |\n"));
            }
        }
        if let Some(notes) = &row.notes {
            out.push_str(&format!("\n{}\n", notes.trim()));
        }
    }
    out.push_str(
        "\n## What a given node can run\n\n\
         A handler that needs a program runs only on a host that has it. To see what a given node can \
         run now, ask it with `modes_list` (`zeta modes list`). `modes_show` (`zeta modes \
         show <id>`) gives one mode row in full.\n",
    );
    out
}

/// The schema type of an error field, for people: a list reads `list of <item>`, a
/// tagged object (`RingError`) reads `object`.
fn error_field_type(s: &Value, defs: &Value) -> String {
    let (_, def) = resolve(s, defs);
    if def["type"] == "array" {
        return format!("list of {}", error_field_type(&def["items"], defs));
    }
    if causes(s, defs).is_some() {
        return "object".into();
    }
    type_of(s, defs)
}

/// The variants of a field whose type is tagged by `cause` (`RingError`, `GraphError`):
/// each one's `cause`, its other fields and its description.
fn causes<'a>(s: &'a Value, defs: &'a Value) -> Option<Vec<(&'a str, Vec<&'a str>, String)>> {
    let (_, def) = resolve(s, defs);
    let one = def["oneOf"].as_array()?;
    one.iter()
        .map(|v| {
            let cause = v["properties"]["cause"]["const"].as_str()?;
            let fields = required(v).into_iter().filter(|f| *f != "cause").collect();
            let d = v["description"].as_str().unwrap_or("");
            Some((cause, fields, cell(d)))
        })
        .collect()
}

/// One error variant of `schema["error"]`: its tag, its description's paragraphs (each on
/// one line), and of those the "What to do:" ones with the label taken off.
fn error_text(v: &Value) -> (&str, Vec<String>, Vec<String>) {
    let tag = v["properties"]["error"]["const"].as_str().unwrap_or("?");
    let paras = v["description"]
        .as_str()
        .unwrap_or("")
        .split("\n\n")
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|p| !p.is_empty());
    let (todo, meaning): (Vec<String>, Vec<String>) =
        paras.partition(|p| p.starts_with("What to do:"));
    let todo = todo
        .iter()
        .map(|p| p.trim_start_matches("What to do:").trim_start().to_string())
        .collect();
    (tag, meaning, todo)
}

/// The first sentence of `p`: up to a period outside backticks that a space and then a
/// capital or a backtick follow, and that does not end an abbreviation such as "e.g.".
fn first_sentence(p: &str) -> &str {
    const ABBREVIATIONS: [&str; 4] = ["e.g", "i.e", "etc", "vs"];
    let mut in_code = false;
    for (i, c) in p.char_indices() {
        match c {
            '`' => in_code = !in_code,
            '.' if !in_code => {
                let mut next = p[i + 1..].chars();
                let starts = next.next() == Some(' ')
                    && next.next().is_some_and(|n| n.is_uppercase() || n == '`');
                let word = p[..i].rsplit(' ').next().unwrap_or("");
                if starts && !ABBREVIATIONS.contains(&word.to_lowercase().as_str()) {
                    return &p[..=i];
                }
            }
            _ => {}
        }
    }
    p
}

/// The guide's `## Errors` section: per error tag, the first sentence of its description
/// and what to do, the same text `docs/reference/errors.md` gives in full.
fn error_lines(schema: &Value) -> String {
    let mut out = format!("\n## Errors\n\n{ERRORS_LEAD}\n\n");
    for v in schema["error"]["oneOf"].as_array().into_iter().flatten() {
        let (tag, meaning, todo) = error_text(v);
        let first = meaning.first().map_or("", |p| first_sentence(p));
        let mut line = format!("- `{tag}`: {first}");
        for p in &todo {
            let mut chars = p.chars();
            let upper = chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect::<String>())
                .unwrap_or_default();
            line.push_str(&format!(" {upper}"));
        }
        out.push_str(&format!("{line}\n"));
    }
    out
}

/// The error index, `docs/reference/errors.md`, from `schema["error"]`: per variant its
/// tag, its description, a table of its fields, the causes of a `detail`, and the
/// description's "What to do:" paragraph.
pub fn render_errors(schema: &Value) -> String {
    let error = &schema["error"];
    let defs = &error["$defs"];
    let mut out = String::from(
        "<!-- generated by zeta operating-guide --page errors; do not edit -->\n\n\
         # Errors\n\n\
         This page lists the errors that an operation can return, what each means and what \
         to do.\n\n\
         A failed operation answers with one error object. Its `error` field holds one of \
         the names below, and the other fields depend on that name. The `schema` operation \
         gives the same list as JSON Schema.\n\n## Errors by name\n",
    );
    for v in error["oneOf"].as_array().into_iter().flatten() {
        let (tag, meaning, todo) = error_text(v);
        out.push_str(&format!("\n### {tag}\n\n"));
        for p in meaning {
            out.push_str(&format!("{p}\n\n"));
        }
        out.push_str("| Field | Type | Meaning |\n|---|---|---|\n");
        let mut tagged = Vec::new();
        for f in required(v).into_iter().filter(|f| *f != "error") {
            let s = &v["properties"][f];
            let d = s["description"].as_str().unwrap_or("");
            out.push_str(&format!(
                "| `{f}` | {} | {} |\n",
                cell(&error_field_type(s, defs)),
                cell(d)
            ));
            if let Some(c) = causes(s, defs) {
                tagged.push((f, c));
            }
        }
        for (f, causes) in tagged {
            out.push_str(&format!(
                "\n`{f}.cause` is one of these:\n\n| Cause | Fields | Meaning |\n|---|---|---|\n"
            ));
            for (cause, fields, d) in causes {
                let fields: Vec<String> = fields.iter().map(|f| format!("`{f}`")).collect();
                let fields = if fields.is_empty() {
                    "none".into()
                } else {
                    fields.join(", ")
                };
                out.push_str(&format!("| `{cause}` | {fields} | {d} |\n"));
            }
        }
        for rest in todo {
            out.push_str(&format!("\n**What to do:** {rest}\n"));
        }
    }
    out
}

/// What `run` prints or checks: the text, the committed file, its name and the command
/// that regenerates it.
fn target(
    skill: bool,
    page: Option<GuidePage>,
) -> (String, &'static str, &'static str, &'static str) {
    match page {
        Some(GuidePage::Modes) => (
            render_modes(),
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/reference/modes.md"),
            "docs/reference/modes.md",
            "zeta operating-guide --page modes > docs/reference/modes.md",
        ),
        Some(GuidePage::Errors) => (
            render_errors(&zeta_core::ops::schema()),
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../docs/reference/errors.md"
            ),
            "docs/reference/errors.md",
            "zeta operating-guide --page errors > docs/reference/errors.md",
        ),
        None if skill => (
            render_skill(&rendering()),
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../skills/zetasdr/SKILL.md"),
            "skills/zetasdr/SKILL.md",
            "zeta operating-guide --skill > skills/zetasdr/SKILL.md",
        ),
        None => (
            rendering(),
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../OPERATING.md"),
            "OPERATING.md",
            "zeta operating-guide > OPERATING.md",
        ),
    }
}

/// Print the rendering, or with `check` compare it to the committed file
/// (`OPERATING.md`; `skills/zetasdr/SKILL.md` with `skill`; the reference page with
/// `page`), or to `file` when given.
pub fn run(check: bool, skill: bool, page: Option<GuidePage>, file: Option<&Path>) -> ExitCode {
    let (text, committed, name, regen) = target(skill, page);
    if !check {
        print!("{text}");
        return ExitCode::SUCCESS;
    }
    // With `file`, the hint regenerates that file, not the committed one.
    let (path, name, regen) = match file {
        Some(f) => {
            let command = regen.split(" > ").next().unwrap_or(regen);
            (
                f,
                f.display().to_string(),
                format!("{command} > {}", f.display()),
            )
        }
        None => (Path::new(committed), name.to_string(), regen.to_string()),
    };
    match std::fs::read_to_string(path) {
        Ok(on_disk) if on_disk == text => ExitCode::SUCCESS,
        Ok(on_disk) => {
            let line = text.lines().zip(on_disk.lines()).position(|(a, b)| a != b);
            let at = line.unwrap_or_else(|| text.lines().count().min(on_disk.lines().count())) + 1;
            eprintln!(
                "zeta: {name} differs from the rendering (first difference at line {at}); regenerate with `{regen}`"
            );
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("zeta: reading {}: {e}", path.display());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{doc_markdown, first_sentence};

    #[test]
    fn doc_markdown_keeps_paragraphs_items_and_rows() {
        // Wrapped prose is joined, and a paragraph break is kept.
        assert_eq!(
            doc_markdown("One line\nwrapped on.\n\nA second paragraph."),
            "One line wrapped on.\n\nA second paragraph."
        );
        // `- ` and `1. ` items are kept, each indented continuation joined onto its item.
        assert_eq!(
            doc_markdown(
                "Do these:\n- first, which\n  wraps;\n- second.\n\n1. Start it\n   there.\n2. Read it."
            ),
            "Do these:\n- first, which wraps;\n- second.\n\n1. Start it there.\n2. Read it."
        );
        // `|` rows are kept, one per line.
        assert_eq!(
            doc_markdown("A table:\n\n| a | b |\n|---|---|\n| 1 | 2 |"),
            "A table:\n\n| a | b |\n|---|---|\n| 1 | 2 |"
        );
        // A wrapped prose line that begins with a number and a stop stays prose.
        assert_eq!(
            doc_markdown("The register was synced in\n2025. x is the rest."),
            "The register was synced in 2025. x is the rest."
        );
        // A step after a list item is an item; an indented `- ` line is a continuation.
        assert_eq!(doc_markdown("- a\n2. b\nc\n  - d"), "- a\n2. b c - d");
    }

    #[test]
    fn first_sentence_skips_abbreviations_and_code() {
        assert_eq!(first_sentence("One. Two."), "One.");
        assert_eq!(
            first_sentence("A name, e.g. Kiwi, is unknown. Read `known`."),
            "A name, e.g. Kiwi, is unknown."
        );
        assert_eq!(
            first_sentence("The field `a. B` is bad. Fix it."),
            "The field `a. B` is bad."
        );
        assert_eq!(
            first_sentence("Ends at 1.5 s. `field` names it."),
            "Ends at 1.5 s."
        );
        assert_eq!(first_sentence("No break here"), "No break here");
    }
}
