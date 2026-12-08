#!/usr/bin/env python3
"""Print a bench results file as terminal tables.

Usage: python3 -I bench_report.py RESULTS.json | --self-test
"""
import json
import os
import sys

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
    reasons = {}
    for c in agent:
        if "na" in c:
            reasons.setdefault(c["na"], [])
            if c["model"] not in reasons[c["na"]]:
                reasons[c["na"]].append(c["model"])
    for why, ms in reasons.items():
        out.append("n/a: %s: %s" % (why, ", ".join(ms)))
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
    live = [c for c in cs if "na" not in c]
    if not cs:
        return "-"
    if not live:
        return "n/a"
    text = "%d/%d  %.1fs" % (sum(1 for c in live if c["correct"]), len(live),
                             _mean([c["seconds"] for c in live]))
    if with_prob:
        right, wrong = [], []
        for c in live:
            for f in c.get("fields", {}).values():
                p = f.get("probability")
                if isinstance(p, (int, float)) and not isinstance(p, bool):
                    (right if f.get("correct") else wrong).append(p)
        fmt = lambda xs: "%.2f" % _mean(xs) if xs else "-"
        text += "  p(right) %s  p(wrong) %s" % (fmt(right), fmt(wrong))
    return text


def _decide_sections(cells):
    dec = [c for c in cells if c.get("kind") == "decide"]
    out = ["== Decision cases =="]
    if not dec:
        return out + ["none in this file"], ["== Where a decision helped ==", "none in this file"]
    dsp = [c for c in dec if c["arm"] == "dsp"]
    live_dsp = [c for c in dsp if "na" not in c]
    wrong = [c for c in live_dsp if not c["correct"]]
    helped = ["== Where a decision helped =="]
    if dsp:
        out.append("the classifier is wrong on %d of %d cases" % (len(wrong), len(live_dsp)))
        if not wrong:
            out.append("this case set cannot show a model helping the classifier")
    else:
        out.append("no classifier baseline in this file")
    models = _order(c["model"] for c in dec if c["arm"] != "dsp")
    rows = [["model", "decide", "chat"] + (["dsp"] if dsp else [])]
    for m in models:
        pick = lambda arm: [c for c in dec if c["model"] == m and c["arm"] == arm]
        rows.append([m, _arm_cell(pick("decide"), True), _arm_cell(pick("chat"), False)]
                    + (["-"] if dsp else []))
    if dsp:
        rows.append(["classifier", "-", "-", _arm_cell(dsp, False)])
    out += _table(rows)

    if not dsp:
        return out, []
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
    return out, helped


def report(results):
    if not isinstance(results, dict) or results.get("format") != "bench":
        raise BenchError("not a bench results file")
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


def _decide(model, arm, case, correct, prob, seconds=0.3):
    fields = {"mode": {"value": "x", "probability": prob, "correct": correct}}
    return {"model": model, "arm": arm, "kind": "decide", "case": case,
            "correct": correct, "fields": fields, "seconds": seconds, "reason": None}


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
        _decide("example-12b", "chat", "decide-nfm", True, None),
        _decide("example-12b", "chat", "decide-pocsag", False, None),
        _decide("example-12b", "chat", "decide-fm", True, None),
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


def self_test():
    fails = []

    def ok(cond, label):
        if not cond:
            fails.append(label)
            print("FAIL: " + label)

    def raises(fn, arg, text, label):
        try:
            fn(arg)
        except BenchError as e:
            ok(text in str(e), label)
        else:
            ok(False, label + " (no error)")

    R = _canned()
    t = report(R)
    a = _section(t, "Agent cases")
    ok("== Agent cases ==" in t and "== Where a decision helped ==" in t, "titles")
    ok("3/6  18.0s" in a, "sum over cases: " + a)
    ok("3/3  8.0s  (1 n/a)" in a, "partial na note: " + a)
    ok("0/3  5.0s" in a and "n/a" in a, "all-na cell: " + a)
    ok("no tool calls on this endpoint: example-12b, example-4b" in a, "na reason list")
    ok("notes: default: the node's own guide" in a, "default notes")
    ok("notes: terse: 12 of the operations have a note" in a, "style notes")
    ok("call_cut_off ×2" in _section(t, "Agent failures"), "failure count")
    ok("the classifier is wrong on 1 of 3 cases" in t, "classifier line")
    d = _section(t, "Decision cases")
    ok("2/3  0.3s  p(right) 0.93  p(wrong) 0.61" in d, "decide cell: " + d)
    ok("2/3  0.3s" in d and "classifier" in d and "2/3  0.0s" in d, "chat/classifier: " + d)
    ok("decide-pocsag" in _section(t, "Where a decision helped"), "helped")
    ok("cannot show a model helping" not in t, "no always-right line")
    ok("interrupted" not in t, "not interrupted")
    ok("cannot show a model helping" in report(_canned(dsp_wrong=False)), "dsp always right")
    R3 = _canned()
    del R3["seconds"]
    ok(report(R3).startswith("interrupted run: 15 cells"), "interrupted")
    R4 = _canned()
    R4["cells"] = [c for c in R4["cells"] if c.get("arm") != "dsp"]
    t4 = report(R4)
    ok("no classifier baseline in this file" in t4, "no baseline")
    ok("== Where a decision helped ==" not in t4, "no helped section without baseline")
    R6 = _canned()
    R6["cells"] = [c for c in R6["cells"] if c["kind"] == "agent"]
    ok("none in this file" in _section(report(R6), "Decision cases"), "no decide cells")
    R5 = _canned()
    R5["cells"] = [c for c in R5["cells"] if c["kind"] == "decide"]
    t5 = report(R5)
    ok("none in this file" in _section(t5, "Agent cases"), "no agent cells")
    ok("== Agent failures ==" not in t5, "no failures section")
    raises(report, {"zeta": "x", "cells": []}, "not a bench results file", "old format")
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
        if not isinstance(results, dict):
            raise BenchError("not a bench results file")
        print(report(results))
    except (OSError, ValueError, BenchError) as e:
        print("bench-report: %s" % e, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
