# ZetaSDR documentation

Start with the [README](../README.md): what ZetaSDR is, a quick start without a radio, and how to
attach one.

## Using a node

- [The guide](guide.md): the reference for running a node. Building and testing, a CLI
  walkthrough with worked examples, the DSP, speech, sources, decoder modes, exploring unknown
  signals, external stages (plugins), the transports (HTTP, websocket, MCP, the agent), the web
  page, wideband capture and scanning, and federation.
- [OPERATING.md](../OPERATING.md): every operation with its fields, JSON and CLI forms, the stage kinds
  and the field craft (where to look, how to decode, how to fit a demodulator to a signal, what to
  do with an unknown). Written for an agent driving the node and just as useful to a person. It is
  generated from the operation schema and [agents/field-craft.md](agents/field-craft.md) by
  `zeta operating-guide`; a node also serves it at `GET /operating-guide`. The same text, as a Claude Code
  skill, is [skills/zetasdr/SKILL.md](../skills/zetasdr/SKILL.md).
- [RECIPES.md](../RECIPES.md): named job setups (airband data links and AIS as sets, APRS, UHF CB listeners with transcription, a radiosonde watch, a band sweep, packet capture for Wireshark, your own theme) as the
  operations to send, in order.
- [kiwi-waterfall.md](kiwi-waterfall.md): the KiwiSDR waterfall stream as the server's source has it: the
  frame, the commands, and how a `W/F` socket is counted, paired and ended.
- [speech.md](speech.md): transcribing a channel. Installing a speech daemon on a node's host,
  writing your own, sharing one between nodes, and source separation.
- [themes.md](themes.md): the web page's themes, and how to write one.
- [vocoders.md](vocoders.md): building `zeta-mbe`, the P25 and DMR speech decoder, on your own
  machine, and what the patents and its licence leave to you.
- [uat/pager-span-watch.md](uat/pager-span-watch.md): a standalone acceptance-test handout for
  the pager span watch, for an outside tester on a busier pager band.
- [handlers/README.md](../handlers/README.md): handler files, which add an external program to a
  decoder mode beside the mode's own decoder, and
  [handler-mpegts.md](handler-mpegts.md), the transport stream a handler hands back.
- [sets/README.md](../sets/README.md): set files, which name the jobs of a daily setup by radio
  role, and [registers/README.md](../registers/README.md): the queries the node asks a licence
  register, as data.
- [sdk/python](../sdk/python/README.md): the Python SDK for writing a stage as a plugin process,
  with the programs in [examples/python](../examples/python/README.md).
- [deploy/README.md](../deploy/README.md): running a node as a service, with the Raspberry Pi
  example in [deploy/pi](../deploy/pi/README.md).

## How it is built

- [AGENTS.md](../AGENTS.md): working on the code, for a coding agent or a person. The
  gates CI runs, running one test, the architecture in a page and the repository's rules.
- [diagrams/overview.svg](diagrams/overview.svg): a node, who asks it, what it calls and
  where its signal comes from, in a dozen boxes (the figure on the front page).
- [diagrams/slide.svg](diagrams/slide.svg): the same in five boxes and large type, for a
  projector ([PNG](diagrams/slide.png)).
- [diagrams/mudmap.svg](diagrams/mudmap.svg): what plugs into a node, over which wire
  and by which flag, and where each piece runs. Its notes are in
  [mudmap.html](diagrams/mudmap.html) (open the file locally).
- [diagrams/architecture.svg](diagrams/architecture.svg): every crate and how they depend on
  each other. Its notes are in [architecture.html](diagrams/architecture.html) (open the file locally).
- [ROADMAP.md](../ROADMAP.md): where the project is going, and the tracks that need funding.
- [GOVERNANCE.md](../GOVERNANCE.md): who maintains it and how decisions are made.
- [licensing.md](licensing.md): the project's licence, what is bundled and how GPL decoders are
  kept apart.
- [TODO.md](../TODO.md): open work and ideas not yet scheduled.
- [CHANGELOG.md](../CHANGELOG.md): what each release contains.

## Design history

[superpowers](superpowers/) holds the design specifications (`specs/`) and implementation plans
(`plans/`) the project was built from, one pair per feature, starting with
[the design](superpowers/specs/2026-10-18-zetasdr-design.md) and
[the plan series](superpowers/plans/2026-10-18-zetasdr-plan-series.md), which lists every plan with
its status and what was proved live. They are kept as written at the time: later work supersedes
some of what they say, and the guide and `OPERATING.md` describe the current behaviour. They refer to
features by plan number.

## Contributing

[CONTRIBUTING.md](../CONTRIBUTING.md) (feedback and gists, and the checks for a local build),
[SECURITY.md](../SECURITY.md) and [CODE_OF_CONDUCT.md](../CODE_OF_CONDUCT.md).
