# Build the vocoder for P25 and DMR speech

This page builds `zeta-mbe`, the vocoder that turns P25 and DMR voice frames into sound.

P25 phase 1 speech is coded with IMBE, and DMR speech with AMBE+2. The node decodes those
protocols itself: calls, talkgroups, radio identities and encryption flags. To turn the voice
frames into sound, it needs a vocoder, and this project does not ship one. You build it on your
own machine, with one script.

## Before you start

> [!CAUTION]
> AMBE and IMBE are patented. This project ships no implementation of them and builds none.
> Whether you can build or use one where you live is your responsibility.

- [`tools/install-vocoders.sh`](../../tools/install-vocoders.sh) downloads
  [zeta-mbe](https://github.com/ciphernaut/zeta-mbe) and runs its install script.
- zeta-mbe is a small stdin/stdout wrapper around [mbelib-neo](https://github.com/arancormonk/mbelib-neo).
- Its install script downloads mbelib-neo from its authors, under their licence (GPL-2.0-or-later).
- It builds both on your machine at your request.
- The program it produces, `zeta-mbe`, is yours. Do not redistribute it with this project.
- Encrypted calls are never decoded.
- Without the vocoder, everything except the speech still works.

The script prints the same points, and goes on only when you type `yes`.

The script needs `git`, `cmake` and a C compiler. On Debian or Ubuntu, install them with `sudo apt install git cmake
build-essential`. The script names the package of any that is missing.

## Steps

1. Run the script.

   ```bash
   bash tools/install-vocoders.sh
   ```

2. Read the notice, and type `yes` to go on.
3. Put `~/.local/bin` on the node's `PATH`, or set `ZETA_HANDLER_ZETA_MBE`, as below.

The script then does this:

| Order | What the script does |
|---|---|
| 1 | Prints the notice above, and waits for `yes`. |
| 2 | Clones zeta-mbe at the one tag and commit the script pins (`v1.0.0`), and refuses any other. |
| 3 | Runs zeta-mbe's `install.sh`. That clones mbelib-neo at the one commit it pins, and builds it as a static library with `cmake`. The build also fetches the FFT code it compiles in, PFFFT, from the same authors, checked against a pinned checksum. Then it compiles `zeta-mbe.c` against the library. |
| 4 | Tests it: 50 frames of silence in for each codec, and 160 samples out for each frame. A program that fails is not installed. |
| 5 | Installs `zeta-mbe` under the prefix, `~/.local/bin/zeta-mbe` by default. |
| 6 | Prints what it built, from which commits, and where it put it. |

The build happens in temporary directories, which the scripts remove when they end. zeta-mbe's
[README](https://github.com/ciphernaut/zeta-mbe#readme) describes its own script, which also
works without this one.

## Options

| Option | Meaning |
|---|---|
| `--yes` | Accept the notice without the prompt. |
| `--src DIR` | Build from an mbelib-neo source tree you already have, and download no mbelib-neo. The tree needs its bundled PFFFT archive (`third_party/pffft-*.tar.gz`), as mbelib-neo's release source archives have it. |
| `--zeta-mbe DIR` | Build from a zeta-mbe checkout you already have, and clone nothing. With `--src` as well, nothing is downloaded. |
| `--prefix DIR` | Install `DIR/bin/zeta-mbe`. The default is `$HOME/.local`. |
| `--help` | Print the options and exit. |

## How the node finds it

The node looks for `zeta-mbe` when each call starts. So a program you install while a job runs is
used from the next call. The node takes the program from:

- `ZETA_HANDLER_ZETA_MBE`, when that names it: `ZETA_HANDLER_ZETA_MBE=/path/to/zeta-mbe`;
- otherwise the node's `PATH`.

`~/.local/bin` is on the `PATH` of many shells, but not on a service's `PATH`. A node that runs as a systemd
service needs the variable in its unit (`Environment=ZETA_HANDLER_ZETA_MBE=...`). Or it needs the
program somewhere on the unit's `PATH`.

## Check the result

The script's last lines say what it built and where it put it. `zeta-mbe --version` prints its
own version and the library's. A DMR or P25 call then plays as speech.

## What the program does

`zeta-mbe <codec>` reads frames on its standard input and writes speech on its standard output,
as `c2dec` does for M17:

| Codec | Protocol | Bytes in per frame | Out per frame |
|---|---|---|---|
| `imbe7200x4400` | P25 phase 1 | 184 (8 rows of 23) | 160 samples, s16le, 8 kHz |
| `ambe3600x2450` | DMR | 96 (4 rows of 24) | 160 samples, s16le, 8 kHz |

Each input byte is one bit of the channel-coded frame. 0 is a certain zero, and 255 a certain one.
The values between are the demodulator's confidence, which the library's soft-decision decoding
uses. The program writes each frame's speech as soon as it decodes it. The end of the input ends
the program cleanly.

## Related

- [Install a node](install.md#add-the-optional-parts): the other optional parts.
- [Licensing](../reference/licensing.md): the licences of the programs the node runs.
