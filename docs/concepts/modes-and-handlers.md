# Modes and handlers

A decoder mode is defined by a row of data, not code, that says how to decode one kind of signal, such as pagers. A handler is a program that decodes a mode; a mode can have several, and the node picks one for each job.

![How a handler is chosen: a start of a mode lists the mode's handlers, passes over each one that is not ready or lacks an output the start needs, ranks the rest by the policy and runs the first. A named handler and Send to skip the ranking.](../diagrams/handler-choice.svg)

## A mode is defined by a row of data

A decoder is a [mode row](../reference/glossary.md#mode-row), not code. The built-in rows live in
`modes/*.json`, embedded in the binary. Your own go in `--modes-dir PATH`: the default is
`$XDG_CONFIG_HOME/zetasdr/modes`, else `~/.config/zetasdr/modes`. A row with a built-in `id`
replaces the built-in row.

A row that does not parse or validate is listed `broken`, with its `file` and the offending
field. It is logged at startup as `zeta: mode <id> (<file>): <field>: <error>`. It never stops the
node.

```bash
zeta modes list [--family F] [--state ready|broken|unavailable]   # every row, with its state
zeta modes show pocsag_decode                                      # one row in full
zeta modes check [ID] [--strict]                                   # run each row's test on a synthesised capture
zeta job start --kind <mode id> --source S --center-hz C --bandwidth-hz B
```

`job start --kind` takes any ready row's id. `zeta modes check` prints `<id>: ok`,
`fail: <reason>` or `skipped: <reason>` per row, and `--strict` fails a skip. It is local only,
and is refused while `zeta serve` owns the state directory. `--keep DIR` copies each test
recording into `DIR`, so you can replay or measure it later.
[Field craft: Decoding modes](../agents/field-craft.md#decoding-modes) has the details and a
worked operator row.

Every decoded event carries `protocol`, `t_ns` and a one-line `summary`, which the page shows.
[Watches and identify](watch-and-identify.md) explains how `classify` and `identify` try the rows
to name a signal.

A row can also declare these:

| Field | What it does |
|---|---|
| `test.expect` | Accepts `{near, within}` tolerances for numbers. |
| `handlers` | On a graph row, the external programs the graph needs. They are probed like a program row's, so the row is `unavailable` when one is missing. |
| `outputs` | Whether the row produces `audio`. The page offers play and Transcribe on such a job. |
| `access` | `access: "restricted"`, today on the pager, digital-voice, DSC, ISM and meter rows, marks the events for a later access control. It changes nothing now. |

> [!CAUTION]
> Pager text is decoded and stored unfiltered. Whether you can lawfully receive it depends on your
> local law (see the README's Legal section).

The rendered row notes are in OPERATING.md under `## Mode rows`.

## Programs a row needs

A program row runs an external program: `adsb_decode` runs dump1090. The row is `unavailable`
when its program is missing. The startup handler report says so:
`zeta: handlers: dump1090: missing (apt install dump1090-fa; <url>) — modes: adsb_decode`.
Install the program with the command shown. The report gives one command and one URL:

- a row's `install` map holds the package names `debian`, `fedora`, `brew`, `snap` and `flatpak`,
  and the `url`; an AppImage is named by the `url`;
- the command comes from the first of `apt`, `dnf`, `brew`, `snap` and `flatpak` that is on this
  host's `PATH` and has an entry. Without one, it is the first entry the row has;
- a `script` comes first of all;
- `ZETA_HANDLER_<PROGRAM>` names a program outside `PATH`.

zeta never fetches or builds programs.

A program row can also take demodulated audio instead of IQ (`decoder.demod`, `input.container`
`raw` or `wav`), as the radiosonde rows do. A program row that reads IQ through a fifo makes a
private directory for each run, under the node's run directory.
[The state directory](../reference/state-directory.md#the-run-directory) gives its rules and the
`--run-dir` flag.

## Handlers

A mode can be decoded by more than its row's own decoder. A
[handler file](../reference/glossary.md#handler-file) adds an external program to each mode it
lists, and maps the program's output onto the row's events. The built-in handler files are
`handlers/*.json`, embedded in the binary. Your own go in `--handlers-dir PATH`, default
`$XDG_CONFIG_HOME/zetasdr/handlers`. [handlers/README.md](../../handlers/README.md) is the file
format. A broken file or entry is reported at startup and never stops the node.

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

Eleven rows have no decoder of their own. They run only through a handler, `onair-rx`, a wrapper
around OnAir that the operator installs. The rows are `zigbee_decode`, `thread_decode`,
`wisun_decode`, `ble_decode`, `lorawan_decode`, `zwave_decode`, `wifi_decode`, `tetra_decode`,
`gsmr_decode`, `lte_decode` and `dvbs_ip_decode`. Such a row is `ready` while a handler for it is.
Otherwise it is `unavailable`, with the reason
`no decoder of its own, and no handler for it is ready`. Each gives events and packets for
Wireshark.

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
The mode's own ranking can. The policy is kept across restarts. `zeta modes list` shows the
handler that a start with nothing named runs now.

When no handler is left, the start fails with `no_handler`, naming each handler and why it was
passed over. A start that names a handler (`--handler <id>`) skips the ranking. It is refused
when that handler is not ready or lacks an output in `needs`.

Send to starts a second handler beside a running decoder: `job start` with `beside` names the
running job and the other handler. The second job takes the same band, tunes nothing, and
shares a `group` with the first. [Compare two decoders](../how-to/compare-two-decoders.md) and
[Run a second decoder beside a job](../how-to/run-a-second-decoder.md) give the steps.

## Choosing the job

`zeta classify` also answers `choice`: the job to start for the selection, its evidence and a
runner-up. `zeta job start --kind choose` goes further by itself. It climbs the proof ladder and
ends with a verdict. The ladder's steps are classify, then a trial of the decoders that could
prove the signal, then more time on air.

The choice policy bounds how far a `choose` goes for each surface: the page's menu, a watch, the
agent or a client. It also says whether the last step can widen a held capture window.

```bash
zeta choice policy get
zeta choice policy set --lease share|widen     # the lease setting alone
zeta choice policy set --file policy.json      # the whole policy
```

## What some families need and give

The [modes reference](../reference/modes.md) lists every mode, its bandwidth, its handlers and
the program each handler needs. This section explains what some families have in common: a
program outside the node, speech through a vocoder, positions on the map, or pictures.

### Programs outside the node

Some decoders are separate programs, and several are GPL. The node starts such a program, feeds it
IQ or audio, and maps its output onto the row's events. It never links the program. So a missing
program makes its row `unavailable`, and the rest of the node runs on.

| Rows | Program | What they read |
|---|---|---|
| `rs41_decode`, `dfm_decode`, `m20_decode` | The rs1729 decoders (package `sonde-decoders`) | An NBFM channel anywhere in 400.05-406 MHz |
| `flex_decode` | `multimon-ng`, as a handler | FLEX 1600 bps pagers |
| `vdl2_decode` | dumpvdl2, as a program row | VDL Mode 2, 25 kHz channels at 136.725-136.975 MHz |
| `hfdl_decode` | dumphfdl, as a program row | HFDL, a 6 kHz band at a listed HF dial frequency, usually through a KiwiSDR |
| `ism_decode` | `rtl_433`, as a program row | ISM remotes and sensors, a 250 kHz band at 315, 433.92, 868.3 or 915 MHz |
| `meters_decode` | `rtlamr`, as a program row, through the node's rtl_tcp bridge | Utility meters (ERT), a 2.36 MHz band in 902-928 MHz |
| `lrpt_decode`, `apt_decode` | SatDump 1.2.x, as program rows | Meteor LRPT and NOAA APT weather pictures at 137.9, 137.1, 137.62 or 137.9125 MHz |
| `dvbt_decode` | `dvbt-rx`, a separate GPL program that the operator builds | A DVB-T multiplex |
| `dvbs_decode` | `onair-rx`, a handler, as the row has no decoder of its own | A first-generation DVB-S carrier on a dish's intermediate frequency, run only when named |

`vdl2_decode` and `hfdl_decode` run beside the in-process `acars_decode`. `dfm_decode` and
`m20_decode` have synthesised captures; the DFM test is not set yet (see `TODO.md`).
`zeta modes check --strict flex_decode m17_decode` needs `multimon-ng` and `codec2` installed. CI
installs both.

### Speech through a vocoder

P25, DMR and M17 carry speech that a vocoder has compressed. The node decodes their signalling in
its own stages and hands the speech frames to a vocoder program. So each row still runs when its
vocoder is missing, and then reports every call with no audio. With the vocoder, the speech is ordinary job audio:
the page plays it, and a `transcribe` job can attach to it.

`p25_decode` (P25 phase 1) and `dmr_decode` (DMR, both time slots of a repeater, or a handheld)
are in-crate stages on any 12.5 kHz channel. They give two events per call: who is calling whom,
the network code and encryption. The speech needs `zeta-mbe`, a vocoder the operator builds with
`tools/install-vocoders.sh` ([Build the vocoder](../how-to/build-the-vocoder.md)). Without it,
the rows still run, and every call is reported with `silent: no_vocoder`. Encrypted calls are
reported and never decoded.

`m17_decode` is an in-crate stage too. It reads 4FSK 4800 baud from IQ: the link setup frame and
the LICH, with two events per stream. The external `c2dec` decodes its Codec 2 speech as ordinary
job audio, so it plays on the page and `job attach transcribe` works on it. An encrypted stream is
never fed to the vocoder. Without `c2dec`, the row still runs and reports every stream with no
audio, as the P25 and DMR rows do without `zeta-mbe`.

A DMR job has a stream per slot beside its main stream:

- `--audio-policy first_active|follow|all` says what the main stream carries; a set's `job_start`
  member takes `"audio_policy"` too;
- `job attach --stream slot1|slot2` transcribes one slot;
- the page's stream picker plays either.

[Field craft: Decoding digital voice](../agents/field-craft.md#decoding-digital-voice) has the
details.

### Positions on the map

Several families report where a transmitter is: an aircraft, a vessel, a sonde or an APRS
station. An event with a position plots on the page's map. A row that names a subject merges that
subject's events, so the page follows each transmitter, not each event.

- `ais_decode` (161.975 and 162.025 MHz, GMSK 9600) is an in-crate stage. Its subjects are
  vessels, with positions on the map. `plan_start` with `ais_vhf` starts both channels.
- APRS carries a `position` (uncompressed, compressed and Mic-E), with its callsign as the
  subject. So stations get markers and tracks.
- The radiosonde rows' events carry a `position`.
- Rows that declare `subject.merge` share one aircraft table on the page. Its `Via` column names
  the links an aircraft was heard on.

"Decoding pagers, aircraft and FM data" in [OPERATING.md](../../OPERATING.md) has the aircraft
channels and what each event carries. It also gives the order to start them in on one radio.

A `zeta job start --kind watch` on 400-406 MHz keeps a decoder on each new sonde.
[Watches and identify](watch-and-identify.md) explains the watch.
[Field craft: Watching a band for sondes](../agents/field-craft.md#watching-a-band-for-sondes)
walks through it. A `sink_sondehub` stage posts sonde telemetry to SondeHub in batches. The
watch's `sondehub` param (a callsign and your position) adds it, or `graph put` does. Nothing is
uploaded otherwise.

The page's Map tab sits beside the radios. It draws a marker and a track per subject for a row that
names one, and per job otherwise. Leaflet 1.9.4 is vendored. The browser fetches tiles only when it
is online, and the map says so when its tiles do not load.

Lit register sites share the map. A site's brightness is its score times its freshness. A dashed
ring disagrees with the measured modulation, and a confirmed site has its own ring. Each lit site
is consistent with the signal; it is not an identification.

The Subjects tab lists a row's subjects, one line per aircraft or sonde. A click there selects the
marker, and the reverse. Subjects live on the page, so a refresh refills them from live traffic.

| View setting | Effect |
|---|---|
| `view set main map\|rf` | Shows the map in the waterfall's place, or the waterfall. |
| `view set map on\|off` | The alias of `main`. |
| `view set home LAT,LON` | Sets home, for distance and bearing. |
| `view set dock right` | Moves the selected pane beside the map. |
| `view set map_tiles` | Picks the tiles: OpenStreetMap, OpenStreetMap dark, OpenTopoMap, Esri street map or Esri imagery, all keyless. |
| `view set subjects auto\|on\|off` | Shows or hides the Subjects tab. |

[The web page](../reference/web-page.md#subjects-and-many-channels) has the view settings.

### Pictures

`video_decode` (family `tv`) decodes analog video (wide FM, composite sync) into a live picture.
The page shows a thumbnail in the job's tag, and a Video tab with the full view
(`view set video smooth|sharp`). `zeta stream save --stream ID --path still.png --node URL` saves
the next frame to arrive as a PNG. A digital video link never locks, and is reported as not yet
decodable.

`dvbt_decode` (family `tv`) reads the signalling of a DVB-T multiplex through `dvbt-rx`, a small
wrapper around SDRangel's `modemdvb`. It reports the channel width it locked at, 2K or 8K
carriers, the guard interval, the constellation and the code rate. It also reports the cell id
when one is sent.
It does not decode pictures, sound or service names yet.

## Related

- [Modes](../reference/modes.md): every built-in mode, its bandwidth and its handlers.
- [Watches and identify](watch-and-identify.md): how a node tries the rows to name a signal.
- [Jobs and stages](jobs-and-stages.md): the graph a mode row expands into.
- [Compare two decoders](../how-to/compare-two-decoders.md): two handlers on one signal.
- [Decode the modes only OnAir runs](../how-to/decode-modes-only-onair-runs.md): the rows with no decoder of their own.
- [handlers/README.md](../../handlers/README.md): the handler file format.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
