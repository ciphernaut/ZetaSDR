# Handler files

A handler file adds an external program to each decoder mode it lists, beside the mode
row's own decoder. The node embeds the `*.json` files here and reads the operator's from
`--handlers-dir` (default `$XDG_CONFIG_HOME/zetasdr/handlers`, else
`~/.config/zetasdr/handlers`); an operator file replaces the embedded one of its `id`.

- `id`: the handler's id, `^[a-z0-9][a-z0-9_-]*$`; never `builtin` or `none` (reserved),
  nor a mode's own program.
- `name`: its name for people; `programs`, `install`: as a program row's
  [`decoder`](../modes/adsb_decode.json) has them.
- `version` (optional, as a program row's `decoder.version`): the least version the program
  must report, `{"args": ["--version"], "match": "^onair-rx (\\d+(?:\\.\\d+)*)", "min":
  "0.5.0"}`. `match` is a regular expression with exactly one group, the version; `min` is
  dotted numbers. Either wrong breaks the file at load. With the block, the probe runs the
  program found once with `args` (no shell, no input, a 2 s timeout, at most 4096 bytes of
  its stdout and of its stderr read) and takes the group of the first match, in stdout then
  stderr. Versions compare number by number (`0.10.0` is over `0.4.0`, `0.4` is `0.4.0`), and
  what follows the numbers is ignored (`0.4.0-rc1` reads `0.4.0`). Lower than `min`, every
  handler of the file is `unavailable`: `<program> <version> is older than <min> (<hint>;
  <url>)`. No version read (no answer within the timeout, a non-zero exit, nothing
  matched): `unavailable`, `<program>: its version could not be read (<what happened>)`.
  The startup line names the version read (`found <path> (handler <id>, version <v>)`), and
  `zeta modes check` prints that line and skips a refused handler with its reason. Without
  the block nothing is run: the program is only looked up. A probe is carried over a modes
  reload while the program found has the same path, size and modified time, so a newer one
  installed is probed again at the next reload. No operation asks for a reload (an accepted
  or retracted signature brings one), so after installing a program restart the node.
- `modes`: by mode id, a program block as a program row's (`args`, `input`, `output`,
  optional `packets` and `demod`), whose `output.fields` maps the row's subject key, and
  `extra`: fields the handler adds that the row's event schema lacks, and
  `const`: row event fields given a constant value (a string, number, boolean or null the
  schema's `type` accepts) on every event, after the field map (`{"crc_ok": true}`); not a
  key the event envelope sets (`protocol`, `handler`, `summary`, `t_ns`, `position`,
  `access`), the subject key, nor a field the program also gives.

An entry's `args` take the placeholders of a program row's (`$port`, `$packet_port`,
`$rate_hz`, `$center_hz`, `$center_khz`, `$fifo`) and `$bandwidth_hz`: the job's band width in
Hz, a whole number (a retune to a new width relaunches the program with the new one).

A row may have no decoder of its own (`"decoder": null`): only a handler file's entry runs
it. Such a row is listed `ready` while one of its entries is ready and `unavailable`
otherwise, with the reason `no decoder of its own, and no handler for it is ready`, then
`; <id>: <reason>` for each entry (the missing program, say); its `decoder_kind` is `null`
and its `handlers` are its entries only. A job of it always records its handler, the
policy's pick when the start names none. Its entry's `output.fields`, when it maps the
program's line, names every field of the row's event schema but the envelope's
(`protocol`, `summary`, `t_ns`, `position`) that no `const` or row `derive` fills, since
nothing else does (`output.fields: <name> is not mapped, and the row has no decoder of its
own to fill it`). The row takes no `identify.quick`, and its `test` is a fixture, which
`zeta modes check <id>` runs through the handler the policy picks (`<id>@<handler>: ok`;
with none ready, `<id>: skipped: no decoder of its own and no handler ready`).

A handler job outputs events, and packets when its entry has `packets`; never audio or
pictures. Where the row says on each event whether speech is produced, the entry gives
that as a `const` (OnAir's DMR and P25: `{"audio": false}`); a transcriber attached to a
handler job is refused (`job <id> has no audio stream`).

The embedded `onair.json` runs OnAir's receivers through `onair-rx` 0.5.0, a program the
operator installs, and names 0.5.0 as its least version (DVB-T's entry passes `--width` and
`--ts-port`, which 0.5.0 added; the file's floor follows the newest flag any entry passes): an
older one is `unavailable` (`onair-rx 0.4.0 is older than 0.5.0 (...)`), and so is one that does not know `--version`. An entry has no notes field, so what OnAir gives for each mode, how it
differs from the row's own decoder and what it was measured to cost are in
[Run a second decoder beside a job](../docs/how-to/run-a-second-decoder.md); the eleven rows only OnAir decodes, with
no row decoder behind them, are in
[Decode the modes only OnAir runs](../docs/how-to/decode-modes-only-onair-runs.md).

The operator's node-wide handler ranking does not prefer a handler whose `outputs` lack a
kind the mode's own decoder gives (events but no audio, on a voice mode): that handler is
ordered as if the ranking did not name it, so one entry cannot take speech away from every
voice job. Rank it for the mode, or name it when starting a job, to run it; nothing is
excluded, and it runs when it is the best one ready.

A broken file, or an entry naming no mode or failing validation, is reported at startup
and never stops the node.

## The decoder's file (`"kind": "av"`)

`ffmpeg.json` is not a handler file: its `"kind": "av"` marks it as the file of the `av_decode`
stage, which decodes a DVB-T service's picture and sound (`job_attach` with `kind: service`). A
file with that `kind` is read as one, and any other as a handler file, from the embedded files
and from `--handlers-dir` alike.

- `id`, `name`: as a handler file's; `kind`: `"av"`.
- `programs`: names tried on `PATH` in order (or an absolute path), the first found used;
  `ZETA_HANDLER_FFMPEG` overrides it as for a handler.
- `sound`: the sound program's arguments after its track is chosen, ending in its output, which
  names `$sound_address` (the loopback `host:port` the stage reads it from, new at each start).
- `thumb`: the thumbnail output's arguments, naming `$thumb_address` (the loopback
  `host:port` the stage reads it from). They follow the row's `picture` as a second output of
  the picture program, so they start with their own `-map`; the output is multipart JPEG
  (`-f mpjpeg`), published unpaced on the job's video stream whose role is `thumb`. The
  embedded one cuts the rate to two a second first, then scales to 120 wide, with no
  deinterlacing: at that size the fields average out, and a deinterlacer before the cut would
  run on every full-size picture.
- `pipelines`: the **picture pipelines**, one row each:
  - `name`: `^[a-z0-9][a-z0-9_-]*$`, unique in the file; a service's `picture.pipeline` names
    it, and `jpeg` is what one naming none runs;
  - `device`: what it opens, `none` (the CPU), `drm_render` (a `/dev/dri/renderD*` node) or
    `nvidia`;
  - `needs`: the program's `hwaccels`, `encoders` and `filters` it uses, each a list;
  - `output`: `"jpeg"` (whole JPEG pictures in MP4 fragments, published one by one), or
    `{"fmp4": "<codec>"}` (compressed video, published as an init and then one fragment
    per picture, so the row asks for one fragment per picture, `frag_every_frame`, no
    reordered pictures and a key picture every `$key_interval`); the row named `jpeg` gives
    `jpeg`, the pictures every host can make, and an operator's `jpeg` row of another output
    breaks its file;
  - `input`: by the source's codec (`h264`, `mpeg2video`, as the multiplex's service list names
    it), the arguments placed before the transport's `-i`; `"*"` for any codec not named;
  - `picture`: the arguments after it: the stream, filters, encoder and output;
  - `thumb` (optional): the row's own thumbnail output, in place of the file's, for a row
    whose decoded pictures stay on a card (the file's CPU filters cannot take them; the
    `vaapi` row scales its thumbnails on the card and brings them down with `hwdownload`);
  - `proven`: `false` for a row written from the program's documentation and not yet run;
  - `notes` (optional): why its arguments are as they are.

Every program starts with `-nostdin -hide_banner -loglevel warning -threads 1` and reads the
transport from its stdin with `-copyts -f mpegts -analyzeduration <probe> -i pipe:0`: a row's
`input` goes between the two, its `picture` after them. The sound's track is chosen with
`-map 0:i:<pid>` before the file's `sound`. The probe is short, so a program starts as soon as
it can: a fifth of a second for the picture's program (what a CPU decode of an H.264 or
MPEG-2 picture needs to start cleanly from the middle of a stream) and a tenth for the
sound's, which is given only the sound's track of the service (the stage leaves the other
streams' packets out) so that its probe reads the sound alone: it starts within a fraction of
a second however far the picture leads the sound, and a sound that begins after the picture
is still found. A second's probe was a second of delay at every start, and the stage kept it
for as long as the service played. The sound program's log says once at its start that it
could not find the picture's parameters: that is the picture it is not given.

Keep `-avoid_negative_ts disabled` and `frag_discont` on an output: with them each
fragment's time is the broadcast's, the clock the stage paces pictures and sound by. With
`empty_moov` no edit list can be meaningful, so `-use_editlist 0` writes the same bytes
without ffmpeg's warning about it.

A row's arguments take these placeholders:

- `$device`: the device the row opens (only in a row whose `device` is not `none`);
- `$width`: the picture's width in pixels;
- `$select`: empty, or `,select=not(mod(n\,2))` at the half rate (inside a filter, never an
  argument of its own, which would be empty);
- `$skip`: no argument, or `-skip_frame nokey` at key pictures only (a whole argument, in
  `input`);
- `$bitrate`: 1250 bits a second for each pixel of width (800000 at 640);
- `$key_interval`: a key picture each second in the pictures the encoder is given: `25` at
  the full rate, `13` at half, `1` at key pictures only.

Any other `$name` in a row (`$Width` and `$rate2` included: a name is letters, digits and `_`,
and only these lower-case ones are placeholders) breaks the file at load, naming the row and
the placeholder; so does one of `sound`'s or `thumb`'s other than its own address.

The embedded rows are `jpeg`, `x264` (H.264 by `libx264`) and `vp9` (by `libvpx-vp9`) on
the CPU, `vaapi` (decode, deinterlace, scale and H.264 encode on a render node's card: AMD and
Intel alike), and `nvenc` and `qsv` (unproven: written from FFmpeg's documentation; their
`notes` say what to check).

### The trial and the order

At start, `zeta serve` tries each row on each device of its class that the node may open, in
the background, one run at a time under `nice`, and places a service whose picture names no
row on the first row in the **order** that passed (until the trials finish, on `jpeg`). A
device is a `/dev/dri/renderD*` node; its class is `nvidia` for the `nvidia` driver and
`drm_render` for any other. A trial checks the row's `needs` against the program's listings,
runs one picture through it on the device (a refusal is recorded in words, with the device's
group), then generated interlaced sources (1920 by 1080 and 720 by 576, H.264 and MPEG-2, half
a second to warm up and three seconds measured, made once by the program in the state
directory's `av-trial/`) through its real arguments, thumbnails included, at 640 wide; and
checks the output: an init naming the row's codec and a key picture among the first 26. A
run has 20 s; a program that takes longer is killed and recorded so. A row passes when it
runs faster than 1.5 times real time on a 1920 by 1080 source. The order is `--av-prefer`'s
rows, then the rest by the CPU each took per service on the larger H.264 source, least first.
The record is kept in the state directory's `av-trial.json` and used again while the
program, the rows, the devices and the policy are the same.

- `--av-reserve <device>` (repeatable: a render node's path, a PCI address or a driver name
  such as `nvidia`) names devices the node never opens, not even to try or to read their
  memory; they are recorded `reserved by the operator`. A device row whose arguments for a
  source cannot name its device (no `$device` in the input for that codec, else `"*"`, nor in
  `picture` or `thumb`; as `nvenc`) lets its program pick one, and a program's pick follows
  neither the class nor what the node has found (VAAPI with no device opens the first render
  node, whatever its driver). So while any `--av-reserve` is given, matching a device or not,
  such a row is neither tried nor run, and a service naming it fails at start: `row nvenc
  cannot name its device (no $device in the arguments it runs), and the operator has
  reserved nvidia (/dev/dri/renderD128)`. In a trial a row is judged on every input it has.
  And as a last check, whatever the row says, a device row's program is not started while
  anything is reserved unless its arguments name the device it was placed on and no other
  path under `/dev/` (but `/dev/null`, `/dev/zero`, `/dev/stdin`, `/dev/stdout`,
  `/dev/stderr` and `/dev/fd/<n>`, which open no device). A path under `/dev/` is any text
  from `/dev/` on, unless a letter, a digit, `_` or `-` comes just before it (so
  `/home/dev/x` is not one, and `//dev/...`, `/./dev/...` and `x+/dev/...` are). The paths
  are compared whole, as they are written: a longer path, or another spelling under `/dev/`
  of the same node, is another device.
- An `--av-reserve` entry that matches no device found (a misspelt driver, say) is said at
  start on stderr and in the record's `notes`, with the devices found; it still holds back
  the rows that cannot name their device.
- A device the node's account can never open is tried again at every start (some seconds to
  tens of seconds of low-priority work) until the operator reserves it.
- **What the node can police.** It judges what a row declares (its `device` class) and the
  arguments it can see. A row of device `none` (or the file's `sound` and `thumb`) is refused
  at load when its arguments hold any of these, since it must declare its device class for
  reservations to apply to it:
  - a device option: `-hwaccel` (and `-hwaccel_device`, `-hwaccel_output_format`,
    `-hwaccel_flags`), `-init_hw_device`, `-filter_hw_device`, `-vaapi_device`, `-qsv_device`.
    `-hwaccel none` is taken, since it asks for no device; `-hwaccel auto` is not;
  - a device codec, by the end of its name: `_vaapi`, `_nvenc`, `_cuvid` (NVIDIA's decoders,
    which open a card with no device option at all), `_qsv`, `_amf`, `_v4l2m2m`, `_omx`,
    `_mmal`, `_rkmpp`, `_videotoolbox`, `_mediacodec`, `_mf`;
  - a device filter or input: a name with `_vaapi`, `_qsv`, `_cuda`, `_npp`, `_vulkan`,
    `_opencl` or `_vdpau`, and `libplacebo`, `hwupload`, `hwmap`, `hwdownload`, `kmsgrab`,
    `ddagrab`.

  A row that opens a device through arguments this list does not know is the operator's own
  doing. What the node does not see or stop:
  - The list matches its text anywhere in an argument. So a file name, a `drawtext` string
    or a `-metadata` value that holds one of the listed texts also makes a row of device
    `none` fail to load.
  - A device-class row is checked for the device path it names, not for other hardware
    families in its arguments. A `drm_render` row that also uses an NVIDIA family (`_nvenc`,
    `_cuvid`, `hwupload_cuda`, `-init_hw_device cuda`) can open that card, and the node does
    not stop it. Such a row is the operator's own doing.
  - Relative paths, and links to a device from outside `/dev/` (including
    `/proc/self/root/dev/...`), are not seen by the node.
- **A device lost under a service.** A device row's program whose last words say its device
  was lost or reset (`context is lost`, `VRAM is lost`, `device lost`, `Failed to end picture
  encode`, or the word `ring` and then `timeout` on one of its last stderr lines, without
  case) loses that device until the next trial: every row's record on it shows not `ok`,
  with the words, and no row is placed there, while the picture moves at once to the next
  row off it. Nothing starts on a lost device again before that trial, whichever service
  lost it: another service's picture there that exits (in any words) moves at once too, and
  a named row (`picture.pipeline`), even one attached while the device is lost (its sound
  starts alone), waits, its context saying `picture: <row> waits for
  <device> (lost: <words>; a new trial clears it)` (event `"state": "waiting"`), and starts
  again by itself once a trial has cleared it. The next trial tries them all again on its
  own clean sources. The words are read once the program's stderr has been read to its end
  (or for half a second from its exit, whatever else holds stderr open), so a program that
  says them and aborts at once is not missed. The list is kept short on purpose: a program
  that dies in other words is started again on the same device, unless it is lost.
- A device with less than a tenth of its memory free (where its driver says: `amdgpu`'s
  sysfs figures, `nvidia-smi` for an NVIDIA card, but not while any NVIDIA card is reserved,
  since it attaches every one) is `busy`, and its rows are left out of the order unless
  `--av-busy-ok`.
- `--av-prefer <row>[,<row>]` puts those rows first.
- `--av-no-trial`, for tests and constrained hosts, runs no trial: the order is `--av-prefer`
  then `jpeg`, untried.

A record holding a failure that may clear (a listing that failed, a run killed at its
deadline, a source not made, a device the node's account may not open) is not kept: the next
start tries again. The key also holds the node's account and its groups, so joining a
device's group is enough for the next start to try it again.

A service is placed on a device only for a source codec the trial measured passing there.
A service's `picture.pipeline` names one row and holds it, tried or not; a named device row
whose devices are all reserved (or, for a row that cannot name its device, any of its class)
fails at start saying so, and opens nothing.

A picture program that exits while its service runs never ends the service or touches its
sound: only the sound's program exiting fails the job. Each exit is in the job's context as
`pipeline_failed` (`row`, `device`, `reason`: the program's words) and on its event stream as
`{"type": "picture", "row", "device", "state": "failed", "why"}` (each start is `"state":
"started"`), and the context's `picture` says what follows:
- the same row starts again after 1 s, then 2 s, then 4 s; a run that lasts 30 s starts the
  count again;
- a placed picture moves to the next row in the order (excluding those it left) when its
  third restart dies too, at once when its device fails it within two seconds of its start
  (with other services running there the device is full at their count, until the next
  trial, and no `pipeline_failed` is noted), and at once when its device was lost (above);
- when `jpeg` itself dies through its three restarts, the picture is given up
  (`picture: none (jpeg exited: ...)`, `"state": "none"`) and the sound plays on;
- a named row (`picture.pipeline`) is never moved: it starts again every 4 s for as long as
  the service runs, and the context says so;
- a picture that will not start (its program cannot be run, or the last check refuses it),
  after a clock step's restart of both programs too, is handled the same way, as a run of
  no length; the sound is started again and plays on.

Each start is a fresh init, then pictures from a key one, on the same streams.

An operator's `av` file in `--handlers-dir` needs `id`, `name`, `kind` and `pipelines`. Its
rows replace the rows of the same name and are added after the others; `programs`, `sound` and
`thumb`, where it gives them, replace the embedded file's. A file that does not load is listed
broken with its reason at startup and changes nothing: the embedded rows still serve.
