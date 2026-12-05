# Plan 54: the move ledger

Every section moved out of an old user page, its new home and its fate: `kept` (moved as it
was, with new headings, links and a lead), `merged` (the text already lived in its source of
truth, which keeps it), or `dropped` (with the reason, quoting each token the new pages no longer
hold). Line numbers are those of the file at the merge base, `ed19b54c`.
A coverage script in the plan's working folder, which is not tracked, checks this ledger section
by section. Each inline-code token and each number with a unit in an old section must be in the
pages that section's rows name. TODO.md, UAT.md and CHANGELOG.md count only for a row that
names them. Otherwise a `dropped` row for that section must quote it.

## Task 4: `docs/guide.md`

| old | new | fate |
|---|---|---|
| docs/guide.md#zetasdr-guide (lines 3-6, the guide's lead) | docs/README.md | dropped: the lead of a page that no longer exists; docs/README.md is the map |
| docs/guide.md#zetasdr-guide (8-15, conventions) | docs/tutorials/first-node.md#conventions | kept |
| docs/guide.md#zetasdr-guide (16-19, layers 1-4) | docs/concepts/identifying-signals.md#the-four-layers | kept |
| docs/guide.md#zetasdr-guide (21-35, contents) | docs/SUMMARY.md | dropped: the table of contents of a page that no longer exists; SUMMARY.md lists the new pages |
| docs/guide.md#building-and-testing | AGENTS.md#commands, AGENTS.md#build-notes | merged: AGENTS.md is the source of truth for gates (spec 2, "Overlap"). The guide-only facts were added there: the `rustup component add` line, why the dev profile is optimised, that a profile change rebuilds every dependant, and that `target/release` is worth keeping. The profile list now names `Cargo.toml`'s nine packages (spec 9, a stale fact) |
| docs/guide.md#building-and-testing (49, the disk figure) | AGENTS.md#build-notes | dropped: the stale "20-80 GB"; AGENTS.md's "tens of GB" holds |
| docs/guide.md#cli-walkthrough (56-78, one-shot commands, `serve.lock`, the first commands) | docs/tutorials/first-node.md#one-shot-commands-and-zeta-serve | kept |
| docs/guide.md#cli-walkthrough (80-98, replace, elastic, conflicts, `ops.log`, resume) | docs/reference/sources.md#taking-a-source-from-other-jobs | kept |
| docs/guide.md#cli-walkthrough (100-144, pin, gain, capture policy, widen and fit, the bank, `transcripts.log`, `events.log`) | docs/reference/sources.md#pins-gain-and-the-capture | kept |
| docs/guide.md#cli-walkthrough (146-164, voice audio, denoise, squelch) | docs/concepts/signal-path.md#voice-audio-denoise-and-squelch | kept |
| docs/guide.md#cli-walkthrough (166-174, channel plans and the adjacent-channel guard) | docs/concepts/signal-path.md#channel-plans | kept |
| docs/guide.md#cli-walkthrough (174-177, short utterances, the speech queue) | docs/how-to/transcribe-a-channel.md#short-utterances-and-the-queue | kept |
| docs/guide.md#cli-walkthrough (179-188, `cb_watch.py`) | docs/how-to/transcribe-a-channel.md#only-the-channels-in-use | kept |
| docs/guide.md#cli-walkthrough (190-191, RECIPES.md and OPERATING.md) | docs/tutorials/first-node.md#where-next | kept |
| docs/guide.md#dsp (195-215, the built-in job kinds) | docs/concepts/signal-path.md#built-in-job-kinds | kept |
| docs/guide.md#dsp (217-223, `--then-tail`, `classify`) | docs/tutorials/first-node.md#decoding-the-test-recordings | kept |
| docs/guide.md#dsp (225-230, demodulator audio and the resampler) | docs/concepts/signal-path.md#audio-out-of-every-demodulator | kept |
| docs/guide.md#dsp (232-242, layer 1 rules) | docs/concepts/identifying-signals.md#layer-1-the-measured-label | kept |
| docs/guide.md#dsp (244-253, layer 2 catalogue) | docs/concepts/identifying-signals.md#layer-2-the-catalogue | kept |
| docs/guide.md#dsp (255-295, the fixture examples) | docs/tutorials/first-node.md#decoding-the-test-recordings | kept |
| docs/guide.md#dsp (297-311, a broadcast station on a B210) | docs/tutorials/first-node.md#a-broadcast-station-on-a-real-radio | kept |
| docs/guide.md#gpu | docs/concepts/signal-path.md#gpu | kept |
| docs/guide.md#speech (325-347, the chain) | docs/how-to/transcribe-a-channel.md#the-speech-chain | kept |
| docs/guide.md#speech (349-369, `--stt-url`) | docs/how-to/transcribe-a-channel.md#a-whisper-server-over-the-network | kept |
| docs/guide.md#sources (373-443, the source flags) | docs/reference/sources.md#source-kinds-and-their-flags | kept; "(see the scan section)" became a link |
| docs/guide.md#sources (445-449, a KiwiSDR) | docs/how-to/attach-a-radio.md#a-kiwisdr | kept |
| docs/guide.md#sources (451-468, the SoapySDR build) | docs/how-to/attach-a-radio.md#a-soapysdr-radio | kept |
| docs/guide.md#decoder-modes | docs/concepts/modes-and-handlers.md#decoder-modes | kept |
| docs/guide.md#handlers | docs/concepts/modes-and-handlers.md#handlers | kept |
| docs/guide.md#aircraft-data-links | docs/concepts/modes-and-handlers.md#aircraft-data-links | kept |
| docs/guide.md#named-sets | docs/how-to/start-a-set.md | kept |
| docs/guide.md#packet-captures-and-replay (556-560) | docs/how-to/capture-packets-for-wireshark.md | kept |
| docs/guide.md#packet-captures-and-replay (562-564) | docs/how-to/replay-a-stored-capture.md | kept |
| docs/guide.md#choosing-the-job | docs/concepts/modes-and-handlers.md#choosing-the-job | kept |
| docs/guide.md#exploring-unknown-signals (582-616) | docs/how-to/identify-an-unknown-signal.md#looking-further | kept |
| docs/guide.md#exploring-unknown-signals (618-626, signatures) | docs/how-to/identify-an-unknown-signal.md#signatures | kept |
| docs/guide.md#external-stages (630-650) | docs/how-to/write-a-plugin-stage.md#the-plugin-protocol | kept |
| docs/guide.md#external-stages (652-668) | docs/how-to/write-a-plugin-stage.md#a-python-plugin | kept |
| docs/guide.md#transports (672-708, the API, routes, websocket) | docs/reference/transports.md#the-http-and-websocket-api | kept |
| docs/guide.md#transports (710-725, `serve --listen`, `--node`) | docs/reference/transports.md#serving-and-commands-to-a-running-node | kept |
| docs/guide.md#transports (727-738, `zeta-mcp`, the skill) | docs/how-to/connect-an-mcp-client.md | kept |
| docs/guide.md#transports (740-747, `zeta ask`) | docs/reference/transports.md#the-agent-zeta-ask | kept |
| docs/guide.md#ui (751-963) | docs/reference/web-page.md (nine sections) | kept; the page tasks move to their how-tos in Task 12 |
| docs/guide.md#ui (965-985, the websocket subprotocol) | docs/reference/transports.md#websocket-authentication | kept |
| docs/guide.md#wideband (989-1020, the bank, spectrum rows, the view) | docs/concepts/wideband.md | kept; "(see the two layers, above)" became a link |
| docs/guide.md#wideband (1022-1125, `scan`) | docs/how-to/scan-a-span.md | kept |
| docs/guide.md#wideband (1127-1131, the IQ ring) | docs/concepts/wideband.md#the-iq-ring | kept |
| docs/guide.md#federation (1135-1209) | docs/how-to/federate-two-nodes.md | kept |
| docs/guide.md#federation (1211-1213, the one-shot caveat) | docs/how-to/federate-two-nodes.md#a-known-caveat | kept; Task 5 makes it a `[!NOTE]` and a TODO.md gist (spec 9) |
| docs/guide.md#reading-a-sources-health | docs/agents/field-craft.md#reading-a-sources-health | merged: an older copy (spec 2, "Overlap"); field craft is the source of truth |
| docs/guide.md#reading-a-sources-health (the `measure` counters) | docs/agents/field-craft.md#reading-a-sources-health | dropped: `measure.discarded`, held in field craft as `measure: {discarded, partial, last}` |
| docs/guide.md#a-radio-that-comes-back | docs/agents/field-craft.md#a-radio-that-comes-back | merged: an older copy; field craft adds `sc16`, the healed-fault hold and the cached figures |
| docs/guide.md#a-radio-that-comes-back (1223, the worker record) | docs/agents/field-craft.md#reading-a-sources-health | dropped: `{pid, restarts, since_ns, transport, transport_dropped}`, held in field craft as a list of the same fields |
| docs/guide.md#a-radios-ceiling | docs/agents/field-craft.md#a-radios-ceiling | merged: an older copy. Its "Do not edit `capabilities` out of `sources/<id>.json`" is stale; field craft's "there is no state file to edit" holds |
| docs/guide.md#a-radios-ceiling (1231, federation is not crash protection) | docs/agents/field-craft.md#sweeping-a-span | merged: the same sentence |

## Task 4: other pages

| old | new | fate |
|---|---|---|
| docs/README.md (every section) | docs/README.md, docs/SUMMARY.md | merged: rewritten as the map, one line per page, with the architecture figure; the design-history paragraph is one line |
| README.md#documentation (the guide's entry) | README.md#documentation | kept: it names the tutorial and the four page types; Task 11 rewrites the README |
