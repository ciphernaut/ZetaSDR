# Decode APRS on 2 m

Verified: test captures only

This page runs `aprs_decode` on the APRS frequency of the node's region, so stations appear as subjects on the map.

`zeta modes check` checks the mode row against a synthesised packet.

## Before you start

- `modes_show aprs_decode`: `state` is `ready`.
- `band.centers_hz` lists the centres. Take the one for where the node is:

  | Region | Centre |
  |---|---|
  | Europe | 144 800 000 Hz |
  | North America | 144 390 000 Hz |
  | Australia | 145 175 000 Hz |

- `source_list`: the source's capture window holds the centre. Or the source has no rigid `holders` and no `pin`, so the job can tune it.

## Steps

1. Start `aprs_decode`, 12.5 kHz wide, on your region's centre. The example uses the European centre.

   ```json
   {"op":"job_start","kind":"aprs_decode","source":"<source>","center_hz":144800000,"bandwidth_hz":12500,"deviation_hz":null,"sideband":null,"dwell_ms":null,"average":null,"bits":null,"method":null,"bin_hz":null,"audio_policy":null,"dwell_scale":null,"elastic":false,"replace":[],"handler":null,"needs":[],"beside":null,"choose":null}
   ```

## Check the result

`job_list`: the job is `running`. Each event is one AX.25 packet with `src`, `dst`, `info` and
`fcs_ok`. A packet with a position also carries `lat`, `lon` and `position`. The station then
appears in the Subjects table, keyed on `src`, and on the map.

No event within a minute or two means that no packet arrived, not that the channel is dead. In a
quiet area, a station can send one packet every few minutes.

## Stop

`job_stop` on the job.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| The start is refused as `duplicate`, naming a job | A job of the same job kind already runs on the same band | Use the running job. |

> [!NOTE]
> A station's packets say where it is and where it has been. The Subjects table and the map keep
> a track per callsign, so treat an export of them as personal data.

## Related

- [Capture packets for Wireshark](capture-packets-for-wireshark.md): keep the frames for Wireshark.
- [Modes](../reference/modes.md): the APRS mode row.
