# ZetaSDR

ZetaSDR is a software-defined radio (SDR) node that people and agents drive through one set of
typed operations. A node owns your sources and keeps a live picture of the spectrum. It answers
three questions: what is there, what is it, and what does it say. You reach these operations
from the `zeta` CLI, the web page, an HTTP and websocket API, an MCP server or the node's LLM
agent. ZetaSDR is for the radio amateur who wants the radio to do the fiddly work. It is
also for an agent that needs operations to call, not a GUI to click.

![ZetaSDR at a glance: the web page, the CLI and an MCP agent ask a node for operations; the node calls an LLM, a speech service and a licence register, reads radios, KiwiSDRs and other nodes, and runs decoder programs beside it](docs/diagrams/overview.svg)

The [mud map](docs/diagrams/mudmap.svg) adds every wire and the flag that sets it up. The
[architecture map](docs/diagrams/architecture.svg) shows every crate.

## What it does

- **Shares each source between jobs.** A source is a radio, a KiwiSDR, a recording or another
  node's source. Leases decide which job can retune it. See
  [Sources and leases](docs/concepts/sources-and-leases.md).
- **Runs each job as a graph of stages.** The stages channelise, demodulate, decode, measure,
  classify and transcribe. See [Jobs and stages](docs/concepts/jobs-and-stages.md).
- **Decodes modes that are data, not code.** Each mode has one or more handlers: its own decoder,
  an external program, or both. [Modes](docs/reference/modes.md) lists every decoder, and
  [Modes and handlers](docs/concepts/modes-and-handlers.md) explains them.
- **Names the signals it finds.** It measures a signal, compares it with what it knows and tries
  the decoders that fit. A watch keeps a decoder on each new signal in a band. See
  [Identifying signals](docs/concepts/identifying-signals.md).
- **Keeps going when a radio fails.** A worker process owns each SoapySDR radio, and the node
  relaunches the failed jobs when the radio comes back. See
  [The radio worker](docs/concepts/radio-worker.md).

## Quick start

You need Rust and a C compiler ([Install a node](docs/how-to/install.md)), but no radio. These
commands build the node, write a test recording and decode the APRS packet in it:

```bash
git clone https://github.com/ciphernaut/ZetaSDR
cd ZetaSDR
cargo build --release -p zeta
cargo run --release -q -p zeta-dsp --features test-fixtures --example gen_aprs -- scratch/fx
./target/release/zeta --state-dir scratch/state --source-file aprs=scratch/fx/aprs.sigmf-meta job start \
    --kind aprs_decode --source aprs --center-hz 144800000 --bandwidth-hz 12500 --then-tail 1,5000
```

The last command prints one event: an AX.25 packet from `VK3ABC`, with a good checksum. Continue
with [Your first node](docs/tutorials/first-node.md), which measures a signal and opens the web page.

## Documentation

| Section | Read it to | Start with |
|---|---|---|
| [Tutorials](docs/README.md#tutorials) | learn by doing | [Your first node](docs/tutorials/first-node.md) |
| [How-to](docs/README.md#how-to) | do one task | [Attach a radio](docs/how-to/attach-a-radio.md) |
| [Recipes](docs/README.md#recipes) | repeat a known setup | [Decode APRS on 2 m](docs/how-to/decode-aprs-on-2-m.md) |
| [Reference](docs/README.md#reference) | look up a fact | [Glossary](docs/reference/glossary.md) |
| [Concepts](docs/README.md#concepts) | see how it works | [Sources and leases](docs/concepts/sources-and-leases.md) |

[docs/README.md](docs/README.md) lists every page. [OPERATING.md](OPERATING.md) lists every
operation and its fields, for an agent or a person. It is generated from the operation schema.

## Status

Version 0.3.0, for Linux. ZetaSDR is pre-1.0, so operations and their fields can change between
releases. The decoders are tested against synthesised signals. The few real recordings they were
also checked on are not published.

## Contributing

ZetaSDR takes feedback and ideas as issues, and code as gists. Pull requests open after 1.0.0.
[CONTRIBUTING.md](CONTRIBUTING.md) says how, [ROADMAP.md](ROADMAP.md) says where the project is
going and [GOVERNANCE.md](GOVERNANCE.md) says who decides. Report security problems as
[SECURITY.md](SECURITY.md) says.

## Licence and legal

ZetaSDR is licensed under the Apache License 2.0 ([LICENSE](LICENSE)). [NOTICE](NOTICE) lists
what it bundles under other licences. Several decoders are other people's programs, such as
[OnAir](https://on-air.dev) by Kristijonas Adomaitis and dump1090. The node runs them when you
install them, and never ships them. [Licensing](docs/reference/licensing.md) credits each one and
gives the full legal notice.

> [!CAUTION]
> Having a decoder is not permission to use it. Whether you can receive and decode a given
> transmission where you are, pager traffic in particular, depends on your local law. That is
> your responsibility, and nothing here is legal advice.
