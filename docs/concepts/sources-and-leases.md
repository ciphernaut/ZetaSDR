# Sources and leases

A node reads radio signals from sources, and one source can serve many jobs, but only on one band at a time. A lease is a claim to keep a source on a band, and the node refuses any request that would move a held band.

![Left: one source's capture window, with two rigid jobs and a pin holding bands in it and the page's elastic spectrum following it. Right: how the node decides a request for a band, from the first question to the operator's ways out of a conflict.](../diagrams/leases.svg)

## Sources

A [source](../reference/glossary.md#source) is anything a node reads IQ from. It can be a
[radio](../reference/glossary.md#radio), a recording, a KiwiSDR, another node's source or a
VITA 49.2 stream. You name each source on the command line when the node starts. Its pin and
its gain persist in the state directory.

A source is tuned to one [capture window](../reference/glossary.md#capture-window) at a time:
a centre and a width. Every job on the source reads from that window. A radio can tune
anywhere in its range, but its window is never wider than its `max_bandwidth_hz`.

[Attach a radio](../how-to/attach-a-radio.md) shows how to name a source. The
[sources reference](../reference/sources.md) lists the kinds, their flags and their commands.

## The window

Think of a source as one window onto the spectrum, and of its jobs as people who look through
it. The window can slide along and change its width, but there is only one. Everyone sees
everything inside it at the same time.

A person who needs a view asks for it to stay in the window. That request, once granted, is a
lease. The window never moves by itself. While someone holds a view, it moves only when the
operator asks, with `widen` or `source_fit`, and only if it still shows every held view. If a
request would cut a view off, the node refuses it and names who holds that view.

## What holds a source

A [lease](../reference/glossary.md#lease) is the right to keep a source on a
[band](../reference/glossary.md#band). The capture window must hold every leased band. Four
things relate to a source in different ways:

| Who | Holds a lease? | What it does |
|---|---|---|
| A [rigid](../reference/glossary.md#rigid) job | Yes, on its band | Holds its band: the window must keep it inside. Most jobs are rigid. |
| A [pin](../reference/glossary.md#pin) | Yes, held by the operator | Keeps the window on a band with no job running. `source_pin` sets it; `source_unpin` drops it. |
| An [elastic](../reference/glossary.md#elastic) job | No | Follows the window and never conflicts. Only a `spectrum` job, such as the page's spectrum, can be elastic. |
| An [attached job](../reference/glossary.md#attached-job) | No | Reads another job's stream, not the source. |

A [holder](../reference/glossary.md#holder) is a job or a scan that holds a lease. `source_list`
shows the holders, the elastic jobs and the pin of each source separately. A pin is never one of
the holders, so a conflict never names it as one. When only a pin holds a source, its `holders`
list is empty.

## How the node decides

A request for a band comes from `job_start`, `source_pin`, `source_ensure` or `job_retune`.
The node decides it under the source's gate: one decision at a time for each source. Two
requests never interleave with each other's tune.

`source_ensure` takes no lease. It checks the band and tunes the source when nothing holds it,
but it holds nothing. A later `job_start` can retune the source.

1. **No rigid job, no pin and no scan holds the source.** The node tunes the source to the band.
   Every elastic job relaunches on the new window under its id. A band already inside the window
   that elastic jobs follow is granted without a tune, except for a pin.
2. **A rigid job or a pin holds it, and the band is inside the window.** The node grants the
   lease, or for `source_ensure` returns the window. Nothing tunes and no other job notices.
3. **A rigid job or a pin holds it, and the band is outside the window.** The request is a
   `conflict`. Nothing changes.

A scan that does not give way counts as a holder of the whole source. Under it, even a band
inside the window is a conflict. A stepped scan that gives way is decided as if it were not
there: the request takes the source from it. [Scans](#scans) explains which is which.

When a rigid job tunes a free source, the source's capture policy sets the width.
`source_set_capture` chooses it. `fit`, the default, takes the narrowest rate that holds the
band. `widest` takes the source's whole `max_bandwidth_hz` about the same centre, so later jobs
fit beside the first without a retune.

## Conflicts and the ways out

A `conflict` names the source, its holders and the current window. The holders are the rigid
jobs and the scan that hold the source, never the pin. The conflict also lists the ways out that
apply. The [errors reference](../reference/errors.md#conflict) gives its exact form.

| Option in the error | When the node offers it | What it does |
|---|---|---|
| `stop one of the holders` | A job holds the source | You stop a holder with `job_stop`, then ask again. |
| `choose a band inside current` | Always, for a request with a band | You ask again for a band inside the window. |
| `widen the capture to <centre>/<width> Hz` | One window, no wider than `max_bandwidth_hz`, can hold the band and the current window | `source_ensure` with `widen: true` retunes the source. Each holder restarts on the new window under its id. |
| `unpin source <id> (source_unpin)` | The source is pinned | You drop the pin, then ask again. |
| `retry with replace: [<ids>]` | A job holds the source | The request names those holders in `replace`. The node stops them under the gate, then decides again. |

> [!WARNING]
> `widen` restarts every job that holds the source. Each stream has a short gap, and a decoder
> loses its state. `source_fit` narrows the window back to the jobs, with the same restart.

`replace` is not one transaction. If a holder that you did not name still conflicts, the jobs
that you named stay stopped. Naming an elastic job in `replace` is an error, and nothing stops.

## Scans

A stepped scan sweeps a [span](../reference/glossary.md#span) wider than one window. It holds
the whole source with a time-shared lease and tunes the window across the span, step by step.

At the source's own sample depth, a stepped scan gives way to any other request. The scan then
waits, and takes the source back once nothing rigid, no pin and no other scan holds it. At a lossy depth, or
any depth other than the one in force, the scan changes what every job receives. It then holds
the whole source, and every other request is a conflict that names it.

Under a scan that does not give way, a conflict offers one way out only: `stop the scan holding
the source`. A scan that the source sweeps for itself (`method: source`) takes no lease. It runs beside the
other jobs on the source. [Scan a span](../how-to/scan-a-span.md) gives the steps.

## Related

- [Sources](../reference/sources.md): the source kinds, their flags and the commands that take, pin and widen a source.
- [Attach a radio](../how-to/attach-a-radio.md): a KiwiSDR or a SoapySDR radio as a source.
- [Jobs and stages](jobs-and-stages.md): what runs inside a job once it holds its band.
- [Errors](../reference/errors.md#conflict): the `conflict` error and its fields.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
