# Modes and handlers

This page explains decoder modes as data rows, the handlers that add external programs to a mode, and how a job is chosen.

## Decoder modes

A decoder is a data row, not code. The built-in rows live in `modes/*.json` (embedded in the binary); your own go in `--modes-dir PATH` (default `$XDG_CONFIG_HOME/zetasdr/modes`, else `~/.config/zetasdr/modes`), and a row with a built-in `id` replaces it. A row that does not parse or validate is listed `broken` (with its `file` and the offending field) and logged at startup as `zeta: mode <id> (<file>): <field>: <error>`; it never stops the node.

Themes follow the same pattern: `--themes-dir PATH` (default `$XDG_CONFIG_HOME/zetasdr/themes`, else `~/.config/zetasdr/themes`), see [Themes](../reference/themes.md).

```bash
zeta modes list [--family F] [--state ready|broken|unavailable]   # every row, with its state
zeta modes show pocsag_decode                                      # one row in full
zeta modes check [ID] [--strict]                                   # run each row's test on a synthesised capture
zeta job start --kind <mode id> --source S --center-hz C --bandwidth-hz B
```

`job start --kind` takes any ready row's id. A program row (`adsb_decode` runs dump1090) is `unavailable` when its program is missing; the startup handler report says so, `zeta: handlers: dump1090: missing (apt install dump1090-fa; <url>) — modes: adsb_decode`, and install it with the command shown (one command and one URL: a row's `install` map holds the package names `debian`, `fedora`, `brew`, `snap` and `flatpak` and the `url` (an AppImage is named by the `url`), and the command is that of the first of `apt`, `dnf`, `brew`, `snap` and `flatpak` that is on this host's `PATH` and has an entry, else the first entry the row has; a `script` comes first of all; zeta never fetches or builds programs; `ZETA_HANDLER_<PROGRAM>` names one outside `PATH`). `zeta modes check` prints `<id>: ok`, `fail: <reason>` or `skipped: <reason>` per row (`--strict` fails a skip), is local only and is refused while `zeta serve` owns the state directory.

Every decoded event carries `protocol`, `t_ns` and a one-line `summary` (the page shows it). `zeta classify` is the quick answer to "what is this": it tries the best five rows with a short decode and lists them under `tried`. `zeta job start --kind identify` is the thorough one: it measures the band, then runs each fitting row as a child job in score order, publishing a `candidate` event for each, and ends with a verdict in `job_context.identify`; a proof leaves that decoder running. `--dwell-scale N` (1-6) makes each row's dwell N times its own (at most 60 s, unless the row's own is longer), for a signal whose frames come only now and then; a watch's retries of a signal do the same, 1, 3 and then 6 times, one signal at a time. A row's `band.range_hz` bounds where identify and classify try it: one span `[lo, hi]` or a list of spans `[[lo, hi], ...]` (POCSAG on 138-175, 450-470 and 927.34-936.66 MHz), and `null` for anywhere; `job start` runs a row wherever it is asked to. [Field craft: Decoding modes](../agents/field-craft.md#decoding-modes) has the details and a worked operator row.

`video_decode` (family `tv`) decodes analog video (wide FM, composite sync) into a live picture: the page shows a thumbnail in the job's tag and a Video tab with the full view (`view set video smooth|sharp`), and `zeta stream save --stream ID --path still.png --node URL` saves the next frame to arrive as a PNG. A digital video link never locks and is reported not yet decodable.

`dvbt_decode` (family `tv`) reads the signalling of a DVB-T multiplex through the external `dvbt-rx` (a separate GPL program the operator builds, a small wrapper around SDRangel's `modemdvb`): the channel width it locked at, 2K or 8K carriers, guard interval, constellation, code rate and the cell id when one is sent. It does not decode pictures, sound or service names yet.

`p25_decode` (P25 phase 1) and `dmr_decode` (DMR, both time slots of a repeater, or a handheld) are in-crate stages on any 12.5 kHz channel: two events per call (who is calling whom, the network code, encryption) and the speech as ordinary job audio. The speech needs `zeta-mbe`, a vocoder the operator builds with `tools/install-vocoders.sh` ([Build the vocoder](../how-to/build-the-vocoder.md)); without it the rows still run and every call is reported with `silent: no_vocoder`. Encrypted calls are reported and never decoded. A DMR job has a stream per slot beside its main stream: `--audio-policy first_active|follow|all` says what the main stream carries (a set's `job_start` member takes `"audio_policy"` too), `job attach --stream slot1|slot2` transcribes one slot, and the page's stream picker plays either. [Field craft: Decoding digital voice](../agents/field-craft.md#decoding-digital-voice) has the details.

A program row can also take demodulated audio instead of IQ (`decoder.demod`, `input.container` `raw` or `wav`): the radiosonde rows `rs41_decode`, `dfm_decode` and `m20_decode` run the rs1729 decoders (package `sonde-decoders`) over an NBFM channel anywhere in 400.05-406 MHz, and their events carry a `position`. `zeta source free --center-hz C --bandwidth-hz B` says which sources could take a band now (a suggestion, not a reservation). `zeta job start --kind watch` holds a band (400-406 MHz for sondes), reports each new signal that persists as a `signal` event, runs `identify` on it and keeps the decoder that proves, in its own capture or on a free second radio (`decode_on: free`); stopping the watch stops what it started, and [Field craft: Watching a band for sondes](../agents/field-craft.md#watching-a-band-for-sondes) walks through it. The web page outlines a watch on the waterfall and has a Map tab beside the radios (`view set main map|rf`, `view set map on|off` the alias; `view set home LAT,LON` for distance and bearing; `view set dock right` moves the selected pane beside it) for events with a position, a marker and track per subject for a row that names one and per job otherwise: Leaflet 1.9.4 is vendored, and tiles are fetched only when the browser is online (`view set map_tiles` picks among OpenStreetMap, OpenStreetMap dark, OpenTopoMap, Esri street map and Esri imagery, all keyless, and the map says so when its tiles do not load). Lit register sites share the map: brightness is score times freshness, a dashed ring disagrees with the measured modulation, a confirmed site has its own ring; each is consistent with the signal, not an identification. The Subjects tab (`view set subjects auto|on|off`) lists a row's subjects, one line per aircraft or sonde; a click there selects the marker and the reverse. Subjects live on the page, so a refresh refills from live traffic. A `sink_sondehub` stage, added by the watch's `sondehub` param (a callsign and your position) or by `graph put`, posts sonde telemetry to SondeHub in batches; nothing is uploaded otherwise.

Decoder wave 2 added rows on the same frameworks. `ais_decode` (161.975 and 162.025 MHz, GMSK 9600, in-crate, vessels as subjects with positions on the map; `plan_start` with `ais_vhf` starts both channels) and `m17_decode` (4FSK 4800 baud from IQ: link setup frame and LICH, two events per stream, and Codec 2 speech decoded by the external `c2dec` as ordinary job audio, so it plays on the page and `job attach transcribe` works on it; an encrypted stream is never fed to the vocoder; without `c2dec` the row still runs and reports every stream with no audio, as the P25 and DMR rows do without `zeta-mbe`) are in-crate stages; `flex_decode` (FLEX 1600 bps pagers) runs `multimon-ng` as a handler, and `dfm_decode` and `m20_decode` have synthesised captures (the DFM test is not set yet, see `TODO.md`). APRS now carries a `position` (uncompressed, compressed and Mic-E) with its callsign as the subject, so stations get markers and tracks. A row's `test.expect` accepts `{near, within}` tolerances for numbers; a graph row can name `handlers` (external programs the graph needs, probed like a program row's, so the row is `unavailable` when one is missing); a row's `outputs` says whether it produces `audio` (the page offers play and Transcribe on such a job); and a row can carry `access: "restricted"`, today on the POCSAG and FLEX rows, which marks the events for a later access control and changes nothing now. Pager text is decoded and stored unfiltered; whether you may receive it is your local law (see the README's Legal section). `zeta modes check --strict flex_decode m17_decode` needs `multimon-ng` and `codec2` installed (CI installs both). The rendered row notes are in OPERATING.md under `## Mode rows`.

A program row that reads IQ through a fifo (`input.via` `fifo`) makes one subdirectory of its own for each run, `external-<random>`, mode 0700 and created exclusively (an existing name is never reused), and removes it when the run ends. They go under `<state-dir>/run` unless `--run-dir PATH` (or `ZETA_RUN_DIR`) names another directory. The default is never guessed from where the binary lives: a packaged install passes the flag or sets the variable in its unit file, for example `/opt/<package>/var/run`, or the system temp directory. A missing run directory is made with mode 0700; an existing one keeps its mode (the system temp directory is shared), and the run's own subdirectory inside it stays 0700. A run directory other users can write to should carry the sticky bit (mode 1777, as the system temp directory does) or be private to the node's user: without it, another user can rename or delete the node's subdirectories, though not read them. `zeta serve` checks the directory at startup and exits naming it when it exists but is not a directory, or cannot be created or written; `zeta modes check` honours the flag and the variable too. A node that crashes leaves its subdirectories behind: nothing clears them at startup, under either the default or another directory, so remove stale `external-*` ones by hand.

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

The policy is kept across restarts. `job start` also takes `needs` (`["packet"]`), which passes
over a handler without that output.

Eleven rows have no decoder of their own and run only through a handler, `onair-rx` (a wrapper
around OnAir the operator installs): `zigbee_decode`, `thread_decode`, `wisun_decode`,
`ble_decode`, `lorawan_decode`, `zwave_decode`, `wifi_decode`, `tetra_decode`, `gsmr_decode`,
`lte_decode` and `dvbs_ip_decode`. Such a row is `ready` while a handler for it is, and
`unavailable` otherwise with the reason `no decoder of its own, and no handler for it is ready`.
Each gives events and packets for Wireshark.

## Aircraft data links

`vdl2_decode` (VDL Mode 2, 25 kHz channels at 136.725-136.975 MHz) runs dumpvdl2 and
`hfdl_decode` (HFDL, a 6 kHz band at a listed HF dial frequency, usually through a KiwiSDR) runs
dumphfdl, both as program rows beside the in-process `acars_decode`. Rows that declare
`subject.merge` share one aircraft table on the page, with a `Via` column naming the links an
aircraft was heard on. "Decoding pagers, aircraft and FM data" in [OPERATING.md](../../OPERATING.md) has
the channels, the order to start them in on one radio and what each event carries.

## Choosing the job

`zeta classify` also answers `choice`: the job to start for the selection, its evidence and a
runner-up. `zeta job start --kind choose` goes further by itself. It climbs the proof ladder
(classify, then a trial of the decoders that could prove the signal, then more of the capture)
and ends with a verdict. The choice policy bounds how far a `choose` goes for each surface (the
page's menu, a watch, the agent, a client) and whether its last step may widen a held capture:

```bash
zeta choice policy get
zeta choice policy set --lease share|widen     # the lease setting alone
zeta choice policy set --file policy.json      # the whole policy
```
