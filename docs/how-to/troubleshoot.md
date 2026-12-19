# Troubleshoot a node

This page finds the cause of a problem from the line a node prints or the fault a source shows, and says what to do.

## Before you start

Know where the node writes its lines:

| What | Where |
|---|---|
| `zeta serve` in a terminal | Its stderr |
| `zeta serve` as a systemd service | `journalctl -u zetasdr`, for the unit in [deploy/pi](../../deploy/pi/README.md) |
| A radio worker's own lines | The same place, prefixed `zeta-soapy-worker[<id>]: ` |
| A source's fault | `fault` in `zeta source list`, and the source's tab on the page |
| Why a job failed | Its `state` in `zeta job list` |
| Why a mode cannot run | Its `reason` in `zeta modes list` |

In the tables, `<id>` is a source or job id and `N` a number. The rest of each line is as the
node prints it.

## Steps

1. Find the line in the node's output, or the fault in `zeta source list`.
2. Look it up below by its first words.
3. Do what its row says.
4. Check the result as the last section says.

## Radios and their worker

A SoapySDR radio runs in a worker process. [The radio worker](../concepts/radio-worker.md)
explains its faults and how a source heals.

| Message | Meaning | What to do |
|---|---|---|
| `no samples for 1000 ms (device unplugged?)` | The device stopped sending samples, such as on a cable pull. The worker exits, and the source is faulted. | Plug the device back in. The node respawns the worker and relaunches the jobs that failed. |
| `source <id>: <fault>` | A job failed, or a `job_start` was refused, because its source is faulted | Fix the fault the message names. The failed jobs relaunch when the source heals. |
| `soapy worker for <id> died: signal 11 (SIGSEGV)`, or `died: exit code N` | The driver crashed in the worker. The node stays up. | Nothing, at first: the worker is respawned with a backoff. If its `restarts` keeps climbing, read the worker's own lines. |
| `device not found: <args>` | The device is not on the bus. A device seen at an earlier start attaches faulted. | Plug it in, or correct the device arguments of `--source-soapy`. |
| `device not found: <args> (never seen on this host; plug it in once)` | The device is absent and was never seen here, so the flag is refused (exit 1) | Plug the device in, then start the node again. |
| `soapy open failed: <last stderr line>` | The driver found the device but could not open it | Read the driver's line. A cause can be another program that holds the device. |
| `zeta: soapy worker for <id>: <fault>; waiting for the device` | Logged once while the device is absent. The node tries again every 5 s. | Plug the device in. |
| `zeta: soapy worker for <id>: back after N attempts, N s` | The device is back | Nothing. Recovery follows. |
| `zeta: source <id>: recovered: pin ..., input ..., gain ..., N jobs relaunched` | Recovery restored the pin, the input and the gain, and relaunched the failed jobs under their ids | Nothing. Jobs that you stopped stay stopped. |
| `soapy worker for <id>: no hello in 150 s` | The worker did not report ready in time. A first start that measures every sample depth takes about 70-110 s. | Check the device and its driver. Add `max_rate_hz=N` to the device arguments to skip the measurement. |
| `soapy worker for <id>: no status for 10 s` | The worker stopped reporting, such as a driver stuck under it. It is killed and respawned. | Nothing, if it recovers. If it repeats, report it with the worker's lines. |
| `zeta: soapy <id>: samples ran N ms ahead of the clock; stream restarted` | The device delivered samples faster than its rate, so the stream restarted | Nothing for one. More than 5 in 60 s fault the source with the next message. |
| `soapy: samples arrive faster than N Hz` | The clock guard restarted the stream too often | Check the device's clock and cable, then restart the node. |
| `measuring what this radio's link can sustain (...)`, then `measured in N s` | A first start, or a new link speed, measures the link. The host is busy for up to two minutes. | Wait. `max_rate_hz=N` in the device arguments skips the measurement. |
| `zeta-soapy-worker[<id>]: rate cap N Hz measured (N rungs tried)` | The worker measured the fastest clean rate, and caps the source there | Nothing. |
| `rate cap not measured: no rung clean (N rungs tried, lowest N Hz); set max_rate_hz=N to pin one` | No rate streamed cleanly, so the driver's cap stays. The probe runs again at every respawn. | Add `max_rate_hz=N` to the device arguments, with the rate the line gives. |
| `rate probe: device lost at N Hz: ...` | A rate during the probe lost the device | Add `max_rate_hz=N` below that rate to the device arguments. |
| `insufficient bandwidth: <source> delivers at most N Hz (measured at open)` | A request is wider than the measured cap: the error `out_of_range`. | Narrow the request, or use a second radio. `source_measure` measures again after a hardware change. |

The worker hands its samples over through a shared-memory ring. [Sources](../reference/sources.md)
lists the health figures in `source list`, such as `overflows` and `transport_dropped`.

## Modes and their programs

| Message | Meaning | What to do |
|---|---|---|
| `zeta: handlers: <program>: missing (apt install <pkg>; <url>) — modes: <ids>` | A mode's external program is not installed. The modes it names are `unavailable`. | Install the program, then run `zeta modes reload` (with `--node` against a serving node). [Install a node](install.md#add-the-optional-parts) gives more. |
| `zeta: handlers: <program>: found <path> (<version>)` | The program is installed | Nothing. |
| `<program> <version> is older than <least> (...)` | The program is older than the mode needs, so the mode is `unavailable` | Install the newer version the line names, then run `zeta modes reload`. |
| `zeta: mode <id> (<file>): <field>: <error>` | A mode row in that file is broken, often your own in `--modes-dir` | Fix the field. `zeta modes list --state broken` lists the broken rows. |
| `mode <id> is <state>: <reason>` | `job_start` named a mode that cannot run now | Act on the reason: install its program, or fix its row. |
| `no decoder of its own, and no handler for it is ready` | The mode runs only through a handler file's program, and none is installed | Install the program the mode's `reason` names, such as `onair-rx`. |
| `job <id> has no audio stream` | A transcriber was attached to a job that gives events only, such as OnAir's DMR | Start the mode with `--needs audio`, then attach to that job. |
| `transcribe: this node has no speech backend (--stt-socket, --stt-node or --stt-url)` | No speech backend is configured | Start the node with one. [Speech backends](../reference/speech-backends.md) gives the choices. |
| `dropped` with `reason: busy`, or `reason: queue`, on a transcript | The speech daemon had no slot for 30 s (`busy`), or the job's own queue of 4 was full (`queue`) | Attach fewer transcribers, or give the daemon more capacity. |

## The state directory

| Message | Meaning | What to do |
|---|---|---|
| `zeta serve (pid N) owns this state dir` | A one-shot command would change the state that a running `zeta serve` owns | Send it to the running node with `--node`. |
| `zeta serve (pid N) already owns <dir>` | A second `zeta serve` was started on the same directory | Stop the first one, or give the second its own `--state-dir`. |
| `zeta: warning: unreadable job record <file>` | A job record could not be read, often one from a newer build | See [Upgrade and roll back](upgrade-and-roll-back.md#troubleshooting). |
| `zeta: bursts: index unreadable (...); moved aside` | The stored captures' index was damaged. It is kept as `index.json.broken-<id>` and rebuilt from the files. | Nothing. Each capture's pin is read back from its meta file. |
| `zeta: bursts: index could not be read (...); rebuilt from the captures` | The index is there but could not be read, such as for its permissions. The captures are listed from their files, and the first write moves the index aside as `index.json.unread-<id>`. | Fix what kept the file from being read. Nothing is lost. |
| `zeta: bursts: unpinned captures' samples are kept in <path> (--bursts-dir)` | The start names the volatile directory in use. The node makes it when it is missing, for its account only (mode 0700); an existing one keeps its mode. | Check that `<path>` is the tmpfs you mounted, not a directory on the disk under it. |
| `zeta: bursts: N captures' samples were gone from the volatile directory (emptied by a reboot?); dropped` | The `--bursts-dir` directory no longer holds the samples of N stored captures, as after a reboot empties a tmpfs. Their records and meta files are removed. | Nothing. Pin a capture to keep it across a reboot. |
| `zeta: packets: index unreadable (...); moved aside` | The packet files' index could not be read, such as by an older build. It is kept as `index.json.broken-<id>`, and the files stay on disk, unlisted. | Go forward to the newer build. With the node stopped, you can rename the newest `index.json.broken-<id>` to `index.json`. That index no longer lists the packet files written since it was moved aside, though their files stay on disk. This step is untested. |
| `run directory <path>: not a directory`, or `cannot be written` | `zeta serve` cannot use its run directory | Fix the path, or `--run-dir`. [The state directory](../reference/state-directory.md#the-run-directory) gives its rules. |

## The network and other nodes

| Message | Meaning | What to do |
|---|---|---|
| `--listen requires --secret or ZETA_SECRET` | `serve --listen` started with no secret | Set `ZETA_SECRET`. [Secure a node](secure-a-node.md) says how. |
| `zeta: warning: secret shorter than 12 characters` | The secret is short | Use a longer one, such as `openssl rand -hex 16`. |
| `listen address <addr> is not a LAN address; ZetaSDR is LAN only` | `--listen` named a public address | Listen on loopback or a LAN address. |
| `missing or wrong bearer secret` (HTTP 401) | A client sent no secret, or the wrong one | Check `ZETA_SECRET` on both ends. |
| `node <url> rejected the secret` | The CLI or another node sent the wrong secret | For `--source-node ID=...`, check `ZETA_NODE_SECRET_<ID>`. |
| `remote node <url> has no source <id>; known: [...]` | `--source-node` named a source the other node does not have | Use one of the ids it lists. |
| `zeta-source-node: <id>: N packets lost, N lag events` | Some IQ from the other node was lost on the way | Narrow the band, or use a wired link. |
| `remote node <url>: job_stop <id>: no answer within 3 s; stop it there with job stop` | The other node did not confirm the stop | Stop that job on the other node. |
| `too many stream connections` | The node holds its most stream websockets (64 by default) | Close pages or tails, or raise `--max-streams`. |

## Check the result

- `zeta source list` shows no `fault` on the source.
- `zeta job list` shows the jobs `running`.
- `zeta modes list --state unavailable` no longer lists the mode you fixed.

## Related

- [The radio worker](../concepts/radio-worker.md): the worker's life, its faults and recovery.
- [Errors](../reference/errors.md): each error an operation returns.
- [The state directory](../reference/state-directory.md): the files the warnings name.
- [Field craft](../agents/field-craft.md): how the node's own agent reads these lines.
