"""Build the NOAA APT IQ fixture for the `apt_decode` row: an FM carrier at
137.1 MHz, amplitude-modulated by the APT line format (the 2400 Hz subcarrier,
the A and B sync words and a gradient picture in each channel).

A NOAA APT pass is 34 kHz wide, so the row's 60 kHz band holds it. The fixture is
30 s at 60 kS/s (14.4 MB of cf32_le): the pictures are written when the program
finishes, and 30 s of lines is several whole pictures.

The signal is synthesised; nothing is taken off the air. It writes under
$ZETA_FIXTURES_DIR (unset: this repository's modes/), at
fixtures/apt-noaa-137100k.sigmf-data and .sigmf-meta.
"""
import json
import os
import sys
from datetime import datetime, timezone
from pathlib import Path

import numpy as np

RATE = 60000
SECONDS = 30.0
CENTER = 137100000  # NOAA APT's 137.1 MHz
AMPLITUDE = 0.5
SUBCARRIER_HZ = 2400.0
DEVIATION_HZ = 17000.0  # the FM carrier's swing, the APT signal's width
LINE_WORDS = 2080
LINES_PER_SECOND = 2.0
WEDGE_COLUMNS = 45


def picture_lines(count):
    """`count` APT lines: the sync words, the telemetry words and a gradient picture."""
    sync_a = np.zeros(39)
    sync_b = np.zeros(39)
    for cycle in range(7):
        sync_a[4 + 4 * cycle:6 + 4 * cycle] = 1
        sync_b[4 + 5 * cycle:7 + 5 * cycle] = 1
    xs = np.linspace(0, 1, 909)
    lines = np.zeros((count, LINE_WORDS))
    for line in range(count):
        wedge = ((line // 8) % 16) / 15 if (line // 8) % 16 < 9 else 0.5
        image_a = 0.5 + 0.5 * np.sin(2 * np.pi * (xs * 3 + line / 60))
        image_b = (xs + line / count) % 1
        lines[line] = np.concatenate([
            sync_a,
            np.zeros(47) if line % 120 >= 2 else np.ones(47),
            image_a,
            np.full(WEDGE_COLUMNS, wedge),
            sync_b,
            np.ones(47) if line % 120 >= 2 else np.zeros(47),
            image_b,
            np.full(WEDGE_COLUMNS, wedge),
        ])
    return lines.ravel()


def main():
    root = Path(os.environ.get("ZETA_FIXTURES_DIR",
                               Path(__file__).resolve().parents[1]))
    out_dir = root / "fixtures"
    out_dir.mkdir(parents=True, exist_ok=True)
    rate = RATE
    samples = int(rate * SECONDS)
    words = picture_lines(int(SECONDS * LINES_PER_SECOND))
    t = np.arange(samples) / rate
    envelope = 0.08 + 0.87 * words[
        np.minimum((t * LINE_WORDS * LINES_PER_SECOND).astype(np.int64), words.size - 1)]
    audio = envelope * np.sin(2 * np.pi * SUBCARRIER_HZ * t)
    phase = 2 * np.pi * DEVIATION_HZ * np.cumsum(audio) / rate
    rng = np.random.default_rng(56)
    iq = (np.exp(1j * phase) * AMPLITUDE
          + (rng.standard_normal(samples)
             + 1j * rng.standard_normal(samples)) * 0.01)
    samples_le = np.empty(iq.size * 2, np.float32)
    samples_le[0::2] = iq.real
    samples_le[1::2] = iq.imag
    if sys.byteorder != "little":
        samples_le.byteswap()
    name = "apt-noaa-137100k"
    data = out_dir / (name + ".sigmf-data")
    data.write_bytes(samples_le.tobytes())
    meta = {
        "annotations": [
            {
                "core:freq_lower_edge": CENTER - int(DEVIATION_HZ + SUBCARRIER_HZ),
                "core:freq_upper_edge": CENTER + int(DEVIATION_HZ + SUBCARRIER_HZ),
                "core:sample_count": samples,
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
            "core:sample_rate": rate,
            "core:version": "1.0.0",
        },
    }
    meta_path = out_dir / (name + ".sigmf-meta")
    meta_path.write_text(json.dumps(meta, indent=2) + "\n")
    print(f"wrote {meta_path} and {data} ({data.stat().st_size} bytes)")


if __name__ == "__main__":
    main()
