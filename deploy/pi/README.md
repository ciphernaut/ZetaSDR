# ZetaSDR on a Raspberry Pi 5

This page builds a node for a Raspberry Pi 5 at the antenna, installs it there, and uses its source from a laptop.

The Pi runs `zeta serve`. The laptop attaches it with `--source-node`.

## Before you start

- On the dev box: docker and rustup.
- A Raspberry Pi 5 with Raspberry Pi OS bookworm or newer, reachable over SSH. Bookworm's glibc is 2.36, newer than the 2.31 the binary needs.

## Build (dev box)

1. Run `build-pi.sh` to cross-build the binaries.
2. Run `smoke.sh` to test them offline, under qemu-aarch64-static.

```bash
deploy/pi/build-pi.sh
deploy/pi/smoke.sh        # offline: runs the binary under qemu-aarch64-static
```

`build-pi.sh` installs `cross` if it is absent. It builds `zeta` and `zeta-mcp` for
`aarch64-unknown-linux-gnu` (release), and copies them to `deploy/pi/out/`, which git ignores. It
prints their sizes and sha256.

The binary is linked against the cross image's glibc (2.31). So it runs on Raspberry Pi OS bookworm
and newer, whose glibc is 2.36.

`smoke.sh` checks that `zeta schema` is JSON with an `op` key, and that `--help` lists
`--source-node`. For a dynamic aarch64 binary under qemu, it needs a sysroot. It takes
`QEMU_LD_PREFIX`, or `/usr/aarch64-linux-gnu`, or else copies one from the cross image into
`out/sysroot`.

SoapySDR is not built, because nothing is attached to the Pi yet. To drive an SDR on the Pi later,
build on the Pi itself. Run `sudo apt install libsoapysdr-dev`, and install the device's SoapySDR
module. Then run `RUSTFLAGS="--cfg soapy" cargo build --release -p zeta`. See
[Attach a radio](../../docs/how-to/attach-a-radio.md#a-soapysdr-radio).

## Install (Pi)

1. Copy the binaries and the deploy files to the Pi, and log in.
2. To reach the Pi from the laptop over the LAN, set `--listen 0.0.0.0:7979` in the copied
   `zetasdr.service`. Skip this step to reach it through an SSH tunnel instead.
3. Run `install.sh`.
4. Set `ZETA_SECRET` and `ZETA_SOURCES` in `/etc/zetasdr/env`.
5. Start the service.

```bash
scp deploy/pi/out/zeta deploy/pi/out/zeta-mcp deploy/pi/install.sh deploy/pi/zetasdr-check-env \
    deploy/pi/zetasdr.service deploy/pi/zetasdr.env.example pi@pi.local:
ssh pi@pi.local
sed -i 's/--listen 7979/--listen 0.0.0.0:7979/' zetasdr.service   # the LAN; skip it for a tunnel
sudo ./install.sh
sudo editor /etc/zetasdr/env        # set ZETA_SECRET (openssl rand -hex 16) and ZETA_SOURCES, e.g. --source-kiwi kiwi=HOST:8073
sudo systemctl start zetasdr       # refuses to start while the secret is empty or the placeholder
```

`install.sh` puts the binaries in `/usr/local/bin`. It creates the `zetasdr` user, with its state
in `/var/lib/zetasdr`. It writes `/etc/zetasdr/env` (mode 0600) only if that file is absent. It
then enables the unit.

`serve` binds LAN addresses only: loopback, private, link-local, CGNAT and unspecified. The unit
listens on `127.0.0.1:7979` (`--listen 7979`), so only the Pi itself can reach it. Step 2 changes
it to `0.0.0.0:7979`, which the node accepts because the unspecified address counts as LAN.
`install.sh` copies the unit again each time it runs: to change it later, edit the copy, then run
`sudo ./install.sh` and `sudo systemctl restart zetasdr`.

> [!WARNING]
> Do not forward the port to the internet. The secret is the only authentication.
> [Secure a node](../../docs/how-to/secure-a-node.md) says when to change the listen address.

## Check the result

1. On the Pi, check that the service runs.

   ```bash
   systemctl status zetasdr
   ```

2. On the laptop, list the Pi's source through `--source-node`, as below.

## Use (laptop)

With the unit listening on the LAN (install step 2):

```bash
ZETA_NODE_SECRET_PI=<the secret> zeta --source-node pi=kiwi@http://pi.local:7979 source list
```

- `pi` is the local id.
- `kiwi` is the source id on the Pi: here a `--source-kiwi kiwi=...` in `ZETA_SOURCES`.
- `ZETA_NODE_SECRET_<ID>` carries the secret.

With the unit on its default, `127.0.0.1:7979`, open a tunnel first and name the near end:

```bash
ssh -N -L 7979:127.0.0.1:7979 pi@pi.local &
ZETA_NODE_SECRET_PI=<the secret> zeta --source-node pi=kiwi@http://127.0.0.1:7979 source list
```

## WiFi budget

A remote source ships at most 250 kHz of IQ by default. As ci16, that is 250 000 x 4 bytes = 1 MB/s,
about 8 Mbit/s. A healthy WiFi link carries that.

Wider tunings need `max_bandwidth_hz=N` on the flag, and a wired link. A slow link drops blocks.

## Related

- [Federate two nodes](../../docs/how-to/federate-two-nodes.md): `--source-node` in full.
- [Install a node](../../docs/how-to/install.md#run-it-as-a-service): the same unit on any Debian or Ubuntu host.
- [Secure a node](../../docs/how-to/secure-a-node.md): the secret, a TLS proxy and an SSH tunnel.
