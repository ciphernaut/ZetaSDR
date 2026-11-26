# DVB-T picture and sound implementation plan

**Status** — Ready for design review. Implementation and field acceptance are pending. The design has no assigned plan number.

**First milestone** — Start one multiplex job, attach a synthetic service by ID from the CLI, see its moving picture in the Video tab and hear its sound through the mix. A second service can use the same receiver. The completed spike establishes that OnAir supplies usable 188-byte packets and that FFmpeg can decode the pictures. The first milestone exercises the live connection, job lifecycle and playback that the file spike did not cover.

**Decision record** — Q10 is settled. Defer picture support in `dvbt-rx` (part M). OnAir supplies the first live transport. Q1–9 remain operator decisions. This plan uses the following working defaults from [the design, section 11](../specs/2026-11-26-dvb-picture-and-sound-design.md).

| Decision | Assumption used for scheduling |
|---|---|
| Q1–2 | Decode on the node. Start at 640 pixels wide and full source cadence (25 pictures/s in the measurement). |
| Q3–4 | Clicking switches this page’s service on that multiplex. Add explicitly for simultaneous viewing. Mix sound at 48 kHz mono. |
| Q5–6 | Schedule recording and replay separately. Mark programme content as `broadcast`. |
| Q7–8 | Commit a small, generated test multiplex and its recipe. Install FFmpeg on the decoder-test and UI CI runners. |
| Q9 | Carry versioned timing and gap marks in tagged null packets. |

**Scope and order** — Build design parts A–I across the OnAir wrapper and ZetaSDR repositories. A and B can start independently once the mark format is agreed. B → C → D → E delivers the CLI-to-page milestone using the stand-in receiver, and A enables the same milestone on air. Complete F–I and run the field checks before marking the first plan accepted. Recording/replay, subtitles, programme guide, browser-native playback and additional receiver modes are follow-up work (J–O).

## A. Publish the transport from OnAir

- [ ] In the wrapper repository, start from the DVB-T packet callback demonstrated on `spike/ts-out` at `58a2302`. Agree a byte-level protocol with B and document it beside ZetaSDR’s plugin protocol. Specify byte order, tag, version, time units, ordering of a gap relative to retained packets and how an unrecognised mark is handled. Share a synthetic packet vector between the two test suites.
- [ ] Implement `--ts-port` on loopback. Queue whole packets for a separate writer, preserve the error indicator and bound the queue by the observed rate (two seconds by default, with the design’s buffer override). On overflow drop the oldest packets, count the loss and emit a gap before the next retained data. Emit input-sample time marks at least four times per locked second and mark lock recovery. A disconnected reader releases the queue.
- [ ] Implement `--width HZ` as a first tuning hint with fallback to width search. Test a correct hint, a mismatched hint, no client, reconnect, loss of lock and a stalled client. Assert continued signalling and bounded memory during the stall. Ship these options in the proposed 0.5.0 wrapper before enabling them in the built-in handler row.

## B. Carry multiplex packets through the node

- [ ] Extend the program block in `crates/zeta-core/src/modes/row.rs`, handler loading and output summaries to accept the design’s `transport` declaration. Validate its TCP endpoint, MPEG-TS container and placeholders. Resolve `$width_hz` from the last locked width or job band and persist lock updates. Test existing rows, invalid declarations, and selection by `needs: ["ts"]`.
- [ ] Add the typed `ts` frame to core stream types. Extend `crates/zeta-ext/src/external.rs` to connect using the packet-port retry/child-exit rules and continuously drain the socket. Batch aligned packets at 64 KiB or 20 ms, keeping provenance and marking the first frame after a gap. Use arrival time for unmarked streams. Keep signalling available on transport failure and expose its reason in job context. Exercise stream-kind matching across bus, client and export paths.
- [ ] Implement sync recovery and per-PID continuity accounting, including adaptation-only packets, duplicates and declared discontinuities. Publish the one-second quality event defined in section 5.1 even without a service subscriber. Keep receiver-reported drops, flagged packets, reader resyncs and downstream lag distinguishable. Test fragmented TCP reads and ensure an idle or slow subscriber cannot hold up the drain.
- [ ] Build the synthetic fixture from test sources alone with the design’s two TV services, radio-only service, scrambled entry, and synchronised flash/beep. Add a paced stand-in under the external stage tests with injected error flags, missing packets, marks, stalls and lock transitions. Keep real TS, IQ, frames, audio and station metadata out of tracked artifacts.

## C. Discover services once per multiplex

- [ ] Assemble PAT, PMT and SDT sections across packets, check lengths and CRCs, and handle version changes and gaps. Populate the service event and `context.ts.services` per section 5.2, including service IDs, names, language, codec, scrambling, aliases and decoder availability. Keep unknown types identifiable. Preserve the handler’s existing signalling events.
- [ ] Test a late subscriber, split sections, two IDs sharing streams, incomplete or damaged updates, and a changed PMT. Verify one complete update per changed list and a usable snapshot through `job show`. An ID plus its complete PID mapping suffices to begin D while names and descriptors are being completed.

## D. Attach and decode one service

- [ ] Extend typed `job_attach`, CLI, tool schemas and graph construction with the service selector and picture/sound options in section 5.3. Resolve exact name before case-insensitive matching. Return candidate IDs for ambiguity and actionable reasons for unknown, scrambled or unsupported selections. Cover radio-only services and unavailable audio languages.
- [ ] Implement `ts_service` after `stream_in`. Rewrite a valid single-program PAT, preserve the service PMT, clock PID and selected elementary streams, propagate timing/gaps and follow table changes. Count and discard flagged packets on the service output. Test that each of two attachments sees only its own programme plus required tables and timing.
- [ ] Load the external AV decoder definition from `handlers/ffmpeg.json` and support operator overrides. Probe the executable from `ZETA_HANDLER_FFMPEG` or PATH for version, demuxers, decoders, encoders and filters with bounded time/output. Report missing capabilities through handler summaries and service availability. Test a missing executable, a partial build, a changed executable and a fully capable build.
- [ ] Implement `av_decode` using the external-child lifecycle pattern. Drain JPEG and signed 16-bit mono PCM concurrently, register the ordinary video and roleless audio outputs, and align output spans to input timing. Verify flash/beep skew within 100 ms across startup and a gap. Handle EOF, cancellation and retune without orphan processes. Exercise the five-second input-without-output watchdog and the three-exits-in-ten-seconds failure rule.
- [ ] Exercise attach, retune, parent stop and recovery through the node’s normal entry points. Two service jobs share one receiver lease. Restart dependencies in parent-first order and retain service identity across relaunch. Lock loss alone keeps the service job alive.

## E. Display the first picture

- [ ] Add JPEG to video frame handling. In `crates/zeta-ws/src/stream.rs` send the decoder’s JPEG directly for smooth/sharp and resize only at thumbnail cadence. Preserve analog profile behavior and the PNG contract of `stream save`. Test binary payloads, image dimensions and a saved file’s actual format.
- [ ] In `crates/zeta-ui/web/video.js` discover feeds by video output and draw the JPEG with its display aspect and audio-queue delay. With a running node and the stand-in, attach by ID, check for a changing picture and audible beep, and verify a second attachment leaves the multiplex job and its lock intact. Repeat with the released wrapper after enabling the OnAir DVB-T transport declaration and width hint.

## F. Adapt picture load and explain gaps

- [ ] Measure input time against decoded output progress. Exercise full → field → keys → sound only with a deliberately slowed decoder. Use the design’s initial timing of three seconds behind, a minute below half load to try a step up, and ten minutes before retrying a failed promotion. Test with a controllable clock. Hold explicit picture settings and preserve sound under pressure.
- [ ] Emit the active step and its reason in events and context. Exercise good reception on a slow host, loss of lock with spare CPU, and damaged packets while locked. Each must produce a distinguishable operator status.

## G. Select, switch and mute on the page

- [ ] Make the picker reachable from a TS-capable multiplex before any service video exists. Add the Video strip picker, Watch menu, explicit add, and Watch-via sibling action for signalling-only handlers. Disable unavailable entries with their reason. Track which attachment this page started so a switch preserves other pages’ jobs. Verify failed selection leaves a usable current service.
- [ ] Extend mix mute identity with the optional job ID and preserve stored source/frequency mutes. Connect the speaker control to the existing mix. Add the resizable `video_strip` setting, service status in Jobs, and a dimmed last frame with the measured reason after two seconds without picture.
- [ ] Add Playwright cases in `crates/zeta-ui/tests/e2e/ui.py`. Cover first click, switching, simultaneous feeds, independent mute, scrambled and missing-decoder reasons, and recovery from weak reception. Include a successful watch and a degraded-feed scenario in push smoke coverage.

## H. Follow the audio and expose the contract

- [ ] Attach `transcribe` to the service’s ordinary audio output. Test multiplex → service → transcriber across retune, recovery, stop and node restart. Carry `content: broadcast` into job context and descendants. Exercise existing authenticated stream access.
- [ ] Update recipes, install/version notes, operation help, generated agent references and UAT. Document the minimum wrapper for DVB-T pictures, a signalling-only installation, and FFmpeg capability errors. Keep examples synthetic.

## I. Verify the complete receiver path

- [ ] In the wrapper generator, modulate the synthetic multiplex with null fill. Gate a real-wrapper integration test with `ZETA_TEST_ONAIR_GEN` and `ZETA_TEST_ONAIR_RX`. Generate transient IQ, decode it, attach a service, assert its list, picture and beep, and clean up after the run.
- [ ] Update the relevant jobs in `.github/workflows/ci.yml` to install FFmpeg and assert decoder and smoke scenarios actually ran. On hosts without FFmpeg, verify the missing-helper behavior and identify skipped positive decode tests. Run targeted crate tests during each part, then the workspace tests, full UI shards, formatting, clippy, both generated-reference checks and repository document/public-export checks.

## Acceptance on a deployed node

Use the [design’s acceptance checks 1–9](../specs/2026-11-26-dvb-picture-and-sound-design.md) after the synthetic gates pass. Record results in UAT using job behavior, timings and counts. Keep field recordings and measurement scripts in local scratch.

- [ ] A clean service starts and a switch completes within three seconds each. The multiplex keeps lock. Two thumbnails update independently, each mute works and a service with speech produces transcripts.
- [ ] A weak signal shows measured damage. After ten seconds of antenna loss, both outputs recover without a click. Under a two-core limit the page explains any picture step-down while sound and other jobs continue.
- [ ] With FFmpeg unavailable, services remain listed with a reason. In a thirty-minute clean-service soak, check memory growth, receiver drops and end-of-run picture/sound sync. Record observed values and any failed criterion separately from automated test results.
