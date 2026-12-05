# Write a plugin stage

This page shows how to add a stage kind as a separate program that speaks the plugin protocol.

## The plugin protocol

`--plugin KIND=/abs/path` registers a program as stage kind `KIND`, usable in any graph
(`graph put`) like a built-in stage. The program is a separate process speaking plugin protocol 1
on its stdio (`crates/zeta-plugin/src/wire.rs` has the full definition):

- control messages are one line of JSON; data frames are a 0x00 byte, a length-prefixed JSON
  header (the websocket's frame message) and a length-prefixed body (`iq`: interleaved `f32` LE,
  SigMF `cf32_le`; `audio`: `f32` LE; `event` and `text`: no body);
- the plugin's first message is `hello` (kind, its one input stream kind, output stream kinds,
  params schema), within 5 s; a `hello` with more than one input kind is refused; the host
  answers `run` with the params and output stream ids, then streams frames, `lagged` and
  `closed`, and ends with `stop`. stderr is copied to the node's stderr prefixed `[plugin KIND]`.

The node probes every `--plugin` at startup (one-shot commands too, so each costs a process
start); a failed probe, or a `hello` whose kind differs from `KIND`, exits 1 naming the flag.
Each job run spawns a fresh process. Plugins are untrusted: the path must be absolute (no `PATH`
lookup, no shell), the process leads its own process group and the whole group is killed when
the stage ends, its output frames are checked against the run's output streams and get the run's
`source` and `job`, and its environment is cleared except `PATH`, `HOME`, `LANG`, `LC_ALL`,
`LC_CTYPE`, `TERM` and `PYTHONPATH` (plus `PYTHONUNBUFFERED=1`). To hand a plugin a variable,
set `ZETA_PLUGIN_ENV_<NAME>`; it arrives as `<NAME>`. Nothing else reaches it, `ZETA_SECRET`
included.

## A Python plugin

`sdk/python/zeta_plugin` is a standard-library-only Python SDK: a plugin calls
`zeta_plugin.run(kind, inputs, outputs, params_schema, on_frame)`. `examples/python/gain.py`
(iq in, iq out, every sample times `params.factor`) is the example:

```bash
A="--state-dir scratch/st --source-file tone=scratch/fx/tone.sigmf-meta"
ZETA_SECRET=correct-horse-battery ./target/debug/zeta $A \
  --plugin gain=$PWD/examples/python/gain.py serve --listen 127.0.0.1:7373

export ZETA_NODE=http://127.0.0.1:7373 ZETA_SECRET=correct-horse-battery   # second terminal
./target/debug/zeta job start --kind passthrough --source tone --center-hz 100000000 --bandwidth-hz 12500
echo '{"id":"gain-graph","nodes":[{"id":"g","kind":"gain","params":{"factor":0.5}}],"edges":[]}' \
  > scratch/gain-graph.json
./target/debug/zeta graph put --job <JOB> --file scratch/gain-graph.json
./target/debug/zeta stream list                     # the job's two iq streams: source and gain
./target/debug/zeta stream tail --stream <STREAM> --max-frames 3 --timeout-ms 3000
```
