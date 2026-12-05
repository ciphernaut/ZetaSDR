# Speech backends

This page lists the speech backends that turn a channel's audio into text, the protocol a speech daemon speaks, and how nodes share one.

A ZetaSDR node transcribes a channel by attaching a `transcribe` job to a running demodulator
job (`zeta job attach --kind transcribe --job ID`). The chain is `stream_in → denoise → vad →
transcribe`. The last stage hands each utterance, as a 16 kHz mono WAV, to a **speech backend**.
The operator chooses it with a global flag.

[Set up a speech backend](../how-to/set-up-a-speech-backend.md) installs `local-voice` on a node's
host, runs your own daemon, and shares one daemon between nodes. The recipe for using a backend is
in `docs/agents/field-craft.md` ("Transcribing a channel").

## The backend flags

| Flag | Variable | Backend | Default |
|---|---|---|---|
| `--stt-socket PATH` | `ZETA_STT_SOCKET` | A speech daemon on a Unix socket | `$XDG_RUNTIME_DIR/voiced.sock` when that file exists |
| `--stt-node URL` | `ZETA_STT_NODE`; the secret in `ZETA_STT_NODE_SECRET` | Another node's `POST /stt` | — |
| `--stt-url URL` | `ZETA_STT_URL`; the bearer, if any, in `ZETA_STT_URL_KEY` | A Whisper server over HTTP; see [A Whisper server over the network](../how-to/transcribe-a-channel.md#a-whisper-server-over-the-network) | — |

The three flags are exclusive (exit 1). Without any, a `transcribe` job fails with a reason
naming the missing backend.

## The daemon protocol

Any daemon that speaks this protocol on a Unix socket is a backend. One connection per
request; a request is one line, the answer is one line of at most 64 KiB:

```text
file:<absolute path to a 16 kHz mono s16 WAV>\n   ->   ok:<text>\n   |   error:<message>\n
languages\n                                      ->   ok:<comma-separated codes>\n
```

- The node writes each utterance to a WAV file in its state directory, and sends its absolute
  path. The node removes the file after the reply, so the daemon only reads it.
- `languages` is asked once, when the node builds the backend, with a 2 s limit. Any other
  answer (`error:unknown command`, nothing within 2 s, no socket) means `en`.
- A job's `language` that the daemon did not list fails before the daemon is contacted.

`examples/python/stt_daemon_stub.py` is a complete daemon in about 45 lines. It answers a fixed
text for every `file:`, and `ok:en,de` for `languages`. It is the place a Whisper or Vosk wrapper
starts: replace `transcribe()` with a call into the model.

A backend that lives inside the node's process instead implements the
`zeta_speech::SpeechBackend` trait (`crates/zeta-speech/src/backend.rs`). `SocketBackend`,
`NodeBackend` and `UrlBackend` are its implementations.

## One daemon for several nodes

With `--stt-node`, a node forwards each utterance to the node that serves the daemon.

- The secret is read from `ZETA_STT_NODE_SECRET` and never printed or put on a command line.
- Each utterance is forwarded to that node's `POST /stt?lang=CODE`: a 16 kHz mono `audio/wav`
  body, answered `{"text": "..."}`.
- A forwarded request carries `X-Zeta-Stt-Hop: 1`. A node whose own backend would forward it again
  answers 508 (`stt forwarding loop`). So a request is forwarded once, and two nodes pointing at
  each other fail instead of looping.
- `GET /stt/languages` answers `{"backend": NAME, "languages": [CODES]}` (503 without a backend).
- A node using `--stt-node` takes its languages from that answer, or `en` when the node is
  unreachable at start.
- `--stt-socket`, `--stt-node` and `--stt-url` are exclusive.

## Separation

`vad` gates the audio by energy over the noise floor. So music and other loud non-speech pass the
gate: they are gated, not separated, and are likely to be transcribed as nonsense.

Source separation is a slot in the chain: isolating the voice stem, for instance with Demucs on a
GPU host. An external plugin stage (audio in, audio out) replaces the `denoise` node, with
`graph get` and `graph put` on the attached job.

- `examples/python/separate_stub.py` is that plugin, with a pass-through body. Its docstring says
  what a real separator returns: the stem at 48 kHz mono, same length.
- Seconds of latency are fine, because `vad` and `transcribe` work on the frames' `t0`, not on
  arrival time.
- `crates/zeta/tests/speech_chain.rs` runs the stub in the chain.
- Register a plugin with `--plugin separate=/abs/path/separate_stub.py`.
