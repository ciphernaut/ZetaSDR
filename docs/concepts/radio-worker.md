# The radio worker

A node does not talk to a SoapySDR radio itself: a small helper program does, one for each radio. If the driver crashes or the cable comes out, only the helper ends, and the node starts a new one and puts the jobs back.

![The worker's three states: Starting, which spawns the child and waits for its hello; Live, while it streams; and Waiting, which holds the fault and waits out a backoff. A hello after a fault heals the source, and the node restores the input, gain and pin and relaunches the jobs that failed.](../diagrams/worker.svg)

## Why a separate process

A SoapySDR [radio](../reference/glossary.md#radio) runs through a vendor driver, such as UHD
for a B210. A driver can crash, hang or hold the [device](../reference/glossary.md#device)
after a fault. In the node's own process, any of these ends the node and every job on every
source.

So the node runs each SoapySDR radio in a child process, `zeta soapy-worker`. The child is the
same executable as the node. It opens the device, streams IQ blocks back to the node and
answers requests to tune, set the gain or set the input. A crash in the driver ends the child.
The node keeps running, and the radio's [source](../reference/glossary.md#source) shows a fault
until a new child is up.

The other source kinds have no worker: a recording, a KiwiSDR, a VITA 49.2 stream and another
node's source run in the node. `--soapy-in-process` opens a SoapySDR device in the node, as
older builds did. Use it only to diagnose the worker, because a driver crash then ends the node.

## The worker's life

The node supervises each worker. The supervisor has three states, and the source's health
follows them.

| State | What happens | The source |
|---|---|---|
| `Starting` | The node spawns a worker. The worker opens the device, measures its link if it has no figures, then says hello. It has 150 s for this. | Not ready yet, or still faulted after a crash |
| `Live` | The worker streams blocks and writes a status every second. | Healthy: its jobs run |
| `Waiting` | The worker has ended. The supervisor waits before the next spawn. | Faulted, with the reason the worker ended |

The hello is the worker's first message. It names the device's capabilities and how the blocks
travel. When the protocol of the hello is not one the node speaks, the node ends the worker.

A worker leaves `Live` when its process ends or when it goes 10 s without a status. A worker
that goes quiet is killed, because a driver can deadlock without an exit. The worker exits with
its own code for each fault, so the node can name the cause.

| How the worker ended | The fault the source shows |
|---|---|
| The worker published a fault, then exited (exit code 5). For example, the device stopped delivering samples for 1 s. | The fault it published, for example `no samples for 1000 ms (device unplugged?)` |
| The driver crashed | `soapy worker for <id> died: signal 11 (SIGSEGV)`, or another signal or exit code |
| No device matched the arguments (exit code 3) | `device not found: <args>` |
| The device would not open (exit code 4) | `soapy open failed: <the worker's last stderr line>` |
| No hello in time | `soapy worker for <id>: no hello in 150 s` |
| No status for 10 s | `soapy worker for <id>: no status for 10 s` |

## Waiting and respawning

After a worker ends, the supervisor waits, then spawns the next one. The first wait is 1 s.
Each wait after that doubles, up to 5 s. A worker that lived for 60 s resets the wait to 1 s. A
worker that dies soon after each hello is a crash loop, so its waits stay long.

While the device is absent, the supervisor tries every 5 s. The node logs the start of the
fault once, as `zeta: soapy worker for <id>: <fault>; waiting for the device`. When a worker
says hello again, it logs `back after <n> attempts, <s> s`.

> [!WARNING]
> While a source is faulted, every job on it fails with `source <id>: <fault>`. A `job_start`
> on the source is refused with the same fault. The jobs come back by themselves when the radio
> does.

## Recovery

A hello after a fault heals the source. The node then puts the source back as it was:

1. It sets the input, then the gain, from the source's record.
2. It restores the [pin](../reference/glossary.md#pin).
3. It relaunches each job that failed of this fault, under the job's own id.
4. It logs `zeta: source <id>: recovered:` with the pin, the input, the gain and the number of jobs.

The jobs relaunch in the order a node start uses. Rigid jobs go first, the widest first.
Elastic jobs follow, then scans, then jobs that hold no lease. Attached jobs go last, after the
jobs they read. A watch takes back the decoders it kept.

Recovery brings back only the jobs that failed during this fault. It never relaunches a
`choose` job: ask again instead. A job that you stopped stays
stopped. A job that failed for its own reason, or during an earlier fault, also stays as it
is.

## Measuring the link

A radio can accept a rate that its link cannot carry. A B210 tunes 61.44 Msps over USB 3, then
delivers too few samples, with gaps for every job. So the worker measures what the radio
delivers before its first hello. It steps down through the radio's rates and keeps the first
rate that streams cleanly. On a link with several sample depths, it measures each depth.

The probe can take a minute or more, and keeps the host busy. The node caches the figures with
the link speed they were measured at. A later worker skips the probe unless the link speed
has changed, such as when a USB 3 radio moves to a USB 2 port.

`source_measure` asks for a new measurement. The node ends the live worker and spawns one with
no figures. The source shows the fault `measuring the link again` until the new hello. While a
job or a pin holds the radio, `source_measure` is a `conflict` that names the holders.
`max_rate_hz=N` among a radio's arguments states the ceiling and skips the probe.

## Reading a worker's health

`source list` shows the worker of each SoapySDR source as `worker`. `restarts` counts the
respawns since the node started. `since_ns` is when the live worker said hello. A `restarts`
that climbs while the device is healthy means that the driver keeps crashing. The worker's own
stderr lines reach the node's log, prefixed `zeta-soapy-worker[<id>]: `.

The field craft has the exact figures and fields:

- [Reading a source's health](../agents/field-craft.md#reading-a-sources-health): `stats`, the
  `worker` record and the counters that climb under load.
- [A radio that comes back](../agents/field-craft.md#a-radio-that-comes-back): every fault, log
  line and timing of a respawn and its recovery.
- [A radio's ceiling](../agents/field-craft.md#a-radios-ceiling): the rate probe, its rungs and
  `max_rate_hz`.
- [Measuring a radio's link](../agents/field-craft.md#measuring-a-radios-link): sample depths,
  link speeds and `source_measure`.

## Related

- [Sources and leases](sources-and-leases.md): what a source is, and how jobs share it.
- [Attach a radio](../how-to/attach-a-radio.md): name a SoapySDR radio as a source.
- [Sources](../reference/sources.md): the `--source-soapy` flag and its arguments.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
