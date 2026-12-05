# Sources

This page lists the source kinds and their flags, and how jobs share, pin and take a source.

[Sources and leases](../concepts/sources-and-leases.md) explains the model: the capture window,
leases, pins and how the node decides a request.

## Source kinds and their flags

Every command takes the source flags of the node it opens, `zeta serve` included. With `--node`
they belong to the serving node and are rejected. Source ids are unique across the source flags.
The two federation flags, `--source-node` and `--source-vrt`, are under
[Federation](../how-to/federate-two-nodes.md).

`source list` shows each source's capability record: tuning range, `max_bandwidth_hz`, formats,
`remote` and `push`. All are `asserted`: taken from the device or the protocol, not measured.

| Kind | Flag | What it is |
|---|---|---|
| File | `--source-file ID=PATH.sigmf-meta` | A SigMF recording (`cf32_le`, `ci16_le` or `ci8`), replayed in real time and repeated |
| KiwiSDR | `--source-kiwi ID=HOST:PORT[/PASSWORD]` | A KiwiSDR: 0-30 MHz, one 12 kHz IQ channel |
| SoapySDR | `--source-soapy ID=ARGS` (`ARGS` such as `driver=hackrf,serial=...`) | A local device, `push` false (the node reads it) |

### KiwiSDR

- `max_bandwidth_hz` is 12000, so a wider job is refused `out_of_range` naming `bandwidth_hz`.
- It is `remote` and `push`. It connects on the first tune and holds one of the Kiwi's user slots
  while tuned. So a one-shot command holds the slot only while that process runs.
- The password is never printed. But like `--secret`, it is visible in `ps` to every user of the
  machine.
- Leave out `/PASSWORD` and set `ZETA_KIWI_PASSWORD_<ID>` instead. `ID` is upper-cased, with other
  characters as `_`, so `kiwi-0` reads `ZETA_KIWI_PASSWORD_KIWI_0`. The flag wins when both are
  given.
- The Kiwi's own position is the vantage of `origin_lookup`. It comes from the Kiwi's status when
  the Kiwi has GPS.
- `--source-position ID=LAT,LON[,ALT_M]` says where a source is when it does not report one. A
  source that does report one overrides it. So a Kiwi's lookups are cut to its own reach, not the
  station's.
- A `scan` on it is swept by the Kiwi's waterfall, one more user slot while it runs. See
  [Scan a span: On a KiwiSDR](../how-to/scan-a-span.md#on-a-kiwisdr).

### SoapySDR: the device arguments

These keys go in `ARGS`, beside the driver's own.

| Key | Meaning | Default |
|---|---|---|
| `gain=DB` | The opening gain. A `DB` outside the device's range refuses to attach the source, exit 1. A gain set with `source gain` is persisted and wins over `gain=` at the next start. | The driver's default |
| `ppm=N` | Corrects the device's frequency error by shifting the tuning (e.g. `driver=uhd,ppm=3.4`). The frequencies you read stay true. | — |
| `master_clock_rate=` | An explicit override of a UHD device's clock (e.g. `driver=uhd,type=b200,master_clock_rate=30.72e6`). It fixes the clock, and with it the range and the rates a request can get. | — |
| `bits=N` | The sample depth to run, in place of the one the source picks | The narrowest lossless depth that measures as wide as the widest |
| `settle_ms=N` | How long a tune takes to settle | 1 ms on a B2xx, 10 ms for a radio zeta has not measured |
| `usable=F` | The part of a capture the front end passes flat | 0.9 |
| `antenna=NAME` | The receive port, by the device's own name for it (a LimeSDR's `LNAW`, a B2xx's `RX2`) | The driver chooses, which is not always the port the antenna is on |
| `max_rate_hz=N` | Skips the link measurement at a start with no cached figures | — |

Gain starts at the driver's default and is changed live with `source gain`
([below](#pins-gain-and-the-capture-window)). A job centred exactly on the tuned frequency sees the
device's DC spike.

### SoapySDR: the radio worker

The driver runs in a `zeta soapy-worker` child that the node spawns (the same executable).

- A driver crash or a pulled cable faults the source and never ends the node. `source list` shows
  `fault`, and jobs on the source fail with `source <id>: <fault>`.
- The node respawns the worker. When the device is back, the node restores the input, the gain
  and the pin. It relaunches the jobs that failed with the fault, the `watch` and its decoders
  included.
- `source list` shows the child as `worker`: `pid`, `restarts`, `since_ns`, `transport`,
  `transport_dropped`, `starting`, `attachment`, `link_measure`.
- The transport's `format` is `cf32`, or `sc16` from a device whose samples are 16-bit, which the
  node converts.
- A device can be absent at startup. Or its worker can crash opening it, with UHD still releasing
  it from a node that stopped a moment before. The source then attaches faulted when an earlier
  start saw it. Else the flag is refused.
- A one-shot command that attaches a Soapy source starts a worker (and a UHD open), as it once
  opened the device in-process. `--soapy-in-process` keeps that path for diagnosing the worker
  (ignored with `--node`).

### SoapySDR: UHD rates

A UHD device is one with `driver=uhd` in `ARGS`, or a driver key such as `b200`.

- A UHD device reports its rate range for its current master clock. A B210 opens at 16 MHz.
- So at open the source asks for twice the reported maximum, and re-reads the range while it grows
  (at most three rounds). It then restores the previous rate.
- A B210 asserts `max_bandwidth_hz` 61440000, and a wide request raises its clock.
- The source asks for the smallest exact divisor of the master clock (`mcr / N`, `N` up to 512) that
  is at least the requested bandwidth. So the rate is an exact fraction of the clock.
- An actual rate below the band is retried once at the next rate up, then refused:
  `soapy: device gives <actual> Hz for <requested> Hz, below the <bandwidth_hz> Hz band`.
- The resampler is exact up to a reduced ratio of 2 048. Above that, it snaps the input rate to the
  nearest one within 1 000 ppm that reduces under it, with one stderr line per snap. Past that it
  refuses.

### SoapySDR: sample depths and the link measurement

A device's link can carry more than one sample depth (a B2xx: `sc16`, `sc12`, the lossy `sc8`).

- The source probes each depth at open. `source list` shows them as `capabilities.depths`, and the
  one in force as `depth`.
- The source runs the narrowest lossless depth that measures as wide as the widest, unless `bits=N`
  names another.
- A B210's 12 bits carry all its converter gives, in fewer bytes than 16. So 12-bit wins when it
  measured as wide as 16-bit.
- A start with no cached figures measures first. That takes about 70-110 s for a B210's three
  depths, with the host busy. The journal says so, and when it ended. `max_rate_hz=N` skips it.
- The figures are cached with the link's speed. So they are measured again by themselves only when
  the negotiated speed changed.
- `zeta source measure --source ID` drops the figures and measures again, about a minute with the
  host busy. On the page it is "Run link diagnostics", in the hover box under the radio's tab.
- `source measure` is a `conflict` naming the holders while a job or a pin holds the radio.
- The new figures govern tunes at once through `depth`, and are cached for the next start.
- `capabilities` is set once a run. The first hello of the run that differs from it replaces it;
  later ones leave it.

### SoapySDR: the receive input

`zeta source input --source ID --channel N --antenna NAME` changes the receive channel and port
while the node runs. The choice is one of `source list`'s `input.options`.

- No job restarts. The capture window has a short gap.
- The choice is kept and applied again at open.

## Taking a source from other jobs

```bash
./target/debug/zeta job start --kind adsb_decode --source b210 --center-hz 1090000000 \
    --bandwidth-hz 2400000 --replace job-1,job-2   # stops the named holders, then starts (under the gate)
./target/debug/zeta job start --kind spectrum --source b210 --center-hz 100000000 \
    --bandwidth-hz 2000000 --elastic               # never conflicts, follows retunes (spectrum only)
./target/debug/zeta source ensure --source b210 --center-hz 100000000 --bandwidth-hz 2000000 --replace job-1
./target/debug/zeta jobs stop --source b210   # every job on a source in one operation (no filter: every job; the page's spectrum stays)
```

- A `conflict` error names the holders and offers `retry with replace: [<ids>]`.
- `--replace` ids must hold that source as rigid leases.
- Naming an elastic job is the error `job <id> does not hold source <src>`. Nothing is stopped,
  and the elastic job keeps running.
- Elastic jobs are listed under `elastic` in `source list`.

> [!WARNING]
> Replace is not transactional. If a holder you did not name still conflicts, the jobs you named
> stay stopped.

Every applied op goes to `ops.log`, which `ops tail` reads. A restart restores each source's
capture window, then resumes its jobs in a fixed order. [The state directory](state-directory.md)
gives the log's fields and the resume order.

## Pins, gain and the capture window

```bash
./target/debug/zeta source pin --source b210 --center-hz 476918750 --bandwidth-hz 1000000 --replace job-1
./target/debug/zeta source unpin --source b210
./target/debug/zeta source gain --source b210 --db 45     # or --auto
```

### Pins

- `source pin` holds a source at a band as a rigid lease `pin:<source id>`. The leased bandwidth
  can round up to what the radio can capture.
- The pin is never a holder, and is not named in `--replace`.
- Jobs inside the band run without a retune.
- A start outside the band is a `conflict` whose options include `unpin source <id> (source_unpin)`.
  The options include "stop one of the holders" only when jobs hold the source.
- The pin is saved in `<state-dir>/sources/<id>.json`. It is restored before any job resumes
  ([the state directory](state-directory.md#what-a-restart-does-in-order) gives the order).
- One-shot commands restore pins too, as
  [the state directory](state-directory.md#servelock-and-one-shot-commands) says.
- `source unpin` on an unpinned source is an error.

### Gain

- `source gain` sets the receive gain in dB within the source's range. Its op is
  `source_set_gain { source, gain_db: number | null }`.
- `source_list.gain` reports `db`, `min_db`, `max_db`, `automatic`, `automatic_available`.
- `--auto` (`gain_db: null`) turns automatic gain on where the device has it.
- The setting is saved in the source record (`sources/<id>.json`, beside the pin). It is re-applied
  at the next start, where it wins over `gain=` in the device args.

### The capture policy

`source capture --policy fit|widest` (the op `source_set_capture`) chooses how wide the capture
window is when a job or a set tunes the free source.

| Policy | Capture window |
|---|---|
| `fit` (the default) | The narrowest rate that holds the job or the set |
| `widest` | The source's whole `max_bandwidth_hz` about the same centre. The page can then show the radio's full width beside the jobs, at the cost of running the source at its full rate. |

A capture window that jobs already hold moves only when asked:

- `source ensure --widen` retunes the source to a band that still holds every job. On the page it
  is the `widen capture to <W> MHz` button on a held radio.
- `source fit` is the way back: it narrows the capture window to the jobs again. On the page it is
  the radio tab's "Fit capture to jobs".

> [!WARNING]
> `source ensure --widen` restarts each job on the new capture window, under its id.

A resumed channel takes the shared bank: `job_context` names its `channel.path`, and
`source_list.bank` shows `bin_hz` and `consumers`.

Every transcript also goes to `transcripts.log`, and every event of every source to `events.log`.
[The state directory](state-directory.md#logs) gives their fields, their sizes, and the
`transcripts tail` and `events tail` commands that read them.

## Test recording outputs

The `gen_tone`, `gen_aprs` and `gen_pocsag` examples write the test recordings. Each job below
produces the output in the table.

```bash
cargo build -q -p zeta
cargo run -q -p zeta-dsp --features test-fixtures --example gen_aprs -- scratch/fx
cargo run -q -p zeta-dsp --features test-fixtures --example gen_pocsag -- scratch/fx
cargo run -q -p zeta-source-file --features test-fixtures --example gen_tone -- scratch/fx
Z=./target/debug/zeta
S="--state-dir scratch/state"

# aprs_decode, pocsag_decode, fm_demod, spectrum, measure on the tone, measure on the APRS fixture
$Z $S --source-file aprs=scratch/fx/aprs.sigmf-meta job start --kind aprs_decode --source aprs \
    --center-hz 144800000 --bandwidth-hz 12500 --then-tail 1,5000
$Z $S --source-file pocsag=scratch/fx/pocsag.sigmf-meta job start --kind pocsag_decode --source pocsag \
    --center-hz 148637500 --bandwidth-hz 12500 --then-tail 1,5000
$Z $S --source-file tone=scratch/fx/tone.sigmf-meta job start --kind fm_demod --source tone \
    --center-hz 100000000 --bandwidth-hz 12500 --then-tail 5,3000
$Z $S --source-file tone=scratch/fx/tone.sigmf-meta job start --kind spectrum --source tone \
    --center-hz 100000000 --bandwidth-hz 12500 --then-tail 1,3000
$Z $S --source-file tone=scratch/fx/tone.sigmf-meta job start --kind measure --source tone \
    --center-hz 100000000 --bandwidth-hz 12500 --then-tail 1,5000
$Z $S --source-file aprs=scratch/fx/aprs.sigmf-meta job start --kind measure --source aprs \
    --center-hz 144800000 --bandwidth-hz 12500 --then-tail 2,5000
$Z $S --source-file aprs=scratch/fx/aprs.sigmf-meta classify --source aprs \
    --start-ns 0 --end-ns 2000000000 --center-hz 144800000 --bandwidth-hz 12500
```

| Recording and job | Output |
|---|---|
| `aprs.sigmf-meta`, `aprs_decode`, 144.8 MHz, 12.5 kHz | One event: `src` VK3ABC, `dst` APRS, `info` `>hi`, `fcs_ok` true |
| `pocsag.sigmf-meta`, `pocsag_decode`, 148.6375 MHz, 12.5 kHz | One event: address 1234567, function 3, kind alpha, text "HELLO ZETA", 1200 baud |
| `tone.sigmf-meta`, `fm_demod`, 100 MHz, 12.5 kHz | `audio` frames of 4800 samples at 48000 Hz; the first frame peaks at 1.07 (a filter start-up transient), later frames at 0.40 (between 0.3 and 1.0) |
| `tone.sigmf-meta`, `spectrum`, 100 MHz, 12.5 kHz | One event: `size` 1024, `bin_hz` 46.875, `rows_per_s` 20, `floor_db` -190.63, `step_db` 0.5, `q` `[18, 21, 15, ...]` (the tone clips at 255 in the middle bins) |
| `tone.sigmf-meta`, `measure`, 100 MHz, 12.5 kHz | The tone is an unmodulated carrier: `label.name` is "carrier" (confidence 0.7, `snr_db` 157.4, `symbol_rate_baud` null) |
| `aprs.sigmf-meta`, `measure`, 144.8 MHz, 12.5 kHz | `symbol_rate_baud` 1200 in both records. The first second is "fsk" (audio tones 1125 Hz and 2203 Hz under fm), the next "fm" (rms deviation 894 Hz). The packet does not fill the window, so the label depends on the second measured |
| `aprs.sigmf-meta`, `classify`, 0 to 2 s | Layer 1 "fm" (0.6) and layer 2 "APRS" (1.0, "1 AX.25 frames with valid FCS; first VK3ABC>APRS") |

A broadcast station at 104.9 MHz on a B210 gives the outputs below, trimmed. The B210 sits behind a
node on the field host. `N` holds the node's address.

```bash
N="--node http://field-host:7979"   # ZETA_SECRET in the environment
$Z $N job start --kind wfm_demod --source b210 --center-hz 104900000 --bandwidth-hz 200000
$Z $N stream list
$Z $N stream tail --stream <id> --max-frames 3 --timeout-ms 8000
$Z $N job stop --job <id>
$Z $N classify --source b210 --center-hz 104900000 --bandwidth-hz 200000 --start-ns <t-2s> --end-ns <t>
$Z $N knowledge lookup --region AU --center-hz 104900000 --bandwidth-hz 200000
```

| Command | Output |
|---|---|
| `job start --kind wfm_demod` | `audio` frames at 48000 Hz, 786-787 samples each, with a peak of 0.32-0.50. List them with `stream list` and read them with `stream tail --stream <id> --max-frames 3 --timeout-ms 8000`. |
| `classify` over a 2 s span inside the ring's last 10 s | Layer 1 "wfm" (0.9, "... 19 kHz pilot +16.2 dB ..."). Layer 2 "FM Broadcast Radio" (1.0) and "CBET" (0.7, bandwidth off). |
| `knowledge lookup --region AU --center-hz 104900000 --bandwidth-hz 200000` | The signatures FM Broadcast Radio (87.5-108 MHz, 250 kHz, WFM), CBET and HD Radio (FM) |
