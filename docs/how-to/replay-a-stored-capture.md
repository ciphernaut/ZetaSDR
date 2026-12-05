# Replay a stored capture

Verified: test captures only

This page shows how to run a mode's decoder over a stored IQ capture, with no radio.

`zeta capture decode --capture <id> --kind aprs_decode [--handler ID] [--packets]` replays a
stored IQ capture into a mode's graph, once and in real time, with no radio and no lease. It
checks a decoder against a recording, or compares two handlers on the same one.

It needs a capture in `zeta capture list` wide enough for the mode. A recording too narrow is refused by the mode's own range error.

## Capture

Record a burst capture of the band while it is busy, or use one already listed: `zeta capture list` gives each capture's id, centre, width, time and subjects.

## Replay

One op; the capture's whole set is played once, in real time, from its first sample, and nothing is retuned or leased, so live jobs are not disturbed.

```json
{"op":"capture_decode","capture":"<capture id>","kind":"adsb_decode","handler":null,"packets":false}
```

On the CLI: `zeta capture decode --capture <id> --kind <mode> [--handler <h>] [--packets]`. On the page: Explore's capture row, **Send to** and the mode's name (modes that do not fit are greyed with their reason).

## Read the note

The replay ends `stopped` with a note of how many events it decoded, and `job_context.replay` names the captures and the radio that recorded them. A local `zeta capture decode` waits for the replay to end and prints its record, note included; with `--node` it prints the job at once, and `zeta job context --job <job id>` reads the note once it has ended. A silent replay says the decoder found nothing in that recording, not that the band is empty.

## Compare two handlers

Replay the same capture once per handler (`--handler dump1090`, then `--handler onair`), and read each job's events and `N subjects`. The replays of one recording (whichever capture of its set each names) are one group on the page, titled from the set's first capture and marked per handler as in [Compare two decoders](compare-two-decoders.md). A replay of the same recording, mode and handler while one runs is a `duplicate`.

## Events and times

A replay's events go only to the `replay` feed, never a radio's feed or `events.log`; every decoded event carries `replay: <capture>`, and its events carry the recording's own time in `t_ns`: read it against the capture's `start_ns`, not the clock.

## Packets

`--packets` starts the packet capture before the first sample (attaching `packets` to a running replay would miss what was already decoded); open it in Wireshark as in [Capture packets for Wireshark](capture-packets-for-wireshark.md). The handler must output `packet`.

## Troubleshooting

A replay proves nothing live: it supersedes no signature, tallies nothing at the station and uploads nothing. It never resumes: after a restart, run it again.
