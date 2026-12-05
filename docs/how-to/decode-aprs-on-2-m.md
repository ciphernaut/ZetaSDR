# Decode APRS on 2 m

Verified: test captures only

This page shows how to run `aprs_decode` on the APRS frequency of the node's region: stations
become subjects and their positions appear on the map. `zeta modes check` checks the row against
a synthesised packet.

## Before you start

`modes_show aprs_decode`: `state` `ready`, and `band.centers_hz` lists the centres,
144 800 000 Hz (Europe), 144 390 000 Hz (North America) and 145 175 000 Hz (Australia). Take the
one for where the node is. `source_list`: the source's capture holds it, or the source has no
rigid `holders` and no `pin`, so the job can tune it.

## Start

One op, 12.5 kHz wide; here the European centre.

```json
{"op":"job_start","kind":"aprs_decode","source":"<source>","center_hz":144800000,"bandwidth_hz":12500,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":[],"beside":null,"choose":null}
```

## Check the result

`job_list`: the job is `running`. Each event is one AX.25 packet with `src`, `dst`,
`info` and `fcs_ok`; a packet with a position also carries `lat`, `lon` and `position`, so the
station lands in the Subjects table, keyed on `src`, and on the map. No event within a minute or
two means no packet arrived, not a dead channel: a quiet area can send one every few minutes.

## Stop

`job_stop` on the job.

## Troubleshooting

A second start on the same band and kind is refused as `duplicate` naming the job.
A station's packets say where it is and where it has been: the Subjects table and the map keep a
track per callsign, so treat an export of them as personal data. To keep the frames for
Wireshark, see [Capture packets for Wireshark](capture-packets-for-wireshark.md).
