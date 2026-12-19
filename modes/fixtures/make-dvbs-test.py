#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.10"
# dependencies = ["numpy"]
# ///
"""Build a first-generation DVB-S IQ fixture (ETSI EN 300 421, QPSK) for the
`dvbs_decode` row: one carrier holding a transport stream, as a broadcaster's
modulator sends it.

The stream (tv-test.ts beside this script, unless one is named) is padded with
null packets to the carrier's rate; its own rate is read from its PCRs. A
stream faster than the carrier can hold is an error naming the symbol rate it
needs. Each group of eight packets is energy-dispersed with 1 + X^14 + X^15,
the generator loaded with 100101010000000 and the group's first sync byte
inverted to 0xB8. Each packet gains the RS(204,188) check bytes (RS(255,239)
shortened, field x^8+x^4+x^3+x^2+1, roots alpha^0 to alpha^15), the bytes go
through the convolutional interleaver (12 branches, 17 bytes a step), the K=7
code (171, 133 octal) punctured to the code rate, absolute Gray-mapped QPSK
and a root-raised-cosine filter of roll-off 0.35. The carrier sits at 0 Hz
with white noise at the Es/N0 given.

The signal is synthesised; nothing is taken off the air. 1.5 s at 2 MS/s is
12 MB of ci16_le, so it writes under $ZETA_FIXTURES_DIR (unset: this
repository's modes/), at fixtures/dvbs-test.sigmf-data and .sigmf-meta, or
in the directory given with --out-dir.

    uv run modes/fixtures/make-dvbs-test.py [stream.ts] [--code-rate 3/4] [--self-test]

--self-test then reads the written samples back and runs the chain the other
way (a matched filter and slicer at the known timing, a hard-decision decode,
de-interleaving, a zero RS syndrome on every packet and de-randomising), and
fails unless every packet it recovers is the one that was sent.
"""
import argparse
import json
import math
import os
import sys
from datetime import datetime, timezone
from pathlib import Path

import numpy as np

CENTER = 1200000000  # a made-up L-band intermediate frequency
ROLL_OFF = 0.35
SPAN = 10            # symbols of the root-raised-cosine either side of its peak
AMPLITUDE = 0.7      # the largest I or Q sample, as a fraction of full scale
PACKET = 188
CODED = 204
BRANCHES = 12        # the interleaver's I
DEPTH = 17           # the interleaver's M
GROUP = 8            # packets per energy-dispersal period

# The puncturing of EN 300 421: per code rate, which of X and Y are sent at each
# step of the period. The kept bits go out X before Y, alternately on I and Q.
PUNCTURE = {
    "1/2": ("1", "1"),
    "2/3": ("10", "11"),
    "3/4": ("101", "110"),
    "5/6": ("10101", "11010"),
    "7/8": ("1000101", "1111010"),
}
G1 = 0o171  # X; the octal's top bit is the current input
G2 = 0o133  # Y

NULL = bytes([0x47, 0x1F, 0xFF, 0x10]) + b"\xff" * 184


def ts_packets(path):
    data = Path(path).read_bytes()
    if not data or len(data) % PACKET:
        sys.exit(f"{path}: not a whole number of 188-byte packets")
    packets = np.frombuffer(data, np.uint8).reshape(-1, PACKET)
    if (packets[:, 0] != 0x47).any():
        sys.exit(f"{path}: a packet does not start with the sync byte 0x47")
    return packets


def ts_rate(packets):
    """The stream's bits a second from the PCRs of its busiest PCR PID, or None."""
    pcrs = {}
    for i, p in enumerate(packets):
        if p[3] & 0x20 and p[4] >= 7 and p[5] & 0x10:
            pid = (int(p[1]) & 0x1F) << 8 | int(p[2])
            base = (int(p[6]) << 25 | int(p[7]) << 17 | int(p[8]) << 9
                    | int(p[9]) << 1 | int(p[10]) >> 7)
            pcrs.setdefault(pid, []).append((i, base * 300 + ((int(p[10]) & 1) << 8 | int(p[11]))))
    if not pcrs:
        return None
    marks = max(pcrs.values(), key=len)
    (i0, c0), (i1, c1) = marks[0], marks[-1]
    if i1 == i0 or c1 <= c0:
        return None
    return (i1 - i0) * PACKET * 8 * 27e6 / (c1 - c0)


def schedule(ts, rate, useful, count):
    """`count` packets for the carrier: the stream's, in order and looped,
    spread out with null packets so they go at the stream's own rate."""
    out = np.empty((count, PACKET), np.uint8)
    null = np.frombuffer(NULL, np.uint8)
    share = 1.0 if rate is None else rate / useful
    sent = 0
    for i in range(count):
        if math.floor((i + 1) * share + 1e-9) > sent:
            out[i] = ts[sent % len(ts)]
            sent += 1
        else:
            out[i] = null
    return out, sent


def prbs_mask():
    """The energy-dispersal bytes over one group of eight packets, zero where
    they do not apply: the first sync byte (inverted instead) and the seven
    others, which the generator runs through with its output disabled."""
    reg = [1, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0]  # stages 1 to 15
    out = np.zeros(GROUP * PACKET, np.uint8)
    for n in range(1, GROUP * PACKET):
        byte = 0
        for _ in range(8):
            bit = reg[13] ^ reg[14]
            reg = [bit] + reg[:14]
            byte = byte << 1 | bit
        if n % PACKET:
            out[n] = byte
    return out


def randomise(packets):
    flat = packets.copy().reshape(-1)
    mask = np.resize(prbs_mask(), flat.size)
    flat ^= mask
    flat = flat.reshape(-1, PACKET)
    flat[::GROUP, 0] = 0xB8
    return flat


# GF(256), x^8+x^4+x^3+x^2+1, alpha = 2.
EXP = np.zeros(512, np.int32)
LOG = np.zeros(256, np.int32)
_x = 1
for _i in range(255):
    EXP[_i] = _x
    LOG[_x] = _i
    _x <<= 1
    if _x & 0x100:
        _x ^= 0x11D
EXP[255:510] = EXP[:255]
_a = np.arange(256)
MUL = np.where((_a[:, None] == 0) | (_a[None, :] == 0), 0,
               EXP[(LOG[_a][:, None] + LOG[_a][None, :]) % 255]).astype(np.uint8)


def rs_generator():
    """g(x) = (x + alpha^0)(x + alpha^1)...(x + alpha^15), highest power first."""
    gen = [1]
    for i in range(16):
        nxt = gen + [0]
        for j, c in enumerate(gen):
            nxt[j + 1] ^= int(MUL[c, EXP[i]])
        gen = nxt
    return np.array(gen, np.uint8)


GEN = rs_generator()


def rs_encode(packets):
    """Each 188-byte packet with its 16 check bytes: RS(255,239) with 51 zero
    bytes in front, which leave the remainder as it is, so they are skipped."""
    rem = np.zeros((len(packets), 16), np.uint8)
    for col in range(PACKET):
        f = packets[:, col] ^ rem[:, 0]
        rem[:, :-1] = rem[:, 1:]
        rem[:, -1] = 0
        rem ^= MUL[f[:, None], GEN[None, 1:]]
    return np.hstack([packets, rem])


def rs_syndromes(blocks):
    """The sixteen syndromes of each 204-byte block (all zero: a code word)."""
    s = np.zeros((len(blocks), 16), np.uint8)
    roots = EXP[:16].astype(np.uint8)
    for col in range(CODED):
        s = MUL[s, roots[None, :]] ^ blocks[:, col:col + 1]
    return s


def interleave(stream):
    """Branch n % 12 delays a byte by (n % 12) * 17 of its own steps, that is
    (n % 12) * 204 bytes. The branches start empty (zeros)."""
    n = np.arange(stream.size)
    src = n - (n % BRANCHES) * DEPTH * BRANCHES
    return np.where(src >= 0, stream[np.maximum(src, 0)], 0).astype(np.uint8)


def deinterleave(stream):
    """The inverse: branch n % 12 delays by (11 - n % 12) * 204 bytes, so the
    whole chain delays every byte by 11 * 204."""
    n = np.arange(stream.size)
    src = n - (BRANCHES - 1 - n % BRANCHES) * DEPTH * BRANCHES
    return np.where(src >= 0, stream[np.maximum(src, 0)], 0).astype(np.uint8)


def convolve(bits, poly):
    sr = np.concatenate([np.zeros(6, np.uint8), bits])
    taps = [d for d in range(7) if poly >> (6 - d) & 1]  # delay d of the input
    return np.bitwise_xor.reduce([sr[6 - d:sr.size - d] for d in taps])


def keep_flags(code_rate, steps):
    px, py = PUNCTURE[code_rate]
    flags = np.array([[a == "1", b == "1"] for a, b in zip(px, py)])
    return np.resize(flags, (steps, 2))


def encode(bits, code_rate):
    """The coded serial bits: X and Y of each step, punctured, X first."""
    xy = np.stack([convolve(bits, G1), convolve(bits, G2)], axis=1)
    return xy[keep_flags(code_rate, bits.size)]


def decode(serial, code_rate):
    """A hard-decision decode for a clean channel: the code is feed-forward and
    every step keeps X or Y, so each kept bit with the six bits before it gives
    the input bit. Returns the input bits and the channel bits that disagree
    with them coded again."""
    steps = serial.size  # more than enough
    flags = keep_flags(code_rate, steps)
    pos = np.cumsum(flags.reshape(-1)) - 1
    steps = int(np.searchsorted(pos[1::2], serial.size))  # whole steps received
    flags = flags[:steps]
    xy = np.zeros((steps, 2), np.uint8)
    xy[flags] = serial[:int(flags.sum())]
    use_x = flags[:, 0]
    parity = [bin(i).count("1") & 1 for i in range(64)]
    mx, my = G1 & 0x3F, G2 & 0x3F  # the taps on the six bits before
    bits = np.zeros(steps, np.uint8)
    state = 0  # bit 5 is the input one step ago
    for t in range(steps):
        if use_x[t]:
            u = int(xy[t, 0]) ^ parity[state & mx]
        else:
            u = int(xy[t, 1]) ^ parity[state & my]
        bits[t] = u
        state = (state >> 1) | (u << 5)
    again = encode(bits, code_rate)
    return bits, int(np.count_nonzero(again != serial[:again.size]))


def rrc(t):
    """The root-raised-cosine at t symbols from its peak (peak 1 - a + 4a/pi)."""
    a = ROLL_OFF
    t = np.asarray(t, np.float64)
    with np.errstate(divide="ignore", invalid="ignore"):
        h = ((np.sin(np.pi * t * (1 - a)) + 4 * a * t * np.cos(np.pi * t * (1 + a)))
             / (np.pi * t * (1 - (4 * a * t) ** 2)))
    h = np.where(np.abs(t) < 1e-9, 1 - a + 4 * a / np.pi, h)
    edge = np.abs(np.abs(t) - 1 / (4 * a)) < 1e-9
    h = np.where(edge, a / np.sqrt(2) * ((1 + 2 / np.pi) * np.sin(np.pi / (4 * a))
                                         + (1 - 2 / np.pi) * np.cos(np.pi / (4 * a))), h)
    return np.where(np.abs(t) > SPAN, 0.0, h)


def shape(symbols, symbol_rate, sample_rate, count):
    """`count` samples of the filtered symbols, symbol k at k / symbol_rate s,
    for any ratio of the two rates."""
    out = np.zeros(count, np.complex128)
    j = np.arange(-SPAN - 1, SPAN + 2)
    step = 1 << 16
    for start in range(0, count, step):
        n = np.arange(start, min(start + step, count))
        pos = n * (symbol_rate / sample_rate)  # in symbols
        k = np.rint(pos).astype(np.int64)[:, None] + j[None, :]
        valid = (k >= 0) & (k < symbols.size)
        w = rrc(pos[:, None] - k) * valid
        out[start:start + n.size] = (w * symbols[np.clip(k, 0, symbols.size - 1)]).sum(1)
    return out


def matched(iq, symbol_rate, sample_rate, count):
    """The matched filter's output at each of `count` symbol times."""
    sps = sample_rate / symbol_rate
    half = int(math.ceil((SPAN + 1) * sps))
    o = np.arange(-half, half + 1)
    out = np.zeros(count, np.complex128)
    step = 1 << 15
    for start in range(0, count, step):
        k = np.arange(start, min(start + step, count))
        n = np.rint(k * sps).astype(np.int64)[:, None] + o[None, :]
        valid = (n >= 0) & (n < iq.size)
        w = rrc(n / sps - k[:, None]) * valid
        out[start:start + k.size] = (w * iq[np.clip(n, 0, iq.size - 1)]).sum(1)
    return out


def write_samples(path, iq, fmt):
    if fmt == "cf32":
        flat = np.empty(iq.size * 2, np.float32)
    else:
        full = 127 if fmt == "ci8" else 32767
        flat = np.empty(iq.size * 2, np.int8 if fmt == "ci8" else np.int16)
    vals = np.empty(iq.size * 2)
    vals[0::2] = iq.real
    vals[1::2] = iq.imag
    flat[:] = vals if fmt == "cf32" else np.rint(vals * full)
    path.write_bytes(flat.astype(flat.dtype.newbyteorder("<")).tobytes())


def read_samples(path, fmt):
    dtype = {"cf32": "<f4", "ci16": "<i2", "ci8": "i1"}[fmt]
    flat = np.frombuffer(path.read_bytes(), dtype).astype(np.float64)
    return flat[0::2] + 1j * flat[1::2]


def self_test(data, fmt, args, sent, coded_symbols):
    # An independent constant of the standard (a separate LFSR): the dispersal
    # bytes after the group's first, inverted, sync byte.
    first = bytes(prbs_mask()[1:9])
    if first != bytes.fromhex("03F6083430B8A393"):
        print(f"self-test: FAILED: energy dispersal starts {first.hex().upper()}, "
              "the standard's sequence is 03F6083430B8A393")
        return False
    iq = read_samples(data, fmt)
    count = int(round(iq.size * args.symbol_rate / args.sample_rate))
    z = matched(iq, args.symbol_rate, args.sample_rate, count)
    serial = np.empty(count * 2, np.uint8)
    serial[0::2] = z.real < 0
    serial[1::2] = z.imag < 0
    slicer_errors = int(np.count_nonzero(serial != coded_symbols[:serial.size]))
    bits, channel_errors = decode(serial, args.code_rate)
    stream = np.packbits(bits[:bits.size // 8 * 8])
    syncs = stream[0:stream.size:CODED]
    lead = (BRANCHES - 1) * CODED
    words = deinterleave(stream)[lead:]
    words = words[:words.size // CODED * CODED].reshape(-1, CODED)
    bad_rs = int(np.count_nonzero(rs_syndromes(words).any(1)))
    got = randomise(words[:, :PACKET])  # the same mask undoes it
    got[::GROUP, 0] = 0x47
    want = sent[:len(got)]
    wrong = int(np.count_nonzero((got != want).any(1)))
    nulls = int(np.count_nonzero(((want[:, 1] & 0x1F) == 0x1F) & (want[:, 2] == 0xFF)))
    print(f"self-test: {count} symbols, {slicer_errors} slicer bit errors, "
          f"{channel_errors} code bits off the decoded path")
    print(f"self-test: sync bytes every 204 bytes: "
          f"{int(np.count_nonzero(syncs[0::GROUP] == 0xB8))} inverted, "
          f"{int(np.count_nonzero(np.delete(syncs, np.s_[0::GROUP]) == 0x47))} plain "
          f"of {syncs.size}")
    print(f"self-test: {len(got)} packets recovered ({len(got) - nulls} of the stream, "
          f"{nulls} null), {bad_rs} with a non-zero RS syndrome, {wrong} differ from those sent")
    ok = slicer_errors == 0 and bad_rs == 0 and wrong == 0 and len(got) > 0
    print("self-test: ok" if ok else "self-test: FAILED")
    return ok


def main():
    here = Path(__file__).resolve().parent
    root = Path(os.environ.get("ZETA_FIXTURES_DIR", here.parent))
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("stream", nargs="?", default=str(here / "tv-test.ts"),
                    help="the transport stream (default: tv-test.ts beside this script)")
    ap.add_argument("--symbol-rate", type=int, default=1000000)
    ap.add_argument("--sample-rate", type=int, default=2000000)
    ap.add_argument("--code-rate", choices=list(PUNCTURE), default="2/3")
    ap.add_argument("--seconds", type=float, default=1.5)
    ap.add_argument("--snr-db", type=float, default=20.0, help="Es/N0 of the carrier")
    ap.add_argument("--format", choices=["ci8", "ci16", "cf32"], default="ci16")
    ap.add_argument("--out-dir", default=str(root / "fixtures"))
    ap.add_argument("--self-test", action="store_true",
                    help="decode the written samples and compare the packets")
    args = ap.parse_args()

    if args.sample_rate < (1 + ROLL_OFF) * args.symbol_rate:
        width = (1 + ROLL_OFF) * args.symbol_rate
        sys.exit(f"a {args.symbol_rate} sym/s carrier is {width:.0f} Hz wide: "
                 f"--sample-rate must be at least that")
    if args.self_test and args.snr_db < 16:
        sys.exit("--self-test decodes hard decisions with no error correction before the "
                 "RS check, so it needs a clean channel: --snr-db 16 or more")
    num, den = map(int, args.code_rate.split("/"))
    useful = args.symbol_rate * 2 * num / den * PACKET / CODED
    ts = ts_packets(args.stream)
    rate = ts_rate(ts)
    if rate is not None and rate > useful:
        need = math.ceil(rate / (2 * num / den * PACKET / CODED))
        sys.exit(f"{args.stream} runs at {rate:.0f} bit/s, more than the {useful:.0f} bit/s "
                 f"a {args.code_rate} carrier at {args.symbol_rate} sym/s holds: "
                 f"it needs at least {need} sym/s")

    symbols = int(round(args.seconds * args.symbol_rate))
    count = math.ceil(symbols * 2 * num / den / (CODED * 8)) + 1
    sent, used = schedule(ts, rate, useful, count)
    stream = interleave(rs_encode(randomise(sent)).reshape(-1))
    coded = encode(np.unpackbits(stream), args.code_rate)[:symbols * 2]
    iq_symbols = (1 - 2.0 * coded[0::2]) + 1j * (1 - 2.0 * coded[1::2])
    samples = int(round(args.seconds * args.sample_rate))
    iq = shape(iq_symbols, args.symbol_rate, args.sample_rate, samples)
    power = np.mean(np.abs(iq) ** 2)
    sigma = math.sqrt(power * args.sample_rate / args.symbol_rate / 10 ** (args.snr_db / 10) / 2)
    rng = np.random.default_rng(57)
    iq += (rng.standard_normal(samples) + 1j * rng.standard_normal(samples)) * sigma
    iq *= AMPLITUDE / max(np.abs(iq.real).max(), np.abs(iq.imag).max())

    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    name = "dvbs-test"
    data = out_dir / (name + ".sigmf-data")
    write_samples(data, iq, args.format)
    half = int(round((1 + ROLL_OFF) * args.symbol_rate / 2))
    meta = {
        "annotations": [
            {
                "core:freq_lower_edge": CENTER - half,
                "core:freq_upper_edge": CENTER + half,
                "core:sample_count": samples,
                "core:sample_start": 0,
                "core:description": (f"DVB-S QPSK {args.code_rate}, {args.symbol_rate} sym/s, "
                                     f"Es/N0 {args.snr_db:g} dB"),
                "zeta:source": "synthesised",
            }
        ],
        "captures": [
            {
                "core:datetime": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                "core:frequency": CENTER,
                "core:sample_start": 0,
            }
        ],
        "global": {
            "core:datatype": {"ci8": "ci8", "ci16": "ci16_le", "cf32": "cf32_le"}[args.format],
            "core:sample_rate": args.sample_rate,
            "core:version": "1.0.0",
        },
    }
    meta_path = out_dir / (name + ".sigmf-meta")
    meta_path.write_text(json.dumps(meta, indent=2) + "\n")
    stated = "no PCR, sent back to back" if rate is None else f"{rate / 1000:.0f} kbit/s"
    print(f"wrote {meta_path} and {data} ({data.stat().st_size} bytes, "
          f"{samples / args.sample_rate:.2f} s): {count} packets, {used} of the stream "
          f"({stated}) in a {useful / 1000:.0f} kbit/s carrier")
    if args.self_test and not self_test(data, args.format, args, sent, coded):
        sys.exit(1)


if __name__ == "__main__":
    main()
