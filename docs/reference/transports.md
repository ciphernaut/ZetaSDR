# Transports

This page lists how a node is reached and served: the HTTP and websocket API, remote CLI commands, the run directory and the agent.

## The HTTP and websocket API

Every transport is a thin adapter over the same `Node::apply`, so the CLI, HTTP, MCP and the
in-process agent run the same operations. Nothing is exposed without a shared secret.

`zeta serve --listen PORT` (binds 127.0.0.1) or `--listen ADDR:PORT` (a LAN address) also serves
an authenticated HTTP and websocket API. It needs a bearer secret, from `--secret` or
`ZETA_SECRET` (prefer the variable: `--secret` is visible in `ps`; secrets under 12 characters
draw a warning). Every request, `/health` included, must carry `Authorization: Bearer <secret>`,
else it gets 401.

`--max-streams N` (or `ZETA_MAX_STREAMS`, default 64) bounds the stream websockets the node holds
open at once; a page holds one per shown stream, and past the bound a stream is refused with
`too many stream connections`.

| Route | |
|---|---|
| `GET /health` | status, version, `build` (the build the node runs: `ZETA_BUILD_ID` if set, else version plus the executable's modification time; the web page reloads itself when it changes or the uptime goes backwards), uptime, websocket connections, `stages_running`, and the websocket counters since start: `ws_dropped_slow` (sockets closed for a slow reader), `ws_credit_skipped` (binary frames skipped for want of credit), `video_frames_sent` and `video_frames_skipped` (video frames not sent: a newer one first, lag or unencodable; the sum of the sockets' `lagged.missed`) |
| `POST /op` | apply one operation (`{"op": ...}` JSON) |
| `GET /schema` | the operation schema |
| `GET /streams` | live streams |
| `GET /operating-guide` | the node's agent guide |
| `GET /stream/{id}` | websocket of one stream; a video stream in `?format=binary` is PNG pictures, `&video=smooth\|sharp\|thumb` (default `smooth`), the newest frame only, `lagged.missed` counting the skipped |
| `GET /stream/{id}` of a source's feed | every event of every job on the source over one socket; the feed is the `event` stream in `GET /streams` with that `provenance.source` and `job: null` |
| `GET /streams/{id}/tail?max_frames=N&timeout_ms=T` | the `stream_tail` operation: up to N frames arriving within T ms |

`plan_start` (`zeta plan start`) starts a kind on a plan's channels, with an optional attach, in one operation; a plan's named `groups` (`channel_plans`; on `uhf_cb_au`: `lower40_voice`, `upper40_voice`, `voice`, `repeater_outputs`, `data`) are taken by `group` in place of `channels`, and by `jobs_stop` beside `plan`; the agent is told to use it for a kind on every channel, and never to stop or replace jobs the request did not name (`not_allowed`, unlocked per run).

`POST /op` answers 504 if an operation takes longer than 30 s. `GET /streams/{id}/tail` applies
`stream_tail` and returns exactly what `POST /op` returns for it (`{"result":"frames","value":
{"frames":[...],"missed":N}}`, limits 1..=1000 frames and 1..=10000 ms), so a tail over HTTP is
bounded by the operation's own 10 s, well inside the 30 s.

The websocket sends text messages tagged by `type`: `{"type":"frame", ...}` carries one frame in
the same shape as a `stream_tail` frame (`stream`, `kind`, `source`, `job`, `channel`, `start_ns`,
`end_ns` and a `payload` summary; sample data does not cross the wire in this mode, see
[Federation](../how-to/federate-two-nodes.md) for `?format=binary`),
`{"type":"lagged","missed":N}` reports dropped frames and `{"type":"closed","reason":...}` ends
the stream.

## One-shot commands and `zeta serve`

A one-shot command opens the node, applies one operation, persists and exits. It does not resume
jobs. `zeta serve` resumes the persisted jobs and keeps them running until Ctrl-C.

- A one-shot `iq read` or `classify` waits up to 5 s for the source ring to cover the requested span.
- A file source plays in real time and loops.
- `--source-file` is not persisted: pass it on every invocation.

```bash
A="--state-dir scratch/state --source-file tone=scratch/fx/tone.sigmf-meta"
./target/debug/zeta $A iq read --source tone --start-ns 0 --end-ns 1000000000 --center-hz 100000000 --bandwidth-hz 48000
ls scratch/state/bursts                 # a .sigmf-meta / .sigmf-data pair
./target/debug/zeta $A job retune --job <id> --center-hz 100010000 --bandwidth-hz 10000   # same id; attached jobs follow
./target/debug/zeta $A job stop --job <id from job start>
```

`iq read` writes the span as a stored capture in `<state-dir>/bursts`, a SigMF pair, and prints its path and id. `job retune`
keeps the job id, and the jobs attached to it follow the retune.

While `zeta serve` runs, it holds `serve.lock` (its pid) in the state directory. The mutating
one-shot commands (`job start`, `job attach`, `job retune`, `job stop`, `graph put`,
`source ensure`) then exit 2 with `{"error": "other", "message": "zeta serve (pid N) owns this
state dir"}`. A lock whose pid is no longer alive is stale. The node checks liveness through
`/proc/<pid>`, so the check works on Linux only.

`job start ... --then-tail N,MS` starts the job and tails up to N frames from its event stream
(else its audio stream), waiting up to MS ms. It then stops the job unless you give `--keep`, and
prints `[job, frames, {"stopped": bool}]`. If the job is not running (for example it failed), it
prints `[job, job_record]` and exits 2. `zeta stream tail` tails a stream on its own.
`--then-tail` is not supported with `--node` yet: start the job remotely, then run `stream list`
and `stream tail`.

## Serving, and commands to a running node

`zeta serve --listen` runs in the foreground, so run the commands that follow in a second terminal.

```bash
A="--state-dir scratch/state3 --source-file tone=scratch/fx/tone.sigmf-meta"
ZETA_SECRET=correct-horse-battery ./target/debug/zeta $A serve --listen 127.0.0.1:7979

export ZETA_NODE=http://127.0.0.1:7979 ZETA_SECRET=correct-horse-battery
./target/debug/zeta job start --kind passthrough --source tone --center-hz 100000000 --bandwidth-hz 48000
./target/debug/zeta job list        # applied in the serving node; the job keeps running
curl -s -H "Authorization: Bearer $ZETA_SECRET" $ZETA_NODE/health
```

`--node URL --secret SECRET` (or `ZETA_NODE` and `ZETA_SECRET`) sends any CLI operation to a
running node instead of opening a local one. This is the way to change a node that `zeta serve`
owns. `--state-dir`, the `--source-*` flags and `--plugin` belong to the serving node and are
rejected.

## The run directory

A program row that reads IQ through a fifo (`input.via` `fifo`) makes one subdirectory of its own for each run, `external-<random>`, mode 0700 and created exclusively (an existing name is never reused), and removes it when the run ends. They go under `<state-dir>/run` unless `--run-dir PATH` (or `ZETA_RUN_DIR`) names another directory. The default is never guessed from where the binary lives: a packaged install passes the flag or sets the variable in its unit file, for example `/opt/<package>/var/run`, or the system temp directory. A missing run directory is made with mode 0700; an existing one keeps its mode (the system temp directory is shared), and the run's own subdirectory inside it stays 0700. A run directory other users can write to should carry the sticky bit (mode 1777, as the system temp directory does) or be private to the node's user: without it, another user can rename or delete the node's subdirectories, though not read them. `zeta serve` checks the directory at startup and exits naming it when it exists but is not a directory, or cannot be created or written; `zeta modes check` honours the flag and the variable too. A node that crashes leaves its subdirectories behind: nothing clears them at startup, under either the default or another directory, so remove stale `external-*` ones by hand.

## Websocket authentication

Only `/` and `/ui/*` (the static files, which hold no secret) are served without the secret.
Everything else still needs `Authorization: Bearer <secret>`. A browser cannot set that header on
a websocket, so `/stream/{id}` also accepts the secret as a subprotocol: offer
`["zeta", "zeta.bearer." + base64url(secret)]` (base64url without padding). This works for any
websocket client:

```bash
uv run --with websockets python - <<'PY'
import base64, json, os, urllib.request
from websockets.sync.client import connect
node, secret = "127.0.0.1:7979", os.environ["ZETA_SECRET"]
req = urllib.request.Request(f"http://{node}/streams", headers={"Authorization": "Bearer " + secret})
streams = json.load(urllib.request.urlopen(req))
ops = next(s["id"] for s in streams if s["provenance"]["source"] == "node")
feed = next((s["id"] for s in streams if s["provenance"]["source"] == "b210" and s["kind"] == "event" and s["provenance"]["job"] is None), None)  # connect to `feed` instead of `ops` below to watch the b210 radio (when it is not None)
proto = "zeta.bearer." + base64.urlsafe_b64encode(secret.encode()).decode().rstrip("=")
with connect(f"ws://{node}/stream/{ops}", subprotocols=["zeta", proto]) as ws:
    for msg in ws:
        print(msg)                                 # one {"type":"frame",...} per operation
PY
```

## The agent: `zeta ask`

`zeta ask` lets a local model satisfy a request by calling the operations, against any
OpenAI-compatible endpoint (thinking off, token budget per turn, bounded turns, readiness wait):

```bash
./target/debug/zeta ask "what sources are there?" --llm-url http://127.0.0.1:8080 --llm-model gemma-4-12b
```

`zeta ask` reads its request from stdin, so a `local-voice` transcript can be piped in. `--max-turns N` bounds the model turns; `--allow-stop` and `--allow-replace` let the agent stop jobs and stop the holders a conflict names, both refused otherwise. `--radio ID` (`ZETA_RADIO`) names the default radio, `--radio-policy focus|focus-fallback|free-first|ask` (`ZETA_RADIO_POLICY`) the policy and `--radio-prefer IDS` (`ZETA_RADIO_PREFER`, comma-separated) the preference order; with none of them the agent has no context and takes the first free radio (`free-first`).
