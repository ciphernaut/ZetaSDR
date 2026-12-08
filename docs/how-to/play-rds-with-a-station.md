# Play RDS with the station you listen to

Verified: test captures only

This page plays a broadcast FM station with `wfm_demod`, while `rds_decode` rides on the same channel.

The station's name and text then come with its audio, from one job's channel. You need a source
whose capture window holds the station.

## Before you start

- `source_list` and `job_list`: the source is capturing, and no job plays the station yet.
- `modes_show rds_decode`: `state` is `ready`, and `rides` is `{"with": ["wfm_demod"], "stream": "iq"}`.

## Steps

1. Draw a box on the station on the page, or `classify` the station's band.
2. Take the first entry of the box menu, or read the `classify` answer.
3. `job_start` the answer's `choice.job` as it stands: its job kind, centre, width and `params`.
4. Attach each entry of the answer's `attach` to the job it started.

   ```json
   {"op":"job_attach","kind":"rds_decode","job":"<wfm_demod job id>","language":null,"stream":null}
   ```

For `classify`, give the station's measured carrier as the centre, and about 200 kHz. It reads the
newest 2 s of the ring.

When a quick RDS decode proved the station, the answer is `wfm_demod` with `settled: proved`. It
carries `job.attach: ["rds_decode"]`, and the station's name in the `decode rds_decode: ...`
evidence line. On the page, the entry reads `Start wfm_demod here: ... + RDS (<summary>)`.

If the station's RDS did not decode in that time, the answer is `wfm_demod` as a best guess, with
`attach: []`. Attach the rider by hand in step 4 all the same.

On the CLI, step 4 is `zeta job attach --kind rds_decode --job <id>`. On the page, the choice
entry's Start does steps 3 and 4. A running `wfm_demod`'s menu also offers Send to, RDS.

## Check the result

- `job_list`: an `rds_decode` record whose `input` is the `wfm_demod` job, `running`.
- Its events carry `pi`, `ps` (the station's name) and `rt`, once the station sends them.
- The audio plays as before.
- On the page, the rider is drawn under its demodulator in the Jobs pane.

## Stop

`job_stop` on the `wfm_demod`. The rider ends `stopped` with it.

To keep the audio without RDS, `job_stop` the `rds_decode` job alone.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| The rider fails while the audio runs on | The rider reads the demodulator's channel. A retune moves it, and a retune under the mode row's `min_hz` (150 kHz) fails it. | Retune the demodulator to 150 kHz or wider. |
| `rds_decode` has a channel of its own | `rds_decode` started on its own (`job_start`, the Decode entry, Send to) is a second job, as before | Stop it, and attach it as a rider instead. To hear the station beside it, choose Send to, FM broadcast audio in its menu: that starts a `wfm_demod` of its own. |
| OnAir's RDS does not ride | A mode row's handler files never ride | Use the mode row's own decoder as the rider. |
| The rider loses frames | The rider is slower than its job. Its context counts the loss as `stream_in.lagged_frames`. | Lower the load on the host. |
| The node has no riders | A node built before riders existed knows none | Upgrade the node. |

## Related

- [Identifying signals](../concepts/identifying-signals.md): how `classify` chooses a job.
- [Modes and handlers](../concepts/modes-and-handlers.md): handlers and handler files.
