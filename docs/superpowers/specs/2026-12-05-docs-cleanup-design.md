# The documentation, cleaned up end to end

Design doc. **Status: approved by the operator on 2026-12-05 ("can we do it all in one run? fail
forward"); not built.**
The operator chose the approach (section 4, approach A) and the scope (section 3). The calls
made while writing are marked *(my call)*. This doc obeys the rules it sets where it can: short
sentences, one meaning per word, no "may".

Evidence: a read-only audit of main `ed19b54c` on 2026-12-05. Its figures are quoted here; the
working notes stay outside the repository.

## 1. Why

The operator's words: the docs have a "vibe coded" feel, and they want them to feel "more
polished and professional". No one page is the cause. The audit found these markers:

- **Build history in user docs.** Plan numbers (`guide.md:495`, `RECIPES.md:222`), "Not run live
  when written" notes (nine in `RECIPES.md`), "Not verified" sections, open "To decide" items in
  a reference page (`licensing.md:50`), one-off measurements told as prose.
- **Long sentences.** In `docs/guide.md` the mean sentence is 29.7 words and half run over 25.
  In `field-craft.md` the mean is 26.7, with 30 uses of "may". The longest sentence is 187 words
  (`field-craft.md:53`). Many paragraphs run over 300 words.
- **Everything everywhere.** Leases are explained in five docs, speech in three that point at
  each other in a loop, the build gates in three (and the guide's copy has drifted). One section
  of the guide (`guide.md:1215-1231`) is an older copy of `field-craft.md:313-339` and now
  contradicts it.
- **No page shapes.** Pages do not share a structure. `guide.md` calls itself "the reference"
  and is a tutorial, a reference, an explanation and a how-to at once.
- **Words with several meanings.** "Capture" has four meanings, "plan" three, "kind" four.
  "Rigid jobs and pins hold a band" (`AGENTS.md:119`) beside "a pin … is never a holder"
  (`guide.md:116`).
- **Missing pages.** No tutorial, glossary, concept pages, error index, state-directory map,
  upgrade notes or security how-to.
- **Diagrams.** Five exist; none explains a concept a user meets. The two architecture pages are
  `.html` files, which github.com shows as source. The standalone SVGs are light only.

Success: a reader who opens the repository on GitHub meets a short landing page, finds every
topic in one place, reads pages of one consistent shape and voice, and sees a diagram where a
concept needs one. The agent, which reads the generated guide as its prompt, does no worse.

## 2. Goals, non-goals, anti-goals

**Goals**

1. Every user page is one Diátaxis type: tutorial, how-to, reference or concept (explanation).
2. Each topic has one home. Other pages link to it.
3. One voice: STE-lite (section 5) for how-to and reference pages, plain language for concept
   pages and the tutorial.
4. A glossary that gives each core term one meaning, used across every page.
5. The missing pages (section 7).
6. Eight new concept diagrams and a fixed set of existing ones, all in one style (section 8).
7. A lint in `scripts/gates.sh` and CI that holds the rules after the cleanup.

**Non-goals**

- A docs website. The layout ships a `SUMMARY.md`, so mdBook (approach B) stays a small later
  step. *(the operator chose A)*
- Renaming any operation, field, flag, file or error. A doc cleanup never changes the API. Where
  an API name has two meanings, the glossary qualifies it (section 6).
- `UAT.md`, `TODO.md`, `CHANGELOG.md`, `docs/superpowers/`, `docs/research/`,
  `CODE_OF_CONDUCT.md` and the themes' `FONTS.md` files. They keep their own form. *(the operator,
  for UAT; my call for the rest)* They do receive text moved out of user pages (section 9).
- Full ASD-STE100 compliance. Its dictionary bans words this field needs ("fit", "spur",
  "tune"). The project glossary takes the place of its technical-name list.
- An FAQ. Troubleshooting and the error index cover what an FAQ would. *(my call)*
- Translation.

**Anti-goals (a failure even if every page is rewritten)**

- **The agent gets worse.** The generated guide is the node's model prompt and the MCP skill. If
  it grows in tokens, or the agent check (section 10) regresses, the rewrite fails.
- **Facts are lost.** Every fact in the old docs ends in its home page, or is dropped on
  purpose with an entry in the move ledger (section 9).
- **Marketing tone.** No superlatives, no "blazing", no "simply", no "just".
- **A childish tone.** The plain-language parts are short and exact, never cute.
- **A leak.** The public-repo rules hold: roles, not host names; the Brisbane Airport demo
  station; no live-observed frequencies, sites, distances or bearings.

## 3. Scope

In scope, by audience:

| Audience | Files |
|---|---|
| Newcomer | `README.md`, the new tutorial, the new concept pages, the glossary |
| Operator | `docs/guide.md` (split up), `RECIPES.md` (split up), `docs/speech.md`, `docs/themes.md`, `docs/vocoders.md`, `docs/kiwi-waterfall.md`, `docs/handler-mpegts.md`, `docs/licensing.md`, `handlers/README.md`, `sets/README.md`, `registers/README.md`, `deploy/README.md`, `deploy/pi/README.md` |
| Plugin and handler author | `sdk/python/README.md`, `examples/python/README.md`, `docs/handler-mpegts.md` |
| Agent model and operator (generated) | `docs/agents/field-craft.md`, the prose in `crates/zeta/src/operating_guide.rs`, the operation doc comments in `crates/zeta-core/src/ops.rs`, the `notes` of the mode rows in `modes/*.json` (the "Mode rows" section, about 33 KB), the stage parameter docs (the "Stage kinds" section, about 11 KB); output `OPERATING.md` and `skills/zetasdr/SKILL.md` |
| Contributor | `AGENTS.md`, `CONTRIBUTING.md`, `GOVERNANCE.md`, `SECURITY.md`, `ROADMAP.md`, `docs/README.md`, `docs/architecture/*` |

`AGENTS.md` already meets the targets (mean 11.8 words). It changes only where a fact moves.
Contributor pages (`AGENTS.md`, `ROADMAP.md`, `CONTRIBUTING.md`) can name plans and UAT: the
word list of 5.3 does not apply to them. *(my call)* `docs/uat/pager-span-watch.md` is a UAT
handout and stays out of scope, as `UAT.md` does; `docs/wireshark/zetasdr.lua` is a file a
recipe uses, not a page, and keeps its path.

## 4. Approaches

Three were weighed. All three share the style guide, glossary, page templates, lint and diagram
pipeline.

- **A. Restructure the Markdown in place, read on GitHub (chosen).** `docs/` splits into
  `tutorials/`, `how-to/`, `reference/` and `concepts/`, with a `SUMMARY.md`. `guide.md` and
  `RECIPES.md` are split up. The README becomes a landing page. No new tooling; GitHub renders
  it; the look is GitHub's.
- **B. A plus an mdBook site on GitHub Pages.** Search, a sidebar, one theme, and the node could
  serve the docs at `/docs`. It adds a CI build and a step to the sanitising export. Kept as a
  follow-up: A's `SUMMARY.md` is mdBook's table of contents, so B is a small step later.
- **C. Polish each file in place.** Cheapest. It leaves the mixed page types and the repeated
  topics, which are much of the "vibe coded" feel. Dropped.

The operator picked A.

## 5. The style

A new `docs/style.md` holds the rules below, the page templates and the word list. `AGENTS.md`
and `CONTRIBUTING.md` link to it.

### 5.1 Page types and templates

| Type | Folder | Answers | Template |
|---|---|---|---|
| Tutorial | `docs/tutorials/` | "Teach me" | Lead (what you will have at the end); What you need; numbered Steps, each with what you see; What you did; Next |
| How-to | `docs/how-to/` | "How do I…" | Lead (one sentence, the task); Before you start; numbered Steps; Check the result; Troubleshooting (only if real); Related |
| Reference | `docs/reference/` | "What exactly is…" | Lead (one sentence); tables and field lists; no steps, no history |
| Concept | `docs/concepts/` | "Why / how does it work" | Plain summary (two sentences); the diagram; the explanation in sections; Related |

Rules:

- A page has one type. A how-to that needs a concept links to it, and does not explain it.
- The first paragraph of every page says what the page is for, in one or two sentences.
- **The plain-language share is about 5%** *(my call, after the operator's "the ELI5 at 20% is up
  for debate")*: the two-sentence summary at the top of each concept page, plus an analogy only
  where a concept resists a plain account (the lease is the first case). Nothing is labelled
  "ELI5".
- Callouts use GitHub's alert syntax only: `> [!NOTE]`, `> [!TIP]`, `> [!WARNING]` (data or
  stream loss, a job restart), `> [!CAUTION]` (legal or transmitter matters). At most two per
  screen.
- A recipe (how-to) carries one status line under its title: `Verified: live radio` or
  `Verified: test captures only`. The detail goes to `UAT.md`. *(my call)*

### 5.2 Sentences (STE-lite)

- A step (an item of a numbered list) is one instruction, 20 words at most, in the imperative.
- A descriptive sentence is 25 words at most.
- A paragraph is six sentences at most, on one topic.
- Active voice. Present tense. Address the reader as "you" in tutorials and how-tos. The agent
  guide keeps "the operator" for the person the agent serves.
- "Can" is for possibility, "must" for a requirement, "do not" for a prohibition. No "may".
- One edge case per sentence. Many edge cases go in a table or a "Limits" section.
- Spelling stays en-GB, as now ("optimises", "channeliser").
- Code, tables, headings and link targets are outside the counts.

### 5.3 Word list

Banned in user pages, enforced by the lint: `may`, `simply`, `just`, `easy`, `easily`,
`obviously`, `note that`, `please`, `etc.`, `plan <number>`, `UAT`, `(my call)`, `not run live`,
`not verified`, `to decide`. Each has a replacement in `docs/style.md`. A line can opt out with
`<!-- lint: allow <word> -->` and a reason; the lint counts the opt-outs.

## 6. The glossary

`docs/reference/glossary.md`. One entry per term: the meaning, the API names that carry it, and
the words not to use for it. The decisions below are *(my calls)*; each resolves a drift the
audit found. The API names stay; the prose qualifies them.

| Term | One meaning | Not to be used for |
|---|---|---|
| source | anything a node reads IQ from (radio, recording, KiwiSDR, another node's source) | — |
| radio | a source that is hardware | a recording or another node |
| device | the SoapySDR device behind a radio | the source |
| capture window | the band a source is tuned to now (centre and width; `source_set_capture`, a lease's result) | stored IQ |
| stored capture | IQ the node recorded (`capture_list`, `capture_show`, replay) | the tuned band |
| packet file | a pcapng the node writes (`packets_list`) | "capture" |
| test recording | a synthesised capture used by `modes check` and tests | "capture" alone |
| band | a centre and a width that a request names | an amateur band (write "the 2 m amateur band") |
| span | a range wider than one capture window, swept or decoded in parts | "band" |
| lease | the right to keep a source on a band | — |
| holder | a job or scan that holds a lease on a source | a pin (a pin is a lease held by no job) |
| pin | a lease held by the operator, not a job | "holder" |
| rigid / elastic | a job that holds its band / a job that follows the capture window (the page's spectrum) | — |
| job kind | what `job_start --kind` takes (`fm_demod`) | a stage kind |
| stage kind | a stage in a graph (`nbfm_demod`) | a job kind |
| mode | a decoder mode, the user-facing concept (`pocsag_decode`) | "row" alone |
| mode row | the JSON entry that defines a mode | a page's job row |
| handler | any program that decodes a mode, the row's own decoder (`builtin`) included | — |
| handler file | a `handlers/*.json` file that adds a handler | "handler" alone |
| channel plan | a named set of channels (`plan_start`, `channel_plans`) | a design plan; a Kiwi view sequence |
| set | a stored file that starts several jobs (`set_start`) | `view set` (an unrelated verb: write "view setting") |
| recipe | a how-to page that names the operations for a setup | a set |
| attached job | a job that reads another job's stream (`job_attach`, `transcribe`) | — |

Two sentences contradict the glossary today and are fixed as part of it: `AGENTS.md:119` ("pins
hold a band" becomes "pins and rigid jobs hold leases") and `README.md:116` ("sources are not
persisted" becomes "a source's pin and gain persist; the source itself is named on the command
line").

## 7. The new layout and the missing pages

### 7.1 The map

```mermaid
flowchart LR
  subgraph now[Today]
    R0[README.md<br/>177 lines]
    G0[docs/guide.md<br/>1231 lines, four types]
    RC0[RECIPES.md<br/>547 lines]
    FC0[docs/agents/field-craft.md]
    X0[speech, themes, vocoders,<br/>kiwi-waterfall, licensing,<br/>handlers, sets, registers]
  end
  subgraph target[After]
    R1[README.md<br/>landing page]
    T[docs/tutorials/]
    H[docs/how-to/]
    F[docs/reference/]
    C[docs/concepts/]
    A[docs/agents/field-craft.md<br/>agent how-to, source of OPERATING.md]
    S[docs/SUMMARY.md + docs/README.md]
  end
  R0 --> R1
  R0 -- quick start --> T
  G0 -- CLI walkthrough --> T
  G0 -- tasks --> H
  G0 -- flags, fields, tables --> F
  G0 -- DSP, layers, wideband --> C
  RC0 -- one page per recipe --> H
  FC0 --> A
  X0 --> H
  X0 --> F
  S -. indexes .-> T & H & F & C
```

### 7.2 Where `guide.md` goes

| `guide.md` section | New home |
|---|---|
| Building and testing | `AGENTS.md` (the source of truth for gates); `how-to/install.md` for a user's build |
| CLI walkthrough | `tutorials/first-node.md` |
| DSP | `concepts/signal-path.md` |
| Layers 1-4 (now in the intro and field craft) | `concepts/identifying-signals.md` (one definition) |
| Speech | `how-to/transcribe-a-channel.md`; backends stay in `docs/speech.md`, which becomes `reference/speech-backends.md` |
| Sources | `reference/sources.md`; `how-to/attach-a-radio.md` |
| Decoder modes, Handlers, Aircraft data links, Choosing the job | `concepts/modes-and-handlers.md`; `reference/modes.md` (generated, 7.3) |
| Named sets | `sets/README.md` stays the reference; `how-to/start-a-set.md` |
| Packet captures and replay | `how-to/capture-packets-for-wireshark.md`; `how-to/replay-a-stored-capture.md` |
| Exploring unknown signals | `how-to/identify-an-unknown-signal.md` |
| External stages | `how-to/write-a-plugin-stage.md`; `sdk/python/README.md` stays the SDK reference |
| Transports | `reference/transports.md`; `how-to/connect-an-mcp-client.md` |
| UI | `reference/web-page.md` (view settings and policies); page tasks go to their how-tos |
| Wideband | `concepts/wideband.md`; `how-to/scan-a-span.md` |
| Federation | `how-to/federate-two-nodes.md` |
| Reading a source's health, A radio that comes back, A radio's ceiling | deleted: a stale copy. `field-craft.md` stays the source of truth; `concepts/radio-worker.md` explains it for people |

`RECIPES.md` becomes one page per recipe under `docs/how-to/`, grouped in `SUMMARY.md` under
"Recipes". Neither `guide.md` nor `RECIPES.md` keeps a stub *(my call: the project is pre-1.0,
and `check-doc-links.sh` finds every internal link)*. `docs/speech.md`, `docs/themes.md` and the
others move into the four folders by type. The root keeps `README.md`, `AGENTS.md`,
`CLAUDE.md`, `OPERATING.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `GOVERNANCE.md`,
`SECURITY.md`, `ROADMAP.md`, `CHANGELOG.md`, `TODO.md` and `UAT.md`.

### 7.3 Pages that do not exist today

| Page | Type | Contents | Source |
|---|---|---|---|
| `tutorials/first-node.md` | tutorial | start a node on a test recording, see the waterfall, decode APRS, read the event, stop the job | the README quick start and the guide's walkthrough |
| `reference/glossary.md` | reference | section 6 | new |
| `concepts/jobs-and-stages.md` | concept | job, graph, stage, frame, StreamBus, attached job, channel bank | `AGENTS.md` architecture; `StreamBus` is in no user doc today |
| `concepts/sources-and-leases.md` | concept | source, capture window, lease, holder, pin, rigid and elastic, conflict, `replace`, `widen` | five docs today |
| `concepts/radio-worker.md` | concept | the Soapy worker child, its probe, faults, healing and recovery | `field-craft.md:313-339` |
| `concepts/watch-and-identify.md` | concept | controller jobs that start and stop child jobs | field craft, guide |
| `concepts/modes-and-handlers.md` | concept | mode rows, handlers, the policy, `classify`'s choice | guide, `handlers/README.md`, field craft |
| `reference/modes.md` | reference, **generated** | every mode for people: id, what it decodes, bandwidth, its handlers and the program each needs. Not whether a handler is ready: that depends on the host, and a checked-in page must not. It says how to ask a node (`modes_list`) | `modes/*.json` and the handler files, by the same code that writes the mode rows into `OPERATING.md` |
| `reference/errors.md` | reference, **generated** | the eight `OpError` variants, what each means, what to do | doc comments on `OpError` in `ops.rs`, which `OPERATING.md` then shares |
| `reference/state-directory.md` | reference | every file and folder in the state directory, `serve.lock`, what resumes in which order, what to back up | scattered over `guide.md:61-141` and `497` |
| `how-to/troubleshoot.md` | how-to | the log lines and faults an operator meets, each with its meaning and remedy (`no hello in 150 s`, `rate probe: device lost`, `no rung clean`) | field craft, guide |
| `how-to/install.md` | how-to | build from source on the tested platform (Debian and Ubuntu), the optional parts (SoapySDR, speech, vocoders, external decoders), uninstall | README, guide |
| `how-to/upgrade-and-roll-back.md` | how-to | read the CHANGELOG, back up the state directory, what a rollback barrier is | CHANGELOG notes; `CHANGELOG.md` marks each barrier with one fixed label |
| `how-to/secure-a-node.md` | how-to | the secret, a TLS reverse proxy in front of `serve --listen`, a tunnel, what the node sends outside | `SECURITY.md:23` recommends a proxy and shows none |

The install page names only platforms the build has been run on. Others get a line: "untested".
*(my call)* `reference/modes.md` and `reference/errors.md` are written by `zeta operating-guide`
(new flags beside `--skill`) and checked by CI as `OPERATING.md` is. *(my call: a hand-written
catalogue drifts, as the audit shows the guide did)*

### 7.4 The README as a landing page

About 80 lines *(my call)*: what ZetaSDR is (one paragraph, no decoder list), the overview
figure, what it does (five bullets that link to concept pages), a five-command quick start that
ends with a link to the tutorial, a docs map (the four folders), licence and the legal notice in
short. The decoder list becomes a link to `reference/modes.md`.

## 8. Diagrams

### 8.1 One pipeline, one style

- All diagram scripts move to `docs/diagrams/`, beside a shared `style.py` (font stack, sizes,
  palette, wrapping, the light and dark rules) and a `build.py` that runs them all. *(my call)*
- Every SVG carries its own `@media (prefers-color-scheme: dark)` rule, so it reads in both
  themes when GitHub shows it as an image.
- The palette stays: ink `#1b1f24`, paper `#fbfbf9`, teal `#0f766e`, amber `#b7791f` for planned
  work, and the mud map's local, remote and either hues. Dark-mode equivalents go in
  `style.py`.
- Text must not overflow a box in the first font of the stack or in its fallbacks. The builder
  checks each SVG by rendering it in headless Chromium (Playwright, which the UI suite already
  uses). How (embedded font subset, wider margins) is the builder's choice.
- `build.py --check` regenerates the SVGs into a temporary directory and fails on a difference.
  It runs in `gates.sh` when a diagram script or `style.py` changes.
- A diagram's date stamp names a release tag or a date, never a commit hash: private hashes do
  not resolve in the public export.

### 8.2 Fixes to the existing diagrams

- `index.html` and `mudmap.html` render as source on github.com. The README and the docs index
  embed `architecture.svg` and `mudmap.svg` as images and link the `.html` pages as "open
  locally for the notes". *(my call)*
- `slide.png` has no generator. `build.py` makes it from `slide.svg`, or the PNG is removed.
- `mudmap-agents.svg` and `zetasdr-architecture.svg` are referenced nowhere. Each is embedded
  where it helps (the agents map in `concepts/` or `AGENTS.md`) or removed.
- `AS_OF` in `gen.py` and `mudmap.py` names a private hash. It becomes a date and the release.

### 8.3 New diagrams, each matched to its page

Ranked by value to a reader, as the audit ranked them. The sketches below fix the content. The
builder draws them with `style.py` and checks every name against the code first (the file
named for each).

| # | Diagram | Page | Check against |
|---|---|---|---|
| 1 | Leases: the capture window and the decision | `concepts/sources-and-leases.md` | `zeta-core/src/lease.rs` |
| 2 | A job as a graph of stages | `concepts/jobs-and-stages.md` | `ops.rs` `JobKind::expand`, `stream.rs`, `bank.rs` |
| 3 | The radio worker's life | `concepts/radio-worker.md` | `zeta-source-worker`, `node/recover.rs` |
| 4 | A watch and its children | `concepts/watch-and-identify.md` | `node/watch.rs`, `node/identify.rs` |
| 5 | How a handler is chosen | `concepts/modes-and-handlers.md` | `modes/`, the handler policy |
| 6 | The state directory and resume | `reference/state-directory.md` | `node/persist.rs` |
| 7 | Two nodes, one source | `how-to/federate-two-nodes.md` | `zeta-source-node` |
| 8 | The channel bank | `concepts/jobs-and-stages.md` (contributor section) | `bank.rs`, `zeta-dsp/src/pfb.rs` |

**1. Leases.** Two panels. The left panel is a frequency strip:

```
 one source, its capture window (centre ± width/2)
 |<------------------------------ capture window ------------------------------>|
     [ job A: rigid ]          [ pin ]            [ job B: rigid ]
  ~~~~~~~~~~~~~~~~~ the page's spectrum: elastic, follows the window ~~~~~~~~~~~~~~
          [ request C ]  inside: granted, no tune            [ request D ] outside
```

The right panel is the decision:

```mermaid
flowchart TD
  Q[job_start or source_pin<br/>names a band] --> H{Does a rigid job<br/>or a pin hold the source?}
  H -- no --> T[Tune the source to the band.<br/>Elastic jobs relaunch on the new window.]
  H -- yes --> I{Is the band inside<br/>the capture window?}
  I -- yes --> G[Granted: a lease,<br/>no tune]
  I -- no --> W{Could one window hold<br/>the band and every holder?}
  W -- yes --> CW[conflict, with the option<br/>widen the capture]
  W -- no --> C[conflict, naming the holders]
  CW --> O{The operator decides}
  C --> O
  O -- widen: true --> RW[Retune; every holder restarts<br/>on the wider window]
  O -- replace: holders --> RP[Stop the holders and grant,<br/>under one gate]
  O -- no --> K[Nothing changes]
```

A stepped scan gives way and waits; it never makes a conflict. The diagram says so in a note.

**2. A job as a graph of stages.**

```mermaid
flowchart LR
  SRC[(source)] --> CW[capture window]
  CW --> PFB[channel bank<br/>one per window]
  PFB --> CH1[channel] --> DM[nbfm_demod] --> DEC[pocsag decoder] --> EV([events])
  PFB --> CH2[channel] --> DM2[nbfm_demod] --> AU([audio stream])
  AU -. job_attach .-> TR[transcribe<br/>attached job] --> TX([transcripts])
  CW -. elastic .-> SP[spectrum<br/>page job]
  subgraph bus[StreamBus]
    EV
    AU
    TX
  end
```

Caption: a job kind expands into a graph of stage kinds. Stages pass frames on the StreamBus.
An attached job reads another job's stream.

**3. The radio worker's life.**

```mermaid
stateDiagram-v2
  [*] --> Spawned: serve starts, or a respawn
  Spawned --> Probing: no cached rate figures
  Spawned --> Running: hello, cached figures
  Probing --> Running: hello, figures cached
  Running --> Faulted: crash, device lost, no hello in time
  Faulted --> Spawned: backoff
  Running --> Probing: source_measure (the operator's call)
  note right of Running
    A hello after a fault heals the source.
    recover relaunches the jobs that failed.
  end note
```

**4. A watch and its children.**

```mermaid
sequenceDiagram
  participant W as watch job
  participant I as identify (child)
  participant D as decoder (child)
  W->>W: detector sees a new signal
  W->>I: start identify on the signal
  I-->>W: classify: the chosen job kind
  W->>D: start the decoder (in the window,<br/>or on a free source)
  Note over W,D: the signal is lost
  W->>D: stop the decoder
```

**5. How a handler is chosen.**

```mermaid
flowchart LR
  M[mode row] --> HS[its handlers:<br/>builtin, plus handler files]
  HS --> RD{ready?<br/>program found,<br/>version, needs}
  RD -- no --> X[unavailable, with the reason]
  RD -- yes --> P[handler policy ranks<br/>the ready handlers]
  P --> J[job_start runs the first]
  J -. Send to .-> S[a sibling runs another<br/>handler beside it]
```

**6. The state directory and resume.** A file tree beside an ordered list:

```
<state-dir>/                         on restart, in order:
  serve.lock     one serve owns it    1. take serve.lock
  sources/<id>.json  pin, gain, input 2. restore pins
  jobs/ …        job records          3. resume rigid jobs, widest first
  captures/ …    stored captures      4. resume elastic jobs
  ops.log events.log transcripts.log  5. resume scans
  run/           runtime files
```

The builder takes the real file list from `node/persist.rs` and `bursts.rs`; the names above
are a sketch.

**7. Two nodes, one source.**

```mermaid
sequenceDiagram
  participant B as node B (--source-node)
  participant A as node A (owns the radio)
  B->>A: connect with A's secret, version check
  A-->>B: the source's capture window
  B->>A: a lease request for a band
  alt the band fits
    A-->>B: IQ stream
  else it does not
    A-->>B: conflict, naming A's holders
  end
```

**8. The channel bank.** For contributors: one polyphase bank per capture window, N channels
out, jobs mapped to channels, and the jobs the bank cannot serve filtering directly. Drawn last.

## 9. Moving text without losing it

- **The move ledger.** The build keeps `docs/superpowers/plans/<plan>-move-ledger.md`: each old
  section, its new home, and "dropped" with a reason. The final review checks the ledger against
  the old files. *(my call)*
- **Where build history goes.** Plan numbers and design history go to `CHANGELOG.md` and the plan
  series. "Not run live" and "Not verified" notes become the recipe status line, with the detail
  in `UAT.md`. `licensing.md`'s "To decide" items go to `TODO.md`. The unresolved federation
  caveat (`guide.md:1211-1213`) gets a `TODO.md` entry and one `[!NOTE]` in the federation
  how-to.
- **The stale facts the audit found are fixed in passing:** `RECIPES.md:347` names `onair-rx`
  0.3.0 where 0.5.0 is required; `guide.md:47` lists 4 dev-profile packages where `Cargo.toml`
  has 9; the guide's disk figure differs from `AGENTS.md`'s; `speech_level` is missing from the
  guide's speech section.
- **Code that names a doc path** is updated with the move. Known on 2026-12-05 (the builder
  greps again before moving anything):
  - `crates/zeta/src/operating_guide.rs:7` includes `field-craft.md`;
  - `crates/zeta-core/tests/themes.rs:426-433` reads `docs/themes.md` and checks it lists every
    theme token, so the move changes the test's path;
  - `crates/zeta-ui/web/app.js:2006` names `docs/themes.md`;
  - `crates/zeta-source-kiwi/src/wf.rs:4,12` names `docs/kiwi-waterfall.md`;
  - three source comments name `handlers/README.md` (`modes/av_file.rs:294`,
    `zeta-ext/src/av_trial.rs:319,1411`);
  - `docs/architecture/gen.py:169` and its `index.html` name `field-craft.md`;
  - `scripts/tests/gates.sh:27` maps `docs/guide.md`;
  - `scripts/tests/check-doc-links.sh` uses `docs/guide.md` in its own fixtures. Those stay: they
    are test data.

## 10. The agent-facing text

`OPERATING.md` and `SKILL.md` are generated from four sources: the `ops.rs` doc comments, the
prose constants in `operating_guide.rs` (`INTRO`, `RULES`, `RUNNING`, `note()`, `hint()`,
`param_note()`), the mode rows and `field-craft.md`. That text is the node's model prompt, the
MCP skill and every MCP client's tool descriptions. It scores worst of all: mean 28.1 words, 58
uses of "may".

- **`OPERATING.md` stays the operations reference for people too.** It already says it is
  "just as useful to a person". `SUMMARY.md` lists it under Reference as "Operations". No third
  generator is built. *(my call)* Its Operations section (about 178 KB of 394 KB, much of it the
  `note()` strings) is rewritten for form, not cut for content: every fact stays.
- It is rewritten **last**, after the user pages, so the glossary and the concept pages exist.
  Field craft then links to concepts the guide already states once, and drops its own copies.
- **Token budget:** the generated `OPERATING.md` must not grow. Shorter sentences tend to add
  words; removing repeats and history pays for them. No size target beyond "not larger": a cut
  that drops a fact is not allowed. The plain summaries and diagrams are for people and stay out
  of it. *(my call)*
- **The agent check, before and after.** *(my calls throughout)*
  - **Model and host:** the node's own agent model on the field host's GPU, as deployed, against
    a scratch node with file sources (no radio, no live jobs touched). It uses inference time on
    that GPU, and is run when the operator is not using the agent.
  - **Cases:** about ten requests, each with an expected end state: the jobs started, a conflict
    reported and not resolved by a stop, the right handler, no job stopped that the request did
    not name, the answer naming the source of a fact.
  - **Runs:** each case three times on the old guide and three times on the new.
  - **Pass rule:** for every case, the new guide passes at least as many runs as the old. A case
    the old guide fails every time is reported, not held against the new one.
  - **Fail forward:** a failure is fixed in the text, then the check runs again. A case still
    worse at the end of the run is reported, and the operator decides on the landing (ruling 2,
    section 14).
  - **Its own task:** the harness is a task of phase 5 (a script under `scripts/` that starts the
    scratch node, sends the requests through `zeta-agent`, reads the end state from `job_list`
    and `ops.log`). It does not wait for the agent-evidence spec (commit `678d40d3`), which is an
    unscheduled draft; if that spec is built first, the check uses its case suite.
- **The mode rows' `notes` and the stage parameter docs** are rewritten in phase 5 too. They
  feed both `OPERATING.md` and the generated `reference/modes.md`.
- The rules in the guide's `RULES` section keep their meaning word for word where they are
  operator rulings (for example, that jobs belong to the operator). Only their form changes.

## 11. Holding the line: the lint

`scripts/doc-lint.py`, standard library only, run in `scripts/gates.sh` (quick checks) and in
CI. *(my call: no new binary in CI; the audit's metrics script is the starting point)*

- **Scope:** every in-scope page of section 3 and the whole generated `OPERATING.md`, its "Mode
  rows" and "Stage kinds" sections included, so the lint needs no exclusions inside a generated
  file. Not the out-of-scope files. The word list does not apply to contributor pages (3).
- **Checks:** sentence length (20 words in a numbered step, 25 elsewhere), paragraph length (six
  sentences), the word list of 5.3, each page's first heading and lead paragraph, and a page in
  `docs/` that `SUMMARY.md` does not list.
- **Rollout:** report-only while the build runs, a hard failure once the rewrite phase ends.
- **Opt-outs:** `<!-- lint: allow … -->` with a reason. The lint prints their count, so they stay
  rare.

`check-doc-links.sh` already checks links and anchors (161 links, clean today). It needs no
change beyond the new folders.

## 12. Order of the work

```mermaid
flowchart LR
  P1[1. Foundations<br/>style.md, glossary, templates,<br/>lint report-only, diagram style.py<br/>and fixes to the old diagrams]
  P2[2. Structure<br/>new folders, SUMMARY.md,<br/>guide and recipes split,<br/>one home per topic, ledger]
  P3[3. New pages<br/>tutorial, concepts with diagrams,<br/>generated modes and errors,<br/>state dir, install, upgrade,<br/>secure, troubleshoot]
  P4[4. Rewrite<br/>STE-lite over every user page,<br/>README landing page,<br/>lint becomes a failure]
  P5[5. Agent text<br/>field craft, operating_guide.rs,<br/>ops.rs comments, agent check]
  P1 --> P2 --> P3 --> P4 --> P5
```

Phases 2 and 3 move and add; phase 4 rewrites. Keeping them apart means a reviewer of phase 2
checks that nothing was lost, and a reviewer of phase 4 checks the writing.

**Size.** A plan-sized piece of work. Rough estimate, to be refined in the plan: 4 to 5.5M
subagent tokens. Basis: about 35 pages moved, written or rewritten at 60-120k each with review,
eight diagrams at about 120k each, the two generators and the lint at S-feature cost (~0.4M
each), the mode rows' notes and stage docs about 0.3M, the agent-check harness and its six runs
per case about 0.4M, and the whole-branch review with its fix wave about 0.8M.

## 13. Left to the builder

- The exact wording of every page, within the rules.
- The order of pages inside each folder and the `SUMMARY.md` grouping.
- How the SVG text is kept inside its boxes (embedded font subset or margins).
- The real file names in diagram 6 and the real state names in diagram 3, taken from the code.
- The ten agent-check requests, within the end states listed in section 10.
- Which existing orphan SVGs are kept.

## 14. The operator's rulings

1. **One run, one landing (2026-12-05).** The whole cleanup, phases 1 to 5, is built in one
   subagent-driven run on one branch and lands on `main` once, at the end. The branch lives only
   for the run, so no doc freeze and no long rebase are needed. Publishing to GitHub follows the
   landing, on the operator's word, as usual.
2. **Fail forward (2026-12-05).** A failed check (a review finding, the lint, the diagram check,
   the agent check) does not stop the run or roll a phase back. It is fixed in place on the
   branch and the run goes on. Whatever is still failing at the end is listed in the final
   report with its evidence. So the agent check of section 10 is not a stop: a case where the new
   guide does worse is fixed in the text and run again; a case that still does worse at the end
   is reported, and the operator decides whether the branch lands.
