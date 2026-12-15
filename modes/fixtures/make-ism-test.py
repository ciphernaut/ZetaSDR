"""Build the ISM IQ fixture: one EV1527 remote's press, repeated.

rtl_433 decodes the row's own decoder's signal from an `ook` synthesiser
run (the row's `test`, `modes/ism_decode.json`); the pair this writes is
the same remote as a stored capture, for the replay checks that drive a
job rather than a check, and for the input-gain comparison of UAT 56.4.5.

The remote is the EV1527 frame of the row's test, `bits
8e8e88eeeeee88e8888e88ee80000000`: 24 data bits (a 20-bit id, 21490, and
a 4-bit button), each bit four chips, then the sync, one chip high and 31
low. rtl_433 reads it as `Generic-Remote` id 21490 cmd 19. The id is
made up; no remote holds it.

One line of the pair is one press at full scale: the frame repeated with
40 ms of silence between rows, as a remote does. The base capture,
`ism-43392k.sigmf-data`, is at 0 dBFS and the three beside it —
`-20db`, `-40db` and `-60db` — are the same samples scaled by that many
decibels, the input-gain table's columns.

The pair is cf32_le at the row's 250 kHz IQ rate, centred on 433.92 MHz
(the row's first centre). A row's program at that rate takes the samples
as they are, with no resampling.

It writes under $ZETA_FIXTURES_DIR (unset: this repository's modes/), at
fixtures/ism-43392k*.sigmf-data and .sigmf-meta.
"""
import json
import math
import os
import sys
from array import array
from datetime import datetime, timezone
from pathlib import Path

RATE = 250000  # the row's IQ rate: the program's input, unscaled
BAUD = 2400  # the EV1527 chip rate
CENTER = 433920000  # the row's first centre

BITS = "8e8e88eeeeee88e8888e88ee80000000"  # the row's test bits
GAP_S = 0.040  # between the frame's rows, as a remote's press
PRESS_S = 4.0  # one press: the frame repeated for this long

SCALES = [None, "-20db", "-40db", "-60db"]  # the base and its three columns


def _main():
    """Emit one press, then write the base pair and its scaled copies."""
    chips = [int(b) for b in f"{int(BITS, 16):0{len(BITS) * 4}b}"]
    row = [
        v
        for c in chips
        for _ in range(round(RATE / BAUD))
        for v in ((1.0 if c else 0.0), 0.0)  # cf32: the pair is one sample
    ]
    gap = [0.0, 0.0] * round(GAP_S * RATE)

    # One press: rows back to back, a gap after each, whole frames only.
    rows = []
    press = array("f")
    while len(press) < PRESS_S * RATE * 2:
        press.extend(row + gap)
        rows.append(len(press) // 2)
    total = len(press) // 2

    # $ZETA_FIXTURES_DIR, where `zeta modes check` looks a relative fixture
    # path up; unset, the modes directory this script lives under.
    root = Path(
        os.environ.get("ZETA_FIXTURES_DIR", Path(__file__).resolve().parents[1])
    )
    out_dir = root / "fixtures"
    out_dir.mkdir(parents=True, exist_ok=True)
    for scale in SCALES:
        factor = 1.0 if scale is None else 10.0 ** (-int(scale[1:3]) / 20.0)
        out = array("f", (x * factor for x in press))
        if sys.byteorder != "little":
            out.byteswap()
        stem = "ism-43392k" if scale is None else f"ism-43392k{scale}"
        data = out_dir / f"{stem}.sigmf-data"
        data.write_bytes(out.tobytes())
        meta = {
            "annotations": [
                {
                    "core:freq_lower_edge": CENTER - 125000,
                    "core:freq_upper_edge": CENTER + 125000,
                    "core:sample_count": rows[-1],
                    "core:sample_start": 0,
                    "zeta:expected": {
                        "device": "Generic-Remote 21490",
                        "id": 21490,
                        "model": "Generic-Remote",
                    },
                    "zeta:source": "synthesised",
                }
            ],
            "captures": [
                {
                    "core:datetime": datetime.now(timezone.utc).strftime(
                        "%Y-%m-%dT%H:%M:%SZ"
                    ),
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
        meta_path = out_dir / f"{stem}.sigmf-meta"
        meta_path.write_text(json.dumps(meta, indent=2) + "\n")
        print(
            f"wrote {meta_path} and {data} "
            f"({data.stat().st_size} bytes, {total} samples, "
            f"{total / RATE:.2f} s, {len(rows)} rows, "
            f"scale {factor:g})"
        )


if __name__ == "__main__":
    _main()
