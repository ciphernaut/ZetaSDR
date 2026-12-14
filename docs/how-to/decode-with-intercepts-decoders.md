# Decode DSC and Morse with intercept-rx

Verified: test captures only

`intercept-rx` runs the DSC and Morse decoders of
[iNTERCEPT](https://github.com/smittix/intercept) as one program the operator installs. The node
ships only `handlers/intercept.json`.

## Before you start

- Build `intercept-rx` [from its source](https://github.com/ciphernaut/intercept-rx), or name a
  build with `ZETA_HANDLER_INTERCEPT_RX`.
- `zeta handlers list` reads `intercept` `ready` and the version it found.
- `zeta modes list` reads `dsc_decode` and `morse_decode` as `ready`.

`handlers/intercept.json` names `0.2.2` as its least version. An older build reads
`unavailable`, with the version it reported.

## What each mode gives

| Mode row | One job reads | Events |
|---|---|---|
| `dsc_decode` | one channel, 25 kHz wide, at its centre | a call: format, category, both stations' MMSIs, a distress alert's nature and position |
| `morse_decode` | one signal, 6 kHz wide | a run of text, its speed and tone |

- A DSC event is one call whose check bits passed. Its position goes on the map, its telecommands
  under `extra`.
- A Morse event is the words between long gaps. Its decoded text and measured speed are named,
  its signal-to-noise ratio under `extra`.
- The DSC row is `restricted`: its events carry `access: "restricted"`. The Morse row is not.

## Where to put the job's centre

- DSC: 156.525 MHz is VHF channel 70. Start the job on the channel's centre.
- Morse: the default entry demodulates the upper sideband. Set the job's centre about 700 Hz
  below the carrier, so the keyed carrier reads as a beat note. A job centred on the carrier
  itself puts the tone at DC, and the decode is garbled.

## Steps

1. Ask what the node found for the two rows:

   ```bash
   zeta handlers list
   ```

   `intercept` reads `ready`, with `intercept-rx 0.2.2` or later as its version.

2. Start a DSC job on VHF channel 70:

   ```bash
   zeta job start --kind dsc_decode --source vhf --center-hz 156525000 --bandwidth-hz 25000
   ```

3. Start a Morse job on a signal of its own:

   ```bash
   zeta job start --kind morse_decode --source hf --center-hz 7011000 --bandwidth-hz 6000
   ```

## Check the result

- A DSC event is one call, read as `format_text` and the two stations' MMSIs.
- A Morse event is one run of text, read as `text` and `wpm`. Its signal-to-noise ratio
  (`snr_db`) is the one under `extra`.

## Options and the sideband

- Neither entry declares an option. A later entry can: the option becomes part of the job's
  identity, so two starts with different options are two jobs.
- An entry whose demodulator is `ssb` takes the job's `sideband` (`usb` or `lsb`), which overrides
  the entry's own. One whose demodulator is `nbfm` refuses it.

## The wrapper's cost

These figures come from `intercept-rx` 0.2.2 on the build host, which has 12 cores and ran
other work while they were measured. The wrapper was fed each row's own test recording in a
loop for five minutes, faster than real time, under `/usr/bin/time`. The table divides the
CPU the loop read by the seconds of audio it held.

| Mode | `intercept-rx` CPU a second of audio |
|---|---|
| DSC (48 kHz) | about 0.01 s |
| Morse (22.05 kHz) | about 0.007 s |

`--version` answers in about 0.04 s, timed by running it in a loop and taking the mean.
From 0.2.2 the wrapper answers it before the decoders load, well inside the node's 2 s
version probe (`VERSION_TIMEOUT`), where an older build imported them first and read
`unavailable` on a busy host. A decode still loads its decoders at launch, and a stop or a
restart pays that again. The live figure is for the acceptance checks to write down.

## Related

- [Run a second decoder beside a job](run-a-second-decoder.md): what a handler job outputs.
- [The licence page](../reference/licensing.md): why the wrapper is kept outside this repository.
