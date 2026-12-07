# Intercept's coverage: more handlers, more modes

Design spec, 2026-12-07. Nothing here is built. It follows a comparison of this node with
[iNTERCEPT](https://github.com/smittix/intercept) (Apache-2.0, read at its commit `d1a655e4`), a
Python web front end that shells out to existing decoders. Today the node uses one file of it, the
signal catalogue (`crates/zeta-dsp/data/signals.json`).

## The operator's rulings, 2026-12-07

1. **Goal: breadth.** Cover as many of intercept's signal types as possible. A row that gives
   events only is fine at first; depth comes later.
2. **Alternative handlers for four in-crate modes:** multimon-ng for POCSAG, acarsdec for ACARS,
   AIS-catcher for AIS, direwolf for APRS.
3. **New modes, all four groups:** ISM sensors and remotes (rtl_433, rtlamr); marine and HF text
   (DSC, Morse); pictures (NOAA APT, Meteor LRPT, SSTV, WeFax); LoRa mesh and drone Remote ID.
4. **Programs that only take a radio get a generic bridge in the node** (the node serves a job's
   band as rtl_tcp, and can poll a program's status port). No wrapper repo per awkward program.
5. **DSC, Morse, SSTV and WeFax run intercept's own Python decoders through a wrapper program.**
   Their rows have no decoder of their own; an in-crate decoder can take a row later.
6. **Pictures are stored files, served by id** and listed on the page.
7. **Rows that decode other people's traffic are treated as pagers are:** `access: restricted`.
   Nothing is left out.
8. **Mesh is decoded off the air by SDR,** not read from a mesh device as intercept does.

Rulings 4 to 8 were each picked from named choices; the Approaches section gives the others.

## Intent

An operator who knows intercept should find the same signal types here, each as a mode row that
any transport can start, with the node's leases, subjects, map and captures around it. The work is
mostly data (rows and handler files) once seven small mechanisms exist. Each mechanism is general:
it is specified for the class of program that needs it, never for one decoder.

## What the reading found

**The node**

- A program block (`zeta-core/src/modes/row.rs`, `ProgramBlock`) takes `iq` or `audio` input, on
  `stdin` or a `fifo`, and gives text lines on `stdout` or `tcp`. Nothing serves IQ over a socket.
- Audio input needs a `demod`, and the only kind is `nbfm`. TODO.md already asks for an SSB one.
- The parsers are `json_lines`, `sbs`, `nmea`, `kiss`, `text` and `multimon`, and all read text
  lines. So multimon-ng and AIS-catcher output is already understood. direwolf's is not: `kiss`
  reads lines of hex, and direwolf's KISS port is binary.
- Four of intercept's backends are already a row's own decoder: multimon-ng (`flex_decode`),
  dump1090 (`adsb_decode`), dumpvdl2 (`vdl2_decode`) and the rs1729 sonde decoders.
- IQ is converted to `cu8` with no gain, so a weak signal reaches a program as a few counts. The
  ISM draft (`2026-11-04-ism-remotes-design.md`) proposed an `input.gain` for this.
- A handler job outputs events, packets and (DVB-T) a transport stream, never pictures.
  `video_decode` and the DVB-T service
  put pictures on a live stream and store nothing. TODO.md asks three times for one stored-file
  path, "kept in the state directory, served by id as captures are, listed on the page".
- The nearest analogue is the packet store (`packets.rs`): files under `state_dir/packets/` with
  an index, its own size budget, `packets_list` and `packets_delete`, and
  `GET /captures/<id>.pcapng`, which answers 404 for a restricted file.
- `access: restricted` is copied onto every event and packet record. Two things read it: a
  packet capture of a restricted row is refused, so no such file is written, and the route
  answers 404 for one. The ACLs are a TODO.md feature.
- A row with `"decoder": null` needs a fixture test and takes no `identify.quick`.
- `wifi_decode` and `ble_decode` events carry no vendor elements or advertising data, but their
  packets do (link types 127 and 251). `lorawan_decode` gives the whole PHY payload as hex and
  LoRaTap packets (link type 270).
- A row with `rides` attaches to a running job's IQ through `job_attach`, and a `packets` job
  reads a job's packet stream. No row's decoder reads packets yet, and a row's `test` is IQ only.
- A job start has typed fields per kind and no free values. `params` on a row already means a
  built-in row's defaults. A per-run directory exists for each program stage and is dropped when
  the stage ends. `$port` is a port the program binds and the node connects to.

**Intercept**

- Pagers, sensors, meters, ACARS, VDL2, AIS, APRS and weather satellites are other programs'
  work; intercept builds their command lines. Those lines are the starting point for the rows
  below.
- DSC, Morse, SSTV and WeFax are intercept's own Python, fed 16-bit mono audio from `rtl_fm`:
  - **DSC** already has a stdin program (`python3 -m utils.dsc.decoder`, 48 kHz, JSON lines). Its
    message parser drops the telecommands the decoder gives.
  - **Morse** has `MorseDecoder.process_block(bytes)`; 22050 Hz from a USB demodulator.
  - **SSTV** has `decode_file(wav)` and the pieces it is made of; live mode starts `rtl_fm`
    itself. It decodes Robot 36/72, Martin 1/2, Scottie 1/2/DX and PD 90 to 240, to PNG.
  - **WeFax** only has a method that starts its own radio. IOC 576 or 288, 120 or 60 lines a
    minute, to a grey PNG.
  - Importing any of them runs `utils/__init__.py`, which loads intercept's process, logging and
    dependency helpers. They need numpy, scipy and Pillow.
- Meshtastic and MeshCore talk to a mesh device through the vendor libraries. No SDR is involved.
- Remote ID is read from WiFi beacons with scapy on a monitor-mode adapter, and only the Location
  message is parsed. The BLE parser is never called. The rest of "drone intelligence" labels any
  energy in a band as a drone make.
- rtlamr needs an rtl_tcp server. SatDump can take rtl_tcp too (`--source rtltcp`), reports
  progress on its terminal, and writes pictures and products into a directory.
- The licence file is Apache-2.0 with one sentence that is not in the canonical text. No file has
  a licence header and nothing third-party is vendored in the four decoders.

## Approaches

**Programs that only take a radio.**
- *A generic bridge in the node (picked).* One `input.via` kind serves rtl_tcp to every such
  program, and one status block polls any program's port.
- *A wrapper repo per program,* as `dvbt-rx` is. It keeps quirks out of the node and costs a repo
  each.
- *One shared wrapper repo.* The same, with one install.
- *Defer them.* That drops meters and weakens the satellite rows.

**The four modes with no program.**
- *Wrap intercept's Python (picked).* The fastest route to breadth, and it uses intercept's work
  as intercept ships it.
- *In-crate Rust stages.* No dependency and synthesised tests, but four decoders to write.
- *Other programs where they exist.* multimon-ng reads Morse; nothing headless was found for the
  other three.

**Pictures.**
- *Stored files, served by id (picked).* One path for program pictures, SatDump products and,
  later, the DVB-T gist.
- *Events only.* The event names a path on the node's disk; nothing can be seen.
- *A live picture stream.* Good for a picture that arrives line by line, a poor fit for files a
  program writes. It keeps a slot below.

**Mesh.**
- *Off the air (picked).* A LoRa receiver's frames, then Meshtastic framing in the node.
- *A mesh device as a source.* No radio work, and a source kind that is not a radio.

## The design

Rulings fix the parts above. Everything else in this section is this spec's own call, and the
builder may improve on a call that the code makes awkward.

### Seven mechanisms

**1. Row options.** A program block may declare `options`: named values, each with a default and
either the values allowed or a number range. A job start gives them (`"options": {"lpm": 60}`);
an argument or a block field takes one as `$opt.<name>`. A value the row does not allow is
refused before anything starts. They are kept with the job's start options, so a resumed or
restarted job runs the same way. This serves WeFax's IOC and line rate, rtlamr's message types, a
run's time limit, and the demodulator choice below. The name avoids `params`, which a built-in
row already uses.

**2. More audio demodulators.** `demod.kind` gains `am`, `usb` and `lsb` beside `nbfm`. A block
may give `"kind": "$opt.demod"` with the kinds it allows, so one SSTV row serves FM on 2 m and
SSB on HF. `usb` and `lsb` take the job's centre as the suppressed carrier.

**3. Program files and an output directory.** A block may declare `files`: a name and a text
body, with the placeholders arguments take. Each is written into the job's per-run directory
before the program starts, and `$file.<name>` is its path. `$out_dir` is a directory under it
that the program may write into. direwolf's configuration is the first user.

**4. Input gain, and IQ served as rtl_tcp.**
- `input.gain` is the ISM draft's block, unchanged: `{"agc": {...}}` with a level target and
  attack and release times, or `{"db": N}`. It is applied before the conversion to the program's
  sample format, and the gain in force is recorded in the job's context.
- `input.via: "rtl_tcp"` makes the node listen on a free loopback port (`$iq_port`, a new
  placeholder, since `$port` is one the program binds) and speak the
  rtl_tcp protocol: the 12-byte greeting, then `cu8` IQ of the job's band at `input.rate_hz`.
- The bridge serves one client, on loopback only. It starts before the program and ends with the
  job.
- The lease decides the band, not the client. A client command to set the frequency or the rate
  is compared with the job's; a different value is logged once and ignored. Gain, AGC and bias
  commands are ignored. The row passes the job's centre and rate to the program in its arguments.

**5. A status poll.** A block may declare `status`: `http` on `$status_port`, a path, an
interval, and a field map as `output.fields` has. The node polls it on loopback. The fields go to
the job's context, as a stage's notes do, and a change of a field named in `status.events` makes
one event. SatDump's lock, BER and frame counts are the first user.

**6. Stored files (artefacts).**
- A block may declare `artefacts`: file patterns under `$out_dir`, a settle time and a size cap.
  A matching file that has not changed for the settle time is moved into the store. When the
  program ends, a last sweep takes what remains before the per-run directory is dropped. Symbolic
  links and names outside the patterns are ignored.
- The store mirrors the packet store: `state_dir/artefacts/<id>.<ext>` with an index, its own
  size budget and the burst store's `keep_days`, and a read-only mode for one-shot commands.
- A record holds the id, job, mode, handler, time, centre, the program's file name, the media
  type, the size and the row's `access`. Media types come from a short list by extension: PNG,
  JPEG, JSON and CBOR.
- Each stored file makes one event on the job with `artefact` (the id) and `file` (the
  program's name for it). When the program's own line names the file, the node puts the id on
  that event instead. Both are envelope keys the node sets, so no entry maps them.
- Operations `artefacts_list` and `artefacts_delete`. `GET /artefacts/<id>.<ext>` resolves from
  the store's record, never from a path in the request, and answers 404 for a restricted file, as
  packet files do. A restricted row's artefacts are not stored at all, as its packets are not;
  no row in this spec is both.
- The page lists artefacts in the Explore pane beside the packet captures, with a thumbnail for a
  picture, and the job's pane shows its newest picture. The download uses the bearer and a Blob,
  as packet downloads do.
- A handler's `outputs` gain `artefact`, a job start's `needs` accepts it, and the handler
  ranking's rule about missing output kinds covers it.
- Kept slot: a picture that draws line by line on the page. The wrapper below reports progress as
  events; a later spec can put partial pictures on the live video stream.

**7. Rows that ride a job's packets.** This is the one mechanism no ruling named; the mesh and
Remote ID rulings need it. It extends `rides`, which attaches a row to a running job's IQ.
- `rides.stream` gains `packet`, and `rides.with` then takes mode ids. The row's decoder is
  `{"kind": "packets", "parser": <name>}`: an in-process parser beside the packet parsers in
  `zeta-ext`, which reads the job's packet stream and gives the row's events.
- It is started with `job_attach` on a running job of a listed mode, as a `packets` job is. It
  starts no parent job; a set can start both. It ends with its parent.
- A row's `test` gains a `pcap` fixture kind, so such a row is checked without the parent's
  receiver or a wideband IQ file.
- Remote ID and Meshtastic are the first two.

### Part A: alternative handlers for existing modes

One handler file per program. Each entry maps the row's subject key and schema, and puts what the
program adds in `extra`.

| File | Mode | Input | Output | Notes |
|---|---|---|---|---|
| `multimon.json` | `pocsag_decode` | audio `s16` 22050, `nbfm` | `multimon` | `-a POCSAG512 -a POCSAG1200 -a POCSAG2400 -f alpha` |
| `acarsdec.json` | `acars_decode` | as the oracle test feeds it | `json_lines` | libacars fields in `extra` |
| `ais_catcher.json` | `ais_decode` | IQ on stdin | `nmea` | both channels in one band |
| `direwolf.json` | `aprs_decode` | audio `s16` 22050, `nbfm` | `kiss_frames` on `tcp` | configuration through `files` |

- **acarsdec** has three lineages with different flags (the f00b4r0 fork, v4 and v3). The file's
  `version` block admits the lineage on the field host; a second file can admit another.
- **direwolf** gives binary KISS on a TCP port its configuration names. A new parser,
  `kiss_frames`, reads KISS frames from a socket; the text `kiss` parser stays as it is.
- **AIS-catcher** is built for both AIS channels in one capture, and `ais_decode` is one 25 kHz
  channel. The first try is one channel per job, if AIS-catcher can be told so. Failing that, a
  handler entry gains an optional `band` (a centre and a least width), and a job that does not
  cover it does not offer the handler. That would be an eighth mechanism, so it is taken only if
  the first try fails.
- Each handler is checked like OnAir's: `zeta modes check --handler <id>` against the row's test.
- `docs/how-to/run-a-second-decoder.md` gains what each gives beside the row's own decoder.

### Part B: new modes

| Row | Decoder | Input | Output | Access |
|---|---|---|---|---|
| `ism_decode` | rtl_433, the row's own | IQ `cu8`, `input.gain` | events | restricted |
| `meters_decode` | rtlamr, the row's own | `rtl_tcp` bridge | events | restricted |
| `dsc_decode` | none; `intercept-rx` | audio 48000, `nbfm` | events | restricted |
| `morse_decode` | none; `intercept-rx` | audio 22050, `usb` | events | open |
| `sstv_decode` | none; `intercept-rx` | audio 48000, `$opt.demod` | events, artefacts | open |
| `wefax_decode` | none; `intercept-rx` | audio 22050, `usb` | events, artefacts | open |
| `lrpt_decode` | SatDump, the row's own | IQ on stdin, else `rtl_tcp` | events, artefacts | open |
| `apt_decode` | SatDump, the row's own | the same | events, artefacts | open |
| `remote_id_decode` | `packets`, riding `wifi_decode` or `ble_decode` | packets | events | open |
| `meshtastic_decode` | `packets`, riding a LoRa row | packets | events | restricted |

- **`ism_decode`** is the ISM draft's row: rtl_433 with `-F json -M level`, the subject keyed by
  model and id, bands at 315, 433.92, 868 and 915 MHz. The operator's `-X` flex specs go in a row
  of their own in `--modes-dir`. This spec replaces that draft; its five questions are answered
  under Left to the builder.
- **`meters_decode`** runs `rtlamr -server=127.0.0.1:$port -format=json -centerfreq=$center_hz`
  with `$opt.msgtype`. The meters it reads are a North American system; the row exists for
  breadth and for the bridge's first user.
- **`dsc_decode`** covers VHF channel 70. The event has the MMSIs, the format, category, nature
  of distress, position and telecommands. A position puts the caller on the map.
- **`morse_decode`** gives one event per run of text between long gaps, with the speed, tone and
  SNR. It is not one event per character.
- **`sstv_decode`** and **`wefax_decode`** give a start event, progress events at a low rate, and
  the picture as an artefact. WeFax takes `$opt.ioc` and `$opt.lpm`.
- **`lrpt_decode`** runs SatDump 1.2.2's `meteor_m2-x_lrpt` pipeline (and the 80k one as a
  option) at 137.9 MHz. PNG, `dataset.json` and `product.cbor` are its artefacts; lock and BER
  come through the status poll. The job runs when started and ends on a `timeout_s` option.
- **`apt_decode`** is the `noaa_apt` pipeline. Intercept marks its NOAA entries inactive, so the
  row is proved by a fixture and by `capture_decode` on a recording, not on air.
- **`remote_id_decode`** parses ASTM F3411 message packs from WiFi beacon and NAN vendor elements
  and from BLE advertising data: Basic ID, Location, System and Operator ID. The subject is the
  UAS id; a Location puts it on the map. It is a broadcast meant for the public, so `open`.
- **`meshtastic_decode`** parses the Meshtastic header from a LoRa frame and decodes the payload
  of a channel whose key the node holds: the public default key, and keys the operator lists.
  The node never guesses a key. A frame it cannot read is an event with its header only.
- Each row lists its `catalogue` ids from `signals.json`, a `subject`, and a `test`.

### `intercept-rx` (0.1.0)

A program the operator installs, in a repository of its own set up as `onair-rx` is.

- `intercept-rx --mode dsc|morse|sstv|wefax --rate <hz> [--out-dir <dir>] [mode options]`. It
  reads 16-bit mono audio on stdin and prints one JSON object per line. `--version` prints
  `intercept-rx <version>`, which the handler file's `version` block reads.
- It carries intercept's four decoder modules, copied unchanged at a pinned commit, behind a stub
  `utils` package, so none of intercept's web, database or process code loads. `UPSTREAM.md`
  names the commit and every file copied; `NOTICE` carries intercept's copyright.
- SSTV and WeFax write PNGs into `--out-dir` and name the file on the final line of each picture.
  WeFax is driven through the decoder's line code, since upstream has no file or stdin entry.
- It maps DSC telecommands itself, and the fix is offered upstream.
- Its Python dependencies (numpy, scipy, Pillow) are declared for `uv`, not taken from system
  packages.
- `handlers/intercept.json` in this repository lists the four modes. No intercept code enters the
  node; `docs/reference/licensing.md` and `NOTICE` gain the pointer.

### Order of work

Each step is a plan of its own and lands on its own.

1. Part A, with program files (mechanism 3).
2. Row options and demodulators (1, 2), `intercept-rx` with DSC and Morse.
3. The artefact store and the page (6), then SSTV and WeFax.
4. Input gain and `ism_decode`; the rtl_tcp bridge and `meters_decode` (4).
5. The status poll (5) and the SatDump rows.
6. Rows that ride packets (7) and `remote_id_decode`; then a spike on LoRa frames, and
   `meshtastic_decode` if it passes.

## Non-goals

- Intercept's features that are not radio decoding: WiFi and Bluetooth adapters and their locate
  tools, GPS, space weather, the spy-stations list, TSCM, the ADS-B history database, webhooks.
- Satellite pass prediction, Doppler following and scheduling. They are the SatNOGS gist's first
  layer and get a spec of their own. The WeFax station schedule goes with them.
- A mesh device as a source, MeshCore, HF DSC and NAVTEX.
- multimon-ng as a handler for APRS and Morse. The parser would need two more line forms.
- The ACLs for restricted rows. This spec adds restricted rows and the same 404; the ACL feature
  stays where TODO.md has it.
- Partial pictures on the live stream (the kept slot above).

## Anti-goals

- **Intercept's Python inside the node,** or a row that works only through intercept's web app.
- **A program that owns the radio.** Every program takes the job's band from the node; the lease
  model is not bent for SatDump or rtlamr.
- **A label from energy alone.** Intercept names a drone make from power in a band. A row here
  reports only what a decoder proved.
- **A mechanism for one decoder.** If a block field would serve only one program, it belongs in
  that program's arguments or in a wrapper.
- **Decoding with a key the operator did not give,** beyond the published default one.

## Left to the builder

- Each program's exact arguments for input on a pipe: rtl_433, AIS-catcher, acarsdec and SatDump
  are unchecked here. Intercept's lines (see the reading) and the acarsdec oracle test are the
  starting points.
- SatDump's input: IQ on stdin first, as OpenWebRX+ feeds it; the rtl_tcp bridge if that fails.
  What SatDump prints, and whether its status port answers in 1.2.2.
- Whether AIS-catcher decodes one channel from a 25 kHz band (see Part A).
- The artefact budget's default, the settle time, and the size cap per file.
- Fixtures. A row with no decoder of its own needs a `fixture` test; `synth` is refused for it.
  Make the file with a script where an encoder exists (SSTV, WeFax, DSC, Morse, Remote ID
  frames); keep a fixture over about 1 MB outside the
  repository under `$ZETA_FIXTURES_DIR` with a script that fetches or makes it. A capture of
  somebody's traffic off the air never goes into git.
- The ISM draft's questions: all four bands are in the row; the radio is whichever the job is
  started on; rtl_433 is an operator-installed program like the others; gain is the draft's AGC unless the
  row says otherwise; a page notice for a known device is not in this spec.
- The LoRa spike: whether `onair-rx` can give raw frames for a chosen spreading factor, bandwidth
  and sync word. If not, what a new `onair-rx` mode needs.
- Regenerating `OPERATING.md`, the skill and `docs/reference/modes.md`, and the pinned operation
  counts that two new operations move.

## Risks

- **Restricted content grows before the ACLs exist.** Four new rows carry the marker and only the
  file routes read it.
- **The licence file's odd sentence.** Compare intercept's `LICENSE` with the canonical text
  before the first copy, and record the result in `UPSTREAM.md`.
- **A Python wrapper is heavy.** numpy and scipy at start-up, and CPU per job well above an
  in-crate stage. Measure it as OnAir's cost was measured.
- **`cu8` is eight bits.** A strong and a weak signal in one rtl_tcp band will not both survive.
  `input.gain` helps one of them.
- **SatDump's command line changes in 2.0** (`satdump legacy live`). The row pins 1.2.2 through
  its `version` block.
- **Nothing to receive.** Meters of this kind and NOAA APT are not expected on air at the demo
  station, and DSC and Remote ID depend on traffic. Those rows are accepted on fixtures.
- **The LoRa receiver may not give Meshtastic's frames.** That is why step 6 starts with a spike.
