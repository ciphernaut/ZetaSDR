# Watch for radiosondes, 400-406 MHz

Verified: live radio

This page holds the sonde band, lets a `watch` spot and identify what appears, and pre-places an RS41 decoder.

The decoder goes on the frequency that the current flight is known to use.

## Before you start

- `modes_list`: `rs41_decode` is `ready`. It comes from the `sonde-decoders` package. `dfm_decode` and `m20_decode` likewise.
- `source_list`: no rigid `holders` on this radio other than a `watch` or a sonde decoder. If an ADS-B job or a stale `scan` holds the radio, the operator decides.
- Know what is up. SondeHub lists the live sondes near a position.

```text
https://api.v2.sondehub.org/sondes?lat=-27.39&lon=153.12&distance=300000&last=10800
```

The nearest launch site typically releases at 00Z and 12Z: an RS41, on a flight of two to three hours.

## Steps

1. Look up the current flight's frequency on SondeHub. Do not guess a frequency.
2. Pin the radio to 5 950 000 Hz at 403 025 000 Hz.

   ```json
   {"op":"source_pin","source":"b210","center_hz":403025000,"bandwidth_hz":5950000,"replace":[]}
   ```

3. Start the watch on the same band.

   ```json
   {"op":"job_start","kind":"watch","source":"b210","center_hz":403025000,"bandwidth_hz":5950000,"deviation_hz":null,"sideband":null,"elastic":false,"replace":[]}
   ```

4. `graph_get` the watch, set these params on its `detect` node, then `graph_put` it.

   ```json
   {"threshold_db":18.0,"persist_ms":5000,"width_hz":[8000,30000]}
   ```

5. Pre-place an RS41 decoder on the sonde's published frequency, 12 500 Hz wide.

   ```json
   {"op":"job_start","kind":"rs41_decode","source":"b210","center_hz":401500250,"bandwidth_hz":12500,"deviation_hz":null,"sideband":null,"elastic":false,"replace":[]}
   ```

The pinned band is 400.05-406 MHz, with the centre off any channel of interest.

The watch takes a rigid lease. The decoders it keeps share the capture window.

### Why raise the detector

The default `detect` params fire on receiver noise on the B210. The first live run gave about a
hundred "signals". After `graph_put`, the watch restarts under its id, and adopts its decoders
again.

The 8 kHz width floor is a trade:

- Under it, the B210's own spurs show as signals: 402.0245, 402.1505, 402.9005, 403.1494 and 403.8996 MHz.
- At it, the detector misses a real RS41, which reads as about 4.5 kHz wide.

Hence step 5.

### Why pre-place the decoder

The decoder sits inside the capture window, so nothing retunes. One sonde needs one job.

`rs41mod` decodes only within about 1 kHz of the sonde's centre. The watch's detector is good to
one 1.46 kHz bin, and can miss. A job on the published frequency decodes where the detector misses.
The example's 401 500 250 Hz is illustrative. Use the frequency that SondeHub gives for the current flight.

## Check the result

- `source_list`: the `pin`, and the watch (plus the decoder) under `holders`.
- `job_context` of the watch: `watch.signals`, `watch.decoding` and `watch.current`.
- The decoder's events carry `id`, `position` and `summary` (`<id> <lat>,<lon> <alt> m <climb> m/s`).
- The map shows a marker and a track.

The watch reports a signal that it cannot prove as an `unknown` event, with its `features`. It
retries after a minute, three times.

Nothing uploads to SondeHub, unless you put `sondehub` with a real callsign and position on the
`detect` node.

## Stop

Stopping the watch stops its identify run, and every decoder it keeps. The pre-placed decoder is
separate.

```json
{"op":"jobs_stop","source":"b210","kind":"watch","plan":null}
{"op":"jobs_stop","source":"b210","kind":"rs41_decode","plan":null}
{"op":"source_unpin","source":"b210"}
```

## On the page

The watch is outlined on the waterfall. Its decoder's rail tag shows the centre.
`view set side jobs` gives the jobs list the whole side column. If the watch keeps several decoders,
**Listen to all** lets the idle ones fold.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| The watch keeps seeing the same carrier | A fixed telemetry carrier in the sonde band, not a sonde | Check the register for licensed fixed links near the station. Accept it as a signature, so it is stored in `signatures.json` and labelled from then on. |
| `measure.snr_db` reads 20 dB on a weak channel | `measure.snr_db` is a per-bin peak. It reads 20 dB where the channel SNR is 6 dB. | Read it as a peak, not as the channel SNR. |

## Related

- [Watches and identify](../concepts/watch-and-identify.md): how a watch spots and identifies a signal.
- [Identify an unknown signal](identify-an-unknown-signal.md): the register, and stored captures.
- [Secure a node](secure-a-node.md#what-the-node-sends-outside): what goes to SondeHub.
