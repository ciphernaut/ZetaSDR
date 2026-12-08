#!/usr/bin/env python3
"""Print a bench results file as terminal tables.

Usage: python3 -I bench_report.py RESULTS.json | --self-test
"""
import contextlib
import io
import json
import os
import re
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bench_profiles import BenchError  # noqa: E402


def _table(rows):
    """Rows of cells, columns padded to the widest cell, trailing blanks dropped."""
    widths = [max(len(r[i]) for r in rows if i < len(r))
              for i in range(max(len(r) for r in rows))]
    return ["  ".join(c.ljust(widths[i]) for i, c in enumerate(r)).rstrip() for r in rows]


def _mean(xs):
    return sum(xs) / len(xs) if xs else 0.0


def _order(items):
    seen = []
    for x in items:
        if x not in seen:
            seen.append(x)
    return seen


def _na_lines(cells):
    """One line per distinct `na` reason, with the models it applies to."""
    reasons = {}
    for c in cells:
        if "na" in c:
            who = reasons.setdefault(str(c["na"]), [])
            name = c.get("model") or "classifier"
            if name not in who:
                who.append(name)
    return ["n/a: %s: %s" % (why, ", ".join(ms)) for why, ms in reasons.items()]


def _agent_sections(cells, styles):
    agent = [c for c in cells if c.get("kind") == "agent"]
    out = ["== Agent cases =="]
    if not agent:
        return out + ["none in this file"], []
    models = _order(c["model"] for c in agent)
    names = [s["name"] for s in styles]
    names += [n for n in _order(c["style"] for c in agent) if n not in names]
    rows = [["model"] + names]
    for m in models:
        row = [m]
        notes = []
        for s in names:
            mine = [c for c in agent if c["model"] == m and c["style"] == s]
            live = [c for c in mine if "na" not in c]
            na = len(mine) - len(live)
            if not mine:
                row.append("-")
                continue
            if not live:
                row.append("n/a")
                continue
            runs = [r for c in live for r in c["runs"]]
            row.append("%d/%d  %.1fs" % (sum(1 for r in runs if r["pass"]), len(runs),
                                         _mean([r["seconds"] for r in runs])))
            if na:
                notes.append("(%d n/a)" % na)
        rows.append(row + ["  ".join(notes)] if notes else row)
    out += _table(rows)
    out += _na_lines(agent)
    for s in styles:
        if s.get("notes") is None:
            out.append("notes: %s: the node's own guide" % s["name"])
        else:
            out.append("notes: %s: %d of the operations have a note" % (s["name"], s["notes"]))

    fails = ["== Agent failures =="]
    for case in _order(c["case"] for c in agent):
        counts = {}
        for c in agent:
            if c["case"] != case or "na" in c:
                continue
            for r in c["runs"]:
                if not r["pass"]:
                    key = (c["model"], c["style"], r.get("reason_kind") or "other")
                    counts[key] = counts.get(key, 0) + 1
        if counts:
            fails.append("%s:" % case)
            for (m, s, k), n in counts.items():
                fails.append("  %s / %s: %s ×%d" % (m, s, k, n))
    return out, (fails if len(fails) > 1 else [])


def _arm_cell(cs, with_prob):
    """(text, number of na cells) for a model's cells in one arm."""
    live = [c for c in cs if "na" not in c]
    na = len(cs) - len(live)
    if not cs:
        return "-", 0
    if not live:
        return "n/a", na
    text = "%d/%d  %.1fs" % (sum(1 for c in live if c["correct"]), len(live),
                             _mean([c["seconds"] for c in live]))
    if with_prob:
        right, wrong = [], []
        for c in live:
            for f in c.get("fields", {}).values():
                p = f.get("probability")
                if not f.get("missing") and isinstance(p, (int, float)) \
                        and not isinstance(p, bool):
                    (right if f.get("correct") else wrong).append(p)
        fmt = lambda xs: "%.2f" % _mean(xs) if xs else "-"
        text += "  p(right) %s  p(wrong) %s" % (fmt(right), fmt(wrong))
    return text, na


def _decide_sections(cells):
    dec = [c for c in cells if c.get("kind") == "decide"]
    out = ["== Decision cases =="]
    if not dec:
        return out + ["none in this file"], ["== Where a decision helped ==", "none in this file"]
    dsp = [c for c in dec if c["arm"] == "dsp"]
    live_dsp = [c for c in dsp if "na" not in c]
    wrong = [c for c in live_dsp if not c["correct"]]
    if live_dsp:
        out.append("the classifier's first step does not name the mode on %d of %d cases"
                   % (len(wrong), len(live_dsp)))
        if not wrong:
            out.append("this case set cannot show a model helping the classifier")
    elif dsp:
        why = "; ".join(_order(str(c["na"]) for c in dsp))
        out.append("no classifier baseline in this file: %s" % why)
    else:
        out.append("no classifier baseline in this file")
    models = _order(c["model"] for c in dec if c["arm"] != "dsp")
    rows = [["model", "decide", "chat"]]
    for m in models:
        row = [m]
        na = 0
        for arm in ("decide", "chat"):
            text, k = _arm_cell([c for c in dec if c["model"] == m and c["arm"] == arm],
                                arm == "decide")
            row.append(text)
            na += k
        rows.append(row + ["(%d n/a)" % na] if na else row)
    out += _table(rows)
    if live_dsp:
        text, k = _arm_cell(dsp, False)
        out.append("classifier: %s%s" % (text, "  (%d n/a)" % k if k else ""))
    out += _na_lines(dec)

    if not live_dsp:
        return out, []
    helped = ["== Where a decision helped =="]
    base = {c["case"]: c["correct"] for c in live_dsp}
    for m in models:
        for arm in ("decide", "chat"):
            mine = [c for c in dec if c["model"] == m and c["arm"] == arm
                    and "na" not in c and c["case"] in base]
            good = [c["case"] for c in mine if c["correct"] and not base[c["case"]]]
            bad = [c["case"] for c in mine if not c["correct"] and base[c["case"]]]
            if mine:
                helped.append("%s / %s: helped: %s; hurt: %s" % (
                    m, arm, ", ".join(good) or "none", ", ".join(bad) or "none"))
    if len(helped) == 1:
        helped.append("none in this file")
    return out, helped


def _check(results):
    """Raise BenchError for a shape the report cannot print."""
    cells = results.get("cells", [])
    if not isinstance(cells, list):
        raise BenchError("cells is not a list")
    styles = results.get("styles", [])
    if not isinstance(styles, list) or not all(
            isinstance(s, dict) and "name" in s for s in styles):
        raise BenchError("styles is not a list of {name, notes}")

    def bad(i, what):
        raise BenchError("malformed cell %d: %s" % (i, what))

    def need(i, d, keys, what="cell"):
        for k in keys:
            if k not in d:
                bad(i, "%s missing '%s'" % (what, k))

    for i, c in enumerate(cells):
        if not isinstance(c, dict):
            bad(i, "not an object")
        kind = c.get("kind")
        if kind == "agent":
            need(i, c, ("model", "style", "case"))
            if not isinstance(c["model"], str):
                bad(i, "agent cell without a model")
            if "na" in c:
                continue
            if not isinstance(c.get("runs"), list):
                bad(i, "cell missing a list 'runs'")
            for r in c["runs"]:
                if not isinstance(r, dict):
                    bad(i, "run is not an object")
                need(i, r, ("pass", "seconds"), "run")
        elif kind == "decide":
            need(i, c, ("arm", "case", "model"))
            if c["arm"] not in ("decide", "chat", "dsp"):
                bad(i, "unknown arm %r" % (c["arm"],))
            if c["arm"] != "dsp" and not isinstance(c["model"], str):
                bad(i, "decide cell without a model")
            if "na" in c:
                continue
            need(i, c, ("correct", "seconds"))
            fields = c.get("fields", {})
            if not isinstance(fields, dict) or not all(isinstance(f, dict)
                                                       for f in fields.values()):
                bad(i, "fields is not an object of objects")
        else:
            bad(i, "unknown kind %r" % (kind,))


def report(results):
    if not isinstance(results, dict) or results.get("format") != "bench":
        raise BenchError("not a bench results file")
    _check(results)
    cells = results.get("cells", [])
    styles = results.get("styles", [])
    lines = []
    if "seconds" not in results:
        lines.append("interrupted run: %d cells" % len(cells))
    agent, failures = _agent_sections(cells, styles)
    decision, helped = _decide_sections(cells)
    for block in (agent, failures, decision, helped):
        if block:
            if lines:
                lines.append("")
            lines += block
    return "\n".join(lines)


# ---------------------------------------------------------------- self-test

def _agent(model, style, case, outcomes):
    """outcomes: list of (pass, seconds, reason_kind)."""
    runs = [{"pass": p, "seconds": s, "turns": 3, "reason": None if p else "x",
             "reason_kind": k} for p, s, k in outcomes]
    return {"model": model, "style": style, "kind": "agent", "case": case,
            "passes": sum(1 for r in runs if r["pass"]), "runs": runs}


def _decide(model, arm, case, correct, prob, seconds=0.3, fields=None):
    if fields is None:
        fields = {"mode": {"value": "x", "probability": prob, "correct": correct}}
    return {"model": model, "arm": arm, "kind": "decide", "case": case,
            "correct": correct, "fields": fields, "seconds": seconds, "reason": None}


def _na_decide(model, arm, case, why):
    return {"model": model, "arm": arm, "kind": "decide", "case": case, "na": why}


def _canned(dsp_wrong=True):
    na = "no tool calls on this endpoint"
    cells = [
        _agent("example-12b", "default", "decode-aprs",
               [(True, 20.0, None), (True, 22.0, None), (False, 30.0, "turn_limit")]),
        _agent("example-12b", "default", "decode-adsb",
               [(True, 10.0, None), (False, 12.0, "call_cut_off"), (False, 14.0, "call_cut_off")]),
        _agent("example-12b", "terse", "decode-aprs", [(True, 8.0, None)] * 3),
        {"model": "example-12b", "style": "terse", "kind": "agent", "case": "decode-adsb",
         "na": na},
        _agent("example-4b", "default", "decode-aprs", [(False, 5.0, "no_tool_call")] * 3),
        {"model": "example-4b", "style": "terse", "kind": "agent", "case": "decode-aprs",
         "na": na},
        _decide(None, "dsp", "decide-nfm", True, None, 0.01),
        _decide(None, "dsp", "decide-pocsag", not dsp_wrong, None, 0.01),
        _decide(None, "dsp", "decide-fm", True, None, 0.01),
        _decide("example-12b", "decide", "decide-nfm", True, 0.96),
        _decide("example-12b", "decide", "decide-pocsag", True, 0.90),
        _decide("example-12b", "decide", "decide-fm", False, 0.61),
        _decide("example-12b", "chat", "decide-nfm", False, None),
        _decide("example-12b", "chat", "decide-pocsag", True, None),
        _decide("example-12b", "chat", "decide-fm", True, None),
        _na_decide("example-4b", "decide", "decide-nfm", "endpoint refused json"),
        _decide("example-4b", "decide", "decide-pocsag", True, None,
                fields={"mode": {"missing": True}}),
        _decide("example-4b", "decide", "decide-fm", False, 0.4),
    ]
    return {"format": "bench", "zeta": "test", "started": "t", "runs": 3, "max_turns": 8,
            "timeout_s": 180, "seconds": 100.0,
            "styles": [{"name": "default", "notes": None}, {"name": "terse", "notes": 12}],
            "cells": cells}


def _section(text, title):
    out, on = [], False
    for line in text.splitlines():
        if line.startswith("== "):
            on = line == "== %s ==" % title
        elif on:
            out.append(line)
    return "\n".join(out)


def _norm(text):
    """Non-empty lines with runs of blanks collapsed to one space."""
    return [re.sub(r"\s+", " ", l.strip()) for l in text.splitlines() if l.strip()]


def self_test():
    fails = []

    def ok(cond, label):
        if not cond:
            fails.append(label)
            print("FAIL: " + label)

    def eq(got, want, label):
        ok(got == want, "%s: got %r, want %r" % (label, got, want))

    def raises(results, text, label):
        try:
            report(results)
        except BenchError as e:
            eq(str(e), text, label)
        else:
            ok(False, label + " (no error)")

    def with_cells(cells):
        r = _canned()
        r["cells"] = cells
        return r

    t = report(_canned())
    a = _section(t, "Agent cases")
    al = _norm(a)
    ok("3/6  18.0s" in a, "cell has two spaces before the mean")
    eq(al[0], "model default terse", "agent header")
    eq(al[1], "example-12b 3/6 18.0s 3/3 8.0s (1 n/a)", "partial-na agent row")
    eq(al[2], "example-4b 0/3 5.0s n/a", "all-na agent cell")
    eq(al[3], "n/a: no tool calls on this endpoint: example-12b, example-4b", "agent na reason")
    eq(al[4:], ["notes: default: the node's own guide",
                "notes: terse: 12 of the operations have a note"], "notes lines")
    eq(_norm(_section(t, "Agent failures")),
       ["decode-aprs:", "example-12b / default: turn_limit ×1",
        "example-4b / default: no_tool_call ×3",
        "decode-adsb:", "example-12b / default: call_cut_off ×2"], "failures")

    eq(_norm(_section(t, "Decision cases")),
       ["the classifier's first step does not name the mode on 1 of 3 cases",
        "model decide chat",
        "example-12b 2/3 0.3s p(right) 0.93 p(wrong) 0.61 2/3 0.3s",
        "example-4b 1/2 0.3s p(right) - p(wrong) 0.40 - (1 n/a)",
        "classifier: 2/3 0.0s",
        "n/a: endpoint refused json: example-4b"], "decision section")
    eq(_norm(_section(t, "Where a decision helped")),
       ["example-12b / decide: helped: decide-pocsag; hurt: decide-fm",
        "example-12b / chat: helped: decide-pocsag; hurt: decide-nfm",
        "example-4b / decide: helped: decide-pocsag; hurt: decide-fm"], "helped lines")
    ok("interrupted" not in t, "not interrupted")
    ok("cannot show a model helping" not in t, "dsp wrong once")
    ok("cannot show a model helping" in report(_canned(dsp_wrong=False)), "dsp always right")

    R3 = _canned()
    del R3["seconds"]
    ok(report(R3).startswith("interrupted run: 18 cells"), "interrupted")

    t4 = report(with_cells([c for c in _canned()["cells"] if c.get("arm") != "dsp"]))
    ok("no classifier baseline in this file" in _norm(t4), "no dsp cells")
    ok("== Where a decision helped ==" not in t4, "no helped section without baseline")

    t7 = report(with_cells([_na_decide(None, "dsp", c["case"], "no capture")
                            if c.get("arm") == "dsp" else c for c in _canned()["cells"]]))
    d7 = _norm(_section(t7, "Decision cases"))
    eq(d7[0], "no classifier baseline in this file: no capture", "all-na baseline")
    ok("n/a: no capture: classifier" in d7, "dsp na reason listed")
    ok("cannot show a model helping" not in t7, "all-na baseline is not 'cannot show'")
    ok("== Where a decision helped ==" not in t7, "all-na baseline skips helped")

    eq(_norm(_section(report(with_cells([c for c in _canned()["cells"]
                                         if c.get("arm") == "dsp"])),
                      "Where a decision helped")),
       ["none in this file"], "helped with no model rows")
    eq(_norm(_section(report(with_cells([c for c in _canned()["cells"]
                                         if c["kind"] == "agent"])), "Decision cases")),
       ["none in this file"], "no decide cells")
    t5 = report(with_cells([c for c in _canned()["cells"] if c["kind"] == "decide"]))
    eq(_norm(_section(t5, "Agent cases")), ["none in this file"], "no agent cells")
    ok("== Agent failures ==" not in t5, "no failures section")

    raises({"zeta": "x", "cells": []}, "not a bench results file", "old format")
    raises(with_cells("nope"), "cells is not a list", "cells not a list")
    raises(with_cells(["x"]), "malformed cell 0: not an object", "non-dict cell")
    raises(with_cells([{"kind": "agent", "model": "m", "style": "s"}]),
           "malformed cell 0: cell missing 'case'", "agent missing case")
    raises(with_cells([{"kind": "agent", "model": "m", "style": "s", "case": "c"}]),
           "malformed cell 0: cell missing a list 'runs'", "agent missing runs")
    raises(with_cells([{"kind": "agent", "model": "m", "style": "s", "case": "c",
                        "runs": [{"pass": True}]}]),
           "malformed cell 0: run missing 'seconds'", "run missing seconds")
    raises(with_cells([_decide("m", "weird", "c", True, None)]),
           "malformed cell 0: unknown arm 'weird'", "unknown arm")
    raises(with_cells([_decide(None, "chat", "c", True, None)]),
           "malformed cell 0: decide cell without a model", "decide without model")
    raises(with_cells([{"kind": "decide", "arm": "decide", "case": "c", "model": "m"}]),
           "malformed cell 0: cell missing 'correct'", "decide missing correct")
    raises(with_cells([{"kind": "other"}]), "malformed cell 0: unknown kind 'other'",
           "unknown kind")

    with tempfile.TemporaryDirectory() as tmp:
        bad = os.path.join(tmp, "bad.json")
        with open(bad, "w") as f:
            json.dump(with_cells([{"kind": "agent"}]), f)
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code = main([bad])
        eq(code, 2, "main exit on malformed file")
        eq(err.getvalue().strip(), "bench-report: malformed cell 0: cell missing 'model'",
           "main error text")
        good = os.path.join(tmp, "good.json")
        with open(good, "w") as f:
            json.dump(_canned(), f)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = main([good])
        eq(code, 0, "main exit on good file")
        ok(out.getvalue().startswith("== Agent cases =="), "main prints the report")
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code = main([os.path.join(tmp, "missing.json")])
        eq(code, 2, "main exit on missing file")
    return len(fails)


# ---------------------------------------------------------------- main

def main(argv):
    if argv == ["--self-test"]:
        n = self_test()
        print("bench-report self-test: %s" % ("ok" if n == 0 else "%d failed" % n))
        return 1 if n else 0
    if len(argv) != 1:
        print("usage: bench_report.py RESULTS.json | --self-test", file=sys.stderr)
        return 2
    try:
        with open(argv[0]) as f:
            results = json.load(f)
        print(report(results))
    except (OSError, ValueError, BenchError) as e:
        print("bench-report: %s" % e, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
