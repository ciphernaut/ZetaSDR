# Python examples

Four small programs, standard library only. Each file's docstring is its full description.

- [`gain.py`](gain.py): a plugin stage, IQ in and IQ out, every sample multiplied by
  `params.factor`. The shortest complete use of the [plugin SDK](../../sdk/python/README.md);
  [Write a plugin stage](../../docs/how-to/write-a-plugin-stage.md) runs it.
- [`separate_stub.py`](separate_stub.py): a plugin stage for the source-separation slot, audio
  in and audio out. It passes audio through unchanged and marks where a vocal-stem model goes.
  [speech-backends.md](../../docs/reference/speech-backends.md) says how it replaces the `denoise` node of a transcription
  job.
- [`stt_daemon_stub.py`](stt_daemon_stub.py): a stub speech daemon for `zeta serve
  --stt-socket`, answering a fixed text. It is where a wrapper around your own speech model
  starts; [speech-backends.md](../../docs/reference/speech-backends.md) describes the protocol.
- [`cb_watch.py`](cb_watch.py): a client of a running node, over `POST /op`. It watches a
  source's capture with one `spectrum` job and runs an `fm_demod` with an attached `transcribe`
  only on the channels of a plan that are in use, stopping both when a channel goes idle.
  `--dry-run` prints the plan channels inside the capture and starts nothing.
