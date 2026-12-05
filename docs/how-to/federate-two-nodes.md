# Federate two nodes

This page shows how one node uses a source of another node, and how a VITA 49.2 sender feeds a node.

## Before you start

- Two nodes of the same version. See [Upgrade both ends together](#upgrade-both-ends-together).
- The other node runs `serve --listen`, and you know its secret.

![Node B uses a source of node A: at its start B reads A's source list with A's secret; a job on B makes B start a passthrough job on A's source, which A decides under its own leases; if the band fits, IQ flows back as VITA 49.2 packets, else B's request fails with A's refusal; B stops the passthrough job 2 s after its last job ends.](../diagrams/federation.svg)

## Use another node's source

1. Set `ZETA_NODE_SECRET_<ID>` to the other node's secret, on the node that uses the source.
2. Start that node with `--source-node ID=SOURCE@URL`.
3. Start a job on the local source `ID`, as on any source.

`URL` is `http://HOST:PORT` of the other node's `serve --listen`. The flag registers source
`SOURCE` of that node as local source `ID`.

In the variable's name, `ID` is upper-cased, and other characters become `_`. So `pi-0` reads
`ZETA_NODE_SECRET_PI_0`. No flag carries the secret, so it never shows in `ps`.

The source is `remote` and `push`. It has the remote's capabilities, except `max_bandwidth_hz`.
That is capped at 250 kHz, so a node on WiFi ships narrowband by default. Append
`,max_bandwidth_hz=N` (1-20000000) to widen it. The remote's own limit still applies, so a 48 kHz
file source stays 48 kHz.

The cap also holds for the rate the remote actually ships. A remote that cannot go that low is
stopped again: a HackRF's minimum is 1 Msps, for example. The tune then fails `out_of_range`. The
error gives the rate the remote ships, and the `max_bandwidth_hz` that would admit it.

## Try it on one machine

```bash
A="--state-dir scratch/A --source-file tone=scratch/fx/tone.sigmf-meta"
ZETA_SECRET=correct-horse-battery ./target/debug/zeta $A serve --listen 127.0.0.1:7979

# second terminal: node B uses node A's tone as its source a
ZETA_SECRET=correct-horse-battery ZETA_NODE_SECRET_A=correct-horse-battery ./target/debug/zeta \
    --state-dir scratch/B --source-node a=tone@http://127.0.0.1:7979 serve --listen 127.0.0.1:7980

# third terminal
export ZETA_NODE=http://127.0.0.1:7980 ZETA_SECRET=correct-horse-battery
./target/debug/zeta source list       # a: remote true, push true, max_bandwidth_hz 48000 (the file's rate)
./target/debug/zeta job start --kind measure --source a --center-hz 100000000 --bandwidth-hz 12500
./target/debug/zeta stream list       # the job's event stream; `stream tail` shows "carrier" records
./target/debug/zeta --node http://127.0.0.1:7979 source list   # tone held by a passthrough job
```

## Check the result

- On the using node, `source list` shows the source with `remote true` and `push true`.
- The job's event stream carries records, such as the `measure` job's "carrier" records.
- On the other node, `source list` shows a `passthrough` job as a holder of the source.

## How the link works

Each tune starts a `passthrough` job on the remote source. That job is centred on the local
request, and as wide. The local node subscribes to its IQ stream. Layer 1 runs on the local node;
the remote only channelises.

- A retune to another band stops the previous remote job first.
- A tune to the same band, while the stream is live, reuses the remote job.
- The remote job holds the lease on the remote source. So the remote's `source list` shows the `passthrough` job as a holder.
- When the last local job on the source stops, the remote job stops after a 2 s grace. A job restarted within it keeps the same remote stream.

On exit, the node stops the remote job, and waits for the remote node to confirm. Exit means Ctrl-C
or SIGTERM on `serve`, so `systemctl stop` too, or the end of a one-shot command.

The node counts the packets lost in transit, and the `lagged` notices. It logs them to stderr at
most every 10 s: `zeta-source-node: ID: N packets lost, M lag events`.

## What crosses the wire

The link is the stream websocket of [Transports](../reference/transports.md) in binary mode,
`GET /stream/{id}?format=binary`. The default `format=text` is unchanged. Each packet is one binary
websocket message.

| Stream | How it crosses |
|---|---|
| IQ | VITA 49.2 signal-data packets, with `ci16` samples, at most 16 384 per packet. A context packet comes first, then about once a second. It carries the RF centre, sample rate and bandwidth. |
| Audio, text and events | The typed envelope, the plugin wire's data-frame framing: `u32LE header_len \| frame summary JSON \| u32LE body_len \| body`. |

The body of the typed envelope depends on the stream:

- audio: `f32` LE PCM, interleaved. The header payload gives `channels` (1 when absent) and `samples` per channel. So the body is `samples × channels × 4` bytes.
- text: UTF-8.
- events: empty.

The server sends nothing until the client grants credit, with a text message
`{"type":"credit","packets":N}`. N is in 1..=4096, with at most 65 536 outstanding. Each binary
message spends one credit. A frame that finds no credit is skipped, not queued. The count goes out
as `{"type":"lagged","missed":K}` before the next frame sent. `--source-node` grants 256 at open,
and 128 more every 128 messages consumed.

## Feed a node over VITA 49.2 UDP

`--source-vrt ID=udp://ADDR:PORT` receives VITA 49.2 packets on UDP, one packet per datagram. Any
sender that speaks VITA 49.2 can feed it. The packets `--source-node` receives are the same
encoding.

- `ADDR` must be a LAN address. `0.0.0.0` listens on every interface.
- The sender sets the frequency and rate in its context packets. So a job's band must lie inside the band last announced.
- Before the first context packet, a tune waits up to 1.5 s for one.
- The port follows one sender. The stream id of the first context packet is pinned.
- Once data has arrived, packets of another stream id are dropped and counted.
- A data packet whose timestamp runs backwards is also dropped and counted. It is a duplicated or reordered datagram.

> [!WARNING]
> The `--source-vrt` ingest is unauthenticated: anyone who can reach the port can feed it. Bind a
> specific LAN address rather than `0.0.0.0`, on a trusted segment.

## A Raspberry Pi at the antenna

A Raspberry Pi 5 at the antenna is the intended remote. [deploy/pi/README.md](../../deploy/pi/README.md)
cross-builds `zeta` for aarch64, and smoke-tests it under qemu. It installs it as a systemd
service that refuses to start without a real secret. The operator's own machine then federates it
with `--source-node`.

## Upgrade both ends together

Run the same version at both ends of a `--source-node` link, and upgrade both together. If you
upgrade the far end first, the near node cannot read its `source_list`.

- `job_start` requires `elastic`, `replace`, `dwell_ms`, `average` and `bits`. `--source-node` sends them.
- Every `source_list` item carries `pin`, `gain`, `bank`, `depth`, and the worker's `starting`, `attachment` and `link_measure`.
- A pre-release node without these fields refuses this version's `job_start`.
- Such a node also fails its `source_list` round trip when it uses this node as a `--source-node`.

A `--source-node` source lists no sample depths. The far node owns its radio's depth, so the node
refuses a scan's `bits` on that source.

A rigid page `spectrum` job that an older version persisted resumes rigid: it holds its source.
The page reuses an elastic spectrum job before it. Stop the rigid job from its job row, and the page
starts an elastic one.

## Prefer a federating `serve`

> [!NOTE]
> In a two-host test against a USRP B210, the one-shot form (`job start ... --then-tail`) on a
> remote source streamed for 10 s. It produced no events in two runs, while the same job under
> `serve` did. On one machine with a file source, the one-shot form works. Prefer a federating
> `serve` until this is resolved.

## Related

- [Sources and leases](../concepts/sources-and-leases.md): how the remote node decides a request.
- [Transports](../reference/transports.md): the stream websocket.
- [Secure a node](secure-a-node.md): the secret, and an SSH tunnel for `--source-node`.
- [Upgrade and roll back](upgrade-and-roll-back.md): the upgrade itself.
