"""Decision cases for the agent check's bench, made from signals whose mode is known.

A decision case asks which decoder mode fits one signal. Its `state` is the node's own
layer-1 measurement of the signal (`zeta classify`'s `features`) as text, `expect` is the
mode the signal is known to be, and `dsp` is what the classifier itself chose.

    python3 -I scripts/agent-check/bench_gen.py --self-test

The cases are made by `agent-check.py --make-decide-cases` (from the captures that
`zeta modes check --keep DIR` leaves) and `--from-capture` (one capture the operator
names). Standard library only.
"""

import calendar
import json
import math
import os
import shutil
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench_profiles as bench  # noqa: E402
from bench_profiles import BenchError  # noqa: E402

QUESTION = "Which decoder mode fits this signal best?"


def _flat(obj, prefix=""):
    for k, v in obj.items():
        if isinstance(v, dict):
            yield from _flat(v, f"{prefix}{k}.")
        elif v is not None:
            yield f"{prefix}{k}", v


def _value(v):
    """One value as text: a float to 3 significant figures, in fixed point (never an
    exponent; no `.0` when whole); a boolean as `true`/`false`; an integer as is."""
    if isinstance(v, bool):
        return "true" if v else "false"
    if isinstance(v, float):
        r = float(f"{v:.3g}")
        if r == int(r):
            return str(int(r))
        places = max(0, 2 - math.floor(math.log10(abs(r))))
        return f"{r:.{places}f}".rstrip("0").rstrip(".")
    if isinstance(v, (int, str)):
        return str(v)
    return json.dumps(v, sort_keys=True)


# The FeatureRecord's absolute frequencies, flattened. Widths, spacings, deviations and
# rates are relative and always kept.
ABSOLUTE = ("center_hz", "ssb.dial_hz")


def state_text(features, absolute=True):
    """`features` (a `FeatureRecord`) as one line: `key value` pairs joined by `, `,
    keys sorted, null values dropped, a nested object flattened as `outer.inner`.
    Floating-point values are rounded to 3 significant figures, so a re-run of the
    same capture is likely to give the same text; integers (Hz, baud) are kept whole.
    With `absolute=False` the absolute frequencies (ABSOLUTE) are left out: the tracked
    cases' synthesised signals sit at arbitrary or well-known centres, which would hint
    at the answer or point away from it."""
    return ", ".join(f"{k} {_value(v)}" for k, v in sorted(_flat(features))
                     if absolute or k not in ABSOLUTE)


def dsp_mode(classification, modes):
    """The mode the classification's `choice` names, when it is one of `modes`: its
    `row`, else the first row its job attaches (a rider, such as rds_decode on a
    wfm_demod job); `"unknown"` otherwise, and when the choice is null or cannot tell."""
    choice = classification.get("choice") or {}
    named = [choice.get("row")] + list((choice.get("job") or {}).get("attach") or [])
    return next((m for m in named if m in modes), "unknown")


def make_case(case_id, features, classification, expect_mode, modes, absolute=True):
    """A decision case: the measurement as `state` (`absolute` as in `state_text`), one
    enum field `mode` over `modes` and `unknown`, the known mode in `expect` and the
    classifier's answer in `dsp`."""
    return {"id": case_id, "kind": "decide", "state": state_text(features, absolute),
            "fields": {"mode": {"type": "enum", "choices": list(modes) + ["unknown"],
                                "description": QUESTION}},
            "expect": {"mode": expect_mode},
            "dsp": {"mode": dsp_mode(classification, modes)}}


# ---------------------------------------------------------------- measuring a capture


class GenError(BenchError):
    """Why one capture gave no measurement."""


SOURCE = "capture"
SECONDS = 2  # the span classified: the ring's first two seconds
READY_S = 60  # how long the ring may take to hold them
POLL_S = 0.3
POLL_CALL_S = 10  # one `source list` while waiting


def parse_datetime(text):
    """SigMF `core:datetime` (`YYYY-MM-DDTHH:MM:SS[.fraction]Z`) as nanoseconds since
    the epoch, the form the node's file source reads."""
    body = text[:-1] if isinstance(text, str) and text.endswith("Z") else None
    main, _, frac = (body or "").partition(".")
    try:
        secs = calendar.timegm(time.strptime(main, "%Y-%m-%dT%H:%M:%S"))
        if len(main) != 19 or (frac and not frac.isdigit()) or (_ and not frac):
            raise ValueError
    except ValueError:
        raise GenError(f"core:datetime {text!r} is not YYYY-MM-DDTHH:MM:SS[.f]Z")
    return secs * 10**9 + int((frac[:9] or "0").ljust(9, "0"))


def read_meta(path):
    """(centre Hz, sample rate, start ns) of a SigMF capture's first capture segment;
    the start is 0 without a `core:datetime`, as the node reads it."""
    try:
        with open(path) as f:
            meta = json.load(f)
        cap = meta["captures"][0]
        center, rate = int(cap["core:frequency"]), int(meta["global"]["core:sample_rate"])
    except (OSError, ValueError, KeyError, IndexError, TypeError) as e:
        raise GenError(f"{path}: not a SigMF capture ({type(e).__name__}: {e})")
    start = cap.get("core:datetime")
    return center, rate, 0 if start is None else parse_datetime(start)


def _error(value, stderr):
    if isinstance(value, dict) and "error" in value:
        return json.dumps(value, sort_keys=True)[:300]
    return (stderr or "no answer").strip()[-300:]


def mode_ids(node):
    """The ids of the node's mode rows; a GenError carrying the `modes list` failure when
    the node cannot answer it."""
    rc, value, stderr = node.call(["modes", "list"])
    if rc != 0 or not isinstance(value, dict):
        raise GenError(f"modes list: {_error(value, stderr)}")
    rows = (value.get("value") or {}).get("modes") or []
    return sorted(row["id"] for row in rows if isinstance(row.get("id"), str))


def classify_span(node, center_hz, width_hz, start_ns, clock, sleep):
    """`zeta classify`'s answer for the first SECONDS of the ring, from `start_ns` (the
    capture's own start, where the file source's ring begins), at `center_hz`,
    `width_hz` wide, once the ring holds them. A fixed span gives the same samples, so
    the same measurement, on every run."""
    deadline = clock() + READY_S
    held = 0.0
    while True:
        rc, value, stderr = node.call(["source", "list"], timeout=POLL_CALL_S)
        if rc != 0 or not isinstance(value, dict):
            raise GenError(f"source list: {_error(value, stderr)}")
        src = next((s for s in value.get("value") or [] if s.get("id") == SOURCE), {})
        if src.get("fault"):
            raise GenError(f"the source faulted: {json.dumps(src['fault'])[:200]}")
        held = (src.get("ring") or {}).get("run_s") or 0.0
        if held >= SECONDS + 0.2:
            break
        if clock() >= deadline:
            raise GenError(f"the ring held {held:.1f} s of {SECONDS} s after {READY_S} s")
        sleep(POLL_S)
    rc, value, stderr = node.call(["classify", "--source", SOURCE, "--start-ns", str(start_ns),
                                   "--end-ns", str(start_ns + SECONDS * 10**9), "--center-hz",
                                   str(center_hz), "--bandwidth-hz", str(width_hz)])
    if rc != 0 or not isinstance(value, dict) or not isinstance(value.get("value"), dict):
        raise GenError(f"classify: {_error(value, stderr)}")
    return value["value"]


def measure(zeta, meta_path, mode, work, start_node, clock=None, sleep=None,
            known_modes=False):
    """(features, classification) of one capture, played by a scratch node with the
    capture as its file source; the span is the capture's first SECONDS (see
    `classify_span`). The band is the capture's centre and its whole sample rate: it is
    not sized from the mode's row, since a band fitted to the expected mode hints the
    classifier at the answer (the mode is not read for the band). With `known_modes`, a
    `mode` that is no row of the node is a GenError naming the node's modes, before
    anything is classified."""
    clock, sleep = clock or time.monotonic, sleep or time.sleep
    center_hz, rate, start_ns = read_meta(meta_path)
    # the mode is checked before any path is built from it; the run dir is then checked to
    # sit inside `work` before it is removed
    if not isinstance(mode, str) or mode in ("", ".", "..") or "/" in mode or "\\" in mode:
        raise GenError(f"mode {mode!r} names no scratch directory")
    run_dir = bench.inside(work, os.path.join(work, bench.scratch_part(mode)))
    shutil.rmtree(run_dir, ignore_errors=True)
    os.makedirs(run_dir)
    try:
        node = start_node(zeta, run_dir, os.path.abspath(meta_path))
    except (RuntimeError, OSError) as e:
        raise GenError(f"the node did not start: {e}")
    try:
        if known_modes:
            ids = mode_ids(node)  # its failure is reported as such
            if mode not in ids:
                raise GenError(f"the node has no mode {mode}; its modes are "
                               + ", ".join(ids))
        classification = classify_span(node, center_hz, rate, start_ns, clock, sleep)
    except (RuntimeError, OSError) as e:  # a CLI call that could not run, or timed out
        raise GenError(str(e))
    finally:
        node.stop()
    features = classification.get("features")
    if not isinstance(features, dict):
        raise GenError("the classifier made no measurement (features is null)")
    return features, classification


def read_kept(keep_dir):
    """`keep_dir`'s `kept.json` entries; a malformed index is a BenchError."""
    path = os.path.join(keep_dir, "kept.json")
    try:
        with open(path) as f:
            kept = json.load(f)
    except (OSError, ValueError) as e:
        raise BenchError(f"{keep_dir}: no readable kept.json ({e})")
    if not isinstance(kept, list):
        raise BenchError(f"{path}: not a list")
    seen = set()
    for i, entry in enumerate(kept):
        if not (isinstance(entry, dict) and isinstance(entry.get("mode"), str)
                and isinstance(entry.get("meta"), str)):
            raise BenchError(f"{path}: entry {i} needs a mode and a meta")
        if entry["mode"] in seen:
            raise BenchError(f"{path}: mode {entry['mode']} is kept twice")
        seen.add(entry["mode"])
    return kept


def make_cases(zeta, keep_dir, work, start_node, log=print, **clock):
    """The decision cases of every capture in `keep_dir`'s `kept.json`, id
    `decide-<mode>`, their states without absolute frequencies (`absolute=False`). A
    capture that gives no measurement is logged as `skipped <mode>: <reason>` and left
    out; the choices are the modes that made a case, sorted."""
    kept = read_kept(keep_dir)
    measured = []
    for entry in kept:
        mode = entry["mode"]
        try:
            measured.append((mode, *measure(zeta, os.path.join(keep_dir, entry["meta"]),
                                            mode, work, start_node, **clock)))
        except GenError as e:
            log(f"skipped {mode}: {e}")
    modes = sorted(m for m, _, _ in measured)
    return [make_case(f"decide-{m}", f, c, m, modes, absolute=False)
            for m, f, c in measured]


def case_from_capture(zeta, meta_path, mode, modes, work, start_node, **clock):
    """The decision case of one capture the operator names, of mode `mode`; id
    `decide-local-<stem>`. Its state keeps the absolute frequencies: a real signal's
    frequency is fair evidence. A capture that gives no measurement is a GenError."""
    stem = os.path.basename(meta_path)
    stem = stem[:-len(".sigmf-meta")] if stem.endswith(".sigmf-meta") else stem
    features, classification = measure(zeta, meta_path, mode, work, start_node,
                                       known_modes=True, **clock)
    return make_case(f"decide-local-{stem}", features, classification, mode, modes)


WALL_CLOCK = ("start_ns", "end_ns", "t_ns", "latest_ns")


def check_cases(cases):
    """What is wrong with a tracked (generated) case set, one line per problem; [] when
    nothing. Each case is a decide case whose `expect` and `dsp` are among its choices,
    its state carries no span, time or absolute frequency, and every case's choices are
    the set's modes, sorted, then `unknown`."""
    problems, seen = [], set()
    modes = sorted({(c.get("expect") or {}).get("mode") for c in cases} - {None})
    for c in cases:
        cid = c.get("id")
        say = lambda what: problems.append(f"{cid}: {what}")  # noqa: E731
        if cid in seen:
            say("a duplicate id")
        seen.add(cid)
        field = (c.get("fields") or {}).get("mode") or {}
        choices = field.get("choices") or []
        if (c.get("kind") != "decide" or field.get("type") != "enum"
                or list(c.get("fields") or {}) != ["mode"]):
            say("not a decide case with one enum field mode")
        if not isinstance(c.get("state"), str) or not c["state"]:
            say("no state")
        elif any(w in c["state"] for w in WALL_CLOCK):
            say(f"the state carries {next(w for w in WALL_CLOCK if w in c['state'])}")
        else:
            keys = [p.split(" ", 1)[0] for p in c["state"].split(", ")]
            found = [k for k in ABSOLUTE if k in keys]
            if found:
                say(f"the state carries an absolute frequency: {', '.join(found)}")
        if choices != modes + ["unknown"]:
            say("the choices are not the cases' modes and unknown")
        for key in ("expect", "dsp"):
            got = (c.get(key) or {}).get("mode")
            if got not in choices:
                say(f"{key} {got} is not a choice")
    return problems


def summary(cases):
    """`N cases, M where the classifier's answer differs from the mode`."""
    differ = sum(c["dsp"] != c["expect"] for c in cases)
    return f"{len(cases)} cases, {differ} where the classifier's answer differs from the mode"


# ---------------------------------------------------------------- self-test

# Trimmed from `zeta classify` on the kept aprs_decode capture, 12.5 kHz wide: a quick
# decode proved the row.
CLASSIFICATION_CHOOSING_APRS = {
    "features": {"bandwidth_hz": 9609, "center_hz": 144800094, "symbol_rate_baud": 1200,
                 "snr_db": 59.22275, "burst": False, "duty": 1.0, "bursts": 1,
                 "burst_ms": 2000.0, "period_ms": None, "order": None,
                 "tone_spacing_hz": None, "symbol_rate_line": "keying", "power99_hz": 4828,
                 "audio_rms_hz": 981, "ssb": None},
    "choice": {"job": {"kind": "aprs_decode", "center_hz": 144800094, "bandwidth_hz": 12500,
                       "params": {}, "attach": []},
               "row": "aprs_decode", "step": 1, "settled": "proved",
               "could_prove": [], "not_tried": [], "reason": None},
}
# Trimmed from `zeta classify` on the kept dmr_decode capture, 48 kHz wide.
CLASSIFICATION_WITH_NO_CHOICE = {
    "features": {"bandwidth_hz": 30094, "center_hz": 100000305, "symbol_rate_baud": None,
                 "snr_db": 76.76564, "burst": True, "duty": 0.99, "bursts": 3,
                 "burst_ms": 680.0, "period_ms": 1210.0, "order": None,
                 "tone_spacing_hz": None, "symbol_rate_line": None, "power99_hz": 7922,
                 "audio_rms_hz": 1484, "ssb": None},
    "choice": {"job": None, "row": None, "step": 1, "settled": "cannot_tell",
               "could_prove": [], "not_tried": [], "reason": "no row serves unknown"},
}
# Trimmed from `zeta classify` on the kept rds_decode capture, 200 kHz wide: the job is
# the demodulator, with the proved rds_decode row attached as its rider.
CLASSIFICATION_WITH_A_RIDER = {
    "choice": {"job": {"kind": "wfm_demod", "center_hz": 100000000, "bandwidth_hz": 170801,
                       "params": {"deemphasis_us": 50}, "attach": ["rds_decode"]},
               "row": "wfm_demod", "step": 1, "settled": "proved", "reason": None},
}


def self_test():
    """Run the cases; print each failure; return the number of failures."""
    bad = []

    def ok(cond, what):
        if not cond:
            bad.append(what)

    def check(fn, what):
        try:
            ok(fn(), what)
        except Exception as e:  # a stub or a bug is one failure, not a crash
            bad.append(f"{what}: {type(e).__name__}: {e}")

    f = {"bandwidth_hz": 11000, "center_hz": 145175000, "snr_db": 21.5,
         "symbol_rate_baud": None, "ssb": {"sideband": "usb", "dial_hz": 1}}
    check(lambda: state_text(f) == "bandwidth_hz 11000, center_hz 145175000, snr_db 21.5, "
          "ssb.dial_hz 1, ssb.sideband usb", "state_text: sorted, nulls dropped, flattened")
    check(lambda: state_text(dict(reversed(list(f.items())))) == state_text(f),
          "state_text: key order does not matter")
    check(lambda: state_text({"snr_db": 59.22275, "duty": 0.098613285, "burst_ms": 2000.0,
                              "period_ms": 115.546875, "burst": False, "bursts": 18})
          == "burst false, burst_ms 2000, bursts 18, duty 0.0986, period_ms 116, "
          "snr_db 59.2", "state_text: floats to 3 significant figures, booleans lower case")
    check(lambda: state_text(CLASSIFICATION_CHOOSING_APRS["features"]) == (
          "audio_rms_hz 981, bandwidth_hz 9609, burst false, burst_ms 2000, bursts 1, "
          "center_hz 144800094, duty 1, power99_hz 4828, snr_db 59.2, symbol_rate_baud 1200, "
          "symbol_rate_line keying"), "state_text: a real record")
    check(lambda: state_text({"bandwidth_hz": 2400000, "snr_db": 1234567.8})
          == "bandwidth_hz 2400000, snr_db 1230000", "state_text: no exponent")
    check(lambda: state_text({"a": 0.0000123456, "b": 0.0, "c": -0.5, "d": -0.00004321})
          == "a 0.0000123, b 0, c -0.5, d -0.0000432", "state_text: no exponent when small")
    check(lambda: state_text(f, absolute=False)
          == "bandwidth_hz 11000, snr_db 21.5, ssb.sideband usb",
          "state_text: absolute=False drops center_hz and ssb.dial_hz")
    check(lambda: "tone_spacing_hz 1325" in state_text(
          {"tone_spacing_hz": 1325, "center_hz": 1}, absolute=False),
          "state_text: absolute=False keeps spacings")

    modes = ["aprs_decode", "pocsag_decode"]

    def aprs_case():
        c = make_case("decide-aprs_decode", f, CLASSIFICATION_CHOOSING_APRS, "aprs_decode",
                      modes)
        return c == {"id": "decide-aprs_decode", "kind": "decide", "state": state_text(f),
                     "fields": {"mode": {"type": "enum",
                                         "choices": ["aprs_decode", "pocsag_decode",
                                                     "unknown"],
                                         "description": QUESTION}},
                     "expect": {"mode": "aprs_decode"}, "dsp": {"mode": "aprs_decode"}}

    check(aprs_case, "make_case: the whole case")
    check(lambda: make_case("x", f, CLASSIFICATION_CHOOSING_APRS, "aprs_decode", modes,
                            absolute=False)["state"] == state_text(f, absolute=False),
          "make_case: absolute=False")
    check(lambda: modes == ["aprs_decode", "pocsag_decode"], "make_case: modes not changed")
    check(lambda: dsp_mode(CLASSIFICATION_WITH_NO_CHOICE, ["aprs_decode"]) == "unknown",
          "dsp_mode: cannot tell is unknown")
    check(lambda: dsp_mode(CLASSIFICATION_CHOOSING_APRS, ["pocsag_decode"]) == "unknown",
          "dsp_mode: a row outside the choices is unknown")
    check(lambda: dsp_mode({"choice": None}, modes) == "unknown",
          "dsp_mode: a null choice (a stored capture's) is unknown")
    check(lambda: dsp_mode(CLASSIFICATION_WITH_A_RIDER, ["rds_decode", "wfm_demod"])
          == "wfm_demod", "dsp_mode: the row first")
    check(lambda: dsp_mode(CLASSIFICATION_WITH_A_RIDER, ["aprs_decode", "rds_decode"])
          == "rds_decode", "dsp_mode: else a rider the job attaches")

    good = [make_case(f"decide-{m}", f, CLASSIFICATION_CHOOSING_APRS, m, modes,
                      absolute=False) for m in modes]
    check(lambda: check_cases([good[0], make_case(
          "decide-pocsag_decode", {"center_hz": 5, "ssb": {"dial_hz": 4}, "snr_db": 3.0}, {},
          "pocsag_decode", modes)]) == [
          "decide-pocsag_decode: the state carries an absolute frequency: center_hz, "
          "ssb.dial_hz"], "check_cases: an absolute frequency in a tracked state")
    check(lambda: check_cases(good) == [], "check_cases: a generated set is well formed")
    check(lambda: check_cases(good[:1]) == [
          "decide-aprs_decode: the choices are not the cases' modes and unknown"],
          "check_cases: choices beyond the cases' modes")
    check(lambda: check_cases([dict(good[0], dsp={"mode": "fm_demod"}), good[1]]) == [
          "decide-aprs_decode: dsp fm_demod is not a choice"], "check_cases: dsp outside")
    check(lambda: check_cases([good[0], dict(good[1], state="start_ns 5, snr_db 3")]) == [
          "decide-pocsag_decode: the state carries start_ns"], "check_cases: a span")
    check(lambda: check_cases([good[0], dict(good[1], id="decide-aprs_decode")]) == [
          "decide-aprs_decode: a duplicate id"], "check_cases: a duplicate id")
    try:
        bad += _generator_self_test()
    except Exception as e:  # a broken generator is a failure, not a crash
        bad.append(f"the generator cases stopped: {type(e).__name__}: {e}")
    for b in bad:
        print("bench_gen self-test FAIL:", b)
    return len(bad)


class _FakeNode:
    """A scratch node's CLI answers, canned: `ring` is the run_s each `source list`
    answers in turn (the last repeats), `classify` the classification (or an error)."""

    def __init__(self, log, ring=(0.5, 2.5), classify=CLASSIFICATION_CHOOSING_APRS,
                 rows=(("aprs_decode", 12500),), earliest=0):
        self.log, self.ring, self.classify, self.rows = log, list(ring), classify, rows
        self.earliest, self.stopped, self.timeouts = earliest, False, []
        self.modes_error = None  # set: `modes list` fails with this detail

    def call(self, args, timeout=None):
        self.log.append(args)
        self.timeouts.append((args[0], timeout))
        if args[:2] == ["source", "list"]:
            run_s = self.ring.pop(0) if len(self.ring) > 1 else self.ring[0]
            return 0, {"result": "sources", "value": [
                {"id": SOURCE, "fault": None, "ring": {"seconds": 10.0, "held_s": run_s,
                                                       "run_s": run_s, "gaps": 0}}]}, ""
        if args[:2] == ["modes", "list"] and self.modes_error:
            return 2, {"error": "unreachable", "detail": self.modes_error}, ""
        if args[:2] == ["modes", "list"]:
            return 0, {"result": "modes", "value": {"modes": [
                {"id": i, "band": {"bandwidth_hz": w}} for i, w in self.rows]}}, ""
        if args[0] == "classify" and int(args[4]) < self.earliest:
            return 2, {"error": "ring", "detail": {"cause": "too_old",
                                                   "requested_ns": int(args[4]),
                                                   "earliest_ns": self.earliest}}, ""
        if args[0] == "classify" and isinstance(self.classify, str):
            return 2, {"error": "invalid", "detail": {"why": self.classify}}, ""
        if args[0] == "classify":
            return 0, {"result": "classification", "value": self.classify}, ""
        return 2, None, "unknown command"

    def stop(self):
        self.stopped = True


def _generator_self_test():
    """make_cases and case_from_capture over fake nodes; returns the failure texts."""
    import tempfile
    bad = []

    def ok(cond, what):
        if not cond:
            bad.append(what)

    now = [0.0]
    clock = {"clock": lambda: now[0],
             "sleep": lambda s: now.__setitem__(0, now[0] + s)}
    with tempfile.TemporaryDirectory() as d:
        keep, work = os.path.join(d, "keep"), os.path.join(d, "work")
        os.makedirs(keep)
        kept = []
        for mode, center, rate in (("aprs_decode", 144800000, 48000),
                                   ("dmr_decode", 100000000, 48000),
                                   ("pocsag_decode", 148637500, 48000),
                                   ("rds_decode", 100000000, 240000),
                                   ("slow_decode", 100000000, 48000),
                                   ("dead_decode", 100000000, 48000),
                                   ("late_decode", 100000000, 48000)):
            cap = {"core:frequency": center, "core:sample_start": 0}
            if mode == "rds_decode":
                cap["core:datetime"] = "1970-01-01T00:00:01.5Z"
            with open(os.path.join(keep, f"{mode}.sigmf-meta"), "w") as f:
                json.dump({"global": {"core:sample_rate": rate, "core:datatype": "cf32_le"},
                           "captures": [cap]}, f)
            kept.append({"mode": mode, "meta": f"{mode}.sigmf-meta", "center_hz": center,
                         "synthesised": True})
        with open(os.path.join(keep, "kept.json"), "w") as f:
            json.dump(kept, f)
        nodes, calls = {}, {}
        no_features = dict(CLASSIFICATION_WITH_NO_CHOICE, features=None)
        rider = dict(CLASSIFICATION_WITH_A_RIDER, features={"bandwidth_hz": 136641})

        def start(zeta, run_dir, meta):
            mode = os.path.basename(run_dir).rsplit("-", 1)[0]  # minus scratch_part's hash
            if mode == "dead_decode":
                raise RuntimeError("serve exited 1; see serve.log")
            calls[mode] = []
            canned = {"dmr_decode": {"classify": no_features, "rows": (("dmr_decode", 48000),)},
                      "pocsag_decode": {"classify": "the band is outside the ring"},
                      "rds_decode": {"classify": rider, "rows": ()},
                      "slow_decode": {"ring": (0.5,)},
                      "late_decode": {"earliest": 40_000}}.get(mode, {})
            nodes[mode] = _FakeNode(calls[mode], **canned)
            return nodes[mode]

        logged = []
        cases = make_cases("/z", keep, work, start, log=logged.append, **clock)
        ok([c["id"] for c in cases] == ["decide-aprs_decode", "decide-rds_decode"],
           f"make_cases: the cases with a measurement {[c['id'] for c in cases]}")
        ok(all(c["fields"]["mode"]["choices"] == ["aprs_decode", "rds_decode", "unknown"]
               for c in cases), "make_cases: the choices are the modes that made a case")
        ok([c["dsp"] for c in cases] == [{"mode": "aprs_decode"}, {"mode": "rds_decode"}],
           f"make_cases: dsp {[c['dsp'] for c in cases]}")
        ok(logged[0] == "skipped dmr_decode: the classifier made no measurement "
           "(features is null)", f"make_cases: no features is skipped: {logged}")
        ok(logged[1].startswith("skipped pocsag_decode: classify: ")
           and "outside the ring" in logged[1], f"make_cases: a classify error {logged}")
        ok(logged[2] == f"skipped slow_decode: the ring held 0.5 s of {SECONDS} s after "
           f"{READY_S} s", f"make_cases: a ring that never fills {logged}")
        ok(logged[3] == "skipped dead_decode: the node did not start: serve exited 1; "
           "see serve.log", f"make_cases: a node that does not start {logged}")
        ok(len(logged) == 5 and logged[4].startswith("skipped late_decode: classify: ")
           and "too_old" in logged[4], f"make_cases: a ring that started late {logged}")
        ok(all(n.stopped for n in nodes.values()), "make_cases: every node is stopped")
        ok(all("center_hz" not in c["state"] for c in cases) and "bandwidth_hz 9609"
           in cases[0]["state"], "make_cases: no absolute frequency in a tracked state")

        def last_classify(mode):
            return ([a for a in calls.get(mode, []) if a[0] == "classify"] or [[""]])[-1]

        span = last_classify("aprs_decode")
        ok(span == ["classify", "--source", SOURCE, "--start-ns", "0",
                    "--end-ns", "2000000000", "--center-hz", "144800000",
                    "--bandwidth-hz", "48000"],
           f"make_cases: the ring's first two seconds, the capture's whole rate {span}")
        span = last_classify("rds_decode")
        ok(span[4:7] == ["1500000000", "--end-ns", "3500000000"] and span[-1] == "240000",
           f"make_cases: the capture's own start, its whole rate {span}")
        ok(sum(a[:2] == ["source", "list"] for a in calls["aprs_decode"]) == 2,
           "make_cases: polls the ring until it holds the span")
        polls = {t for a, t in nodes["aprs_decode"].timeouts if a == "source"}
        ok(polls == {POLL_CALL_S}, f"make_cases: the readiness poll's timeout {polls}")
        ok(summary(cases) == "2 cases, 0 where the classifier's answer differs from the mode",
           f"summary: {summary(cases)}")
        ok(summary([dict(cases[0], dsp={"mode": "unknown"})])
           == "1 cases, 1 where the classifier's answer differs from the mode",
           "summary: a wrong classifier counts")

        meta = os.path.join(keep, "aprs_decode.sigmf-meta")
        narrow = {}

        def narrow_row(zeta, run_dir, meta_path):
            node = start(zeta, run_dir, meta_path)
            node.rows = (("aprs_decode", 3000),)
            narrow["node"] = node
            return node

        c = case_from_capture("/z", meta, "aprs_decode", ["aprs_decode", "fm_demod"], work,
                              narrow_row, **clock)
        span = [a for a in narrow["node"].log if a[0] == "classify"][-1]
        ok(span[-1] == "48000", f"measure: a narrow mode row does not size the band {span}")
        c = case_from_capture("/z", meta, "aprs_decode", ["aprs_decode", "fm_demod"], work,
                              start, **clock)
        ok(c["id"] == "decide-local-aprs_decode" and c["expect"] == {"mode": "aprs_decode"}
           and c["fields"]["mode"]["choices"] == ["aprs_decode", "fm_demod", "unknown"]
           and "center_hz 144800094" in c["state"],
           f"case_from_capture: keeps the absolute frequency {c}")
        for body, needle in (([{"mode": "a"}], "entry 0 needs a mode and a meta"),
                             ({"mode": "a"}, "not a list"),
                             ([{"mode": "a", "meta": "a.m"}, {"mode": "a", "meta": "b.m"}],
                              "mode a is kept twice")):
            with open(os.path.join(keep, "kept.json"), "w") as f:
                json.dump(body, f)
            try:
                make_cases("/z", keep, work, start, log=logged.append, **clock)
                bad.append(f"make_cases: kept.json {body} is not an error")
            except BenchError as e:
                ok(needle in str(e), f"make_cases: kept.json {body}: {e}")
        try:
            case_from_capture("/z", os.path.join(keep, "dmr_decode.sigmf-meta"),
                              "dmr_decode", ["dmr_decode"], work, start, **clock)
            bad.append("case_from_capture: no measurement is not an error")
        except GenError as e:
            ok("no measurement" in str(e), f"case_from_capture: {e}")
        try:
            case_from_capture("/z", os.path.join(keep, "aprs_decode.sigmf-meta"),
                              "aprs_decod", ["aprs_decod"], work, start, **clock)
            bad.append("case_from_capture: a mode the node lacks is not an error")
        except GenError as e:
            ok(str(e) == "the node has no mode aprs_decod; its modes are aprs_decode",
               f"case_from_capture: an unknown mode {e}")
        def broken_modes(zeta, run_dir, meta):
            n = start(zeta, run_dir, meta)
            n.modes_error = "node busy"
            return n

        try:
            case_from_capture("/z", os.path.join(keep, "aprs_decode.sigmf-meta"),
                              "aprs_decode", ["aprs_decode"], work, broken_modes, **clock)
            bad.append("case_from_capture: a failed modes list is not an error")
        except GenError as e:
            ok(str(e).startswith("modes list: ") and "node busy" in str(e)
               and "no mode" not in str(e),
               f"case_from_capture: a failed modes list is reported as such {e}")
        ok(case_from_capture("/z", os.path.join(keep, "aprs_decode.sigmf-meta"),
                             "aprs_decode", ["aprs_decode"], work, start, **clock)["expect"]
           == {"mode": "aprs_decode"}, "case_from_capture: a known mode is measured")
        try:
            read_meta(os.path.join(keep, "kept.json"))
            bad.append("read_meta: a file that is not SigMF")
        except GenError as e:
            ok("not a SigMF capture" in str(e), f"read_meta: {e}")
        with open(os.path.join(keep, "real.sigmf-meta"), "w") as f:
            json.dump({"global": {"core:sample_rate": 51200},
                       "captures": [{"core:frequency": 1, "core:datetime":
                                     "2000-03-01T00:00:01.123456789123Z"}]}, f)
        ok(read_meta(os.path.join(keep, "real.sigmf-meta"))
           == (1, 51200, 951868801_123456789), "read_meta: the start to the nanosecond")
        with open(os.path.join(keep, "real.sigmf-meta"), "w") as f:
            json.dump({"global": {"core:sample_rate": 1}, "captures": [
                {"core:frequency": 1, "core:datetime": "2000-03-01T00:00:01+01:00"}]}, f)
        try:
            read_meta(os.path.join(keep, "real.sigmf-meta"))
            bad.append("read_meta: an offset datetime is not an error")
        except GenError as e:
            ok("core:datetime" in str(e), f"read_meta: offset datetime {e}")
    with tempfile.TemporaryDirectory() as d:
        # a mode of `..` would remove the parent of the work dir: refused, nothing removed
        work, meta = os.path.join(d, "gen"), os.path.join(d, "cap.sigmf-meta")
        os.makedirs(work)
        for keep_file in (os.path.join(d, "outside.txt"), os.path.join(work, "inside.txt")):
            open(keep_file, "w").close()
        with open(meta, "w") as f:
            json.dump({"global": {"core:sample_rate": 48000}, "captures": [
                {"core:frequency": 1000}]}, f)
        for bad_mode in ("..", ".", "", "a/..", "a\\b"):
            try:
                measure("/z", meta, bad_mode, work, lambda *a: None)
                bad.append(f"measure: mode {bad_mode!r} is not refused")
            except GenError as e:
                ok("names no scratch directory" in str(e),
                   f"measure: mode {bad_mode!r} refused as such: {e}")
        ok(os.path.exists(os.path.join(d, "outside.txt"))
           and os.path.exists(os.path.join(work, "inside.txt")),
           "measure: a refused mode removes nothing above the work dir")
        try:
            measure("/z", meta, "..", work, lambda *a: None)
        except GenError:
            pass
        ok(os.path.exists(os.path.join(d, "outside.txt")),
           "measure: `..` never reaches the parent of the work dir")
        ok(bench.scratch_part("org/model") != bench.scratch_part("org_model")
           and bench.scratch_part("a") != bench.scratch_part("a")[:-1],
           "scratch_part: names that sanitise alike stay apart")
    return bad


if __name__ == "__main__":
    if "--self-test" in sys.argv[1:]:
        n = self_test()
        print("bench_gen self-test:", "ok" if n == 0 else f"{n} failure(s)")
        sys.exit(1 if n else 0)
    print(__doc__)
    sys.exit(2)
