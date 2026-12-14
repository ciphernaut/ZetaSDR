"""Build the Morse IQ fixture: the keyed tone the wrapper's own tests
generate (test/make_morse.py in intercept-rx), on a suppressed carrier at
the capture centre, 7.030 MHz — one CQ call, as a decoder meets it on air.

The signal is a 700 Hz tone keyed at 12 words a minute, the standard
ITU-R M.1172 timing: a dit is 1.2 s / WPM (100 ms), a dah 3 dits, the
intra-character gap 1 dit, the character gap 3 dits and the word gap
7 dits. The text is a CQ call from N0CALL, a callsign no licence holder
has: it exists for tests. The tone is USB of the suppressed carrier, so
the entry demodulator's `ssb_demod` on the upper sideband recovers it;
white noise is added per IQ component, an audio SNR of 9 dB.

Before the text comes a key-down a beacon sends as a tuning stroke: the
decoder's tone tracker locks on it rather than hunting the noise, and it
decodes as the word `T`, which the row's test expects. Before that is
digital silence: the demodulator's level guard reads it as such whatever
the check job's late join cuts of it, never as stray keying.

The pair is 368 kB of ci8 at a 7350 Hz IQ rate — the decoder's 22050 Hz
audio divided by three, so the demod's resampling is exact — over 25.6 s:
1.5 s of silence, the stroke, the text, and a 2.5 s tail. It writes under
$ZETA_FIXTURES_DIR (unset: this repository's modes/), at
fixtures/morse-7030k.sigmf-data and fixtures/morse-7030k.sigmf-meta.
"""
import json
import math
import os
import random
import sys
from array import array
from datetime import datetime, timezone
from pathlib import Path

RATE = 7350  # the IQ rate: the decoder's 22050 divided by three
AUDIO_RATE = 22050  # the decoder's only rate
TONE_HZ = 700.0
WPM = 12
AMPLITUDE = 0.2
NOISE_STD = 0.05  # per IQ component, an audio SNR of 9 dB
NOISE_SEED = 20261210  # a fixed seed, so the fixture is reproducible

CENTER = 7023000  # 7.030 MHz, the 40 m QRP calling frequency
SIGNAL_HZ = 1400  # the keyed tone and its sidebands, above the carrier

TEXT = "CQ CQ TEST DE N0CALL K"
RUNS = 1
TUNE_S = 0.6  # one key-down before the text, a beacon's tuning stroke

LEAD_S = 1.5  # of digital silence before the stroke, cut anywhere by the job's slow join
LEAD_NOISE_STD = 0.0  # silence: the decoder's level guard reads it as such, never as keying
RUN_GAP_S = 2.5  # of silence between the runs, past the wrapper's 2 s gap
TAIL_S = 2.5  # of silence, splitting the runs when the file repeats

# The Morse alphabet, as ITU-R M.1672 sends it.
MORSE = {
    "A": ".-", "B": "-...", "C": "-.-.", "D": "-..", "E": ".",
    "F": "..-.", "G": "--.", "H": "....", "I": "..", "J": ".---",
    "K": "-.-", "L": ".-..", "M": "--", "N": "-.", "O": "---",
    "P": ".--.", "Q": "--.-", "R": ".-.", "S": "...", "T": "-",
    "U": "..-", "V": "...-", "W": ".--", "X": "-..-", "Y": "-.--",
    "Z": "--..", "0": "-----", "1": ".----", "2": "..---", "3": "...--",
    "4": "....-", "5": ".....", "6": "-....", "7": "--...", "8": "---..",
    "9": "----.",
}


def _unit():
    """The dit length in seconds, per the 12-WPM standard timing."""
    return 1.2 / WPM


def _keying(t0):
    """The (start, duration) of each keyed element of one run of the stroke and TEXT."""
    unit = _unit()
    # A key-down first, a beacon's tuning stroke: the decoder's tone tracker locks
    # on it, not on a noise peak of the silence before, and it reads as the word T.
    elements = [(t0, TUNE_S)]
    t = t0 + TUNE_S + 7 * unit  # the word gap after the stroke
    for wi, word in enumerate(TEXT.split(" ")):
        if wi:
            t += 7 * unit  # the word gap
        for ci, char in enumerate(word):
            if ci:
                t += 3 * unit  # the character gap
            for ei, element in enumerate(MORSE[char]):
                if ei:
                    t += unit  # the intra-character gap
                duration = (3 if element == "-" else 1) * unit
                elements.append((t, duration))
                t += duration
    return elements, t


def _main():
    """Emit the modulated capture, then write the SigMF pair."""
    elements, runs = [], []
    start = LEAD_S
    for _ in range(RUNS):
        run, end = _keying(start)
        elements += run
        runs.append((start, end))
        start = end + RUN_GAP_S
    total = start - RUN_GAP_S + TAIL_S
    samples = int(round(total * RATE))

    # The keying envelope, as the decoder sees it: 1 over each element.
    envelope = bytearray(samples)
    for start_time, duration in elements:
        i0 = int(round(start_time * RATE))
        i1 = int(round((start_time + duration) * RATE))
        envelope[i0:i1] = b"\x01" * (i1 - i0)

    out = array("b")
    rng = random.Random(NOISE_SEED)
    phase = 0.0  # the tone's phase, radians, continuous across keying
    lead_samples = int(round(LEAD_S * RATE))
    for n in range(samples):
        phase += 2.0 * math.pi * TONE_HZ / RATE
        amp = AMPLITUDE if envelope[n] else 0.0
        # A quieter floor over the lead: the decoder's threshold rides above it, so
        # the quiet join reads as silence, never as stray keying.
        std = LEAD_NOISE_STD if n < lead_samples else NOISE_STD
        re = amp * math.cos(phase) + rng.gauss(0.0, std)
        im = amp * math.sin(phase) + rng.gauss(0.0, std)
        out.append(max(-128, min(127, round(127.0 * re))))
        out.append(max(-128, min(127, round(127.0 * im))))

    # $ZETA_FIXTURES_DIR, where `zeta modes check` looks a relative fixture
    # path up; unset, the modes directory this script lives under.
    root = Path(
        os.environ.get("ZETA_FIXTURES_DIR", Path(__file__).resolve().parents[1])
    )
    out_dir = root / "fixtures"
    out_dir.mkdir(parents=True, exist_ok=True)
    data = out_dir / "morse-7030k.sigmf-data"
    data.write_bytes(out.tobytes())
    meta = {
        "annotations": [
            {
                "core:freq_lower_edge": CENTER,
                "core:freq_upper_edge": CENTER + SIGNAL_HZ,
                "core:sample_count": int(round(runs[-1][1] * RATE))
                - int(round(runs[0][0] * RATE)),
                "core:sample_start": int(round(runs[0][0] * RATE)),
                "zeta:expected": {"text": TEXT},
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
            "core:datatype": "ci8",
            "core:sample_rate": RATE,
            "core:version": "1.0.0",
        },
    }
    meta_path = out_dir / "morse-7030k.sigmf-meta"
    meta_path.write_text(json.dumps(meta, indent=2) + "\n")
    print(
        f"wrote {meta_path} and {data} "
        f"({data.stat().st_size} bytes, {samples} samples, "
        f"{samples / RATE:.2f} s, {len(elements)} keyed elements)"
    )


if __name__ == "__main__":
    _main()
