# Decode the modes only OnAir runs

Verified: test captures only

This page runs the eleven modes that only OnAir decodes, and opens the packets they write in Wireshark.

Eleven mode rows have no decoder of their own (`decoder: null`): `zigbee_decode`, `thread_decode`,
`wisun_decode`, `ble_decode`, `lorawan_decode`, `zwave_decode`, `wifi_decode`, `tetra_decode`,
`gsmr_decode`, `lte_decode` and `dvbs_ip_decode`. Only OnAir, through `onair-rx`, runs them. Their
point is the packets: a `packets` job writes them to a packet file for Wireshark.

A twelfth row, `dvbs_decode`, also has no decoder of its own. It reports a carrier's lock and
gives its transport stream, not packets, and it needs `onair-rx` 0.7.0: see
[Receive a DVB-S carrier](receive-dvb-s.md).

Each of these modes reads `ready` while the wrapper is there, and `unavailable` otherwise. An
unavailable mode gives the reason `no decoder of its own, and no handler for it is ready`, and the
missing program's line.

Each of the eleven packet rows carries `content: network_traffic`, and `dvbs_decode` carries
`broadcast`. Nothing reads this fact about the row
yet; it is there for a later policy. It shows on `modes_list`, in a job's context and in a packet
file's record.

## Before you start

1. Put `onair-rx` 0.6.0 on the operator's `PATH`, or name it with `ZETA_HANDLER_ONAIR_RX`.
2. Do this before you deploy a node build with these mode rows.
3. Run `zeta modes reload`, so the node reads the wrapper's version again.
4. Run `zeta handlers list`, and check that `onair` is `ready`.
5. Run `zeta modes show ble_decode`, and check that `onair` lists `packet` among its `outputs`.

0.6.0 is the least version that `handlers/onair.json` names. A mode row that is not ready says why
in `reason`. An older wrapper, or one whose version cannot be read, leaves these mode rows
`unavailable` with that reason: `onair-rx <version> is older than 0.6.0`. Their Decode entries are
greyed with it. Install 0.6.0, then run `zeta modes reload`. `dvbs_decode` alone needs 0.7.0:
with 0.6.0 it reads `onair-rx 0.6.0 is older than 0.7.0`, and the eleven rows here stay ready.

The wrapper needs no FFmpeg at run time. For DVB-S it sets `DECT2_NOGPU`, and OnAir prints one
stderr line to say its GPU decoder is off.

To check a mode row, run `zeta modes check <id> --strict`. It runs the mode row's check through
the handler the policy picks (`<id>@onair: ok`), on a generated test recording pair. Make the pairs
with `scripts/onair-fixtures.sh`, which needs `onair-gen` and `jq`. The pairs are megabytes, and
never committed.

## Steps

1. Tune the job's centre to the signal's channel. Every mode needs that channel at the centre.
2. Start the mode from the page, with the box menu's Decode entry, or with `job_start`:

   ```json
   {"op":"job_start","kind":"ble_decode","source":"<source>","center_hz":2426000000,"bandwidth_hz":2000000,"needs":["packet"]}
   ```

   On the CLI: `zeta job start --kind ble_decode --source <source> --center-hz 2426000000 --bandwidth-hz 2000000 --needs packet`.

3. Attach a `packets` job and open its file, as in [Capture packets for Wireshark](capture-packets-for-wireshark.md).

The Decode entry is greyed with the mode row's reason when nothing can run it. It is hidden when
the node does not list the mode row.

A mode row's band is the standard's own, across regions. The row's notes (`modes_show`) give the
source of the band. The mode rows built on a regional plan, and the wide ones, list no centres. For
those, give the centre you measured.

## Check the result

- The job's record names `handler: onair`.
- Its context carries `content: network_traffic`.
- Events appear on its feed.
- The packet file opens in Wireshark as the protocol in the table below.

With `onair-rx` moved aside, the mode rows read `unavailable` with the reason, and their Decode
entries are greyed.

## What each mode gives

| Mode row | One job reads | Events | Packets | Not decoded |
|---|---|---|---|---|
| `ble_decode` | one advertising channel (2402, 2426 or 2480 MHz) | a device: address, name, signal | Bluetooth LE | connections (not followed), other PHYs |
| `zigbee_decode`, `thread_decode` | one 802.15.4 channel at the centre | a frame: type, PAN, addresses | IEEE 802.15.4; Thread adds its own analysis | secured payloads (no key); the sub-GHz PHY is untested |
| `lorawan_decode` | every channel of one LoRaWAN regional plan inside 2 MHz | a packet: device address, spreading factor, frequency | LoRaWAN | payloads (no key) |
| `zwave_decode` | every channel of the region inside 2 MHz | a frame: home id, source node | Z-Wave (a user link type, below) | S0 and S2 payloads |
| `wisun_decode` | every channel of the Wi-SUN band plan inside 2 MHz | a frame: source address | Wi-SUN FAN | 200 and 300 kbit/s; encrypted frames stay so |
| `wifi_decode` | 20 MHz at one centre | a beacon, probe response or FILS discovery: BSSID, SSID | every good frame, as 802.11 with radiotap | the higher rates, encrypted data |
| `tetra_decode`, `gsmr_decode`, `lte_decode` | one carrier (TETRA and GSM-R 2 MHz, LTE 20 MHz) | a cell when first read and when what is known of it changes: identity and system information | the cell's broadcast channels, as GSMTAP over UDP | traffic, anything addressed to a terminal, paging |
| `dvbs_ip_decode` | one DVB-S or DVB-S2 carrier at the IF, 10 MHz | a status line: lock, standard, symbol rate, datagram count | whole IP datagrams from GSE, MPE and ULE | DVB-S2X, the transport stream itself, encrypted payloads |

The node loads and passes no key: frames are given as received.

A packet's time is the first sample of the block it was drained after. For TETRA, GSM-R, LTE and
DVB-S, it trails the frame by up to a stretch of input: up to 2.3 s for TETRA. The wrapper's
README gives each figure.

## One channel per job

Bluetooth LE, Zigbee and Thread read one channel. A second channel is a second job.

The wide modes take what the rate holds. Wi-Fi and LTE need 20 MHz, about 80 MB/s into the
wrapper. Start them only on a source that holds that rate without dropping. Read the node's
dropped-sample count, and look on its stderr for `input lagged, N frames skipped`.

## Cost

These figures come from the build host: 12 cores and a release node. A generated pair looped in
real time for 30 s, with no dropped input. The host was loaded by other builds, so they are upper
bounds. A host with two cores is unmeasured.

| Mode | `onair-rx` cores per job | Node cores per job |
|---|---|---|
| BLE | 0.15 | 0.29 |
| LoRaWAN | 0.24 | 0.08 |
| Zigbee | 0.58 | 0.28 |
| Thread | 0.57 | 0.28 |
| Z-Wave | 0.03 | 0.08 |
| Wi-Fi | 0.46 | 0.46 |
| Wi-SUN | 0.11 | 0.08 |
| TETRA | 0.10 | 0.08 |
| GSM-R | 0.51 | 0.08 |
| LTE | 1.08 | 0.45 |
| DVB-S IP | 1.02 | 0.25 |

## LTE

The wrapper does not keep real time at 20 MHz on the build host. So `lte_decode`'s entry passes
`--drop`. The receiver skips the 0.2 s blocks that arrive while it is busy, as it does live. It
decodes each block it takes whole. The handler takes 20 MHz and about 1.1 cores while a job runs,
even for a 1.4 MHz carrier.

`capture_decode` replays at real time, in blocks of 50 ms. On the build host, a replay of the
generated 20 MHz test recording (0.9 s, and 7.2 s of it looped) gave one event. That event held
the cell whole: MCC, MNC, TAC, cell identity, and SIBs 1 to 5. The wrapper dropped no input.

A block takes the wrapper about 2.8 s at 20 MHz, and it skips the blocks that come meanwhile. So
the wrapper reads a short replay from its first block. A feed faster than real time loses most of
its input.

## DVB-S IP is tried only when named

The `dvbs_ip_decode` mode row has no range or centre. So identify, `classify`'s candidates and a
watch's default modes pass over it. The mode row field `identify.when_named` sets this. Name it
(identify's `candidates`, a watch's `modes`), or start it by hand, and it runs anywhere.

The entry passes `--width $bandwidth_hz`, the job's band width. That bounds the receiver's
symbol-rate search.

## Z-Wave in Wireshark

OnAir writes Z-Wave as link type `USER1` (148). But 148 is the node's Mode S, so the node writes
Z-Wave packets as `USER2` (`LINKTYPE_USER2`, 149). Wireshark has no Z-Wave dissector of its own.

1. Run `onair-rx --lua > onair.lua`.
2. Load `onair.lua` as a Wireshark Lua plugin.
3. Open Preferences, Protocols, DLT_USER, Encapsulations Table.
4. Add an entry: DLT `User 2 (DLT=149)`, payload protocol `onair_zwave`.
5. Open a Mode S packet file, and check that it still reads as ZetaSDR Mode S.

> [!NOTE]
> These DLT_USER steps are untested in Wireshark. The dissector's name is confirmed from
> `onair-rx --lua`'s output.

The plugin also registers `onair_zwave` for USER1, as the node's `docs/wireshark/zetasdr.lua`
registers its Mode S dissector. With both loaded, which of the two Wireshark applies to USER1 is
unchecked. Hence step 5.

The other ten modes open as their own protocols, with no setup: 802.11 with radiotap, 802.15.4,
Bluetooth LE, LoRaWAN and GSMTAP.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| The Bluetooth LE event has no PDU type, channel or advertising data | The event is the device only: address, name, signal | Read the packet file, which has them. |
| A TETRA, GSM-R or LTE cell is quiet | The cell's line is not repeated while only the measured frequency, SNR or network time moves | Nothing: a steady cell is quiet. |
| Wi-SUN's last frames come late | Wi-SUN holds its last frames until the end of input. The wrapper flushes them then. | Nothing. |
| A receiver ignores a setting, such as Zigbee's sub-GHz PHY or Wi-Fi's rate | The receiver has no switch for it | See the wrapper's README and `UPSTREAM.md`. |

## Related

- [Run a second decoder beside a job](run-a-second-decoder.md): OnAir beside a mode's own decoder.
- [Capture packets for Wireshark](capture-packets-for-wireshark.md): the packet file.
- [Modes and handlers](../concepts/modes-and-handlers.md): how handlers serve a mode.
