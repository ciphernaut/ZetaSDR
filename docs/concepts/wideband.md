# Wideband

A wide capture window holds many signals at once, and a node shares it between its jobs instead of copying it for each one. This page explains the parts that make that work: the channel bank, the spectrum rows, the waterfall's view and the IQ ring.

![One polyphase channel bank per source splits the capture window into bins. Jobs A and B share bin 2, job C reads bin 4, and job D, wider than a bin, takes the direct path.](../diagrams/channel-bank.svg)

## The shared channel bank

[Jobs and stages](jobs-and-stages.md#for-contributors-the-channel-bank) explains the bank, its bins
and the direct path.

A wide capture is shared, not copied per job. For every source running at 2 Msps or more
(`PFB_MIN_RATE_HZ`) the node keeps one polyphase filter bank (`zeta-dsp` `PfbBank`, run on its
own thread per source and fed like the ring). The bank splits the capture into `bins` coarse
bins, the largest power of two that keeps each bin at least 750 kHz wide, clamped to 8..=256
(16 bins of 1 MHz at 16 Msps, 16 of 1.5 MHz at 24 Msps); each bin's stream is 2x oversampled.
A `channel` request whose `bandwidth_hz` fits in one bin width is **bank-served**: it reads the
nearest bin and runs its usual fine filter on that bin's stream, so a broadcast FM station
(200 kHz) costs a fine filter at a few Msps instead of a full-rate filter. A request wider than
a bin, one on a source below 2 Msps, or one whose output rate does not divide the bin rate takes
the direct path as before. Either way the job's graph, `center_hz`, `bandwidth_hz` and
provenance are the same; only the filter response differs. Stopping one job leaves the bank and
the other jobs on it untouched.

## Spectrum rows

Spectrum rows (`spectrum` events, v2) are averaged to a fixed `rows_per_s` (default 20 at any
sample rate) and quantised: `{"size", "bin_hz", "rows_per_s", "center_hz", "floor_db",
"step_db", "q": [u8 x size]}` with `dB = floor_db + q * step_db`, `step_db` 0.5 and `floor_db`
the row's 2nd percentile minus 5 dB. A job's default `size` is the smallest power of two at
least `bandwidth_hz / 6000`, clamped to 1024..=8192 (4096 bins of 3.9 kHz for a 16 MHz capture),
so a row is at most 8 KB of JSON. The UI still draws an older node's float `db` rows.

## The waterfall's view

In the UI the waterfall's own `spectrum` job covers the whole capture. `#band` (centre in MHz,
width in kHz, Apply), a drag on the frequency axis (pan) and the wheel (zoom x2 about the
pointer) change the view. A view inside the capture is rendering only: no operation is sent.
A view that leaves the capture retunes when nothing holds the source: the page stops its own
spectrum job, sends `source_ensure` for the new band and restarts the job on the capture it
gets (a file source answers `out_of_range` and the view reverts). When a job or a pin holds the
source and no scanner can show the wider view, every such zoom, drag or Apply writes
`conflict: source <id> held by <kind> <id>, …; the view stays at its capture` to the
transcript, naming each holder, and the view eases back to the capture. With a scanner the
coarse layer below shows the wider view instead; on a free radio zoomed out past its widest
capture the page's own scan of the radio feeds the view, which keeps moving with every gesture
(see [the two layers](../reference/web-page.md#the-waterfall-and-its-scans)).

## The IQ ring

The IQ ring is sized from a memory budget per source: seconds = budget / (rate x 8 B), clamped
to 1..10 s and recomputed on every retune (a retune to a higher rate shrinks the ring before the
first wide block arrives). The budget defaults to a quarter of `MemTotal` capped at 4 GiB (1 GiB
when `/proc/meminfo` cannot be read); `--ring-budget-mb MB` (or `ZETA_RING_BUDGET_MB`) sets it.
The node logs each sizing, e.g. `zeta: ring for b210: 10.00 s at 16000000 Hz (1280.0 MB)`.

## Related

- [Jobs and stages](jobs-and-stages.md): channels, the bank path and the direct path.
- [Sources and leases](sources-and-leases.md): how the capture window is set and shared.
- [Scan a span](../how-to/scan-a-span.md): a view wider than one capture window.
- [The web page](../reference/web-page.md#the-waterfall-and-its-scans): the waterfall and its two layers.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
