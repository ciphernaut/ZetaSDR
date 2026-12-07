# Replay a stored capture

Verified: test captures only

This page runs a mode's decoder over a stored capture, with no radio.

`zeta capture decode --capture <id> --kind aprs_decode [--handler ID] [--packets]` replays a
stored capture into a mode's graph. It plays it once and in real time, with no radio and no lease.
Use it to check a decoder against a recording, or to compare two handlers on the same recording.

## Before you start

- A stored capture in `zeta capture list`, wide enough for the mode. The mode's own range error refuses a recording that is too narrow.
- To make one, record a burst capture of the band while it is busy.

`zeta capture list` gives each stored capture's id, centre, width, time and subjects.

## Steps

1. Start the replay with `capture_decode`.

   ```json
   {"op":"capture_decode","capture":"<capture id>","kind":"adsb_decode","handler":null,"packets":false}
   ```

2. Wait for the replay to end, and read its note.

The replay plays the whole recording once, in real time, from its first sample. The whole
recording is every stored capture that shares the capture's `set` field. Nothing is retuned or
leased, so live jobs are not disturbed.

On the CLI: `zeta capture decode --capture <id> --kind <mode> [--handler <h>] [--packets]`. On the
page: Explore's capture row, **Send to** and the mode's name. Modes that do not fit are greyed, with
their reason.

## Check the result

The replay ends `stopped`, with a note of how many events it decoded. `job_context.replay` names
the stored captures, and the radio that recorded them.

- A local `zeta capture decode` waits for the replay to end. It then prints its record, note included.
- With `--node`, it prints the job at once. `zeta job context --job <job id>` reads the note once the replay has ended.

A silent replay says that the decoder found nothing in that recording. It does not say that the
band is empty.

## Compare two handlers

1. Replay the same stored capture with `--handler dump1090`.
2. Replay it again with `--handler onair`.
3. Read each job's events and `N subjects`.

The page shows the replays of one recording as one group, whichever stored capture of the recording
each names. The group is titled from the recording's first stored capture. It is marked per handler,
as in [Compare two decoders](compare-two-decoders.md).

A replay of the same recording, mode and handler while one runs is a `duplicate`.

## Events and times

- A replay's events go only to the `replay` feed, never to a radio's feed.
- They are also written to `events.log`, marked `replay: true`, with the recording's time as the line's `t_ns`. `zeta events tail --job <job id>` reads them back, and `--replay` adds them to a read of every job.
- Every decoded event carries `replay: <capture>`.
- Its events carry the recording's own time in `t_ns`. Read it against the stored capture's `start_ns`, not the clock.

## Packets

`--packets` starts the packet capture before the first sample. A `packets` job attached to a
running replay would miss what was already decoded. The handler must output `packet`. Open the
packet file in Wireshark as in [Capture packets for Wireshark](capture-packets-for-wireshark.md).

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| A replay changes nothing at the station | A replay proves nothing live. It supersedes no signature, tallies nothing at the station and uploads nothing. | Nothing: this is by design. |
| The replay is gone after a restart | A replay never resumes | Run it again. |

## Related

- [Identify an unknown signal](identify-an-unknown-signal.md): record and classify stored captures.
- [Compare two decoders](compare-two-decoders.md): two handlers on a live band.
- [Glossary: stored capture](../reference/glossary.md#stored-capture).
