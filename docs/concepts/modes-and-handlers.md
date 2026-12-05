# Modes and handlers

A decoder mode is defined by a row of data, not code, that says how to decode one kind of signal, such as pagers. A handler is a program that decodes a mode; a mode can have several, and the node picks one for each job.

![How a handler is chosen: a start of a mode lists the mode's handlers, passes over each one that is not ready or lacks an output the start needs, ranks the rest by the policy and runs the first. A named handler and Send to skip the ranking.](../diagrams/handler-choice.svg)

## A mode is defined by a row of data

A decoder is a data row, not code. The built-in rows live in `modes/*.json` (embedded in the binary); your own go in `--modes-dir PATH` (default `$XDG_CONFIG_HOME/zetasdr/modes`, else `~/.config/zetasdr/modes`), and a row with a built-in `id` replaces it. A row that does not parse or validate is listed `broken` (with its `file` and the offending field) and logged at startup as `zeta: mode <id> (<file>): <field>: <error>`; it never stops the node.

```bash
zeta modes list [--family F] [--state ready|broken|unavailable]   # every row, with its state
zeta modes show pocsag_decode                                      # one row in full
zeta modes check [ID] [--strict]                                   # run each row's test on a synthesised capture
zeta job start --kind <mode id> --source S --center-hz C --bandwidth-hz B
```

`job start --kind` takes any ready row's id. `zeta modes check` prints `<id>: ok`, `fail: <reason>` or `skipped: <reason>` per row (`--strict` fails a skip), is local only and is refused while `zeta serve` owns the state directory. [Field craft: Decoding modes](../agents/field-craft.md#decoding-modes) has the details and a worked operator row.

Every decoded event carries `protocol`, `t_ns` and a one-line `summary` (the page shows it). [Watches and identify](watch-and-identify.md) explains how `classify` and `identify` try the rows to name a signal.

A row's `test.expect` accepts `{near, within}` tolerances for numbers; a graph row can name `handlers` (external programs the graph needs, probed like a program row's, so the row is `unavailable` when one is missing); a row's `outputs` says whether it produces `audio` (the page offers play and Transcribe on such a job); and a row can carry `access: "restricted"`, today on the POCSAG and FLEX rows, which marks the events for a later access control and changes nothing now. Pager text is decoded and stored unfiltered; whether you can lawfully receive it depends on your local law (see the README's Legal section). The rendered row notes are in OPERATING.md under `## Mode rows`.

## Programs a row needs

A program row (`adsb_decode` runs dump1090) is `unavailable` when its program is missing; the startup handler report says so, `zeta: handlers: dump1090: missing (apt install dump1090-fa; <url>) — modes: adsb_decode`, and install it with the command shown (one command and one URL: a row's `install` map holds the package names `debian`, `fedora`, `brew`, `snap` and `flatpak` and the `url` (an AppImage is named by the `url`), and the command is that of the first of `apt`, `dnf`, `brew`, `snap` and `flatpak` that is on this host's `PATH` and has an entry, else the first entry the row has; a `script` comes first of all; zeta never fetches or builds programs; `ZETA_HANDLER_<PROGRAM>` names one outside `PATH`).

A program row can also take demodulated audio instead of IQ (`decoder.demod`, `input.container` `raw` or `wav`), as the radiosonde rows do. A program row that reads IQ through a fifo makes a private directory for each run, under the node's run directory. [The state directory](../reference/state-directory.md#the-run-directory) gives its rules and the `--run-dir` flag.

## Handlers

A mode can be decoded by more than its row's own decoder. A handler file (`handlers/*.json`,
embedded in the binary, and your own from `--handlers-dir PATH`, default
`$XDG_CONFIG_HOME/zetasdr/handlers`) adds an external program to each mode it lists, with the
program's output mapped onto the row's events; [handlers/README.md](../../handlers/README.md) is
the file format. A broken file or entry is reported at startup and never stops the node.

```bash
zeta handlers list                                   # each mode's handlers, one line each
zeta handlers policy get                             # the rankings that pick a mode's handler
zeta handlers policy set --mode adsb_decode dump1090 # rank one mode's handlers (no --mode: every mode)
zeta job start --kind adsb_decode --handler <id> ... # name a handler for one job
zeta modes check <id> --handler <handler>            # check one handler against the row's test
```

The row's own handler is `builtin` for a graph or frame row, and its program's name for a
program row (`dump1090` for `adsb_decode`). A mode is `ready` while any of its handlers is
ready, except that a `broken` row stays `broken`.

Eleven rows have no decoder of their own and run only through a handler, `onair-rx` (a wrapper
around OnAir the operator installs): `zigbee_decode`, `thread_decode`, `wisun_decode`,
`ble_decode`, `lorawan_decode`, `zwave_decode`, `wifi_decode`, `tetra_decode`, `gsmr_decode`,
`lte_decode` and `dvbs_ip_decode`. Such a row is `ready` while a handler for it is, and
`unavailable` otherwise with the reason `no decoder of its own, and no handler for it is ready`.
Each gives events and packets for Wireshark.

## How a handler is chosen

A `job start` that names no handler asks the handler policy. The policy passes over each
handler that is not ready, with its reason. It also passes over each handler without an output
that the start lists in `needs`. `needs` takes `event`, `packet` and `audio`; `["packet"]` asks
for a job whose packets you can capture.

The policy ranks the handlers that are left, in this order:

1. the operator's ranking for the mode;
2. the node-wide ranking;
3. an in-process handler before a program;
4. the list order, with the row's own handler first.

The node-wide ranking counts only for a handler that gives every output the row's own handler
gives. So the node-wide ranking cannot put an events-only handler in front of every voice job.
The mode's own ranking can. The policy
is kept across restarts. `zeta modes list` shows the handler a start with nothing named runs
now.

When no handler is left, the start fails with `no_handler`, naming each handler and why it was
passed over. A start that names a handler (`--handler <id>`) skips the ranking, and is refused
when that handler is not ready or lacks an output in `needs`.

Send to starts a second handler beside a running decoder: `job start` with `beside` names the
running job and the other handler. The second job takes the same band, tunes nothing, and
shares a `group` with the first. [Compare two decoders](../how-to/compare-two-decoders.md) and
[Run a second decoder beside a job](../how-to/run-a-second-decoder.md) give the steps.

## Choosing the job

`zeta classify` also answers `choice`: the job to start for the selection, its evidence and a
runner-up. `zeta job start --kind choose` goes further by itself. It climbs the proof ladder
(classify, then a trial of the decoders that could prove the signal, then more of the capture)
and ends with a verdict. The choice policy bounds how far a `choose` goes for each surface (the
page's menu, a watch, the agent, a client) and whether its last step can widen a held capture:

```bash
zeta choice policy get
zeta choice policy set --lease share|widen     # the lease setting alone
zeta choice policy set --file policy.json      # the whole policy
```

## Notes on some modes

The [modes reference](../reference/modes.md) lists every mode, its bandwidth and its handlers.
These notes add what some families need or give.

### Analog video

`video_decode` (family `tv`) decodes analog video (wide FM, composite sync) into a live picture: the page shows a thumbnail in the job's tag and a Video tab with the full view (`view set video smooth|sharp`), and `zeta stream save --stream ID --path still.png --node URL` saves the next frame to arrive as a PNG. A digital video link never locks and is reported not yet decodable.

### DVB-T

`dvbt_decode` (family `tv`) reads the signalling of a DVB-T multiplex through the external `dvbt-rx` (a separate GPL program the operator builds, a small wrapper around SDRangel's `modemdvb`): the channel width it locked at, 2K or 8K carriers, guard interval, constellation, code rate and the cell id when one is sent. It does not decode pictures, sound or service names yet.

### Digital voice

`p25_decode` (P25 phase 1) and `dmr_decode` (DMR, both time slots of a repeater, or a handheld) are in-crate stages on any 12.5 kHz channel: two events per call (who is calling whom, the network code, encryption) and the speech as ordinary job audio. The speech needs `zeta-mbe`, a vocoder the operator builds with `tools/install-vocoders.sh` ([Build the vocoder](../how-to/build-the-vocoder.md)); without it the rows still run and every call is reported with `silent: no_vocoder`. Encrypted calls are reported and never decoded. A DMR job has a stream per slot beside its main stream: `--audio-policy first_active|follow|all` says what the main stream carries (a set's `job_start` member takes `"audio_policy"` too), `job attach --stream slot1|slot2` transcribes one slot, and the page's stream picker plays either. [Field craft: Decoding digital voice](../agents/field-craft.md#decoding-digital-voice) has the details.

`m17_decode` (4FSK 4800 baud from IQ: link setup frame and LICH, two events per stream, and Codec 2 speech decoded by the external `c2dec` as ordinary job audio, so it plays on the page and `job attach transcribe` works on it; an encrypted stream is never fed to the vocoder; without `c2dec` the row still runs and reports every stream with no audio, as the P25 and DMR rows do without `zeta-mbe`) is an in-crate stage.

### Radiosondes

The radiosonde rows `rs41_decode`, `dfm_decode` and `m20_decode` run the rs1729 decoders (package `sonde-decoders`). They read an NBFM channel anywhere in 400.05-406 MHz, and their events carry a `position`. `dfm_decode` and `m20_decode` have synthesised captures (the DFM test is not set yet, see `TODO.md`). A `zeta job start --kind watch` on 400-406 MHz keeps a decoder on each new sonde. [Watches and identify](watch-and-identify.md) explains the watch. [Field craft: Watching a band for sondes](../agents/field-craft.md#watching-a-band-for-sondes) walks through it. A `sink_sondehub` stage, added by the watch's `sondehub` param (a callsign and your position) or by `graph put`, posts sonde telemetry to SondeHub in batches; nothing is uploaded otherwise.

### Vessels, pagers and APRS

`ais_decode` (161.975 and 162.025 MHz, GMSK 9600) is an in-crate stage, with vessels as subjects with positions on the map; `plan_start` with `ais_vhf` starts both channels. `flex_decode` (FLEX 1600 bps pagers) runs `multimon-ng` as a handler. APRS carries a `position` (uncompressed, compressed and Mic-E) with its callsign as the subject, so stations get markers and tracks. `zeta modes check --strict flex_decode m17_decode` needs `multimon-ng` and `codec2` installed (CI installs both).

### Aircraft data links

`vdl2_decode` (VDL Mode 2, 25 kHz channels at 136.725-136.975 MHz) runs dumpvdl2 and
`hfdl_decode` (HFDL, a 6 kHz band at a listed HF dial frequency, usually through a KiwiSDR) runs
dumphfdl, both as program rows beside the in-process `acars_decode`. Rows that declare
`subject.merge` share one aircraft table on the page, with a `Via` column naming the links an
aircraft was heard on. "Decoding pagers, aircraft and FM data" in [OPERATING.md](../../OPERATING.md) has
the channels, the order to start them in on one radio and what each event carries.

### Positions on the map

The web page has a Map tab beside the radios (`view set main map|rf`, `view set map on|off` the alias; `view set home LAT,LON` for distance and bearing; `view set dock right` moves the selected pane beside it) for events with a position, a marker and track per subject for a row that names one and per job otherwise: Leaflet 1.9.4 is vendored, and tiles are fetched only when the browser is online (`view set map_tiles` picks among OpenStreetMap, OpenStreetMap dark, OpenTopoMap, Esri street map and Esri imagery, all keyless, and the map says so when its tiles do not load). Lit register sites share the map: brightness is score times freshness, a dashed ring disagrees with the measured modulation, a confirmed site has its own ring; each is consistent with the signal, not an identification. The Subjects tab (`view set subjects auto|on|off`) lists a row's subjects, one line per aircraft or sonde; a click there selects the marker and the reverse. Subjects live on the page, so a refresh refills from live traffic. [The web page](../reference/web-page.md#subjects-and-many-channels) has the view settings.

## Related

- [Modes](../reference/modes.md): every built-in mode, its bandwidth and its handlers.
- [Watches and identify](watch-and-identify.md): how a node tries the rows to name a signal.
- [Jobs and stages](jobs-and-stages.md): the graph a mode row expands into.
- [Compare two decoders](../how-to/compare-two-decoders.md): two handlers on one signal.
- [Decode the modes only OnAir runs](../how-to/decode-modes-only-onair-runs.md): the rows with no decoder of their own.
- [handlers/README.md](../../handlers/README.md): the handler file format.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
