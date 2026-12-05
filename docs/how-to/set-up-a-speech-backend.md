# Set up a speech backend

This page installs a speech daemon on a node's host, runs a daemon of your own, or shares one daemon between several nodes.

## Before you start

- [Speech backends](../reference/speech-backends.md) gives the three backend flags and the daemon protocol.
- A node, built or installed. [Install a node](install.md) does it.

## Install `local-voice` on a node's host

`local-voice` is the Parakeet-based daemon (`bin/voiced`) this project was built against. Do every
step as the user that runs `zeta serve`, on the host that serves the node.

1. Clone `local-voice` under that user's home.

   Clone it from its remote, or `git clone` from a checkout on another host.

   ```bash
   cd ~
   git clone <other-host>:<local-voice-checkout> local-voice      # or the remote URL
   cd local-voice
   ```

2. Install its dependencies with `uv`.

   The project needs Python 3.13 or newer, and only pip wheels (`sherpa-onnx`, `sherpa-onnx-core`,
   `piper-tts`, `numpy`). So the daemon needs no apt packages. `uv` fetches its own Python when the
   system one is older.

   ```bash
   uv python install 3.13       # only if `python3 --version` is below 3.13
   uv sync
   ```

   Do not run `install.sh` on a node. It is for a desktop. It installs clipboard, notification and
   PipeWire packages (ydotool and the like) that the daemon does not need.

3. Copy the Parakeet model directory into `~/local-voice/models/`.

   The model directory is git-ignored, so it is not in the clone. Copy
   `models/parakeet-tdt-0.6b-v2-int8` from the `models/` folder of a checkout that has it.

   ```bash
   mkdir -p ~/local-voice/models
   scp -r <other-host>:<local-voice-checkout>/models/parakeet-tdt-0.6b-v2-int8 ~/local-voice/models/
   ```

4. Run `bin/voiced` under a user unit.

   `bin/voiced` reads `VOICED_SOCKET` (default `$XDG_RUNTIME_DIR/voiced.sock`) and `VOICED_MODEL`.
   The repository's `systemd/voiced.service` is a desktop unit: it waits for ydotool and PipeWire.
   A node wants this unit instead, as `~/.config/systemd/user/voiced.service`:

   ```ini
   [Unit]
   Description=local-voice speech daemon

   [Service]
   ExecStart=%h/local-voice/.venv/bin/python %h/local-voice/bin/voiced
   Restart=on-failure

   [Install]
   WantedBy=default.target
   ```

   ```bash
   systemctl --user daemon-reload
   systemctl --user enable --now voiced.service
   sudo loginctl enable-linger "$USER"      # so the unit survives logout and starts at boot
   ```

5. Check that the socket exists, then start the node on it.

   The socket is in the user's runtime directory, which is where `--stt-socket` looks by default.

   ```bash
   ls -l "$XDG_RUNTIME_DIR/voiced.sock"
   zeta serve --listen 0.0.0.0:7979 --secret "$SECRET" --stt-socket "$XDG_RUNTIME_DIR/voiced.sock"
   ```

### Check the result

The node prints `zeta: speech backend: socket:/run/user/UID/voiced.sock` on start. The daemon
answers `languages` with `error:unknown command`, so the node takes it to speak English only.

### When the node runs as a service user

Do the steps as the service user, with the clone in a folder of its home.

| Item | For a service user |
|---|---|
| The clone | `<service-home>/<folder>/local-voice` |
| The unit | `<service-home>/.config/systemd/user/voiced.service`, with `ExecStart=%h/<folder>/local-voice/.venv/bin/python %h/<folder>/local-voice/bin/voiced` |
| Linger | `sudo loginctl enable-linger <service-user>` keeps it running when nobody is logged in |

## Run a daemon of your own

`examples/python/stt_daemon_stub.py` is a complete daemon that answers a fixed text.
[Speech backends](../reference/speech-backends.md#the-daemon-protocol) gives the protocol it speaks.

1. Start the stub on a socket.
2. Start the node with `--stt-socket` on the same socket.

```bash
python3 -I examples/python/stt_daemon_stub.py "$XDG_RUNTIME_DIR/stub.sock" &
zeta serve --listen 127.0.0.1:7979 --secret "$SECRET" --stt-socket "$XDG_RUNTIME_DIR/stub.sock"
```

To wrap a Whisper or Vosk model, replace the stub's `transcribe()` with a call into the model.

## Share one daemon between several nodes

1. Run the daemon on one host, the one with the CPU or GPU to spare.
2. Point each other node at the node that serves the daemon, with `--stt-node`.

```bash
# on the other node; the secret is the daemon node's --secret
ZETA_STT_NODE_SECRET=SECRET zeta serve --listen 0.0.0.0:7979 --secret "$LOCAL_SECRET" \
    --stt-node http://field-host:7979
```

[Speech backends](../reference/speech-backends.md#one-daemon-for-several-nodes) gives how the
forwarding works.

## Related

- [Speech backends](../reference/speech-backends.md): the backend flags, the daemon protocol and the separation slot.
- [Transcribe a channel](transcribe-a-channel.md): attach a `transcribe` job once a backend runs.
