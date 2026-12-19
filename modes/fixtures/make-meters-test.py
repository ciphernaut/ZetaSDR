"""Build the utility-meter IQ fixture: one Standard Consumption Message (SCM)
of an ERT meter, keyed on and off, with silence after it.

The message is built here from the format's public description, not from
any decoder's code or test vectors. An SCM is 96 bits, most significant
first:

  bits  0-20  preamble, 0x1F2A60 (21 bits)
  bits 21-22  the meter id's top 2 bits
  bit  23     reserved (0)
  bits 24-25  physical tamper flags
  bits 26-29  the ERT type (the meter's commodity)
  bits 30-31  encoder tamper flags
  bits 32-55  consumption (24 bits)
  bits 56-79  the meter id's low 24 bits
  bits 80-95  a BCH checksum of bits 21-79: the remainder of a CRC with
              generator 0x16F63 (0x6F63 with its top bit implied), all
              registers starting at zero

Each bit is Manchester coded as two chips, a 1 as on then off and a 0 as
off then on, at 32768 chips a second, and the chips key the carrier on
and off (OOK).

The meter is a made-up one: id 12345678, ERT type 7, consumption 123456,
no tamper flags. No meter is known to hold that id.

The capture is at the row's IQ rate, 2,359,296 Hz: rtlamr asks its
rtl_tcp server for 32768 samples a second per sample of a chip, and the
row passes it `-symbollength=72`, so 72 samples a chip. The carrier sits
100 kHz above the capture centre, 912.6 MHz (rtlamr's own default
centre), at half full scale over a low noise floor drawn from a fixed
seed, so the bytes are the same on every run. The message is 5.9 ms; the
capture is 40 ms, the message 5 ms in, so a check that loops it sends one
message every 40 ms.

The pair is ci8 (2 bytes a sample, about 189 kB). It writes under
$ZETA_FIXTURES_DIR (unset: this repository's modes/), at
fixtures/meters-912600k.sigmf-data and fixtures/meters-912600k.sigmf-meta.
"""
import json
import math
import os
import random
from pathlib import Path

RATE = 2359296  # the row's IQ rate: 32768 chips a second, 72 samples a chip
CHIP_RATE = 32768
CENTER = 912600000  # the capture centre, rtlamr's own default
OFFSET_HZ = 100000  # the carrier, above the centre
AMPLITUDE = 0.5  # of full scale, while keyed on
NOISE = 0.01  # the noise floor's standard deviation, of full scale, per component
SEED = 912600
LEAD_S = 0.005  # silence before the message
TOTAL_S = 0.040  # the capture's length

PREAMBLE = "111110010101001100000"  # 0x1F2A60, 21 bits
METER_ID = 12345678  # made up: 26 bits
ERT_TYPE = 7
CONSUMPTION = 123456
GENERATOR = 0x6F63  # the BCH generator 0x16F63, its top bit implied


def crc16(bits):
    """The remainder of `bits` (a string of 0 and 1) under GENERATOR."""
    reg = 0
    for b in bits:
        top = ((reg >> 15) & 1) ^ (b == "1")
        reg = (reg << 1) & 0xFFFF
        if top:
            reg ^= GENERATOR
    return reg


def scm_bits():
    """The 96 bits of the message."""
    body = (
        f"{METER_ID >> 24:02b}"
        + "0"  # reserved
        + "00"  # physical tamper
        + f"{ERT_TYPE:04b}"
        + "00"  # encoder tamper
        + f"{CONSUMPTION:024b}"
        + f"{METER_ID & 0xFFFFFF:024b}"
    )
    bits = PREAMBLE + body + f"{crc16(body):016b}"
    assert len(bits) == 96
    assert crc16(body + bits[80:]) == 0, "the checksum leaves no remainder"
    return bits


def _main():
    """Key the message, add the noise floor, and write the pair."""
    chips = [c for b in scm_bits() for c in ((1, 0) if b == "1" else (0, 1))]
    per_chip = RATE // CHIP_RATE
    assert per_chip * CHIP_RATE == RATE, "a whole number of samples a chip"
    keyed = [c for c in chips for _ in range(per_chip)]
    lead = round(LEAD_S * RATE)
    total = round(TOTAL_S * RATE)
    on = [0] * lead + keyed + [0] * (total - lead - len(keyed))

    rng = random.Random(SEED)
    step = 2.0 * math.pi * OFFSET_HZ / RATE
    out = bytearray()
    for n, k in enumerate(on):
        i = AMPLITUDE * k * math.cos(step * n) + rng.gauss(0.0, NOISE)
        q = AMPLITUDE * k * math.sin(step * n) + rng.gauss(0.0, NOISE)
        for v in (i, q):
            out.append(max(-127, min(127, round(v * 127))) & 0xFF)

    # $ZETA_FIXTURES_DIR, where `zeta modes check` looks a relative fixture
    # path up; unset, the modes directory this script lives under.
    root = Path(
        os.environ.get("ZETA_FIXTURES_DIR", Path(__file__).resolve().parents[1])
    )
    out_dir = root / "fixtures"
    out_dir.mkdir(parents=True, exist_ok=True)
    data = out_dir / "meters-912600k.sigmf-data"
    data.write_bytes(bytes(out))
    edge = CENTER + OFFSET_HZ
    meta = {
        "annotations": [
            {
                "core:freq_lower_edge": edge - CHIP_RATE,
                "core:freq_upper_edge": edge + CHIP_RATE,
                "core:sample_count": len(keyed),
                "core:sample_start": lead,
                "zeta:expected": {
                    "meter": METER_ID,
                    "type": "SCM",
                    "ert_type": ERT_TYPE,
                    "consumption": CONSUMPTION,
                },
                "zeta:source": "synthesised",
            }
        ],
        "captures": [
            {
                # Fixed, so the pair is the same bytes on every run.
                "core:datetime": "2026-12-20T00:00:00Z",
                "core:frequency": CENTER,
                "core:sample_start": 0,
            }
        ],
        "global": {
            "core:datatype": "ci8",
            "core:sample_rate": RATE,
            "core:version": "1.0.0",
        },
    }
    meta_path = out_dir / "meters-912600k.sigmf-meta"
    meta_path.write_text(json.dumps(meta, indent=2) + "\n")
    print(
        f"wrote {meta_path} and {data} "
        f"({data.stat().st_size} bytes, {total} samples, {total / RATE * 1000:.0f} ms)"
    )


if __name__ == "__main__":
    _main()
