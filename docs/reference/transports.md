# Transports

This page lists how a node is reached and served: the HTTP and websocket API, one-shot and remote CLI commands, and the agent.

## The HTTP and websocket API

Every transport is a thin adapter over the same `Node::apply`, so the CLI, HTTP, MCP and the
in-process agent run the same operations. Nothing is exposed without a shared secret.

`zeta serve --listen` also serves an authenticated HTTP and websocket API.

| Flag or variable | Meaning | Default |
|---|---|---|
| `zeta serve --listen PORT` | Binds 127.0.0.1 | — |
| `--listen ADDR:PORT` | Binds a LAN address | — |
| `--secret` or `ZETA_SECRET` | The bearer secret, which the API needs. Prefer the variable: `--secret` is visible in `ps`. Secrets under 12 characters draw a warning. | — |
| `--max-streams N` or `ZETA_MAX_STREAMS` | The most stream websockets the node holds open at once. A page holds one per shown stream. Past the bound, a stream is refused with `too many stream connections`. | 64 |

Every request, `/health` included, must carry `Authorization: Bearer <secret>`, else it gets 401.
[Websocket authentication](#websocket-authentication) gives the exceptions and the websocket form.

| Route | Meaning |
|---|---|
| `GET /health` | The node's health; the next table gives its fields |
| `POST /op` | Apply one operation (`{"op": ...}` JSON) |
| `GET /schema` | The operation schema |
| `GET /streams` | The live streams |
| `GET /operating-guide` | The node's agent guide |
| `GET /stream/{id}` | The websocket of one stream; a video stream in `?format=binary` is PNG pictures, `&video=smooth\|sharp\|thumb` (default `smooth`), the newest frame only, `lagged.missed` counting the skipped |
| `GET /stream/{id}` of a source's feed | Every event of every job on the source over one socket; the feed is the `event` stream in `GET /streams` with that `provenance.source` and `job: null` |
| `GET /artefacts/{file}` | A stored artefact's bytes, named `<id>.<ext>` from `artefacts_list`; its record's `media_type` |
| `GET /streams/{id}/tail?max_frames=N&timeout_ms=T` | The `stream_tail` operation: up to N frames arriving within T ms |

| `GET /health` field | Meaning |
|---|---|
| `status`, `version` | The node's status and version |
| `build` | The build the node runs: `ZETA_BUILD_ID` if set, else version plus the executable's modification time. The web page reloads itself when it changes or the uptime goes backwards. |
| `uptime_s` | The node's uptime, in seconds |
| `ws_connections` | The open websocket connections |
| `stages_running` | The stages running |
| `ws_dropped_slow` | Since start: sockets closed for a slow reader |
| `ws_credit_skipped` | Since start: binary frames skipped for want of credit |
| `video_frames_sent`, `video_frames_skipped` | Since start: video frames sent, and video frames not sent (a newer one first, lag or unencodable). The skipped count is the sum of the sockets' `lagged.missed`. |

`POST /op` answers 504 if an operation takes longer than 30 s.

`GET /streams/{id}/tail` applies `stream_tail` and returns exactly what `POST /op` returns for it:
`{"result":"frames","value":
{"frames":[...],"missed":N}}`. The limits are 1..=1000 frames and 1..=10000 ms. So a tail over
HTTP is bounded by the operation's own 10 s, well inside the 30 s.

The websocket sends text messages tagged by `type`:

| Message | Meaning |
|---|---|
| `{"type":"frame", ...}` | One frame, in the same shape as a `stream_tail` frame: `stream`, `kind`, `source`, `job`, `channel`, `start_ns`, `end_ns` and a `payload` summary. Sample data does not cross the wire in this mode; see [Federation](../how-to/federate-two-nodes.md) for `?format=binary`. |
| `{"type":"lagged","missed":N}` | Reports dropped frames |
| `{"type":"closed","reason":...}` | Ends the stream |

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

`iq read` writes the span as a stored capture in `<state-dir>/bursts`, a SigMF pair, and prints
its path and id. `job retune` keeps the job id, and the jobs attached to it follow the retune.

While `zeta serve` runs, it holds `serve.lock`, and a one-shot command that changes the state
exits 2. [The state directory](state-directory.md#servelock-and-one-shot-commands) lists those
commands and the error.

`job start ... --then-tail N,MS` starts the job and tails up to N frames from its event stream
(else its audio stream), waiting up to MS ms. It then stops the job unless you give `--keep`, and
prints `[job, frames, {"stopped": bool}]`. If the job is not running (for example it failed), it
prints `[job, job_record]` and exits 2. `zeta stream tail` tails a stream on its own.
`--then-tail` is not supported with `--node` yet: start the job remotely, then run `stream list`
and `stream tail`.

## Serving, and commands to a running node

`zeta serve --listen` runs in the foreground, so the commands that follow it run in a second
terminal.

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

A program row that reads IQ through a fifo uses the node's run directory.
[The state directory](state-directory.md#the-run-directory) gives its rules, `--run-dir` and
`ZETA_RUN_DIR`.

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

`zeta ask` lets a local model satisfy a request by calling the operations. It works against any
OpenAI-compatible endpoint, with thinking off, a token budget per turn, bounded turns and a
readiness wait:

```bash
./target/debug/zeta ask "what sources are there?" --llm-url http://127.0.0.1:8080 --llm-model gemma-4-12b
```

`zeta ask` reads its request from stdin, so a `local-voice` transcript can be piped in.

| Flag | Variable | Meaning |
|---|---|---|
| `--max-turns N` | — | Bounds the model turns |
| `--allow-stop` | — | Lets the agent stop jobs. Refused otherwise. |
| `--allow-replace` | — | Lets the agent stop the holders a conflict names. Refused otherwise. |
| `--allow-delete` | — | Lets the agent delete stored captures (`capture_delete`). Refused otherwise. |
| `--allow-signatures` | — | Lets the agent accept, reject, retract or delete learned signatures. Refused otherwise. |
| `--guide-file FILE` | — | Reads the operating guide (the system prompt and the tool notes) from FILE, in place of the node's. |
| `--radio ID` | `ZETA_RADIO` | The default radio |
| `--radio-policy focus\|focus-fallback\|free-first\|ask` | `ZETA_RADIO_POLICY` | The radio policy |
| `--radio-prefer IDS` | `ZETA_RADIO_PREFER` | The preference order, comma-separated |

With none of the radio flags, the agent has no context and takes the first free radio
(`free-first`).

The agent is told to use `plan_start` (`zeta plan start`) for a job kind on every channel of a
channel plan. Its `plan_start` takes `group` in place of `channels`, and `jobs_stop` takes `group`
beside `plan`; [Listen to UHF CB with transcription](../how-to/listen-to-uhf-cb-with-transcription.md#start-part-of-the-channel-plan)
gives the details. It is told never to stop or replace jobs the request did not name
(`not_allowed`, unlocked per run).
