# The signal path

Each built-in job kind turns its slice of the spectrum into something: sound, decoded messages or a picture of the spectrum. This page follows the signal through each of them, from the channel to the audio or events that come out.

## Built-in job kinds

Sixteen built-in job kinds (`transcribe` is attached with `job attach`, not started; `identify` and `watch` are in [Watches and identify](watch-and-identify.md); mode rows add more), chosen with `job start --kind` (`zeta job start --help` lists them):

- `passthrough` copies the channel IQ through unchanged.
- `spectrum` emits spectrum rows at 20 per second of signal time, each the power average of every FFT since the previous row (spectrum event v2): `size` (the smallest power of two at least `bandwidth_hz / 6000`, 1024 to 8192), `bin_hz`, `rows_per_s`, `center_hz`, and the row quantised as `q` (one 0-255 level per bin, lowest frequency first) with `floor_db` and `step_db` (0.5): `db = floor_db + q * step_db`. `floor_db` is the row's 2nd-percentile bin minus 5 dB, so levels more than 127.5 dB above it clip at 255.
- `fm_demod` channelises and demodulates narrowband FM to an audio stream (48 kHz, per-frame `peak`); `--deviation-hz` sets the peak deviation (default 5000).
- `wfm_demod` does the same for wideband broadcast FM: `--deviation-hz` default 75000, 50 µs de-emphasis (the stage also takes 75 µs, set in its graph with `graph put`), 15 kHz audio at 48 kHz, mono by default.
  `stereo: true` on its `wfm_demod` node (`graph put`, or Stereo on in the page's outline menu; kept through a retune) decodes stereo: the 19 kHz pilot locks a PLL that regenerates the 38 kHz carrier, L-R is mixed down and low-passed at 15 kHz beside L+R, and each of L and R is de-emphasised on its own. The audio is then two channels, L and R interleaved, for the whole run. L and R are decoded only while the pilot is present and strong; otherwise both channels carry the mono L+R, as a receiver falls back. No pilot means a mono station. A weak pilot means a weak station: stereo needs about 20 dB more signal than mono for the same audio SNR, because its L-R sits at 23-53 kHz, where FM noise is strongest. The reading is in `job_context.wfm`, noted when `stereo` switches and every 5 s, and cleared (`wfm: null`) by a run without `stereo`:
  - `pilot_db` is the locked pilot's power against the multiplex's. It says whether there is a pilot: a clean station's reads -24 dB or more, the pilot counts as present over -30 dB and gone under -36 dB, and noise alone reads -34 dB at most.
  - `pilot_snr_db` is the pilot's power against the noise beside it in its own ±100 Hz band. It says how strong the station is, falling dB for dB with the signal. Stereo turns on over 35 dB, where a synthesised station's stereo audio is about 28 dB SINAD, and off under 30 dB, where stereo would be about 22 dB while mono still gives 37 dB.
  - `stereo` is true while L and R are decoded.

  Read the two figures together. `stereo: false` with a low `pilot_db` means no pilot; with `pilot_db` over -30 and a low `pilot_snr_db` it means a pilot too weak for clean stereo, and the job turns stereo by itself if the signal improves. A clean station turns stereo about 0.4 s after the pilot appears. An attached `transcribe` downmixes the two channels; a `mix` skips a stereo input and lists it in `job_context.mix.skipped`.
- `am_demod` does the same for AM voice (envelope detector, 5 kHz audio at 48 kHz, slow AGC to a steady level; give it about 10 kHz of band).
- `ssb_demod` does the same for SSB voice (`--sideband usb|lsb`, default `usb`; 2.8 kHz audio at 48 kHz, slow AGC). `--center-hz` is the suppressed-carrier (dial) frequency; give it about 6 kHz of band so both sides of the carrier are kept.
- `aprs_decode` demodulates AFSK 1200 and HDLC-deframes AX.25, emitting one event per CRC-valid packet.
- `pocsag_decode` decodes POCSAG pagers (512, 1200 and 2400 baud, detected automatically) from a 12.5 kHz FM channel: one event per message (`address`, `function`, `kind`, `text`).
- `rds_decode` reads the RDS data of a broadcast FM station from its 200 kHz band: events carrying `pi`, `ps` and `rt` as they complete.
- `adsb_decode` decodes Mode S / ADS-B at 1 090 MHz from a band of 2.4 MHz (under 2 MHz is refused): one event per message (`icao`, `callsign`, `altitude_ft`, `lat`, `lon`, `ground_speed_kt`, `track_deg`). It runs dump1090 on the node's host (crate `zeta-ext`: GPL, so an external process, never linked; `ZETA_DUMP1090` overrides the program path); the job fails naming dump1090 when the host has none.
- `acars_decode` decodes ACARS (AM, 2400 baud MSK) from a 10 kHz channel: one event per CRC-clean block (`reg`, `flight`, `label`, `text`, `downlink`). An event whose text carries a position report (ACARS labels H1, 80, 16, 3L and QQ, downlinks only, never an uplink) carries `lat`, `lon`, sometimes `alt_ft`, and `position`: the aircraft's own report, minutes old, so it plots on the map.
- `measure` emits one layer-1 feature record per second of IQ (occupied band, SNR, burst, symbol rate, label).
- `denoise` removes broadband noise from audio with RNNoise (the pure-Rust `nnnoiseless` crate, BSD-3-Clause, weights embedded); it downmixes to mono and resamples to 48 kHz.

## Audio out of every demodulator

Every demodulator outputs mono f32 audio at 48 kHz in ±1 (a stereo `wfm_demod` two channels), whatever the channel rate: the channel
stage picks its rate for the band, and a streaming rational resampler (polyphase, reduced ratio
L/M, Hann-windowed sinc at 0.45 of the lower rate) takes the audio from there to 48 kHz, so 200
kHz, 250 kHz or 1 Msps channels need no integer relation to the audio rate. `--deviation-hz` is
accepted by `fm_demod` and `wfm_demod` only, `--sideband` by `ssb_demod` only; any other kind
refuses them.

## Voice audio, denoise and squelch

`fm_demod` shapes its audio as a voice receiver does: a 3.4 kHz low-pass and a 530 µs
de-emphasis after the discriminator (`audio_lowpass_hz`, `deemphasis_us` on its node; `null`
keeps the flat audio the audio-input decoder rows read). Every voice demodulator (`fm_demod`,
`am_demod`, `ssb_demod`) takes `denoise: true` on its node to run RNNoise on its audio output
(off by default: a speech model; one 10 ms frame of delay the frames' spans account for), set
with `graph put` or the page's outline menu ("Denoise on/off") and kept through a retune; a
`transcribe` attached to such a job runs without a `denoise` stage of its own.

`fm_demod` and `am_demod` carry an automatic squelch, always on: it opens 6 dB over the noise
floor it tracks (the automatic floor is never taken above -40 dBFS) and closes after 300 ms under
it. While closed the stage publishes no audio; it emits a `squelch` event (`open`, `power_db`,
`floor_db`) on the first block and on each transition. `--then-tail` tails the audio output
first, so an idle squelched demodulator gives an empty tail. To fix the threshold or turn it
off, edit the stage's params with `graph get`, `graph put`: `squelch_db` is an absolute threshold
in dBFS, -120..=0 (`null`, the default, is automatic; a value outside the range fails the job
with `squelch_db <v> out of range -120..=0`), and `squelch: false` turns it off. `aprs_decode`'s
demodulator runs with the squelch off. A put that changes only these (or `deviation_hz`,
`sideband`) keeps the job re-expandable for a later capture rate; any other `graph put` is
launched as stored from then on.

## Channel plans

`zeta plans` (op `channel_plans`) lists the plans the node knows; `uhf_cb_au` is
Australian UHF CB, 80 channels on two rasters 12.5 kHz apart (the 40 channels of 25 kHz spacing
and the 40 interleaved ones, ch41-80, between them). An `fm_demod` whose centre is within 1 kHz of a
plan channel gets an adjacent-channel guard: its channel is widened to 37.5 kHz, the centre is
filtered in the stage, and its squelch stays closed while a channel `guard_hz` (12.5 kHz) away is
more than `guard_db` (12) stronger; the `squelch` event adds `adjacent_db` and `guarded`, and a
`graph put` with `guard_hz: null` on the demod turns it off. A job off every plan is unchanged.
The page tags plan channels (`ch20`) on job rows and on the rail (on the outlines in the plain theme) and numbers them on the axis when
zoomed; `view set plan auto|<id>|none` picks the plan.

## GPU

The FFT stage has a GPU implementation behind the `gpu` cargo feature (wgpu compute shader;
`cargo build -p zeta --features gpu`, tests with `cargo test -p zeta-dsp --features gpu`). With
the feature on, the node adds the GPU backend only when a hardware adapter is found, and the
scheduler then prefers it; without one the CPU FFT runs, so a missing GPU never fails a job.
`gpu_matches_cpu_within_0_1_db` must be run on a GPU host to count as verification (no GPU host has run it yet): elsewhere it prints `skipped: no adapter` and passes. Software adapters (lavapipe, llvmpipe) are ignored unless `ZETA_GPU_ALLOW_SOFTWARE=1`;
`software_adapter_allowed_by_env` sets it, so a GPU-less box with Mesa still runs the GPU path. A
GPU failure at run time is logged to stderr and that spectrum is computed on the CPU.

## Related

- [Jobs and stages](jobs-and-stages.md): how a job kind expands into a graph of stages.
- [Modes and handlers](modes-and-handlers.md): the decoder modes beside the built-in job kinds.
- [Watches and identify](watch-and-identify.md): the `identify` and `watch` job kinds.
- [Wideband](wideband.md): the channel bank and the spectrum rows in detail.
- [Transcribe a channel](../how-to/transcribe-a-channel.md): the `transcribe` job on a demodulator's audio.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
