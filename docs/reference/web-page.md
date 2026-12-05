# The web page

This page describes the web page a serving node offers: its layouts, the waterfall, the view settings and the menus.

## Opening the page

`zeta serve --listen` also serves a web app at `http://HOST:PORT/ui/` (`/` redirects there). It
is plain JavaScript embedded in the binary, a client of the same HTTP and websocket API as
everything else: no build step, nothing fetched from elsewhere. It needs Chrome 120, Firefox 117 or Safari 17.2 or later. The page asks for the node's
secret once and keeps it in the tab's `sessionStorage`; a wrong secret shows "secret rejected"
and opens nothing, and a secret the node later rejects (a restart with a new one) returns to the
box.

```bash
ZETA_SECRET=correct-horse-battery ./target/debug/zeta --state-dir scratch/state6 \
    --source-file tone=scratch/fx/tone.sigmf-meta --source-file aprs=scratch/fx/aprs.sigmf-meta \
    serve --listen 127.0.0.1:7979 --llm-url http://127.0.0.1:8080 --llm-model gemma-4-12b
# then open http://127.0.0.1:7979/ui/ and paste the secret
```

## Layouts

The page picks its layout from the viewport width (`?footprint=wide|narrow` forces one):

- Wide (700 px and up): source tabs along the top, one per `source_list` entry; the waterfall
  for the selected source, newest column at the right, frequency vertical; on the side the
  transcript and the job list, each folding on its header bar (the Jobs header shows the
  running-job count); along the bottom the command line (Ctrl-K) and the microphone. The default
  `console` theme frames the page in elbow-and-bar chrome and the selected source's tab bar
  carries its live pin, rate, overflows, gain, holders and bank from `source_list` (in `plain`
  they sit in the tab's tooltip).
- Narrow (under 700 px, a phone): the waterfall takes the screen. The transcript and job
  list move into a drawer behind ☰, and the agent's answers also appear as ribbons on the
  waterfall. The rail is 14 px of thin segments there; a tap expands one for 3 s.

## The waterfall and its scans

The page's own `spectrum` job is elastic: it never blocks another job from taking the radio and
follows every retune, so the waterfall is never the reason a conflict appears. A job started inside
the capture it shows runs on that capture without a retune, so a demodulator started from the page
does not shrink the view; one outside it retunes the radio and the page's job follows. A conflict the page
meets offers "stop <kind> <id> and retry" (on a pinned source, `unpin <src> and retry`). Finished rows leave the job list after a while.

Two layers sit in the waterfall: the fine capture of the source, and, when the view is zoomed out
past it, a coarse layer from an automatic `scan` drawn underneath. A tab's scan runs on its own
radio: under `scanner auto` the shown source scans for itself when no job or pin holds it, and
another radio is never borrowed, so what a tab shows, selects and starts is always its own
source's. `view set scanner <id>` names another source as this tab's scanner (a second radio with
a wider tune range, or a file source with `--source-file ID=PATH,tune_min_hz=N,tune_max_hz=M`):
the coarse rows are then that source's, while selections and jobs stay the shown source's. Rigid bands are outlined. The scan is started about 300 ms after the last zoom
or pan, spans the visible range clamped to the scanner's tune range, is replaced when the span
changes and stopped when the view returns inside the fine capture. A scan the page did not start
is never touched.

On a free radio (nothing but scans holding it) with no other source to scan the view, the page's
scan runs on the radio itself, and the view stays yours: the wheel, a drag on the axis and the
`#band` form show the band asked at once, stopping only at the radio's tune range, with the rows
already painted drawn on it. The wheel keeps the frequency under the pointer where it is, zooming
in and out, so zooming back out with the pointer at the centre widens the view around where you
are now, not around an earlier view. About 300 ms after the last change the page moves what feeds
the view: a band one capture holds stops the page's scan and retunes the radio there; a wider one
replaces the scan with one over the new band, and its rows replace the old as they arrive. A scan
someone else started on the shown radio is followed as it is: a gesture past its span stays
inside it, with `view: the waterfall follows scan <id>, which this page did not start; …` in the
transcript.

A source that sweeps for itself (one with `capabilities.sweep`, such as a KiwiSDR) shows its own
waterfall in its tab, live. The page starts a `scan` with `method: source` of its own over the
whole sweep range (0-30 MHz on a Kiwi), asked as one view so the rows come at the source's frame
rate, about 23 a second on a Kiwi. It starts no spectrum job on the 12 kHz IQ channel; a
demodulator on that channel keeps its outline as usual. The wheel, a drag on the axis and the
`#band` form move the view at once, with the rows already painted stretched onto it, and a moment
after the last change the page re-aims its scan there with `job_retune` on the same job: no new
connection, and the new rows replace the stretched ones as they arrive. The view stops at the
edges of the sweep range and at the source's finest view. A sweep takes no lease, so a job on
the radio never blocks these moves. Leaving the tab stops the page's scan. A scan someone else
started on the source is followed as it is, and the page's own comes back when it ends. The
jobs list tags the page's scan `source`; the coarse-and-fast look is not offered for it, because
a source's own sweep has no sample depth to choose.

A pinned source's band is outlined, its source tab carries a `pin` tag (`.tag.pin`) and the pin is
counted as a holder there. The command
line takes `source pin --center-hz N --bandwidth-hz N [--replace ID]`, `source unpin` and `source
gain DB|auto` for the selected source. A `fm_demod`/`am_demod` row whose channel is idle shows a
`squelch` tag.

## View settings

View policies shape this, set from the command line and kept for the browser (its `localStorage`, under `zeta.view_policies`): a new tab starts from what was set, and a change in one tab applies in the other open tabs at once. The ones about what a tab is looking at stay per tab, in its `sessionStorage`: `follow`, `scanner`, `plan`, `main`, `map`, `pane` and `subjects`. A page from before this split kept every policy per tab: the first tab of the newer page to load brings its own look and layout into the shared store, and every tab after it takes that store.

| Key | Values (default first) |
|---|---|
| `follow` | `target` (ease to a new capture over about 400 ms), `free` |
| `zoom_out` | `scan`, `none` |
| `auto_scan_stop` | `inside` (stop when back inside the capture), `keep` |
| `finished_rows_s` | seconds a finished job stays listed, `60`; `0` never shows them |
| `scanner` | `auto` (the shown source, when nothing holds it), or a source id (that source scans for this tab) |
| `theme` | a ready theme's id, set on `<html data-theme>`: the built-ins `console` (default), `plain` (tags on the outlines, level ribbons), `cyberpunk`, `terminal`, `psytrance`, `vibecoder` (the light one), and any operator theme in `--themes-dir` (`zeta themes list`; [Themes](themes.md) is the author's guide) |
| `side` | `both`, `transcript`, `jobs`, `none`: which of the side panes show |
| `dock` | `auto` (the theme's `layout.dock`, else `bottom`), `bottom` (the selected pane under the waterfall or map), `right` (the selected pane as a third folding section of the side column) |
| `main` | `rf` (the waterfall), `map` (the Map tab's map in its place) |
| `map` | an alias of `main`: `on` sets `main map`, `off` sets `main rf` |
| `subjects` | `auto` (the Subjects tab shows while a running job's row has table columns), `on`, `off` |
| `subject_dim_s` | seconds of silence before a subject dims, `60` |
| `subject_drop_s` | seconds of silence before a subject goes from the table and the map, `300` |
| `origin_fade_s` | seconds over which a lit site's brightness falls to nothing after its signal was last active, `300` |
| `map_tiles` | `auto` (the theme's `layout.map_tiles`, else `osm-dark` under a dark theme and `osm` under a light one), `osm`, `osm-dark`, `opentopo`, `esri-street`, `esri-imagery` |
| `dir` | `auto` (the browser's own direction), `ltr`, `rtl`: the text direction of the page (`<html dir>`). It mirrors the frame (the side column, the rail and axis, the tab strips, menus' alignment); frequency stays vertical on the waterfall, and the side time runs from is `time_flow`'s |
| `time_flow` | `right` (the newest column on the right, the waterfall scrolling and ribbons drifting left), `left` (the mirror); named by the side the newest column is on, independent of `dir`; the columns already drawn are repainted mirrored |
| `radio_policy` | `focus` (the agent uses the focused radio only; when it cannot take the band it says why, names the free radios and asks), `focus-fallback` (the first free radio in preference order, says which and why), `free-first`, `ask`; the agent cannot set it |
| `radio_prefer` | `none`, or radio ids in order, `b210,hackrf`; the fallback's preference order |

`view set <key> <value>`, `view show`, `view reset` (every policy back to its default) and
`view clear` (drops the finished job rows from the list) are typed at the command line; an
unknown key or value answers with the allowed values. Other text starting with `view` (`view the
strongest signal`) is a question for the agent.

## Overlays, the job list and the box menu

The waterfall is the UI's own `spectrum` job on the selected source (it reuses a running one,
and stops the one it started when the page closes). Overlays are pinned to their channel and
scroll with it: a `measure` job's layer-1 label with its confidence, an `aprs_decode` packet as
a ribbon (`VK3ABC > APRS: >hi` on the fixture), any other event as a short ribbon. A ribbon is raised just in from the newest edge (the right unless `time_flow` is `left`) and drifts towards the oldest columns; the newest strip (15% of the width, at least 120 px) stays clear, so the fresh signal a ribbon announces stays visible, and a long line is cut with an ellipsis. Ribbons
ride their band: centred on the band line, tilted by the theme (-15 degrees in `console`, level in
`plain`; `layout.ribbon_tilt_deg` in a theme's `theme.json`) and in the job's colour; a new chunk takes the line and older ones step up a lane, then
fall back as it clears (a subject's keyed ribbon never steps). The job list
shows every job that is not stopped, two lines a row (kind and state, then band, numbers and the
id's tail; no sideways scroll), with a live event counter, ■ to stop it, ▶ on an
`fm_demod` row to play its audio in the browser (one job at a time) and `graph` to open the
job's graph view.

Drag across the waterfall to select a band and a time span; a context menu opens. Its first
level is short, and each group opens beside it (on the pointer, a click or tap, or the arrow
keys and Enter; Escape closes one level):

- **What is this?**: `classify` on the selection; the labels are drawn at the selection and listed
  in the transcript.
- **Listen**: the demodulators (NBFM, FM broadcast, AM, SSB USB and LSB), each fitted to the
  signal first (`fm_demod` on the box's measured centre and 1.25× its occupied width, floored at
  5 kHz; a box with only noise starts as drawn), and under *Transcribe* the same with a
  `transcribe` attached.
- **Decode**: the decoder rows (APRS, POCSAG, RDS, ADS-B, ACARS, video), then *Decode across this
  band…*, a watch that decodes one row wherever it appears in the box.
- **Measure**: Identify (thorough), Watch this band, a `measure` job, Scan this span.
- **Plans**: Start plan… and the plan's groups, Start set….
- **Capture**: Capture bursts, Save selection as SigMF (`iq_read`; the transcript shows the path).
- **Send to agent**: `POST /ask` with "Look at C Hz, BW Hz wide, from START to END: what is it?".

Nothing the node would start is hidden, but the menu reads `modes_list` to order it: in Decode,
the rows that fit the box (the band the entry would start, the box or the width the entry widens
it to, is at least the row's narrowest width, and the box meets one of the row's ranges, or the
row has none) come first, and the others follow under an *elsewhere* heading, as usable as the
rest (a row's ranges say where `identify` tries it, not where it may run). A group with nothing to
offer is left out, and a group whose one entry fits, with nothing elsewhere, shows that entry
itself. While a submenu is open, another group opens only once the pointer rests on it, so a
pointer crossing other entries on its way into the open submenu leaves it be.

A running demodulator's outline has a handle at each edge (resize) and a body (move). The
dragged band is shown with a ghost and a readout and sent as `job_retune` on release, keeping
the job id, the attached `transcribe` and the ribbons; a conflict snaps it back with the usual
retry buttons. Right-click (long press on a phone), or the job row's ⋯, opens the job's menu: Fit to
signal, Width (the presets), Denoise or Stereo where the kind takes them, Mute in mix when a mix
covers the job, Next (Listen and Transcribe on a job with audio, and on its band and source What
is this?, for a job on the shown source, Identify, a `measure` job and Watch) and Stop. A
decoder's or a passthrough's menu holds Next and Stop only; an SSB fit moves the dial and keeps
the band. A fit on a running job measures a box about its centre of twice its width (within the
capture of the job's source), so a narrow signal fits the same on a second fit as on the first; a
signal that runs past the job's band (a wider signal or a neighbour) or fills it leaves the job's
width and centre as they are (`kept: the signal reaches past the job's band`), and a fit never
widens a job except to a plan channel's width. On a local radio the box is the job's own band when
the wider one would hold the capture centre off its own centre (the DC mask), as it is when the
wider box finds nothing. A weak voice signal
measures as only its carrier line: when the occupied width of an `fm`, `fsk` or `unknown` signal
is under the kind's minimum, the fit takes the width of the plan channel (of the plan in view)
that holds the centre, else the `power99_hz` of the `measure` event (the width that holds 99 % of
the band's excess power) when it is itself over the minimum, else keeps the job's width, and the
`fitted` line says which (`occupied`, `plan <id> ch <n>`, `99 % power`, `kept`). A plan channel's
width is held only to what the capture holds about the centre (from a box, to the box), and the
line adds `, capped by the capture` (or `the box`) when that cut it. Every rigid job carries a tag (kind, short id, squelch dot, channel, last transcript
snippet) linked by hover with its row in the job list, and rows show the band. In `console` the
tags move to a rail, a column beside the frequency axis (at its inline start: the left, or the
right under `dir rtl`), each at its band's height and showing
the plan channel (or the kind) and the centre in MHz; a tag that overlaps a full one collapses to
a thin segment, a hot or speaking tag stays full, and the outline, tag, row and ribbons share one
colour per job. Idle plan channels fold into one `<n> idle <kind> on <plan>` group when more than
8 are idle, judged only from what the page knows: a kind with no squelch, a job on the shown source (all are watched, through its feed)
whose squelch is known closed for 60 s, or an unwatched job on a source whose mix the page plays
and which that mix has not heard for 60 s. So idle channels on the shown source fold on their own
squelch evidence with no mix; only jobs on other sources need **Listen to all**. A row under the pointer stays put. A selection drag
can no longer start inside a running retunable job's band (its outline takes the pointer): start
the box outside it or on another part of the waterfall.

These are the same operations an agent, the CLI or MCP would send, through the same
`Node::apply`. The menu's footer shows the selection in the operations' own terms
(`center_hz=… bandwidth_hz=… start_ns=… end_ns=…`); the span is clamped to the newest 8 s so it
stays inside the source ring.

## The transcript

The transcript is fed by the node's `ops` stream: one event per applied operation, from any
client (the page, the CLI, MCP, the agent), with its outcome and elapsed time, so a call the
agent makes shows there verbatim, as `job_start kind=measure source=tone center_hz=… → job …`,
and an error shows its corrective detail. The page polls `job_list` every 2 s and the waterfall
looks up sources and streams, so successful `job_list`, `stream_list` and `source_list` lines
are hidden unless you typed that operation yourself (the agent's own list calls are hidden too,
since the stream does not say who sent them); errors always show. The `ops` stream is an
ordinary stream (`stream list` shows it with provenance source `node`), so a script can follow
it too.

## Subjects and many channels

**One row per aircraft.** A mode row can name what its events are about (`subject`: the key field, table columns with units, how the waterfall shows it), and the page merges each subject's events into one state: a **Subjects** tab beside the map lists aircraft, sondes and stations in metres and km/h with distance from home, dimmed after 60 s of silence and dropped after 5 minutes (`view set subject_dim_s|subject_drop_s`); the map draws each with a heading-turned marker and a track that keeps a point only on movement and thins its older half at the row's `track_points`; a job with a table is one line on the waterfall. A click on a table row selects on the map and the reverse.

**Many channels at once.** `plan start <plan> <kind> [<attach>] [ch N,N-M | group ID]` on the command line (or `Start plan…` in the box menu, followed there by one `Start plan › <group>` entry per named group of the plan, such as `Lower 40, voice`, but for a group of data channels only, such as CB's `Data`) starts a kind on a plan's channels on the shown source in one operation, and `stop all` stops every job but the page's spectrum. **Listen to all**, beside the source tabs, or a typed `mix [ID,ID]`, plays one stream summing every demodulator on every tuner (or those named): silence until someone keys up, the speaking channel's row and outline lit, and the mix's row naming who is talking and who was last. **Mute in mix** on a demodulator's row or outline menu silences that channel in the mix, not its transcript; a mute follows the channel, and stopping the mix forgets it. Transcripts stay per demodulator; the mix's row offers Transcribe as an option. The agent may not stop or replace jobs, or delete captures, unless allowed: `allow stops on|off` and `allow deletes on|off` set that for the page's session, and a refused request offers a button that re-asks once with what was refused. Each answer's turns expand to the model's reasoning (when thinking is on) and the tool calls it made. Asked from the page, the agent may also change that tab's view settings ("switch to the plain theme"); running jobs never block that.

## The command line, the agent and the microphone

The command line takes either an operation as JSON (`{"op":"source_list"}`, applied with
`POST /op`) or free text, which goes to the agent. That needs `--llm-url` and `--llm-model` on
`serve` (the other `--llm-*` flags of `zeta ask` apply), which enable `POST /ask`: the node runs
the `zeta ask` agent against itself, so its calls appear in the transcript as they happen, and
the answer follows when the run ends; the body may carry `allow` (`{"stop_jobs": bool, "replace": bool}`, both false by default: without them the agent's `job_stop` and non-empty `replace` are refused as `not_allowed`), and the answer carries `allow` as the run had it and `turn_log`, one entry per model completion with its reasoning, content and call count (one run at a time; 503 without `--llm-url`, 504 after
300 s). The microphone records in the browser and sends a 16 kHz WAV to `POST /stt`, which hands
it to a `local-voice` speech daemon on the node's host at `--stt-socket PATH` (default
`$XDG_RUNTIME_DIR/voiced.sock` when that exists); the transcript is submitted as if typed.
Without a daemon the button says "no speech daemon on this node". Browsers allow the
microphone only on a secure origin: `localhost` qualifies, a LAN address over plain HTTP does
not.

## The graph view

Clicking `graph` on a job row draws its graph document (stages as boxes, streams as labelled
edges; in `console` the stages are rounded bars coloured by stage family with a params headline
under the kind). Clicking a stage shows its `params` as JSON; editing them and pressing Apply sends
`graph_put` with that stage changed, which restarts the job under the same id.
