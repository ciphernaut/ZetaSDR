# Receive weather satellite pictures

Verified: test captures only

`lrpt_decode` and `apt_decode` run SatDump on a job's IQ and store the pass's pictures as
artefacts.

## Before you start

- Install [SatDump](https://github.com/SatDump/SatDump/releases) 1.2.x. The node runs it as a
  separate program; it never ships or links it.
- Have a source near 137 MHz: a radio with an antenna for the band, or a stored capture.
- `zeta handlers list` reads `satdump` ready. It prints no version, so check 1.2.2 or later with
  `satdump --version`. `zeta modes list` reads both rows ready.

## Steps

1. Start a Meteor job with `timeout_s` set to the pass:

   ```bash
   zeta job start --kind lrpt_decode --source 137 --center-hz 137900000 \
     --bandwidth-hz 160000 --option timeout_s=720
   ```

   Use 137.9 MHz for the primary downlink or 137.1 MHz for the backup. SatDump reads for
   720 s, then ends by itself and writes its pictures.

2. Or start an APT job:

   ```bash
   zeta job start --kind apt_decode --source 137 --center-hz 137620000 \
     --bandwidth-hz 60000 --option timeout_s=720
   ```

   The APT centres are 137.1, 137.62 and 137.9125 MHz. NOAA-15, 18 and 19 are
   decommissioned, so this row is for recordings.

3. Read the status while the job runs:

   ```bash
   zeta job context --job <job id>
   ```

   For LRPT, `external.status` holds `lock`, `ber`, `snr_db`, `peak_snr_db` and `remaining_s`;
   an event marks each change of `lock`. APT has only `unsynced_lines` and `remaining_s`.

4. Replay a recording instead of using a radio:

   ```bash
   zeta capture decode --capture <id> --kind lrpt_decode
   ```

   The replay needs no option: its input ends, the node asks SatDump to finish, and the
   pictures are stored. A recording shorter than the launcher's staging ends the job with no
   picture, because SatDump never started. [Limits](#limits) gives the staging time.

## Check the result

- `zeta artefacts list` shows the files when the run ends.
- A Meteor run stores the channel pictures under `MSU-MR/`, `product.cbor` and `dataset.json`.
- An APT run stores `APT-A.png`, `APT-B.png`, `raw_sync.png`, `raw_unsync.png`,
  `product.cbor` and `dataset.json`.
- Fetch a picture at `GET /artefacts/<id>.png`, or open the job's pane on the page.
- The job reads `stopped` with `ended` when SatDump exited by itself. The lease is released.

## Limits

- The pictures come at the end of the run, not during it. SatDump writes the products once it
  has stopped reading, and the node stores them when the program exits.
- The status stops moving while SatDump writes the pictures. Its input counts as dropped then.
- SatDump starts 1 to 4 s after the job, while the launcher stages the plugins. IQ in that time
  is dropped, and `job_context.input` counts it (`skipped_frames`, `skipped_ms`). A recording
  that ends in that time ends the job stopped with no pictures, because SatDump never started.
- A stopped Meteor job leaves no pictures. A stop gives the program 2 s; a pass needs longer. A
  short Meteor run, and most APT runs, finish in time. Use `timeout_s` to end a pass.
- A node shutdown waits 3 s for a run to end. A SatDump run still writing its pictures is killed
  with its stage, and its pictures are lost.
- A job that ends before its timeout ended by itself, was asked to finish, or lost its input.
  The node writes `ran_ms` only when the program ends by itself with its input still open;
  `zeta job context` then shows how long it ran.
- The node takes its files only when SatDump exits with status 0 (`artefacts.when: exit`).
- SatDump's automatic product processing is off: its composites need a TLE, and 1.2.2 crashes
  at exit without one. The stored pictures are the channels.
- `timeout_s` takes 10 to 3600 seconds. The default is 900, longer than any low-orbit pass.

## Options

| Option | Values | What it does |
|---|---|---|
| `timeout_s` | 10 to 3600; default 900 | How long SatDump reads before it ends by itself |
| `pipeline` | `meteor_m2-x_lrpt`, `meteor_m2-x_lrpt_80k` | The Meteor pipeline; 72k by default |

The 80k pipeline's interleaver needs about 16 s of signal before its first pictures. A real
downlink is continuous, so a pass loses nothing to that.

## SatDump outside the node

- Each run gets a config home of its own. Its settings turn the log file and automatic product
  processing off and set `tle_update_interval` to `Never`; your own settings cannot change them.
- Every run with no TLE cache asks celestrak even with `Never`, and retries while the network
  refuses it. The download lands in the run's home and is discarded, so the fetch repeats. A node
  without egress waits before its decoder starts.
- Pre-seed the cache: copy a `satdump_tles.txt` from another SatDump host into
  `~/.config/satdump/satdump_tles.txt`. The launcher copies it into each run.
- The row starts SatDump through a launcher. The launcher links the installed plugins into the
  run's directory without the hardware drivers, so SatDump opens no radio on the host.
- [Secure a node](secure-a-node.md) lists the traffic and the cache.

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `satdump missing` | The program is not on `PATH` | Install SatDump, then run `zeta modes reload` |
| `satdump <version> is older than 1.2.2` | An older release | Install 1.2.2 or 1.2.x |
| No pictures, job stopped | The job was stopped before SatDump finished | Let `timeout_s` end the pass |
| No lock, `snr_db` near 0 | The sample type or the centre is wrong | Use the row's band and centre, and check the radio |
| `job failed: satdump exited with signal 11` | SatDump crashed while finishing | Report it with the job's context and stderr; the log file is off |

## Related

- [Replay a stored capture](replay-a-stored-capture.md): the replay form of a decode.
- [Attach a radio](attach-a-radio.md): a source for the 137 MHz band.
- [Secure a node](secure-a-node.md): SatDump's fetch of orbital elements.
- [Licensing](../reference/licensing.md): SatDump's GPL-3.0-or-later and how it stays separate.
