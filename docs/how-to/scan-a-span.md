# Scan a span

This page sweeps a span wider than one capture window with a `scan` job, and reads its rows.

[Sweep a span wider than one capture](sweep-a-span-with-a-scan.md) is the short recipe. This page
holds the options and the details.

## Before you start

- A source. `source list` shows its `max_bandwidth_hz`, its `capabilities.sweep` and its `capabilities.depths`.
- Rigid holders on the source do not block a stepped scan. It starts and waits.

## Steps

1. Start the scan on the span's centre `C` and width `W`: `job start --kind scan --center-hz C --bandwidth-hz W`.
2. Read the sweep time in the job context: `scan.timing.sweep_ms`.
3. Stop the scan with `job stop` when you are done.

On the page, the context menu has "Scan this span". In scan mode, the waterfall's axis spans the
scan. Each row paints its step's segment of a new column, so a sweep fills in progressively.

## Check the result

- The job context's `scan.method` is `stepped` or `source`.
- `scan.timing` holds the sweep's figures, and `scan.waiting` is `null` while the scan steps.
- `source_list` shows the stepped scan as a holder, and the step it is on as `current`.

## How a stepped scan steps

The scan steps the source across `C ± W/2`, in capture windows of the source's whole `max_bandwidth_hz`.

- Each step advances by the capture window's usable part, `usable_fraction`.
- `usable_fraction` is 0.9 on a SoapySDR device, and 1.0 on the other source kinds. `usable=F` in the device's args changes it.
- A span no wider than the usable part is one step.
- Each step takes 20 ms of samples. `--dwell-ms` (1-5000) changes it, but never under four FFT frames.
- Each step emits one v2 spectrum row. The frame's `channel` is `scan/<step>`, and the row's `center_hz` is that step's.
- The scan wraps until you stop it.
- The node moves a step so that its capture window stays inside the radio's tuning range.

The radio paces the sweep, not a sleep. The step tunes, then waits for the samples of its dwell. A
source delivers only samples taken after the tune settled. The scan tunes on while the step's FFT
runs beside it.

The job context's `scan.timing` holds the cost: `sweep_ms`, the median `step_ms`, `tune_ms`,
`slow_tunes`, `skipped`, `fft_wait_ms` and `hz_per_s`. It is refreshed about once a second. Read
the sweep time there, rather than count it from the steps.

## A stepped scan gives way

A stepped scan time-shares the radio, but never blocks anything. While it steps, it holds a lease
on its whole span, and that lease gives way.

The node grants any other request on the source as if the scan were not there, and stops no job.
Such a request is any of these:

- a rigid or elastic `job_start`;
- `source_ensure`, `source_pin` or `job_retune`;
- a channel plan or set start;
- `source_measure`;
- another stepped scan.

The scan then stops tuning and waits, still `running`:

- `context.scan.waiting` says who holds the source: `source <id> is held by <kind> <id>, ...`, or `pin` for a pin. It is `null` while the scan steps.
- `timing` keeps its last figures.
- `source_list` lists the scan under `scans_waiting`, not `holders`.

The scan takes the source back by itself, and starts a new sweep. It does so as soon as no rigid
job, no pin and no other scan holds the source. The release wakes it, with a 5 s retry behind that.
It then stops the elastic jobs, as its start does.

A stepped scan started on a held radio returns its id, and waits the same way. With `--replace`
naming the holders, it stops them and steps at once.

Stopping a scan frees the source, and leaves `current` at the last step. A source that sweeps for
itself is the exception, below.

## Two grids and the masks

Sweeps alternate between two step grids a quarter step apart:

- even sweeps use the steps above;
- odd sweeps shift every centre down by a quarter step, with at most one more step.

So a step's centre and its edges in one sweep fall a quarter of the way into a row of the next.
Read two consecutive sweeps.

On a local hardware receiver, each row masks two parts:

| Mask | Field | Width |
|---|---|---|
| The centre notch | `notch_hz` | 50 kHz |
| The outer edges that the usable fraction leaves unused | `edge_mask` | `(1 - u) / 2` of the bins each side, for the usable fraction `u`: 0.05 on a SoapySDR device |

Keep `edge_mask` under `(1 - u) / 2 + u / 8`: 0.1625 at 0.9, and 0.125 at 1.0. Above that, the two
grids' masks overlap.

The row carries `masked: [[lo, hi], ...]`, as bin index ranges with `hi` exclusive. A masked range
is no data, not low power. A one-step scan does not alternate, and gets no edge mask: no other sweep
could fill it in.

The job context reports both. `scan.alternate` gives `shift_hz` and `steps_shifted`. `scan.mask`
gives the values in force. To change the mask, run `graph get`, edit the scan's `fft` node
(`notch_hz`, `edge_mask`), and run `graph put`.

## The look: dwell, averaging and depth

The operator chooses the look:

- `--dwell-ms`: the valid samples per step.
- `--average N` (1-64): each row is the mean of that step's last N sweeps, counted per grid. A row's `sweeps` says how many so far.

| Look | Settings | What it shows |
|---|---|---|
| Fast (the default) | 20 ms, no averaging | The fastest sweep. It catches a burst. |
| Averaged | 20 ms, averaged over 16 sweeps | Lowers the noise ripple as one 320 ms dwell does, while it still visits every step each sweep. |
| Long look | 250 ms dwell | A faint steady signal, in one look. |

The page's scan row has a select for these looks, and shows the last sweep's time.

`--bits N` holds the source's link at that sample depth for the scan. N is one of
`capabilities.depths` in `source list`. The scan steps at that depth's width, and puts the source's
own depth back at the end.

At 8 bits, a weak signal beside a strong one in the same capture window is lost in quantisation
noise. So a scan at a lossy depth is a coarse survey of occupancy. It is never the default, and
never for faint signals.

> [!WARNING]
> A scan at a lossy depth, or at any depth other than the one in force, changes what every holder
> gets. So it does not give way. The node grants it only as the source's sole holder, else the usual
> `conflict` naming the holders. A job started beside it is a `conflict` naming it.

## A source that sweeps for itself

`capabilities.sweep` in `source list` is `null` for a source that cannot sweep for itself. Else it
holds `min_hz`, `max_hz`, `bin_hz_min`, `rows_per_s_max` and `calibrated`. A KiwiSDR's waterfall is
the first such source.

When `capabilities.sweep` holds the scan's span, the source sweeps the span itself:

- `context.scan.method` is `source`;
- the scan takes no lease and no IQ;
- it leaves the source's capture window and its holders alone, so a demodulator on the KiwiSDR plays on;
- `source list` lists it under `sweeps`, not `holders`.

| Flag | Effect on a scan |
|---|---|
| `--method stepped` | Forces the stepped scan. |
| `--method source` | Never steps. |
| `--bin-hz` | Asks the source for a bin width. The source picks its zoom and step count. The default is the coarser of 6 kHz and the source's `bin_hz_min`. |
| `--dwell-ms`, `--average` | Apply to the source's rows. |
| `--bits` beside `--method source` or `--bin-hz` | Refused: `bits applies to a stepped scan`. |
| `--replace` | Honoured only if the scan has to step. A scan the source sweeps for itself stops nothing. If a refusal makes the scan step, the named jobs stop before it takes the radio. |
| `--method source` with `--replace` | Refused: `replace applies to a stepped scan`. |

Pass `--replace` only when a `conflict` named those holders.

### The job context of a source scan

The job context of a `source` scan holds `method`, `steps`, `step_hz`, `bin_hz`, `dwell_ms`
(`dwell_ms_asked`), `average` (`average_asked`), `alternate`, `mask`, `calibrated`, `waiting` and
`timing`. It has no `rate_hz` and no `bits`.

- `timing` holds the stepped scan's keys, and `rows_per_s`: the rows a second since the last write. For a one-view sweep, read `rows_per_s`.
- `timing` is rewritten at most once a second, re-aims included.
- While the scan is `waiting`, the context holds only `method`, `mask`, `calibrated` and `waiting`.
- The sweep's keys arrive when the source grants the sweep, and `timing` after its first sweep.

A row's `calibrated` says that its levels are absolute dBm. A local radio's rows are not. So never
compare levels across the two.

### When the source refuses

- A sweep that the source refuses at a first start makes the scan step. `scan.fallback` says why.
- When the source's IQ channel is held, the stepped scan waits for it.
- A source's sweep start is bounded at 5 s. `sweep start timed out` reads as a refusal.
- The page's "Scan this span" asks for a scan, whoever holds the source's IQ channel.

A scan that ran as `source` and is restarted never steps. A restart can be a node restart, a
`graph_put` or a change of look. If the source refuses then, the scan stays up, with `scan.waiting`
and the reason. It asks again after 1, 2, 4, 8 and 16 s, then every 16 s.

## Moving a source scan

Move a `source` scan with `job retune --job ID --center-hz C --bandwidth-hz B [--bin-hz N]`.

- The source re-aims its running sweep. A KiwiSDR does it on its open waterfall socket, with one view command and no reconnect.
- The job keeps its id, its stream and its `timing`.
- `tuning` and `context.scan` follow the new sweep.
- The averages start again: `sweeps` from 1.
- A source that cannot re-aim has its sweep ended, and a new one asked for under the same id.

The node refuses a span outside `capabilities.sweep`, naming its range. It also refuses
`--replace`. A stepped scan is still not retunable.

A span that fits one view is one step that holds still (`alternate` is `null`). So a KiwiSDR sends a
row every waterfall frame, about 23 a second, at any zoom.

## On a KiwiSDR

On a KiwiSDR, the sweep is its waterfall stream ([the KiwiSDR waterfall stream](../reference/kiwi-waterfall.md)):

- one more user slot of the KiwiSDR's own while the scan runs, and none otherwise;
- calibrated dBm rows;
- the zoom and the step count follow `bin_hz`;
- the whole 0-30 MHz about once a second, at the default;
- the first pixels of each view are masked.

A refusal carries the KiwiSDR's reason:

| Reason | Meaning |
|---|---|
| `too_busy` | No waterfall channel is free. |
| A bare close | All slots are taken. |
| `exclusive_use` | The KiwiSDR is locked. |
| The second socket refused | The KiwiSDR allows one connection per address. |

The KiwiSDR has one waterfall connection to the node. So a second scan on it runs stepped, or is a
`conflict`.

A `--source-node` source does not forward a far source's sweep, so a scan on it steps. Run the same
version on both ends of a `--source-node` pair, and upgrade them together.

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

## Related

- [Sweep a span wider than one capture](sweep-a-span-with-a-scan.md): the short recipe.
- [Wideband](../concepts/wideband.md): scans beside the other wideband tools.
- [Sources and leases](../concepts/sources-and-leases.md): how the scan's lease gives way.
- [The KiwiSDR waterfall stream](../reference/kiwi-waterfall.md).
