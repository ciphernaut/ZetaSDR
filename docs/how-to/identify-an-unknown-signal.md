# Identify an unknown signal

This page shows the tools for a signal that no decoder proves: the register, burst captures, the bits chain and signatures.

## Looking further

When nothing proves a signal, the answer is `unknown` with its measured features, and the node has
the tools to look further (field craft: [Exploring an unknown signal](../agents/field-craft.md#exploring-an-unknown-signal)
and [Working layer 4](../agents/field-craft.md#working-layer-4)).

```bash
zeta station set --lat -27.38 --lon 153.12 --alt-m 4           # once: position, region, antennas
zeta --knowledge-acma http://HOST:3110 knowledge lookup --region AU --center-hz 404025000 --bandwidth-hz 25000
zeta job start --kind capture --source S --center-hz C --bandwidth-hz B   # write the signal's bursts as SigMF
zeta capture list                                               # the burst store, newest first
zeta capture classify --capture ID                              # "what is this?" on a stored window
zeta bits start --capture ID --then-tail 4,5000                 # capture -> demod -> clock -> slicer -> bit_view
```

`measure` is burst-aware: on a burst train it measures over the on-time and reports `duty`,
`bursts`, `burst_ms` and `period_ms`, and for on-off keying it fits the chip rate from the run
lengths (`symbol_rate_line: runs`). `--knowledge-acma URL` attaches the ACMA licence register (the
Australian Communications and Media Authority's register of radio licences, served by an MCP
server) as a provider of `knowledge_lookup`, `classify` and `identify`: licensee, site, distance
from the station, power and the decoded emission designator, a hypothesis about who transmits and
never a proof of what a signal is. The queries it runs are data, and your own replace them
from `--registers-dir` ([registers/README.md](../../registers/README.md)). `zeta origin lookup --job ID` (or `--source S --center-hz N --bandwidth-hz N [--modulation fm,fsk]`) scores the register's rows on a band: up to 50 sites, best first, each with a score from its width, modulation and reach terms (a site confirmed by a decoded identity scores 1; a job whose row names a data link's ground stations, VDL2 and ACARS, also marks a site `heard` when its station's own frame, or an aircraft's frame addressed to it, is decoded on the channel, and the page paints that site solid while the frames keep coming) and an `agree` of `fits`, `disagrees` or `unknown`; for a job it also publishes an `origin` event and the page lights the sites on the map (the Origins button). The register may lack callsigns, in which case no site is ever confirmed by a decoded identity. The burst store keeps 256 MB and 7 days by default
(`--bursts-keep-mb`, `--bursts-keep-days`; pinned captures are kept); a watch with `on_unknown:
capture` fills it by itself. `bits_start` builds `capture_in -> [channel ->] resample ->
fsk|psk|ook demod -> clock_recover -> slicer -> bit_view` from the capture's feature record and
refuses rather than guesses a rate; `job_context` then holds the clock, the slicer and `bit_view`'s
hypotheses (line code, frame period, sync-word and CRC candidates). `graph_start` runs any graph
with no radio at its root (`capture_in`, `stream_in`, `mix`). The page's Explore pane lists the
captures (What is this, Download, Delete, Work the bits) and the signatures (Accept and Reject on a
proposal, Retract on an accepted one, Delete on any after a confirm; the accept's note carries
Undo), and the Bits pane shows the bits and the hypotheses. `zeta signature retract --id ID` takes
back a wrong accept with no restart: the record is kept as `retracted`, labels nothing more, its
`learned_<id>` row leaves the modes (a row file there before the accept or edited since stays,
with a warning) and its captures are unpinned unless another accepted or superseded record holds
them; `zeta signature delete --id ID` removes a record in any state the same way. The node stops
at classification: reading the content of someone else's link is the operator's decision.

## Signatures

```bash
zeta signature list [--state proposed|accepted|rejected|superseded]
zeta signature propose --capture <id> [--name NAME] [--framing-file FILE]   # by hand, from a capture
zeta signature accept --id <id> [--name NAME]                               # its captures are pinned
zeta signature reject --id <id>
```

Accepting, rejecting and deleting are the operator's decisions: through `zeta ask` they need
`--allow-signatures` or `--allow-delete`.
