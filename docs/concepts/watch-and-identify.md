# Watches and identify

An identify job works out what one signal is: it tries each decoder that fits, and that a trial can prove, until one decodes it. A watch job keeps an eye on a band, runs identify on each new signal there and keeps the decoder that works.

![A watch and its children over time: the detect stage reports a new signal, the watch starts an identify job on it, identify tries each fitting mode row a trial can prove as a child job, the row that proves keeps running, the watch keeps that decoder, and stops it once the signal has gone and the decoder stays silent.](../diagrams/watch.svg)

## Identify: try the decoders that fit

`zeta classify` is the quick answer to "what is this". It tries the best five
[mode rows](../reference/glossary.md#mode-row) with a short decode and lists them under
`tried`. [Identifying signals](identifying-signals.md) explains what it measures.

`zeta job start --kind identify` is the thorough answer. The identify job holds a rigid
[lease](../reference/glossary.md#lease) on its band and takes these steps:

1. It measures the band for 1 s: the occupied width, the SNR and a modulation label.
2. It scores every mode row against the measurement.
3. It starts each row that fits and a trial can prove as a child job, in score order.
4. It publishes a `candidate` event for each row it considers, with the outcome.

A row proves the signal when its decoder gives the event that its row counts as proof. That
child job keeps running, and identify ends `stopped` with its verdict in
`job_context.identify`. When no row proves, the verdict has `mode: null` and the layer-1 label
and features. It names a learned signature instead when the measurement matches one.

Identify tunes each trial on the measured centre, not the one it was asked for. It does so only
when the shifted band still fits inside the capture window and the label is not `noise`. The
verdict carries `recentred`. A row with `identify.as_asked` is tried on the band as asked.

A row that says it cannot be proved in a trial (`identify.proof: none`, `apt_decode`) is never
tried, and naming it does not help.

### How long each row gets

Each row tries for its own `identify.dwell_ms`, and the trials run one at a time. `--dwell-scale N`
(1-6) makes each dwell N times as long. A scaled dwell stops at 60 s, unless the row's own is
longer. Use it for a signal whose frames come only now and then.

A row's `band.range_hz` bounds where identify and classify try it. It is one span `[lo, hi]`,
a list of spans `[[lo, hi], ...]` or `null` for anywhere. The POCSAG row lists 138-175,
450-470 and 927.34-936.66 MHz. `job start` runs a row wherever you ask.

## Watch: a detector and one identify at a time

`zeta job start --kind watch` starts a watch on a band, such as 400-406 MHz for radiosondes.
The watch holds a rigid lease on its band. Other jobs on that source that need a band outside
the capture window conflict until the watch stops.

The watch's graph runs an `fft` and a `detect` stage over the capture window. The detector
counts a bin as occupied when it stands `threshold_db` (6) over the median bin of the row. It
counts a run of bins as a signal when the run's energy reaches `energy_db` (30). The detector
reports a `signal` event with `state` `new` once a signal persists, and `gone` once it falls
silent.

For each new signal, the watch starts an identify job of its own, on the signal's centre. It
runs one identify at a time. While a long one dwells, the watch identifies no other signal.
The identify jobs that a watch owns carry its id in `owner`. The page hides them, and they
leave no history.

## Where the decoder runs

By default the decoder runs in the watch's capture window. The child job that proved the signal
is the decoder, and the watch keeps it.

With `decode_on: free` on the watch's `detect` node, the watch looks for a free source instead.
It starts the mode there and stops the child job that proved the signal. `prefer` lists the
source ids to try first. When no source takes the decoder, the child stays in the capture
window, and the `decoding` event's summary says why.

`zeta source free --center-hz C --bandwidth-hz B` lists the sources that could take a band now.
The list is a suggestion, not a reservation.

> [!NOTE]
> A watch skips a new signal when another running job holds an overlapping band on the watch's
> own source. It does not see a decoder that you started on a second radio, so it can start a
> second decoder on the same signal.

## Unknown signals

When no row proves a signal, the watch publishes `unknown` with the layer-1 features. While the
signal persists, the watch tries it again after 60 s, three times at most. Each try dwells
longer: 1, 3 and then 6 times each row's own dwell. After the last try, the watch leaves the
signal alone until it goes and comes back.

With `on_unknown: capture`, the watch captures a signal's bursts the first time it ends unknown.
It does so once in each run of the watch. Its later tries only identify.

## When the signal goes

A decoder's signal can go while the decoder still runs. The watch stops a decoder once its
signal has gone and the decoder has stayed silent for the `detect` node's `hold_ms`. The
default is 120 s. Only events in the decoder row's own `protocol` count against the silence.
The watch then publishes `lost`, with `why: gone and silent`.

A `job_stop` on the watch stops its identify job and every decoder it keeps. So does a
`replace` of the watch, or a failure of the watch. A `graph_put` restart or a node restart does
not: the next run of the watch takes the decoders back. It drops a decoder that no longer runs.
It stops a decoder whose signal does not come back within the detector's `gone_ms`.

A `job_restart` of a decoder the watch keeps follows the `detect` node's `on_restart`. Under
`release`, the default, the decoder leaves the watch with the jobs attached to it, and the watch
never stops it. Under `keep` it stays the watch's, and under `refuse` the restart is refused.

When the watch's radio faults, the decoders in its capture window fail with the same fault. The
[radio worker's recovery](radio-worker.md#recovery) relaunches them, and the watch takes them
back.

## Other ways a watch starts jobs

The `detect` node has two settings that replace identify with another way to pick the job.

| Setting | What the watch does for a new signal |
|---|---|
| `modes`: a list of mode ids | It starts the listed row whose width fits the signal best, with no identify (`via: modes`). Rows tied for nearest run an identify limited to them. This is a span watch. |
| `on_signal: choose` | It starts the node's choice for the signal (`via: choose`), the answer `classify` gives. [Choosing the job](modes-and-handlers.md#choosing-the-job) explains the choice. |

Every watch keeps at most the `detect` node's `max_decoders` decoders (16 by default), those on
free sources included. A signal over that cap is `waiting` until a slot frees. A span watch also
learns its known channels and cools a lost channel for `cooldown_ms`.

## What a watch reports

The watch's events have `protocol: "watch"` and go on its event stream, after `detect`'s
`signal` events.

| `state` | Meaning |
|---|---|
| `identifying` | An identify job started on a signal. |
| `choosing` | A `choose` job started on a signal that a decoder row could still prove. |
| `decoding` | A decoder runs. `placed` is `capture` or `free`; `via` is `identify`, `modes` or `choose`. |
| `waiting` | A signal waits for a decoder slot. |
| `unknown` | No row proved the signal. The event carries the layer-1 `features`. |
| `lost` | The watch stopped a decoder. `why` says the reason. |
| `capturing`, `captured` | The watch captured an unknown signal's bursts. |

`job_context.watch` holds `signals`, `decoding` (each kept decoder's `mode`, `job`, `source`
and `since_ns`) and `current`, the identify job in progress. The web page outlines a watch on
the waterfall and marks its signals.

## Related

- [Watch for radiosondes](../how-to/watch-for-radiosondes.md): a watch on one radio, then on two.
- [Identify an unknown signal](../how-to/identify-an-unknown-signal.md): what to do with an `unknown`.
- [Identifying signals](identifying-signals.md): the layers that measure and name a signal.
- [Modes and handlers](modes-and-handlers.md): the mode rows that identify tries.
- [Field craft: Watching a band for sondes](../agents/field-craft.md#watching-a-band-for-sondes)
  and [A watch that chooses each signal's job](../agents/field-craft.md#a-watch-that-chooses-each-signals-job):
  every field and event, as the agent reads them.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
