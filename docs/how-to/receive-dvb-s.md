# Receive a DVB-S carrier

Verified: test captures only

This page starts `dvbs_decode` on a radio: OnAir's receiver locking on a first-generation DVB-S
carrier through the `onair-rx` handler. The job reports what it measures, lists the carrier's
services, and decodes one with picture and sound.

The row has been proved on a generated carrier. It has not yet been run on a real one.

## Before you start

- A dish and an LNB (the dish's low-noise converter) with its power supply. The node provides
  neither.
- A radio that tunes the LNB's output, its intermediate frequency (IF), in L band.
- `onair-rx` 0.7.0 on the node's host, on the `PATH` or named by `ZETA_HANDLER_ONAIR_RX`. The
  steps are in [Decode the modes only OnAir runs](decode-modes-only-onair-runs.md).
- `zeta modes list` reading `dvbs_decode` `ready`.
- `ffmpeg` on the node's host, for pictures and sound.

The node holds no record of an LNB's local oscillator. The job's centre is the IF at the radio,
not the transponder's frequency.

## What the row gives a job

One job locks to the carrier nearest the centre of its band. The row runs only when named
(`identify.when_named`), so no identify, classify or watch tries it. Each event is one report of the lock.

| Field | What it is |
|---|---|
| `locked` | the error correction delivers |
| `standard` | `dvbs` while locked |
| `symbol_rate_baud` | the carrier's symbol rate, an integer, to 1 ksym/s |
| `code_rate` | the inner code's rate, such as `2/3` |
| `esno_db` | Es/N0 measured from the symbols |
| `mer_db` | a copy of `esno_db`: OnAir measures no MER of its own |
| `roll_off` | the filter's roll-off, such as `0.35` |
| `roll_off_source` | `measured` from the spectrum, or `assumed`: OnAir's default 0.35, used when the carrier is under 15 dB above the noise |
| `offset_hz` | the carrier's offset from the job's centre, an integer |
| `inverted` | the spectrum is inverted |
| `rs_clean`, `rs_corrected`, `rs_failed` | transport packets through the Reed-Solomon decoder since the decoder last started (a relock can start them again) |

An event comes at first lock (or after 2 s), then when `locked`, `standard`, `symbol_rate_baud` or
`code_rate` changes, and at least every 2 s. The measurements make no event of their own: each
rides on the next one. They are `esno_db`, `mer_db`, `roll_off` and its source, `offset_hz`,
`inverted` and the Reed-Solomon counts. An unlocked event carries `locked` alone. A climbing `rs_failed` is
reception too weak for the code rate.

The job also gives the carrier's transport stream to the node. Its context then lists the
services in `ts.services`, and its event stream carries a `services` event.

## A DVB-S2 carrier does not lock

The row is for first-generation DVB-S. The handler asks the receiver for DVB-S alone
(`--standard dvbs`). So a DVB-S2 carrier reads `locked: false`, and its events carry nothing else.

The row does not name a DVB-S2 carrier. If a strong carrier on the waterfall never locks, check
its published standard. A measurement row for DVB-S2 is not built.

## Limits

- **About 5.7 Msym/s.** The handler takes 10 MHz of IQ. A broadcast transponder runs at 22 to
  30 Msym/s and is out of reach.
- **First-generation DVB-S only.** A DVB-S2 carrier reads `locked: false`.

The carrier must lie inside the job's band.

## What the row stops at

The row gives lock, measurement, the service list, and pictures and sound of a service. Its
scope ends at the transport stream's tables and its broadcast services. It writes no packets and
decapsulates no IP datagram.

## Steps

1. Ask what the node found for the row:

   ```bash
   zeta modes list
   ```

2. Start the job by name. A carrier of 2 Msym/s fits in a band of 4 MHz:

   ```bash
   zeta job start --kind dvbs_decode --source <id> --center-hz <if_hz> \
     --bandwidth-hz 4000000
   ```

3. Read the events from the page, or from the job's streams:

   ```bash
   zeta job list
   zeta stream tail --stream <stream> --max-frames 10 --timeout-ms 30000
   ```

4. Wait for the job's context to list `ts.services`, then decode one service by its name or id:

   ```bash
   zeta job attach --kind service --job <id> --service "<name>"
   ```

The page's Video tab lists the carrier's services under its source and frequency, as for DVB-T.
Click one to watch it. The service job's picture and sound are its streams, as a DVB-T service's are.
A scrambled service, or one the node's `ffmpeg` cannot decode, is refused with the reason.

## Check the result

- With a carrier in the band, an event reads `locked true` and the `standard` `dvbs`.
- `symbol_rate_baud` and `code_rate` match the carrier's published values.
- The job's context lists the carrier's services in `ts.services`.
- An attached service shows a picture on the Video tab.
- With no carrier, events read `locked false`, or none come.

OnAir prints one line on stderr that its GPU decoder is switched off. That is expected.

## Check the mode row against its recording

The row is proved by a made-up carrier, not a real one. Its transport stream holds four
made-up services: `ZETA TEST 1`, `ZETA TEST 2`, `ZETA RADIO` and `ZETA SCRAMBLED`.

```bash
uv run modes/fixtures/make-dvbs-test.py --seconds 3
zeta modes check dvbs_decode --strict
```

Run both commands from the checkout, or with `ZETA_FIXTURES_DIR` set for both. The check reads
`dvbs_decode@onair: ok`. Without the capture or the program it fails under `--strict`, and reads
`skipped` without that flag.

The generator writes a QPSK 2/3 carrier of 1 Msym/s from the standard. The receiver stays locked
with the payload's randomisation wrong or I and Q swapped, so the capture does not prove the
orientation. A second, independent receiver has not decoded it.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `dvbs_decode` reads `unavailable` with `onair-rx <version> is older than 0.7.0` | the wrapper is older than this row needs | Install 0.7.0, then run `zeta modes reload`. The other OnAir rows run on 0.6.0. |
| `dvbs_decode` reads `unavailable` with `onair-rx: missing` | `onair-rx` is not on the host | Install it, then run `zeta modes reload`. |
| Events read `locked false` | no carrier inside the band, or the IF is wrong | Centre the job on the IF and widen the band to the carrier. |
| Events read `locked false` on a carrier that is there | the carrier is DVB-S2, if its published standard says so | The row cannot receive it. |
| No `ts.services` while `locked true` | the tables have not arrived yet | Wait a few seconds: the tables repeat. |

## Related

- [Decode the modes only OnAir runs](decode-modes-only-onair-runs.md): `dvbs_ip_decode` runs the same program for packets.
- [The licence page](../reference/licensing.md): why OnAir runs as its own process.
