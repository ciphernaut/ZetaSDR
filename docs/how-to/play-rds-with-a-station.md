# Play RDS with the station you listen to

Verified: test captures only

This page shows how to play a broadcast FM station with `wfm_demod` while `rds_decode` rides on
the same channel, so the station's name and text come with its audio from one job's channel. It
needs a source whose capture holds the station.

## Before you start

`source_list` and `job_list`: the source is capturing and no job plays the station yet. `modes_show rds_decode`: `state` `ready`, `rides` `{"with": ["wfm_demod"], "stream": "iq"}`.

## Choose

Draw a box on the station on the page (the menu's first entry is the choice), or `classify` the station's band: its measured carrier as the centre, about 200 kHz, over the newest 2 s of the ring. When a quick RDS decode proved, the answer is `wfm_demod`, `settled: proved`, with `job.attach: ["rds_decode"]` and the station's name in the `decode rds_decode: ...` evidence line; on the page the entry reads `Start wfm_demod here: ... + RDS (<summary>)`. A station whose RDS did not decode in the span answers `wfm_demod` as a best guess with `attach: []`: attach the rider by hand below all the same.

## Start

`job_start` the answer's `choice.job` as it stands (its kind, centre, width and `params`), then attach each `attach` row to the job it started:

```json
{"op":"job_attach","kind":"rds_decode","job":"<wfm_demod job id>","language":null,"stream":null}
```

On the CLI, `zeta job attach --kind rds_decode --job <id>`. On the page, the choice entry's Start does both, and a running `wfm_demod`'s menu offers Next, Decode: RDS.

## Check the result

`job_list`: an `rds_decode` record whose `input` is the `wfm_demod` job, `running`; its events carry `pi`, `ps` (the station's name) and `rt` once the station sends them, and the audio plays as before. On the page the rider is drawn under its demodulator in the Jobs pane.

## Stop

`job_stop` on the `wfm_demod`: the rider ends `stopped` with it. To keep the audio without RDS, `job_stop` the `rds_decode` job alone.

## Troubleshooting

The rider reads the demodulator's channel: a retune moves it, and a retune under the row's `min_hz` (150 kHz) fails it while the audio runs on. `rds_decode` started on its own (`job_start`, the Decode entry, Send to) is a second job with its own channel, as before. A row's handler files (OnAir's RDS) never ride. A rider slower than its job loses frames, counted in its context as `stream_in.lagged_frames`. A node built before riders existed knows none.
