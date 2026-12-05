# Identifying signals

A node says what a signal is in layers: first it measures the signal, then it compares the measurement with what it knows. The strongest proof is a decoder that reads the signal cleanly, and the last resort is a person who works the bits by hand.

## The four layers

| Layer | What it does |
|---|---|
| 1 | Measurement: occupied band, SNR, burst timing, symbol rate and a modulation label. |
| 2 | Knowledge: catalogue signatures, the licence register and decode-to-identify, where a CRC-clean decode proves a protocol. |
| 3 | Reserved for a trained classifier. It is empty. |
| 4 | Working an unknown signal's bits by hand. |

## Layer 1: the measured label

Layer 1 is `measure`, and the first label of `classify`. It names a band from three measurements:
its occupied bandwidth, its envelope coefficient of variation (cv) and its discriminator audio.
The label's evidence names the measurements it used. The narrowband rules are checked after the
others.

| Label | Confidence | Rule |
|---|---|---|
| `wfm` | 0.9 | A band 40-250 kHz wide with a 19 kHz pilot line at least 10 dB above the surrounding audio spectrum, whatever the envelope. Multipath ripples a real station's envelope. The evidence quotes the pilot ("19 kHz pilot +16.3 dB"). |
| `wfm` | 0.6 | Without a pilot: a band 60-250 kHz wide, with cv below 0.45 and rms deviation above 5 kHz. |
| `am` | | cv at least 0.25, with a carrier line at the centre. |
| `am` (low-index) | | cv at least 0.1, also within the occupied band, with that carrier line, and less rms phase deviation (rad per sample) than cv. |
| `ssb` | | cv at least 0.25, no carrier line, a 1.5-4 kHz band, and 80 % of its power on one side of the centre. The evidence gives the dial frequency to hand to `ssb_demod`. |
| `fm`, `carrier` | | The narrowband rules: a band of at most 25 kHz and cv below 0.2. They are checked after the rules above. |

## Layer 2: the catalogue

Layer 2 adds a catalogue: iNTERCEPT's `signals.json`. It holds 594 known signals under
Apache-2.0, copied unchanged into `crates/zeta-dsp/data` with its `NOTICE`. Its entries come from
the [Signal Identification Wiki](https://www.sigidwiki.com), through AresValley's
[Artemis-Database](https://github.com/AresValley/Artemis-Database). The catalogue has two roles:

- as a knowledge provider, `knowledge lookup` returns the signatures whose frequency ranges overlap
  the band;
- as a classifier, `classify` returns up to three layer-2 labels with catalogue names, after the
  layer-1 label.

An entry's score is the sum of these parts:

| Part | Score | When |
|---|---|---|
| Centre | 0.4 | One of its frequency ranges holds the measured centre. Required. |
| Bandwidth | 0.3 | The measured bandwidth lies within half its minimum to 1.5 times its maximum bandwidth. Required when that maximum is above 50 kHz, so a 12.5 kHz channel in the broadcast band is not "FM Broadcast Radio". |
| Modulation | 0.3 | The layer-1 label maps to one of its modulations. |

Ties go to the entry with the narrower frequency range. A band that layer 1 calls noise gets no
catalogue label.

## Related

- [Watches and identify](watch-and-identify.md): `classify`, `identify` and the watch, which put the layers to work.
- [Identify an unknown signal](../how-to/identify-an-unknown-signal.md): what to do when no layer names a signal.
- [Modes and handlers](modes-and-handlers.md): the mode rows that decode-to-identify tries.
- [Glossary](../reference/glossary.md): each term on this page, with its one meaning.
