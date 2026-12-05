# The signal path

Each built-in job kind turns its slice of the spectrum into something you can use: sound, decoded messages or a picture of the spectrum. This page follows the signal through each kind, from the channel to the audio or events that come out.

## Built-in job kinds

A node has sixteen built-in [job kinds](../reference/glossary.md#job-kind), and mode rows add
more. You choose one with `job start --kind`, and `zeta job start --help` lists them. You do not
start `transcribe`: you attach it to a job with `job attach`. [Watches and
identify](watch-and-identify.md) explains `identify` and `watch`. The table lists the other
thirteen.

| Job kind | What it does | Output and settings |
|---|---|---|
| `passthrough` | Copies the channel IQ through unchanged. | The channel IQ. |
| `spectrum` | Emits spectrum rows at 20 per second of signal time, each the power average of every FFT since the previous row. | [Spectrum rows](wideband.md#spectrum-rows) gives the row's fields. |
| `fm_demod` | Channelises and demodulates narrowband FM. | An audio stream at 48 kHz, with a `peak` per frame. `--deviation-hz` sets the peak deviation (default 5000). |
| `wfm_demod` | Does the same for wideband broadcast FM. | 15 kHz audio at 48 kHz, mono by default. `--deviation-hz` defaults to 75000. The de-emphasis is 50 µs; the stage also takes 75 µs, set in its graph with `graph put`. [Stereo broadcast FM](#stereo-broadcast-fm) covers stereo. |
| `am_demod` | Does the same for AM voice, with an envelope detector. | 5 kHz audio at 48 kHz, with a slow AGC to a steady level. Give it about 10 kHz of band. |
| `ssb_demod` | Does the same for SSB voice. | 2.8 kHz audio at 48 kHz, with a slow AGC. `--sideband` picks the side, default `usb`. `--center-hz` is the suppressed-carrier (dial) frequency. Give it about 6 kHz of band, so both sides of the carrier are kept. |
| `aprs_decode` | Demodulates AFSK 1200 and HDLC-deframes AX.25. | One event per CRC-valid packet. |
| `pocsag_decode` | Decodes POCSAG pagers from a 12.5 kHz FM channel, at 512, 1200 and 2400 baud, detected automatically. | One event per message: `address`, `function`, `kind`, `text`. |
| `rds_decode` | Reads the RDS data of a broadcast FM station from its 200 kHz band. | Events carrying `pi`, `ps` and `rt` as they complete. |
| `adsb_decode` | Decodes Mode S / ADS-B at 1 090 MHz from a band of 2.4 MHz. A band under 2 MHz is refused. | One event per message: `icao`, `callsign`, `altitude_ft`, `lat`, `lon`, `ground_speed_kt`, `track_deg`. |
| `acars_decode` | Decodes ACARS (AM, 2400 baud MSK) from a 10 kHz channel. | One event per CRC-clean block: `reg`, `flight`, `label`, `text`, `downlink`. |
| `measure` | Measures the IQ for layer 1. | One feature record per second of IQ: occupied band, SNR, burst, symbol rate, label. |
| `denoise` | Removes broadband noise from audio with RNNoise. | Mono audio at 48 kHz: it downmixes and resamples. RNNoise is the pure-Rust `nnnoiseless` crate, BSD-3-Clause, with its weights embedded. |

`adsb_decode` runs dump1090 on the node's host. dump1090 is GPL, so the crate `zeta-ext` runs it
as an external process and never links it. `ZETA_DUMP1090` overrides the program path. When the
host has no dump1090, the job fails and names it.

An `acars_decode` event whose text carries a position report also carries `lat`, `lon`,
sometimes `alt_ft`, and `position`. Only downlinks with the ACARS labels H1, 80, 16, 3L and QQ
count, never an uplink. The position is the aircraft's own report and is minutes old. It plots
on the map.

## Audio out of every demodulator

Every demodulator outputs mono f32 audio at 48 kHz in ±1, whatever the channel rate. A stereo
`wfm_demod` outputs two channels. The channel stage picks its rate for the band. A streaming
rational resampler then takes the audio from that rate to 48 kHz. It is polyphase, with a reduced
ratio L/M and a Hann-windowed sinc at 0.45 of the lower rate. So 200 kHz, 250 kHz or 1 Msps
channels need no integer relation to the audio rate.

Only `fm_demod` and `wfm_demod` accept `--deviation-hz`, and only `ssb_demod` accepts
`--sideband usb|lsb`. Any other kind refuses them.

## Stereo broadcast FM

`stereo: true` on a `wfm_demod` node decodes stereo. Set it with `graph put`, or with Stereo on in
the page's outline menu. It is kept through a retune.

The 19 kHz pilot locks a PLL that regenerates the 38 kHz carrier. The stage mixes L-R down and
low-passes it at 15 kHz beside L+R. It de-emphasises each of L and R on its own. The audio is then
two channels, L and R interleaved, for the whole run.

The stage decodes L and R only while the pilot is present and strong. Otherwise both channels
carry the mono L+R, as a receiver falls back. No pilot means a mono station. A weak pilot means a
weak station. Stereo needs about 20 dB more signal than mono for the same audio SNR. Its L-R sits
at 23-53 kHz, where FM noise is strongest.

The reading is in `job_context.wfm`. The node notes it when `stereo` switches and every 5 s. A run
without `stereo` clears it (`wfm: null`).

| Field | What it says |
|---|---|
| `pilot_db` | The locked pilot's power against the multiplex's: whether there is a pilot. A clean station's reads -24 dB or more. The pilot counts as present over -30 dB and gone under -36 dB. Noise alone reads -34 dB at most. |
| `pilot_snr_db` | The pilot's power against the noise beside it, in its own ±100 Hz band: how strong the station is. It falls dB for dB with the signal. Stereo turns on over 35 dB, where a synthesised station's stereo audio is about 28 dB SINAD. It turns off under 30 dB, where stereo would be about 22 dB while mono still gives 37 dB. |
| `stereo` | True while L and R are decoded. |

Read the two figures together. `stereo: false` with a low `pilot_db` means no pilot. With
`pilot_db` over -30 and a low `pilot_snr_db`, it means a pilot too weak for clean stereo. The job
then turns stereo by itself if the signal improves. A clean station turns stereo about 0.4 s after
the pilot appears.

An attached `transcribe` downmixes the two channels. A `mix` skips a stereo input and lists it in
`job_context.mix.skipped`.

## Voice audio, denoise and squelch

`fm_demod` shapes its audio as a voice receiver does. After the discriminator it applies a 3.4 kHz
low-pass and a 530 µs de-emphasis. Its node's params are `audio_lowpass_hz` and `deemphasis_us`.
`null` keeps the flat audio that the audio-input decoder rows read.

Every voice demodulator (`fm_demod`, `am_demod`, `ssb_demod`) takes `denoise: true` on its node.
It then runs RNNoise on its audio output. It is off by default, because RNNoise is a speech model.
It adds one 10 ms frame of delay, which the frames' spans account for. Set it with `graph put` or
the page's outline menu ("Denoise on/off"); it is kept through a retune. A `transcribe` attached to
such a job runs without a `denoise` stage of its own.

`fm_demod` and `am_demod` carry an automatic squelch, always on. It opens 6 dB over the noise floor
it tracks, and closes after 300 ms under it. The automatic floor is never taken above -40 dBFS.
While the squelch is closed, the stage publishes no audio. It emits a `squelch` event (`open`,
`power_db`, `floor_db`) on the first block and on each transition. `--then-tail` tails the audio
output first, so an idle squelched demodulator gives an empty tail.

To fix the threshold or turn the squelch off, edit the stage's params with `graph get` and
`graph put`:

- `squelch_db` is an absolute threshold in dBFS, -120..=0. `null`, the default, is automatic. A
  value outside the range fails the job with `squelch_db <v> out of range -120..=0`.
- `squelch: false` turns it off.

`aprs_decode`'s demodulator runs with the squelch off.

A put that changes only these params, or `deviation_hz` and `sideband`, keeps the job
re-expandable for a later capture rate. The node launches any other `graph put` as stored from
then on.

## Channel plans

`zeta plans` (op `channel_plans`) lists the [channel plans](../reference/glossary.md#channel-plan)
the node knows. `uhf_cb_au` is Australian UHF CB: 80 channels on two rasters 12.5 kHz apart. They
are the 40 channels of 25 kHz spacing, and the 40 interleaved ones between them, ch41-80.

An `fm_demod` whose centre is within 1 kHz of a channel plan's channel gets an adjacent-channel
guard:

- its channel is widened to 37.5 kHz, and the stage filters the centre;
- its squelch stays closed while a channel `guard_hz` (12.5 kHz) away is more than `guard_db` (12)
  stronger;
- the `squelch` event adds `adjacent_db` and `guarded`.

A `graph put` with `guard_hz: null` on the demod turns the guard off. A job off every channel plan
is unchanged.

The page tags channel plan channels (`ch20`) on job rows and on the rail. In the plain theme the
tags sit on the outlines. When zoomed, the page numbers the channels on the axis.
`view set plan auto|<id>|none` picks the channel plan.

## GPU

The FFT stage has a GPU implementation, a wgpu compute shader, behind the `gpu` cargo feature.
Build it with `cargo build -p zeta --features gpu`, and test it with
`cargo test -p zeta-dsp --features gpu`.

With the feature on, the node adds the GPU backend only when it finds a hardware adapter. The
scheduler then prefers it. Without one the CPU FFT runs, so a missing GPU never fails a job. A GPU
failure at run time is logged to stderr, and that spectrum is computed on the CPU.

Software adapters (lavapipe, llvmpipe) are ignored unless `ZETA_GPU_ALLOW_SOFTWARE=1`.
`software_adapter_allowed_by_env` sets it, so a GPU-less box with Mesa still runs the GPU path.

`gpu_matches_cpu_within_0_1_db` counts as verification only when it runs on a GPU host, and no GPU
host has run it yet. Elsewhere it prints `skipped: no adapter` and passes.

## Related

- [Jobs and stages](jobs-and-stages.md): how a job kind expands into a graph of stages.
- [Modes and handlers](modes-and-handlers.md): the decoder modes beside the built-in job kinds.
- [Watches and identify](watch-and-identify.md): the `identify` and `watch` job kinds.
- [Wideband](wideband.md): the channel bank and the spectrum rows in detail.
- [Transcribe a channel](../how-to/transcribe-a-channel.md): the `transcribe` job on a demodulator's audio.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
