# Your first node

This tutorial runs a node on test recordings from the command line, decodes them and reads the results.

## Conventions

- Run the commands from the repository root. `scratch/` is a working directory for state and
  fixtures (git ignores it); the fixtures are written by the `gen_tone`, `gen_aprs` and
  `gen_pocsag` examples, as shown where they are first used.
- `field-host` stands for the maintainer's node with real radios (a USRP B210 and a HackRF), reached
  with `--node http://field-host:7979`; put your own node's address there. Measured values in those
  examples come from that node and its antenna.

## One-shot commands and `zeta serve`

One-shot commands open the node, apply one operation, persist and exit; they do not resume jobs.
`zeta serve` resumes persisted jobs and keeps them running until Ctrl-C. A one-shot `iq read` or
`classify` waits (up to 5 s) for the source ring to cover the requested span. File sources play in
real time and loop. `--source-file` is not persisted: pass it on every invocation.

While `zeta serve` runs it holds `serve.lock` (its pid) in the state directory, and the mutating
one-shot commands (`job start`, `job attach`, `job retune`, `job stop`, `graph put`, `source ensure`) exit 2 with
`{"error": "other", "message": "zeta serve (pid N) owns this state dir"}`. A lock whose pid is no
longer alive is treated as stale. Liveness is checked through `/proc/<pid>`, so this is Linux only.

```bash
cargo build -q -p zeta
cargo run -q -p zeta-source-file --features test-fixtures --example gen_tone -- scratch/fx
A="--state-dir scratch/state --source-file tone=scratch/fx/tone.sigmf-meta"
./target/debug/zeta $A source list
./target/debug/zeta $A job start --kind passthrough --source tone --center-hz 100000000 --bandwidth-hz 48000
./target/debug/zeta $A job list
./target/debug/zeta $A iq read --source tone --start-ns 0 --end-ns 1000000000 --center-hz 100000000 --bandwidth-hz 48000
ls scratch/state/captures               # a .sigmf-meta / .sigmf-data pair
./target/debug/zeta $A job retune --job <id> --center-hz 100010000 --bandwidth-hz 10000   # same id; attached jobs follow
./target/debug/zeta $A job stop --job <id from job start>
./target/debug/zeta operating-guide            # the agent guide, rendered from the operation schema
```

## Decoding the test recordings

`--then-tail N,MS` on `job start` starts the job, tails up to N frames from its event (else audio)
stream, waiting up to MS ms, then stops the job unless `--keep` is given, and prints
`[job, frames, {"stopped": bool}]`. If the job is not running (for example it failed), it prints
`[job, job_record]` and exits 2. `zeta stream tail` tails a stream on its own. `--then-tail` is
not supported with `--node` yet: start the job remotely, then `stream list` and `stream tail`.
`zeta classify` runs every classifier (layer 1 measurement, layer 2 signature and
decode-to-identify) over a span of a source ring. Outputs below are trimmed.

```bash
cargo build -q -p zeta
cargo run -q -p zeta-dsp --features test-fixtures --example gen_aprs -- scratch/fx
cargo run -q -p zeta-dsp --features test-fixtures --example gen_pocsag -- scratch/fx
cargo run -q -p zeta-source-file --features test-fixtures --example gen_tone -- scratch/fx
Z=./target/debug/zeta
S="--state-dir scratch/state"

# APRS: one event, src VK3ABC (dst APRS, info ">hi", fcs_ok true)
$Z $S --source-file aprs=scratch/fx/aprs.sigmf-meta job start --kind aprs_decode --source aprs \
    --center-hz 144800000 --bandwidth-hz 12500 --then-tail 1,5000

# POCSAG: one event, address 1234567, function 3, kind alpha, text "HELLO ZETA", baud 1200
$Z $S --source-file pocsag=scratch/fx/pocsag.sigmf-meta job start --kind pocsag_decode --source pocsag \
    --center-hz 148637500 --bandwidth-hz 12500 --then-tail 1,5000

# NBFM audio from the tone: "kind": "audio" frames, 4800 samples at 48000 Hz each. The first
# frame's peak is a filter start-up transient (1.07); later frames are 0.40 (between 0.3 and 1.0).
$Z $S --source-file tone=scratch/fx/tone.sigmf-meta job start --kind fm_demod --source tone \
    --center-hz 100000000 --bandwidth-hz 12500 --then-tail 5,3000

# spectrum: one event, "size": 1024, "bin_hz": 46.875, "rows_per_s": 20, "floor_db": -190.63,
# "step_db": 0.5, "q": [18, 21, 15, ...] (the tone clips at 255 in the middle bins)
$Z $S --source-file tone=scratch/fx/tone.sigmf-meta job start --kind spectrum --source tone \
    --center-hz 100000000 --bandwidth-hz 12500 --then-tail 1,3000

# measure on the tone: the tone is an unmodulated carrier, so label.name is "carrier"
# (confidence 0.7, snr_db 157.4, symbol_rate_baud null)
$Z $S --source-file tone=scratch/fx/tone.sigmf-meta job start --kind measure --source tone \
    --center-hz 100000000 --bandwidth-hz 12500 --then-tail 1,5000

# measure on the APRS fixture: symbol_rate_baud 1200 in both records. The first second is labelled
# "fsk" (audio tones 1125 Hz and 2203 Hz under fm), the next "fm" (rms deviation 894 Hz); the
# packet does not fill the whole window, so the label depends on the second measured.
$Z $S --source-file aprs=scratch/fx/aprs.sigmf-meta job start --kind measure --source aprs \
    --center-hz 144800000 --bandwidth-hz 12500 --then-tail 2,5000

# classify: layer 1 "fm" (0.6) plus layer 2 "APRS" (1.0, "1 AX.25 frames with valid FCS; first VK3ABC>APRS")
$Z $S --source-file aprs=scratch/fx/aprs.sigmf-meta classify --source aprs \
    --start-ns 0 --end-ns 2000000000 --center-hz 144800000 --bandwidth-hz 12500
```

## A broadcast station on a real radio

A broadcast station on a B210 (104.9 MHz, a node on the field host serving it; outputs trimmed):

```bash
N="--node http://field-host:7979"   # ZETA_SECRET in the environment
# audio frames at 48000 Hz, 786-787 samples each, peak 0.32-0.50
$Z $N job start --kind wfm_demod --source b210 --center-hz 104900000 --bandwidth-hz 200000
$Z $N stream list                        # the job's "audio" stream
$Z $N stream tail --stream <id> --max-frames 3 --timeout-ms 8000
$Z $N job stop --job <id>
# classify a 2 s span inside the ring's last 10 s: L1 "wfm" (0.9, "... 19 kHz pilot +16.2 dB ..."),
# L2 "FM Broadcast Radio" (1.0) and "CBET" (0.7, bandwidth off)
$Z $N classify --source b210 --center-hz 104900000 --bandwidth-hz 200000 --start-ns <t-2s> --end-ns <t>
# signatures: FM Broadcast Radio (87.5-108 MHz, 250 kHz, WFM), CBET, HD Radio (FM)
$Z $N knowledge lookup --region AU --center-hz 104900000 --bandwidth-hz 200000
```

## Where next

The [recipes](../how-to/recipes.md) hold the named job setups (airband data links as a set, the UHF CB plan with transcribers, the sonde watch) as the JSON ops to send in order, for an operator or an agent to copy rather than re-derive. [OPERATING.md](../../OPERATING.md) is generated from the operation schema by `zeta operating-guide`; `zeta operating-guide --check`
fails if the committed file has drifted.
