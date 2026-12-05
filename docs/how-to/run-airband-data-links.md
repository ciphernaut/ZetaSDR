# Run airband data links as a set

Verified: live radio

This page runs ACARS on every VHF channel and VDL Mode 2 on one wide radio, with ADS-B on a second radio.

The set is `sets/airband.json`, a stored form of this recipe that the node checks. `set_start
airband` starts it, and `set_stop airband` takes it down.

## Before you start

- `set_list`: `airband` is listed, not `broken`, with its two roles.
- The role `wide` is a radio that captures 130.0-137.0 MHz at once, 8 MHz.
- The role `second` is 1090 MHz with 2.4 MHz.
- `source_list`: the radios have no rigid `holders` and no `pin` outside the set's bands. The page's elastic spectrum does not count.
- `modes_list`: `acars_decode` is `ready`.
- `vdl2_decode` needs dumpvdl2, and `adsb_decode` needs dump1090, on the node's host.

An `unavailable` mode row names the missing program and its package. A member whose mode row is
unavailable is `refused` at start, and the rest start. Without dump1090, the set still runs ACARS and
VDL2.

## Steps

1. Start the set. Map each role to a source of `source_list`, or to `null`.

   ```json
   {"op":"set_start","set":"airband","radios":{"wide":"b210","second":"hackrf"},"members":null,"replace":[]}
   ```

With `null`, the node picks the first free source for the role.

The set puts the ACARS channels and VDL2 under one lease decision. The lease is for the band that
bounds them: about 129.7-137.0 MHz, inside the b210's capture window. So nothing retunes between
members. ADS-B tunes the second radio itself.

## Check the result

- `set_list`: `running` names the sources, and each job is `running`.
- `source_list`: the wide radio's holders are the seven `acars_decode` jobs and the `vdl2_decode` job.
- `bank.dropped` stays 0.
- The Subjects tab lists one aircraft table across the links.

A `stream_tail` of an event stream for 10 s that sees no frame means that no message arrived in
those seconds. It does not mean a dead channel: traffic depends on the aircraft in range.

| Field | Links |
|---|---|
| `reg`, `flight`, `label`, `text` | ACARS |
| `icao` | VDL2 and ADS-B |
| `callsign`, `altitude_ft`, `lat`, `lon` | ADS-B |

## Stop

The set stops only the jobs it started:

```json
{"op":"set_stop","set":"airband"}
```

## With one radio

When `second` maps to the same source as `wide`, the node refuses the set as `other`, naming both
roles. The bands 130-137 MHz and 1090 MHz do not share a capture window. Use `members` to start `acars` and
`vdl2`, and start `adsb` later on its own.

The named set `airband_vhf` (`sets/airband_vhf.json`) is that one-radio form, stored. It has the
same two members on one role, `wide`. So one `set_start` with `members: null` starts it, and
`set_stop airband_vhf` takes it down.

`airband_vhf_and_sos` (`sets/airband_vhf_and_sos.json`) adds a `guard` member. That is `am_demod`
on 121.5 MHz, with 10 kHz to listen to. It needs a 16 MHz capture window instead of 8.

## Speech level

A set file can carry `speech_level` (`auto` or `off`) at its top. The members with vocoder speech
(DMR, P25, M17) start with it. A member can carry its own `speech_level`, which wins. See
`sets/README.md`.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| An ACARS channel is missing after a mode row change | The ACARS centres come from `band.centers_hz` of `modes_show acars_decode` | Read the centres from the mode row again. |
| A decoder stops decoding after a drag | A decoder's outline dragged on the waterfall is a `job_retune` off its channel | `job_retune` it back to the mode row's centre and band. |
| The start returns a `conflict` | The `conflict` names the role, the source and the holders, and starts nothing anywhere | Report it; the operator decides. `members` narrows the next request to what is free. |

## Related

- [Start a named set](start-a-set.md): the set commands.
- [Capture aircraft frames for Wireshark](capture-aircraft-frames-for-wireshark.md): ADS-B packets.
- [Sources and leases](../concepts/sources-and-leases.md): the lease decision and `conflict`.
