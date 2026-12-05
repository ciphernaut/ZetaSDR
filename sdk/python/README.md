# The Python plugin SDK

This page gives the API of `zeta_plugin`, the Python plugin SDK.

`zeta_plugin` lets a Python program be a stage in a job's graph. The node starts the program as
a separate process (`--plugin KIND=/abs/path`) and exchanges frames with it over its stdin and
stdout, in plugin protocol 1. The SDK is one file, uses the standard library only, and has
nothing to install: a plugin puts `sdk/python` on its `sys.path` and imports it.

[Write a plugin stage](../../docs/how-to/write-a-plugin-stage.md) says how the node registers,
probes and confines a plugin, and what the protocol's messages are. The definition of the
protocol is the docstring at the top of [`zeta_plugin/__init__.py`](zeta_plugin/__init__.py),
the same text as `crates/zeta-plugin/src/wire.rs`.

## A plugin

This is [`examples/python/gain.py`](../../examples/python/gain.py) without its path set-up: IQ
in, IQ out, every sample multiplied by `params.factor`.

```python
import zeta_plugin

PARAMS_SCHEMA = {
    "type": "object",
    "properties": {"factor": {"type": "number"}},
    "required": ["factor"],
    "additionalProperties": False,
}

def on_frame(params, frame):
    return frame.with_samples([s * params["factor"] for s in frame.samples])

if __name__ == "__main__":
    zeta_plugin.run("gain", ["iq"], ["iq"], PARAMS_SCHEMA, on_frame)
```

Register it and use the kind in a graph like a built-in stage:

```bash
zeta --plugin gain=$PWD/examples/python/gain.py serve --listen 127.0.0.1:7979
```

## `run(kind, inputs, outputs, params_schema, on_frame, on_lagged=None)`

`run` says hello, waits for the host's `run` message, and calls back once per input frame until
the input closes. It then returns, and the process should exit 0.

- `kind` is the stage kind, the same name as in `--plugin KIND=...`.
- `inputs` lists the one stream kind the plugin accepts (`["iq"]`, `["audio"]`, `["event"]` or
  `["text"]`). The host refuses a plugin with more than one input kind.
- `outputs` lists the kinds of its output streams.
- `params_schema` is the JSON schema of the stage's `params`.
- `on_frame(params, frame)` returns `None`, a `Frame` or a list of `Frame`s. Each is sent on the
  first output stream of its kind.
- `on_lagged(params, missed)` is told how many input frames the host dropped. It can return
  frames the same way.

An exception in a callback is reported to the host as an `error` message, and the process
exits 1. While `run` runs, `print` goes to stderr, which the node copies to its own log prefixed
`[plugin KIND]`. Stdout carries the protocol.

## `Frame`

- `kind`: `"iq"`, `"audio"`, `"event"` or `"text"`.
- `header`: the frame header as a dict (`stream`, `source`, `job`, `channel`, `start_ns`,
  `end_ns` and `payload`).
- `samples`: a list of `complex` for IQ, and `None` for events and text. For audio, a list of
  `float`, interleaved when there is more than one channel.
- `payload`: the IQ or audio summary (`sample_rate_hz`, `samples`, and `center_hz` or
  `channels` and `peak`), the event value, or the text.
- `channels`: an audio frame's channel count.
- `with_samples(samples)`: a copy carrying new samples, with the payload's sample count (and an
  audio frame's `peak`) updated. Use it to return processed samples with the input's timing.

`encode_control`, `encode_frame` and `read_message` are the codec underneath, for a plugin that
wants its own loop. A malformed message raises `ProtocolError`.

## Tests

`test_sdk.py` holds the SDK's own checks. `crates/zeta-plugin/tests/python.rs` runs them and
drives `gain.py` through a real node, so `cargo test -p zeta-plugin` covers the SDK when
`python3` is on `PATH`.
