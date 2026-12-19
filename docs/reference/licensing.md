# Licensing

This page states the project's licence, what it bundles and how GPL decoders are kept apart. It
also credits the programs the node runs, and gives the legal notice.

## The project

ZetaSDR is licensed under the Apache License 2.0 ([LICENSE](../../LICENSE)). The project chose
it for three reasons:

- It is approved by the OSI.
- It carries an express patent grant, which is useful for DSP and codec code.
- It can be used from GPL-3 projects. So a GPL-3 program
  <!-- lint: allow may — legal wording kept verbatim -->
  may build on ZetaSDR, where the reverse is not true of GPL-only code.

Contributions are accepted on the same terms (inbound equals outbound, as section 5 of the
licence says).

## What is bundled

This section is taken from [NOTICE](../../NOTICE), which is the authority.

`cargo deny` checks the Rust dependencies against [deny.toml](../../deny.toml). It allows
Apache-2.0, MIT, BSD-2-Clause, BSD-3-Clause, ISC, Unicode-3.0, Zlib, MPL-2.0, CC0-1.0, MIT-0,
BSL-1.0 and CDLA-Permissive-2.0. Copyleft (GPL, LGPL, AGPL) is not allowed. A dependency under a
copyleft licence fails the CI licence check.

| Component | Path | Licence |
|---|---|---|
| iNTERCEPT signal catalogue (smittix) | `crates/zeta-dsp/data/signals.json` | Apache-2.0 |
| Leaflet 1.9.4 | `crates/zeta-ui/web/vendor/leaflet` | BSD-2-Clause |
| Antonio | `themes/console` | SIL OFL 1.1 |
| Orbitron, Share Tech Mono | `themes/cyberpunk` | SIL OFL 1.1 |
| Comfortaa, Nunito | `themes/psytrance` | SIL OFL 1.1 |
| JetBrains Mono | `themes/terminal`, `themes/vibecoder` | SIL OFL 1.1 |
| Inter | `themes/vibecoder` | SIL OFL 1.1 |

The catalogue has an origin beyond iNTERCEPT. iNTERCEPT imported its entries from AresValley's
[Artemis-Database](https://github.com/AresValley/Artemis-Database), which is drawn from the
[Signal Identification Wiki](https://www.sigidwiki.com). The entries' descriptions are text from
that wiki, and its contributors keep their copyright. Each entry links to its page there.

## External handlers

These decoders are GPL programs:

- dump1090;
- the rs1729 sonde decoders (`rs41mod`, `dfm09mod`, `m20mod`);
- `dumphfdl`, `dumpvdl2` and `multimon-ng`;
- Dire Wolf (`direwolf`), AIS-catcher and acarsdec (the f00b4r0 fork);
- rtl_433 (the ISM remotes and sensors row's own decoder);
- rtlamr (the utility meters row's own decoder), under the AGPL;
- the operator-built `zeta-mbe` (linking mbelib-neo) and `dvbt-rx` (wrapping SDRangel's DVB
  receiver);
- [SatDump](https://github.com/SatDump/SatDump), the satellite data suite the `lrpt_decode` and
  `apt_decode` mode rows run.

[NOTICE](../../NOTICE) lists each with its source. ZetaSDR runs them as separate processes when
the operator has installed them. It never links them and never ships them. A missing one only
makes its mode row `unavailable`.

Four of them decode a mode the node decodes itself, beside the row's own decoder: Dire Wolf
(APRS), multimon-ng (POCSAG), AIS-catcher (AIS) and acarsdec (ACARS). Each runs through a
shipped handler file. Their licences are read from each project's licence file and the headers
of its sources. They are GPL-2.0-or-later, GPL-2.0-or-later, GPL-3.0-or-later and GPL-2.0-only.
acarsdec's is read from its licence file and README. Its source headers name the GNU Library
General Public License version 2. The handler files
([`handlers/README.md`](../../handlers/README.md)) ship; the programs never do.

rtl_433 is GPL-2.0-or-later, and it is the `ism_decode` mode row's own decoder. rtlamr is
AGPL-3.0-or-later, and it is the `meters_decode` mode row's own decoder. The node runs it
unmodified, as a separate process, and offers it to no one over a network. SatDump is
GPL-3.0-or-later, and the `lrpt_decode` and `apt_decode` mode rows run it. Each licence is read
from the project's licence file and the headers of its sources. The mode rows ship; the programs
never do.

A new decoder under the GPL follows the same rule: a program row that the operator installs, not
code in this repository. So does one under the LGPL, such as Codec 2 (LGPL-2.1). The M17 row runs
its `c2dec` as an external handler. Linking it dynamically instead would bring the LGPL's
obligations: the library replaceable by the user, its source offered, the notice shipped. It also
needs `deny.toml` changed first.

OnAir is GPL-3.0-or-later with an attribution term. The node runs it through `onair-rx`, a
wrapper the operator builds and installs. The wrapper is kept outside this repository under
OnAir's licence, and prints the attribution line with its version.

What ships here is `handlers/onair.json`, a handler file naming the wrapper's arguments and output
fields. OnAir and the wrapper are never linked or shipped. Without them, OnAir's handlers are only
`unavailable`. The wrapper builds OnAir with a small patch (a sink on its Wireshark hub). The patch
and the build are the operator's, kept with the wrapper, and nothing of it is in this repository.

The licence of future FPGA gateware, models and datasets is not set yet.

iNTERCEPT is not a GPL program: it is Apache-2.0. Its DSC, Morse, SSTV and WeFax decoders run
through [intercept-rx](https://github.com/ciphernaut/intercept-rx), a wrapper built for the purpose.
It is kept outside this repository under the same licence as iNTERCEPT.

The separation is for the same reason as the GPL handlers': a program the operator installs and the
node runs as a separate process. It is not because iNTERCEPT's licence forbids bundling; it does not.

What ships here is [`handlers/intercept.json`](../../handlers/intercept.json), a handler file naming
the wrapper's arguments, demodulators and output fields. It is written as `handlers/onair.json` is
for OnAir. iNTERCEPT and the wrapper are never linked or shipped. Without them, the five rows
are only `unavailable`.

## Credits

Several decoders are other people's programs, which the node runs as separate processes when you
have installed them, and never ships:

| Program | Runs |
|---|---|
| [OnAir](https://on-air.dev) by Kristijonas Adomaitis, through [onair-rx](https://github.com/ciphernaut/onair-rx) | An alternative handler for most modes, which a node's handler policy can put first. The only handler for TETRA, GSM-R, LTE, DVB-S and the short-range rows such as Bluetooth LE, Zigbee and LoRaWAN. |
| dump1090 (or readsb) | ADS-B |
| The rs1729 sonde decoders (`rs41mod`, `dfm09mod`, `m20mod`) | Radiosondes |
| dumphfdl | HFDL |
| dumpvdl2 | VDL Mode 2 |
| [Dire Wolf](https://github.com/wb2osz/direwolf) | APRS, through the shipped `handlers/direwolf.json` beside the row's own decoder |
| multimon-ng | POCSAG pagers, through the shipped `handlers/multimon.json` beside the row's own decoder; FLEX pagers, as the `flex_decode` row's own decoder |
| [rtl_433](https://github.com/merbanan/rtl_433) | ISM remote controls and sensors, as the `ism_decode` mode row's own decoder |
| [rtlamr](https://github.com/bemasher/rtlamr) | Utility meters, as the `meters_decode` mode row's own decoder, through the node's rtl_tcp bridge |
| [AIS-catcher](https://github.com/jvde-github/AIS-catcher) | AIS, through the shipped `handlers/ais_catcher.json` beside the row's own decoder |
| [acarsdec](https://github.com/f00b4r0/acarsdec), the f00b4r0 fork | ACARS, through the shipped `handlers/acarsdec.json` beside the row's own decoder |
| Codec 2's `c2dec` | M17 speech |
| mbelib-neo, through `zeta-mbe` | P25 and DMR speech |
| SDRangel's DVB receiver, through `dvbt-rx` | DVB-T |
| [SatDump](https://github.com/SatDump/SatDump) | Meteor LRPT and NOAA APT pictures |
| [iNTERCEPT](https://github.com/smittix/intercept) by smittix, through `intercept-rx` | DSC, Morse, SSTV and WeFax, through the shipped `handlers/intercept.json` |
| FFmpeg | The pictures and sound of video rows |

[NOTICE](../../NOTICE) lists each program with its source. It also acknowledges the open decoders
and public descriptions that the in-crate code follows or was checked against:

- OP25, DSD and SDRangel;
- kiwiclient;
- the radiosonde notes of bazjo and Project Horus;
- the M17 specification;
- Dire Wolf.

## Legal notice

The node has decoders for public protocols: APRS, AIS, radiosondes, ADS-B, ACARS, HFDL, VDL2 and
RDS. It also decodes POCSAG and FLEX pagers, and M17, P25 phase 1 and DMR digital voice.

> [!CAUTION]
> Having a decoder is not permission to use it. Whether you can receive and decode a given
> transmission where you are, pager traffic in particular, depends on your local law. That is
> your responsibility, and nothing here is legal advice.

- The pager mode rows (`pocsag_decode`, `flex_decode`), the P25 and DMR mode rows, and the
  `dsc_decode`, `ism_decode` and `meters_decode` mode rows are marked `access: restricted`. A
  later access control can gate their events on the mark. Nothing gates on it yet.
- For an unknown third-party signal, the agent's playbook ends at a report. The agent measures
  and classifies the signal, captures a few bursts, and names who the licence register says
  transmits there. It does not set out to recover the content.
- The node sends nothing to outside services you have not configured.
  [What the node sends outside](../how-to/secure-a-node.md#what-the-node-sends-outside) lists
  each service, such as the map's tile server and SondeHub.
- P25 and DMR speech needs a patented vocoder that this project does not ship.
  [Build the vocoder](../how-to/build-the-vocoder.md) says how to build one on your own machine,
  and what that leaves to you.
