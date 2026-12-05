# Transcribe a channel

This page turns a demodulated channel into text, with an attached `transcribe` job.

An attached job reads another job's audio instead of the radio. The stages `stream_in`, `denoise`,
`vad` and `transcribe` form its chain.

## Before you start

The node needs a speech backend. Choose one with a global flag. The flags are exclusive.

| Flag | Backend |
|---|---|
| `--stt-socket PATH` | A daemon on a Unix socket, such as `local-voice`'s `voiced`. The default is `$XDG_RUNTIME_DIR/voiced.sock`, when it exists. |
| `--stt-node URL` | Another node's `POST /stt`. The secret is in `ZETA_STT_NODE_SECRET`. |
| `--stt-url URL` | A Whisper server on another host. See [A Whisper server over the network](#a-whisper-server-over-the-network). |

[Set up a speech backend](set-up-a-speech-backend.md) installs `local-voice` on a node's host,
runs your own daemon, and shares one daemon between nodes.

## Steps

1. Start a demodulator job on the channel.
2. Attach a `transcribe` job to it: `zeta job attach --kind transcribe --job ID [--language CODE]`.
3. List the streams. The attached job has two event streams.

```bash
Z=./target/debug/zeta
$Z --node http://field-host:7979 job start --kind wfm_demod --source b210 --center-hz 100500000 --bandwidth-hz 200000
$Z --node http://field-host:7979 job attach --kind transcribe --job <wfm job id>
$Z --node http://field-host:7979 stream list    # the attached job's two event streams
```

## Check the result

- `stream list` shows the attached job's two event streams.
- Transcript events arrive when someone speaks. Each carries `queued_ms`.
- A dropped utterance carries a `reason`: `queue` or `busy`.

## The speech chain

| Part | Crate | What it does |
|---|---|---|
| `stream_in` | `zeta-core` | Reads the other job's audio. |
| `denoise` | `zeta-dsp` | RNNoise, through `nnnoiseless` (BSD-3-Clause, weights embedded). |
| `vad` | `zeta-dsp` | Finds the utterances. |
| `transcribe` | `zeta-speech` | Sends each utterance to the speech backend. |
| `SocketBackend`, `NodeBackend` | `zeta-speech` | The backends for a Unix socket daemon, and for another node. |

Source separation, for music under speech, is a slot. An external audio plugin fills it, for
instance a Demucs wrapper on a GPU host. `examples/python/separate_stub.py` shows the contract.
[Speech backends](../reference/speech-backends.md#separation) says how to swap it into the chain.

## A Whisper server over the network

`--stt-url URL` (env `ZETA_STT_URL`) sends each utterance to a Whisper server on another host.
`URL` is the full endpoint, used as given.

The node `POST`s a `multipart/form-data` form with these fields:

- the utterance's WAV as `file`;
- `response_format=json`;
- `language`;
- `model`, when `--stt-url-model NAME` is given.

The server answers JSON with a `text`. If the server wants a bearer, the node reads it from
`ZETA_STT_URL_KEY`, and never prints it. `GET /stt/languages` answers from
`--stt-url-languages en,de` (default `en`). The node does not ask for the server's own model list.

Two servers answer this way:

```bash
# an OpenAI-compatible server (faster-whisper-server, speaches, vLLM)
ZETA_STT_URL_KEY=KEY zeta serve --listen 7979 --secret "$S" \
    --stt-url http://gpu-host:8000/v1/audio/transcriptions --stt-url-model Systran/faster-whisper-small
# whisper.cpp's server
zeta serve --listen 7979 --secret "$S" --stt-url http://gpu-host:8080/inference
```

An utterance is up to about 480 kB: 16 kHz 16-bit mono, at most 15 s. The node sends it as one burst
after it ends, not as a stream. One channel is nothing on a LAN.

Many channels on a slow uplink are different, such as a Pi at the antenna on WiFi. The upload time
counts against the 30 s busy window. So calls drop as `busy` before the GPU is the limit.

> [!CAUTION]
> With this flag, the audio of third-party transmissions leaves the host. That is the operator's
> choice.

## Short utterances and the queue

`transcribe` drops utterances shorter than `min_utterance_ms`, 700 by default. The job context
counts them as `transcribe.short`.

The speech daemon queue holds 4 requests. A transcript event carries `queued_ms`. A dropped one
carries a `reason`: `queue` or `busy`.

## Only the channels in use

`examples/python/cb_watch.py` runs demodulators only on the channels in use. It needs only the
standard library.

- It runs one elastic `spectrum` job on the source.
- A channel whose peak is `--open-db` (10) over the spectrum row's floor gets `fm_demod` plus `transcribe`.
- It runs up to `--max-tuners` (8) channels at once.
- Both jobs stop after `--idle-s` (60) quiet seconds, or at SIGINT/SIGTERM.
- `--dry-run` lists the channels inside the capture window, and starts nothing.

```bash
ZETA_SECRET=... python3 -I examples/python/cb_watch.py --node http://field-host:7979 \
  --secret-env ZETA_SECRET --source b210 --dry-run
```

## The speech level of vocoder speech

The mode rows that decode vocoder speech (`dmr_decode`, `p25_decode`, `m17_decode`) level that
speech to a target.

| `speech_level` on `job_start` | Effect |
|---|---|
| `auto` | Steers the decoded speech to the mode row's target level. |
| `off` | Plays the speech as the vocoder made it. |
| `null`, or the field left out | Takes the mode row's own `speech_level`, which `modes_list` shows. |

The job's record keeps the value, so a restart or a retune resumes it. On any other job kind, the
node refuses the field with `speech_level: <kind> has no vocoder speech`. A set file can carry
`speech_level` too. See [Start a named set](start-a-set.md).

## Related

- [Set up a speech backend](set-up-a-speech-backend.md): install and share a speech daemon.
- [Speech backends](../reference/speech-backends.md): the backend flags and the daemon protocol.
- [Listen to UHF CB with transcription](listen-to-uhf-cb-with-transcription.md): a transcriber on every channel.
- [Glossary: attached job](../reference/glossary.md#attached-job).
