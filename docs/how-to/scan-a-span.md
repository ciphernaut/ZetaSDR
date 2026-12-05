# Scan a span

This page shows how to sweep a span wider than one capture with a `scan` job, and how to read its rows.

## A stepped scan

`scan` sweeps a span wider than one capture: `job start --kind scan --center-hz C
--bandwidth-hz W` steps the source across `C ± W/2` in captures of the source's whole
`max_bandwidth_hz`, each step advancing by the capture's usable part (`usable_fraction`: 0.9 on a
SoapySDR device, `usable=F` in its args to change it, 1.0 on the other kinds; a span no wider than
that is one step), takes 20 ms of samples on each step (`--dwell-ms`, 1-5000, never under four FFT
frames), and emits one v2 spectrum row per step (frame `channel` `scan/<step>`, the row's
`center_hz` that step's), wrapping until stopped; a step is moved so its capture stays inside
the radio's tuning range. The sweep is paced by the radio, not by a sleep: the step tunes, waits
for the samples of its dwell (a source delivers only samples taken after the tune settled) and
tunes on while the FFT of the step runs beside it. Its cost is in the job context, `scan.timing`
(`sweep_ms`, the median `step_ms`, `tune_ms`, `slow_tunes`, `skipped`, `fft_wait_ms`, `hz_per_s`),
refreshed about once a second, so the sweep time is read there rather than counted from steps. A stepped scan time-shares the radio
but never blocks anything: while it steps it holds a lease on its whole span (`source_list` shows it
as holder and the step it is on as `current`), and that lease gives way. Any other request on the
source (a rigid or elastic `job_start`, `source_ensure`, `source_pin`, `job_retune`, a plan or set
start, `source_measure`, another stepped scan) is granted as if the scan were not there, and no job is
stopped: the scan stops tuning and waits, still `running`, with `context.scan.waiting` saying who holds
the source (`source <id> is held by <kind> <id>, ...`, `pin` for a pin; `null` while it steps) and
`timing` keeping its last figures; `source_list` lists it under `scans_waiting`, not `holders`. It
takes the source back by itself, starting a new sweep, as soon as no rigid job, no pin and no other
scan holds it (woken by the release, with a 5 s retry behind that), and then stops the elastic jobs as
its start does. A stepped scan started on a held radio returns its id and waits the same way; with
`--replace` naming the holders it stops them and steps at once. Stopping a scan frees the source and
leaves `current` at the last step (a source that sweeps for itself is the exception, below). The UI's context menu has "Scan this span"; in scan mode the waterfall's axis spans
the scan and each row paints its step's segment of a new column, so a sweep fills in
progressively.

## Two grids and the masks

Sweeps alternate between two step grids a quarter step apart (even sweeps use the steps above,
odd sweeps shift every centre down by a quarter step, with at most one more step), so a step's
centre and its edges in one sweep fall a quarter of the way into a row of the next: read two
consecutive sweeps. On a local hardware receiver each row masks its centre notch (`notch_hz`,
50 kHz) and its outer edges that the usable fraction leaves unused (`edge_mask`, `(1 - u) / 2` of
the bins each side for the usable fraction `u`: 0.05 on a SoapySDR device; keep it under
`(1 - u) / 2 + u / 8`, 0.1625 at 0.9 and 0.125 at 1.0, or the two grids' masks overlap); the row carries `masked: [[lo, hi], ...]` (bin index ranges, `hi`
exclusive), which are no data rather than low power. A one-step scan does not alternate and gets
no edge mask (no other sweep could fill it in). The job context's `scan.alternate` (`shift_hz`,
`steps_shifted`) and `scan.mask` (the values in force) report both, and `graph get`, an edit of
the scan's `fft` node (`notch_hz`, `edge_mask`) and `graph put` changes the mask.

## The look: dwell, averaging and depth

The look is the operator's: `--dwell-ms` (valid samples per step) and `--average N` (1-64: each row is
the mean of that step's last N sweeps, counted per grid; a row's `sweeps` says how many so far). The
default (20 ms, no averaging) is the fastest sweep and catches a burst; 20 ms averaged over 16 sweeps
lowers the noise ripple as one 320 ms dwell does while every step is still visited each sweep; a
250 ms dwell sees a faint steady signal in one look. The page's scan row has a select for these
(fast, averaged, long look) and shows the last sweep's time. `--bits N` (one of `capabilities.depths`
in `source list`) holds the source's link at that sample depth for the scan and steps at that depth's
width, putting the source's own depth back at the end: at 8 bits a weak signal beside a strong one in
the same capture is lost in quantisation noise, so it is a coarse survey of occupancy, never the
default and never for faint signals. Such a scan (a lossy depth, or any other than the one in force)
changes what every holder gets, so it does not give way: it is granted only as the source's sole
holder (else the usual `conflict` naming the holders), and a job started beside it is a `conflict`
naming it.

## A source that sweeps for itself

A source that sweeps for itself (`capabilities.sweep` in `source list`: `null` for a source that cannot,
else `min_hz`, `max_hz`, `bin_hz_min`, `rows_per_s_max` and `calibrated`; a KiwiSDR's waterfall is the
first) sweeps a scan's span itself when `capabilities.sweep` holds it: `context.scan.method` is `source`,
the scan takes no lease and no IQ, leaves the source's capture and its holders alone (a demodulator on the
Kiwi plays on), and `source list` lists it under `sweeps`, not `holders`. `--method stepped` forces the
stepped scan and `--method source` never steps. `--bin-hz` asks the source for a bin width (it picks its
zoom and step count; the default is the coarser of 6 kHz and the source's `bin_hz_min`), `--dwell-ms` and
`--average` apply to the source's rows, and `--bits` beside `--method source` or `--bin-hz` is refused
(`bits applies to a stepped scan`). `--replace` on a scan is honoured only if the scan has to step: a
scan the source sweeps for itself stops nothing; if a refusal makes the scan step, the named jobs are
stopped before it takes the radio; `--method source` with `--replace` is refused (`replace applies to a
stepped scan`). Pass `--replace` only when a `conflict` named those holders. The job context of a
`source` scan holds `method`, `steps`, `step_hz`, `bin_hz`, `dwell_ms` (`dwell_ms_asked`), `average`
(`average_asked`), `alternate`, `mask`, `calibrated`, `waiting` and `timing` (the stepped scan's keys
and `rows_per_s`, the rows a second since the last write, which is what to read for a one-view sweep;
rewritten at most once a second, re-aims included), and has no `rate_hz` and no `bits`; while it is `waiting` it holds only `method`, `mask`, `calibrated` and `waiting` (the plan's
keys arrive when the source grants the sweep, `timing` after its first sweep); a row's `calibrated` says its levels are absolute dBm, which a local radio's rows are not, so
never compare levels across the two. A sweep a source refuses at a first start makes the scan step, and
`scan.fallback` says why; when the source's IQ channel is held the stepped scan waits for it. A scan that ran as `source` and is restarted (a node restart, a `graph_put`, a look
change) never steps: refused then, it stays up with `scan.waiting` and the reason, and asks again after
1, 2, 4, 8 and 16 s, then every 16 s. A source's sweep start is bounded at 5 s (`sweep start timed out`
reads as a refusal). The page's "Scan this span" asks for a scan whoever holds the source's IQ channel.

## Moving a source scan

A `source` scan is moved with `job retune --job ID --center-hz C --bandwidth-hz B [--bin-hz N]`: the
source re-aims its running sweep (a Kiwi on its open waterfall socket: one view command, no reconnect)
and the job keeps its id, its stream and its `timing`; `tuning` and `context.scan` follow the new plan,
the averages start again (`sweeps` from 1), and a source that cannot re-aim has its sweep ended and a new
one asked for under the same id. A span outside `capabilities.sweep` is refused naming its range and
`--replace` is refused; a stepped scan is still not retunable. A span that fits one view is one step
that holds still (`alternate` is `null`), so a Kiwi sends a row every waterfall frame, about 23 a second,
at any zoom.

## On a KiwiSDR

On a KiwiSDR the sweep is its waterfall stream ([the KiwiSDR waterfall stream](../reference/kiwi-waterfall.md)): one more user slot of the
Kiwi's own while the scan runs and none otherwise, calibrated dBm rows, the zoom and the step count
following `bin_hz`, the whole 0-30 MHz about once a second at the default, the first pixels of each view
masked. A refusal carries the Kiwi's reason: `too_busy` (no waterfall channel free), a bare close (all
slots taken), `exclusive_use` (a locked Kiwi), or the second socket refused on a Kiwi that allows one
connection per address. The Kiwi has one waterfall connection to the node, so a second scan on it runs
stepped or is a `conflict`. A `--source-node` source does not forward a far source's sweep (a scan on it
steps), so run the same version on both ends of a `--source-node` pair and upgrade them together.

## An example on a B210

```bash
Z="./target/release/zeta --node http://field-host:7979"   # ZETA_SECRET set
$Z job start --kind scan --source b210 --center-hz 500000000 --bandwidth-hz 1000000000
# the B210's whole range in 27.648 MHz steps (0.9 of its measured 30.72 Msps); read the sweep time
$Z job context --job <scan job>      # scan.timing.sweep_ms, scan.steps, scan.step_hz
$Z job start --kind measure --source b210 --center-hz 95300000 --bandwidth-hz 200000
# granted: the scan gives way
$Z job context --job <scan job>      # scan.waiting: "source b210 is held by measure <job>"
$Z job stop --job <measure job>      # the scan takes the radio back: scan.waiting null
```
