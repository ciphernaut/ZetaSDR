# Track drones with Remote ID

Verified: test captures only

This page attaches `remote_id_decode` to a Wi-Fi or Bluetooth LE job, and reads the Remote ID
messages of the drones in reach.

`remote_id_decode` is a packet rider. It has no receiver and no decoder on the air. It reads the
packets of a parent job of `wifi_decode` or `ble_decode`, the two mode rows in its `rides` list.
Both parents run only through OnAir, by `onair-rx`.

Each drone's messages become one subject. Basic ID names the drone; Location, System and Operator
ID give its position, its operator and its flight.

## Before you start

- `onair-rx` 0.5.0 or later on the node's `PATH`. `zeta handlers list` shows OnAir `ready`.
- A source that can tune to 2.4 GHz.
- A running `zeta serve` (`zeta serve --listen 127.0.0.1:7979`): give each command `--node` with
  `http://127.0.0.1:7979`, or set `ZETA_NODE`. Both need the same `ZETA_SECRET`.
- `zeta modes show remote_id_decode`: `rides` lists `wifi_decode` and `ble_decode` in `with`.

## Steps

1. Start a parent job on one channel, asking for its packets.

   ```json
   {"op":"job_start","kind":"wifi_decode","source":"<source>","center_hz":2437000000,"bandwidth_hz":20000000,"needs":["packet"]}
   ```

   For Bluetooth LE, give one advertising channel, 2 MHz wide: 2402, 2426 or 2480 MHz.

   On the CLI: `zeta --node http://127.0.0.1:7979 job start --kind wifi_decode --source <source> --center-hz 2437000000 --bandwidth-hz 20000000 --needs packet`.

2. Attach the rider to the parent's id from `job_list` on the same node.

   ```json
   {"op":"job_attach","kind":"remote_id_decode","job":"<parent job id>","language":null,"stream":null}
   ```

   On the CLI: `zeta --node http://127.0.0.1:7979 job attach --kind remote_id_decode --job <id>`.

3. Read the rider's events, or the Subjects tab's `drones` subject.

## What an event carries

| Message | Fields |
|---|---|
| Basic ID | `uas_id`, `id_type` and `ua_type`: the drone's own name |
| Location | `status`, `heading_deg`, `height_type`, the speeds, the position and three altitudes |
| System | the operator's position, and the area's count, radius, ceiling and floor |
| Operator ID | `operator_id` and `operator_id_type` |

Each event names its message in `message_type` and carries `protocol_version`. The fields of the
other messages are absent. Authentication and Self-ID messages are not read.

A Wi-Fi beacon or probe response carries the messages in its vendor specific element: OUI
FA-0B-BC and type 0x0D. A NAN service discovery frame carries them in a service descriptor for
Open Drone ID's service id, 88-69-19-9D-92-09. A Bluetooth LE legacy advertisement carries one
message after its service data's UUID 0xFFFA and app code 0x0D.

One drone is one subject. A Location, System or Operator ID message carries no UAS ID of its own.
The rider remembers each transmitter's Basic ID for a minute, so every message from one drone
names its `uas_id`. A message from a transmitter with no Basic ID yet has `uas_id` null. A
session-ID Basic ID that arrives before the serial-number one keys that first event by the
session ID; later messages key on the serial. A parent retune or recovery restarts the rider's
cache, so Location messages carry no `uas_id` until the next Basic ID.

## Check the result

- The rider's record names the parent job in `input`, reads `running`, and holds no lease.
- Each drone is one subject, keyed by `uas_id`. A Location message with that key puts the drone
  on the map; one after a retune waits for the next Basic ID.
- A retune of the parent moves the rider with it, under the same id.
- A stop of the parent stops the rider.

## Check the mode row against its fixtures

```bash
zeta modes check remote_id_decode --strict
```

It reads `ok` when its three `pcap` cases pass: a Wi-Fi beacon, a NAN service discovery frame and
a Bluetooth LE advertisement. The files are `modes/fixtures/remote-id-wifi.pcap`,
`remote-id-nan.pcap` and `remote-id-ble.pcap`, and `make-remote-id-test.py` writes them.

The check starts its own scratch handler for the parent, which replays the case through the
node's `pcap-replay`. It needs no `onair-rx`, and it proves the parser and the attach path, not a
real parent.

## What is unverified

Remote ID has not been read from a real parent. `onair-rx` is not installed on the build host, so
no real Wi-Fi beacon, NAN frame or Bluetooth LE advertisement has reached the rider. The fixtures
follow the standard, and TShark reads them cleanly. The parser and the fixture writer are one
author's reading of it.

Whether `wifi_decode`'s real packets carry NAN action frames is unverified. NAN itself is covered
by a `pcap` case.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| The rider is refused `job <id> runs handler <h>, which gives no packets` | The parent runs a handler that gives events only | Start the parent with `needs: ["packet"]`, or attach to a parent that gives packets |
| `job_attach` is refused as a duplicate | One rider of a mode row per parent | Use the running rider, or stop it first |
| `job_start` of `remote_id_decode` is refused, naming `job_attach` | A row that rides packets cannot start on its own | Attach it to a parent |
| The parent mode row is `unavailable` | `onair-rx` is missing, or older than 0.5.0 | Install it, then run `zeta modes reload` |
| The parent gives packets and the rider gives no event | No Remote ID is on the air, or the parent's packets lack it | Open [the parent's packet file](capture-packets-for-wireshark.md) in Wireshark, and look for the Wi-Fi vendor element, the NAN service descriptor or the BLE service data |

## Related

- [Decode the modes only OnAir runs](decode-modes-only-onair-runs.md): the parent jobs.
- [Capture packets for Wireshark](capture-packets-for-wireshark.md): the parent's packet file.
- [Modes: `remote_id_decode`](../reference/modes.md#remote_id_decode): the row and its notes.
