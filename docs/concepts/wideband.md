# Wideband

A wide capture window holds many signals at once, and a node shares it between its jobs instead of copying it for each one. This page explains the parts that make that work: the channel bank, the spectrum rows, the waterfall's view and the IQ ring.

![One polyphase channel bank per source splits the capture window into bins. Jobs A and B share bin 2, job C reads bin 4, and job D, wider than a bin, takes the direct path.](../diagrams/channel-bank.svg)

## The shared channel bank

[Jobs and stages](jobs-and-stages.md#for-contributors-the-channel-bank) explains the bank, its bins
and the direct path. This section gives its numbers.

A wide capture window is shared, not copied for each job. For every source running at 2 Msps or
more (`PFB_MIN_RATE_HZ`), the node keeps one polyphase filter bank. It is `zeta-dsp`'s `PfbBank`,
run on its own thread per source and fed like the ring.

The bank splits the capture window into `bins` coarse bins. `bins` is the largest power of two
that keeps each bin at least 750 kHz wide, clamped to 8..=256. That gives 16 bins of 1 MHz at
16 Msps, and 16 of 1.5 MHz at 24 Msps. Each bin's stream is 2x oversampled.

A `channel` request whose `bandwidth_hz` fits in one bin width is **bank-served**. It reads the
nearest bin and runs its usual fine filter on that bin's stream. So a broadcast FM station
(200 kHz) costs a fine filter at a few Msps instead of a full-rate filter.

These requests take the direct path, as before:

- a request wider than a bin;
- a request on a source below 2 Msps;
- a request whose output rate does not divide the bin rate.

Either way the job's graph, `center_hz`, `bandwidth_hz` and provenance are the same. Only the
filter response differs. Stopping one job leaves the bank and the other jobs on it untouched.

## Spectrum rows

A `spectrum` job emits rows at a fixed `rows_per_s`: by default 20 per second of signal time, at
any sample rate. Each row is the power average of every FFT since the previous row (`spectrum`
events, v2). The row is quantised, so it stays small:
`{"size", "bin_hz", "rows_per_s", "center_hz", "floor_db", "step_db", "q": [u8 x size]}`.

| Field | Meaning |
|---|---|
| `q` | One 0-255 level per bin, lowest frequency first: `[u8 x size]`. |
| `floor_db`, `step_db` | Turn a level back into dB: `dB = floor_db + q * step_db`. `step_db` is 0.5. |
| `floor_db` | The row's 2nd-percentile bin minus 5 dB. Levels more than 127.5 dB above it clip at 255. |
| `size` | The number of bins. A job's default is the smallest power of two at least `bandwidth_hz / 6000`, clamped to 1024..=8192. |
| `bin_hz`, `center_hz`, `rows_per_s` | The width of a bin, the centre of the row and the row rate. |

A 16 MHz capture window gives 4096 bins of 3.9 kHz. A row is at most 8 KB of JSON. The page still
draws an older node's float `db` rows.

## The waterfall's view

On the page, the waterfall's own `spectrum` job covers the whole capture window. Three controls
change the view:

- `#band`: the centre in MHz, the width in kHz, and Apply;
- a drag on the frequency axis, which pans;
- the wheel, which zooms x2 about the pointer.

A view inside the capture window is rendering only: the page sends no operation.

A view that leaves the capture window retunes the source when nothing holds it. The page stops its
own spectrum job and sends `source_ensure` for the new band. It then restarts the job on the
capture window it gets. A file source answers `out_of_range`, and the view reverts.

A job or a pin can hold the source while no scanner can show the wider view. Then every such zoom,
drag or Apply writes a line to the transcript, naming each holder:
`conflict: source <id> held by <kind> <id>, …; the view stays at its capture`. The view eases back
to the capture window.

With a scanner, the coarse layer below shows the wider view instead. A free radio can be zoomed out
past its widest capture window. The page's own scan of the radio then feeds the view, which keeps
moving with every gesture. [The two layers](../reference/web-page.md#the-waterfall-and-its-scans)
explains them.

## The IQ ring

The IQ ring is sized from a memory budget per source: seconds = budget / (rate x 8 B). It is
clamped to 1..10 s and recomputed on every retune. A retune to a higher rate shrinks the ring
before the first wide block arrives.

The budget defaults to a quarter of `MemTotal`, capped at 4 GiB. It is 1 GiB when `/proc/meminfo`
cannot be read. `--ring-budget-mb MB` (or `ZETA_RING_BUDGET_MB`) sets it. The node logs each
sizing, such as `zeta: ring for b210: 10.00 s at 16000000 Hz (1280.0 MB)`.

## Related

- [Jobs and stages](jobs-and-stages.md): channels, the bank path and the direct path.
- [Sources and leases](sources-and-leases.md): how the capture window is set and shared.
- [Scan a span](../how-to/scan-a-span.md): a view wider than one capture window.
- [The web page](../reference/web-page.md#the-waterfall-and-its-scans): the waterfall and its two layers.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
