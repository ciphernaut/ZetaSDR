# Run airband data links as a set

Verified: live radio

This page shows how to run ACARS on every VHF channel and VDL Mode 2 in one capture of a wide
radio, with ADS-B on a second radio. The set is `sets/airband.json`, a stored form of this recipe
that the node checks: `set_start airband` starts it and `set_stop airband` takes it down.

## Before you start

`set_list`: `airband` is listed, not `broken`, with its two roles, `wide` (a radio that
captures 130.0-137.0 MHz at once, 8 MHz) and `second` (1090 MHz with 2.4 MHz). `source_list`: the
radios have no rigid `holders` and no `pin` outside the set's bands (the page's elastic spectrum
does not count). `modes_list`: `acars_decode` is `ready`; `vdl2_decode` needs dumpvdl2 and
`adsb_decode` needs dump1090 on the node's host (an `unavailable` row names the missing program and
its package). A member whose row is unavailable is `refused` at start and the rest go on: without
dump1090 the set still runs ACARS and VDL2.

## Start

One op; map each role to a source of `source_list`, or to `null` to let the node pick the
first free one.

```json
{"op":"set_start","set":"airband","radios":{"wide":"b210","second":"hackrf"},"members":null,"replace":[]}
```

The set puts the ACARS channels and VDL2 under one lease decision for the band that bounds them
(about 129.7-137.0 MHz, inside the b210's capture), so nothing retunes between members; ADS-B tunes
the second radio itself. With one radio only, map `second` to the same source and the set is
refused `other` naming both roles, since 130-137 MHz and 1090 MHz do not share a capture: use
`members` to start `acars` and `vdl2`, and `adsb` later on its own. The named set `airband_vhf`
(`sets/airband_vhf.json`) is that one-radio form stored: the same two members on one role, `wide`, so one `set_start`
with `members: null` starts it and `set_stop airband_vhf` takes it down. `airband_vhf_and_sos`
(`sets/airband_vhf_and_sos.json`) adds a `guard` member, `am_demod` on 121.5 MHz with 10 kHz to
listen to, in a 16 MHz capture instead of 8.
A set file can carry `speech_level` (`auto` or `off`) at its top, which the members with vocoder speech (DMR, P25, M17) start with, and a member can carry its own, which wins; see `sets/README.md`.

## Check the result

`set_list`: `running` names the sources and each job `running`. `source_list`: the
wide radio's holders are the seven `acars_decode` jobs and the `vdl2_decode` job, `bank.dropped`
stays 0. A `stream_tail` of an event stream for 10 s seeing no frame means no message arrived in
those seconds, not a dead channel: traffic depends on aircraft in range. Events carry `reg`,
`flight`, `label`, `text` (ACARS), `icao` (VDL2 and ADS-B) and `callsign`, `altitude_ft`, `lat`,
`lon` (ADS-B); the Subjects tab lists one aircraft table across the links.

## Stop

The set stops only the jobs it started:

```json
{"op":"set_stop","set":"airband"}
```

## Troubleshooting

The ACARS centres come from `band.centers_hz` of `modes_show acars_decode`; read them
from the row when it changes. A decoder's outline dragged on the waterfall is a `job_retune` off its
channel and stops decoding there: put it back with `job_retune` to the row's centre and band. A
`conflict` names the role, the source and the holders and starts nothing anywhere: report it, the
operator decides, and `members` narrows the next request to what is free.
