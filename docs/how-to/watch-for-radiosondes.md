# Watch for radiosondes, 400-406 MHz

Verified: live radio

This page shows how to hold the sonde band, let a `watch` spot and identify what appears, and
pre-place an RS41 decoder on the frequency the current flight is known to use.

## Before you start

`modes_list`: `rs41_decode` is `ready` (the `sonde-decoders` package; `dfm_decode`,
`m20_decode` likewise). `source_list`: no rigid `holders` other than a `watch` or a sonde decoder
on this radio (an ADS-B job or a stale `scan` is in the way; the operator decides). Know what is
up: SondeHub lists live sondes near a position,
`https://api.v2.sondehub.org/sondes?lat=-27.39&lon=153.12&distance=300000&last=10800`
(Brisbane launches from Redland Bay at 00Z and 12Z, RS41, a flight of two to three hours). Do not
guess a frequency.

## Pin the band

5 950 000 Hz at 403 025 000 Hz is 400.05-406 MHz with the centre off any
channel of interest.

```json
{"op":"source_pin","source":"b210","center_hz":403025000,"bandwidth_hz":5950000,"replace":[]}
```

**Start the watch** on the same band. It takes a rigid lease; decoders it keeps share the capture.

```json
{"op":"job_start","kind":"watch","source":"b210","center_hz":403025000,"bandwidth_hz":5950000,"deviation_hz":null,"sideband":null,"elastic":false,"replace":[]}
```

## Raise the detector

The default `detect` params fire on receiver noise on the B210 (about a
hundred "signals" in the first live run). `graph_get` the watch, set these on its `detect` node,
`graph_put` (it restarts under its id and re-adopts its decoders):

```json
{"threshold_db":18.0,"persist_ms":5000,"width_hz":[8000,30000]}
```

The 8 kHz width floor is a trade: under it the B210's own spurs (402.0245, 402.1505, 402.9005,
403.1494, 403.8996 MHz) show as signals; at it a real RS41, read as about 4.5 kHz wide, is missed
by the detector. Hence the next step.

**Pre-place the decoder** on the sonde's published frequency, 12 500 Hz, inside the capture (no
retune). One sonde per job. `rs41mod` decodes only within about 1 kHz of the sonde's centre, so a
job on the published frequency (401 500 250 Hz below, the 2026-11-01 flight's) decodes where the
watch's detector, good to one 1.46 kHz bin, can miss.

```json
{"op":"job_start","kind":"rs41_decode","source":"b210","center_hz":401500250,"bandwidth_hz":12500,"deviation_hz":null,"sideband":null,"elastic":false,"replace":[]}
```

## Check the result

`source_list`: `pin` and the watch (plus the decoder) under `holders`. `job_context` of
the watch: `watch.signals`, `watch.decoding`, `watch.current`. The decoder's events carry `id`,
`position` and `summary` (`<id> <lat>,<lon> <alt> m <climb> m/s`); the map shows a marker and
track. A watch `unknown` event is reported as unknown with its `features`; it retries after a
minute, three times. Nothing uploads to SondeHub unless `sondehub` with a real callsign and
position is put on the `detect` node.

## Stop

Stopping the watch stops its identify run and every decoder it keeps; the pre-placed
decoder is separate.

```json
{"op":"jobs_stop","source":"b210","kind":"watch","plan":null}
{"op":"jobs_stop","source":"b210","kind":"rs41_decode","plan":null}
{"op":"source_unpin","source":"b210"}
```

## Troubleshooting

The 404.025 MHz carrier the watch keeps seeing is the Unitywater telemetry link
(16K0F1D in the ACMA register), written to `signatures.json` as `404.025-beacon`; it is not a
sonde. `measure.snr_db` is a per-bin peak and reads 20 dB where the channel SNR is 6 dB.

## On the page

The watch is outlined on the waterfall and its decoder's rail tag shows the centre; `view set side jobs` gives the jobs list the whole side column, and if the watch keeps several decoders **Listen to all** lets the idle ones fold.
