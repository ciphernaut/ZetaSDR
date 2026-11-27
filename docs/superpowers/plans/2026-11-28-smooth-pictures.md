# Smooth Pictures (Plan 50) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A service of a multiplex plays evenly with its sound, eight at once, with the picture encoded by whichever card or CPU pipeline a trial on the host shows is best and allowed.

**Architecture:** The decoder stage paces sound and pictures out on the node's wall clock from the broadcast's own timestamps, with sound in its own `ffmpeg` process. The picture leaves as fragmented MP4 (one picture per fragment) made by a pipeline row from `handlers/ffmpeg.json`; a trial per row and device ranks the rows, an operator policy reserves devices, and a `host` op returns the record. The page plays fragments by Media Source, or by WebCodecs when it is served over the node's optional HTTPS.

**Tech Stack:** Rust 1.97 (tokio, axum 0.8, serde, schemars), an external `ffmpeg` (6.1 on the field host), VAAPI / NVENC / QSV / libx264 / libvpx-vp9 through it, plain ES modules on the page (Media Source Extensions, WebCodecs), Playwright for the UI suite; new crates `axum-server` (feature `tls-rustls`) and `rcgen`.

**Spec:** `docs/superpowers/specs/2026-11-28-smooth-pictures-design.md`. Parent: `docs/superpowers/specs/2026-11-26-dvb-picture-and-sound-design.md`. Read both.

## Global Constraints

- The repository is public: roles, never host names, addresses or positions ("the field host", "the AMD card"). `bash scripts/public-check.sh` and `bash scripts/check-doc-links.sh` are clean before each commit that touches docs.
- `AGENTS.md` and `skills/zetasdr/SKILL.md` are generated. Regenerate them (`cargo run -q -p zeta -- agents-md > AGENTS.md`, `... --skill > skills/zetasdr/SKILL.md`) in the task that changes an op, a field or a note; never edit them by hand.
- No table of what a make or model of card can do. Capability is what a trial showed on this host.
- A reserved device is never opened, not even for a trial.
- Sound is never stepped down, and a slow picture never makes a gap in sound.
- Every host with an `ffmpeg` gets a picture: the `jpeg` row is always present and is the floor.
- No flag per vendor in the op set.
- CI has no `ffmpeg` and gets none. A test that needs it prints `skipped: ffmpeg is not installed` and passes; such tests are a local gate.
- Timing values, verbatim from the spec: pacer hold 300 ms; pacer over one second drops to the newest key picture; page with no sound shows a picture 400 ms after arrival; flash and beep within 80 ms at the page; key picture every second; no reordered pictures; a socket client more than two seconds behind skips to the next key fragment; Media Source rate nudge within 5 %, seek to the live edge when more than a second out, buffer older than ten seconds removed; trial of three seconds of picture at 640 wide full rate on 1920x1080 and 720x576 interlaced sources at 25 a second; pass at more than 1.5 times real time on the larger source; busy is less than 10 % of device memory free; a picture under real time for three seconds steps down; a step up is tried after a minute under half load and not again for ten minutes after a failure; thumbnails are JPEG, 120 wide, two a second.
- Gates per task: only that task's tests and their neighbours. Crate suites once per part; the workspace suite and the UI suite once in Task 14. Use a private `CARGO_TARGET_DIR` for gate runs. On the field host run the UI suite with `ZETA_UI_SHARDS=3`.
- In this worktree run `cargo fmt -p <crate> -- --check` per crate, not `cargo fmt --all`.
- Poll for asynchronous end states in tests (the suites' `until` helpers); never read once after an operation.
- Commit after each task. End each commit message with the session attribution line in use.

## Review Focus

1. **Broadcast timestamps wrap or jump** (33-bit wrap about every 26.5 hours, a loss of lock, a `gap` mark): the pacer re-sets its offset and playback goes on; it must not hold a frame for hours or release a flood. Pinned in Task 2.
2. **A browser tab that was hidden or throttled** returns with a long Media Source buffer: the tile seeks to the live edge and trims; it must not play minutes late. Pinned in Task 8.
3. **A trial program that hangs** (a driver that never returns): the trial is killed at its deadline, recorded as failed in words, and node start is never blocked. Pinned in Task 9.
4. **An operator's `ffmpeg.json` that is malformed, or a `picture.pipeline` naming no row:** the file is refused with its reason and the built-in rows still serve; the op is refused with the list of rows. Pinned in Tasks 6 and 7.
5. **A service with sound only, or picture only, or a page playing no sound:** the pacer, the socket and both players work with one stream and fall back to the 400 ms arrival clock. Pinned in Tasks 2, 4 and 8.

## File Structure

| File | Responsibility |
| --- | --- |
| `crates/zeta-ext/src/pacer.rs` (new) | Media time to wall-clock release time; resets; counters. Pure logic. |
| `crates/zeta-ext/src/fmp4.rs` (new) | Read ISO fragments from a byte stream: init segment, fragments, decode time, key flag, sample bytes, codec MIME. |
| `crates/zeta-ext/src/av_decode.rs` | The stage: spawns the sound and picture programs, feeds both, paces, publishes. |
| `crates/zeta-ext/src/av_rows.rs` (new) | Turn a row plus a step into `ffmpeg` arguments. |
| `crates/zeta-ext/src/av_trial.rs` (new) | Find devices, apply policy, run trials, cache, order; live `running` and `full_at`. |
| `crates/zeta-ext/src/follow.rs` (new) | Step-down and row-change state machine. Pure logic. |
| `crates/zeta-core/src/modes/av_file.rs` (new) | Schema and loading of `handlers/ffmpeg.json` (kind `av`). |
| `crates/zeta-core/src/host.rs` (new) | `HostRecord`, `AvRecord`, `AvPolicy`, the `HostProbe` hook. |
| `crates/zeta-core/src/stream.rs` | `VideoFormat::Fmp4`, `VideoPart`, the bus's kept `init` frame. |
| `crates/zeta-ws/src/stream.rs` | Ordered delivery of fragments, skip to key on lag. |
| `crates/zeta-ws/src/tls.rs` (new) | Certificate loading, the self-made certificate, the fingerprint. |
| `crates/zeta-ui/web/player.js` (new) | `MsePlayer`, `WebCodecsPlayer`, player choice. |
| `crates/zeta-ui/web/fmp4.js` (new) | The page's reader of one-picture fragments. |
| `crates/zeta-ui/web/video.js`, `audio.js` | The tile, its sound button, the picture clock; "node time now sounding". |
| `handlers/ffmpeg.json` (new) | The sound arguments and the picture pipeline rows. |
| `crates/zeta-ext/tests/fake_ts`, `fake_ts.py`, `fake_ffmpeg`, `fake_ffmpeg.py`, `stall_ffmpeg` (new) | Test stand-ins. |

---

## Part 0: the test rig

### Task 1: A stand-in multiplex and a service in the UI suite

**Files:**
- Create: `crates/zeta-ext/tests/fake_ts` (sh, as `fake_lines` is), `crates/zeta-ext/tests/fake_ts.py`, `crates/zeta-ext/tests/stall_ffmpeg` (sh), `crates/zeta-ext/tests/stall.py`
- Modify: `crates/zeta/tests/ui.rs` (`fake_handlers` near `:959`, the environment near `:1395`), `crates/zeta-ui/tests/e2e/ui.py`
- Test: `crates/zeta-ui/tests/e2e/ui.py`

**Interfaces:**
- Produces: program `fake_ts --ts-port <port> [--burst-ms N] [--flag-every N]`, which prints the `locked` event line the OnAir DVB-T entry prints and serves `modes/fixtures/tv-test.ts` in a loop on loopback at the file's own bit rate, in bursts of `N` ms (default 0: even).
- Produces: `stall_ffmpeg`, set through `ZETA_HANDLER_FFMPEG`, which execs the real `ffmpeg`; when the file named by env `STALL_FILE` exists and its arguments contain `-c:v`, it pipes the real program's stdout through `stall.py`, which holds output for 1.5 s in every 3 s.
- Produces in `ui.py`: `need_ffmpeg() -> bool` (prints `scenario skipped: ffmpeg is not installed` and returns False), `start_multiplex(page, url, secret) -> job_id`, `attach_service(url, secret, multiplex, name="ZETA TEST 1", **picture) -> job_id`, `open_video_pane` (exists).

- [ ] **Step 1: Write the scenario** `scenario_a_service_shows_a_moving_picture` in `ui.py`: `need_ffmpeg()` or return; `start_multiplex`; `attach_service`; `open_video_pane`; `until` `window.zetaVideo.drawn` grows by at least 20 within 5 s.
- [ ] **Step 2: Run it** with `ZETA_UI_ONLY=a_service_shows_a_moving_picture cargo test -p zeta --test ui -- --nocapture`. Expected: FAIL, no handler serves a transport stream in the suite.
- [ ] **Step 3: Write `fake_ts` and its handler file.** In `fake_handlers`, write `ts_fake.json`: a copy of `handlers/onair.json`'s DVB-T entry with `programs: ["fake_ts"]`, its `transport` block kept, and its arguments reduced to `--ts-port $ts_port`. Add `ZETA_HANDLER_FAKE_TS` to the nodes' environment. Add the three `ui.py` helpers.
- [ ] **Step 4: Run the scenario.** Expected: PASS (or the skip line on a host without `ffmpeg`).
- [ ] **Step 5: Write `stall_ffmpeg` and `stall.py`**, and check by hand that `STALL_FILE` unset gives identical output to the real program on `modes/fixtures/tv-test.ts`.
- [ ] **Step 6: Commit** `Tests: a stand-in multiplex, a service scenario and a stalling ffmpeg wrapper`.

---

## Part A: time

### Task 2: The pacer and timestamps through the decoder

**Files:**
- Create: `crates/zeta-ext/src/pacer.rs`, `crates/zeta-ext/src/fmp4.rs`
- Modify: `crates/zeta-ext/src/lib.rs` (`mod pacer; mod fmp4;`), `crates/zeta-ext/src/av_decode.rs`, `crates/zeta-ext/src/av_probe.rs` (required lists)
- Test: unit tests in both new files; `crates/zeta-ext/tests/dvb_service.rs`

**Interfaces:**
- Produces:

```rust
// pacer.rs
pub const HOLD: Duration = Duration::from_millis(300);
pub const OVERFULL: Duration = Duration::from_secs(1);
pub enum Due { At(u64), Reset(u64) }          // wall ns to release at; Reset = the offset was re-set first
pub struct Pacer { /* private */ }
impl Pacer {
    pub fn new(hold: Duration) -> Self;
    /// `media_ns` is the item's own time; `now_ns` the wall clock. Never returns a time more
    /// than `hold + OVERFULL` after `now_ns`.
    pub fn due(&mut self, media_ns: u64, now_ns: u64) -> Due;
    pub fn jump(&mut self);                    // a `gap` mark or loss of lock: re-set at the next item
    pub fn counters(&self) -> (u64, u64);      // (resets, dry)
}
pub type SharedPacer = Arc<Mutex<Pacer>>;      // one per service, shared by sound and picture

// fmp4.rs
pub struct Fragment { pub decode_ns: u64, pub duration_ns: u64, pub key: bool, pub bytes: Vec<u8>, pub sample: Range<usize> }
pub enum Segment { Init(Vec<u8>), Media(Fragment) }
pub async fn next_segment<R: AsyncRead + Unpin>(r: &mut R, timescale: &mut u32) -> io::Result<Option<Segment>>;
pub fn mime(init: &[u8]) -> Option<String>;    // `video/mp4; codecs="avc1.64001f"`, `vp09.00.30.08`, None for mjpeg/pcm
```

- `Init` is `ftyp` + `moov`; `Media` is one `moof` + `mdat`, `bytes` the whole pair, `sample` the range of the first sample's data inside `bytes`, `key` from the sample flags, `decode_ns` from `tfdt` over the `mdhd` timescale. A box over 16 MiB is an `InvalidData` error.

- [ ] **Step 1: Write the pacer's tests** in `pacer.rs`:
  - `the_first_item_is_held_for_the_hold`: `due(0, 1_000) == At(1_000 + 300 ms)`.
  - `a_burst_is_released_at_media_intervals`: five items 40 ms apart given at one `now` come back 40 ms apart.
  - `a_timestamp_wrap_resets_and_does_not_stall`: after items near `2^33 / 90_000 s`, an item at 0 returns `Reset` with a time within `HOLD` of `now`, and `counters().0 == 1`.
  - `a_dry_pacer_resets_once`: an item whose due time is already 500 ms past returns `Reset`; the next item 40 ms later returns `At`, 40 ms after it; `counters().1 == 1`.
  - `an_overfull_pacer_resets`: an item due more than `HOLD + OVERFULL` ahead returns `Reset`.
  - `jump_resets_at_the_next_item`.
- [ ] **Step 2: Run** `cargo test -p zeta-ext --lib pacer`. Expected: FAIL to compile.
- [ ] **Step 3: Implement `Pacer`.** One `offset_ns: Option<i128>`; an item is a reset when the offset is unset, or its due time falls outside `[now, now + hold + OVERFULL]`.
- [ ] **Step 4: Run.** Expected: PASS.
- [ ] **Step 5: Write the reader's tests** in `fmp4.rs` against bytes made at test time by the real `ffmpeg` from `modes/fixtures/tv-test.ts` (skip line when absent): `jpeg_fragments_carry_the_fixtures_start_time` (first `decode_ns` is 1.480 s within 1 ms, `bytes[sample]` starts `FF D8`, every fragment `key`), `pcm_fragments_are_contiguous` (each `decode_ns` equals the previous plus its duration), `a_truncated_box_ends_cleanly` (`Ok(None)` at a clean end, an error mid-box), `an_oversized_box_is_refused`.
- [ ] **Step 6: Implement the reader.** Boxes needed: `ftyp`, `moov`/`trak`/`mdia`/`mdhd`, `moof`/`traf`/`tfhd`, `tfdt`, `trun`, `mdat`; for `mime`: `stsd` with `avcC` or `vpcC`.
- [ ] **Step 7: Change `av_decode.rs` to timestamps and the pacer.** The picture output becomes `-c:v mjpeg -q:v 5 -f mp4 -movflags frag_every_frame+empty_moov+default_base_moof+frag_discont pipe:1`, the sound output `-c:a pcm_s16le -f mov -movflags empty_moov+default_base_moof+frag_discont -frag_duration 20000 tcp://…`; both with `-copyts -avoid_negative_ts disabled` (checked on `ffmpeg` 6.1 on 2026-11-28: this combination keeps the input's absolute time in `tfdt`; without `frag_discont` it is zero-based). `pictures` and `sound` read with `next_segment`, ask the service's `SharedPacer` for `due`, sleep until then, and publish with `provenance.span = Span { start_ns: due, end_ns: due + duration_ns }`, keeping the latest input's `source`, `job` and `channel`. Sound is re-blocked to 20 ms frames. `av_probe.rs` adds the muxers `mp4` and `mov` to what it requires (a `-muxers` listing). The stage notes `{"pacer": {"resets": n, "dry": n}}` when either changes, at most once a second. A `gap`-flagged input frame calls `jump()`.
- [ ] **Step 8: Extend `dvb_service.rs`:** `pictures_and_sound_leave_evenly` (feed the fixture in bursts of one second; the spans of consecutive pictures differ by 40 ms within 5 ms, of sound frames by 20 ms, and each frame is published within 10 ms of its span's start); `the_flash_and_the_beep_leave_together` (the span of the first bright picture and of the first loud sound frame differ by under 40 ms); `a_radio_service_paces_sound_alone` (`video: false`).
- [ ] **Step 9: Run** `cargo test -p zeta-ext --test dvb_service` and `cargo test -p zeta-ext --lib`. Expected: PASS.
- [ ] **Step 10: Commit** `av_decode: pictures and sound carry the broadcast's time and leave through a pacer`.

### Task 3: Sound in its own process

**Files:**
- Modify: `crates/zeta-ext/src/av_decode.rs`
- Test: `crates/zeta-ext/tests/dvb_service.rs`

**Interfaces:**
- Produces: two children per service when it has both, each fed from its own bounded queue of `Ts` frames (64 frames). A full picture queue drops the frame for the picture only and counts it; the sound queue is never dropped while the picture's is. Note key `{"picture_input_dropped": n}`.

- [ ] **Step 1: Write the test** `a_stalled_picture_leaves_the_sound_whole`: run with `ZETA_HANDLER_FFMPEG` at `stall_ffmpeg` and `STALL_FILE` present; over 10 s of the fixture, consecutive sound spans are contiguous within 1 ms throughout, and the picture count is under the unstalled count.
- [ ] **Step 2: Run.** Expected: FAIL (sound gaps while the one process is held).
- [ ] **Step 3: Split the spawn** into `spawn_sound` and `spawn_picture`, each with its own argument list, stdin writer task and stderr tail (`av_decode sound`, `av_decode picture`). Either child exiting fails the stage as now, with which one in the error text.
- [ ] **Step 4: Run** this test and the Task 2 tests. Expected: PASS.
- [ ] **Step 5: Commit** `av_decode: sound in its own process, never waiting on the picture`.

### Task 4: The page follows the sound

**Files:**
- Modify: `crates/zeta-ui/web/audio.js`, `crates/zeta-ui/web/video.js`
- Test: `crates/zeta-ui/tests/e2e/ui.py`

**Interfaces:**
- Produces in `audio.js`: `export function soundingNs() -> number | null`, the node time (ns, a Number) of the sound now leaving the speaker on this page, from the newest placed frame's `startNs` and its scheduled start against `ctx.currentTime` less `ctx.outputLatency`; `null` when nothing is playing. `window.zetaAudio.soundingNs` mirrors it for tests.
- Produces in `video.js`: `export function dueIndex(queue, nowNs) -> number` (index of the newest queued picture whose `startNs <= nowNs`, or -1); `Picture` queues decoded bitmaps with their `startNs` (at most 50) and draws on `requestAnimationFrame` by `dueIndex`. With `soundingNs() === null` the clock is `arrivalClock(startNs)`: the first picture's `startNs` is mapped to `performance.now() + 400` and later ones follow their spans. `window.zetaVideo` gains `shown` and `maxGapMs` (the longest interval between two shown pictures since the last reset) and `skewMs` (the last shown picture's `startNs` less the clock, in ms).

- [ ] **Step 1: Write two scenarios.** `scenario_a_bursty_service_is_shown_evenly`: `fake_ts --burst-ms 1000` (a second handler entry `ts_fake_bursty`), no sound playing; after 6 s `shown >= 100` and `maxGapMs <= 120`. `scenario_a_service_picture_follows_its_sound`: play the mix (as the mix scenarios do), then `until` `Math.abs(zetaVideo.skewMs) <= 80` holds for 3 s.
- [ ] **Step 2: Run both.** Expected: FAIL (`maxGapMs` undefined).
- [ ] **Step 3: Implement** `soundingNs`, `dueIndex`, the queue and the two clocks.
- [ ] **Step 4: Run both and `a_service_shows_a_moving_picture` and the existing `video_*` scenarios** (`ZETA_UI_ONLY=...`). Expected: PASS; analog video still draws on arrival (its frames take the queue only when their spans advance).
- [ ] **Step 5: Commit** `Page: pictures are shown when the sound being played reaches them`.

## Part J: sound from the tile

### Task 5: Listen for a service, and the tile's sound button

**Files:**
- Modify: `crates/zeta-ui/web/agent.js` (`isAudioJob`, `:231`), `crates/zeta-ui/web/menu.js` (`:876`), `crates/zeta-ui/web/video.js`, `crates/zeta-ui/web/app.js` (where `mountVideo` is called), `crates/zeta-ui/web/style.css`
- Test: `crates/zeta-ui/tests/e2e/ui.py`

**Interfaces:**
- Consumes: `toggleAudio(job, {ctx, role})` (`app.js:2100`).
- Produces: `isAudioJob` true for a job whose graph has an `av_decode` node with a numeric `params.audio_pid`; the menu's `audio` is `(job.kind === "service" || !job.input) && this.isAudio(job)`. `mountVideo(api, opts)` takes `opts.play(job)` and `opts.playingJob() -> jobId | null`. The large tile's status line gains `button.video-sound` (`aria-pressed`, title `Sound` / `Stop sound`), disabled with the title `this service has no sound` when the job has none.

- [ ] **Step 1: Write scenarios** `scenario_a_service_tile_plays_its_own_sound` (click `button.video-sound`; `until` `zetaAudio.playing` and `framesPlayed` grows; no `mix` job exists) and `scenario_choosing_another_tile_moves_the_sound` (two services; sound on; click the second cell; `until` the playing job is the second), and `scenario_a_service_row_offers_listen` (the job row's ▶ is present and plays).
- [ ] **Step 2: Run.** Expected: FAIL, no `button.video-sound`.
- [ ] **Step 3: Implement.** `select(jobId)` calls `opts.play` for the new job when `opts.playingJob()` is the tile it is leaving.
- [ ] **Step 4: Run** the three and Task 4's scenarios. Expected: PASS.
- [ ] **Step 5: Commit** `Page: a service's tile plays its own sound, and Listen is offered for a service`.

**Checkpoint (the operator's):** deploy this much to the field host and judge one service by eye and ear, from the tile and through the mix (acceptance check 3, JPEG still). If sound still cuts through the mix, read `job_context` of the mix for `dropped_ms` and of the service for `pacer` before going on.

---

## Part C: rows

### Task 6: `handlers/ffmpeg.json` and arguments from a row

**Files:**
- Create: `handlers/ffmpeg.json`, `crates/zeta-core/src/modes/av_file.rs`, `crates/zeta-ext/src/av_rows.rs`
- Modify: `crates/zeta-core/src/modes/mod.rs` (`EMBEDDED_HANDLERS` `:438`, `load_with` `:536`), `crates/zeta-core/src/ops.rs` (`ServicePicture` `:1965`, `service_attach` `:7050`), `crates/zeta-ext/src/av_decode.rs`, `handlers/README.md`
- Test: unit tests in `av_file.rs` and `av_rows.rs`; `crates/zeta-core/tests/ops.rs`

**Interfaces:**
- Produces:

```rust
// av_file.rs
pub struct AvFile { pub id: String, pub name: String, pub kind: AvKind /* "av" */, pub programs: Vec<String>,
                    pub sound: Vec<String>, pub thumb: Vec<String>, pub pipelines: Vec<AvRow> }
pub struct AvRow { pub name: String, pub device: DeviceClass, pub needs: AvNeeds, pub output: AvOutput,
                   pub input: BTreeMap<String, Vec<String>>,   // by source codec, "*" for any; before `-i`
                   pub picture: Vec<String>,                    // filters and encoder; after `-i`
                   pub proven: bool }                           // false: written from documentation
pub enum DeviceClass { None, DrmRender, Nvidia }                // "none" | "drm_render" | "nvidia"
pub struct AvNeeds { pub hwaccels: Vec<String>, pub encoders: Vec<String>, pub filters: Vec<String> }
pub enum AvOutput { Jpeg, Fmp4 { codec: String } }              // "jpeg" | {"fmp4": "h264"}
pub fn parse_av_file(text: &str) -> Result<AvFile, String>;
impl ModeRegistry { pub fn av(&self) -> &AvFile; }              // built-in rows, the operator's merged by name

// av_rows.rs
pub struct Step { pub width: u16, pub rate: PictureRate }
pub fn picture_args(row: &AvRow, source_codec: &str, device: Option<&str>, step: &Step) -> Result<Vec<String>, String>;
pub fn sound_args(file: &AvFile, pid: u16, address: &str) -> Vec<String>;
```

- Placeholders, the whole set: `$device`, `$width`, `$select` (empty, or `,select=not(mod(n\,2))` at half rate), `$skip` (empty, or `-skip_frame nokey` at keys, placed in `input`), `$bitrate` (`width * 1250` bits a second, so 800k at 640), `$key_interval` (25), `$thumb_address`. An unknown `$name` in a row is a parse error naming the row and the placeholder.
- `ServicePicture` gains `#[serde(default)] pub pipeline: Option<String>`.
- `handlers/ffmpeg.json` in this task holds the `sound` arguments, the `thumb` arguments (unused until Task 7) and one row, `jpeg`, whose arguments reproduce Task 3's exactly. Loading tells an `av` file from a handler file by `"kind": "av"`. An operator's `av` file in `--handlers-dir` replaces rows of the same name and adds new ones; a file that does not parse is listed with its reason (`LoadedHandlerFile`) and changes nothing.

- [ ] **Step 1: Write tests.** `av_file.rs`: `the_built_in_file_parses_and_has_the_jpeg_row`, `an_operators_row_replaces_one_by_name_and_adds_another`, `a_malformed_operators_file_leaves_the_built_in_rows` (reason recorded), `an_unknown_placeholder_is_refused_by_name`. `av_rows.rs`: `the_jpeg_row_at_640_full_gives_todays_arguments` (the exact vector of Task 3), `half_rate_adds_the_select`, `keys_adds_the_skip`. `tests/ops.rs`: `a_service_attach_naming_no_row_is_refused_with_the_rows` (error text contains `jpeg`).
- [ ] **Step 2: Run** `cargo test -p zeta-core --lib av_file` and `-p zeta-ext --lib av_rows`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the schema, the loader, the merge, the argument builder, the `pipeline` field and its check in `service_attach`. `av_decode` takes its arguments from `picture_args(row, …)` where `row` is `picture.pipeline` or `jpeg`. The stage needs the registry's `AvFile`: pass it as `AvDecodeStage::new(av: Arc<AvFile>)` from `crates/zeta/src/node_setup.rs:71`.
- [ ] **Step 4: Run** those tests, `dvb_service`, and regenerate the agent guides (`pipeline` is a new field; add its sentence to `job_attach`'s note in `crates/zeta/src/agents_md.rs`). Run `cargo run -q -p zeta -- agents-md --check` and `--skill --check`. Expected: PASS.
- [ ] **Step 5: Commit** `Decoder rows: handlers/ffmpeg.json, an operator's rows, and picture.pipeline`.

---

## Part D: a compressed picture

### Task 7: Fragments on the bus, the socket and the thumbnail stream

**Files:**
- Modify: `crates/zeta-core/src/stream.rs`, `crates/zeta-core/src/ops.rs` (`FrameSummary` payload, `:3770`), every construction of `Payload::Video` (add `part: None`), `crates/zeta-ws/src/stream.rs`, `crates/zeta-vrt/src/video.rs` (`encode_frame` refuses `Fmp4`), `crates/zeta-ext/src/av_decode.rs`, `handlers/ffmpeg.json`
- Test: `crates/zeta-core/tests/` (the stream tests' file), `crates/zeta-ws/tests/` (the stream sockets' file), `crates/zeta-ext/tests/dvb_service.rs`

**Interfaces:**
- Produces:

```rust
pub enum VideoFormat { Rgb8, Gray8, Png, Jpeg, Fmp4 }                 // name "fmp4"; check_body: len > 0
#[serde(rename_all = "snake_case", tag = "part")]
pub enum VideoPart { Init { mime: String }, Key, Delta }
Payload::Video { width, height, format, frame, part: Option<VideoPart> }   // Some only for Fmp4; the bus refuses a mismatch
impl StreamBus {
    /// The stream's newest `init` frame, if it has had one, and a receiver.
    pub fn subscribe_with_init(&self, id: &StreamId) -> Option<(Option<Frame>, broadcast::Receiver<Frame>)>;
}
```

- The frame summary's video payload gains `"part"` and, on `init`, `"mime"`.
- `av_decode` with video declares outputs `[Video, Video (role "thumb"), Audio?, Event]`; `output_roles` returns `Some("thumb")` for the second. For an `fmp4` row it publishes an `Init` frame (from `Segment::Init`, `mime` from `fmp4::mime`), then each fragment as `Key` or `Delta`, paced as in Task 2. A pacer `Reset` publishes the init again first and holds fragments until a key one. The thumbnail output is the row's `thumb` arguments (`-vf …fps=2,scale=120:-2 -c:v mjpeg -f mpjpeg tcp://$thumb_address`), read by the old `mpjpeg` reader and published as `Jpeg` on the `thumb` stream, unpaced.
- `handlers/ffmpeg.json` gains rows `x264` (`libx264 -preset veryfast -tune zerolatency -threads 1 -bf 0 -g $key_interval -b:v $bitrate`, `yadif,scale=$width:trunc(ow/dar/2)*2,setsar=1$select`) and `vp9` (`libvpx-vp9 -deadline realtime -cpu-used 8 -lag-in-frames 0 -threads 1 -g $key_interval -b:v $bitrate`), both `-f mp4 -movflags frag_every_frame+empty_moov+default_base_moof+frag_discont`, `proven: true`.
- The socket (`connection_video`): a subscriber gets the kept `init` first. `Fmp4` frames are sent in order from the first `Key` after the init, by credit, each in the existing envelope; frames of other formats keep newest-only. When the queued fragments span more than two seconds, or the bus lags, the queue is cleared to the next `Key`, the init is sent again, and `lagged` carries the count. A `video=thumb` request on a stream that has carried `Fmp4` is closed with the reason `this stream is compressed video; open the job's thumb stream`.

- [ ] **Step 1: Write the bus tests:** `the_bus_keeps_the_newest_init_for_a_late_subscriber`, `an_fmp4_frame_without_a_part_is_refused`, `a_part_on_a_jpeg_frame_is_refused`, `unregister_forgets_the_init`.
- [ ] **Step 2: Run** them. Expected: FAIL to compile. **Implement** the enum, the field, the kept frame (`inits: RwLock<HashMap<StreamId, Frame>>`). Run. Expected: PASS.
- [ ] **Step 3: Write the socket tests:** `a_late_client_gets_the_init_then_starts_at_a_key`, `fragments_arrive_in_order` (100 published, 100 received, in order, with credit), `a_stalled_client_is_skipped_to_a_key_and_told` (no credit for 3 s of fragments; then the next messages are `lagged`, an init, a key), `a_stream_that_changes_to_jpeg_goes_on` (init, key, then a `Jpeg` frame is delivered), `thumb_on_a_compressed_stream_is_closed_with_the_reason`.
- [ ] **Step 4: Run** them. Expected: FAIL. **Implement.** Run. Expected: PASS.
- [ ] **Step 5: Write the stage tests** in `dvb_service.rs`: `the_x264_row_publishes_an_init_then_keyed_fragments` (`picture.pipeline: "x264"`; first frame `Init` with a `mime` starting `video/mp4; codecs="avc1.`; a `Key` at least every 25 fragments; spans 40 ms apart), `the_thumb_stream_carries_small_jpegs` (width 120, about two a second), `a_picture_only_service_runs` (no sound).
- [ ] **Step 6: Implement** the stage changes. Run the three and the earlier `dvb_service` tests. Expected: PASS.
- [ ] **Step 7: Run** `cargo test -p zeta-core`, `-p zeta-ws`, `-p zeta-vrt`, `-p zeta-ext` once (a schema change reaches many tests). Regenerate the agent guides if the stream payload is described there. Expected: PASS.
- [ ] **Step 8: Commit** `Compressed pictures: fmp4 frames with parts, an init kept on the bus, ordered delivery, a thumb stream`.

### Task 8: The Media Source tile

**Files:**
- Create: `crates/zeta-ui/web/player.js`
- Modify: `crates/zeta-ui/web/video.js`, `crates/zeta-ui/web/style.css`, `crates/zeta-ws/src/ui.rs` (`:53`), `crates/zeta-ws/tests/ui_auth.rs`, `crates/zeta/tests/ui.rs` (`fake_handlers`)
- Test: `crates/zeta-ui/tests/e2e/ui.py`

**Interfaces:**
- Consumes: frames with `payload.format === "fmp4"`, `payload.part`, `payload.mime` (Task 7); `soundingNs()` (Task 4).
- Produces:

```js
// player.js
export function canMse(mime)                       // MediaSource.isTypeSupported, false without MediaSource
export class MsePlayer {
  constructor(videoEl, { onStatus })               // onStatus(text) for the tile's line
  init(mime, bytes)                                // a new SourceBuffer; drops what was buffered
  append(bytes, startNs)                           // one fragment; queued while the buffer updates
  tick(clockNs)                                    // called per animation frame: rate nudge, seek, trim
  close()
}
```

- `tick`: target media position is the fragment whose `startNs` equals `clockNs`; error within 1 s is corrected by `playbackRate` in `[0.95, 1.05]`; beyond 1 s, or after `document.visibilityState` returns to `visible`, seek to the newest buffered second; remove buffered media more than 10 s behind the position. The first position is `buffered.start(0)` (fragments carry the broadcast's absolute time).
- The tile holds a `canvas` and a muted, `playsinline` `video`; the one matching the frame in hand is shown. Thumbnail sockets (`openThumb`, the strip) use the job's stream with role `thumb` when it has one, with `format=binary` and no `video=` parameter. `window.zetaVideo` gains `player` (`"canvas" | "mse" | "webcodecs"`), `videoTime` and `bufferedS`. A MIME the browser refuses shows `this browser cannot play <codec>` on the tile and the tile keeps its last picture.
- The content policy gains `media-src 'self' blob:`.

- [ ] **Step 1: Write scenarios** (each `need_ffmpeg()`): `scenario_a_compressed_service_plays_in_a_video_element` (`attach_service(..., pipeline="vp9")`; `until` `zetaVideo.player === "mse"` and `videoTime` advances 3 s in 3.5 s wall); `scenario_a_compressed_picture_follows_its_sound` (as Task 4's, `|skewMs| <= 80`); `scenario_a_returning_tab_seeks_to_the_live_edge` (pause the video element and hold `tick` for 5 s by a test hook `zetaVideo.hold`, release, `until` `bufferedS` ahead of the position is under 1.5 and the position is within 1 s of the newest fragment); `scenario_an_unplayable_codec_says_so` (a test row `nocodec` whose output claims `fmp4: "hvc1"` with a MIME the browser refuses; the tile's text contains `cannot play`); `scenario_a_compressed_service_keeps_its_thumbnails` (`sockets_thumb >= 1` and the strip's canvas is drawn).
- [ ] **Step 2: Run.** Expected: FAIL; the first with a CSP violation or no `player`.
- [ ] **Step 3: Implement** `player.js`, the tile, the thumbnail stream choice and the policy line. Extend `ui_auth.rs`'s policy assertion with `media-src 'self' blob:`. Add the `nocodec` row to the suite's `fake_handlers` as an operator `av` file.
- [ ] **Step 4: Run** the five, Tasks 4 and 5's scenarios, and `cargo test -p zeta-ws --test ui_auth`. Expected: PASS, and no CSP violation line.
- [ ] **Step 5: Commit** `Page: a compressed service plays by Media Source, held to its sound`.

---

## Part E: the trial

### Task 9: Devices, policy, trials and the order

**Files:**
- Create: `crates/zeta-core/src/host.rs`, `crates/zeta-ext/src/av_trial.rs`, `crates/zeta-ext/tests/fake_ffmpeg` (sh), `crates/zeta-ext/tests/fake_ffmpeg.py`, `crates/zeta-ext/tests/av_trial.rs`
- Modify: `crates/zeta-core/src/lib.rs`, `crates/zeta/src/cli.rs` (global flags beside `--handlers-dir`, `:89`), `crates/zeta/src/node_setup.rs`, `crates/zeta-ext/src/av_decode.rs`, `crates/zeta-ext/src/av_probe.rs` (listings reused), `handlers/ffmpeg.json`
- Test: `crates/zeta-ext/tests/av_trial.rs`

**Interfaces:**
- Produces:

```rust
// zeta-core host.rs
pub struct AvPolicy { pub reserve: Vec<String>, pub busy_ok: bool, pub prefer: Vec<String> }
pub struct DeviceRecord { pub device: String, pub driver: String, pub state: String }   // "free" | "busy" | "reserved by the operator" | "<why it would not open>"
pub struct SourceRecord { pub speed: f64, pub cpu: f64 }
pub struct PipelineRecord { pub row: String, pub device: Option<String>, pub ok: bool, pub reason: Option<String>,
                            pub output: Option<String>, pub sources: BTreeMap<String, SourceRecord>,
                            pub proven: bool, pub running: u32, pub full_at: Option<u32> }
pub struct AvRecord { pub program: String, pub probed: Option<String> /* RFC 3339; None while trials run */,
                      pub devices: Vec<DeviceRecord>, pub pipelines: Vec<PipelineRecord>, pub order: Vec<String> }
#[async_trait] pub trait HostProbe: Send + Sync { async fn av(&self, again: bool) -> AvRecord; }

// zeta-ext av_trial.rs
pub struct AvTrials { /* private */ }
impl AvTrials {
    pub fn new(av: Arc<AvFile>, policy: AvPolicy, state_dir: Option<PathBuf>) -> Arc<Self>;
    pub fn start(self: &Arc<Self>);                                  // background, low priority, one trial at a time
    pub fn record(&self) -> AvRecord;
    pub fn choose(&self, source_codec: &str, named: Option<&str>, cheaper_than: Option<&str>) -> Choice;
    pub fn started(&self, c: &Choice) -> Running;                    // guard: `running` falls when dropped
    pub fn filled(&self, c: &Choice);                                // `full_at` = the count now running
}
pub struct Choice { pub row: String, pub device: Option<String> }    // falls back to `jpeg`, device None
impl HostProbe for AvTrials { … }
```

- CLI, global: `--av-reserve <DEVICE>` (repeatable; matched against a render node path, a PCI address or a driver name), `--av-busy-ok`, `--av-prefer <ROW>[,<ROW>]`.
- Devices are the `/dev/dri/renderD*` nodes with their driver from `/sys/class/drm/<node>/device/uevent`. A device of driver `nvidia` is class `nvidia`; every node is class `drm_render` except an `nvidia` one. Free memory: `mem_info_vram_used` and `mem_info_vram_total` under the device's sysfs directory where they exist (amdgpu); for `nvidia`, `nvidia-smi --query-gpu=memory.used,memory.total --format=csv,noheader -i <pci address>` when the program exists; otherwise unknown, which is not `busy`.
- A trial is: listed (the row's `needs` against the program's listings); opens (a one-frame run; `EACCES` gives `the node's account may not open <device> (permission denied; the device belongs to group <group of the node>)`); runs (a generated interlaced source per size, made once with the program itself in the state directory's `av-trial/`, in `h264` and `mpeg2video`, three seconds, through `picture_args` at `Step { width: 640, rate: Full }` with the thumbnail output to a loopback sink, measured as media seconds over wall seconds and user plus system time over media seconds); plays (the output read with `fmp4::next_segment`: an init, a key in the first 26 fragments, the row's codec in `mime`). Each run has a deadline of 20 s; past it the child's process group is killed and the reason is `the trial did not finish in 20 s`.
- `ok` when speed on the 1920x1080 source is over 1.5 for at least one source codec. Order: `prefer` first in its order, then by `cpu` on the larger `h264` source ascending, rows on `busy` devices left out unless `busy_ok`. `choose` returns the first in the order that is `ok` for `source_codec`, not full (`running < full_at`), and, with `cheaper_than`, measured cheaper than that row.
- The cache is `av-trial.json` in the state directory, used when the program's `ProgramStamp`, the rows (a hash of the parsed file), the device list and the policy all match.
- `handlers/ffmpeg.json` gains `vaapi` (`proven: true`; input `-hwaccel vaapi -hwaccel_device $device -hwaccel_output_format vaapi`; picture `deinterlace_vaapi,scale_vaapi=w=$width:h=-2` then `h264_vaapi -bf 0 -g $key_interval -b:v $bitrate`; measured on the field host's AMD card on 2026-11-28 at 0.03 of a core and 16 times real time), `nvenc` and `qsv` (`proven: false`, written from the programs' documentation, each with a `"*"` input that decodes on the CPU and uploads).
- `av_decode` asks `choose(codec, picture.pipeline, None)` at start, holds the `Running` guard, and on a start that fails within 2 s on a device row calls `filled` and chooses again.

- [ ] **Step 1: Write `fake_ffmpeg`:** answers `-version`, `-decoders`, `-encoders`, `-filters`, `-hwaccels`, `-muxers` from fixed lists; for a run, reads a behaviour from the file named by `$0.behaviour` beside it (`ok <speed>`, `refuse-device`, `slow`, `hang`), appends every device path it is given to `$0.opened`, and for `ok` copies a canned fragment file to its output.
- [ ] **Step 2: Write the tests** in `tests/av_trial.rs` (device discovery behind a `DeviceSource` trait so tests name their own): `a_listed_encoder_that_will_not_open_is_recorded_in_words`, `a_reserved_device_is_never_opened` (`opened` holds no path of it; state `reserved by the operator`), `a_reserve_matches_path_pci_address_and_driver`, `a_hung_trial_is_killed_and_recorded` (`start()` returns at once; `record().probed` is set within 25 s; reason contains `did not finish`), `a_slow_row_fails_at_under_1_5`, `the_order_is_by_measured_cpu_and_prefer_overrides`, `a_busy_device_is_left_out_unless_allowed`, `the_cache_is_used_until_the_rows_change`, `choose_falls_back_to_jpeg`, `choose_skips_a_full_device`, `choose_cheaper_than_never_returns_a_dearer_row`.
- [ ] **Step 3: Run** `cargo test -p zeta-ext --test av_trial`. Expected: FAIL to compile.
- [ ] **Step 4: Implement** `host.rs`, `av_trial.rs`, the flags, the rows, and the wiring in `node_setup.rs` (`AvTrials::new(...).start()`, passed to `AvDecodeStage::new` and kept for Task 10).
- [ ] **Step 5: Run** those tests and `dvb_service`. Expected: PASS.
- [ ] **Step 6: On the field host, by hand:** run a scratch node with `--av-reserve nvidia` and read `av-trial.json`: the NVIDIA device `reserved by the operator`, the AMD device `free` with `vaapi` `ok`, `order` starting `vaapi`. Start one service and confirm from `job_context` that it runs on `vaapi`. Record the trial's figures in `RECIPES.md` in Task 14. If the `vaapi` row's arguments need changing for a real broadcast, change the row and note why in its `notes` field.
- [ ] **Step 7: Commit** `The trial: devices, the operator's policy, measured rows, an order, and the vaapi, nvenc and qsv rows`.

## Part F: the host record

### Task 10: The `host` op

**Files:**
- Modify: `crates/zeta-core/src/ops.rs` (`Op` `:53`, `OpResult` `:4329`, names `:4568`/`:4659`, `read_only` `:4583`, `apply` `:5969`), `crates/zeta-core/src/host.rs`, `crates/zeta-core/src/node/mod.rs` (hold `Option<Arc<dyn HostProbe>>`), `crates/zeta/src/cli.rs` (`Command`, `into_op` `:2045`), `crates/zeta/src/agents_md.rs` (`note` `:75`, `cli_form` `:665`), `crates/zeta/src/node_setup.rs`, `crates/zeta-ui/web/video.js`, `AGENTS.md`, `skills/zetasdr/SKILL.md`
- Test: `crates/zeta-core/tests/ops.rs`, `crates/zeta-ui/tests/e2e/ui.py`

**Interfaces:**
- Produces: `Op::Host { #[serde(default)] probe: bool }`, named `host`; `OpResult::Host(HostRecord)`, named `host`; `pub struct HostRecord { pub cpu: CpuRecord, pub av: Option<AvRecord> }`; `pub struct CpuRecord { pub model: String, pub cores: u32, pub threads: u32, pub features: Vec<String> }` (from `/proc/cpuinfo`; `features` is the subset of `sse4_2`, `avx`, `avx2`, `fma`, `avx512f`, `neon` present). `read_only()` is true for `Host { probe: false }` only. CLI `zeta host [--probe]`. `Node::set_host_probe(Arc<dyn HostProbe>)`.
- The page: hovering the Video tab's status line shows a box with one sentence built from the record, of the form `pictures: vaapi on /dev/dri/renderD129 (3 running), then x264; /dev/dri/renderD128 is reserved by the operator`.

- [ ] **Step 1: Write tests** in `tests/ops.rs`: `host_returns_the_cpu_and_the_probes_record` (a stub `HostProbe`), `host_without_a_probe_has_no_av`, `host_is_read_only_unless_it_probes`, `host_probe_asks_again` (the stub sees `again: true`). Scenario `scenario_the_video_tab_says_which_pipeline_draws` (hover; the box's text contains `pictures:` and `jpeg`).
- [ ] **Step 2: Run.** Expected: FAIL to compile.
- [ ] **Step 3: Implement,** add the op's note in `agents_md.rs` (what it returns, that `probe` runs the trials again and takes tens of seconds, that an agent reads it before starting several services), regenerate both guides.
- [ ] **Step 4: Run** the tests, the scenario and both `agents-md --check` commands. Expected: PASS.
- [ ] **Step 5: Commit** `host: the node's measured view of its CPU and picture pipelines`.

## Part G: placing and following

### Task 11: Step down, change row, come back

**Files:**
- Create: `crates/zeta-ext/src/follow.rs`
- Modify: `crates/zeta-ext/src/av_decode.rs`, `crates/zeta-ui/web/video.js`
- Test: unit tests in `follow.rs`; `crates/zeta-ext/tests/dvb_service.rs`

**Interfaces:**
- Consumes: `AvTrials::choose(.., cheaper_than)`, `filled`, `started` (Task 9); `Pacer::counters` (Task 2).
- Produces:

```rust
pub const BEHIND: Duration = Duration::from_secs(3);
pub const TRY_UP_AFTER: Duration = Duration::from_secs(60);
pub const RETRY_UP_AFTER: Duration = Duration::from_secs(600);
pub enum Move { Step(PictureRate), Row { cheaper_than: String }, Up, Stay }
pub struct Follower { /* private */ }
impl Follower {
    pub fn new(held_rate: bool, held_row: bool) -> Self;
    /// `ratio`: media seconds out per wall second over the last second; `load`: the picture
    /// program's CPU over the last second as a share of real time.
    pub fn observe(&mut self, now: Instant, ratio: f64, load: f64) -> Move;
    pub fn moved(&mut self, now: Instant, up: bool, ok: bool);
}
```

- Steps within a row: `Full`, `Half`, `Keys`. Under real time (`ratio < 0.97`) for `BEHIND`: the next step down; at `Keys`, `Row`; when `choose(.., cheaper_than)` returns the same row, `Stay`. After `TRY_UP_AFTER` with `load < 0.5` and `ratio >= 0.97`: `Up` (the previous row, or step); an `Up` that falls behind within `BEHIND` is undone and not retried for `RETRY_UP_AFTER`. A held rate never steps; a held row never changes row; both held gives `Stay` always.
- Each move restarts the picture program only, publishes an event on the stage's Event output `{"type": "picture", "row", "device", "rate", "why"}` and notes `{"picture": "<text>"}` in the form `x264 at half rate (vaapi on /dev/dri/renderD129 kept 0.7 of real time)`. A held setting that cannot be kept notes `picture: vaapi at full rate, held, dropping pictures (0.7 of real time)`. A row change on a device row calls `filled` when another service started on that device within the last 10 s.
- The tile shows the `picture` note under it when it is not the first row of the order at full rate.

- [ ] **Step 1: Write the unit tests** with a made-up clock: `three_seconds_behind_steps_down`, `two_seconds_behind_does_not`, `keys_then_a_cheaper_row`, `no_cheaper_row_stays`, `a_minute_under_half_load_tries_up`, `a_failed_step_up_waits_ten_minutes`, `a_held_rate_never_steps`, `a_held_row_never_changes_row`.
- [ ] **Step 2: Run** `cargo test -p zeta-ext --lib follow`. Expected: FAIL to compile. **Implement.** Run. Expected: PASS.
- [ ] **Step 3: Write the stage tests:** `a_stalled_picture_steps_down_and_says_why` (`stall_ffmpeg`; within 15 s the context's `picture` contains `half`, and an event of type `picture` was published; sound spans stay contiguous), `a_held_rate_drops_pictures_and_says_so`.
- [ ] **Step 4: Implement** in the stage: a one-second ticker measuring `ratio` from fragments out and `load` from the child's `/proc/<pid>/stat`.
- [ ] **Step 5: Run** the two, Task 3's and Task 7's stage tests. Expected: PASS.
- [ ] **Step 6: Commit** `av_decode follows its load: steps down, moves to a cheaper row, tries back up, and says which and why`.

---

## Part H: HTTPS

### Task 12: `--tls-cert`, `--tls-key`, `--tls-self-signed`, and trust by fingerprint

**Files:**
- Create: `crates/zeta-ws/src/tls.rs`, `crates/zeta-ws/tests/tls.rs`
- Modify: `crates/zeta-ws/Cargo.toml` (`axum-server` with `tls-rustls`, `rcgen`), `crates/zeta-ws/src/http.rs` (`ServerConfig` `:73`, `Server::run` `:439`), `crates/zeta/src/cli.rs` (`ServeArgs` `:1253`, the global `--node` options), `crates/zeta/src/transport.rs` (`:352`), `crates/zeta-client` (its HTTP and websocket client construction), `crates/zeta-source-node` (its source item), `crates/zeta/src/agents_md.rs` or `docs/agents/field-craft.md` (one paragraph), `RECIPES.md`
- Test: `crates/zeta-ws/tests/tls.rs`, `crates/zeta-ui/tests/e2e/ui.py`

**Interfaces:**
- Produces:

```rust
// tls.rs
pub enum TlsSource { Files { cert: PathBuf, key: PathBuf }, SelfSigned { state_dir: PathBuf, names: Vec<String> } }
pub struct Tls { pub config: axum_server::tls_rustls::RustlsConfig, pub fingerprint: String }   // "sha256:<64 hex>" of the leaf certificate's DER
pub async fn load(source: TlsSource) -> Result<Tls, String>;
pub fn pinned_client_config(fingerprint: &str) -> Result<rustls::ClientConfig, String>;
```

- `ServerConfig` gains `pub tls: Option<Tls>`. With it, `Server::run` serves through `axum_server::from_tcp_rustls`, with the same graceful shutdown and connect info.
- `serve --tls-cert <FILE> --tls-key <FILE>` (both or neither), `serve --tls-self-signed` (conflicts with the pair). The self-made pair is `tls-cert.pem` and `tls-key.pem` (mode 0600) in the state directory, made on first use for `localhost`, the listen address, and the host's name, valid ten years, reused afterwards; at start the node prints `tls: sha256:<hex>` once. Without the state directory (`serve` always has one) it is an error.
- Clients: a global `--node-fingerprint <sha256:hex>` (env `ZETA_NODE_FINGERPRINT`) used with an `https://` `--node`; the node source item takes `fingerprint=sha256:…`. With a fingerprint the certificate is accepted when its leaf's SHA-256 matches and refused otherwise, whatever its names or dates. Without one, an `https://` node is verified against the system's roots. There is no "do not verify" switch.

- [ ] **Step 1: Write tests** in `tests/tls.rs`: `a_self_made_certificate_is_made_once_and_reused` (two loads, one fingerprint, key file mode 0600), `the_page_and_a_socket_are_served_over_tls` (a client built with `pinned_client_config` gets `/health` and opens `/stream/..` over `wss`), `a_wrong_fingerprint_is_refused`, `cert_without_key_is_refused_at_start`, `plain_http_is_unchanged_without_the_flags`.
- [ ] **Step 2: Run** `cargo test -p zeta-ws --test tls`. Expected: FAIL to compile.
- [ ] **Step 3: Implement** the module, the server branch, the flags, the client pinning in `zeta-client` and `zeta-source-node`.
- [ ] **Step 4: Write the scenario** `scenario_the_page_loads_over_https` (a node started with `--tls-self-signed`; Playwright context with `ignore_https_errors=True`; the page loads, a spectrum socket opens, `window.isSecureContext` is true). Run it and the Rust tests. Expected: PASS.
- [ ] **Step 5: Run** `cargo test -p zeta-ws`, `-p zeta-client`, `-p zeta-source-node` once. Expected: PASS.
- [ ] **Step 6: Commit** `serve: optional HTTPS from the operator's certificate or a self-made one, trusted by fingerprint`.

## Part I: WebCodecs

### Task 13: The WebCodecs player and `video_player`

**Files:**
- Create: `crates/zeta-ui/web/fmp4.js`
- Modify: `crates/zeta-ui/web/player.js`, `crates/zeta-ui/web/video.js`, `crates/zeta-ui/web/view.js` (`POLICIES` `:199`, `AGENT_VIEW_KEYS` `:135`), `crates/zeta-agent/src/page.rs` (`VIEW_KEYS` `:15`), `crates/zeta-agent/tests/agent.rs` (`:1114`), `crates/zeta/src/agents_md.rs` if view keys are listed there
- Test: `crates/zeta-ui/tests/e2e/ui.py`

**Interfaces:**
- Consumes: `MsePlayer`, `canMse` (Task 8); the tile's canvas and clock (Task 4).
- Produces:

```js
// fmp4.js
export function readInit(bytes)       // { codec, description: Uint8Array|null, width, height, timescale } or null
export function readFragment(bytes, timescale)   // { data: Uint8Array, key: boolean, timeNs: number, durationNs: number } or null
// player.js
export async function canWebCodecs(init)         // isSecureContext && VideoDecoder && isConfigSupported
export class WebCodecsPlayer {
  constructor(canvas, { onStatus })
  init(mime, bytes)                              // configure from readInit; waits for a key fragment
  append(bytes, startNs)                         // decode; decoded frames queue with startNs
  tick(clockNs)                                  // draw the newest queued frame due; close older ones
  close()
}
export async function choosePlayer(setting, mime, init)   // "webcodecs" | "mse" | null, by the rules below
```

- `description` is the `avcC` box's body for H.264 and null for VP9; `codec` is the codecs string of the MIME.
- The view setting `video_player`: values `auto`, `mse`, `webcodecs`, default `auto`, described `compressed video player: auto (WebCodecs when the page is secure and the browser can, else Media Source), mse or webcodecs`. `auto` picks `webcodecs` when `canWebCodecs`, else `mse` when `canMse`, else none with the tile's text `this browser cannot play <codec>`; a pinned player that cannot play says `<player> cannot play <codec> here` and does not fall back.
- A decoder error, a `lagged` message or a new init: `reset()`, then wait for a key fragment. At most 30 decoded frames are queued; older ones are closed. The tile's status line ends with the player's name and the pipeline (`… 25 f/s · webcodecs · vaapi`).

- [ ] **Step 1: Write scenarios:** `scenario_a_compressed_service_plays_by_webcodecs` (the suite's nodes are on `localhost`, a secure context; `view set video_player webcodecs`; `until` `zetaVideo.player === "webcodecs"` and `shown` grows by 60 in 3.5 s and `|skewMs| <= 80`); `scenario_video_player_auto_prefers_webcodecs_on_a_secure_page`; `scenario_webcodecs_recovers_at_a_key_after_a_lag` (the bursty stand-in with the socket's credit withheld by a test hook for 3 s; afterwards `shown` grows again within 2 s); `scenario_the_tile_names_its_player`. Rerun Task 8's scenarios with `video_player` set to `mse` at their start.
- [ ] **Step 2: Run.** Expected: FAIL, `video_player` is not a setting.
- [ ] **Step 3: Implement** `fmp4.js`, `WebCodecsPlayer`, `choosePlayer`, the setting on the page and in `VIEW_KEYS`, and the agent test's list.
- [ ] **Step 4: Run** the scenarios, Task 8's, and `cargo test -p zeta-agent --features test-fake --test agent`. Expected: PASS.
- [ ] **Step 5: Commit** `Page: a WebCodecs player for compressed pictures on a secure page, chosen by video_player`.

---

## Part K: landing

### Task 14: Documents, the whole gates and the field host

**Files:**
- Modify: `RECIPES.md`, `UAT.md`, `TODO.md`, `CHANGELOG.md`, `handlers/README.md`, `.github/workflows/ci.yml` (`SMOKE`, only if a smoke scenario was renamed), the spec's status line

- [ ] **Step 1: `RECIPES.md`,** a section "Pictures: which card, and why not": reading `zeta host`, each state and reason the record can give with its cure, `--av-reserve`, `--av-busy-ok`, `--av-prefer`, `picture.pipeline`, writing a row in `--handlers-dir`, HTTPS with a self-made certificate and trusting its fingerprint from another node, and the field host's measured figures from Task 9 step 6.
- [ ] **Step 2: `UAT.md`,** a section "Plan 50" holding the spec's seven acceptance checks verbatim, unticked.
- [ ] **Step 3: `TODO.md`:** in "Left from the DVB-T first slice", strike "Decoder definition", "Timing" and "Part F"; replace "Smooth pictures, many at once" with what is left (copying the broadcast's H.264 through, to be decided; a second, sharper size for the watched service; the `nvenc` and `qsv` rows unproven; the rest of the host baseline). `CHANGELOG.md`: one entry.
- [ ] **Step 4: Run the gates** with a private `CARGO_TARGET_DIR`: `cargo fmt -p <each changed crate> -- --check`; `cargo clippy --workspace --all-targets --all-features -- -D warnings`; `cargo test --workspace -- --skip ui_scenarios_pass_in_headless_chromium`; `ZETA_UI_SHARDS=3 cargo test -p zeta --test ui -- --nocapture` (check for no `ui e2e skipped` line, and list any `scenario skipped` lines in the report); both `agents-md --check` commands; `bash scripts/public-check.sh`; `bash scripts/check-doc-links.sh`. Expected: all clean.
- [ ] **Step 5: Commit** `Plan 50: recipes, acceptance checks, what is left`. Delete the private target directory.
- [ ] **Step 6: Hand to the operator** for the landing pattern (public check, export dry run, fast-forward of `main`, deploy with the field host's deploy helper, the unit gaining `--av-reserve nvidia`) and the acceptance checks. Nothing is deployed or merged by the builder without the operator's word.

## Acceptance on a deployed node

The seven checks of the spec's section 7, run by the operator on the page. Check 4 is eight services at once, all of one multiplex or four from each of two frequencies.
