# Transcribe a channel

This page shows how to turn a demodulated channel into text with an attached `transcribe` job.

## The speech chain

Transcription of a radio channel. The crate `zeta-speech` holds the speech backends
(`SocketBackend` for a daemon on a Unix socket such as `local-voice`'s `voiced`, `NodeBackend`
for another node's `POST /stt`) and the `transcribe` stage; `zeta-dsp` holds `denoise` and
`vad`; `zeta-core` holds `stream_in`. The stages `stream_in`, `denoise`, `vad` and `transcribe`
form the chain of an **attached job**, which reads another job's audio instead of the radio:

```bash
Z=./target/debug/zeta
$Z --node http://field-host:7979 job start --kind wfm_demod --source b210 --center-hz 100500000 --bandwidth-hz 200000
$Z --node http://field-host:7979 job attach --kind transcribe --job <wfm job id>
$Z --node http://field-host:7979 stream list    # the attached job's two event streams
```

`zeta job attach --kind transcribe --job ID [--language CODE]` creates the attached job; the
node needs a speech backend, chosen with the global flags `--stt-socket PATH` (default
`$XDG_RUNTIME_DIR/voiced.sock` when it exists), `--stt-node URL` (secret in
`ZETA_STT_NODE_SECRET`) or `--stt-url URL`, which are exclusive. `denoise` is RNNoise
through `nnnoiseless` (BSD-3-Clause, weights embedded). Source separation, for music under
speech, is a slot filled by an external audio plugin, for instance a Demucs wrapper on a GPU
host: `examples/python/separate_stub.py` shows the contract and
[Speech backends](../reference/speech-backends.md#separation) how to swap it into the chain.
[Speech backends](../reference/speech-backends.md) also covers installing `local-voice` on a node's host, writing
your own daemon and sharing one daemon between nodes.

## A Whisper server over the network

`--stt-url URL` (env `ZETA_STT_URL`) sends each utterance to a Whisper server on another host.
`URL` is the full endpoint, used as given. The node `POST`s a `multipart/form-data` form: the
utterance's WAV as `file`, `response_format=json`, `language`, and `model` when
`--stt-url-model NAME` is given. The server answers JSON with a `text`. The server's bearer, if
it wants one, is read from `ZETA_STT_URL_KEY` and never printed. `GET /stt/languages` answers
from `--stt-url-languages en,de` (default `en`); the server's own model list is not asked. Two
servers answer this way:

```bash
# an OpenAI-compatible server (faster-whisper-server, speaches, vLLM)
ZETA_STT_URL_KEY=KEY zeta serve --listen 7979 --secret "$S" \
    --stt-url http://gpu-host:8000/v1/audio/transcriptions --stt-url-model Systran/faster-whisper-small
# whisper.cpp's server
zeta serve --listen 7979 --secret "$S" --stt-url http://gpu-host:8080/inference
```

Network caveat: an utterance is up to about 480 kB (16 kHz 16-bit mono, at most 15 s), sent as
one burst after it ends, not streamed. One channel is nothing on a LAN, but many channels on a
slow uplink (a Pi at the antenna on WiFi) see the upload time count against the 30 s busy
window, so calls drop as `busy` before the GPU is the limit. The audio of third-party
transmissions leaves the host with this flag: that is the operator's choice.

## Short utterances and the queue

`transcribe` drops utterances shorter than
`min_utterance_ms` (default 700, counted in the job context as `transcribe.short`), and the speech
daemon queue holds 4 requests: a transcript event carries `queued_ms`, and a dropped one a `reason`
(`queue` or `busy`).

## Only the channels in use

`examples/python/cb_watch.py` (standard library only) runs demodulators only on the channels in
use: one elastic `spectrum` job on the source, a channel whose peak is `--open-db` (10) over the
row's floor gets `fm_demod` plus `transcribe`, up to `--max-tuners` (8), and both stop after
`--idle-s` (60) quiet seconds or at SIGINT/SIGTERM. `--dry-run` lists the channels inside the
capture and starts nothing:

```bash
ZETA_SECRET=... python3 -I examples/python/cb_watch.py --node http://field-host:7979 \
  --secret-env ZETA_SECRET --source b210 --dry-run
```

## The speech level of vocoder speech

The rows that decode vocoder speech (`dmr_decode`, `p25_decode`, `m17_decode`) level that speech to a target. `speech_level` on `job_start` is `auto` to steer the decoded speech to the row's target level, or `off` to play it as the vocoder made it. `null`, or leaving the field out, takes the row's own `speech_level`, which `modes_list` shows. The job's record keeps the value, so a restart or a retune resumes it. On any other kind the field is refused with `speech_level: <kind> has no vocoder speech`. A set file can carry `speech_level` too; see [Start a named set](start-a-set.md).
