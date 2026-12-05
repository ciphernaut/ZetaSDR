# Federate two nodes

This page shows how one node uses a source of another node, and how a VITA 49.2 sender feeds a node.

## Upgrade both ends together

Upgrading: run the same version at both ends of a `--source-node` link, upgrading both together
(the far end first leaves the near node unable to read its `source_list`). `job_start` requires
`elastic`, `replace`, `dwell_ms`, `average` and `bits`, which `--source-node` sends, and every
`source_list` item carries `pin`, `gain`, `bank`, `depth` and the worker's `starting`, `attachment`
and `link_measure`; a pre-release node without them refuses this version's `job_start`, and fails
its `source_list` round trip when it uses this node as a `--source-node`. A `--source-node` source
lists no sample depths: the far node owns its radio's depth, so a scan's `bits` on it is refused. A rigid page `spectrum` job persisted by an older
version resumes rigid (it holds its source); the page reuses an elastic spectrum job before it,
and stopping it from its row lets the page start an elastic one.

## Use another node's source

![Node B uses a source of node A: at its start B reads A's source list with A's secret; a job on B makes B start a passthrough job on A's source, which A decides under its own leases; if the band fits, IQ flows back as VITA 49.2 packets, else B's request fails with A's refusal; B stops the passthrough job 2 s after its last job ends.](../diagrams/federation.svg)

A node can use a source of another node. `--source-node ID=SOURCE@URL` (URL is
`http://HOST:PORT` of the other node's `serve --listen`) registers source `SOURCE` of that node
as local source `ID`. The other node's secret comes from `ZETA_NODE_SECRET_<ID>` (`ID`
upper-cased, other characters as `_`, so `pi-0` reads `ZETA_NODE_SECRET_PI_0`); there is no flag
for it, so it never shows in `ps`. The source is `remote` and `push`, with the remote's
capabilities except `max_bandwidth_hz`, which is capped at 250 kHz so that a node on WiFi ships
narrowband by default. Append `,max_bandwidth_hz=N` (1-20000000) to widen it; the remote's own
limit still applies, so a 48 kHz file source stays 48 kHz. The cap also holds for the rate the
remote actually ships: a remote that cannot go that low (a HackRF's minimum is 1 Msps) is stopped
again and the tune fails `out_of_range`, saying the rate it ships and the `max_bandwidth_hz` that
would admit it.

Each tune starts a `passthrough` job on the remote source, centred and as wide as the local
request, and subscribes to its IQ stream; layer 1 runs on the local node, the remote only
channelises. A retune to another band stops the previous remote job first (a tune to the same
band while the stream is live reuses it), and the remote job holds the remote source's lease, so
the remote's `source list` shows the `passthrough` job as a holder. When the last local job on
the source stops, the remote job is stopped after a 2 s grace, so a job restarted within it
keeps the same remote stream. On exit (Ctrl-C or SIGTERM on `serve`, so `systemctl stop` too, or
the end of a one-shot command) the remote job is stopped and the exit waits for the remote node
to confirm. Packets lost in transit and `lagged` notices are counted and logged to stderr at most
every 10 s (`zeta-source-node: ID: N packets lost, M lag events`).

## Two nodes on one machine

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

## What crosses the wire

What crosses the wire is the stream websocket of [Transports](../reference/transports.md) in binary mode, `GET /stream/{id}?format=binary`
(the default `format=text` is unchanged). IQ goes as VITA 49.2 signal-data packets (`ci16`
samples, at most 16 384 per packet) with a context packet first and then about once a second
carrying the RF centre, sample rate and bandwidth; each packet is one binary websocket message.
Audio, text and events go as the typed envelope, the plugin wire's data-frame framing
(`u32LE header_len | frame summary JSON | u32LE body_len | body`, the body `f32` LE PCM for
audio (interleaved; the header payload's `channels`, 1 when absent, and `samples` per channel, so the body is `samples × channels × 4` bytes), UTF-8 for text, empty for events). The server sends nothing until the client grants
credit with a text message `{"type":"credit","packets":N}` (N in 1..=4096; at most 65 536
outstanding); each binary message spends one. A frame that finds no credit is skipped, not
queued, and the count goes out as `{"type":"lagged","missed":K}` before the next frame sent.
`--source-node` grants 256 at open and 128 more every 128 messages consumed.

## VITA 49.2 over UDP

`--source-vrt ID=udp://ADDR:PORT` receives VITA 49.2 packets on UDP, one packet per datagram,
from any sender that speaks it (the packets `--source-node` receives are the same encoding).
`ADDR` must be a LAN address (`0.0.0.0` listens on every interface). The sender sets the
frequency and rate from its context packets, so a job's band must lie inside the band last
announced; before the first context packet a tune waits up to 1.5 s for one. The port follows
one sender: the stream id of the first context packet is pinned, packets of another stream id
are dropped once data has arrived, and so is a data packet whose timestamp runs backwards (a
duplicated or reordered datagram); both are counted. The `--source-vrt` ingest is
unauthenticated: anyone who can reach the port can feed it, so bind a specific LAN address
rather than `0.0.0.0`, on a trusted segment.

## A Raspberry Pi at the antenna

A Raspberry Pi 5 at the antenna is the intended remote: [deploy/pi/README.md](../../deploy/pi/README.md)
cross-builds `zeta` for aarch64, smoke-tests it under qemu and installs it as a systemd service
that refuses to start without a real secret. The operator's own machine then federates it with `--source-node`.

## Prefer a federating `serve`

> [!NOTE]
> In a two-host test against a USRP B210, the one-shot form (`job start ... --then-tail`) on a
> remote source streamed for 10 s but produced no events in two runs, while the same job under
> `serve` did. On one machine with a file source the one-shot form works. Prefer a federating
> `serve` until this is resolved.
