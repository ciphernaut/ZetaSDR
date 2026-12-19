# Run a second decoder beside a job

Verified: test captures only

This page runs a mode's other handler, OnAir, beside a job of the same mode, and reads its frames in Wireshark.

OnAir runs through `onair-rx` 0.6.0, which the operator installs. Only some modes give frames for
Wireshark.

| OnAir serves | Modes |
|---|---|
| Events, and packets where its `outputs` say so | `adsb_decode`, `pocsag_decode`, `flex_decode`, `acars_decode`, `aprs_decode`, `ais_decode`, `vdl2_decode`, `hfdl_decode`, `rs41_decode`, `dfm_decode` and `m20_decode` |
| Events only | `rds_decode`, `dmr_decode`, `p25_decode`, `m17_decode`, `dvbt_decode` and `ism_decode` |

`video_decode` has no OnAir handler. No one input rate both locked a full FPV swing and kept real
time on an empty channel.

## Before you start

- `modes_show <mode>`, or on the CLI `zeta modes show <mode>` or `zeta handlers list`.
- `handlers` lists `onair` with its `state` and its `outputs`. Only ADS-B, APRS and AIS list `packet`.
- `ready` needs `onair-rx` 0.6.0 on `PATH`, or named by `ZETA_HANDLER_ONAIR_RX`. 0.6.0 is the least version that `handlers/onair.json` names.

The node asks the wrapper its version at startup:

| The wrapper | The handler's state |
|---|---|
| Older than 0.6.0 | `unavailable`, with `onair-rx <version> is older than 0.6.0` |
| Its version cannot be read | `unavailable`, with `onair-rx: its version could not be read (<what happened>)` |

So the policy passes over it, and no job by it ends at launch with `onair-rx: no mode <m>`. Install
the wrapper, then restart the node, which probes it again.

For RDS and DVB-T, OnAir gives as much as the mode row's own decoder. So a node-wide ranking that
names `onair` picks it once the wrapper is ready.

## Steps

1. Start OnAir beside a running job of the mode. This leaves the radio where it is.

   ```json
   {"op":"job_start","kind":"aprs_decode","source":"<source>","center_hz":144800000,"bandwidth_hz":12500,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"speech_level":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":"onair","needs":[],"beside":"<job id>","choose":null}
   ```

   `kind`, `source`, `center_hz` and `bandwidth_hz` must equal the running job's (here an APRS
   job): read them from its record's `tuning` in `job_list`. The op sends every field.

2. Read the two jobs as in [Compare two decoders](compare-two-decoders.md).

On the CLI: `zeta job start --beside <job id> --handler onair`. Only the CLI's `--beside` fills in
the kind, source and band from the job.

To start OnAir on its own band instead, name it in a full `job_start`:
`{"op":"job_start","kind":"pocsag_decode", ... ,"handler":"onair"}`. The other fields are as in
[Capture aircraft frames for Wireshark](capture-aircraft-frames-for-wireshark.md).

## Check the result

`job_list`: the two jobs share a `group`, and the OnAir job is `running`. Its events appear on its
feed. Watch `job_list`'s rows and the node's CPU before you leave a 1 MHz sibling running.

## Packets for AIS and APRS

1. Start the OnAir job with `needs: ["packet"]` (CLI `--needs packet`).
2. Attach a `packets` job, as in [Capture packets for Wireshark](capture-packets-for-wireshark.md).

| Mode | How the packets arrive | How Wireshark reads them |
|---|---|---|
| AIS | NMEA 0183, each sentence in raw IP and UDP to port 10110 (link type 101) | As IP and UDP, with the sentence readable in the payload. Wireshark 4.2 has no NMEA dissector; whether a newer one decodes it is unverified. |
| APRS | AX.25 (link type 3) | Wireshark's own AX.25 dissector. The node's Lua dissector is not involved. |

A digipeater's copy of an APRS frame is a packet with no event.

## No speech and no picture

A handler job outputs events, and packets where its `outputs` say so. It never outputs audio,
pictures or a transport stream. So a DMR, P25 or M17 call by OnAir is listed, not heard. A DVB-T
multiplex is described, not shown.

- Attaching a transcriber to such a job is refused: `job <id> has no audio stream`.
- A start with `needs: ["audio"]` passes over OnAir.
- A start that also names OnAir is refused: `dmr_decode: handler onair outputs no audio`.
- OnAir's DMR and P25 events carry `audio: false`. They carry `silent` only as `encrypted`, on an encrypted call.

`onair-rx` decodes no speech at all: its own voice monitor refuses every call. So it needs neither
mbelib nor Codec 2.

To listen, run the mode row's own decoder. The node-wide ranking does not prefer a handler that lacks
an output the mode row's own decoder gives (`handlers/README.md`). A ranking for the mode, or a named
`handler`, still runs OnAir.

## What RDS, DMR, P25, M17 and DVB-T give by OnAir

### RDS

OnAir gives an event per group whose block B and PI came with a right checkword. It skips a group
that it had to correct. So a weak station can give fewer events than by the mode row's own decoder.

The events carry `pi`, `group`, `pty` and `tp`, and `ps` and `rt` once each is complete, in UTF-8.

### DMR, P25 and M17

OnAir gives three kinds of event for a call:

- one once the call's source, destination and colour code (DMR) or NAC (P25) are known (M17: its source, destination and type);
- another when a field of it changes, such as a talker alias that comes late;
- a last one with `eot` true.

DMR's talker alias is `alias`, a field the mode row has not. A direct-mode handheld's call has
`slot: 1` from OnAir. The mode row's own decoder gives `slot` null for a handheld.

DMR also gives a `channel` event when a channel is on the air with no call, such as a repeater
between calls. P25 gives one when a control channel is on the air. The event is written when it
first holds, and again only if what it says changes, as the mode row's own decoder does.

Not given: DMR's `origin` and `fid`, P25's `mfid`, M17's `codec`, and the frame and error counts.

### DVB-T

OnAir gives an event on lock, on any change of signalling, and one at least every 2 s. The events
carry `locked` and `lock`. While locked, they also carry:

- `bandwidth_hz`, `mode`, `guard`, `constellation`, `code_rate`, `hierarchy`, `lp_code_rate` and `snr_db`;
- `services`, the multiplex's services by `id`, `name` and `kind` (`tv`, `radio`, `data`). The mode row's own program does not give these.

Not given: `cell_id`, the offset, clock and ripple figures, and `resyncs`.

The job's bandwidth does not reach the wrapper. So the wrapper finds the channel width itself: 8,
7, 6 then 5 MHz, for 2 s of input each. A multiplex that is not 8 MHz wide gives `locked: false` as
its first event. It is first locked seconds in. See the troubleshooting below.

## What differs from the mode row's own decoder

| Mode | What differs by OnAir |
|---|---|
| ACARS | The position and `alt_ft` come from the mode row's `derive` on the text. `crc_ok` is always true: OnAir publishes only messages whose CRC fitted. |
| AIS | It listens on the channels AIS 1 and AIS 2 only, not the long-range channels 75 and 76. Every message type on them decodes, type 5 included. |
| VDL2 | No text, registration, flight or label, so those fields are empty. `frame_type` is OnAir's word (`I`, `GSIF`). |
| HFDL | Of the mode row's fields, only `icao` and `pdu`, plus its own `snr_db` and `uplink`. OnAir's `pdu` words differ from dumphfdl's: `Logon request` against `Logon request (normal)`. |
| APRS | No `data_type`, course, speed, altitude, symbol or comment. Non-UI AX.25 frames also give events. The position of an object, an item or a third-party packet is left out: it is not the sender's. A repaired frame has `fcs_ok` false. |
| The sondes | No `frame`, `datetime` or `heading`, so their events carry the receive time. OnAir gives one event per sonde per 5 s. |

`onair-rx` writes these modes' text above 0x7e as Latin-1 characters. So a UTF-8 comment shows
garbled. RDS's, DMR's and DVB-T's text is UTF-8.

## Dire Wolf, multimon-ng and AIS-catcher

Three handler files add a second decoder of a mode the node decodes itself: Dire Wolf for
`aprs_decode`, multimon-ng for `pocsag_decode` and AIS-catcher for `ais_decode`. Install the
program, then start the job with `--handler direwolf`, `--handler multimon` or
`--handler ais_catcher`, or put the handler in the mode's ranking. With no program installed,
the handler reads `unavailable` and the mode's own decoder still runs.

After installing a program, run `zeta modes reload` with no restart (`--node` against a
serving node). Each handler names the least version it takes:

| Handler file | Program | Least version | Install |
|---|---|---|---|
| `handlers/direwolf.json` | Dire Wolf | 1.7 | `apt install direwolf`, or [from source](https://github.com/wb2osz/direwolf) |
| `handlers/multimon.json` | multimon-ng | 1.5.0 | `apt install multimon-ng`, or [from source](https://github.com/EliasOenal/multimon-ng) |
| `handlers/ais_catcher.json` | AIS-catcher | 0.71 | [Upstream packages](https://jvde-github.github.io/AIS-catcher-docs/installation/overview/) (an install script for Debian, Ubuntu and Fedora, Windows binaries, Docker, Homebrew), or [build it from source](https://github.com/jvde-github/AIS-catcher) at its tag `v0.71` |

AIS-catcher builds with `cmake .. -DCMAKE_BUILD_TYPE=Release && make`, and the binary goes on
`PATH` (the node's account, such as `~/.local/bin`).

Dire Wolf, multimon-ng and AIS-catcher are the external programs of
[the licence page](../reference/licensing.md). Each runs as a separate process the operator
installs, and nothing is linked or shipped.

### Dire Wolf (APRS)

Dire Wolf decodes the same channel the mode row's own decoder does, on the job's band. It gives
one event an AX.25 frame, with the row's fields: `src`, `dst`, `path`, `info` and `fcs_ok`.
The position and comment are read from the information field. Two decoders on one channel give
one subject with two handler marks.

The node demodulates the channel itself and feeds Dire Wolf the audio (s16, 22050 Hz). It
writes Dire Wolf's config into the job's run directory and passes `-c` with its path. It reads
the decoded frames from Dire Wolf's KISS TCP port, in binary.

> [!WARNING]
> Dire Wolf has no option to bind its KISS port to one address. The port (a free one below
> 49152) listens on every interface for as long as the job runs. Any host on the network
> can connect and read the decoded frames from it. The node's run configures no transmit (TX)
> device, so a node job never transmits. An operator who cares blocks inbound connections to
> the node at its firewall.

### multimon-ng (POCSAG)

multimon-ng decodes the same channel the mode row's own decoder does. It gives one event a
page, with the row's fields: `address`, `function`, `baud`, `kind` and `text`. The node feeds it
the demodulated audio (s16, 22050 Hz) on stdin.

The shipped fixture proves an alpha page, and the strict check runs one. A numeric page is
decoded as numeric by its own function bits, with no mode forced; no fixture proves it.

### AIS-catcher (AIS)

AIS-catcher decodes one channel a job: the job's centre, on the job's band. It gives one event
a message, with the row's fields. A class A vessel's static report (type 5) is one event with
its name, callsign and destination, as AIS-catcher joins the report's sentences itself.

- The node feeds it IQ (`cf32`) on stdin, at the input rate the entry names.
- A value the message marks unavailable (a heading of 511, say) is left out of the program's
  line. AIS-catcher forwards an out-of-range one raw: lat 92, lon 182, course 360.1 or heading
  360. The row's bounds read `null` for either, so the event publishes no position of its own.
- The events carry no `channel`: the program cannot know which channel the job is on. The row's
  own decoder gives `A` or `B`.
- `signal_power_db` and `ppm` arrive in `extra`.

### acarsdec (ACARS)

`handlers/acarsdec.json` runs acarsdec for `acars_decode`: start the job with
`--handler acarsdec`. It takes the [f00b4r0 fork](https://github.com/f00b4r0/acarsdec) only,
which reads raw audio on stdin (`--sndfile`) and prints JSON (`--output json:file`). The
node demodulates the channel itself (AM) and feeds acarsdec the audio (s16, 48 kHz).

The least version is 4.3. The fork's own package 4.4.1 reports 4.3.1 and is taken. Build the
fork [from source](https://github.com/f00b4r0/acarsdec), or install its package. A source
build needs `libsndfile` and `libcjson`: without them it has no `--sndfile` input and no JSON
output, and a job ends at launch. The original acarsdec reads `unavailable`: its version
line names no second author.

- acarsdec runs with `-A`: it gives aircraft messages only, one event a message. The handler
  drops uplinks, so it lights no transmitter site and counts no uplink. The row's own decoder
  beside it still reports them.
- The row's fields it gives: `reg`, `mode`, `label`, `block_id`, `msg_no`, `flight` and `text`.
  `downlink` and `crc_ok` are true on every event.
- acarsdec prints only a block whose check fits, as received or after its own repair. It
  repairs up to three bytes with a parity error, or two wrong bits. It does not mark a
  repaired block.
  `errors` in `extra` counts the bytes with a parity error.
- The program gives no position. `lat`, `lon`, `alt_ft` and the position are the row's own
  reading of a position report's text, as for the row's own decoder.
- `ack` is left out. acarsdec writes `false` for no acknowledgement, where the row's field is
  a string or null. Its value arrives as `ack_raw` in `extra`.
- `text` is the text after acarsdec's own split. A message that begins with a sublabel
  (`#M1B`) has it taken off the text and given as `sublabel` and `mfi`. The row's own decoder
  keeps it in `text`.
- acarsdec joins the fragments of a long message itself, by its default. A fragmented
  message gives one event a fragment: the first with its own text, the last with the
  assembled text. That is read from acarsdec's source. The shipped fixture is one block, so
  no fixture proves a joined message.
- An empty message has an empty `text`. A block with no text part at all has no `text`.
- `sublabel`, `mfi`, `level_db`, `noise_db`, `errors`, `ack_raw` and
  `libacars` arrive in `extra`. `libacars` holds what libacars decoded from the text: a media
  advisory, ADS-C or CPDLC, for the labels it knows.

acarsdec is under GPL-2.0 and is one of the external programs of
[the licence page](../reference/licensing.md).

## intercept-rx (DSC, Morse, SSTV and WeFax)

`handlers/intercept.json` runs `intercept-rx` for five mode rows the node has no decoder of its
own for: `dsc_decode`, `morse_decode`, `sstv_decode`, `sstv_fm_decode` and `wefax_decode`.

- `intercept-rx` is kept outside this
  [repository](https://github.com/ciphernaut/intercept-rx) under Apache-2.0. It is a program
  the operator installs, run as a separate process, as `onair-rx` is. The node ships only the
  handler file.
- The DSC row is `restricted`: its events carry `access: "restricted"`. The other four are not.
- The SSTV and WeFax entries store the picture the wrapper writes as an artefact.
- [Decode DSC, Morse, SSTV and WeFax with intercept-rx](decode-with-intercepts-decoders.md) gives
  what each mode gives, where to put the job's centre, and the wrapper's measured cost.

## The wide input costs CPU

OnAir's receivers need more rate than the mode row's channel has. The node resamples the narrow
channel up to the rate the entry asks for:

| Modes | Rate the entry asks for |
|---|---|
| POCSAG, FLEX and ACARS | 1 MHz |
| The sondes | 2 MHz |
| AIS and VDL2 | 250 kHz |
| APRS | 240 kHz |
| HFDL | 24 kHz |
| RDS | 500 kHz |
| DMR | 48 kHz |
| P25 and M17 | 250 kHz |
| DVB-T | 10 MHz, the mode row's own rate |

For the first five rows, the only figure measured is one `zeta modes check pocsag_decode` run. OnAir
took 0.36 s of user CPU, against 0.06 s by the mode row's own decoder. The run took about 1.4 s of
wall time, with the check feeding faster than real time. That is a total of one run, not a rate.
The live cost is not measured.

The last four rows were measured through a scratch node on the build host. It had 12 cores and a
release build, and was fed 30 s of looping input in real time.

| Mode | `onair-rx` CPU per second | Input |
|---|---|---|
| RDS | 0.23 s | the check's test recording |
| DMR and P25 | 0.02 s | the check's test recording |
| M17 | 0.04 s | the check's test recording |
| DVB-T, locked | 0.87 s, spread over OnAir's worker threads; 0.63 s on the thread that reads the input | a generated 8 MHz multiplex |
| DVB-T, searching | 0.63 s | noise |

The node's own share was 0.24 s beside DVB-T, for the 10 MHz conversion. Beside the others it was at
most 0.02 s. No job skipped any input. How much margin DVB-T leaves on a host with two cores is
unmeasured. A handler entry has no notes field, so these figures live here.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| A short replay (`capture_decode`) lost the last message | `onair-rx` does not flush at the end of its input | Replay a longer stored capture. RDS, DMR, P25, M17 and DVB-T are read once more at the end instead. |
| A DVB-T replay shorter than 2 s gives one `locked: false` event | The replay never locked, and the final read gives that one event | Replay a longer stored capture. |
| A DVB-T multiplex that is not 8 MHz wide shows no lock in a short replay | It gives `locked: false` first. It needs more than about 2.3 s (7 MHz) or 4.3 s (6 MHz) of a stored capture to show a lock that is there. | Replay more than a few seconds. |
| DVB-T locks with a low `snr_db` and no `services` | The entries take `cs16`, which clamps at full scale. A file recorded above full scale, such as a synthesised one at unit power, is clipped on the way in. | Use a radio's samples, which fit, or a file recorded below full scale. |
| A handler falls behind with no dropped count | The node counts no dropped input for a handler | Look for `input lagged, N frames skipped` on the node's stderr. |

The DVB-T lock times were measured on the wrapper's generated multiplexes at 10 MHz. 5 MHz was not
measured.

### Limits

- The `hfdl_decode` and `dfm_decode` entries are validated, but were not checked against a stored capture.
- `dvbt_decode` has no check on the node: its mode row has no synthesised test recording.
- A test pins `dvbt_decode`'s field map against two recorded lines of the wrapper.
- The wrapper's own test locks it on OnAir's generator.

## Related

- [Decode the modes only OnAir runs](decode-modes-only-onair-runs.md): the eleven OnAir-only modes.
- [Compare two decoders](compare-two-decoders.md): read two handlers side by side.
- [Modes and handlers](../concepts/modes-and-handlers.md): the policy and the rankings.
