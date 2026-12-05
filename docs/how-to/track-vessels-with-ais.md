# Track vessels with AIS

Verified: test captures only

This page shows how to run `ais_decode` on both AIS channels (161.975 MHz, channel A, and
162.025 MHz, channel B) in one 75 kHz capture of one radio. The set is `sets/ais.json`.

## Before you start

`set_list`: `ais` is listed, not `broken`, with one role, `radio` (a radio that
captures 161.9625-162.0375 MHz at once). `source_list`: that radio has no rigid `holders` and no
`pin` outside the band. `modes_list`: `ais_decode` is `ready` (it is in-process and needs no
program).

## Start

One op; map the role to a source of `source_list`, or to `null` to let the node pick.

```json
{"op":"set_start","set":"ais","radios":{"radio":"<source>"},"members":null,"replace":[]}
```

## Check the result

`set_list`: `running` names the source and two `ais_decode` jobs, both `running`.
Each event is one AIS message keyed on its `mmsi`; vessels land in the Subjects table, one row
per vessel across both channels, and position reports put them on the map. No event for some
minutes means no vessel in range sent one, not a dead channel.

## Stop

```json
{"op":"set_stop","set":"ais"}
```

## Troubleshooting

Do not watch these channels to find AIS: a message is one burst of about 27 ms, too
short for a watch's detector to announce, so a `watch` there starts no decoder. Start the set. The
map keeps a track per job, so a vessel heard on both channels draws two markers. Away from
shipping the channels are nearly empty; the centres come from `channel_plans` (`ais_vhf`).
