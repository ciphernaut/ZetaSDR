# Decode DSC, Morse, SSTV and WeFax with intercept-rx

Verified: test captures only

`intercept-rx` runs the DSC, Morse, SSTV and WeFax decoders of
[iNTERCEPT](https://github.com/smittix/intercept) as one program the operator installs. The node
ships only `handlers/intercept.json`.

## Before you start

- Build `intercept-rx` [from its source](https://github.com/ciphernaut/intercept-rx), or name a
  build with `ZETA_HANDLER_INTERCEPT_RX`.
- `zeta handlers list` reads `intercept` `ready` and the version it found.
- `zeta modes list` reads the five mode rows as `ready`.

`handlers/intercept.json` names `0.2.3` as its least version, and one floor covers all five mode
rows. SSTV and WeFax need 0.2.3 for their modes. A WeFax job also needs 0.2.3 to keep
listening after a page. DSC and Morse need it because the file's floor rose with them. An
older build reads `unavailable`, with the version it reported.

## What each mode gives

| Mode row | One job reads | Events |
|---|---|---|
| `dsc_decode` | one channel, 25 kHz wide, at its centre | a call: format, category, both stations' MMSIs, a distress alert's nature and position |
| `morse_decode` | one signal, 6 kHz wide | a run of text, its speed and tone |
| `sstv_decode` | one picture, upper sideband, 6 kHz wide | the picture's mode, size and stored file |
| `sstv_fm_decode` | one picture, narrowband FM, 12.5 kHz wide | the picture's mode, size and stored file |
| `wefax_decode` | every weather fax page it hears, upper sideband, 6 kHz wide | each page's `ioc`, `lpm`, size and stored file |

- A DSC event is one call whose check bits passed. Its position goes on the map, its telecommands
  under `extra`.
- A Morse event is the words between long gaps. Its decoded text and measured speed are named,
  its signal-to-noise ratio under `extra`.
- An SSTV or WeFax event names the picture file. The node stores the picture as an artefact, and
  the final line of the decode carries the artefact's id.
- The DSC row is `restricted`: its events carry `access: "restricted"`. The other four are not.

## Where to put the job's centre

- DSC: 156.525 MHz is VHF channel 70. Start the job on the channel's centre.
- Morse: the default entry demodulates the upper sideband. Set the job's centre about 700 Hz
  below the carrier, so the keyed carrier reads as a beat note. A job centred on the carrier
  itself puts the tone at DC, and the decode is garbled.
- SSTV and WeFax: set the job's centre on the suppressed carrier. The decoder reads the tones
  above it, so a signal 1500 Hz above the carrier reads as a 1500 Hz tone.
- SSTV over FM: centre the channel on the carrier, and give the job its 12.5 kHz channel.

## Steps

1. Ask what the node found for the five mode rows:

   ```bash
   zeta handlers list
   ```

   `intercept` reads `ready`, with `intercept-rx 0.2.3` or later as its version.

2. Start a DSC job on VHF channel 70:

   ```bash
   zeta job start --kind dsc_decode --source vhf --center-hz 156525000 --bandwidth-hz 25000
   ```

3. Start a Morse job on a signal of its own:

   ```bash
   zeta job start --kind morse_decode --source hf --center-hz 7011000 --bandwidth-hz 6000
   ```

4. Start an SSTV job on the calling frequency:

   ```bash
   zeta job start --kind sstv_decode --source hf --center-hz 14230000 --bandwidth-hz 6000
   ```

5. Start a WeFax job with its chart's line rate and index:

   ```bash
   zeta job start --kind wefax_decode --source hf --center-hz 8682000 --bandwidth-hz 6000 \
     --option ioc=576 --option lpm=120
   ```

## Check the result

- A DSC event is one call, read as `format_text` and the two stations' MMSIs.
- A Morse event is one run of text, read as `text` and `wpm`. Its signal-to-noise ratio
  (`snr_db`) is the one under `extra`.
- The final SSTV or WeFax event carries `artefact`, `width`, `height` and `bytes`.
  `zeta artefacts list` shows the record, with the program's name for the file.
- Fetch the picture at `GET /artefacts/<id>.png` with the bearer. The Explore pane shows a
  thumbnail, and the job's pane shows its newest picture.

## Check the mode rows against their recordings

Each mode row's test decodes its own recording through the shipped entry:

```bash
ZETA_FIXTURES_DIR=/path/to/zeta-fixtures zeta modes check sstv_decode --strict
```

- The small recordings are in `modes/fixtures/`, in this repository.
- The SSTV and WeFax recordings are larger than 1 MB, so they are not in the repository.
  Build them with `modes/fixtures/make-sstv-test.py` and `modes/fixtures/make-wefax-test.py`.
  Both scripts write under `$ZETA_FIXTURES_DIR/fixtures/`.
- A relative fixture path resolves under `$ZETA_FIXTURES_DIR` alone, with no fallback to
  `modes/`. Copy `dsc-156525k.sigmf-*` and `morse-7030k.sigmf-*` there too when you set that
  variable.
- `--strict` makes a missing program or recording a failure rather than a skip.
- `modes check` removes its scratch node. Use a served node to keep what a check stored.

## Options and the sideband

- The WeFax entry declares `ioc` (`576`, `288`) and `lpm` (`120`, `60`). An option is part of the
  job's identity, so two starts with different options are two jobs.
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
version probe (`VERSION_TIMEOUT`). An older build imported them first and read
`unavailable` on a busy host. A decode still loads its decoders at launch, and a stop or a
restart pays that again. The live figure is for the acceptance checks to write down.

## Related

- [Run a second decoder beside a job](run-a-second-decoder.md): what a handler job outputs.
- [The licence page](../reference/licensing.md): why the wrapper is kept outside this repository.
