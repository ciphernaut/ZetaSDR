# Smooth pictures, many at once: a playout clock, compressed video and probed encoders

Design doc. **Status: the operator ruled on its open questions and asked for the plan on 2026-11-28; not built.** Written 2026-11-28 from the operator's report of the
DVB-T first slice ("both audio (via mix) and video tends to be low frame rate and stutter") and
their request to spec the cure, with hardware encoding chosen by a suitability probe. It is
plan 50 (`docs/superpowers/plans/2026-11-28-smooth-pictures.md`). The operator's rulings of 2026-11-28 are in section 11; the calls made while writing are marked *(my call)*.

Parents: `2026-11-26-dvb-picture-and-sound-design.md` (the service job, `av_decode`, the steps of
its 5.5, which this doc carries out and extends) and `2026-11-06-video-decode-design.md` (the
`video` stream and the Video tab). It builds the first slice of `TODO.md`'s "Node: a baseline of
the host's capabilities".

## 1. Intent and why

A service of a multiplex shows on the Video tab and sounds in the mix, but in jerks. The operator
wants to watch many services at once, smoothly, on a host whose CPU and cards are also doing other
work, and wants the node to find out for itself what the host can spare: a graphics card when one
is free, another make of card when the first is busy, the CPU when there is none.

Four separate things are wrong today, and only the last is about codecs:

1. **Nothing plays to a clock.** The decoder writes pictures in bursts; a frame takes the time of
   the latest input, not its own timestamp; the websocket keeps only the newest frame and the page
   draws it on arrival. A burst of five pictures shows one.
2. **Sound waits on the picture, and the mix cuts what comes late.** One single-threaded
   `ffmpeg` per service deinterlaces, scales, writes JPEG and decodes the sound. When the
   picture falls behind, so does the sound, and it then arrives in bursts. The mix holds at most
   200 ms of an input and throws the rest away (`QUEUE_CAP_SAMPLES` in `zeta-dsp/src/mix.rs`),
   so a burst is heard as a cut.
3. **A service has no sound control of its own on the page.** The operator had to listen
   through the mix (their word, 2026-11-28), because the Video tab offers no way to play the
   sound of the service being watched.
4. **The picture is expensive to make and to carry.** 0.42 of a core and 5 to 8 Mbit/s for one
   640-wide service as JPEG. Twelve of those fill the host and the link.

## 2. Goals, non-goals, anti-goals

### Goals

- **G1. A clock.** Pictures and sound carry the broadcast's own timestamps, and the page plays
  both against one clock through a short buffer. A burst is played out evenly, not thinned.
- **G2. Sound stands alone.** A slow picture never makes a gap in the sound.
- **G3. A compressed picture.** The node sends a video codec the browser decodes itself, at a
  tenth of JPEG's bit rate, over the node's own authenticated socket.
- **G4. Pipelines are data, chosen by trial.** Each way of making that picture (an AMD or Intel
  card through VAAPI, an NVIDIA card, the CPU, today's JPEG) is a row. The node tries each row on
  each device it finds, measures it, and uses the best one that works and is allowed.
- **G5. The host says what it can do.** The trials' results are a record an op returns, with the
  reason in words for everything that did not work. It is the first section of the host baseline.
- **G6. Load is followed.** A service that falls behind real time steps down (the parent's 5.5,
  not yet built), and a new service is placed on the pipeline with room.

### Non-goals

- Passing the broadcast's own H.264 through untouched (section 4, C; a later step with its own
  measurement).
- Certificates from a public authority, or renewing them. 5.9 serves HTTPS from a certificate
  the operator gives or one the node makes for itself.
- WebRTC, HLS, or any output to a player outside the page.
- A compressed sound codec to the page. Sound stays PCM in the mix; it is 1 % of a core.
- The rest of the host baseline (radios, storage, speech, the LLM). The record is shaped to take
  them.
- GPU work for the receiver or the DSP. Only the picture.
- Analog video (`video_decode`). Its frames keep their path; G1's playout applies to it only where
  it costs nothing.

### Anti-goals (a failure even if it works)

- A table in the node of what a make or model of card can do. Capability is what a trial showed
  on this host, today.
- A card taken from work that already has it. A device the operator reserves is never opened,
  not even for a trial.
- A service that shows nothing because the best pipeline is missing. Every host with an `ffmpeg`
  still gets a picture, down to today's JPEG.
- Sound that stutters to keep a picture.
- A flag per vendor in the op set.

## 3. Constraints (read from the code and the field host on 2026-11-28)

- **The decoder** is `crates/zeta-ext/src/av_decode.rs`: one `ffmpeg` per service, `-threads 1`,
  `yadif,scale` to MJPEG as `mpjpeg` on stdout, sound as `s16le` on a loopback socket. Frames take
  the provenance of the latest input. The arguments are fixed in the code; `handlers/ffmpeg.json`
  (parent 5.4) was not built. `av_probe.rs` lists the installed `ffmpeg`'s decoders, cached by
  the program's stamp.
- **The mix** (`zeta-dsp/src/mix.rs`) sums its inputs on the node, waits 40 ms before feeding an
  input that ran dry, drops what an input queues beyond 200 ms (counted as `dropped_ms` by job
  in its context), and stamps its output with the node's wall clock. An input's own span does
  not pass through it.
- **The bus** carries frames only: `Payload::Video` is a width, a height, a format and the bytes
  (`zeta-core/src/stream.rs`), and a stream has no header or context of its own (a job has one).
- **The socket** (`zeta-ws/src/stream.rs`) sends a video stream newest-frame-only, by credits.
  Its `thumb` profile serves the Video tab's strip and the job tags on the overlay (`video.js`).
- **The page** draws with `createImageBitmap` on a canvas (`video.js`) and schedules sound by
  arrival with a lead of 100 to 500 ms (`audio.js`).
- **The page is served over plain HTTP.** Browsers give WebCodecs only to a secure context, so it
  is not available from another machine on the network. Media Source is.
- **The content policy** (`zeta-ws/src/ui.rs`) has no `media-src`, so a `<video>` fed from a
  `blob:` URL is refused today.
- **Browsers decode** H.264, VP8, VP9 and AV1; none decodes MPEG-2 video, MP2 or AC-3. Playwright's
  own Chromium has no H.264.
- **The field host** has two cards. The NVIDIA card is full (24.0 of 24.5 GB in use by other
  work). The AMD card is idle. The node's account could not open its render device (the device
  belongs to group `render`) until the operator added it to that group on 2026-11-28; the
  figures below were taken after that. The installed `ffmpeg` 6.1 lists the `vaapi`, `cuda`, `qsv` and `vulkan` methods and
  the `h264_vaapi`, `h264_nvenc`, `libx264` and `libvpx-vp9` encoders. A listed encoder is not a
  working one: every one of those is listed here, and the VAAPI ones fail at once.
- **Measured by the parent** (one service, of a core): picture decoded and thrown away 0.12 to
  0.15 (HD) and 0.03 (SD); to 640-wide JPEG 0.42 and 0.17; re-encoded to H.264 at 720 lines on
  the CPU 0.79 to 0.86 and 0.36 to 0.42. The receiver itself takes 0.87 of a core locked.
- **Measured on the field host's AMD card, 2026-11-28** (a generated 1080-line interlaced H.264
  source and a 576-line MPEG-2 one, 20 s each, to a 640 by 360 H.264 picture with a key picture
  a second and no reordering; `ffmpeg` 6.1 through VAAPI):

  | Pipeline | CPU per service (of a core) | Times real time |
  | --- | --- | --- |
  | Decode, deinterlace, scale and encode all on the card, HD | 0.03 | 16 |
  | The same, SD MPEG-2 source | 0.02 | 23 |
  | `x264` `veryfast`, one thread each side, HD | 0.25 | 4 |
  | Today's JPEG at 640 wide, HD | 0.25 | 4 |
  | CPU decode and deinterlace feeding the card's encoder, HD | 0.37 | 6 |

  Eight sessions paced at real time ran together without an error at 0.03 of a core each;
  sixteen unpaced finished 20 s of picture each in 15 s. The picture in fragmented MP4 was
  0.9 Mbit/s. The card opens `h264_vaapi` and `hevc_vaapi`; `av1_vaapi` and `vp9_vaapi` fail on
  it. A generated test picture is easier than a broadcast, so these are an upper bound on speed.

## 4. Approaches

- **A. Fix the clock, keep JPEG.** Timestamps, a buffer on the page, sound in its own process.
  Small, and it probably cures most of the stutter for one service. It does nothing for cost: a
  wall of services still fills the CPU and the link.
- **B. A playout clock and a compressed picture from probed pipelines** (**chosen**). A's clock,
  then the picture re-encoded on the node to a browser codec in fragmented MP4, played by Media
  Source in a `<video>` element; the encoder picked by trial. The node's `ffmpeg` still conceals
  a damaged broadcast, so the browser gets a clean stream, which was the parent's objection to
  browser decoding. A is B's first part and is useful alone.
- **C. Copy the broadcast's H.264 through.** 0.025 of a core. Broadcast H.264 is interlaced, which
  browsers handle unevenly; damage reaches the browser; MPEG-2 services still need B. A later
  step once B's page path exists, behind a measurement of how browsers take it.
- **D. WebCodecs on the page.** The page decodes each picture itself and draws it on the canvas
  at its own time: exact timing against the sound, less delay, no media element. Browsers give
  it only to a secure context, so from another machine it needs the node served over HTTPS.
  The operator's word (2026-11-28): local HTTPS can be added as needed, so D is **included as
  the page's second player** (5.9), fed by the same fragments as B's.

B is chosen because it answers all three faults, each part lands alone, and nothing in it is
particular to one make of card. Media Source is the player every page gets; WebCodecs is the
better one where the page is served securely, and the node's side is the same for both.

## 5. Design

### 5.1 Time: the node paces, the page follows the sound (G1)

*(my call throughout; the review of this doc found that the page cannot be the only clock,
because the operator listens through the mix and the mix keeps no per-service time.)*

- **One clock: the node's wall clock at release.** `ffmpeg` runs with the input's timestamps
  kept, and its outputs carry them (5.3's framing). The stage does not publish a picture or a
  block of sound when the program writes it. It holds each in a **pacer** and releases it when
  the wall clock reaches the item's timestamp plus one offset per service. The offset is set
  from the first item so that the pacer holds 200 ms when the sound sets it (the first sound
  item of a run of the sound's program from when its input came, not from when the program's
  first output came out: see the note below) and 300 ms when a picture does, and is re-set
  when the timestamps jump (a wrap, a loss of lock, a `gap` mark). A frame's span is its
  release time and its duration. The capture's `time` marks stay in the frame's provenance
  as where it came from; they are not the playout clock.
- **Sound and picture of one service share the offset,** so they leave the node together. The
  mix then receives sound at an even rate, within its 200 ms, and its `dropped_ms` for the job
  stays at zero: that is the test.
- **A pacer that runs dry** (the program fell behind by more than it holds) re-sets the offset
  once the program has caught up, which is heard as one gap, not as a stream of cuts. One that
  holds more than a second (the program ran ahead after a stall) drops to the newest key
  picture and re-sets. Both are counted in the job's context.
- **The page shows a picture when the sound it is playing reaches the picture's span.**
  `audio.js` gains "the node time now sounding" for each audio stream it plays, from the frames'
  spans, which the mix's output and a job's own audio stream both carry on the node's wall
  clock. The Video tab follows the mix when the page plays the mix, and the job's own stream
  when it plays that. With no sound playing on this page, a picture is shown 150 ms after its
  arrival, evenly by its span.
- The flash and beep of the parent's fixture are the test, through the mix: within 80 ms of each
  other at the page *(the parent said "about a fifth of a second")*.

*Amended 2026-11-29: the 300 ms hold and the 400 ms arrival hold above were first guesses.
Measurement replaced them (plan 50, Task 11b and its fix round). The stage's evenness tests
all pass with a 200 ms hold, on two CPUs too; at 150 ms a service without sound fed a second
at a time re-sets. An offset a picture sets (a service without sound, or pictures before any
sound) has only its hold to cover its program and its input, and its least slack measured on
two CPUs was 102 ms of a 300 ms hold, so it keeps 300 ms; the sound's keeps 200 ms (its
least slack, 97 ms). The page's bursty scenario showed its largest gap at 50 to 57 ms with
an arrival hold of 400, 250 and 150 ms alike (the bound is 120 ms), so the page holds 150
ms. The same measurement found a second of delay that bought nothing: the sound's program
probed a second of the service before its first output, and the offset kept that second for
as long as the service played. The sound's program now reads only its own track with a tenth
of a second's probe (the picture's, a fifth); the stage notes when each sound PES packet
came, and holds the first item of each run of the sound's program from when the latest of
that run's input was whole (by the PES packet's own length), never before now nor later than
the hold from now. At a service's first start the sound waits at least 200 ms, or up to 1.2
s, for its input to show whether it comes evenly or in lumps: evenly when its packets keep
the pace of their own times to within 150 ms, however much sound a multiplexer puts in a
packet. An input that comes in lumps (a second at a time) then plays about 1.2 s behind it
for as long as it plays: a lump must be held whole anyway, the first lump is only known for
one when the next has come, and the start cannot be won back later (sound released faster
than its time is cut by the mix, which keeps at most 200 ms of an input; letting the first
lump go unheard costs the pictures with it, up to a key interval). The job's context
`sound_start` says what the first sound waited for, so a service that plays late for a lumpy
input says so. On a picture leading its sound by 1.2 s at arrival, started mid-stream, the
node's added delay of sound fell from 1.37 s to 0.25 s, the node's part of a picture's from
1.38 s to 0.27 s (the broadcast's own 1.24 s lead is the rest), and the first sound came at
0.22 s, not 1.33 s; with 192 or 240 ms of sound to a PES packet the node's part of a
picture's is 0.21 or 0.25 s, the first sound 0.39 or 0.44 s.*

### 5.2 Sound in its own process (G2)

A service with both picture and sound runs two programs from one `ts_service` output: one for
the sound (1 % of a core), one for the picture. They read the same packets, so their timestamps
are on one clock. Stepping the picture down, restarting it or changing its pipeline never touches
the sound. Sound is never stepped down (parent 5.5).

### 5.3 The picture as a stream of fragments (G3)

- `VideoFormat` gains **`fmp4`**, and `Payload::Video` gains a field **`part`** (`init`, `key`
  or `delta`; absent for the other formats). An `init` frame is an initialisation segment and
  carries the MIME string with codecs (`video/mp4; codecs="avc1.64001f"`); a `key` or `delta`
  frame is one media fragment. This is new schema, not a field to fill.
- **The bus keeps the newest `init` frame of a stream** and gives it first to every new
  subscriber of that stream (new work in `zeta-core/src/stream.rs`; nothing else is retained).
  So a late client, the socket and `stream tail` can all start without asking the job.
- **A change of pipeline, step or size keeps the stream id.** The stage publishes a new `init`
  frame and goes on from a key fragment; a move to or from the JPEG row changes the frames'
  format on the same stream. Both players start afresh on an `init` frame, and the tile swaps
  between its `<video>` and its canvas by the format of the frame in hand.
- The encoder is asked for a key picture every second, no reordered pictures, and one fragment
  per picture *(my call: a fragment per picture costs a few per cent of overhead and keeps the
  delay at one picture)*.
- **The socket** sends an `fmp4` stream in order, not newest-only: the initialisation segment
  first, then from the next key fragment. A client that has fallen more than two seconds behind,
  or a bus lag, is skipped forward to the next key fragment and told with the existing `lagged`
  message.
- **Thumbnails stay JPEG.** A row's arguments include a second, small output (JPEG, 120 wide,
  two a second) which the stage publishes on a second video stream of the job, role `thumb`.
  A `thumb` socket on a job whose picture is `fmp4` is served from that stream, so the strip
  and the job tags on the overlay work as now and the page never opens a media element for a
  tag *(my call; the cost is measured in the trial with the rest of the row)*.
- **The page** plays an `fmp4` stream in a muted `<video>` element through Media Source, in the
  Video tab where the canvas is now. It holds the picture to the sound by nudging the element's
  playback rate (within 5 %) and seeks to the live edge when more than a second out. Buffered
  media older than ten seconds is removed. A browser that says it cannot play the MIME string
  shows that in words over the tile, naming the codec.
- The content policy gains `media-src 'self' blob:`.
- JPEG stays: a `jpeg` stream is drawn on the canvas as now, with 5.1's timing.

### 5.4 Pipelines are rows (G4)

`handlers/ffmpeg.json` (embedded; an operator's file in `--handlers-dir` adds to or replaces rows)
holds the decoder's definition and a list of **picture pipelines**. A row has:

- a name (`vaapi`, `nvenc`, `qsv`, `x264`, `vp9`, `jpeg`);
- what it needs: a device class (a DRM render node, an NVIDIA device, none), and the `ffmpeg`
  methods, encoders and filters it uses;
- its arguments, with placeholders (`$device`, `$width`, `$rate`, `$bitrate`, `$key_interval`),
  one set per source codec where they differ (hardware decode for MPEG-2 and H.264 where the
  card has it, CPU decode feeding a hardware encoder where it has not);
- its output: `fmp4` with a codec, or `jpeg`;
- its steps down (smaller, half rate, key pictures only), as the parent's 5.5.

The built-in rows cover VAAPI (which serves AMD and Intel cards alike), NVIDIA, Intel QSV, `x264`
and VP9 on the CPU, and JPEG. The CPU rows need no work for vector extensions: the encoders and
`ffmpeg`'s decoders pick AVX2 or AVX-512 at run time. A new make of card, or a hardware-decoding
build with odd arguments, is an operator's row, not a code change.

### 5.5 The trial (G4, G5)

For each row and each device of its class that the node may open:

1. **Listed?** The row's needs against the installed `ffmpeg`'s listings (as `av_probe.rs` does).
2. **Opens?** The device is opened by a one-frame run. A refusal is recorded in words with what
   would cure it when that is knowable: `the node's account may not open /dev/dri/renderD129
   (permission denied; the device belongs to group render)`.
3. **Runs?** A generated interlaced test picture (1920 by 1080 at 25 a second, and 720 by 576),
   in each source codec the row claims, is put through the row's real arguments, thumbnail
   output included, at the default picture (640 wide, full rate) for three seconds of picture
   *(my call)*. The thread counts are the row's own: the built-in CPU rows keep one thread for
   decoding and one for encoding, so a figure is a cost per service and services scale by
   count, not by contending for a pool. The record is how many times real time it ran, the CPU
   it took, and for a device its memory free before and after where the driver says.
4. **Plays?** The output is checked to be what the row says (codec, size, a key picture a
   second).

A row passes on a device when it runs at more than 1.5 times real time on the larger source
*(my call; the parent's 0.8 of a core for `x264` was at 720 lines, and at 640 wide it is expected
near half a core, which the trial will show)*. Trials run one at
a time at low priority, at node start in the background (a service started meanwhile uses JPEG
and moves when the trials are done), again when the `ffmpeg` program's stamp, the rows or the
set of devices change, and on request. Results are cached in the state directory beside what
they depend on.

**Suitability is more than a pass.** A card full of other work can pass a three-second trial and
still be the wrong place. So:

- **Reserved devices.** `serve --av-reserve <device>` (repeatable; a render node path, a PCI
  address, or a driver name such as `nvidia`) names devices the node never opens. The record
  shows them as `reserved by the operator`. On the field host the NVIDIA card is reserved.
- **Busy devices.** Where the driver reports it, a device with less than 10 % of its memory free
  at trial time is recorded `busy` and ranked below every free device and above the CPU rows only
  if the operator allows it (`--av-busy-ok`; default not) *(my call)*.
- **The order** among passing rows is by the CPU the trial measured per service, least first,
  JPEG ranked with the rest by its own figure. `--av-prefer <row>[,<row>]` overrides the order;
  a service's `picture.pipeline` names one row for that service.

### 5.6 Placing and following (G6)

- A new service takes the first row in the order with room. Room is learned, not tabled: a row's
  device is full when starting one more made any service on it fall behind (below), and that
  count is remembered for the device until the next trial. A session limit in a driver shows the
  same way: the start fails, the service takes the next row, and the count is kept.
- The stage measures pictures out against packets in, as the parent's 5.5 describes. A picture
  that keeps under real time for three seconds first moves down its row's steps, then to the
  next row in the order that the trial measured as cheaper than the one it is leaving, never to
  a dearer one; when there is none it stays at its row's lowest step. JPEG at key pictures only
  is the floor every host has. It tries upward again after a minute under half load, and not again for ten minutes
  if that fails. Each move is an event and a line in the job's context (`picture: x264 at half
  rate (vaapi on renderD129 kept 0.7 of real time)`), and the page shows it under the tile.
- A named `picture.pipeline` or `picture.rate` is held; a service that cannot keep it says so and
  drops pictures, never sound.

### 5.7 The host record (G5)

A read-only op **`host`** (CLI `zeta host`, and so HTTP, MCP and the agent) returns the node's
measured view of its host. This doc gives it two sections; the baseline TODO adds the rest.

```json
{"cpu": {"model": "...", "cores": 6, "threads": 12, "features": ["avx2", "fma"]},
 "av": {"program": "ffmpeg 6.1.1", "probed": "2026-11-28T03:10:00Z",
        "devices": [
          {"device": "/dev/dri/renderD128", "driver": "nvidia", "state": "reserved by the operator"},
          {"device": "/dev/dri/renderD129", "driver": "amdgpu", "state": "free"}],
        "pipelines": [
          {"row": "vaapi", "device": "/dev/dri/renderD129", "ok": true, "output": "fmp4 h264",
           "sources": {"mpeg2video": {"speed": 14.2, "cpu": 0.04}, "h264": {"speed": 11.0, "cpu": 0.05}},
           "running": 3, "full_at": null},
          {"row": "x264", "ok": true, "output": "fmp4 h264",
           "sources": {"h264": {"speed": 3.1, "cpu": 0.8}}, "running": 0, "full_at": null},
          {"row": "qsv", "ok": false, "reason": "no device of this class"},
          {"row": "jpeg", "ok": true, "output": "jpeg", "running": 0}],
        "order": ["vaapi", "x264", "vp9", "jpeg"]}}
```

The figures above are placeholders, not measurements. `host` with `probe: true` runs the trials
again. The record names devices by path and driver as the system gives them; it holds nothing
about the network or the station.

### 5.8 The page

- **Sound from the tile.** The large tile has a sound button that plays the watched service's
  own audio stream on this page, as Listen does for a demodulator job, without the mix. Choosing
  another tile while it is on moves the sound to that service *(my call)*. The builder finds
  why Listen is not offered for a `service` job today and makes the job row's ▶ work for it
  too. The mix stays the way to hear several at once and to feed a transcriber.
- A tile per running service in the Video tab, the chosen one large, the rest in the strip, each
  a muted `<video>` (or the canvas, for a `jpeg` stream). Under each: the pipeline and step when
  it is not the first choice at full rate, and the reason a picture is missing.
- A line in the Jobs pane's host area, or a hover box on the tab *(the operator's ruling that a
  view earns a tab or a hover box applies; a hover box is proposed)*, with the `av` record in
  words: `pictures: vaapi on the AMD card (3 running), then x264; the NVIDIA card is reserved`.

### 5.9 WebCodecs where the page is secure, and HTTPS to make it so

- **The player is chosen by the page, per tile:** WebCodecs when the browser offers it (a secure
  context) and says it can decode the stream's codec; Media Source otherwise; the reason in words
  when neither can. A view setting `video_player` (`auto`, `mse`, `webcodecs`) pins it, for
  comparing the two and for a browser that claims more than it does.
- **The same fragments feed both.** A fragment holds one picture (5.3), so the page reads the
  decoder's configuration from the initialisation segment and each picture's bytes, time and key
  flag from its fragment, with a small reader of its own (no library). The WebCodecs player
  draws on the tile's canvas when the job's sounding media time reaches the picture's (5.1), and
  on a decode error or a `lagged` message resets and waits for the next key fragment.
- **HTTPS.** `serve --tls-cert <file> --tls-key <file>` serves the page, the API and the sockets
  over TLS; `--tls-self-signed` makes a key and certificate in the state directory on first use,
  for the names and addresses the node listens on, and prints its fingerprint. The page already
  picks `wss:` on an `https:` page (`api.js`). Plain HTTP stays the default, and everything in
  this doc but the WebCodecs player works on it. `--node` clients and `zeta-source-node` take
  `https://` URLs, and for a self-made certificate a fingerprint to trust *(my call; the
  alternative is a "do not verify" switch, which is refused)*.
- The `host` record's `av` section does not say which player a page chose; the tile does, in its
  status line, with the pipeline.

## 6. Testing

- **Stand-in rows.** The tests' `ffmpeg` rows are CPU ones, and the UI suite's row writes VP9 in
  fragmented MP4, which Playwright's Chromium plays. Whether a row writes H.264 or VP9 is data, so
  the page path under test is the real one.
- **The trial** against a stand-in program that lists an encoder and fails to open it, opens and
  runs slow, and runs well: the record's words for each, the order, a reserved device never
  opened (the stand-in logs every open).
- **Timing.** The parent's flash-and-beep fixture through the node to the page: skew within 5.1's
  bound; a burst of pictures delivered at once is shown at even intervals.
- **Sound alone.** The picture program stalled by the stand-in: no gap counted by `audio.js`,
  and the mix's `dropped_ms` for the job stays zero.
- **The pacer.** Sound and pictures written by the stand-in in bursts of a second leave the
  stage evenly; a stall longer than the pacer holds makes one counted gap.
- **The socket.** A late client starts at a key fragment with the initialisation segment; a
  stalled client is skipped to a key fragment and told.
- **Following.** A row made slow steps down, then moves to the next row, then returns; a start
  that fails on a "full" device takes the next row and the count is kept.
- **Both players.** The UI suite reaches its nodes on `localhost`, which browsers treat as
  secure, so the tile scenarios run once per player through `video_player`. One scenario serves
  a node with `--tls-self-signed` and loads the page over `https:`.
- CI has no `ffmpeg` and gets none (the operator's ruling). These tests print why they skipped
  there, as the UI suite does, and are a local gate before landing.

## 7. Acceptance checks (the operator's, on the page of a deployed node)

1. `zeta host` on the field host shows the NVIDIA card reserved and never opened, the AMD card
   free with a passing `vaapi` row, and the CPU rows.
2. With the node's account kept out of group `render`, the same record says so in words and the
   services run on `x264`.
3. One HD service for ten minutes, heard from its tile's sound button and then through the
   mix: the picture moves evenly, lips and sound agree by eye, and the
   page's audio line counts no gaps and the mix's `dropped_ms` for the service stays zero, on a
   multiplex that reports no dropped packets.
4. Eight services at once for thirty minutes on the AMD card, either all of one multiplex or
   four from each of two multiplexes on different frequencies (the operator's ruling; two
   multiplexes are two receivers, on two radios or under one capture wide enough for both): all
   move evenly, the node's CPU for pictures is under one core in total, and the NVIDIA card's
   memory and its other work are untouched.
5. A ninth, tenth and further service, until one steps down: the tile says which and why, sound
   stays whole, and `host` shows where the device filled.
6. A page on a second machine over the network plays the same tiles: by Media Source over
   plain HTTP, and by WebCodecs once the node is served over HTTPS, the tile saying which.
7. A weak multiplex (packets flagged every second): the picture breaks up and recovers; it does
   not stop.

## 8. What changes outside the node

- **The field host, a group:** the node's account joins group `render` (the operator's act; it
  needs root: `usermod -aG render <account>`, then the node restarted). The account that builds
  and runs the gates needs the same to try the card. Nothing else: `video` is not needed for a
  render node.
- **The field host, packages:** none. Mesa's VAAPI driver for the AMD card (`mesa-va-drivers`),
  `libva2`, `libva-drm2` and NVIDIA's encode library are installed (checked 2026-11-28).
  `vainfo` is not installed and is only a convenience for looking by hand; the trial does not
  use it. On another host the trial's record names the missing driver in words.
- **The field host, the unit:** `--av-reserve nvidia`, and `--tls-self-signed` when WebCodecs is
  wanted from another machine.
- `RECIPES.md` gains "Pictures: which card, and why not" from the record's words.
- `AGENTS.md` is regenerated for the `host` op and `picture.pipeline`.

## 9. Parts, sizes and order

| Part | What | Size |
| --- | --- | --- |
| A | Time: timestamps through the decoder, the pacer, spans, the page following the sound (5.1) | M |
| B | Sound in its own process (5.2) | S |
| C | `handlers/ffmpeg.json`, rows and the operator's override, today's JPEG as the one row (5.4) | S |
| D | `fmp4`, `part` and the kept `init` frame on the bus; the socket; the thumbnail stream; the page's Media Source tile; the `x264` and `vp9` rows (5.3) | L |
| J | The tile's sound button and Listen for a service job (5.8) | S |
| E | The trial, reserved and busy devices, the `vaapi`, `nvenc` and `qsv` rows, the cache (5.5) | M |
| F | The `host` op and its line on the page (5.7, 5.8) | S |
| G | Placing and following (5.6; the parent's part F) | M |
| H | HTTPS: the two switches, the self-made certificate, node-to-node trust (5.9) | M |
| I | The WebCodecs player, the fragment reader and `video_player` (5.9) | M |

A, B and J come first and can be judged alone on the field host: if the stutter is gone for one
service, the rest is about how many. E needs the field host's `render` group change to be judged
on a card. H and I come last and are independent of E to G; I is judged on `localhost` without H.

## 10. Left to the builder

- The framing between `ffmpeg` and the stage is settled in the plan: fragmented MP4 for every
  picture row, JPEG included, and fragmented MOV for sound, with the input's timestamps kept
  (checked on `ffmpeg` 6.1 on 2026-11-28).
- The exact encoder arguments of each row, found by trial on the cards at hand; the NVIDIA row is
  written from documentation and stays unproven until a free NVIDIA card is at hand, and says so
  in its row.
- How a device's free memory is read per driver, and what to record when it cannot be.
- The smoothing of the pacer's offset and the playback-rate nudge.
- Encoder delay, to be driven out by trial: the MP4 writer holds a fragment until the next
  picture arrives (so the delay is nearer two pictures than one), and `libvpx` buffers about a
  second unless told `lag-in-frames 0`.
- Whether trials at node start wait for the node's jobs to resume first.

## 11. Operator decisions

Ruled by the operator on 2026-11-28:

1. **The target** is eight services at once: all of one multiplex, or four from each of two
   frequencies (acceptance check 4).
2. **One size per service** (left to the writer): a service has one picture, at its
   `picture.width` (640 by default); the large tile is the same stream scaled by the browser.
   A second, sharper size for the watched service is a fallback to add later, as another output
   of the same row; the `part` and stream design of 5.3 leaves room for it.
3. **Which devices may be used is the operator's local policy.** The switches of 5.5
   (`--av-reserve`, `--av-busy-ok`, `--av-prefer`) are that policy; the defaults stay cautious
   (a busy card is not used).
4. **The `host` op is built now,** with only `cpu` and `av`; the baseline's own spec adds its
   sections to it later.
5. **No `ffmpeg` on the CI runner.**
6. **Copying the broadcast's H.264 through** (approach C) is to be decided later. Nothing in this
   doc depends on it.
7. **HTTPS by a self-made certificate** with a fingerprint.

Nothing is left open.
