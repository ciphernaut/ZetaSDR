"""Build the DSC IQ fixture: the two calls the wrapper's own tests generate
(test/make_dsc.py in intercept-rx), their FSK audio frequency-modulating a
carrier at the capture centre, 156.525 MHz (VHF channel 70).

ITU-R M.493 on VHF channel 70 is 1200-baud FSK over a 1700 Hz subcarrier:
the mark (2100 Hz) is the B state, binary 0, and the space (1300 Hz) is
the Y state, binary 1. Each character is a 10-bit symbol: 7 information
bits LSB first, then 3 check bits, MSB first, that give the count of B
elements among the information bits.

The frame below is the one the pinned decoder (utils/dsc/decoder.py, an
unchanged copy from iNTERCEPT) syncs on, built per ITU-R M.493:

1. a 25-bit dot pattern of alternating bits — the decoder triggers at 20
   alternations, leaving the remaining dot bits inside its fine-sync
   window (it tests bit offsets 0-9 to find the symbol grid);
2. the call's symbols on a 10-bit grid: the format specifier, a filler,
   the format specifier again, then the field symbols at every even
   position with filler 121 between them — the decoder de-interleaves
   stride 2 from the format specifier (its anchor) and reads one
   de-duplicated sequence;
3. the end-of-sequence symbol 127 ends the call.

The two calls are an individual routine call between two test MMSIs
(999 is not an assigned Maritime Identification Digit, so no real
station can hold these identities) and a distress alert from a third,
with its position at the demo station, Brisbane Airport (27°23'S,
153°07'E), and a subsequent-communications telecommand.

The audio from the wrapper's tests — a phase-continuous FSK subcarrier
between 2100 Hz (mark) and 1300 Hz (space) — frequency-modulates the
carrier with 2.5 kHz of peak deviation, the channel's own figure, so the
entry demodulator's `nbfm_demod` at 2.5 kHz recovers the subcarrier at
full scale.

The pair is 233 kB of cf32_le at a 16 kHz IQ rate, a third of the
decoder's 48 kHz audio (so the demod's resampling is exact) and wide
enough for the ±4.6 kHz Carson bandwidth of the modulated carrier. It
writes under $ZETA_FIXTURES_DIR (unset: this repository's modes/), at
fixtures/dsc-156525k.sigmf-data and fixtures/dsc-156525k.sigmf-meta.
"""
import json
import math
import os
import sys
from array import array
from datetime import datetime, timezone
from pathlib import Path

RATE = 16000  # the IQ rate: a third of the decoder's 48 kHz audio
BAUD = 1200
BIT_S = 1.0 / BAUD
DEVIATION = 2500  # Hz of peak FM deviation, the channel's own figure

MARK_HZ = 2100.0  # binary 0, the B state
SPACE_HZ = 1300.0  # binary 1, the Y state

CENTER = 156525000  # VHF channel 70, the row's centre
CARSON_HZ = 4600  # DEVIATION plus the mark, the modulated carrier's skirt

AMPLITUDE = 0.45  # of the IQ pair, fade margin below unity

DOT_BITS = 25  # the VHF dot pattern, with 4 spare bits for fine sync
FILLER_SYMBOL = 121  # the M.493 filler, sent between content symbols

LEAD_S = 0.5  # of silence, settling the demodulator
GAP_S = 1.0  # of silence between the calls
TAIL_S = 0.5  # of silence, flushed at the end of the input

# The two test calls. Identity fields are 10 digit strings (five symbols
# of two digits); 999 is a test range, not a real MID.
CALLS = [
    {  # an individual routine call between two test stations
        "format": 120,
        "dest_digits": "9990000010",  # called station, MMSI 999000001
        "category": 100,  # ROUTINE
        "self_digits": "9990000020",  # calling station, MMSI 999000002
        "telecommand1": 118,  # TEST
        "telecommand2": 126,  # NO_INFORMATION
        "frequency1_digits": "156525",  # 156.525 MHz, channel 70
        "frequency2_symbols": [126, 126, 126],  # no information
        "eos": 127,
    },
    {  # a distress alert from a third station at the demo station
        "format": 112,
        "self_digits": "9990000030",  # vessel in distress, MMSI 999000003
        "nature": 107,  # UNDESIGNATED
        "quadrant": 2,  # south, east
        "lat_deg": 27,
        "lat_min": 23,
        "lon_deg": 153,
        "lon_min": 7,
        "time_symbols": [3, 42],  # 03:42 UTC
        "telecommand4": 100,  # subsequent communications: telephony
        "eos": 127,
    },
]


def _symbol_bits(value):
    """The 10 wire bits of one symbol, per ITU-R M.493 Annex 1."""
    bits = [(value >> i) & 1 for i in range(7)]  # information, LSB first
    b_elements = 7 - sum(bits)  # check bits: the count of B elements
    bits += [(b_elements >> s) & 1 for s in (2, 1, 0)]  # MSB first
    return bits


def _field_symbols(digits):
    """Two-digit symbols for a digit string of even length."""
    if len(digits) % 2:
        raise ValueError(f"a symbol field has an odd digit count: {digits}")
    return [int(digits[i : i + 2]) for i in range(0, len(digits), 2)]


def _position_digits(call):
    """The 10 M.493 position digits: quadrant, latitude, longitude."""
    return (
        f"{call['quadrant']}{call['lat_deg']:02d}{call['lat_min']:02d}"
        f"{call['lon_deg']:03d}{call['lon_min']:02d}"
    )


def _call_symbols(call):
    """The de-interleaved content sequence of one call."""
    content = [call["format"], call["format"]]
    if "dest_digits" in call:  # a selective call carries an address
        content += _field_symbols(call["dest_digits"])
        content.append(call["category"])
    content += _field_symbols(call["self_digits"])
    if "telecommand1" in call:  # M.493 Tables 5: an individual call
        content += [call["telecommand1"], call["telecommand2"]]
        content += _field_symbols(call["frequency1_digits"])
        content += list(call["frequency2_symbols"])
    else:  # M.493 Table 4: a distress alert
        content.append(call["nature"])
        content += _field_symbols(_position_digits(call))
        content += list(call["time_symbols"])
        content.append(call["telecommand4"])
    content.append(call["eos"])
    return content


def _call_bits(call):
    """The call's wire bits: the dot pattern, then the symbol grid."""
    bits = [i % 2 for i in range(DOT_BITS)]  # 0, 1, 0, ...
    for symbol in _call_symbols(call):
        bits += _symbol_bits(symbol)
        bits += _symbol_bits(FILLER_SYMBOL)
    return bits


EPS = 1e-3  # guards the time cursor's accumulated float drift at boundaries


def _main():
    """Emit the modulated capture, then write the SigMF pair."""
    marks = []  # the (first, last, call) of each call, for its annotation
    mark = None  # the (first IQ sample, call) of the call under emission
    out = array("f")
    phase = 0.0  # the carrier's phase, radians, continuous across bits
    audio_phase = 0.0  # the audio tone's phase, radians
    pos = 0.0  # the time cursor, in IQ samples

    def spans():
        """The whole capture as (audio frequency or None, seconds, call or None)."""
        yield None, LEAD_S, None
        for index, call in enumerate(CALLS):
            if index:
                yield None, GAP_S, None
            for bit in _call_bits(call):
                yield (MARK_HZ if bit == 0 else SPACE_HZ), BIT_S, call
        yield None, TAIL_S, None

    for freq, span, call in spans():
        end = pos + span * RATE
        if freq is not None and mark is None:
            mark = (math.ceil(pos - EPS), call)
        for _ in range(math.ceil(pos - EPS), math.ceil(end - EPS)):
            if freq is None:
                out.append(0.0)
                out.append(0.0)
            else:
                audio_phase += 2.0 * math.pi * freq / RATE
                phase += 2.0 * math.pi * DEVIATION * math.sin(audio_phase) / RATE
                out.append(AMPLITUDE * math.cos(phase))
                out.append(AMPLITUDE * math.sin(phase))
        if freq is None and mark is not None:
            first, call = mark
            marks.append((first, call, math.ceil(pos - EPS)))
            mark = None
        pos = end
    assert not marks or marks[-1][2] - marks[-1][0] > 0, marks
    assert mark is None and len(marks) == len(CALLS), marks

    if sys.byteorder != "little":
        out.byteswap()
    # $ZETA_FIXTURES_DIR, where `zeta modes check` looks a relative fixture
    # path up; unset, the modes directory this script lives under.
    root = Path(
        os.environ.get("ZETA_FIXTURES_DIR", Path(__file__).resolve().parents[1])
    )
    out_dir = root / "fixtures"
    out_dir.mkdir(parents=True, exist_ok=True)
    data = out_dir / "dsc-156525k.sigmf-data"
    data.write_bytes(out.tobytes())
    meta = {
        "annotations": [
            {
                "core:freq_lower_edge": CENTER - CARSON_HZ,
                "core:freq_upper_edge": CENTER + CARSON_HZ,
                "core:sample_count": last - first,
                "core:sample_start": first,
                # The caller's MMSI: the first 9 of the call's 10 identity digits.
                "zeta:expected": {"source_mmsi": call["self_digits"][:9]},
                "zeta:source": "synthesised",
            }
            for first, call, last in marks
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
    meta_path = out_dir / "dsc-156525k.sigmf-meta"
    meta_path.write_text(json.dumps(meta, indent=2) + "\n")
    total = len(out) // 2
    print(
        f"wrote {meta_path} and {data} "
        f"({data.stat().st_size} bytes, {total} samples, "
        f"{total / RATE:.2f} s, {len(marks)} calls)"
    )


if __name__ == "__main__":
    _main()
