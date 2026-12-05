# Track vessels with AIS

Verified: test captures only

This page runs `ais_decode` on both AIS channels in one 75 kHz capture window of one radio.

The channels are 161.975 MHz (channel A) and 162.025 MHz (channel B). The set is `sets/ais.json`.

## Before you start

- `set_list`: `ais` is listed, not `broken`, with one role, `radio`.
- The role `radio` is a radio that captures 161.9625-162.0375 MHz at once.
- `source_list`: that radio has no rigid `holders` and no `pin` outside the band.
- `modes_list`: `ais_decode` is `ready`. It is in-process, and needs no program.

## Steps

1. Start the set. Map the role to a source of `source_list`, or to `null` to let the node pick.

   ```json
   {"op":"set_start","set":"ais","radios":{"radio":"<source>"},"members":null,"replace":[]}
   ```

## Check the result

`set_list`: `running` names the source and two `ais_decode` jobs, both `running`.

Each event is one AIS message, keyed on its `mmsi`. Vessels appear in the Subjects table, one row
per vessel across both channels. Position reports put them on the map.

No event for some minutes means that no vessel in range sent one. It does not mean a dead channel.

## Stop

```json
{"op":"set_stop","set":"ais"}
```

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| A `watch` on these channels starts no decoder | An AIS message is one burst of about 27 ms, too short for a watch's detector to announce | Do not watch these channels to find AIS. Start the set. |
| A vessel heard on both channels draws two markers | The map keeps a track per job | Nothing. The Subjects table shows one row per vessel. |
| The channels are nearly empty | Away from shipping, there is little AIS traffic | Check the centres in `channel_plans` (`ais_vhf`). |

## Related

- [Start a named set](start-a-set.md): the set commands.
- [Watches and identify](../concepts/watch-and-identify.md): what a watch's detector announces.
