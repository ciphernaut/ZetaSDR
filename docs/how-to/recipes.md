# About the recipes

This page says what a recipe is, how the recipe pages are laid out, and how to add one.

## What a recipe is

A recipe is a named, repeatable setup of the node. It says which radio, which band and which jobs
to use. It also says how to check that the setup took, and how to take it down.

A set (`sets/*.json`, `set_list`, `set_start`) is the stored form of a recipe that the node can
check. A set names roles, never sources. A setup that is not a set yet lives on a recipe page as
text.

An agent that drives the node copies the operations from the recipe page. It does not derive the
setup from the field craft again each time. So two runs by two models give the same jobs. The agent
can be `zeta ask`, the MCP tools, or a Claude Code session.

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
- [Track drones with Remote ID](track-drone-remote-id.md)
- [Track vessels with AIS](track-vessels-with-ais.md)
- [Sweep a span wider than one capture](sweep-a-span-with-a-scan.md)

## Conventions

- The operations are the JSON forms the node takes ([OPERATING.md](../../OPERATING.md)), in the order to send them.
- Prose stays around the JSON blocks, never inside them. So a later loader can lift the blocks unchanged.
- `<source>` is an id from `source_list`. The examples name the field host's radios (`b210`, `hackrf`) where the recipe was verified there.
- Job ids come from the node's answers, never from the page.
- Every recipe starts with its check: read `source_list` and `job_list`.
- A rigid holder outside the recipe's band is a `conflict`, and the operator decides.
- Every recipe ends with the result to look for, and how to stop. Where the set has a filter, that is one `jobs_stop`.
- Running a recipe twice must not double anything. `plan_start` skips `existing` channels.
- A repeated `job_start` with the same band and job kind is refused as `duplicate`, naming the job. That is the right answer.
- To stop or replace a job that the recipe did not start is the operator's call.
- A recipe never carries `replace` ids. It reports a `conflict` with its holders.

The frequencies in a recipe are the mode rows' well-known centres, or the channels of a channel
plan. A signal found by hand is still fitted on its measured centre, never on a raster. The field
craft covers this under "Fitting a demod to a signal".

Each recipe page carries a status line under its title: `Verified: live radio` or `Verified: test
captures only`. `UAT.md` holds the detail of what has not run on air, under "Recipes not yet run
live".

## Add a recipe

1. Write one page in `docs/how-to/`, from the how-to template of the [style guide](../style.md#how-to).
2. Add it to [SUMMARY.md](../SUMMARY.md) and to the list above.
3. Open with the status line and a one-line lead that names the task.
4. Give the check, then the operations as JSON blocks, each with a sentence on why.
5. Give the result to look for, how to stop, and the troubleshooting.
6. Take frequencies from `modes_show` or `channel_plans`, and say so.
7. If the recipe cannot run live, say so in its status line and in `UAT.md`.

Step 6 means a change to a mode row does not strand the recipe.

## Related

- [The documentation style guide](../style.md#recipes): the recipe status line and template.
- [Start a named set](start-a-set.md): the stored form of a recipe.
- [Glossary: recipe](../reference/glossary.md#recipe).
