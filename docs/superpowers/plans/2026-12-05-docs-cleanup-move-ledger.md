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
| docs/guide.md#zetasdr-guide (8-15, conventions) | docs/tutorials/first-node.md#what-you-need, docs/reference/sources.md#test-recording-outputs | kept: the tutorial keeps the `scratch/` convention; the field-host and fixture facts moved to the sources reference |
| docs/guide.md#zetasdr-guide (16-19, layers 1-4) | docs/concepts/identifying-signals.md#the-four-layers | kept |
| docs/guide.md#zetasdr-guide (21-35, contents) | docs/SUMMARY.md | dropped: the table of contents of a page that no longer exists; SUMMARY.md lists the new pages |
| docs/guide.md#building-and-testing | AGENTS.md#commands, AGENTS.md#build-notes | merged: AGENTS.md is the source of truth for gates (spec 2, "Overlap"). The guide-only facts were added there: the `rustup component add` line, why the dev profile is optimised, that a profile change rebuilds every dependant, and that `target/release` is worth keeping. The profile list now names `Cargo.toml`'s nine packages (spec 9, a stale fact) |
| docs/guide.md#building-and-testing (49, the disk figure) | AGENTS.md#build-notes | dropped: the stale "20-80 GB"; AGENTS.md's "tens of GB" holds |
| docs/guide.md#cli-walkthrough (56-78, one-shot commands, `serve.lock`, the first commands) | docs/reference/transports.md#one-shot-commands-and-zeta-serve, docs/tutorials/first-node.md#steps | kept: the one-shot and lock facts, and the `iq read`, `job retune` and `job stop` examples, moved to the transports reference; the tutorial runs the first commands. The old `ls scratch/state/captures` check was stale (a run writes `scratch/state/bursts`) and now says so |
| docs/guide.md#cli-walkthrough (80-98, replace, elastic, conflicts, `ops.log`, resume) | docs/reference/sources.md#taking-a-source-from-other-jobs | kept |
| docs/guide.md#cli-walkthrough (100-144, pin, gain, capture policy, widen and fit, the bank, `transcripts.log`, `events.log`) | docs/reference/sources.md#pins-gain-and-the-capture | kept |
| docs/guide.md#cli-walkthrough (146-164, voice audio, denoise, squelch) | docs/concepts/signal-path.md#voice-audio-denoise-and-squelch | kept |
| docs/guide.md#cli-walkthrough (166-174, channel plans and the adjacent-channel guard) | docs/concepts/signal-path.md#channel-plans | kept |
| docs/guide.md#cli-walkthrough (174-177, short utterances, the speech queue) | docs/how-to/transcribe-a-channel.md#short-utterances-and-the-queue | kept |
| docs/guide.md#cli-walkthrough (179-188, `cb_watch.py`) | docs/how-to/transcribe-a-channel.md#only-the-channels-in-use | kept |
| docs/guide.md#cli-walkthrough (190-191, RECIPES.md and OPERATING.md) | docs/tutorials/first-node.md#next | kept |
| docs/guide.md#dsp (195-215, the built-in job kinds) | docs/concepts/signal-path.md#built-in-job-kinds | kept |
| docs/guide.md#dsp (217-223, `--then-tail`, `classify`) | docs/reference/transports.md#one-shot-commands-and-zeta-serve, docs/tutorials/first-node.md#steps | kept |
| docs/guide.md#dsp (225-230, demodulator audio and the resampler) | docs/concepts/signal-path.md#audio-out-of-every-demodulator | kept |
| docs/guide.md#dsp (232-242, layer 1 rules) | docs/concepts/identifying-signals.md#layer-1-the-measured-label | kept |
| docs/guide.md#dsp (244-253, layer 2 catalogue) | docs/concepts/identifying-signals.md#layer-2-the-catalogue | kept |
| docs/guide.md#dsp (255-295, the fixture examples) | docs/reference/sources.md#test-recording-outputs, docs/tutorials/first-node.md#steps | kept: the tutorial runs the APRS and measure examples; every fixture command and the output table are in the sources reference |
| docs/guide.md#dsp (297-311, a broadcast station on a B210) | docs/reference/sources.md#test-recording-outputs | kept |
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
| docs/guide.md#federation (1211-1213, the one-shot caveat) | docs/how-to/federate-two-nodes.md#prefer-a-federating-serve, TODO.md | kept: Task 5 made it a `[!NOTE]` and added the TODO.md gist "Federation: a one-shot job on a remote source produced no events" (spec 9) |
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

## Task 5: `RECIPES.md` and the single-topic pages

Line numbers are those of `RECIPES.md` at `ed19b54c`.

| old | new | fate |
|---|---|---|
| RECIPES.md#zetasdr-recipes (1-25, what a recipe is, the conventions) | docs/how-to/recipes.md | kept |
| RECIPES.md#adding-a-recipe | docs/how-to/recipes.md#add-a-recipe | kept: it now says to add a page and a SUMMARY.md line, and where the status line and `UAT.md` come in |
| RECIPES.md#airband-data-links-as-a-set | docs/how-to/run-airband-data-links.md | kept; the "Run live on the field host" note became the status line `Verified: live radio` |
| RECIPES.md#uhf-cb-listeners-with-transcription | docs/how-to/listen-to-uhf-cb-with-transcription.md | kept; status line `Verified: live radio` |
| RECIPES.md#radiosonde-watch-400-406-mhz | docs/how-to/watch-for-radiosondes.md | kept; status line `Verified: live radio` |
| RECIPES.md#rds-with-the-station-you-listen-to | docs/how-to/play-rds-with-a-station.md, UAT.md | kept; the "Not run live" note became the status line, its detail one line of UAT.md "Recipes not yet run live" |
| RECIPES.md#packet-capture-for-wireshark | docs/how-to/capture-packets-for-wireshark.md, UAT.md | merged: Task 4's page held the lead paragraph; the steps were added to it; the status line is in the page, the detail in UAT.md |
| RECIPES.md#aircraft-frames-for-wireshark | docs/how-to/capture-aircraft-frames-for-wireshark.md, UAT.md | kept |
| RECIPES.md#compare-two-decoders | docs/how-to/compare-two-decoders.md, UAT.md | kept |
| RECIPES.md#check-a-decoder-against-a-recording | docs/how-to/replay-a-stored-capture.md, UAT.md | merged: Task 4's page held the lead paragraph; the steps were added to it |
| RECIPES.md#a-second-opinion-on-a-decoder | docs/how-to/run-a-second-decoder.md, UAT.md | kept; `onair-rx` 0.3.0 became 0.5.0 (spec 9, a stale fact) |
| RECIPES.md#modes-only-onair-decodes | docs/how-to/decode-modes-only-onair-runs.md, UAT.md | kept |
| RECIPES.md#aprs-on-2-m | docs/how-to/decode-aprs-on-2-m.md, UAT.md | kept |
| RECIPES.md#ais-vessel-traffic-as-a-set | docs/how-to/track-vessels-with-ais.md, UAT.md | kept |
| RECIPES.md#sweep-a-span-wider-than-one-capture | docs/how-to/sweep-a-span-with-a-scan.md, UAT.md | kept |
| RECIPES.md#make-your-own-theme | docs/how-to/make-your-own-theme.md, UAT.md | kept |
| docs/speech.md | docs/reference/speech-backends.md | kept; `speech_level` is named in the speech how-to (spec 9) |
| docs/themes.md | docs/reference/themes.md | kept |
| docs/vocoders.md | docs/how-to/build-the-vocoder.md | kept |
| docs/kiwi-waterfall.md (every section but the last) | docs/reference/kiwi-waterfall.md | kept; "What was built (plan 36.2)" lost its plan number |
| docs/kiwi-waterfall.md#not-verified | UAT.md | kept: it is the UAT.md section "The KiwiSDR waterfall stream: not verified" |
| docs/handler-mpegts.md | docs/reference/handler-mpegts.md | kept |
| docs/licensing.md (every section but the last) | docs/reference/licensing.md | kept |
| docs/licensing.md#to-decide | TODO.md | kept: it is the TODO.md section "Licensing: open decisions" |
| RECIPES.md#uhf-cb-listeners-with-transcription (the lead's origin note) | docs/how-to/listen-to-uhf-cb-with-transcription.md | dropped: "Lifted from `~/zetasdr/scratch/cb-setup.sh`", the build's own scratch script (a private path); the page says `plan_start` replaces the 80 operations it ran |
| RECIPES.md#radiosonde-watch-400-406-mhz (the lead's origin note) | docs/how-to/watch-for-radiosondes.md | dropped: "Lifted from `~/zetasdr/scratch/sonde-setup.sh`", the build's own scratch script (a private path) |
| RECIPES.md#rds-with-the-station-you-listen-to (the first line's reference) | docs/how-to/play-rds-with-a-station.md | dropped: "`UAT.md` 49.4 and 49.5", a build-history reference; the status line and UAT.md "Recipes not yet run live" hold it |
| RECIPES.md#make-your-own-theme (the two path mentions) | docs/how-to/make-your-own-theme.md | dropped: `docs/themes.md`, the page moved; the recipe links to docs/reference/themes.md |
| docs/kiwi-waterfall.md#what-was-built-plan-362 (the last bullet) | docs/reference/kiwi-waterfall.md | dropped: "(`UAT.md` \"Plan 36.2\")", a build-history reference; the bullet says the pairing, `no_dup_ip` and the settle are not yet checked on a live Kiwi, and the checks are in UAT.md |
| docs/agents/field-craft.md#transcribing-a-channel (the pointer to the speech page) | docs/agents/field-craft.md#transcribing-a-channel | dropped: `docs/speech.md`, the page moved; field craft now names the speech-backend how-to page in words (Task 17: the model cannot follow a link) |
| docs/agents/field-craft.md#decoding-digital-voice (the pointer to the vocoder page) | docs/agents/field-craft.md#decoding-digital-voice | dropped: `docs/vocoders.md`, the page moved; field craft now names the vocoder how-to page in words (Task 17) |
| docs/guide.md#ui (the themes pointer) | docs/reference/web-page.md | dropped: `docs/themes.md`, the page moved; the web-page reference links docs/reference/themes.md |
| docs/guide.md#wideband (the Kiwi waterfall pointer) | docs/concepts/wideband.md | dropped: `docs/kiwi-waterfall.md`, the page moved; the scan how-to links docs/reference/kiwi-waterfall.md |

## Task 8: the concept pages shaped

| old | new | fate |
|---|---|---|
| docs/guide.md#decoder-modes (classify, identify, `--dwell-scale`, `band.range_hz`) | docs/concepts/watch-and-identify.md#identify-try-the-decoders-that-fit | kept: identify has its own concept page now; modes-and-handlers.md links it |
| docs/guide.md#decoder-modes (the watch: `zeta job start --kind watch`, `zeta source free`, `decode_on: free`, the outline on the waterfall) | docs/concepts/watch-and-identify.md#watch-a-detector-and-one-identify-at-a-time, docs/concepts/watch-and-identify.md#where-the-decoder-runs | kept: the watch's facts moved to its concept page; the radiosonde rows, SondeHub and the map stay in modes-and-handlers.md |
| docs/guide.md#decoder-modes (the run directory paragraph) | docs/reference/transports.md#the-run-directory | kept: flags, modes and cleanup are reference facts, not a concept; Task 9's state-directory page can take it over |
| docs/guide.md#decoder-modes (the `--themes-dir` sentence) | docs/reference/themes.md#where-themes-live | merged: the themes reference holds the flag and both defaults; the sentence was a seam on a page about modes |
| docs/guide.md#decoder-modes ("Decoder wave 2 added rows on the same frameworks.") | docs/concepts/modes-and-handlers.md#notes-on-some-modes | dropped: build history; the rows it introduced are each kept under their family |

## Task 9: the state directory

| old | new | fate |
|---|---|---|
| docs/guide.md#cli-walkthrough (80-98: `ops.log`, `ops tail` and the resume order) | docs/reference/state-directory.md#logs, docs/reference/state-directory.md#what-a-restart-does-in-order | kept: the state-directory page is their home; docs/reference/sources.md#taking-a-source-from-other-jobs keeps one sentence and a link |
| docs/guide.md#cli-walkthrough (100-144: the pin's file, one-shots restoring pins, `transcripts.log`, `events.log`) | docs/reference/state-directory.md#logs, docs/reference/state-directory.md#servelock-and-one-shot-commands | kept: docs/reference/sources.md#pins-gain-and-the-capture keeps one sentence and a link for each |
| docs/guide.md#cli-walkthrough (56-78: `serve.lock` and the mutating one-shots) | docs/reference/state-directory.md#servelock-and-one-shot-commands | kept: the list of commands that exit 2 now follows the code (`Command::mutates` in crates/zeta/src/cli.rs); docs/reference/transports.md#one-shot-commands-and-zeta-serve keeps one sentence and a link |

## Task 11: the README as a landing page

| old | new | fate |
|---|---|---|
| README.md#zetasdr (3-14, the lead) | README.md#zetasdr, README.md#what-it-does, docs/reference/modes.md | merged: the lead keeps what a node is, its transports and its readers; the decoder list is docs/reference/modes.md; the list of stages, the watch and the sources became the five bullets, each linking its concept page; named sets, burst capture, transcription and the mix live on their how-to and concept pages |
| README.md#zetasdr (16-20, the figure and the maps) | README.md#zetasdr | kept: the overview figure, with links to the mud map and the architecture map; the `.html` notes are linked from docs/README.md |
| README.md#status (22-28) | README.md#status, docs/how-to/federate-two-nodes.md, README.md#contributing | kept: the same-version rule for a federated link lives on the federation how-to; the gists sentence joined Contributing |
| README.md#quick-start-without-a-radio (30-92) | README.md#quick-start, docs/tutorials/first-node.md, docs/how-to/install.md | merged: the README keeps five commands (build, write a test recording, decode it) that end at the tutorial; the tutorial holds every command and its output, and now names `gen_ook` and the EV1527-style fob |
| README.md#quick-start-without-a-radio (55-56, the shorthand) | docs/tutorials/first-node.md | dropped: "`job start ... --then-tail 1,3000`", the README's shorthand for the tutorial's step 4 command, which the tutorial gives in full |
| README.md#with-a-radio (94-123) | docs/how-to/attach-a-radio.md, docs/how-to/install.md, docs/reference/sources.md, docs/reference/state-directory.md, docs/concepts/radio-worker.md, docs/how-to/troubleshoot.md, docs/reference/transports.md, docs/how-to/connect-an-mcp-client.md | merged: each fact already had its home; the README's Documentation table links the how-to pages |
| README.md#documentation (125-141) | README.md#documentation, docs/README.md | merged: a table of the four page types and the recipes, each with a first page; docs/README.md is the full map |
| README.md#legal (143-170) | README.md#licence-and-legal, docs/reference/licensing.md#credits, docs/reference/licensing.md#legal-notice, docs/how-to/secure-a-node.md#what-the-node-sends-outside, docs/how-to/build-the-vocoder.md | kept: the README keeps the licence, a credit line for OnAir and dump1090 and the caution; the licensing page holds the full credit list, the `access: restricted` rows, the agent's limit and the vocoder pointer; the privacy paragraph is the secure-a-node table |
| README.md#feedback-and-contributions (172-177) | README.md#contributing | kept |

## Task 12: the how-tos

Live-observed specifics are said generically, by the operator's standing rule: no site names,
observed frequencies or utility specifics in tracked files. The coverage script excuses tokens only
on a fate whose first word is `dropped`, so these rows read "dropped, generalised".

| old | new | fate |
|---|---|---|
| RECIPES.md#radiosonde-watch-400-406-mhz (214-216, the carrier the watch keeps seeing) | docs/how-to/watch-for-radiosondes.md#troubleshooting | dropped, generalised: live observation. The utility's name, the carrier's frequency, the emission designator and its signature id are gone; the page says a fixed telemetry carrier in the sonde band, to check in the register and accept as a signature (`signatures.json`) |
| RECIPES.md#radiosonde-watch-400-406-mhz (191, the dated flight) | docs/how-to/watch-for-radiosondes.md#why-pre-place-the-decoder | dropped, generalised: live observation. The flight's date is gone; 401 500 250 Hz stays as an illustrative example, with SondeHub named as the source of the current flight's frequency |
| RECIPES.md#radiosonde-watch-400-406-mhz (161, the launch site) | docs/how-to/watch-for-radiosondes.md#before-you-start | dropped, generalised: live observation. The launch site's name is gone; the page says "the nearest launch site", with the 00Z and 12Z releases and the RS41 flight kept |
| docs/guide.md#exploring-unknown-signals (588, the register lookup) | docs/how-to/identify-an-unknown-signal.md#steps | dropped, generalised: live observation. The observed `--center-hz 404025000` became `--center-hz C`, as the capture line beside it writes it |

## Task 13: the reference pages

| old | new | fate |
|---|---|---|
| docs/guide.md#decoder-modes (the run directory paragraph, which Task 8 put at docs/reference/transports.md#the-run-directory) | docs/reference/state-directory.md#the-run-directory | kept: the run directory is part of the state directory; docs/reference/transports.md#serving-and-commands-to-a-running-node keeps one sentence and a link; the links in docs/how-to/troubleshoot.md and docs/concepts/modes-and-handlers.md now name the new anchor |
| docs/guide.md#transports (the `plan_start` paragraph that Task 4 left on docs/reference/transports.md) | docs/how-to/listen-to-uhf-cb-with-transcription.md#start-part-of-the-channel-plan, docs/reference/transports.md#the-agent-zeta-ask | merged: the CB recipe already held `plan_start`, the channel plan's `groups`, `group` in place of `channels` and `jobs_stop` beside `plan`; the agent's two rules (use `plan_start`, never stop unnamed jobs: `not_allowed`) moved to the agent section |
| docs/guide.md#cli-walkthrough (100-144: the `zeta plans`, `plan start` and `mix start` lines that Task 4 left on docs/reference/sources.md) | docs/how-to/listen-to-uhf-cb-with-transcription.md#from-the-command-line, docs/how-to/listen-to-uhf-cb-with-transcription.md#hear-every-channel-in-one-stream | kept: the channel plan and the mix are a how-to's, not a source reference's; the commands and their comments are unchanged |
| docs/guide.md#cli-walkthrough (80-144: the `ops tail`, `transcripts tail` and `events tail` lines left on docs/reference/sources.md) | docs/reference/state-directory.md#logs | merged: leftovers of Task 9's move; the state-directory page has the same commands with the same flags and defaults; sources.md keeps one sentence and a link |
| docs/speech.md#1-installing-local-voice-on-a-nodes-host | docs/how-to/set-up-a-speech-backend.md#install-local-voice-on-a-nodes-host, docs/how-to/set-up-a-speech-backend.md#when-the-node-runs-as-a-service-user | kept: the install steps are a how-to, on a new page listed in docs/SUMMARY.md and docs/README.md; docs/reference/speech-backends.md links it |
| docs/speech.md#1-installing-local-voice-on-a-nodes-host (the field host's pending live acceptance sentence) | UAT.md#speech-over-the-network | dropped: "100.5 MHz", the station a pending live check named; UAT.md's check I2 keeps the check, with the station as a role, as that file asks |
| docs/speech.md#2-bring-your-own-daemon (the stub's two run commands) | docs/how-to/set-up-a-speech-backend.md#run-a-daemon-of-your-own | kept: the reference keeps the protocol, the stub and the trait |
| docs/speech.md#3-one-daemon-for-several-nodes (the run command) | docs/how-to/set-up-a-speech-backend.md#share-one-daemon-between-several-nodes | kept: the reference keeps the forwarding rules |
| docs/themes.md#worked-example | docs/how-to/make-your-own-theme.md#steps | merged: the recipe's steps now carry the example's `"name": "Mine"`, the three token values, the `style.css` rule and the `--themes-dir` restart |
| docs/themes.md#the-hooks (the paragraph on fetching the starting files from a running node) | docs/how-to/make-your-own-theme.md#steps | kept: it is a step; on the reference page it had split the Regions list between `#bar` and `#cmd` |
| docs/speech.md#1-installing-local-voice-on-a-nodes-host (the laptop's checkout and the field host's layout) | docs/how-to/set-up-a-speech-backend.md#install-local-voice-on-a-nodes-host, docs/how-to/set-up-a-speech-backend.md#when-the-node-runs-as-a-service-user | dropped, generalised: private setup details. `/Projects/local-voice` and `/Projects/local-voice/models/` became `<other-host>:<local-voice-checkout>`; the field host's `sdr` user, `~sdr/zetasdr/local-voice`, `~/zetasdr/local-voice`, `~sdr/.config/systemd/user/voiced.service`, `ExecStart=%h/zetasdr/local-voice/.venv/bin/python %h/zetasdr/local-voice/bin/voiced` and `sudo loginctl enable-linger sdr` became the same rows for any service user (`<service-home>/<folder>/local-voice`, `<service-user>`) |

## Task 14: the concept and contributor pages

| old | new | fate |
|---|---|---|
| docs/guide.md#dsp (195-215: the `spectrum` row's fields, which Task 4 put on docs/concepts/signal-path.md) | docs/concepts/wideband.md#spectrum-rows | merged: the spectrum row has one home now. The wideband page held the same row, and gained its missing facts: the `size` rule (`bandwidth_hz / 6000`), the floor (the 2nd-percentile bin minus 5 dB) and the clip above 127.5 dB. The signal-path table links it |
| docs/guide.md#dsp (195-215: the spectrum row's formula) | docs/concepts/wideband.md#spectrum-rows | dropped: `db = floor_db + q * step_db`, the same formula that wideband.md writes as `dB = floor_db + q * step_db` |
| docs/guide.md#decoder-modes (the families: video, DVB-T, digital voice, radiosondes, the decoder wave 2 rows, the Map and Subjects tabs; Task 4's "Notes on some modes") | docs/concepts/modes-and-handlers.md#what-some-families-need-and-give | kept: reworked from notes into explanation, by what families have in common: programs outside the node, speech through a vocoder, positions on the map, and pictures. Every fact stays on the page; the section links docs/reference/modes.md for each row's bandwidth and handlers. No reference page was made: the text explains why families behave as they do, and the row facts already live in the generated modes.md |
| docs/guide.md#aircraft-data-links | docs/concepts/modes-and-handlers.md#programs-outside-the-node, docs/concepts/modes-and-handlers.md#positions-on-the-map | kept: the programs went to the programs table, `subject.merge` and the `Via` column to the positions section |

## Task 17: field craft

Field craft repeated many operation notes. The repeats were removed; the note holds each fact,
in OPERATING.md, which also carries field craft. Each `dropped` row quotes a token whose note
spells it another way, or a live observation made generic.

| old | new | fate |
|---|---|---|
| docs/agents/field-craft.md#where-to-look | OPERATING.md#origin_lookup, OPERATING.md#knowledge_lookup, OPERATING.md#classify | merged: the `origin_lookup` band form, refusals, remote position (`remote source without a position`) and `bits` events, and the register's `as_of`, `assumptions` and `from_note`, are in the notes; field craft keeps how to report them |
| docs/agents/field-craft.md#where-to-look (the expected level) | OPERATING.md#classify | dropped: `expected.level_dbm`, held by the classify and identify notes as the `expected` reception's `level_dbm`, with "expected about -95 dBm" |
| docs/agents/field-craft.md#decoding-modes | OPERATING.md#job_start | merged: the `unknown` error's `field` and `known` list |
| docs/agents/field-craft.md#decoding-modes (the subject fields) | docs/agents/field-craft.md#decoding-modes | dropped: `{key, name, waterfall, columns, heading, label, track_points, track_min_m}`, now a table with one row per field |
| docs/agents/field-craft.md#more-than-one-decoder-for-a-mode | OPERATING.md#capture_decode, OPERATING.md#running-the-node | merged: `job_context.replay` and `replay: <capture>` are in the capture_decode note; the `handlers/README.md` pointer stays only in the `--handlers-dir` flag |
| docs/agents/field-craft.md#channel-plans | OPERATING.md#channel_plans | merged: `zeta plans`, the channel numbers and naming a channel by its number |
| docs/agents/field-craft.md#channel-plans (the example frequency) | OPERATING.md#channel_plans | dropped: "476.9 MHz", the frequency a channel is not named by; the note says "ch20" |
| docs/agents/field-craft.md#starting-a-whole-plan | OPERATING.md#plan_start, OPERATING.md#channel_plans | merged: groups (`upper40_voice`, `repeater_outputs`) and `attach_error` |
| docs/agents/field-craft.md#starting-a-whole-plan (the worked example) | OPERATING.md#plan_start | dropped: `group: "lower40_voice"` and `plan: "uhf_cb_au"`; the note names the group `lower40_voice`, and its JSON line the plan `uhf_cb_au` |
| docs/agents/field-craft.md#starting-a-named-set | OPERATING.md#set_start | merged: `options[0]` and the null-role conflict |
| docs/agents/field-craft.md#starting-a-named-set (the conflict text) | OPERATING.md#set_start | dropped: `radios.<role>: no free source covers ...; busy: ...`, held by the note in full, with the centre and half-width |
| docs/agents/field-craft.md#listening-to-many-channels | OPERATING.md#mix_start | merged: what a mix takes, holds and plays |
| docs/agents/field-craft.md#listening-to-many-channels (the sources field) | OPERATING.md#mix_start | dropped: `sources: null`, held by the note as "`null`: every source" |
| docs/agents/field-craft.md#sweeping-a-span | OPERATING.md#job_start, OPERATING.md#job_retune, OPERATING.md#source_free, OPERATING.md#running-the-node | merged: the pace, `step_hz`, `usable=F`, the look (`dwell_ms_asked`, `average_asked`, `320 ms`, `8 bits`), `method: stepped`, `context.scan.method`, `context.scan.fallback`, `context.scan.waiting`, `scans_waiting`, the source sweep (`min_hz`, `max_hz`, `bin_hz_min`, `rows_per_s_max`, `--bin-hz`, `16 s`) and its refusals |
| docs/agents/field-craft.md#sweeping-a-span (two field paths) | OPERATING.md#job_start, OPERATING.md#source_list | dropped: `context.scan.rate_hz` and `source_list[].sweeps`, held as the job_start note's `scan.rate_hz` and the source_list note's `sweeps` |
| docs/agents/field-craft.md#watching-analog-video | OPERATING.md#job_attach | merged: `role: composite` and why a composite is not audio |
| docs/agents/field-craft.md#open-decoded-frames-in-wireshark | OPERATING.md#job_attach | merged: the refusals, the `256 MiB` roll and `packet capture does not resume: attach again` |
| docs/agents/field-craft.md#open-decoded-frames-in-wireshark (the comment) | OPERATING.md#job_attach | dropped: `job=<decoder job> handler=<its handler> source=<source> freq_hz=<centre>`, held by the note with `source=<id>` |
| docs/agents/field-craft.md#exploring-an-unknown-signal (the unknown example) | docs/agents/field-craft.md#exploring-an-unknown-signal | dropped: `16 kHz` and `1.0 s`, with the old frequency and distance, which were a live observation and are not quoted here (the public-repository rule); the example now uses invented values in a plausible band, with the same licensee and site placeholders |
| docs/agents/field-craft.md#working-layer-4 | OPERATING.md#bits_start | merged: the chain, its resampling (`8 samples`, `2000 Hz`, `psk_demod`) and its refusals |
| docs/agents/field-craft.md#working-layer-4 (three spellings) | OPERATING.md#bits_start | dropped: `symbol_rate_baud <r> needs <4r> Hz; the capture holds <rate> Hz`, `job_context.bits.shift_hz` and `realtime: true`; the note holds them as `needs <n> Hz`, `job_context.bits`'s `shift_hz` and a replay that "loops, paced" |

## Task 19: the recovery log line

| old | new | fate |
|---|---|---|
| docs/agents/field-craft.md#a-radio-that-comes-back (the log line) | docs/agents/field-craft.md#a-radio-that-comes-back | dropped: `zeta: source <id>: recovered: pin <c>/<bw> Hz, gain <g> dB, <n> jobs relaunched`, which left out the input part; field craft now quotes the format string of `recover.rs`, with `input ch <ch> <antenna>` and `gain auto` |
| docs/guide.md#a-radio-that-comes-back (the log line) | docs/agents/field-craft.md#a-radio-that-comes-back | dropped: `zeta: source <id>: recovered: pin <c>/<bw> Hz, gain <g> dB, <n> jobs relaunched`, the same line without its input part; field craft quotes the corrected line |

## Task 19: the mode rows' host measurements

Task 19 took the build host's measurements out of the mode rows' notes (`modes/*.json`, rendered in
OPERATING.md and docs/reference/modes.md). Each was one host's measurement under its own load, not
a fact about the mode. LTE's note keeps what its measurements showed: the search is slower than
real time, hence `--drop`.

| old | new | fate |
|---|---|---|
| modes/ble_decode.json (the listing bar) | docs/reference/modes.md#ble_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 0.15 of a core and the node 0.29 of a core (load average 12.2 to 8.2, with another build running)" |
| modes/dvbs_ip_decode.json (the listing bar) | docs/reference/modes.md#dvbs_ip_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 1.02 of a core and the node 0.25 of a core (load average 4.3 to 4.1)" |
| modes/dvbs_ip_decode.json (the test carrier) | docs/reference/modes.md#dvbs_ip_decode | dropped: one host's measurement. "Measured with the band 10 MHz wide on OnAir's 5 Msym/s DVB-S2 test carrier carrying GSE", the conditions of the listing bar above |
| modes/gsmr_decode.json (the listing bar) | docs/reference/modes.md#gsmr_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 0.51 of a core and the node 0.08 of a core (load average 6.1 to 4.8)" |
| modes/lorawan_decode.json (the listing bar) | docs/reference/modes.md#lorawan_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 0.24 of a core and the node 0.08 of a core (load average 7.8 to 6.5, with another build running)" |
| modes/lte_decode.json (the listing bar) | docs/reference/modes.md#lte_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 1.08 of a core and the node 0.45 of a core (load average 4.8 to 4.2)" |
| modes/lte_decode.json (the two cells) | docs/reference/modes.md#lte_decode | dropped: one host's measurement. "Measured on OnAir's 5 MHz cell and on its 20 MHz cell (1.08 of a core each, load 4.1 to 4.2), both input at 20 MHz, with `--drop`" |
| modes/lte_decode.json (the search time) | docs/reference/modes.md#lte_decode | dropped: one host's measurement. "about 2.8 s for each 0.2 s of input at 20 MHz on the build host (0.8 s at 4.6 MHz)"; the note says the search is slower than real time |
| modes/lte_decode.json (the blocks decoded) | docs/reference/modes.md#lte_decode | dropped: one host's measurement. "about one in fourteen" blocks decoded under `--drop`; the note says the blocks it has time for |
| modes/lte_decode.json (the replay result) | docs/reference/modes.md#lte_decode | dropped: one host's measurement. "a replay of the row's generated 20 MHz capture (0.9 s, and 7.2 s of it looped) gave one event, the cell whole (MCC, MNC, TAC, cell identity, SIBs 1 to 5), with no input dropped by the wrapper"; the note keeps that a short replay is read from its first 0.2 s block |
| modes/tetra_decode.json (the listing bar) | docs/reference/modes.md#tetra_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 0.10 of a core and the node 0.08 of a core (load average 9.2 to 6.5)" |
| modes/thread_decode.json (the listing bar) | docs/reference/modes.md#thread_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 0.57 of a core and the node 0.28 of a core (load average 5.1 to 4.6, with another build running)" |
| modes/wifi_decode.json (the listing bar) | docs/reference/modes.md#wifi_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 0.46 of a core and the node 0.46 of a core (load average 3.8 to 4.7, with another build running)" |
| modes/wisun_decode.json (the listing bar) | docs/reference/modes.md#wisun_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 0.11 of a core and the node 0.08 of a core (load average 4.7 to 4.4, with another build running)" |
| modes/zigbee_decode.json (the listing bar) | docs/reference/modes.md#zigbee_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 0.58 of a core and the node 0.28 of a core (load average 6.2 to 5.3, with another build running)" |
| modes/zwave_decode.json (the listing bar) | docs/reference/modes.md#zwave_decode | dropped: one host's measurement. "Listing bar:" "measured on the build host (12 cores) through a scratch node's release build, 30 s of the generated capture looping on a file source and fed in real time"; "onair-rx used 0.03 of a core and the node 0.08 of a core (load average 4.4 to 3.8, with another build running)" |

## The final review's fixes

| old | new | fate |
|---|---|---|
| docs/guide.md#exploring-unknown-signals (the store's size) | docs/how-to/identify-an-unknown-signal.md | dropped: "256 MB", now written "256 MiB", the unit `bursts.rs` uses |
| docs/agents/field-craft.md#exploring-an-unknown-signal (the store's size) | docs/agents/field-craft.md | dropped: "256 MB", now written "256 MiB", the unit `bursts.rs` uses |
| docs/guide.md#cli-walkthrough (the drift check) | docs/tutorials/first-node.md | dropped: `zeta operating-guide --check`, a contributor's check, which AGENTS.md gives with the other CI gates |
