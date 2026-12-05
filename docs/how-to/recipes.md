# About the recipes

This page says what a recipe is, how the recipe pages are laid out and how to add one.

A recipe is a named, repeatable setup of the node: which radio, which band, which jobs, how to
check it took, how to take it down. Sets (`sets/*.json`, `set_list`, `set_start`) are the stored
form of a recipe the node can check: they name roles, never sources. A setup that is not a set yet
lives on a recipe page as text. An agent driving the node (`zeta ask`, the MCP tools, a Claude Code
session) copies the ops from the page instead of re-deriving the setup from field craft each time,
so two runs by two models give the same jobs.

## The recipes

- [Run airband data links as a set](run-airband-data-links.md)
- [Listen to UHF CB with transcription](listen-to-uhf-cb-with-transcription.md)
- [Watch for radiosondes, 400-406 MHz](watch-for-radiosondes.md)
- [Play RDS with the station you listen to](play-rds-with-a-station.md)
- [Capture packets for Wireshark](capture-packets-for-wireshark.md)
- [Capture aircraft frames for Wireshark](capture-aircraft-frames-for-wireshark.md)
- [Compare two decoders](compare-two-decoders.md)
- [Replay a stored capture](replay-a-stored-capture.md)
- [Run a second decoder beside a job](run-a-second-decoder.md)
- [Decode the modes only OnAir runs](decode-modes-only-onair-runs.md)
- [Decode APRS on 2 m](decode-aprs-on-2-m.md)
- [Track vessels with AIS](track-vessels-with-ais.md)
- [Sweep a span wider than one capture](sweep-a-span-with-a-scan.md)
- [Make your own theme](make-your-own-theme.md)

## Conventions

- Ops are the JSON forms the node takes ([OPERATING.md](../../OPERATING.md)), in the order to send
  them. Prose stays around the blocks, never inside them, so a later loader can lift the blocks
  unchanged.
- `<source>` is an id from `source_list`. The examples name the field host's radios (`b210`,
  `hackrf`) where the recipe was verified there. Job ids come from the node's answers, never from
  the page.
- Every recipe starts with its check (read `source_list` and `job_list`; a rigid holder outside the
  recipe's band is a `conflict` and the operator decides), ends with the result to look for and
  how to stop (one `jobs_stop` where the set has a filter). Running a recipe twice must not double anything: `plan_start` skips `existing`
  channels, and a repeated `job_start` with the same band and kind is refused as `duplicate`
  naming the job, which is the right answer.
- Stopping or replacing a job the recipe did not start is the operator's call. A recipe never
  carries `replace` ids; a `conflict` is reported with its holders.

The frequencies in a recipe are the mode rows' well-known centres or a plan's channels. A signal
found by hand is still fitted on its measured centre (field craft, "Fitting a demod to a signal"),
never on a raster.

Each recipe page carries a status line under its title: `Verified: live radio` or `Verified: test
captures only`. The detail of what has not run on air is in `UAT.md`, under "Recipes not yet run
live".

## Add a recipe

Write one page in `docs/how-to/` and add it to [SUMMARY.md](../SUMMARY.md) and the list above.
Open with a one-line intent and the status line. Then give a check, the ops as JSON blocks with a
sentence each on why, the result to look for, how to stop, and the troubleshooting. Take
frequencies from `modes_show` or `channel_plans` and say so, so a row change does not strand the
recipe. A recipe that cannot run live says so in its status line and in `UAT.md`.
