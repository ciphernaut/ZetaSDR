# Compare two decoders

Verified: test captures only

This page runs two handlers of one mode on one band, side by side.

## Before you start

- A mode with more than one ready handler. `modes_show <mode>` lists `handlers` with their `state`. An example is `adsb_decode`, with `dump1090` and `onair`.
- A radio on the mode's band.
- `job_list`: a running job of the mode, with a handler of its own.
- The other handler is `ready`, and none of the mode's jobs runs on it already. A second start is a `duplicate`.

## Steps

1. Start the sibling beside the running job, with that job's kind, source and band.

   ```json
   {"op":"job_start","kind":"adsb_decode","source":"<source>","center_hz":1090000000,"bandwidth_hz":2400000,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"speech_level":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":"onair","needs":[],"beside":"<job id>","choose":null}
   ```

   `kind`, `source`, `center_hz` and `bandwidth_hz` must equal the running job's: read them from its
   record's `tuning` in `job_list`. The op sends every field. Only the CLI's `--beside` fills these
   four in from the job. Nothing is retuned or stopped.

   On the CLI: `zeta job start --beside <job id> --handler onair [--needs packet]`.
   On the page: the job's menu, **Send to** and the handler's name. Handlers that cannot run are
   greyed, with their reason.

2. Leave both jobs running for the same length of time.
3. Read each job row's `N/min` and `N subjects` side by side.
4. Count the subjects that only one handler heard.

The page never compares the numbers for you.

## Check the result

`job_list`: both records carry the same `group`. On the page the two fold as one group. Each job
row shows its handler, `N/min` (events in the last 60 s) and `N subjects`.

In Subjects, an aircraft that both hear is one row and one marker:

- a field that only one handler gave is drawn in that handler's mark;
- a field the two give differently carries the `differs` mark;
- a legend under the heading names the sources.

## Move or stop

A retune from either member's menu moves the whole group, and keeps the ids. You stop each job on
its own. The stopped job's rows and marks stay.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| No jobs resume after a rollback | A node rolled back past this build cannot read the records, which carry `group` | Go forward to the newer build. See [Upgrade and roll back](upgrade-and-roll-back.md). |
| You want other marks | The marks' colours and styles come from the theme: `--c-handler-1..4` and `--handler-style-1..4` | Set them in a theme. `handlers` in `theme.json` pins a handler to a slot. |

## Related

- [Run a second decoder beside a job](run-a-second-decoder.md): what OnAir gives for each mode.
- [Replay a stored capture](replay-a-stored-capture.md): compare two handlers on one recording.
- [Themes](../reference/themes.md): the handler marks.
