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
