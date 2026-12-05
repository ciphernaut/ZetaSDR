# Roadmap

This page is the public view of where ZetaSDR is going. It promises no dates.
[TODO.md](TODO.md) is the working list of gists (bugs, ideas, deferred minors) that this page is
drawn from. The design history is in [docs/superpowers](docs/superpowers/).

## Now (0.x)

The project is pre-1.0: operations and their fields can still change between releases. Work in
hand, from the open items in TODO.md:

- More decoding modes. Each is a mode row plus a decoder or a handler program, not new code in
  the node. Next are the digital voice rows, DVB-T picture, sound and services on top of its
  signalling, and satellite decoders run as external programs.
- Scanning and detection on real hardware. This covers a per-device spur list that the scan and
  the band watch mask, and keeping a lone job's capture centre off its channel. It also covers the
  HackRF's read timeouts at low sample rates.
- The web page: per-device layouts, a resizable side column and bottom pane, and the deferred
  minors of the theme work.
- Station and clock: a GPS fix from the B210 as the node's station, and disciplining the B210 to
  its GPS module.
- The agent guide: leading the operator with the map and the one-line `summary`. Each new mode
  also needs guidance, including when not to touch running jobs.
- Pull requests open after 1.0.0 (see [GOVERNANCE.md](GOVERNANCE.md)).

## Seeking funding

These four tracks are larger than one maintainer's spare time. Each says what exists today and what
the track would add.

### Amateur digital and voice modes

Today: decoders are data rows in `modes/*.json`. They run in-process in `crates/zeta-dsp`, or as
external programs through `crates/zeta-ext`. Among them are APRS, AIS, POCSAG and FLEX, RDS,
ACARS, VDL2 and HFDL, and ADS-B. The RS41, DFM and M20 radiosondes are rows too, as are M17, P25
phase 1 and DMR digital voice.

M17's speech goes through Codec 2 as the external `c2dec`. Codec 2 is LGPL-2.1: see
[docs/reference/licensing.md](docs/reference/licensing.md). A new mode is a row, its decoder and a
synthesised test signal checked by `zeta modes check`. No FT8, WSPR, CW or satellite AX.25 row exists yet.

Would add: rows for FT8/FT4 and WSPR, on HF through a KiwiSDR, with the WSJT-X programs run as
external processes. Rows for CW and for AX.25 from amateur satellites would follow. Each would come
with its synthesised test.

### A multi-stream FPGA source over VITA 49.2

Today: `crates/zeta-vrt` encodes and decodes VITA 49.2 packets. `crates/zeta-source-vrt`
receives them over UDP as one source, following one sender. The stream id of the first context
packet is pinned, and packets of other streams are dropped. `Backend::Fpga` exists in
`crates/zeta-core/src/stage.rs` as a rank in the backend order, with no implementation behind it.

Would add:

- a source that takes several VRT streams from one sender, one per channel of an FPGA
  channeliser, as channels of one source;
- an open reference design for the sender;
- a first stage kind with an FPGA backend, so that the "best implementation of a stage" choice
  has something to choose between.

### A layer-3 IQ classifier with an amateur-only dataset

Today: `classify` is a ladder. Layer 1 measures the band. Layer 2 scores the signal catalogue and
the decoder rows, and labels a signal only on a CRC-clean decode. Layer 3 is an empty slot:
`StubClassifier` in `crates/zeta-core/src/classify.rs`, which labels nothing.

Would add: a classifier in that slot, trained on a labelled IQ dataset recorded and released by the
project. Labels come from CRC-proven decodes, so they are measured and not guessed, and the dataset
holds amateur transmissions only. Weights would be released with a model card; an unknown signal
would stay reported as unknown.

### An agent evaluation suite

Today: the node's operations are a typed set that an LLM calls through `zeta ask`, `POST /ask` or
`zeta-mcp`. The guide in [OPERATING.md](OPERATING.md) drives it (`crates/zeta-agent`). Unit tests
check the guide's rules: do not stop an operator's jobs, report unknown as unknown, and use the id
the error suggests. An opt-in live test (`crates/zeta-agent/tests/live.rs`, given an LLM's URL)
drives a real model through one request. Outcomes are not yet scored across models.

Would add: a suite of replayable requests against recorded sources, with scored outcomes. A score
checks the right operation, the right fields, no forbidden stop and no invented id. A model, a
prompt or a change to the guide could then be compared on the same tasks.

## Not planned

Recovering the content of third-party links. The playbook for an unknown signal stops at
measuring and classifying it, and capturing a few bursts to identify it. It then reports who the
licence register says transmits there. Decoders for public protocols are in scope; reading someone else's
private traffic is not.
