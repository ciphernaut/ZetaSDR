# Receive a DVB-S carrier

Verified: test captures only

This page starts `dvbs_decode` on a radio: OnAir's receiver locking on a first-generation DVB-S
carrier and reporting what it measures, through the `onair-rx` handler.

The row has been proved on a generated carrier. It has not yet been run on a real one.

## Before you start

- A dish and an LNB (the dish's low-noise converter) with its power supply. The node provides
  neither.
- A radio that tunes the LNB's output, its intermediate frequency (IF), in L band.
- `onair-rx` 0.6.0 on the node's host, on the `PATH` or named by `ZETA_HANDLER_ONAIR_RX`. The
  steps are in [Decode the modes only OnAir runs](decode-modes-only-onair-runs.md).
- `zeta modes list` reading `dvbs_decode` `ready`.

The node holds no record of an LNB's local oscillator. The job's centre is the IF at the radio,
not the transponder's frequency.

## What the row gives a job

One job locks to the carrier nearest the centre of its band. The row runs only when named
(`identify.when_named`), so no identify, classify or watch tries it. Each event is one report of the lock.

| Field | What it is |
|---|---|
| `locked` | the error correction delivers |
| `standard` | `dvbs`, `dvbs2` or `dvbs2x` while locked |
| `symbol_rate_baud` | the carrier's symbol rate, an integer, to 1 ksym/s |
| `code_rate` | the inner code's rate, such as `2/3` |
| `esno_db` | Es/N0 measured from the symbols |

An event comes at first lock, when a field changes and at least every 2 s. An unlocked event
carries `locked` alone.

## Read standard beside locked

The row is for first-generation DVB-S. A DVB-S2 carrier reads `locked: true` with
`standard: dvbs2`, because the program reports a lock on it. Read `standard` with `locked`.

Identify's proof is `locked` alone, so identify accepts a DVB-S2 carrier as proof for this row.
The page's summary line shows the standard.

## Limits

- **About 5.7 Msym/s.** The handler takes 10 MHz of IQ. A broadcast transponder runs at 22 to
  30 Msym/s and is out of reach.
- **First-generation DVB-S only.** A DVB-S2 carrier is named and measured, not received as one.

The carrier must lie inside the job's band.

## What the row stops at

Today the row gives lock and measurement only. Its scope ends at the transport stream's tables and
its broadcast services. It writes no packets and decapsulates no IP datagram. The service list,
pictures and sound are not built yet.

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

## Check the result

- With a carrier in the band, an event reads `locked true` and the `standard` `dvbs`.
- `symbol_rate_baud` and `code_rate` match the carrier's published values.
- With no carrier, events read `locked false`, or none come.

OnAir prints one line on stderr that its GPU decoder is switched off. That is expected.

## Check the mode row against its recording

The row is proved by a made-up carrier, not a real one:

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
| `dvbs_decode` reads `unavailable` | `onair-rx` is missing, or older than 0.6.0 | Install it, then run `zeta modes reload`. |
| Events read `locked false` | no carrier inside the band, or the IF is wrong | Centre the job on the IF and widen the band to the carrier. |
| `locked true` and `standard dvbs2` | the carrier is DVB-S2 | The row cannot receive it. Read the measurements as a measurement. |

## Related

- [Decode the modes only OnAir runs](decode-modes-only-onair-runs.md): `dvbs_ip_decode` runs the same program for packets.
- [The licence page](../reference/licensing.md): why OnAir runs as its own process.
