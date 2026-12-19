# The web page

This page describes the web page a serving node offers: its layouts, the waterfall, the view settings and the menus.

## Opening the page

`zeta serve --listen` also serves a web app at `http://HOST:PORT/ui/` (`/` redirects there).

- It is plain JavaScript embedded in the binary: no build step, nothing fetched from elsewhere.
- It is a client of the same HTTP and websocket API as everything else.
- It needs Chrome 120, Firefox 117 or Safari 17.2 or later.
- The page asks for the node's secret once, and keeps it in the tab's `sessionStorage`.
- A wrong secret shows "secret rejected" and opens nothing.
- A secret the node later rejects (a restart with a new one) returns to the box.

```bash
ZETA_SECRET=correct-horse-battery ./target/debug/zeta --state-dir scratch/state6 \
    --source-file tone=scratch/fx/tone.sigmf-meta --source-file aprs=scratch/fx/aprs.sigmf-meta \
    serve --listen 127.0.0.1:7979 --llm-url http://127.0.0.1:8080 --llm-model gemma-4-12b
# then open http://127.0.0.1:7979/ui/ and paste the secret
```

## Layouts

The page picks its layout from the viewport width. `?footprint=wide|narrow` forces one.

| Layout | Width | What it shows |
|---|---|---|
| Wide | 700 px and up | Source tabs along the top, one per `source_list` entry. The waterfall for the selected source, newest column at the right, frequency vertical. On the side, the transcript and the job list, each folding on its header bar; the Jobs header shows the running-job count. Along the bottom, the command line (Ctrl-K) and the microphone. |
| Narrow | Under 700 px, a phone | The waterfall takes the screen. The transcript and job list move into a drawer behind ☰, and the agent's answers also appear as ribbons on the waterfall. The rail is 14 px of thin segments there; a tap expands one for 3 s. |

In the wide layout, the default `console` theme frames the page in elbow-and-bar chrome. The
selected source's tab bar carries its live pin, rate, overflows, gain, holders and bank from
`source_list`. In `plain` they sit in the tab's tooltip.

## The waterfall and its scans

- The page's own `spectrum` job is elastic. It never blocks another job from taking the radio, and
  follows every retune. So the waterfall is never the reason a conflict appears.
- A job started inside the capture window the page shows runs on that capture without a retune. So
  a demodulator started from the page does not shrink the view.
- A job started outside it retunes the radio, and the page's job follows.
- A conflict the page meets offers "stop <kind> <id> and retry" (on a pinned source,
  `unpin <src> and retry`).
- Finished rows leave the job list after a while.

### The two layers

Two layers sit in the waterfall. One is the fine capture of the source. The other, when the view
is zoomed out past it, is a coarse layer from an automatic `scan` drawn underneath.

- A tab's scan runs on its own radio. Under `scanner auto`, the shown source scans for itself when
  no job or pin holds it.
- Another radio is never borrowed. So what a tab shows, selects and starts is always its own
  source's.
- `view set scanner <id>` names another source as this tab's scanner. That is a second radio with a
  wider tune range, or a file source with `--source-file ID=PATH,tune_min_hz=N,tune_max_hz=M`.
- With another scanner, the coarse rows are that source's, while selections and jobs stay the
  shown source's.
- Rigid bands are outlined.
- The scan is started about 300 ms after the last zoom or pan. It spans the visible range, clamped
  to the scanner's tune range.
- The scan is replaced when the span changes, and stopped when the view returns inside the fine
  capture.
- A scan the page did not start is never touched.

### On a free radio

A free radio is one that nothing but scans holds. On a free radio with no other source to scan
the view, the page's scan runs on the radio itself, and the view stays yours.

- The wheel, a drag on the axis and the `#band` form show the band asked at once, stopping only at
  the radio's tune range. The rows already painted are drawn on it.
- The wheel keeps the frequency under the pointer where it is, zooming in and out. So zooming back
  out with the pointer at the centre widens the view around where you are now, not around an
  earlier view.
- About 300 ms after the last change, the page moves what feeds the view. A band one capture holds
  stops the page's scan and retunes the radio there.
- A wider band replaces the scan with one over the new band, and its rows replace the old as they
  arrive.
- A scan someone else started on the shown radio is followed as it is. A gesture past its span
  stays inside it, with `view: the waterfall follows scan <id>, which this page did not start; …`
  in the transcript.

### A source that sweeps for itself

A source that sweeps for itself (one with `capabilities.sweep`, such as a KiwiSDR) shows its own
waterfall in its tab, live.

- The page starts a `scan` with `method: source` of its own over the whole sweep range (0-30 MHz
  on a Kiwi). It asks it as one view, so the rows come at the source's frame rate, about 23 a
  second on a Kiwi.
- It starts no spectrum job on the 12 kHz IQ channel. A demodulator on that channel keeps its
  outline as usual.
- The wheel, a drag on the axis and the `#band` form move the view at once, with the rows already
  painted stretched onto it.
- A moment after the last change, the page re-aims its scan there with `job_retune` on the same
  job. It makes no new connection, and the new rows replace the stretched ones as they arrive.
- The view stops at the edges of the sweep range, and at the source's finest view.
- A sweep takes no lease, so a job on the radio never blocks these moves.
- Leaving the tab stops the page's scan.
- A scan someone else started on the source is followed as it is. The page's own comes back when
  it ends.
- The jobs list tags the page's scan `source`. The coarse-and-fast look is not offered for it,
  because a source's own sweep has no sample depth to choose.

### Pins and squelch on the page

- A pinned source's band is outlined. Its source tab carries a `pin` tag (`.tag.pin`), and the
  tab's holder count includes the pin.
- The command line takes `source pin --center-hz N --bandwidth-hz N [--replace ID]`,
  `source unpin` and `source gain DB|auto` for the selected source.
- A `fm_demod`/`am_demod` row whose channel is idle shows a `squelch` tag.

## View settings

View policies shape the page. They are set from the command line and kept for the browser, in its
`localStorage` under `zeta.view_policies`. A new tab starts from what was set. A change in one tab
applies in the other open tabs at once.

The ones about what a tab is looking at stay per tab, in its `sessionStorage`: `follow`,
`scanner`, `plan`, `main`, `map`, `pane` and `subjects`.

A page from before this split kept every policy per tab. The first tab of the newer page to load
brings its own look and layout into the shared store. Every tab after it takes that store.

| Key | Values (default first) |
|---|---|
| `follow` | `target` (ease to a new capture over about 400 ms), `free` |
| `zoom_out` | `scan`, `none` |
| `auto_scan_stop` | `inside` (stop when back inside the capture), `keep` |
| `finished_rows_s` | seconds a finished job stays in the list before it moves to the ended fold, `60`; `0` moves it at once. A job that failed stays in the list until you dismiss it |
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

These are typed at the command line:

| Command | Effect |
|---|---|
| `view set <key> <value>` | Sets one policy. An unknown key or value answers with the allowed values. |
| `view show` | Shows the policies |
| `view reset` | Every policy back to its default |
| `view clear` | Drops the finished job rows from the list and the ended fold |

Other text starting with `view` (`view the strongest signal`) is a question for the agent.

## Overlays, the job list and the box menu

### Overlays and ribbons

The waterfall is the UI's own `spectrum` job on the selected source. It reuses a running one, and
stops the one it started when the page closes.

Overlays are pinned to their channel and scroll with it:

- a `measure` job's layer-1 label, with its confidence;
- an `aprs_decode` packet as a ribbon (`VK3ABC > APRS: >hi` on the fixture);
- any other event as a short ribbon.

A ribbon follows these rules:

- A ribbon is raised a little in from the newest edge (the right unless `time_flow` is `left`),
  and drifts towards the oldest columns.
- The newest strip (15% of the width, at least 120 px) stays clear. So the fresh signal a ribbon
  announces stays visible.
- A long line is cut with an ellipsis.
- Ribbons ride their band: centred on the band line, tilted by the theme, and in the job's colour.
  The tilt is -15 degrees in `console` and level in `plain`; it is `layout.ribbon_tilt_deg` in a
  theme's `theme.json`.
- A new chunk takes the line, and older ones step up a lane, then fall back as it clears. A
  subject's keyed ribbon never steps.

### The job list

- The job list shows every job that is not stopped, two lines a row: kind and state, then band,
  numbers and the id's tail. There is no sideways scroll.
- A row has a live event counter, ■ to stop it, and `graph` to open the job's graph view.
- ▶ on an `fm_demod` row plays its audio in the browser, one job at a time.
- A job that stores artefacts shows its newest stored picture in its row, as a small
  thumbnail beside its band.

### The Explore pane

The Explore pane lists what the node keeps: the stored captures first, then the packet files,
the artefacts and the signatures.

- An artefact row shows the time, the mode row's label and centre, the record's `file` whole
  (such as `MSU-MR/MSU-MR-1.png`), and its size.
- A picture artefact shows a thumbnail beside its name, fetched with the page's bearer.
- Download saves the artefact's bytes under the `file`'s last part. Delete asks twice: the
  first click arms it (the button reads `sure?` for three seconds), the second removes the
  artefact and its file.
- The pane is selected once, when a stored capture appears; its tab opens it any time.

### The box menu

Drag across the waterfall to select a band and a time span; a context menu opens. Its first level
is short. Each group opens beside it, on the pointer, a click or tap, or the arrow keys and Enter.
Escape closes one level.

| Group | Entries |
|---|---|
| **What is this?** | `classify` on the selection; the labels are drawn at the selection and listed in the transcript. |
| **Listen** | The demodulators (NBFM, FM broadcast, AM, SSB USB and LSB), each fitted to the signal first (`fm_demod` on the box's measured centre and 1.25× its occupied width, floored at 5 kHz; a box with only noise starts as drawn). Under *Transcribe*, the same with a `transcribe` attached. |
| **Decode** | The decoder rows (APRS, POCSAG, RDS, ADS-B, ACARS, video), then *Decode across this band…*, a watch that decodes one row wherever it appears in the box. |
| **Measure** | Identify (thorough), Watch this band, a `measure` job, Scan this span. |
| **Plans** | Start plan… and the plan's groups, Start set…. |
| **Capture** | Capture bursts, Save selection as SigMF (`iq_read`; the transcript shows the path). |
| **Send to agent** | `POST /ask` with "Look at C Hz, BW Hz wide, from START to END: what is it?". |

Nothing the node would start is hidden, but the menu reads `modes_list` to order it.

- In Decode, the mode rows that fit the box come first. The others follow under an *elsewhere*
  heading, as usable as the rest.
- A mode row fits when the band the entry would start is at least the row's narrowest width. The
  box must also meet one of the row's ranges, or the row has none.
- The band the entry would start is the box, or the width the entry widens it to.
- A mode row's ranges say where `identify` tries it, not where it can run.
- A group with nothing to offer is left out. A group whose one entry fits, with nothing elsewhere,
  shows that entry itself.
- While a submenu is open, another group opens only once the pointer rests on it. So a pointer
  crossing other entries on its way into the open submenu leaves it be.

### A job's outline and its menu

- A running demodulator's outline has a handle at each edge (resize) and a body (move).
- The dragged band is shown with a ghost and a readout, and sent as `job_retune` on release. The
  retune keeps the job id, the attached `transcribe` and the ribbons.
- A conflict snaps the outline back, with the usual retry buttons.
- Right-click (long press on a phone), or the job row's ⋯, opens the job's menu.

| Job menu entry | Notes |
|---|---|
| Fit to signal | — |
| Width | The presets |
| Denoise or Stereo | Where the kind takes them |
| Mute in mix | When a mix covers the job |
| Next | Listen and Transcribe on a job with audio, and on its band and source What is this?, for a job on the shown source, Identify, a `measure` job and Watch |
| Send to | See below. Left out when it has nothing to list |
| Stop | — |

A decoder's or a passthrough's menu holds Next, Send to and Stop only.

Send to lists what the job's signal can also go to. An attached job has no Send to.

| Send to entry | On | Does |
|---|---|---|
| A handler's name | A decoder whose mode has another handler | Starts that handler beside the job, on its band (`job_start` with `beside`). |
| A rider's name, such as RDS | A demodulator a mode rides with, such as `wfm_demod` | Attaches the rider to the job (`job_attach`). |
| A demodulator's name, such as FM broadcast audio | A rider's job that runs on its own, such as `rds_decode` | Starts the demodulator on the job's centre and band. The job itself keeps running. |

An entry that cannot run is greyed, with the reason as its title.

### Fit to signal

- An SSB fit moves the dial and keeps the band.
- A fit on a running job measures a box about its centre of twice its width, within the capture
  of the job's source. So a narrow signal fits the same on a second fit as on the first.
- A signal can run past the job's band (a wider signal or a neighbour), or fill it. The fit then
  leaves the job's width and centre as they are (`kept: the signal reaches past the job's band`).
- A fit never widens a job except to a plan channel's width.
- On a local radio, the DC mask applies. The box is the job's own band when the wider box would
  hold the capture centre off its own centre.
- The box is the job's own band, too, when the wider box finds nothing.

A weak voice signal measures as only its carrier line. When the occupied width of an `fm`, `fsk`
or `unknown` signal is under the kind's minimum, the fit takes the first of these that applies:

| Order | Width | `fitted` line |
|---|---|---|
| 1 | The width of the plan channel (of the channel plan in view) that holds the centre | `plan <id> ch <n>` |
| 2 | The `power99_hz` of the `measure` event, when it is itself over the minimum: the width that holds 99 % of the band's excess power | `99 % power` |
| 3 | The job's width, kept | `kept` |

Otherwise the `fitted` line says `occupied`. A plan channel's width is held only to what the
capture holds about the centre (from a box, to the box). The line adds `, capped by the capture`
(or `the box`) when that cut it.

### Tags and the rail

- Every rigid job carries a tag (kind, short id, squelch dot, channel, last transcript snippet).
  The tag is linked by hover with its row in the job list, and rows show the band.
- In `console`, the tags move to a rail: a column beside the frequency axis, at its inline start.
  That is the left, or the right under `dir rtl`.
- Each tag on the rail sits at its band's height, and shows the plan channel (or the kind) and the
  centre in MHz.
- A tag that overlaps a full one collapses to a thin segment. A hot or speaking tag stays full.
- The outline, tag, row and ribbons share one colour per job.
- A row under the pointer stays put.
- A selection drag can no longer start inside a running retunable job's band, because its outline
  takes the pointer. Start the box outside it, or on another part of the waterfall.

Idle plan channels fold into one `<n> idle <kind> on <plan>` group when more than 8 are idle. The
page judges a channel idle only from what it knows:

- a kind with no squelch;
- a job on the shown source (all are watched, through its feed) whose squelch is known closed for
  60 s;
- an unwatched job on a source whose mix the page plays, and which that mix has not heard for 60 s.

So idle channels on the shown source fold on their own squelch evidence, with no mix. Only jobs on
other sources need **Listen to all**.

### The same operations

These are the same operations an agent, the CLI or MCP would send, through the same
`Node::apply`. The menu's footer shows the selection in the operations' own terms
(`center_hz=… bandwidth_hz=… start_ns=… end_ns=…`). The span is clamped to the newest 8 s, so it
stays inside the source ring.

## The transcript

- The transcript is fed by the node's `ops` stream: one event per applied operation, with its
  outcome and elapsed time. The operations come from any client: the page, the CLI, MCP, the
  agent.
- So a call the agent makes shows there verbatim, as
  `job_start kind=measure source=tone center_hz=… → job …`. An error shows its corrective detail.
- The page polls `job_list` every 2 s, and the waterfall looks up sources and streams. So
  successful `job_list`, `stream_list` and `source_list` lines are hidden, unless you typed that
  operation yourself.
- The agent's own list calls are hidden too, since the stream does not say who sent them.
- Errors always show.
- The `ops` stream is an ordinary stream (`stream list` shows it with provenance source `node`), so
  a script can follow it too.

## Subjects and many channels

### One row per aircraft

- A mode row can name what its events are about (`subject`: the key field, table columns with
  units, how the waterfall shows it). The page merges each subject's events into one state.
- A **Subjects** tab beside the map lists aircraft, sondes and stations, in metres and km/h, with
  distance from home.
- A subject is dimmed after 60 s of silence and dropped after 5 minutes
  (`view set subject_dim_s|subject_drop_s`).
- The map draws each with a heading-turned marker and a track. The track keeps a point only on
  movement, and thins its older half at the row's `track_points`.
- A job with a table is one line on the waterfall.
- A section keeps the height of its content, and the pane scrolls when they no longer fit.
- Jobs that have heard nothing yet share one closed line, `listening, nothing yet: 24 ISM, 6
  Zigbee`, after the sections. Open it for a line a job, with its frequency. A job leaves the
  line for a section when it hears its first subject.
- A click on a table row selects on the map, and the reverse.

### Many channels at once

- `plan start <plan> <kind> [<attach>] [ch N,N-M | group ID]` on the command line starts a kind on
  a plan's channels on the shown source, in one operation.
- `Start plan…` in the box menu does the same. It is followed there by one `Start plan › <group>`
  entry per named group of the plan, such as `Lower 40, voice`.
- A group of data channels only, such as CB's `Data`, has no `Start plan › <group>` entry.
- `stop all` stops every job but the page's spectrum.
- **Listen to all**, beside the source tabs, or a typed `mix [ID,ID]`, plays one stream. The stream
  sums every demodulator on every tuner, or those named.
- The mix is silent until someone keys up. The speaking channel's row and outline are lit, and the
  mix's row names who is talking and who was last.
- **Mute in mix**, on a demodulator's row or outline menu, silences that channel in the mix, not its
  transcript. A mute follows the channel, and stopping the mix forgets it.
- Transcripts stay per demodulator. The mix's row offers Transcribe as an option.

## The command line, the agent and the microphone

The command line takes either an operation as JSON (`{"op":"source_list"}`, applied with
`POST /op`) or free text, which goes to the agent.

The agent needs `--llm-url` and `--llm-model` on `serve`; the other `--llm-*` flags of `zeta ask`
apply. They enable `POST /ask`. The node runs the `zeta ask` agent against itself. So its calls
appear in the transcript as they happen, and the answer follows when the run ends.

| `POST /ask` part | Meaning |
|---|---|
| `allow` in the body | `{"stop_jobs": bool, "replace": bool}`, both false by default. Without them, the agent's `job_stop` and non-empty `replace` are refused as `not_allowed`. |
| `allow` in the answer | `allow` as the run had it |
| `turn_log` in the answer | One entry per model completion, with its reasoning, content and call count |
| Limits | One run at a time; 503 without `--llm-url`, 504 after 300 s |

On the page:

- The agent cannot stop or replace jobs, or delete captures, unless allowed. `allow stops on|off`
  and `allow deletes on|off` set that for the page's session.
- A refused request offers a button that re-asks once with what was refused.
- Each answer's turns expand to the model's reasoning (when thinking is on) and the tool calls it
  made.
- Asked from the page, the agent can also change that tab's view settings ("switch to the plain
  theme"). Running jobs never block that.

The microphone:

- It records in the browser and sends a 16 kHz WAV to `POST /stt`.
- `POST /stt` hands it to a `local-voice` speech daemon on the node's host, at
  `--stt-socket PATH`. The default is `$XDG_RUNTIME_DIR/voiced.sock`, when that exists.
- The transcript is submitted as if typed.
- Without a daemon, the button says "no speech daemon on this node".
- Browsers allow the microphone only on a secure origin: `localhost` qualifies, a LAN address over
  plain HTTP does not.

## The graph view

Clicking `graph` on a job row draws its graph document: stages as boxes, streams as labelled
edges. In `console`, the stages are rounded bars coloured by stage family, with a params headline
under the kind. Clicking a stage shows its `params` as JSON. Editing them and pressing Apply sends
`graph_put` with that stage changed.

> [!WARNING]
> `graph_put` restarts the job under the same id.
