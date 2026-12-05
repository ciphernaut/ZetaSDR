# Jobs and stages

A job is one piece of work on a source, such as decoding pagers or turning a channel into audio. Inside, a job is a small graph of stages that hand their results to each other on the node's stream bus.

![Three jobs as graphs of stages: a pocsag_decode job and an fm_demod job read bins of the channel bank, the elastic spectrum job reads the whole window, their outputs go onto the StreamBus, and an attached transcribe job reads the audio and writes transcripts back.](../diagrams/job-graph.svg)

## A job kind expands into a graph

`job_start` takes a [job kind](../reference/glossary.md#job-kind), a source and a band. The node
expands the job kind into a graph. Each node of the graph is a stage of one
[stage kind](../reference/glossary.md#stage-kind). Each edge carries one stream kind: `iq`,
`audio`, `video`, `ts`, `text`, `event`, `sink` or `packet`.

| Job kind | Its graph |
|---|---|
| `fm_demod` | `channel` → `nbfm_demod` |
| `pocsag_decode` | `channel` → `pocsag_decode` |
| `spectrum` | `fft` |
| `measure` | `channel` → `measure` |
| `transcribe`, attached | `stream_in` → `denoise` → `vad` → `transcribe` |

A [mode](../reference/glossary.md#mode) keeps its graph as data, in its
[mode row](../reference/glossary.md#mode-row). The `pocsag_decode` row names a `channel` stage
and a `pocsag_decode` stage, so the job kind and the decoder's stage kind share a name. A row
can instead run an external program, a [handler](../reference/glossary.md#handler) such as
dump1090. [Modes and handlers](modes-and-handlers.md) explains both.

`graph_get` returns a job's graph. `graph_put` replaces it, and the job restarts under its id
with the new graph. The [signal path](signal-path.md) describes what each built-in job kind
does to the signal.

## Stages and the stream bus

A stage is one step of the work: a channel filter, a demodulator, a decoder, an FFT or a
transcriber. It reads frames from its inputs and publishes frames on its outputs. It runs until
its inputs close or its job stops.

Every stream lives on the node's StreamBus. Each edge between two stages is a stream there,
IQ included, and so is each output of a job. A frame carries its provenance: the source, the
job, the channel and the time span it covers. The page, `stream_tail` and other jobs read the
same streams. The events of a source's jobs also reach the source's event feed and
`events.log`, all but the spectrum rows.

A stage with no incoming edge reads the job's IQ stream. The node republishes the source's IQ
blocks there, one stream per job, so each job sees the whole capture window.

## Channels

Most jobs start with a `channel` stage. It cuts the job's band out of the capture window and
lowers the sample rate to suit the next stage. It takes one of two paths when it starts:

- the **bank path**, which reads one bin of the source's shared channel bank;
- the **direct path**, which filters the job's IQ stream at the full rate.

`job_context` names the path a job took: `channel.path` is `bank`, with `bin_hz`, or `direct`,
with the reason. The contributors' section below shows how the bank serves its jobs.

## Attached jobs

An [attached job](../reference/glossary.md#attached-job) reads another job's stream, not the
source. `job_attach` starts it on a running job. It holds no lease, so it never moves a capture
window or makes a conflict.

Three job kinds attach:

- `transcribe` reads a demodulator's audio and writes transcript events. Its `denoise` stage is
  left out when the demodulator already removes noise.
- `packets` reads a decoder's packet stream and writes a packet file for Wireshark.
- `service` reads a DVB-T multiplex's transport stream and decodes one service's picture and
  sound. Its graph is `stream_in` → `ts_service` → `av_decode`.

[Transcribe a channel](../how-to/transcribe-a-channel.md) and
[Capture packets for Wireshark](../how-to/capture-packets-for-wireshark.md) give the steps.

## Rigid and elastic jobs

Most jobs are [rigid](../reference/glossary.md#rigid): each holds a lease on its band. A
`spectrum` job can be [elastic](../reference/glossary.md#elastic) instead. An elastic job holds
nothing, follows the capture window and relaunches under its id when the source tunes.
[Sources and leases](sources-and-leases.md) explains how the node decides who keeps a band.

## For contributors: the channel bank

![One polyphase channel bank per source splits the capture window into bins. Jobs A and B share bin 2, job C reads bin 4, and job D, wider than a bin, takes the direct path.](../diagrams/channel-bank.svg)

A wide capture window is shared, not copied for each job. For a window of 2 Msps or more, the
node keeps one polyphase filter bank per source, on a thread of its own. The bank splits the
window into equally spaced bins. A channel stage subscribes to the bin nearest the centre of its
band. It runs its fine filter on that bin's stream, at the bin rate.

The node makes the bank for the current window. When the window moves, the node makes a new
bank. While a scan holds the source, the window changes at every step, so the node makes no
bank.

A channel takes the direct path when the bank cannot serve it:

- the source has no bank;
- the band is wider than one bin;
- the band leaves the bank's band;
- the channel's output rate does not divide the bin rate.

[Wideband](wideband.md#the-shared-channel-bank) gives the bin counts and rates. The code is
in these files:

| What | Where |
|---|---|
| The `Stage` trait and the stage registry | `crates/zeta-core/src/stage.rs` |
| The StreamBus, frames and stream kinds | `crates/zeta-core/src/stream.rs` |
| `JobKind::expand` and the built-in graphs | `crates/zeta-core/src/ops.rs` |
| A graph's launch, one stream per edge | `crates/zeta-core/src/node/launch.rs` |
| The `ChannelBank` trait | `crates/zeta-core/src/bank.rs` |
| The polyphase bank and its factory | `crates/zeta-dsp/src/pfb.rs`, `crates/zeta-dsp/src/bank.rs` |
| The `channel` stage and its two paths | `crates/zeta-dsp/src/channel.rs` |

## Related

- [Sources and leases](sources-and-leases.md): how a job gets and keeps its band.
- [The signal path](signal-path.md): what each built-in job kind does to the signal.
- [Modes and handlers](modes-and-handlers.md): decoder modes as data, and the programs that decode them.
- [Wideband](wideband.md): the channel bank's numbers, the spectrum rows and the IQ ring.
- [Write a plugin stage](../how-to/write-a-plugin-stage.md): a stage kind as a separate program.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
