# Your first node

In this tutorial you run a node on a test recording, measure and classify a signal, decode a packet, and open the web page. You need no radio.

## What you need

- A clone of the repository and Rust. The toolchain is pinned in `rust-toolchain.toml`, and `rustup` fetches it.
- A C compiler. The first release build takes a few minutes.
- A browser, for the last steps.

Run every command from the repository root. The commands write state and test recordings to
`scratch/`, which git ignores. Each command also prints `zeta: handlers: ...` lines on stderr, about the
external decoders it found. The blocks below leave those lines out, and trim the JSON.

## Steps

1. Build the node.

   ```bash
   cargo build --release -p zeta
   ```

   The build ends with a line like this:

   ```text
       Finished `release` profile [optimized] target(s) in 2m 10s
   ```

2. Name the test recording, and set the flags that play it as a source.

   ```bash
   Z=./target/release/zeta
   REC=crates/zeta-dsp/tests/data/ook-ev1527-synth-1.sigmf-meta
   A="--state-dir scratch/state --source-file remote=$REC"
   ```

   The recording is a synthesised key-fob signal at 433.92 MHz: an EV1527-style on-off keyed remote
   with an invented code. The `gen_ook` example wrote it. Nothing prints. A file source plays the recording in real time and loops it.

3. List the sources.

   ```bash
   $Z $A source list
   ```

   You see one source, `remote`, and the size of its ring (the node's store of recent samples):

   ```text
   zeta: ring for remote: 10.00 s at 51200 Hz (4.1 MB)
   {
     "result": "sources",
     "value": [
       {
         "id": "remote",
         "capabilities": { "tune_min_hz": { "asserted": 433894400 }, ... "max_bandwidth_hz": { "asserted": 51200 }, ... },
         "current": { "center_hz": 433920000, "bandwidth_hz": 51200 },
         "holders": [],
         ...
       }
     ]
   }
   ```

4. Measure the signal.

   ```bash
   $Z $A job start --kind measure --source remote --center-hz 433920000 --bandwidth-hz 50000 --then-tail 1,3000
   ```

   The command starts a `measure` job, waits up to 3 s for its first event, and stops the job. You see the job id, the event and `"stopped": true`:

   ```text
   [
     { "result": "job", "value": "01M923MGNG9YWCSTY8ZCBP43BZ" },
     {
       "result": "frames",
       "value": {
         "frames": [
           {
             "kind": "event",
             "source": "remote",
             "channel": "433920000/50000",
             "payload": {
               "bandwidth_hz": 30450,
               "burst_ms": 30.87890625,
               "bursts": 27,
               "label": {
                 "confidence": 0.6000000238418579,
                 "evidence": "two envelope levels whose on and off runs are whole chips; snr_db 39.8 dB, bandwidth_hz 30450 Hz, symbol_rate_baud 3188 Bd (runs), ...",
                 "layer": 1,
                 "name": "ook"
               },
               "snr_db": 39.76324462890625,
               "symbol_rate_baud": 3188,
               ...
             }
           }
         ],
         "missed": 0
       }
     },
     { "stopped": true }
   ]
   ```

   The signal is 30 kHz wide and about 40 dB over the noise. The measurement labels it `ook` at about 3190 Bd.
   The values vary a little from run to run.

5. Classify one second of the recording.

   ```bash
   $Z $A classify --source remote --start-ns 1767225600100000000 --end-ns 1767225601100000000 \
       --center-hz 433920000 --bandwidth-hz 50000
   ```

   The start and end are nanoseconds since the UNIX epoch. A recording's clock starts at its `core:datetime`,
   2026-01-01T00:00:00Z, so this span is the second after 0.1 s.

   `zeta classify` runs every classifier over the span: the layer 1 measurement, the layer 2 signature and decode-to-identify.

   You see the layer 1 label, catalogue names that fit the band, and the decoders the node tried:

   ```text
   choice: cannot tell: no row serves ook
   {
     "result": "classification",
     "value": {
       "labels": [
         { "layer": 1, "name": "ook", "confidence": 0.6, "evidence": "two envelope levels ..." },
         { "layer": 2, "name": "ISM Device (433 MHz EU)", "confidence": 0.7, "evidence": "catalogue ism-433-eu: freq in range, bandwidth ok, ..." },
         ...
       ],
       "tried": [
         { "mode": "dvbt_decode", "score": 0.4, "outcome": "skipped_quick" },
         ...
         { "mode": "aprs_decode", "score": 0.0, "outcome": "no_frame" }
       ],
       "choice": { "job": null, "settled": "cannot_tell", "reason": "no row serves ook", ... },
       ...
     }
   }
   ```

   No decoder proved the signal, so the node names no protocol. The `choice` says so.

6. Write a recording that holds a decodable packet.

   ```bash
   cargo run --release -q -p zeta-dsp --features test-fixtures --example gen_aprs -- scratch/fx
   ```

   The first run compiles `zeta-dsp` in release mode, which takes a while.

   The example prints the path of the file it wrote:

   ```text
   scratch/fx/aprs.sigmf-meta
   ```

7. Decode the packet.

   ```bash
   $Z --state-dir scratch/state --source-file aprs=scratch/fx/aprs.sigmf-meta job start \
       --kind aprs_decode --source aprs --center-hz 144800000 --bandwidth-hz 12500 --then-tail 1,5000
   ```

   You see one event. It is one AX.25 packet from `VK3ABC`, and its checksum (FCS) is good:

   ```text
   [
     { "result": "job", "value": "01M923MW42XY65T1GZ0RTDQFYF" },
     {
       "result": "frames",
       "value": {
         "frames": [
           {
             "kind": "event",
             "source": "aprs",
             "payload": {
               "data_type": "status",
               "dst": "APRS",
               "fcs_ok": true,
               "handler": "builtin",
               "info": ">hi",
               "src": "VK3ABC",
               "summary": "VK3ABC > APRS: >hi",
               ...
             }
           }
         ],
         "missed": 0
       }
     },
     { "stopped": true }
   ]
   ```

8. Start the node with a secret. Keep this terminal open.

   ```bash
   export ZETA_SECRET=change-me-to-a-long-secret
   $Z $A --source-file aprs=scratch/fx/aprs.sigmf-meta serve --listen 127.0.0.1:7979
   ```

   The node prints the rings of both sources and then waits:

   ```text
   zeta: ring for remote: 10.00 s at 51200 Hz (4.1 MB)
   zeta: ring for aprs: 10.00 s at 48000 Hz (3.8 MB)
   zeta: listening on 127.0.0.1:7979
   ```

   Other lines can follow while the node starts. `zeta serve` runs until you press Ctrl-C.

9. Open the web page in a browser at <http://127.0.0.1:7979/ui/>.

   The page asks for the secret. Paste it, and pick the `remote` tab to see its waterfall.
   Open a second terminal to check without a browser: `curl -s -o /dev/null -w "%{http_code}\n" http://127.0.0.1:7979/ui/` prints `200`.

10. In a second terminal, point the commands at the running node, and start a measure job.

    ```bash
    export ZETA_NODE=http://127.0.0.1:7979 ZETA_SECRET=change-me-to-a-long-secret
    ./target/release/zeta job start --kind measure --source remote --center-hz 433920000 --bandwidth-hz 50000
    ```

    The command prints the new job id:

    ```text
    {
      "result": "job",
      "value": "01M923N81TMP815P9ZJ753P3CW"
    }
    ```

    The page shows the operation as the node applies it. The measurement appears as a label on the waterfall.

11. List the jobs.

    ```bash
    ./target/release/zeta job list
    ```

    The list holds each job the state directory has recorded. The job you started has the state `running`:

    ```text
    {
      "result": "jobs",
      "value": [
        { "id": "01M923MGNG9YWCSTY8ZCBP43BZ", "kind": "measure", ..., "state": { "status": "stopped" } },
        { "id": "01M923MW42XY65T1GZ0RTDQFYF", "kind": "aprs_decode", ..., "state": { "status": "stopped" } },
        { "id": "01M923N81TMP815P9ZJ753P3CW", "kind": "measure", ..., "state": { "status": "running" } }
      ]
    }
    ```

12. Stop the job with its id from the list.

    ```bash
    ./target/release/zeta job stop --job 01M923N81TMP815P9ZJ753P3CW
    ```

    You see the answer below. The job row on the page shows the job as stopped.

    ```text
    {
      "result": "ok"
    }
    ```

13. Press Ctrl-C in the first terminal to stop the node.

    The node exits. Its state stays in `scratch/state`.

## What you did

You played a test recording as a source and measured it. You classified a span of its ring, and
decoded an APRS packet from a second recording. Then you ran the node as a server, and drove it
from a second terminal while the page showed each operation.

While the node runs, the mutating one-shot commands such as `job start` refuse to open its state
directory. That is why steps 10 to 12 send the operations to the node with `ZETA_NODE`.

## Next

- [Recipes](../how-to/recipes.md): the named job setups, as the operations to send in order.
- [Replay a stored capture](../how-to/replay-a-stored-capture.md): play a stored capture back through a decoder.
- [Transports](../reference/transports.md): the full command and API reference.
- [The test recording outputs](../reference/sources.md#test-recording-outputs): what each job prints on each fixture.
- [OPERATING.md](../../OPERATING.md): the agent guide, generated from the operation schema by `zeta operating-guide`. `zeta operating-guide --check` fails if the committed file drifts.
