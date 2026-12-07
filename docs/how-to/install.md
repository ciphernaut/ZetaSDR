# Install a node

This page builds `zeta` from source, adds the optional parts you need, and removes it again.

## Before you start

| Platform | Status |
|---|---|
| Debian and Ubuntu | Tested. The steps below are for these. |
| A Raspberry Pi 5 with Raspberry Pi OS | Cross-built on another machine: see [deploy/pi](../../deploy/pi/README.md). |
| Other Linux distributions | Untested. |
| macOS and Windows | Untested. |

You need a user account with `sudo`, and room for a Rust build. The first release build takes a
few minutes.

## Steps

1. Install a C compiler, git and curl.

   ```bash
   sudo apt install build-essential git curl
   ```

2. Install `rustup`, the Rust installer.

   ```bash
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

3. Open a new shell, so `cargo` is on your `PATH`.
4. Clone the repository.

   ```bash
   git clone https://github.com/ciphernaut/ZetaSDR
   cd ZetaSDR
   ```

5. Build the node. `rustup` fetches the toolchain that `rust-toolchain.toml` pins.

   ```bash
   cargo build --release -p zeta
   ```

6. Copy the binary to a folder on your `PATH`.

   ```bash
   install -D -m 755 target/release/zeta ~/.local/bin/zeta
   ```

7. Build `zeta-mcp` too if an MCP client is to drive the node.

   ```bash
   cargo build --release -p zeta-mcp
   install -D -m 755 target/release/zeta-mcp ~/.local/bin/zeta-mcp
   ```

## Check the result

```bash
zeta --version
zeta source list
```

The first command prints the version, such as `zeta 0.3.0`. The second prints
`{"result": "sources", "value": []}` over four lines: the node has no source yet. It also prints
one `zeta: handlers: ...` line on stderr for each external decoder, found or missing.

For the service, `systemctl status zetasdr` shows it `active (running)`, and
`ss -ltn` shows the address that `--listen` names.

[Your first node](../tutorials/first-node.md) then runs the node on a test recording.

## Add the optional parts

Each part is separate. Add only the ones you need.

| Part | What it adds | How to add it |
|---|---|---|
| SoapySDR | Local radios, such as a HackRF or a USRP | Install `libsoapysdr-dev` and your device's SoapySDR module, then build with `RUSTFLAGS="--cfg soapy"`. [Attach a radio](attach-a-radio.md#a-soapysdr-radio) gives the commands. |
| Speech | Transcripts of voice channels | Run a speech daemon or a Whisper server beside the node. [Speech backends](../reference/speech-backends.md) gives the choices. |
| The vocoder | P25 and DMR speech | Build `zeta-mbe` with `bash tools/install-vocoders.sh`. [Build the vocoder](build-the-vocoder.md) says what it needs. |
| External decoders | Modes that run another program, such as dump1090 for ADS-B | Install the program the node names, then run `zeta modes reload`. See below. |

To see which external decoders are missing, list the modes that cannot run:

```bash
zeta modes list --state unavailable
```

Each mode gives its reason. The node's start also prints one line per missing program, with the
package to install where one is known:

```text
zeta: handlers: <program>: missing (apt install <pkg>; <url>) — modes: <ids>
```

For example, `sudo apt install multimon-ng` makes `flex_decode` ready at the next `zeta modes reload`
(with `--node` against a serving node), or the next start.
[handlers/README.md](../../handlers/README.md) describes the handler files that add more programs.

## Run it as a service

[deploy/pi](../../deploy/pi/README.md) has a systemd unit, an environment file and an install
script. They suit any Debian or Ubuntu host. The service runs `/usr/local/bin/zeta` as the user
`zetasdr`, with its state directory in `/var/lib/zetasdr`.

1. Copy the files of `deploy/pi` to a folder of your own.
2. Copy `target/release/zeta` and `target/release/zeta-mcp` into that folder.
3. Choose who can reach the node, and set `--listen` in the copied `zetasdr.service` to match.
   The unit as it comes serves this host only.
4. Run `sudo ./install.sh` in that folder.
5. Set `ZETA_SECRET` and `ZETA_SOURCES` in `/etc/zetasdr/env`.
6. Start the service: `sudo systemctl start zetasdr`.

The unit's `ExecStart` ends in `serve --listen 7979`. The node then listens on 127.0.0.1 only,
and the plain HTTP port is closed to the LAN. [Secure a node](secure-a-node.md) sets up a TLS
proxy and an SSH tunnel to reach it.

To serve the LAN directly, change it to `serve --listen 0.0.0.0:7979` and set `ZETA_SECRET`.
That serves the API in plain HTTP on every network interface of the host, so any machine on the
LAN can reach it. Keep it only on a network you trust.

Edit the copy in your folder, not only `/etc/systemd/system/zetasdr.service`: `install.sh`
copies the unit again each time it runs. After an edit, run `sudo ./install.sh` and
`sudo systemctl restart zetasdr`.

## Uninstall

1. Stop `zeta serve`. For the service, run `sudo systemctl disable --now zetasdr`.
2. Remove the binaries: `~/.local/bin/zeta` and `~/.local/bin/zeta-mcp`, or `/usr/local/bin/zeta` and `/usr/local/bin/zeta-mcp` for the service.
3. For the service, also remove `/etc/systemd/system/zetasdr.service` and `/etc/zetasdr/`.
4. Remove the state directory only if you no longer want it: `~/.local/state/zetasdr`, or `/var/lib/zetasdr` for the service.
5. Remove your own modes, handler files and sets from `~/.config/zetasdr/`, if you made any.
6. Remove the clone of the repository, with its `target/` folder.

> [!WARNING]
> The state directory holds your jobs, pins, stored captures, packet files and logs. Removing it
> loses them. [The state directory](../reference/state-directory.md) lists what is in it.

## Related

- [Your first node](../tutorials/first-node.md): run the node you built on a test recording.
- [Attach a radio](attach-a-radio.md): a KiwiSDR, or a SoapySDR radio.
- [Upgrade and roll back](upgrade-and-roll-back.md): move to a newer build, and back.
- [Secure a node](secure-a-node.md): the secret, a TLS proxy and a tunnel.
