# Sources

This page lists the source kinds and their flags, and how jobs share, pin and take a source.

[Sources and leases](../concepts/sources-and-leases.md) explains the model: the capture window,
leases, pins and how the node decides a request.

## Source kinds and their flags

Every command takes the source flags of the node it opens (`zeta serve` included); with `--node`
they belong to the serving node and are rejected. Source ids are unique across the source flags
(the two federation flags, `--source-node` and `--source-vrt`, are under [Federation](../how-to/federate-two-nodes.md)).
`source list` shows each source's capability record: tuning range, `max_bandwidth_hz`, formats,
`remote` and `push`, all `asserted` (taken from the device or the protocol, not measured).

- **File**, `--source-file ID=PATH.sigmf-meta`: a SigMF recording (`cf32_le`, `ci16_le` or `ci8`)
  replayed in real time and repeated.
- **KiwiSDR**, `--source-kiwi ID=HOST:PORT[/PASSWORD]`: 0-30 MHz, one 12 kHz IQ channel
  (`max_bandwidth_hz` 12000, so a wider job is refused `out_of_range` naming `bandwidth_hz`).
  `remote` and `push`: it connects on the first tune and holds one of the Kiwi's user slots
  while tuned, so a one-shot command holds the slot only while that process runs. The password
  is never printed, but like `--secret` it is visible in `ps` to every user of the machine;
  leave out `/PASSWORD` and set `ZETA_KIWI_PASSWORD_<ID>` instead (`ID` upper-cased, other
  characters as `_`, so `kiwi-0` reads `ZETA_KIWI_PASSWORD_KIWI_0`). The flag wins when both
  are given. The Kiwi's own position, from its status when it has GPS, is the vantage of
  `origin_lookup`; `--source-position ID=LAT,LON[,ALT_M]` says where a source is when it does not
  report one (one that does overrides it), so a Kiwi's lookups are cut to its own reach, not the
  station's. A `scan` on it is swept by the Kiwi's waterfall, one more user slot while it runs
  (see [Scan a span: On a KiwiSDR](../how-to/scan-a-span.md#on-a-kiwisdr)).
- **SoapySDR**, `--source-soapy ID=ARGS` (`ARGS` such as `driver=hackrf,serial=...`): a local
  device, `push` false (the node reads it). Gain starts at the driver's default and is changed
  live with `source gain` (below); `gain=DB` in `ARGS` sets the opening gain (a `DB` outside the
  device's range refuses to attach the source, exit 1; a gain set with `source gain` is persisted
  and wins over `gain=` at the next start), and `ppm=N`
  (e.g. `driver=uhd,ppm=3.4`) corrects the device's frequency error by shifting the tuning (the
  frequencies you read stay true). A job centred exactly on the tuned frequency sees the device's
  DC spike.
  The driver runs in a `zeta soapy-worker` child the node spawns (the same executable), so a driver
  crash or a pulled cable faults the source (`fault` in `source list`, jobs on it fail with
  `source <id>: <fault>`) and never ends the node; the node respawns the worker, and when the device
  is back it restores the gain and the pin and relaunches the jobs that failed with the fault, the
  `watch` and its decoders included. `source list` shows the child as `worker` (`pid`, `restarts`,
  `since_ns`, `transport`, `transport_dropped`, `starting`, `attachment`, `link_measure`; the
  transport's `format` is `cf32`, or `sc16` from a device whose samples are 16-bit, which the node
  converts). A device absent at startup, or whose worker
  crashes opening it (UHD still releasing it from a node that just stopped), attaches faulted
  when an earlier start saw it, else the
  flag is refused. A one-shot command that attaches a Soapy source starts a worker (and a UHD open)
  like it once opened the device in-process; `--soapy-in-process` keeps that path for diagnosing the
  worker (ignored with `--node`).
  A UHD device (`driver=uhd` in `ARGS`, or a driver key such as `b200`) reports its rate range for its current master clock (a B210 opens
  at 16 MHz), so at open the source asks for twice the reported maximum, re-reads the range
  while it grows (at most three rounds) and restores the previous rate: a B210 asserts
  `max_bandwidth_hz` 61440000 and a wide request raises its clock. `master_clock_rate=` in
  `ARGS` (e.g. `driver=uhd,type=b200,master_clock_rate=30.72e6`) is an explicit override: it
  fixes the clock, and with it the range and the rates a request can get. Rates: the source asks
  for the smallest exact divisor of the master clock (`mcr / N`, `N` up to 512) at least the
  requested bandwidth, so the rate is an exact fraction of the clock; an actual rate below the
  band is retried once at the next rate up, then refused (`soapy: device gives <actual> Hz for
  <requested> Hz, below the <bandwidth_hz> Hz band`). The resampler is exact up to a reduced
  ratio of 2 048 and above that snaps the input rate to the nearest one within 1 000 ppm that
  reduces under it (one stderr line per snap); past that it refuses.
  A device whose link carries more than one sample depth (a B2xx: `sc16`, `sc12`, the lossy `sc8`)
  is probed at each at open, `source list` shows them as `capabilities.depths` and the one in force
  as `depth`, and the source runs the narrowest lossless one that measures as wide as the widest (a B210's 12 bits carry all its converter gives, in fewer bytes than 16, so 12-bit wins when it measured as wide as 16-bit) unless `bits=N` in `ARGS` names another.
  `settle_ms=N` in `ARGS` sets how long a tune takes to settle (1 ms on a B2xx, 10 ms for a radio
  zeta has not measured) and `usable=F` the part of a capture the front end passes flat (0.9).
  `antenna=NAME` picks the receive port by the device's own name for it (a LimeSDR's `LNAW`, a
  B2xx's `RX2`); without it the driver chooses, which is not always the port the antenna is on.
  `zeta source input --source ID --channel N --antenna NAME` changes the receive channel and port
  while the node runs, to one of `source list`'s `input.options`: no job restarts, the capture has
  a short gap, and the choice is kept and applied again at open. A
  start with no cached figures measures first (about 70-110 s for a B210's three depths, with the
  host busy; the journal says so and when it ended); `max_rate_hz=N` skips it. The figures are cached
  with the link's speed, so they are measured again by themselves only when the negotiated speed
  changed. `zeta source measure --source ID` (the page's "Run link diagnostics", in the hover box under the
  radio's tab) drops them and measures again, about a minute with the host busy; it is a `conflict`
  naming the holders while a job or a pin holds the radio. The new figures govern tunes at once
  through `depth` and are cached for the next start; `capabilities` is set once a run (the first
  hello of the run that differs from it replaces it, later ones leave it).

## Taking a source from other jobs

Taking a source from other jobs, and the node's ops log:

```bash
./target/debug/zeta job start --kind adsb_decode --source b210 --center-hz 1090000000 \
    --bandwidth-hz 2400000 --replace job-1,job-2   # stops the named holders, then starts (under the gate)
./target/debug/zeta job start --kind spectrum --source b210 --center-hz 100000000 \
    --bandwidth-hz 2000000 --elastic               # never conflicts, follows retunes (spectrum only)
./target/debug/zeta source ensure --source b210 --center-hz 100000000 --bandwidth-hz 2000000 --replace job-1
./target/debug/zeta ops tail --lines 20            # last applied ops (default 50), local state dir only
```

A `conflict` error names the holders and offers `retry with replace: [<ids>]`; `--replace` ids
must hold that source as rigid leases; naming an elastic job is the error `job <id> does not hold source <src>`, nothing is stopped and it keeps running. Replace is not transactional: if a holder you did not name still conflicts, the jobs you named stay stopped. Elastic jobs are listed under `elastic` in `source list`.
Every applied op is appended as one JSON line (the op's payload plus `t_ns`) to `<state-dir>/ops.log`
(a read-only op that succeeds, such as `source list` or `stream tail`, without its result),
rotated to `ops.log.1` past 8 MiB; `ops tail` reads it and is a usage error with `--node`. A restart
restores a source's capture (the band bounding its rigid jobs, when the radio can capture it),
resumes its jobs widest first, elastic after rigid and a scan last (it waits if they hold the radio), and re-expands a built-in graph if the
capture rate differs from the one recorded (`capture_rate_hz`).

## Pins, gain and the capture

Holding a capture, receive gain and transcripts:

```bash
./target/debug/zeta source pin --source b210 --center-hz 476918750 --bandwidth-hz 1000000 --replace job-1
./target/debug/zeta source unpin --source b210
./target/debug/zeta source gain --source b210 --db 45     # or --auto
./target/debug/zeta transcripts tail --lines 20 --job job-7   # default 50 lines, local state dir only
./target/debug/zeta events tail --lines 200 --protocol acars  # every job's events, local state dir only
./target/debug/zeta plans [--plan uhf_cb_au]     # channel plans with their channels and named groups expanded
./target/debug/zeta jobs stop --source b210   # every job on a source in one operation (no filter: every job; the page's spectrum stays)
./target/debug/zeta plan start --plan uhf_cb_au --kind fm_demod --source b210 --channels 1,2,5-8 --attach transcribe   # one lease decision, one job per channel
./target/debug/zeta plan start --plan uhf_cb_au --kind fm_demod --source b210 --group lower40_voice --attach transcribe   # a named group in place of --channels (jobs stop --plan P --group G stops it)
./target/debug/zeta mix start [--sources b210,hackrf]   # one audio stream of every demodulator (no lease, no transcript)
```

`source pin` holds a source at a band (the leased bandwidth may round up to what the radio can
capture) as a rigid lease `pin:<source id>` that is never a holder and is not named in `--replace`.
Jobs inside the band run without a retune; a start outside it is a `conflict` whose options include
`unpin source <id> (source_unpin)` (and "stop one of the holders" only when jobs hold the source).
The pin is saved in `<state-dir>/sources/<id>.json` and restored first on resume. One-shot
commands, read-only ones included, restore the pins and the gain of the sources they attach, so
even a one-shot `source list` tunes a pinned radio. `source unpin` on an unpinned source is an
error. `source gain` (the op `source_set_gain { source, gain_db: number | null }`) sets the
receive gain in dB within the source's range (`source_list.gain` reports `db`, `min_db`,
`max_db`, `automatic`, `automatic_available`); `--auto` (`gain_db: null`) turns automatic gain
on where the device has it. The setting is saved in the source record (`sources/<id>.json`,
beside the pin) and re-applied at the next start, where it wins over `gain=` in the device args.
`source capture --policy fit|widest` (the op `source_set_capture`) chooses how wide the capture
is when a job or a set tunes the free source: `fit`, the default, is the narrowest rate that
holds it; `widest` is the source's whole `max_bandwidth_hz` about the same centre, so the page
can show the radio's full width beside the jobs, at the cost of running the source at its full
rate. A capture jobs already hold moves only when asked: `source ensure --widen` (the page's
`widen capture to <W> MHz` button on a held radio) retunes the source to a band that still holds
every job and restarts each of them on it under its id; `source fit` (the radio tab's "Fit
capture to jobs") is the way back, narrowing the capture to the jobs again. A resumed channel takes the shared bank (`job_context` names its `channel.path`;
`source_list.bank` shows `bin_hz` and `consumers`). Every transcript event of an attached
`transcribe` job is also appended as one JSON line to `<state-dir>/transcripts.log` (`t_ns`, `job`,
`input`, `source`, `center_hz`, `bandwidth_hz`, `start_ns`, `end_ns`, `text`, `language`,
`dropped`, `error`; rotated to `transcripts.log.1` past 8 MiB); `transcripts tail` reads it and is a
usage error with `--node`. Every event of every job on a source (what the source's feed carries:
every decoded frame, detection or transcript, whether or not a page or a `stream tail` is open; an
`fft`'s rows stay out) is appended as one JSON line to `<state-dir>/events.log` (`t_ns`, `source`,
`job`, `channel`, `center_hz`, `bandwidth_hz`, `start_ns`, `end_ns` and the event itself under
`event`; rotated to `events.log.1` past 32 MiB); `events tail [--job ID] [--source ID]
[--protocol NAME]` reads it and is a usage error with `--node`.

## Test recording outputs

The `gen_tone`, `gen_aprs` and `gen_pocsag` examples write the test recordings. Run each job below
and compare its output with the table.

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
node on the field host. Put your own node's address in `N`.

```bash
N="--node http://field-host:7979"   # ZETA_SECRET in the environment
$Z $N job start --kind wfm_demod --source b210 --center-hz 104900000 --bandwidth-hz 200000
$Z $N stream list
$Z $N stream tail --stream <id> --max-frames 3 --timeout-ms 8000
$Z $N job stop --job <id>
$Z $N classify --source b210 --center-hz 104900000 --bandwidth-hz 200000 --start-ns <t-2s> --end-ns <t>
$Z $N knowledge lookup --region AU --center-hz 104900000 --bandwidth-hz 200000
```

- `job start --kind wfm_demod` makes
  `audio` frames at 48000 Hz, 786-787 samples each, with a peak of 0.32-0.50. List them with
  `stream list` and read them with `stream tail --stream <id> --max-frames 3 --timeout-ms 8000`.
- `classify` over a 2 s span inside the ring's last 10 s gives layer 1 "wfm" (0.9, "... 19 kHz
  pilot +16.2 dB ..."). It gives layer 2 "FM Broadcast Radio" (1.0) and "CBET" (0.7, bandwidth off).
- `knowledge lookup --region AU --center-hz 104900000 --bandwidth-hz 200000` lists the signatures
  FM Broadcast Radio (87.5-108 MHz, 250 kHz, WFM), CBET and HD Radio (FM).
