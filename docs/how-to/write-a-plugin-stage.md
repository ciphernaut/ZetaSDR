# Write a plugin stage

This page adds a stage kind as a separate program that speaks the plugin protocol.

`--plugin KIND=/abs/path` registers a program as stage kind `KIND`. You can use it in any graph
(`graph put`), like a built-in stage.

## Before you start

- A program that speaks plugin protocol 1 on its stdio. `crates/zeta-plugin/src/wire.rs` has the full definition.
- For Python: `sdk/python/zeta_plugin`, a Python SDK that uses only the standard library.

## Steps

1. Write the plugin. In Python, call `zeta_plugin.run(kind, inputs, outputs, params_schema, on_frame)`.
2. Start the node with `--plugin KIND=/abs/path`, an absolute path to the program.
3. Start a job, and put a graph that uses the stage kind with `graph put`.
4. List the job's streams, and tail the plugin's output stream.

`examples/python/gain.py` is the example: iq in, iq out, and every sample times `params.factor`.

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

## Check the result

`stream list` shows the job's two iq streams: the source's and the plugin's. `stream tail` prints
the plugin's frames.

The node probes every `--plugin` at startup, one-shot commands too. So each plugin costs a process
start. A failed probe exits 1, naming the flag. So does a `hello` whose kind differs from `KIND`.

## The plugin protocol

| Message | Form |
|---|---|
| A control message | One line of JSON. |
| A data frame | A 0x00 byte, a length-prefixed JSON header (the websocket's frame message) and a length-prefixed body. |

The body of a data frame depends on the stream kind:

| Stream kind | Body |
|---|---|
| `iq` | Interleaved `f32` LE, SigMF `cf32_le` |
| `audio` | `f32` LE |
| `event`, `text` | No body |

The exchange runs in this order:

| Order | Sender | Message |
|---|---|---|
| 1 | The plugin | `hello`, within 5 s: its kind, its one input stream kind, its output stream kinds and its params schema. The host refuses a `hello` with more than one input kind. |
| 2 | The host | `run`, with the params and the output stream ids. |
| 3 | The host | The frames, `lagged` and `closed`. |
| 4 | The host | `stop`, at the end. |

The node copies the plugin's stderr to its own stderr, prefixed `[plugin KIND]`.

## What the node does to a plugin

Plugins are untrusted. Each job run spawns a fresh process.

- The path must be absolute: no `PATH` lookup, and no shell.
- The process leads its own process group. The node kills the whole group when the stage ends.
- The node checks the plugin's output frames against the run's output streams. The frames get the run's `source` and `job`.
- The node clears the plugin's environment, except `PATH`, `HOME`, `LANG`, `LC_ALL`, `LC_CTYPE`, `TERM` and `PYTHONPATH`.
- It also sets `PYTHONUNBUFFERED=1`.

To hand a plugin a variable, set `ZETA_PLUGIN_ENV_<NAME>`. It arrives as `<NAME>`. Nothing else
reaches the plugin, `ZETA_SECRET` included.

## Related

- [Jobs and stages](../concepts/jobs-and-stages.md): graphs, stages and streams.
- [Transports](../reference/transports.md): the websocket's frame message.
- [Glossary: stage kind](../reference/glossary.md#stage-kind).
