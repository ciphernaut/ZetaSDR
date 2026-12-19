# Identify an unknown signal

This page shows the tools for a signal that no decoder proves: the register, stored captures, the bits chain and signatures.

When nothing proves a signal, the answer is `unknown`, with its measured features. The node then
has tools to look further. The field craft covers them for the agent:
[Exploring an unknown signal](../agents/field-craft.md#exploring-an-unknown-signal) and
[Working layer 4](../agents/field-craft.md#working-layer-4).

## Before you start

- A node with a source that holds the signal.
- For the register: a licence register service, named with `--knowledge-acma URL`.

## Steps

1. Set the station's position, region and antennas, once.
2. Look up who is licensed on the band, in the register.
3. Start a `capture` job, to write the signal's bursts as SigMF.
4. List the stored captures, newest first.
5. Ask "what is this?" of a stored capture's window, with `capture classify`.
6. Run the bits chain on the stored capture.

```bash
zeta station set --lat -27.38 --lon 153.12 --alt-m 4           # once: position, region, antennas
zeta --knowledge-acma http://HOST:3110 knowledge lookup --region AU --center-hz C --bandwidth-hz 25000
zeta job start --kind capture --source S --center-hz C --bandwidth-hz B   # write the signal's bursts as SigMF
zeta capture list                                               # the burst store, newest first
zeta capture classify --capture ID                              # "what is this?" on a stored window
zeta bits start --capture ID --then-tail 4,5000                 # capture -> demod -> clock -> slicer -> bit_view
```

## Check the result

- `capture classify` answers with a mode, or `unknown` with the measured features.
- `job_context` of the bits job holds the clock, the slicer and `bit_view`'s hypotheses.
- On the page, the Bits pane shows the bits and the hypotheses.

## Read a burst train

`measure` is burst-aware. On a burst train it measures over the on-time, and reports `duty`,
`bursts`, `burst_ms` and `period_ms`. For on-off keying, it fits the chip rate from the run
lengths (`symbol_rate_line: runs`).

## Ask the licence register

`--knowledge-acma URL` attaches the ACMA licence register as a provider of `knowledge_lookup`,
`classify` and `identify`. ACMA is the Australian Communications and Media Authority. An MCP
server serves its register of radio licences.

The register gives the licensee, the site, the distance from the station, the power and the decoded
emission designator. That is a hypothesis about who transmits. It is never a proof of what a
signal is.

The queries the register runs are data. Your own queries replace them from `--registers-dir`
([registers/README.md](../../registers/README.md)).

## Score the origins

`zeta origin lookup --job ID` scores the register's rows on a band. Instead of a job, you can give
`--source S --center-hz N --bandwidth-hz N [--modulation fm,fsk]`.

The answer holds up to 50 sites, best first. Each site has:

- a score from its width, modulation and reach terms;
- an `agree` of `fits`, `disagrees` or `unknown`.

A site that a decoded identity confirms scores 1. If the register lacks callsigns, no decoded
identity ever confirms a site.

Some mode rows name a data link's ground stations: VDL2 and ACARS. A job of such a mode also marks
a site `heard`, when its station's own frame is decoded on the channel. An aircraft's frame
addressed to the station counts too. The page paints that site solid while the frames keep coming.

For a job, `origin lookup` also publishes an `origin` event. The page then lights the sites on the
map: the Origins button.

## Keep the bursts

The burst store keeps 256 MiB and 7 days by default. `--bursts-keep-mb` and `--bursts-keep-days`
change that. Pinned stored captures are kept. A watch with `on_unknown: capture` fills the store by
itself.

```bash
zeta capture pin --capture <id>     # kept: never expired nor deleted
zeta capture unpin --capture <id>   # expires with the rest again
```

A wide capture fills the store fast: 2 s of a 10 MHz carrier is about 200 MB. To keep such captures
off the state directory's disk, start `zeta serve` with `--bursts-dir PATH` on a tmpfs you
mount. It must be outside the state directory. The samples of unpinned stored captures go there, and the budgets still bound them. Pinning
one moves its samples into the state directory, so it outlives a reboot. A reboot empties the
tmpfs, and the next start drops the unpinned stored captures it held.

The node makes the directory when it is missing, for its account only (mode 0700), and names it in one line at its start. An existing directory keeps its mode. A tmpfs
that is not mounted yet leaves the samples on the disk under it. Under systemd, name the path in
the unit's `RequiresMountsFor=`.

## Work the bits

`bits_start` builds this chain from the stored capture's feature record:

`capture_in -> [channel ->] resample -> fsk|psk|ook demod -> clock_recover -> slicer -> bit_view`

It refuses rather than guesses a rate. `job_context` then holds the clock, the slicer and
`bit_view`'s hypotheses: line code, frame period, sync-word and CRC candidates.

`graph_start` runs any graph with no radio at its root, such as `capture_in`, `stream_in` or `mix`.

## On the page

| Pane | What it holds |
|---|---|
| Explore, captures | The stored captures, with What is this, Download, Delete and Work the bits. |
| Explore, signatures | The signatures: Accept and Reject on a proposal, Retract on an accepted one, Delete on any after a confirm. The accept's note carries Undo. |
| Bits | The bits and the hypotheses. |

## Signatures

```bash
zeta signature list [--state proposed|accepted|rejected|superseded]
zeta signature propose --capture <id> [--name NAME] [--framing-file FILE]   # by hand, from a capture
zeta signature accept --id <id> [--name NAME]                               # its captures are pinned
zeta signature reject --id <id>
```

`zeta signature retract --id ID` takes back a wrong accept, with no restart:

- the record is kept as `retracted`, and labels nothing more;
- its `learned_<id>` mode row leaves the modes;
- a mode row file that was there before the accept, or edited since, stays, with a warning;
- its stored captures are unpinned, unless another accepted or superseded record holds them.

`zeta signature delete --id ID` removes a record in any state, the same way.

Accepting, rejecting and deleting are the operator's decisions. Through `zeta ask`, they need
`--allow-signatures` or `--allow-delete`.

> [!CAUTION]
> The node stops at classification. To read the content of someone else's link is the operator's
> decision.

## Related

- [Identifying signals](../concepts/identifying-signals.md): how the node proves a signal.
- [Watches and identify](../concepts/watch-and-identify.md): a watch that captures unknown signals.
- [The state directory](../reference/state-directory.md): where the stored captures live.
