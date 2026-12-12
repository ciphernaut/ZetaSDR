"""Build the WeFax IQ fixture: the same weather-fax page the wrapper's
own tests generate (test/make_wefax.py in intercept-rx), modulated once.

- wefax-usb: USB on a suppressed carrier 1.9 kHz above the capture
  centre (for the wefax_decode row, whose SSB demod tunes the fax
  carrier itself; the row's centre is the capture centre plus this
  script's CARRIER).

The page is 24 lines of nine grey bars at 576 IOC, 120 lpm -- 12 s of
picture between 0.2 s of silence, 3 s of 300 Hz start tone, 2 s of
phasing and 3 s of 450 Hz stop tone, 20.2 s in all -- so the fixture is
1.8 MB of cf32_le at 11.025 kHz (half the decoder's 22.05 kHz, so the
demod's resampling is exact, and 3.3 kHz of headroom above the 2.3 kHz
of the tones). That is over the megabyte the plan keeps out of git, so
it writes under $ZETA_FIXTURES_DIR (unset: this repository's modes/),
at fixtures/wefax-usb.sigmf-data.
"""
import json
import math
import os
import sys
from array import array
from datetime import datetime, timezone
from pathlib import Path

RATE = 11025
AMPLITUDE = 0.45
CARRIER = 1900.0  # Hz above the capture centre: the fax carrier itself

CENTER = 4610000  # 4.610 MHz, Northwood's HF weather fax

FREQ_START = 300.0  # the receiver's start tone
FREQ_STOP = 450.0
FREQ_BLACK = 1500.0
FREQ_WHITE = 2300.0

LEAD_S = 0.2
START_S = 3.0
PHASING_S = 2.0
PAGE_S = 12.0
STOP_S = 3.0
TOTAL_SAMPLES = 222705  # 20.2 s

WIDTH = 1809  # int(pi * 576): the pixels of one line at 576 IOC
HEIGHT = 24  # a half page a half, the bars flipped between them
BARS = [0, 32, 64, 96, 128, 160, 192, 224, 255]  # the nine bars' levels

HALVES = 8  # the phasing's black/white half-lines


def _pixel_hz(value):
    """The audio frequency of a pixel value, 0-255 to 1500-2300 Hz."""
    return FREQ_BLACK + (FREQ_WHITE - FREQ_BLACK) * value / 255.0


def _segments():
    """The whole audio as (frequency, duration) pairs; None is silence."""
    yield None, LEAD_S
    yield FREQ_START, START_S
    for half in range(HALVES):
        yield (FREQ_WHITE if half % 2 == 0 else FREQ_BLACK), PHASING_S / HALVES
    for line in range(HEIGHT):
        bars = BARS if line < HEIGHT // 2 else list(reversed(BARS))
        for value in bars:
            yield _pixel_hz(value), PAGE_S / HEIGHT / len(BARS)
    yield FREQ_STOP, STOP_S


EPS = 1e-3  # guards the time cursor's accumulated float drift at boundaries


def _emit(modulator):
    """Run `modulator(freq)` at every IQ sample, in segment order.

    Each sample carries the frequency of the segment covering its instant,
    so a boundary between segments lands on the first sample after it.
    """
    pos = 0.0  # the time cursor, in IQ samples
    for freq, span in _segments():
        end = pos + span * RATE
        for _ in range(math.ceil(pos - EPS), math.ceil(end - EPS)):
            modulator(freq)
        pos = end
    assert abs(pos - TOTAL_SAMPLES) < EPS


class _Usb:
    """USB on a suppressed carrier: the analytic audio, shifted up."""

    def __init__(self):
        self.out = array("f")
        self._phase = 0.0

    def __call__(self, freq):
        if freq is not None:
            self._phase += 2.0 * math.pi * (CARRIER + freq) / RATE
            re = AMPLITUDE * math.cos(self._phase)
        else:
            re = 0.0
        self.out.append(re)
        self.out.append(0.0 if freq is None else AMPLITUDE * math.sin(self._phase))


def _write(out_dir, name, samples, center, lower_edge, upper_edge):
    """Write one SigMF pair; the annotation marks the page's samples."""
    if sys.byteorder != "little":
        samples.byteswap()
    data = out_dir / (name + ".sigmf-data")
    data.write_bytes(samples.tobytes())
    meta = {
        "annotations": [
            {
                "core:freq_lower_edge": lower_edge,
                "core:freq_upper_edge": upper_edge,
                "core:sample_count": int(PAGE_S * RATE),
                "core:sample_start": int((LEAD_S + START_S + PHASING_S) * RATE),
                "zeta:source": "synthesised",
            }
        ],
        "captures": [
            {
                "core:datetime": datetime.now(timezone.utc).strftime(
                    "%Y-%m-%dT%H:%M:%SZ"
                ),
                "core:frequency": center,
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
    print(f"wrote {meta_path} and {data} ({data.stat().st_size} bytes)")


def main():
    root = Path(os.environ.get("ZETA_FIXTURES_DIR",
                               Path(__file__).resolve().parents[1] / "modes"))
    out_dir = root / "fixtures"
    out_dir.mkdir(parents=True, exist_ok=True)

    usb = _Usb()
    _emit(usb)
    assert len(usb.out) == 2 * TOTAL_SAMPLES
    _write(out_dir, "wefax-usb", usb.out, CENTER,
           int(CENTER + CARRIER + FREQ_BLACK), int(CENTER + CARRIER + FREQ_WHITE))


if __name__ == "__main__":
    main()
