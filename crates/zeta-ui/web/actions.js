// actions.js: the one entry table of the page's popup menus. The box menu (#ctx, after a drag on
// the waterfall), a running job's menu (#ctx-outline: its outline's right-click, a long press on
// its tag, or its row's ⋯), a capture's Send to (#ctx-outline too: Explore's row button, plan 44)
// and a job row's audio buttons (agent.js) all draw from it, so a feature adds a row
// here and not a line to each menu. This header says which entries there are, where they sit,
// when they are offered and what each does (its `run` calls menu.js's Menu, the host).
//
// Exports:
//   ACTIONS  the table, in menu order. Each entry:
//     id        the `data-action` of its `.ctx-item` (unique)
//     label     its text: a string, or (ctx) -> string for an entry that reads a state (Denoise
//               on|off, Mute|Unmute in mix)
//     group     the group it sits in: a group id of GROUPS[surface] (the same on every surface),
//               or {box, job} when it differs
//     on        the surfaces it is offered on: "box" (a selection) and/or "job" (a running job),
//               or "capture" (a stored IQ capture: Explore's Send to)
//     job       for an entry that starts a job: {kind, deviation, sideband} (deviation_hz and
//               sideband of its job_start); a Transcribe entry has `twin` instead, the id of the
//               entry whose job it starts before attaching a transcriber
//     applies(ctx) -> bool   whether it is offered (absent: always)
//     disabled(ctx) -> string | null   why it is offered greyed (aria-disabled, the string its
//               title); absent: never
//     section   a heading the entry starts in its group (a `.ctx-sep` before the first entry
//               of a section: the Transcribe twins under the demodulators, a job's band steps
//               under Next); a string, or {box, job} per surface (sectionOf)
//     title(ctx) -> string | null   the hover title of its item (a greyed entry's `disabled` wins)
//     revising(ctx) -> bool   true while the node still revises what the entry says: the item
//               carries the class `revising` (the choice entry while its `choose` runs)
//     elsewhere(ctx) -> bool   true where the entry's data says the selection is not where it
//               fits: it is drawn after its group's fitting entries, under an `elsewhere`
//               heading, fully usable (the decoder rows outside their ranges or widths)
//     keep      true when the menu stays open while it runs (the fitted entries: the fit
//               closes it); every other entry closes the menu first
//     items(ctx) -> [{key, label, title, run(ctx)}]   entries drawn after it, one per element (a
//               plan's named groups)
//     sub(ctx) -> [{key, label, run(ctx), disabled, title}] | null   the entry opens these as
//               its submenu (`.ctx-sub[data-for=<id>]`), each `.ctx-item[data-mode=<key>]`; an
//               element with `disabled` is drawn aria-disabled with `title` (why) and runs
//               nothing; an element's `data` ({name: value}) is set on its item's dataset; an
//               entry whose sub is empty is not offered, and one whose sub answers
//               null is a plain entry (a decoder with one ready handler); subOf(entry, ctx)
//               reads it
//     each(ctx) -> [{key, label, sub, run, disabled}]   the entry stands once per element
//               instead, each `.ctx-item[data-action=<id>][data-mode=<key>]` with the element's
//               label, `sub` (the elements its submenu would answer; null: a plain entry), `run`
//               and `disabled` (a reason greys it, as the entry's own `disabled`); such a
//               submenu's panel is `.ctx-sub[data-for=<id>][data-mode=<key>]` (offered expands it)
//     run(ctx)  what choosing it does
//   GROUPS   per surface, its groups in menu order: [{id, label, direct, prefix}]. A group's
//            only line stands in the first level reading `<label> › <its label>` when the group
//            has `prefix` (Decode › RDS) and its label does not already start so, else its own
//            label. A group's entries open
//            as a submenu at its opener's side (`.ctx-item[data-group=<id>]` reading `label`,
//            its panel `.ctx-sub[data-group=<id>]`); a `direct` group's entries, or a group's
//            only line, stand in the first level instead, and a group with no entry offered is
//            left out
//   action(id) -> the entry, or undefined
//   groupOf(entry, surface) -> the entry's group id on that surface
//   sectionOf(entry, surface) -> the entry's section heading on that surface, or undefined
//   offered(surface, ctx) -> the entries offered on a surface for ctx, in table order (an entry
//            with `each` as its elements)
//   runAction(id, ctx)  runs an entry that applies to ctx (agent.js's row buttons)
//   rowRanges(row), rowMeets(row, sel), rowFits(id, row, sel)   what the box's decoder entries
//            read from modes_list (see Offered)
//   rowMisfit(row, sel, asked = sel.bandwidthHz) -> {need} | {ranges} | null   how a row does
//            not fit a band `sel` ({centerHz, bandwidthHz}) when a job on it asks for `asked`
//            Hz: `need` its narrowest when `asked` is under it (said first), else `ranges`
//            (rowRanges) when `sel` meets none of them; null when it fits. rowFits is it on the
//            entry's jobTuning; the capture surface reads it on the recording as it is (its
//            centre and width: a recording cannot be moved or widened)
//   jobHandler(job, row) -> the entry of `row.handlers` the job runs (its `handler`), or
//            undefined; jobOutputs(job, row) -> the stream kinds the job emits: that handler's
//            `outputs`, else the row's own (a job with no `handler`), [] without a row. A mode's
//            `outputs` are the union over its ready handlers, so a job is judged by its own
//            handler's (the packets entry here, agent.js's audio rule)
//   groupHandlers(job, jobs, row) -> the handler ids a Send to leaves out: those run by the
//            job's group and by any other running, unowned job of its kind on its source and
//            band (a record with no `handler` counts as the row's first); a replay (a record
//            with `replay`) is never one of those
//   packetVia(job, row, jobs) -> how the packets entry captures when the job's own handler
//            gives none: {member} (a running group member whose handler gives packets),
//            {handler, name} (the handler to start beside the job), or null (always for a
//            replay, which nothing is started beside)
//   subOf(entry, ctx) -> the entry's submenu elements, or null
//
// Offered: nothing the node would accept is hidden. Every decoder and demodulator entry is on
// the box menu; a decoder whose row does not fit the selection (rowFits: the width the entry
// asks for on it, jobTuning, at least the row's `min_hz`, else its `bandwidth_hz`, and the box
// meeting one of its `range_hz` spans; a row without ranges fits anywhere; a row the page has
// not read yet, everywhere) is drawn under its group's `elsewhere` heading. A row's ranges say
// where identify tries it, not where it may start. Decode across this band's rows are filtered
// by their width and ranges; the job's own entries by its kind and graph (`applies`).
//
// A ctx is the menu's own (menu.js builds it):
//   box: {surface: "box", host, sel, plan, sets, rows, src}: `host` the Menu (whose methods the
//        runs call), `sel` the selection with its span clamped ({sourceId, centerHz, bandwidthHz,
//        startNs, endNs, clamped}), `plan` the plan in view (an id or null), `sets` set_list's
//        ready sets, `rows` modes_list's rows (null until read), `src` the shown source's
//        source_list record (or undefined)
//   job: {surface: "job", host, job, sel, mute, audio, running, playing, role, play,
//        transcribe}: `job` a job_list record, `sel` its band as a selection on its source (its
//        span the newest painted on the shown source, else null; null without a band), `mute`
//        app.js muteFor(job) ({muted, title, run} or null), `packets` app.js packetsFor(job) (the
//        running packets job taking it, or null), `rows` as in a box's ctx, `playing` whether the page plays it, `audio`
//        whether the job has an audio stream to play (not an attached job, unless a service
//        with sound), `running` whether it
//        runs, `role` the voice to play and transcribe (null: the main stream), `play(job,
//        {role})` and `transcribe(job, {role})` the row's ▶ and Transcribe callbacks (app.js)
//   capture: {surface: "capture", host, capture, sel, rows}: `capture` a capture_list record,
//        `sel` its band as a selection on its source ({sourceId, centerHz, bandwidthHz,
//        startNs, endNs, clamped: false}: the capture's centre, width and span, menu.js
//        captureCtx), `rows` as in a box's ctx
//
// What each entry does (`.ctx-item[data-action]`; its run calls menu.js's Menu). The box's,
// on the selection (`sel`) on the source the waterfall shows:
//   classify   What is this?                  notes "classify: running…", then classify
//                                             {selection}; the layer-1 labels are drawn with
//                                             ov.label at the selection's centre (stacked
//                                             LABEL_STEP_PX apart, or LABEL_FALLBACK_STEP_HZ
//                                             while the band is unknown), the top layer-2
//                                             label one line under the last of them; every
//                                             label is listed in the transcript as
//                                             `L<layer> <name> <confidence>`, then each
//                                             mode decode-to-identify considered as
//                                             `tried <mode> <score> <outcome>`, then the
//                                             register's answer as units.js registerLines
//                                             words it (the verdict with the data's date,
//                                             the band, the top candidates, what the first
//                                             belongs to; an older node without `register`:
//                                             the registerText line), and its `origins`
//                                             light the map (onOrigins)
//   identify   Identify (thorough)            job_start kind=identify, bandwidth_hz at least
//                                             IDENTIFY_MIN_BANDWIDTH_HZ; each `candidate`
//                                             event shows as a ribbon (its `summary`, class
//                                             `candidate`), held by the feed until a poll
//                                             lists the job
//   watch      Watch this band                job_start kind=watch on the selection as is
//   decode_across  Decode across this band…   opens its submenu `.ctx-sub[data-for=
//                                             "decode_across"]` (a click, or the pointer on
//                                             it): one `.ctx-item[data-mode=<id>]` per `ready`
//                                             row of `modes_list` (read once per page, then
//                                             cached) whose band.bandwidth_hz is no wider than
//                                             the selection and whose ranges it meets
//                                             (rowMeets), `Decode <row name> across this
//                                             band`; the entry is left out when none fits.
//                                             Choosing a row: job_start kind=watch on the
//                                             selection as is, then graph_get and graph_put of
//                                             its `detect` node with modes [<id>], persist_ms
//                                             DECODE_ACROSS_PERSIST_MS and width_hz
//                                             DECODE_ACROSS_WIDTH_FIT × the row's width
//                                             ([0.5, 2]: the node's span fit, so the detector's
//                                             ceiling admits every signal the watch would
//                                             decode; plan 31 spec 4.7: two ops, one click)
//   aprs_decode  APRS                        job_start kind=aprs_decode, deviation_hz null
//   pocsag_decode  POCSAG                    job_start kind=pocsag_decode, deviation_hz null,
//                                             bandwidth_hz at least POCSAG_MIN_BANDWIDTH_HZ
//   rds_decode  RDS (FM station data)        job_start kind=rds_decode, deviation_hz null,
//                                             bandwidth_hz at least WFM_MIN_BANDWIDTH_HZ
//   adsb_decode  ADS-B (dump1090)            job_start kind=adsb_decode, deviation_hz null,
//                                             bandwidth_hz always ADSB_BANDWIDTH_HZ (the node
//                                             refuses under 2 MHz; a narrower source answers
//                                             out_of_range, shown in the transcript)
//   acars_decode  ACARS                      job_start kind=acars_decode, deviation_hz null,
//                                             bandwidth_hz at least ACARS_MIN_BANDWIDTH_HZ
//   ble_decode  Bluetooth LE                 the rows with no decoder of their own, which only
//   lorawan_decode  LoRaWAN                  a handler file's entry runs (OnAir's: plan 47),
//   zigbee_decode  Zigbee                    each labelled as its row (`label`): job_start
//   thread_decode  Thread                    kind=<id>, deviation_hz null, bandwidth_hz at
//   zwave_decode  Z-Wave                     least the row's `min_hz`, else its `bandwidth_hz`
//   wifi_decode  Wi-Fi                       (read from the row, as the entries above widen to
//   wisun_decode  Wi-SUN                     their own minimum); offered only when modes_list
//   tetra_decode  TETRA                      lists the row (`applies`; not before the rows are
//   gsmr_decode  GSM-R                       read), and greyed (`disabled`: aria-disabled, its
//   lte_decode  LTE                          title the row's `reason`) while the row is not
//   dvbs_ip_decode  DVB-S IP                 `ready`
//   video      Video                          job_start kind=video_decode at the box's centre
//                                             and width as drawn (never fitted, never a grid);
//                                             greyed (`disabled`: aria-disabled, its title the lease's
//                                             words, videoRefusal) when the shown source's
//                                             max_bandwidth_hz is under the box's width
//   fm_demod   NBFM audio                     job_start kind=fm_demod, deviation_hz 5000
//                                             (fitted first: menu.js Fitting)
//   wfm_demod  FM broadcast audio             job_start kind=wfm_demod, deviation_hz 75000,
//                                             bandwidth_hz at least WFM_MIN_BANDWIDTH_HZ
//                                             (fitted first)
//   am_demod   AM                             job_start kind=am_demod, deviation_hz null
//                                             (fitted first)
//   ssb_usb    SSB (USB)                      job_start kind=ssb_demod, sideband usb, at the
//                                             dial: center_hz = selection centre − 1500,
//                                             bandwidth_hz 6000 (ruling R6; fitted first)
//   ssb_lsb    SSB (LSB)                      likewise, sideband lsb, centre + 1500
//   fm_transcribe   NBFM voice                 the job_start of its twin (fm_demod,
//   wfm_transcribe  FM broadcast               wfm_demod, am_demod, ssb_usb, ssb_lsb: same
//   am_transcribe   AM                         kind, deviation, sideband and tuning), then on
//   ssb_usb_transcribe  SSB (USB)              success attachOp(<its job>): a transcribe job
//   ssb_lsb_transcribe  SSB (LSB)              attached to that demodulator (the twin is
//                                             fitted first, as the twin)
//   measure    Measure job                    job_start kind=measure, deviation_hz null
//                                             (every job_start sends sideband: null unless SSB)
//   scan       Scan this span                 (starts the default look, 20 ms x 1; the job's
//                                             row offers the others: agent.js SCAN_LOOKS) wf.release() (the
//                                             waterfall lets go; the node decides: on a source
//                                             another job holds the scan waits, its row saying
//                                             so), job_start
//                                             kind=scan on the selection's centre and
//                                             bandwidth, then wf.resume() (scan mode when the
//                                             scan runs, else the spectrum job again); in
//                                             sweep mode (a KiwiSDR's tab) it re-aims the
//                                             tab's own scan instead (wf.requestView: a
//                                             job_retune), starting none
//   plan       Start plan…                    shown only when the view's plan policy names a plan
//                                             (mountMenu's `plan()`); puts `plan start <plan>
//                                             fm_demod transcribe` in the command line
//                                             (`command(text)`) and focuses it. After it, one
//                                             `.ctx-item[data-plan-group=<id>]` per named group of
//                                             that plan (plans.js planGroups) but one of data
//                                             channels only (planNoVoice), `Start plan ›
//                                             <group name>`: puts `plan start <plan> fm_demod
//                                             transcribe group <id>` there the same way
//   set        Start set…                     shown only when `sets()` (mountMenu's: set_list's
//                                             entries, read with the jobs) has a `ready` set;
//                                             opens #ctx-set where the menu stood (plan 31
//                                             spec 5.5): `select.set-pick` of the ready sets
//                                             (the first chosen), then per role of the chosen
//                                             set (in its members' order) a
//                                             `select[data-role=<role>]` of every source of
//                                             `sources()` (source_list's records) plus
//                                             "pick" (value "", sent as null), the first
//                                             role on the shown source, the rest "pick";
//                                             Start (`button.start`) sends set_start {set,
//                                             radios, members: null, replace: []} (its line
//                                             counts started, existing, refused and warnings;
//                                             each refusal and warning is noted), Cancel,
//                                             Escape or a press outside close it
//   iq_read    Save selection as SigMF        iq_read {selection}; the transcript shows the path
//   ask        Send to agent                  /ask "Look at <c> Hz, <bw> Hz wide, on <source>,
//                                             from <start> to <end>: what is it?" (naming
//                                             the radio makes it the agent's default)
// A job's (menu.js #ctx-outline, the job's menu), on the job's own source and tuning; Fit and the
// width presets only for a job whose kind is in FIT_KINDS (the node would refuse a decoder's or
// a passthrough's narrowing as often as not), Stop always:
//   fit    Fit to signal   fitJob on the job's source's record (sourceRecord; a wide box or its
//                          own band: see fitJob), then job_retune to fitTuning(...), never wider
//                          than the job except by a plan's width (capped by the capture), its
//                          centre kept in the job's band; a signal that reaches past the job's
//                          band or fills it keeps the job as it is (no retune unless a plan
//                          channel widens it) and the note reads `(<label>, kept: the signal
//                          reaches past the job's band)` or `(<label>, kept: the signal fills the
//                          band)` (an ssb_demod keeps its width and moves its dial,
//                          the sideband read from its graph's ssb_demod node), and once the
//                          retune answered the note `fitted <kind> to <band> (<label>, <rule>)`; no
//                          signal: the note `no signal found in the band; left as it is` (with
//                          the capture-centre clause of menu.js Fitting when the band holds the centre of a
//                          local radio's capture: `no signal found in the band (the capture
//                          centre <mhz> MHz is in the band: the 50 kHz around it are not
//                          measured); left as it is`) and nothing changes. Shares the fit guard
//                          (menu.js Fitting) (entries aria-disabled meanwhile, closing the menu cancels it:
//                          `<kind>: fit cancelled`)
//   w2500 2.5 kHz, w5000 5 kHz, w6250 6.25 kHz, w12500 12.5 kHz, w25000 25 kHz
//                          job_retune to that bandwidth_hz about the same centre_hz
//   denoise Denoise on|off graph_put of the job's own graph with `denoise` flipped on its
//                          demodulator node (nbfm_demod, am_demod, ssb_demod: DENOISE_KINDS;
//                          left out for the others), the entry reading the state it would
//                          switch to; the note `<kind>: denoise on|off`
//   stereo Stereo on|off   the same for `stereo` on a wfm_demod job's wfm_demod node (two
//                          channels, L and R once the pilot locks; left out for the other
//                          kinds); the note `wfm_demod: stereo on|off`
//   mute   Mute in mix     graph_put of the covering mix's own graph with this channel added to
//                          its `muted` (mix.js mixCovering, muteOp; the entry reads `Unmute in
//                          mix` for a muted one, left out when no running mix covers the job's
//                          source); the note `<kind>: muted in mix` / `unmuted in mix`
//   listen Listen          (Next) the row's ▶: play(job, {role}) (app.js toggleAudio), reading
//                          `Stop listening` while the page plays any of its streams, and then
//                          stopping it (app.js); a job with an audio stream, not an
//                          attached one (a service with sound is offered it)
//   transcribe Transcribe  (Next) the row's Transcribe: transcribe(job, {role}), job_attach
//                          kind=transcribe; a running job with audio
//   packets Capture packets  (Next, after Transcribe) job_attach kind=packets on a running job
//                          whose own outputs list `packet` (jobOutputs: the `outputs` of the
//                          handler it runs, from its modes_list row's `handlers`, never the
//                          mode's union; the row's `outputs` for a job with no `handler`:
//                          aprs_decode's built-in and the frame rows), so the node writes its
//                          packets to a pcapng capture (Explore lists it); reads `Stop packet
//                          capture` while a `packets` job takes its input (job_stop on that
//                          job). A job whose handler gives none reads `Capture packets via
//                          <name>` (packetVia): it follows a group member that gives packets
//                          (attach to it, or `Stop packet capture via <name>` while one runs
//                          there), else sends host.sendTo(job, handler, ["packet"]) and attaches
//                          to the job that starts; on a replay (a record with `replay`, plan 44)
//                          only its own handler's packets are offered: nothing starts beside it
//   send_to  Send to ›      (its own group, between Next and Stop) opens, in this order:
//                          one element per handler of the mode that the job's group does not
//                          run (groupHandlers): a ready one starts a sibling (job_start
//                          beside=<job>), another is drawn disabled with its reason as the
//                          title; none for an owned job, a replay (no one's sibling: the node
//                          refuses it) or a mode with one handler.
//                          One per modes_list row whose `rides` names the job's kind or its
//                          row's `builtin` (rds_decode on a wfm_demod or a variant of it) and
//                          that is not attached to it (no record of the row, stopped or failed
//                          aside, with the job as its `input`), by the row's `label`, else its
//                          name (`RDS`): host.attachRider, job_attach kind=<row> job=<id>
//                          language null stream null, the rider drawn under its input in the
//                          Jobs pane; greyed, its title the row's reason while it is not
//                          ready, or `needs <w> kHz, the job's band is <bw> kHz` under the
//                          row's narrowest.
//                          One per demodulator the job's own row rides with (its `rides.with`:
//                          wfm_demod on an rds_decode job running on its own), by that
//                          demodulator's box entry's label (`FM broadcast audio`):
//                          host.startJob(<kind>, sel), the box entry's job_start on the job's
//                          source, centre and band, the job itself left running; left out
//                          while a running, unattached job of that kind sits on the job's
//                          source at its centre, for a replay, and for a kind with no box
//                          entry.
//                          Not offered for an attached job, or with nothing to list
//   Decode ›  a decoder entry whose mode has two or more ready handlers opens `<policy's pick>
//                          (policy)` (no handler sent) then each ready handler by name
//                          (startJob's `handler`)
//   classify, identify, measure, watch  (Next, after Listen and Transcribe under the heading
//                          `On its band`, with no heading when those two are not offered) the
//                          box entries' runs on the job's band (`sel`,
//                          menu.js jobCtx), for a job with a band (not a mix); What is this? only
//                          on the shown source, over its newest JOB_SPAN_NS
//   stop   Stop            job_stop
// A capture's (Explore's `Send to ›` on a capture row, menu.js openCapture; plan 44 calls 16 and
// 17), on the recording as it is, all in the first level:
//   replay   one per `ready` row of modes_list that fits the recording (rowMisfit null), by
//            name, reading the row's name (`data-mode` its id). A row with under two ready
//            handlers and none whose `outputs` list `packet` is a plain entry:
//            host.decodeCapture(capture, row, null, false). Any other opens a submenu:
//            `<pick> (policy)` (no handler), every handler of the mode by name (`data-handler`;
//            one not ready greyed, its reason the title), then `<name> with packets`
//            (`data-handler`, `data-packets="1"`) per ready handler giving `packet`; each runs
//            host.decodeCapture(capture, row, <handler or null>, <packets>)
//   replay_elsewhere  elsewhere   (after them) a submenu of the ready rows that do not fit, by
//            name, each greyed (a recording cannot be moved or widened) and titled why:
//            `needs <narrowest> kHz, the recording is <its width> kHz` or `works <lo>–<hi> MHz`
//            (each of the row's ranges, comma-separated); not offered when every ready row fits

import { DENOISE_KINDS, FIT_KINDS, jobTuning, videoRefusal } from "./menu.js";
import { khzShort, khzText, mhzText } from "./units.js";

// The width presets of a running demodulator's menu, in Hz.
const WIDTHS = [2500, 5000, 6250, 12500, 25000];

export const GROUPS = {
  box: [
    { id: "choice", label: "Start", direct: true },
    { id: "what", label: "What is this?", direct: true },
    { id: "listen", label: "Listen", prefix: true },
    { id: "decode", label: "Decode", prefix: true },
    { id: "measure", label: "Measure" },
    { id: "plans", label: "Plans" },
    { id: "capture", label: "Capture" },
    { id: "agent", label: "Send to agent", direct: true },
  ],
  job: [
    { id: "fit", label: "Fit to signal", direct: true },
    { id: "width", label: "Width" },
    { id: "toggles", label: "Toggles", direct: true },
    { id: "mix", label: "Mix", direct: true },
    { id: "next", label: "Next" },
    { id: "sendto", label: "Send to" },
    { id: "stop", label: "Stop", direct: true },
  ],
  capture: [{ id: "replay", label: "Send to", direct: true }],
};

// The demodulator node of `job` (a job_list record with its graph) that takes `denoise`, or null.
export function denoiseNode(job) {
  const kind = DENOISE_KINDS.get(job.kind);
  if (!kind) return null;
  return ((job.graph && job.graph.nodes) || []).find((n) => n.kind === kind) || null;
}

// The wfm_demod node of a wfm_demod `job`, the one that takes `stereo`, or null.
export function stereoNode(job) {
  if (job.kind !== "wfm_demod") return null;
  return ((job.graph && job.graph.nodes) || []).find((n) => n.kind === "wfm_demod") || null;
}

const fits = (c) => FIT_KINDS.has(c.job.kind);

// A modes_list row's `band.range_hz` as a list of [lo, hi] spans (one span or a list of them),
// or null for anywhere.
export function rowRanges(row) {
  const r = row && row.band ? row.band.range_hz : null;
  if (!Array.isArray(r) || r.length === 0) return null;
  return typeof r[0] === "number" ? [r] : r;
}

// Whether selection `sel`'s band ({centerHz, bandwidthHz}) meets one of `row`'s ranges (a row
// without ranges: anywhere).
export function rowMeets(row, sel) {
  const ranges = rowRanges(row);
  if (ranges === null) return true;
  const lo = sel.centerHz - sel.bandwidthHz / 2;
  const hi = sel.centerHz + sel.bandwidthHz / 2;
  return ranges.some(([a, b]) => lo <= b && hi >= a);
}

// How modes_list row `row` does not fit band `sel` ({centerHz, bandwidthHz}) when a job on it
// asks for `asked` Hz: {need} (the row's narrowest, `min_hz` else `bandwidth_hz` as the node's
// Band::fits, when `asked` is under it), else {ranges} (rowRanges, when `sel` meets none of
// them); null when it fits. A row the page has not read fits.
export function rowMisfit(row, sel, asked = sel.bandwidthHz) {
  if (!row || !row.band) return null;
  const need = row.band.min_hz ?? row.band.bandwidth_hz;
  if (typeof need === "number" && asked < need) return { need };
  return rowMeets(row, sel) ? null : { ranges: rowRanges(row) };
}

// Whether an entry `id` whose job is a modes_list row `row` fits selection `sel`: the width the
// entry asks for on it (menu.js jobTuning: the box as drawn, or widened to what the entry
// needs) is at least the row's narrowest, and the selection meets the row's ranges (rowMisfit).
export function rowFits(id, row, sel) {
  return rowMisfit(row, sel, jobTuning(id, sel, row).bandwidthHz) === null;
}

// The modes_list row of job kind `kind` in ctx (undefined before the rows are read).
// A demodulator row (`role: "demodulator"`) is not a decoder: no entry, packet capture or Send to reads it.
const rowOf = (c, kind) => (c.rows || []).find((r) => r.id === kind && r.role !== "demodulator");

// The handler job `job` (a job_list record) runs, from its mode row `row` (modes_list's, or
// modes_show's as subjects.js keeps it, with `handlers`): the entry whose `id` is the job's
// `handler`; undefined for a job with no `handler`, a row not read yet, or a handler the row
// does not list.
export function jobHandler(job, row) {
  if (!job || job.handler == null || !row) return undefined;
  return (row.handlers || []).find((h) => h.id === job.handler);
}

// The stream kinds `job` emits by its mode row `row`: its own handler's `outputs`
// (jobHandler), not the mode's, which are the union over the mode's ready handlers; the
// mode's `outputs` only for a job with no `handler` or one the row does not list; [] without a
// row. The packets entry and agent.js's audio rule read it.
export function jobOutputs(job, row) {
  if (!row) return [];
  return jobHandler(job, row)?.outputs ?? row.outputs ?? [];
}

// The same band, as a job record's `tuning` says (the lease band).
const sameBand = (a, b) =>
  !!a && !!b && a.center_hz === b.center_hz && a.bandwidth_hz === b.bandwidth_hz;

// Whether `j` is a running decoder job of `job`'s kind on its source (not an attached job,
// not a replay: a recording's decode is no sibling of a live job, plan 44 call 20).
const sibling = (j, job) =>
  j.kind === job.kind &&
  j.source === job.source &&
  !j.input &&
  !j.replay &&
  j.state?.status === "running";

// The handler ids `job` (a job_list record) cannot be sent to, from `jobs` (the last job_list)
// and its mode row `row`: those its group runs (the first job and the jobs sent from it), and
// those of any other running, unowned job of its kind on its source and tuning (the node
// refuses that start as a duplicate). A record with no `handler` counts as the row's first.
export function groupHandlers(job, jobs, row) {
  const first = row?.handlers?.[0]?.id ?? null;
  const g = job.group ?? job.id;
  const ids = new Set();
  const add = (j) => {
    const h = j.handler ?? first;
    if (h != null) ids.add(h);
  };
  add(job);
  for (const j of jobs || []) {
    if (!sibling(j, job)) continue;
    if (j.id === g || j.group === g || (j.owner == null && sameBand(j.tuning, job.tuning))) add(j);
  }
  return [...ids];
}

// How the packets entry captures for `job` when its own handler gives none: `{member}` (a
// running job of its group whose handler gives packets), `{handler, name}` (the handler to start
// beside it: the mode's pick when that gives packets and is free, else the first that does), or
// null.
export function packetVia(job, row, jobs) {
  if (!row || job.replay || jobOutputs(job, row).includes("packet")) return null;
  const g = job.group ?? job.id;
  const member = (jobs || []).find(
    (j) => j.id !== job.id && sibling(j, job) && (j.id === g || j.group === g)
      && jobOutputs(j, row).includes("packet"),
  );
  if (member) return { member };
  const taken = groupHandlers(job, jobs, row);
  const free = (row.handlers || []).filter(
    (h) => h.state === "ready" && (h.outputs || []).includes("packet") && !taken.includes(h.id),
  );
  const pick = free.find((h) => h.id === row.handler) || free[0];
  return pick ? { handler: pick.id, name: pick.name } : null;
}

// The packets entry for ctx `c`: {label, run}, or null when it is not offered.
function packetsEntry(c) {
  const row = rowOf(c, c.job.kind);
  if (c.packets) {
    return { label: "Stop packet capture", run: () => c.host.capturePackets(c.job, c.packets) };
  }
  if (jobOutputs(c.job, row).includes("packet")) {
    return { label: "Capture packets", run: () => c.host.capturePackets(c.job, null) };
  }
  const via = packetVia(c.job, row, c.jobs);
  if (!via) return null;
  if (via.member) {
    // The member's own capture: the entry follows it.
    const m = via.member;
    const name = jobHandler(m, row)?.name ?? m.handler;
    const running = c.host.packetsFor(m);
    return running
      ? { label: `Stop packet capture via ${name}`, run: () => c.host.capturePackets(m, running) }
      : { label: `Capture packets via ${name}`, run: () => c.host.capturePackets(m, null) };
  }
  return {
    label: `Capture packets via ${via.name}`,
    run: async () => {
      const id = await c.host.sendTo(c.job, via.handler, ["packet"]);
      if (id) await c.host.capturePackets({ id }, null);
    },
  };
}

// The Send to submenu's handler elements for ctx `c`: every handler of the job's mode its group
// does not run, in the mode's order; a ready one starts the sibling, another is drawn disabled
// with its reason. None for an owned job or a replay (the node refuses a sibling of either) or
// a mode with one handler.
function siblingsSub(c) {
  const row = rowOf(c, c.job.kind);
  if (c.job.owner != null || c.job.replay || (row?.handlers?.length ?? 0) < 2) return [];
  const taken = groupHandlers(c.job, c.jobs, row);
  return row.handlers
    .filter((h) => !taken.includes(h.id))
    .map((h) =>
      h.state === "ready"
        ? { key: h.id, label: h.name, run: (k) => k.host.sendTo(k.job, h.id) }
        : { key: h.id, label: h.name, disabled: true, title: h.reason },
    );
}

// The Send to submenu's elements for ctx `c` (a running job that is not attached): its mode's
// other handlers (siblingsSub), the rows that ride with it (riders), then the demodulators its
// own row rides with (ridden).
function sendToSub(c) {
  return [...siblingsSub(c), ...riders(c), ...ridden(c)];
}

// A job's band as usable for its next steps: a tuning with a width (a mix has none).
const banded = (c) => {
  const t = c.job.tuning;
  return c.job.kind !== "mix" && !!t && Number.isFinite(t.center_hz)
    && Number.isFinite(t.bandwidth_hz) && t.bandwidth_hz > 0 && !!c.sel;
};
// The choice entry's label while the node has not answered yet.
const CHOOSING = "Choosing a job here…";
// The choice entry's label: `Choosing a job here…` until the node's first answer, then `Start
// <kind> here: <width> kHz<params> · <row name>` (` (not proved)` for a best-guess decoder),
// <params> the parameters Start sends, as the answer's job holds them (`, <d> kHz deviation`
// for `deviation_hz`, `, USB` or `, LSB` for `sideband`, nothing else), or `Can't tell:
// <reason>`, followed by `; trying <rows>` while the menu's choose runs with rows in
// `could_prove` (an `unknown` box's rows, spec 49.4). A job that attaches riders (its
// `attach`: a demodulator its rider proved, spec 49.3) adds ` + <rider> (<summary>)` for
// each (ridersText: the rider row's `label`, else its name).
function choiceLabel(c) {
  const ch = c.choice;
  if (ch == null) return CHOOSING;
  if (!ch?.job) {
    const why = `Can't tell: ${ch?.reason ?? "no job fits"}`;
    const rows = ch?.could_prove ?? [];
    return c.revising === true && rows.length > 0 ? `${why}; trying ${rows.join(", ")}` : why;
  }
  const row = (c.rows || []).find((r) => r.id === ch.row);
  const guess = !isDemod(c, ch.job.kind) && ch.settled === "best_guess" ? " (not proved)" : "";
  return `Start ${ch.job.kind} here: ${khzText(ch.job.bandwidth_hz)} kHz${paramsText(ch.job)} · `
    + `${row?.name ?? ch.row}${guess}${ridersText(c, ch)}`;
}

// A rider row's name on the page: its short `label` (`RDS`), else its `name` (an older node's
// rows have no label).
const riderName = (r) => (r.label ? r.label : r.name);

// The riders a choice's job attaches (its `attach`, spec 49.3), as the label words them: ` +
// <rider name> (<summary>)` each (riderName), the summary from the answer's `decode <row>:
// <summary>` evidence line (none: no parentheses); "" for none.
function ridersText(c, ch) {
  return (ch.job.attach ?? []).map((id) => {
    const row = (c.rows || []).find((r) => r.id === id);
    const name = row ? riderName(row) : id;
    const lead = `decode ${id}: `;
    const line = (ch.evidence ?? []).find((e) => typeof e === "string" && e.startsWith(lead));
    return ` + ${name}${line ? ` (${line.slice(lead.length)})` : ""}`;
  }).join("");
}

// The parameters of a choice's job that Start sends (menu.js startChoice), as the label words
// them: `, <d> kHz deviation`, `, USB` or `, LSB`; "" for none.
function paramsText(j) {
  const p = j.params ?? {};
  let out = "";
  if (Number.isFinite(p.deviation_hz)) out += `, ${khzShort(p.deviation_hz)} kHz deviation`;
  if (typeof p.sideband === "string") out += `, ${p.sideband.toUpperCase()}`;
  return out;
}

// The node's note for a row the trial budget left unstarted (choose.rs OVER_BUDGET).
const OVER_BUDGET = "not tried: budget";

// The rows a step 2 that ran replayed, as cli.rs step_two_rows: `could_prove` but those
// noted OVER_BUDGET; all of them when step 3 ran (it had budget left, so step 2 left none
// unstarted) or when every row has the note (step 3 noted those step 2 replayed).
function stepTwoRows(ch) {
  const all = ch.could_prove ?? [];
  if ((ch.steps_run ?? []).includes(3)) return all;
  const over = (row) => (ch.not_tried ?? []).some((n) => n.row === row && n.reason === OVER_BUDGET);
  const started = all.filter((row) => !over(row));
  return started.length > 0 ? started : all;
}

// What a choice's step 2 did, as `zeta classify` words it (cli.rs step_two_line): `step 2:
// <rows>, no frame` (the rows it replayed, stepTwoRows) when it ran and did not settle the
// answer, `step 2 did not run: <reason>` when it did not and `not_tried` says why (its
// row-less note); null otherwise, and first null when under two steps ran and every
// `not_tried` entry names a row, as the CLI's guard.
function stepTwoLine(ch) {
  const steps = ch.steps_run ?? [];
  if (steps.length < 2 && (ch.not_tried ?? []).every((n) => n.row != null)) return null;
  if (steps.includes(2)) {
    return ch.step !== 2 ? `step 2: ${stepTwoRows(ch).join(", ")}, no frame` : null;
  }
  const why = (ch.not_tried ?? []).find((n) => n.row == null);
  return why ? `step 2 did not run: ${why.reason.replace(/^not tried: /, "")}` : null;
}

// The choice entry's hover title: the runner-up, then what step 2 did, a line each.
function choiceTitle(c) {
  const ch = c.choice;
  if (ch == null) return null;
  const alt = ch.runner_up;
  const lines = [
    alt ? `runner-up: ${alt.job.kind} ${khzText(alt.job.bandwidth_hz)} kHz` : null,
    stepTwoLine(ch),
  ].filter((x) => x !== null);
  return lines.length > 0 ? lines.join("\n") : null;
}

// Why the choice entry is greyed: still choosing, or the reason the node cannot tell, then
// what step 2 did (stepTwoLine), a line each (the greyed reason is the entry's hover title).
function choiceRefusal(c) {
  const ch = c.choice;
  if (ch == null) return "the node is still choosing";
  if (ch.job) return null;
  return [ch.reason ?? "no job fits", stepTwoLine(ch)].filter((x) => x !== null).join("\n");
}

// Whether `kind` is a demodulator row (`role: "demodulator"` in modes_list: the four built-in
// ones and an operator's variant such as fm_narrow).
const isDemod = (c, kind) => (c.rows || []).some((r) => r.id === kind && r.role === "demodulator");

// The Listen entry of ctx `c`'s chosen demodulator (null: the choice is no demodulator; a
// variant row has no Listen entry of its own, so none leads).
function chosenListenId(c) {
  const j = c.choice?.job;
  if (!j || !isDemod(c, j.kind)) return null;
  if (j.kind === "ssb_demod") return j.params?.sideband === "lsb" ? "ssb_lsb" : "ssb_usb";
  return j.kind;
}

// The riders a running job's Send to offers (spec 49.3): modes_list's rows whose `rides.with`
// names the job's kind or the built-in kind its row runs (its `builtin`: a variant of
// wfm_demod is ridden as wfm_demod is), not already attached to it (a record of the row whose
// `input` is the job, in any state but stopped or failed), each by its name (riderName),
// attached by host.attachRider; greyed with the row's reason while it is not ready, or with
// the width when the job's band is under the row's narrowest (`min_hz`, else `bandwidth_hz`:
// the node refuses it).
function riders(c) {
  const job = c.job;
  const ended = (j) => j.state?.status === "stopped" || j.state?.status === "failed";
  const on = (r) => (c.jobs || []).some((j) => j.kind === r.id && j.input === job.id && !ended(j));
  const kinds = [job.kind, (c.rows || []).find((r) => r.id === job.kind)?.builtin]
    .filter((k) => typeof k === "string");
  const bw = job.tuning?.bandwidth_hz;
  return (c.rows || [])
    .filter((r) => (r.rides?.with ?? []).some((k) => kinds.includes(k)) && !on(r))
    .map((r) => {
      const need = r.band?.min_hz ?? r.band?.bandwidth_hz;
      const narrow = Number.isFinite(need) && Number.isFinite(bw) && bw < need
        ? `needs ${khzText(need)} kHz, the job's band is ${khzText(bw)} kHz` : null;
      const why = r.state !== "ready" ? (r.reason ?? r.state) : narrow;
      return why != null
        ? { key: r.id, label: riderName(r), disabled: true, title: why }
        : { key: r.id, label: riderName(r), run: (k) => k.host.attachRider(k.job, r.id) };
    });
}

// The demodulators a job's Send to offers: each kind its own row rides with (`rides.with`)
// that the box menu has a demodulator entry for, by that entry's label, started by
// host.startJob as that entry starts it on the job's band (`sel`: its source, centre and
// width), the job itself left running. None for a replay (its band is a recording's) or a job
// with no band; a kind is left out while a running, unattached job of it sits on the job's
// source at its centre.
function ridden(c) {
  const job = c.job;
  if (job.replay || !c.sel) return [];
  const there = (kind) => (c.jobs || []).some((j) =>
    j.kind === kind && j.source === job.source && !j.input
    && j.state?.status === "running" && j.tuning?.center_hz === job.tuning.center_hz);
  const withKinds = (c.rows || []).find((r) => r.id === job.kind)?.rides?.with ?? [];
  return withKinds
    .map((kind) => ACTIONS.find((a) => a.group === "listen" && !a.twin && a.id === kind))
    .filter((a) => a && !there(a.id))
    .map((a) => ({ key: a.id, label: a.label, run: (k) => k.host.startJob(a.id, k.sel) }));
}

const start = (id) => (c) => c.host.startJob(id, c.sel);
const fitted = (id) => (c) => c.host.fitAndStart(id, c.sel);
const job = (kind, deviation = null, sideband = null) => ({ kind, deviation, sideband });

// A decoder entry: a job started on the selection as its tuning says (menu.js jobTuning).
// Always offered (the node starts a row anywhere); `elsewhere` where its row says the selection
// is not where it fits (rowFits).
const decoder = (id, label, kind = id) => ({
  id, label, group: "decode", on: ["box"], job: job(kind), run: start(id),
  elsewhere: (c) => !rowFits(id, rowOf(c, kind), c.sel),
  sub: (c) => decoderHandlers(id, rowOf(c, kind)),
});
// The decoder entry of a row with no decoder of its own, which only a handler file's entry
// runs (plan 47: the rows OnAir alone decodes): offered only when modes_list lists the row,
// and greyed, titled with the row's `reason`, while the row is not ready. Its job's band is
// widened to the row's narrowest (`rowMin`, menu.js jobTuning).
const handled = (id, label) => ({
  ...decoder(id, label),
  rowMin: true,
  applies: (c) => rowOf(c, id) !== undefined,
  disabled: (c) => {
    const row = rowOf(c, id);
    return row && row.state !== "ready" ? (row.reason ?? row.state) : null;
  },
});
// A decoder entry's submenu: the mode's ready handlers, the policy's pick first; null (a plain
// entry) with fewer than two.
function decoderHandlers(id, row) {
  const ready = (row?.handlers || []).filter((h) => h.state === "ready");
  if (ready.length < 2) return null;
  return handlerSub(row, (c, handler) => c.host.startJob(id, c.sel, undefined, handler));
}

const givesPackets = (h) => (h.outputs || []).includes("packet");

// A mode row's handlers as a submenu, each element running `run(ctx, handler, packets)`:
// `<pick> (policy)` (handler null: the policy picks), then each ready handler by name
// (`data-handler`); with `all`, every handler, one not ready greyed with its reason; with
// `packets`, after them `<name> with packets` (`data-packets="1"`) for each ready handler whose
// outputs list `packet`.
function handlerSub(row, run, { all = false, packets = false } = {}) {
  const handlers = row.handlers || [];
  const ready = handlers.filter((h) => h.state === "ready");
  const pick = ready.find((h) => h.id === row.handler);
  return [
    { key: "policy", label: `${pick ? pick.name : row.handler} (policy)`, run: (c) => run(c, null, false) },
    ...(all ? handlers : ready).map((h) =>
      h.state === "ready"
        ? { key: h.id, label: h.name, data: { handler: h.id }, run: (c) => run(c, h.id, false) }
        : { key: h.id, label: h.name, data: { handler: h.id }, disabled: true, title: h.reason },
    ),
    ...(packets ? ready.filter(givesPackets) : []).map((h) => ({
      key: `${h.id}:packets`,
      label: `${h.name} with packets`,
      data: { handler: h.id, packets: "1" },
      run: (c) => run(c, h.id, true),
    })),
  ];
}

// The capture surface's rows: modes_list's ready ones, by name, each with how it does not fit
// the recording (rowMisfit on the capture's centre and width as they are; null: it fits).
const replayRows = (c) =>
  (c.rows || [])
    .filter((r) => r.state === "ready" && r.role !== "demodulator")
    .sort((a, b) => a.name.localeCompare(b.name))
    .map((row) => ({ row, misfit: rowMisfit(row, c.sel) }));

// A replay entry's submenu, or null for a plain entry (see the header).
function replaySub(row) {
  const ready = (row.handlers || []).filter((h) => h.state === "ready");
  if (ready.length < 2 && !ready.some(givesPackets)) return null;
  return handlerSub(
    row,
    (c, handler, packets) => c.host.decodeCapture(c.capture, row, handler, packets),
    { all: true, packets: true },
  );
}

// Why a ready row that does not fit recording `sel` is greyed (`m` its rowMisfit).
function misfitText(m, sel) {
  if (m.need !== undefined) {
    return `needs ${khzText(m.need)} kHz, the recording is ${khzText(sel.bandwidthHz)} kHz`;
  }
  return `works ${m.ranges.map(([a, b]) => `${mhzText(a)}–${mhzText(b)}`).join(", ")} MHz`;
}
// A demodulator entry: fitted to the signal first. Always offered: a demodulator has no row to
// read a width from.
const demod = (id, label, j) => ({
  id, label, group: "listen", on: ["box"], job: j, keep: true, run: fitted(id),
});
// A demodulator's Transcribe twin: the twin's job, then a transcriber attached to it.
const twin = (id, label, of) => ({
  id, label, group: "listen", section: "Transcribe", on: ["box"], twin: of, keep: true,
  run: fitted(id),
});

export const ACTIONS = [
  // A job's first next steps (the row's ▶ and Transcribe), before its band steps' heading.
  {
    id: "listen", group: "next", on: ["job"],
    label: (c) => (c.playing ? "Stop listening" : "Listen"),
    applies: (c) => c.audio,
    run: (c) => c.play(c.job, { role: c.role }),
  },
  {
    id: "transcribe", label: "Transcribe", group: "next", on: ["job"],
    applies: (c) => c.audio && c.running,
    run: (c) => c.transcribe(c.job, { role: c.role }),
  },
  // On a job: its band over the newest span of its source, which the page has only for the
  // shown source (menu.js jobCtx).
  // The node's choice for the box (menu.js Menu.pursueChoice: a transient `choose` job's
  // answers, pending until the first): the job it would start, or why it cannot tell.
  {
    id: "choice_start", label: choiceLabel, group: "choice", on: ["box"],
    title: choiceTitle,
    revising: (c) => c.revising === true,
    applies: (c) => c.choice != null || c.revising === true,
    disabled: choiceRefusal,
    run: (c) => c.host.startChoice(c.choice, c.sel),
  },
  {
    id: "classify", label: "What is this?", group: { box: "what", job: "next" }, on: ["box", "job"],
    section: { job: "On its band" },
    applies: (c) => c.surface === "box" || (banded(c) && c.sel.startNs !== null),
    run: (c) => c.host.classify(c.sel),
  },
  {
    id: "packets", group: "next", on: ["job"],
    label: (c) => packetsEntry(c)?.label ?? "Capture packets",
    applies: (c) => c.running && !c.job.input && packetsEntry(c) !== null,
    run: (c) => packetsEntry(c).run(),
  },
  {
    id: "send_to", label: "Send to", group: "sendto", on: ["job"],
    applies: (c) => c.running && !c.job.input,
    sub: sendToSub,
  },
  demod("fm_demod", "NBFM audio", job("fm_demod", 5000)),
  demod("wfm_demod", "FM broadcast audio", job("wfm_demod", 75000)),
  demod("am_demod", "AM", job("am_demod")),
  demod("ssb_usb", "SSB (USB)", job("ssb_demod", null, "usb")),
  demod("ssb_lsb", "SSB (LSB)", job("ssb_demod", null, "lsb")),
  twin("fm_transcribe", "NBFM voice", "fm_demod"),
  twin("wfm_transcribe", "FM broadcast", "wfm_demod"),
  twin("am_transcribe", "AM", "am_demod"),
  twin("ssb_usb_transcribe", "SSB (USB)", "ssb_usb"),
  twin("ssb_lsb_transcribe", "SSB (LSB)", "ssb_lsb"),
  decoder("aprs_decode", "APRS"),
  decoder("pocsag_decode", "POCSAG"),
  decoder("rds_decode", "RDS (FM station data)"),
  decoder("adsb_decode", "ADS-B (dump1090)"),
  decoder("acars_decode", "ACARS"),
  handled("ble_decode", "Bluetooth LE"),
  handled("lorawan_decode", "LoRaWAN"),
  handled("zigbee_decode", "Zigbee"),
  handled("thread_decode", "Thread"),
  handled("zwave_decode", "Z-Wave"),
  handled("wifi_decode", "Wi-Fi"),
  handled("wisun_decode", "Wi-SUN"),
  handled("tetra_decode", "TETRA"),
  handled("gsmr_decode", "GSM-R"),
  handled("lte_decode", "LTE"),
  handled("dvbs_ip_decode", "DVB-S IP"),
  {
    ...decoder("video", "Video", "video_decode"),
    disabled: (c) => videoRefusal(c.src, c.sel.bandwidthHz),
  },
  {
    id: "decode_across", label: "Decode across this band…", group: "decode", on: ["box"],
    // The ready rows no wider than the selection whose ranges it meets.
    sub: (c) =>
      (c.rows || [])
        .filter((r) => r.state === "ready" && r.role !== "demodulator" && typeof r.band?.bandwidth_hz === "number"
          && r.band.bandwidth_hz <= c.sel.bandwidthHz && rowMeets(r, c.sel))
        .map((row) => ({
          key: row.id,
          label: `Decode ${row.name} across this band`,
          run: (k) => k.host.decodeAcross(row, k.sel),
        })),
  },
  // On a job (its next steps): the same run on the job's band as the selection.
  {
    id: "identify", label: "Identify (thorough)", group: { box: "measure", job: "next" },
    on: ["box", "job"], job: job("identify"), run: start("identify"), section: { job: "On its band" }, applies: (c) => c.surface === "box" || banded(c),
  },
  {
    id: "watch", label: "Watch this band", group: { box: "measure", job: "next" },
    on: ["box", "job"], job: job("watch"), run: start("watch"), section: { job: "On its band" }, applies: (c) => c.surface === "box" || banded(c),
  },
  {
    id: "measure", label: "Measure job", group: { box: "measure", job: "next" },
    on: ["box", "job"], job: job("measure"), run: start("measure"), section: { job: "On its band" }, applies: (c) => c.surface === "box" || banded(c),
  },
  { id: "scan", label: "Scan this span", group: "measure", on: ["box"], run: (c) => c.host.scan(c.sel) },
  {
    id: "plan", label: "Start plan…", group: "plans", on: ["box"],
    applies: (c) => c.plan !== null,
    run: (c) => c.host.command(`plan start ${c.plan} fm_demod transcribe`),
    // One per named group of the plan but for a group of data channels only.
    items: (c) =>
      c.host.planGroupsOf(c.plan).map((g) => ({
        key: g.id,
        label: `Start plan › ${g.name}`,
        title: `${c.plan} channels ${g.channels.join(", ")}`,
        run: (k) => k.host.command(`plan start ${c.plan} fm_demod transcribe group ${g.id}`),
      })),
  },
  {
    id: "set", label: "Start set…", group: "plans", on: ["box"],
    applies: (c) => c.sets.length > 0, run: (c) => c.host.openSet(c.sel.sourceId),
  },
  {
    id: "capture", label: "Capture bursts", group: "capture", on: ["box"],
    job: job("capture"), keep: true, run: fitted("capture"),
  },
  { id: "iq_read", label: "Save selection as SigMF", group: "capture", on: ["box"], run: (c) => c.host.iqRead(c.sel) },
  { id: "ask", label: "Send to agent", group: "agent", on: ["box"], run: (c) => c.host.askAbout(c.sel) },

  // A capture's Send to: the recording replayed into a mode's handler (plan 44).
  {
    id: "replay", group: "replay", on: ["capture"],
    each: (c) =>
      replayRows(c)
        .filter((x) => x.misfit === null)
        .map(({ row }) => ({
          key: row.id,
          label: row.name,
          sub: replaySub(row),
          run: (k) => k.host.decodeCapture(k.capture, row, null, false),
        })),
  },
  {
    id: "replay_elsewhere", label: "elsewhere", group: "replay", on: ["capture"],
    sub: (c) =>
      replayRows(c)
        .filter((x) => x.misfit !== null)
        .map(({ row, misfit }) => ({
          key: row.id, label: row.name, disabled: true, title: misfitText(misfit, c.sel),
        })),
  },

  // A running job's own entries.
  {
    id: "fit", label: "Fit to signal", group: "fit", on: ["job"], applies: fits, keep: true,
    run: (c) => c.host.fitOutline(c.job),
  },
  ...WIDTHS.map((hz) => ({
    id: `w${hz}`,
    label: `${hz / 1000} kHz`,
    group: "width",
    on: ["job"],
    applies: fits,
    run: (c) => c.host.retuneWidth(c.job, hz),
  })),
  {
    id: "denoise", group: "toggles", on: ["job"],
    label: (c) => (denoiseNode(c.job)?.params?.denoise ? "Denoise off" : "Denoise on"),
    applies: (c) => denoiseNode(c.job) !== null,
    run: (c) => c.host.toggle(c.job, denoiseNode(c.job), "denoise"),
  },
  {
    id: "stereo", group: "toggles", on: ["job"],
    label: (c) => (stereoNode(c.job)?.params?.stereo ? "Stereo off" : "Stereo on"),
    applies: (c) => stereoNode(c.job) !== null,
    run: (c) => c.host.toggle(c.job, stereoNode(c.job), "stereo"),
  },
  {
    id: "mute", group: "mix", on: ["job"],
    label: (c) => (c.mute && c.mute.muted ? "Unmute in mix" : "Mute in mix"),
    applies: (c) => c.mute !== null,
    run: (c) => c.host.mute(c.job),
  },
  { id: "stop", label: "Stop", group: "stop", on: ["job"], run: (c) => c.host.stopJob(c.job) },
];

const BY_ID = new Map(ACTIONS.map((a) => [a.id, a]));

export function action(id) {
  return BY_ID.get(id);
}

export function groupOf(entry, surface) {
  return typeof entry.group === "string" ? entry.group : entry.group[surface];
}

export function sectionOf(entry, surface) {
  return typeof entry.section === "object" && entry.section !== null
    ? entry.section[surface]
    : entry.section;
}

// Whether `entry` is offered for ctx: on its surface, applying, and with a non-empty submenu.
function isOffered(entry, ctx) {
  if (!entry.on.includes(ctx.surface)) return false;
  if (entry.applies && !entry.applies(ctx)) return false;
  const sub = subOf(entry, ctx);
  if (sub && sub.length === 0) return false;
  return true;
}

// The submenu elements of `entry` for ctx, or null when it has none now (no `sub`, or its `sub`
// answers null: a decoder with one ready handler is a plain entry).
export function subOf(entry, ctx) {
  return entry.sub ? entry.sub(ctx) : null;
}

// An entry with `each` as its element `x`: x's label, submenu and run, marked with x's key as
// `mode`.
// An element's `disabled` (a reason) greys it, as an entry's `disabled` does.
const expand = (entry, x) => ({
  ...entry, each: undefined, mode: x.key, label: x.label, sub: () => x.sub ?? null, run: x.run,
  ...(x.disabled != null ? { disabled: () => x.disabled } : {}),
});

export function offered(surface, ctx) {
  const c = { ...ctx, surface };
  const list = ACTIONS.flatMap((a) =>
    a.each ? (a.on.includes(surface) ? a.each(c).map((x) => expand(a, x)) : []) : [a],
  ).filter((a) => isOffered(a, c));
  // The box's Listen group leads with the chosen demodulator (before the first demodulator,
  // ahead of the Transcribe twins).
  const chosen = surface === "box" ? list.findIndex((e) => e.id === chosenListenId(c)) : -1;
  const first = list.findIndex((e) => groupOf(e, surface) === "listen" && !e.twin);
  if (chosen > first && first >= 0) list.splice(first, 0, ...list.splice(chosen, 1));
  return list;
}

export function runAction(id, ctx) {
  const entry = action(id);
  // An entry with `each` runs only as one of its elements (offered).
  if (!entry || entry.each || !isOffered(entry, ctx)) return undefined;
  return entry.run(ctx);
}
