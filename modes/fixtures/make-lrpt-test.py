"""Build the Meteor-M2-x 72k LRPT IQ fixture for the `lrpt_decode` row: a coded
downlink of test pictures (MSU-MR channels 1, 2 and 3, one telemetry packet a
line), as the satellite sends it.

Each 1024-byte frame is a CCSDS CADU: the sync marker, the VCDU header, the
packets and the Reed-Solomon (255,223) check symbols at interleave 4 in the
conventional basis. The frames are randomised with the CCSDS sequence, NRZ-M
encoded and convolutionally coded (rate 1/2, K=7), and the two coded streams
modulate an OQPSK carrier (RRC 0.5). 200 lines is 43 s at 72 ksymbol/s; the
fixture is at 288 kS/s (four samples a symbol, 99 MB of cf32_le).

The signal is synthesised; nothing is taken off the air. It writes under
$ZETA_FIXTURES_DIR (unset: this repository's modes/), at
fixtures/lrpt-meteor-137900k.sigmf-data and .sigmf-meta. numpy is needed.
"""
import json
import math
import os
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

import numpy as np

RATE = 288000
SYMBOL_RATE = 72000
LINES = 200
CENTER = 137900000  # Meteor-M2-x LRPT's primary downlink
AMPLITUDE = 0.5

DC_CODES = ["00", "010", "011", "100", "101", "110", "1110", "11110", "111110"]


def dc_bits(value):
    """The JPEG DC difference code of `value` (the test picture's only block terms)."""
    if value == 0:
        return DC_CODES[0]
    n = abs(value).bit_length()
    return DC_CODES[n] + format(value if value > 0 else value + (1 << n) - 1, "0%db" % n)


def segment(t, mcun, values, qf=80):
    days = int(t // 86400) - 11322
    ms = int((t % 86400) * 1000)
    head = (days.to_bytes(2, "big") + ms.to_bytes(4, "big") + b"\0\0"
            + bytes([mcun, 0, 0, 0xFF, 0xF0, qf]))
    bits = ""
    last = 0
    for value in values:
        bits += dc_bits(value - last) + "1010"
        last = value
    bits += "1" * (-len(bits) % 8)
    return head + int(bits, 2).to_bytes(len(bits) // 8, "big")


def packet(apid, seq, payload):
    return (bytes([0x08 | (apid >> 8), apid & 0xFF, 0xC0 | ((seq >> 8) & 0x3F), seq & 0xFF])
            + (len(payload) - 1).to_bytes(2, "big") + payload)


def pattern(channel, line, mcu):
    """A test picture in each channel: a sine, a ramp and a checkerboard."""
    if channel == 0:
        return int(100 * math.sin(2 * math.pi * (mcu / 49 + line / 40)))
    if channel == 1:
        return int(-100 + 200 * ((mcu + line) % 28) / 27)
    return 100 if ((mcu // 14) + (line // 10)) % 2 else -100


def frames(lines, t0=None, scid=0, sat_id=4):
    """`lines` picture lines as 1024-byte CADUs, the RS check symbols left zero."""
    t0 = time.time() if t0 is None else t0
    stream = bytearray()
    starts = []
    seq = 0
    for line in range(lines):
        t = t0 + line * 0.3
        telemetry = bytearray(70)
        days = int(t // 86400) - 11322
        telemetry[0:2] = days.to_bytes(2, "big")
        telemetry[2:6] = int((t % 86400) * 1000).to_bytes(4, "big")
        telemetry[20] = sat_id << 4
        packets = [packet(70, seq % 16384, bytes(telemetry))]
        seq += 1
        for channel in range(3):
            for seg in range(14):
                packets.append(packet(64 + channel, seq % 16384,
                                      segment(t, seg * 14,
                                              [pattern(channel, line, seg * 14 + m)
                                               for m in range(14)])))
                seq += 1
        for p in packets:
            starts.append(len(stream))
            stream += p
    out = []
    si = 0
    for n in range((len(stream) + 881) // 882):
        zone = stream[n * 882:(n + 1) * 882].ljust(882, b"\0")
        while si < len(starts) and starts[si] < n * 882:
            si += 1
        fhp = (starts[si] - n * 882
               if si < len(starts) and starts[si] < (n + 1) * 882 else 2047)
        f = bytearray(1024)
        f[0:4] = b"\x1a\xcf\xfc\x1d"
        f[4] = 0x40 | (scid >> 2)
        f[5] = ((scid & 3) << 6) | 5
        f[6:9] = n.to_bytes(3, "big")
        f[12] = fhp >> 8
        f[13] = fhp & 0xFF
        f[14:896] = zone
        out.append(f)
    return out


# GF(256), x^8+x^7+x^2+x+1; generator roots alpha^(11*j), j = 112..143.
EXP = [0] * 512
LOG = [0] * 256
x = 1
for i in range(255):
    EXP[i] = x
    LOG[x] = i
    x <<= 1
    if x & 0x100:
        x ^= 0x187
for i in range(255, 512):
    EXP[i] = EXP[i - 255]


def gmul(a, b):
    return 0 if a == 0 or b == 0 else EXP[LOG[a] + LOG[b]]


GEN = [1]
for j in range(112, 144):
    r = EXP[(11 * j) % 255]
    nxt = [0] * (len(GEN) + 1)
    for i, c in enumerate(GEN):
        nxt[i] ^= c
        nxt[i + 1] ^= gmul(c, r)
    GEN = nxt


def rs_parity(msg):
    rem = [0] * 32
    for b in msg:
        f = b ^ rem[0]
        rem = rem[1:] + [0]
        if f:
            for i in range(32):
                rem[i] ^= gmul(GEN[i + 1], f)
    return rem


def rs_frame(f):
    """Fill the frame's last 128 bytes with the RS(255,223) check symbols, i=4."""
    for k in range(4):
        f[896 + k:1024:4] = bytes(rs_parity(f[4 + k:896:4]))


def pn(n):
    """The CCSDS randomiser, x^8+x^7+x^5+x^3+1, all ones: FF 48 0E C0 ..."""
    s = [1] * 8
    out = bytearray()
    for _ in range(n):
        b = 0
        for _ in range(8):
            b = (b << 1) | s[0]
            s = s[1:] + [s[0] ^ s[3] ^ s[5] ^ s[7]]
        out.append(b)
    return out


def coded_bits(lines):
    """The frames' coded bits as the OQPSK symbol streams (I, Q)."""
    fr = frames(lines)
    p = np.frombuffer(bytes(pn(1020)), np.uint8)
    for f in fr:
        rs_frame(f)
        f[4:] = bytes(np.frombuffer(bytes(f[4:]), np.uint8) ^ p)
    fr = fr[:1] * 8 + fr  # a few frames of lead-in for the loops to settle
    bits = np.unpackbits(np.frombuffer(b"".join(fr), np.uint8))
    bits = np.cumsum(bits) & 1  # NRZ-M
    sr = np.zeros(bits.size + 6, np.uint8)
    sr[6:] = bits

    def tap(poly):
        return np.bitwise_xor.reduce([sr[6 - k:sr.size - k]
                                      for k in range(7) if poly >> k & 1])

    return tap(0x4F), tap(0x6D)


def modulate(a, b, rate):
    """OQPSK at `rate`, Q delayed half a symbol, RRC 0.5, with a little noise."""
    sps = rate // SYMBOL_RATE
    assert sps * SYMBOL_RATE == rate and sps % 2 == 0
    ui = np.zeros(a.size * sps)
    uq = np.zeros(b.size * sps)
    ui[::sps] = a * 2.0 - 1
    uq[sps // 2::sps] = b * 2.0 - 1
    alpha = 0.5
    tt = np.arange(-6 * sps, 6 * sps + 1) / sps
    with np.errstate(divide="ignore", invalid="ignore"):
        h = ((np.sin(np.pi * tt * (1 - alpha))
              + 4 * alpha * tt * np.cos(np.pi * tt * (1 + alpha)))
             / (np.pi * tt * (1 - (4 * alpha * tt) ** 2)))
    h[tt == 0] = 1 - alpha + 4 * alpha / np.pi
    h[np.isclose(np.abs(tt), 1 / (4 * alpha))] = (
        alpha / np.sqrt(2) * ((1 + 2 / np.pi) * np.sin(np.pi / (4 * alpha))
                              + (1 - 2 / np.pi) * np.cos(np.pi / (4 * alpha))))
    iq = np.convolve(ui, h, "same") + 1j * np.convolve(uq, h, "same")
    rng = np.random.default_rng(56)
    return (iq / np.abs(iq).max() * AMPLITUDE
            + (rng.standard_normal(iq.size) + 1j * rng.standard_normal(iq.size)) * 0.02)


def main():
    root = Path(os.environ.get("ZETA_FIXTURES_DIR",
                               Path(__file__).resolve().parents[1]))
    out_dir = root / "fixtures"
    out_dir.mkdir(parents=True, exist_ok=True)
    a, b = coded_bits(LINES)
    iq = modulate(a, b, RATE)
    samples = np.empty(iq.size * 2, np.float32)
    samples[0::2] = iq.real
    samples[1::2] = iq.imag
    if sys.byteorder != "little":
        samples.byteswap()
    name = "lrpt-meteor-137900k"
    data = out_dir / (name + ".sigmf-data")
    data.write_bytes(samples.tobytes())
    meta = {
        "annotations": [
            {
                "core:freq_lower_edge": CENTER - 54000,
                "core:freq_upper_edge": CENTER + 54000,
                "core:sample_count": iq.size,
                "core:sample_start": 0,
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
            "core:datatype": "cf32_le",
            "core:sample_rate": RATE,
            "core:version": "1.0.0",
        },
    }
    meta_path = out_dir / (name + ".sigmf-meta")
    meta_path.write_text(json.dumps(meta, indent=2) + "\n")
    print(f"wrote {meta_path} and {data} ({data.stat().st_size} bytes, "
          f"{iq.size / RATE:.1f} s)")


if __name__ == "__main__":
    main()
