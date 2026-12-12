"""Build the SSTV IQ fixtures: the same Robot 36 audio the wrapper's own
tests generate (test/make_sstv.py in intercept-rx), modulated twice.

- sstv-usb: USB on a suppressed carrier 2.4 kHz above the capture centre
  (for the sstv_decode row, whose SSB demod tunes the carrier itself);
- sstv-nbfm: NBFM on a 2.4 kHz carrier with 2.3 kHz deviation, the audio
  waveform frequency-modulating the carrier (for the sstv_fm_decode row).

A frame is 37.9 s, so each fixture is 4.9 MB of cf32_le at 16 kHz (a
third of the decoder's 48 kHz, so the demod's resampling is exact, and
half the audio again of headroom above the 2.3 kHz of the tones). Both
are over the megabyte the plan keeps out of git, so they write under
$ZETA_FIXTURES_DIR (unset: this repository's modes/), at
fixtures/sstv-usb.sigmf-data and fixtures/sstv-nbfm.sigmf-data.
"""
import json
import math
import os
import sys
from array import array
from datetime import datetime, timezone
from pathlib import Path

RATE = 16000
AMPLITUDE = 0.45
CARRIER = 2400.0    # Hz above the capture centre: the USB carrier / FM rest frequency
DEVIATION = 2300.0  # Hz of FM deviation, the SSTV tone range itself
FREQ_MAX = 2300.0

CENTER_USB = 14230000    # 14.230 MHz, the 20 m SSTV calling frequency
CENTER_NBFM = 144500000  # 144.5 MHz, 2 m SSTV over NBFM

FREQ_LEADER = 1900.0
FREQ_BREAK = 1200.0
FREQ_BIT_1 = 1100.0
FREQ_BIT_0 = 1300.0
FREQ_SYNC = 1200.0
FREQ_BLACK = 1500.0
FREQ_WHITE = 2300.0
FREQ_PORCH = 1500.0

VIS_CODE = 8  # Robot36, as the wrapper's tests transmit
WIDTH = 320
HEIGHT = 240
CR = 95   # chroma red, constant over the picture
CB = 160  # chroma blue
BARS = [64, 96, 128, 160, 192]  # luminance of the five 64-pixel bars

LEAD_S = 0.5
TAIL_S = 0.5
HEADER_S = 0.910           # leader, break, leader and the ten VIS bits
PICTURE_S = HEIGHT * 0.150
TOTAL_SAMPLES = int((LEAD_S + HEADER_S + PICTURE_S + TAIL_S) * RATE)


def _pixel_hz(value):
    """The audio frequency of a pixel value, 0-255 to 1500-2300 Hz."""
    return FREQ_BLACK + (FREQ_WHITE - FREQ_BLACK) * value / 255.0


def _vis_bits():
    bits = [(VIS_CODE >> i) & 1 for i in range(7)]  # LSB first
    bits.append(sum(bits) % 2)  # even parity, sent as one more bit
    return bits


def _segments():
    """The whole audio as (frequency, duration) pairs; None is silence."""
    yield None, LEAD_S
    yield FREQ_LEADER, 0.300
    yield FREQ_BREAK, 0.010
    yield FREQ_LEADER, 0.300
    yield FREQ_SYNC, 0.030  # the start bit
    for bit in _vis_bits():
        yield (FREQ_BIT_1 if bit else FREQ_BIT_0), 0.030
    yield FREQ_SYNC, 0.030  # the stop bit, into the first line's sync pulse
    for line in range(HEIGHT):
        bars = BARS if line < HEIGHT // 2 else list(reversed(BARS))
        yield FREQ_SYNC, 0.009
        yield FREQ_PORCH, 0.003
        for value in [v for v in bars for _ in range(64)]:
            yield _pixel_hz(value), 0.088 / WIDTH
        yield FREQ_PORCH, 0.006  # the luminance/chroma separator
        for _ in range(WIDTH):
            yield _pixel_hz(CR if line % 2 == 0 else CB), 0.044 / WIDTH
    yield None, TAIL_S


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


class _Nbfm:
    """NBFM: the audio waveform frequency-modulates the carrier."""

    def __init__(self):
        self.out = array("f")
        self._audio = 0.0  # the audio's phase, radians
        self._phase = 0.0  # the carrier's phase, radians

    def __call__(self, freq):
        if freq is not None:
            self._audio += 2.0 * math.pi * freq / RATE
            self._phase += (2.0 * math.pi * CARRIER + 2.0 * math.pi * DEVIATION
                            * math.sin(self._audio)) / RATE
        else:
            self._phase += 2.0 * math.pi * CARRIER / RATE
        self.out.append(AMPLITUDE * math.cos(self._phase))
        self.out.append(AMPLITUDE * math.sin(self._phase))


def _write(out_dir, name, samples, center, lower_edge, upper_edge):
    """Write one SigMF pair; the annotation marks the picture's samples."""
    if sys.byteorder != "little":
        samples.byteswap()
    data = out_dir / (name + ".sigmf-data")
    data.write_bytes(samples.tobytes())
    meta = {
        "annotations": [
            {
                "core:freq_lower_edge": lower_edge,
                "core:freq_upper_edge": upper_edge,
                "core:sample_count": int(PICTURE_S * RATE),
                "core:sample_start": int((LEAD_S + HEADER_S) * RATE),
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
    _write(out_dir, "sstv-usb", usb.out, CENTER_USB,
           int(CENTER_USB + CARRIER + FREQ_BIT_1), int(CENTER_USB + CARRIER + FREQ_MAX))

    nbfm = _Nbfm()
    _emit(nbfm)
    assert len(nbfm.out) == 2 * TOTAL_SAMPLES
    _write(out_dir, "sstv-nbfm", nbfm.out, CENTER_NBFM,
           int(CENTER_NBFM + CARRIER - DEVIATION - FREQ_MAX),
           int(CENTER_NBFM + CARRIER + DEVIATION + FREQ_MAX))


if __name__ == "__main__":
    main()
