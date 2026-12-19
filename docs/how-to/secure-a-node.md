# Secure a node

This page protects a node's API with a secret and a TLS proxy or an SSH tunnel, and lists what the node sends outside.

## Before you start

- A node that you start with `zeta serve --listen`. [Transports](../reference/transports.md)
  describes the API it serves.
- For the proxy: [Caddy](https://caddyserver.com) on the node's host, and a DNS name for the host.
- For the tunnel: an SSH login on the node's host.

The node is built for a trusted local network. Every route except the page's static files (`/`
and `/ui/*`) needs the secret. The API itself is plain HTTP, so the secret crosses the network in
the clear. [SECURITY.md](../../SECURITY.md) sets out what the node defends and what it does not.

## Set the secret

1. Make a long random secret: `openssl rand -hex 16`.
2. Put it in the `ZETA_SECRET` environment variable, not in `--secret`, which shows in `ps`.
3. For a systemd service, keep it in an environment file of mode 0600, as [deploy/pi](../../deploy/pi/README.md) does.
4. Start the node on the loopback address only: `zeta serve --listen 7979`.

`--listen PORT` binds 127.0.0.1. A secret shorter than 12 characters draws the warning
`zeta: warning: secret shorter than 12 characters`.

The deploy/pi unit already uses `--listen 7979`. If you changed it to `0.0.0.0:7979`, every
interface of the host serves plain HTTP to the whole LAN. The secret crosses it in the
clear, also with a proxy or a tunnel in front. Set `--listen 7979` again to close it.
[Install a node](install.md#run-it-as-a-service) says where to edit the unit so that
`install.sh` keeps the change.

Each client passes the same secret:

| Client | How it passes the secret |
|---|---|
| The CLI with `--node` | `ZETA_SECRET`, beside `ZETA_NODE` |
| The web page | You paste it once; the page sends it as `Authorization: Bearer`, or as a websocket subprotocol |
| A node that uses this one's source, with `--source-node ID=...` | `ZETA_NODE_SECRET_<ID>`, set on that other node, holds this node's secret |
| `zeta-mcp` | `ZETA_SECRET` in its environment |

## Put a TLS proxy in front

A proxy on the same host gives the page HTTPS. The node sees every request come from 127.0.0.1,
so the secret is the only check that remains.

1. Start the node on loopback, as in the steps above.
2. Add a site for the node to the Caddyfile, `/etc/caddy/Caddyfile` on Debian and Ubuntu:

   ```text
   field-host.example.com {
       tls internal
       reverse_proxy 127.0.0.1:7979
   }
   ```

3. Reload Caddy: `sudo systemctl reload caddy`.
4. Open `https://field-host.example.com/ui/` and paste the secret.

`tls internal` signs the certificate with Caddy's own authority, which each browser must trust
once. Without that line, Caddy gets a public certificate. That needs the name in public DNS and
ports 80 and 443 open to the internet.

Serve the node at the root of a name, never under a path: the page asks for `/health` and
`/stream/...` at the root. Caddy passes websockets on without more configuration.

> [!WARNING]
> A proxy on a public name makes the node reachable from the internet, with the secret as its
> only lock. Prefer a name that only your network resolves. Never forward the node's own port.

The CLI, `zeta-mcp` and `--source-node` accept `http://` URLs only, so they cannot use the proxy.
Give them an SSH tunnel.

## Reach the node through an SSH tunnel

A tunnel carries the secret and the streams encrypted, and opens no port on the network.

1. On the node's host, start the node on loopback: `zeta serve --listen 7979`.
2. On your machine, open the tunnel: `ssh -N -L 7979:127.0.0.1:7979 you@field-host`.
3. Point your clients at `http://127.0.0.1:7979`, such as `export ZETA_NODE=http://127.0.0.1:7979`.
4. Open `http://127.0.0.1:7979/ui/` for the page.

If a node of your own already uses port 7979, pick another local port, such as
`-L 17979:127.0.0.1:7979`. A second node uses the tunnel as its source in the same way:
`--source-node a=tone@http://127.0.0.1:17979`.

## Check the result

On the node's host, `ss -ltn` lists the node on `127.0.0.1:7979` only.

Through the proxy, a request without the secret is refused:

```bash
curl -s -o /dev/null -w '%{http_code}\n' https://field-host.example.com/health
curl -s -o /dev/null -w '%{http_code}\n' -H "Authorization: Bearer $ZETA_SECRET" \
    https://field-host.example.com/health
```

The first prints `401` and the second `200`. Add `--cacert` with Caddy's root certificate, or
`-k`, for a `tls internal` site.

## What the node sends outside

The node sends nothing to outside services you have not configured. A row's program can send
traffic of its own; the table names each such destination.

| Destination | When | Set by |
|---|---|---|
| Map tile servers | While the page shows its map and the browser is online. The browser fetches the tiles, not the node. | The `map_tiles` view setting; OpenStreetMap by default |
| SondeHub | A radiosonde watch, or a `sink_sondehub` stage, posts telemetry | The watch's `sondehub` param, or its `sink` param naming `sink_sondehub`, with your callsign; or a `sink_sondehub` stage added with `graph put` |
| A licence register | Lookups of who transmits on a band | `--knowledge-acma URL` |
| A speech service | Transcripts of voice channels | `--stt-url`, `--stt-node` |
| A language model | `zeta ask`, and `POST /ask` on `zeta serve` | `--llm-url` |
| Another node | Its source used as one of yours | `--source-node` |
| A KiwiSDR | Its receiver used as a source | `--source-kiwi` |
| Celestrak | Every `lrpt_decode` or `apt_decode` job with no TLE cache in your home, even with `tle_update_interval` at `Never`: the download lands in the run's temporary home and is discarded | The row's launcher copies `~/.config/satdump/satdump_tles.txt` in when it exists; pre-seed it to stop the fetch |

Every run with no TLE cache asks celestrak at SatDump's launch, even with `tle_update_interval`
at `Never`, and retries while the network refuses it. The downloaded copy lives in the run's
temporary home and is discarded, so the next run fetches again. A node with no egress spends that
time before its decoder starts. Pre-seed the cache: copy a `satdump_tles.txt` from another
SatDump host into `~/.config/satdump/satdump_tles.txt`.

Both rows start SatDump with a config home of the run's own and copy that cache in. The run
turns `log_to_file` and automatic product processing off, and sets `tle_update_interval` to
`Never`. The operator's settings then neither write a log nor update the elements. SatDump is the
operator's own program: the node starts it as a separate process and never links it.

## A program the node serves IQ to

A row whose program reads its IQ through the rtl_tcp bridge (`$iq_port`) is served its band's
`cu8` IQ on a loopback TCP port. The first local client to connect holds it, and the listener
closes with the run. `meters_decode` is the shipped row that uses it.

> [!WARNING]
> Any account on the node's host can read the band from that port. With one account, the node's
> own, that is the program the row runs. On a shared host, do not run such a row.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `missing or wrong bearer secret`, HTTP 401 | The client sent no secret or another one | Check `ZETA_SECRET` on both ends. |
| `peer <ip> is not a LAN address`, HTTP 403 | A client outside the LAN reached the node's port directly | Close the port; use the proxy or the tunnel. |
| `listen address <addr> is not a LAN address; ZetaSDR is LAN only` | `--listen` named a public address | Listen on loopback or a LAN address. |
| `bad node url "...": expected http://host:port` | An `https://` URL given to the CLI, `zeta-mcp` or `--source-node` | Use the tunnel and an `http://` URL. |

## Related

- [SECURITY.md](../../SECURITY.md): how to report a vulnerability, and the node's boundaries.
- [Transports](../reference/transports.md): the API, the websocket subprotocol and `--node`.
- [Federate two nodes](federate-two-nodes.md): `--source-node` and the secret it reads.
- [Install a node](install.md): build the node, and run it as a service.
