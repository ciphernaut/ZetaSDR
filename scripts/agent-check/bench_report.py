#!/usr/bin/env python3
"""Print a bench results file as terminal tables.

Usage: python3 -I bench_report.py RESULTS.json | --self-test

The report opens with a line per model (its settings, when the file records them) and the
run's filters, then four sections: the agent table, the agent failures, the decision cases
and where a decision helped. A row's `(k n/a)`, under `not run`, counts its cells that did
not run (the `n/a:` lines below the table give why).

A decision cell with a non-null `reason` is an error, not an answer: a request that failed
(an HTTP error, a timeout, empty or unparseable content, a field the protocol cannot ask), an
answer that left an asked field out (`missing field <name>`) or an answer outside the field's
allowed values (`answer <value> is not allowed for <name>`). In each arm the report counts
errors apart from answers (`9/12  (2 errors)`, where 12 counts the answered cells), leaves
them out of the mean seconds and probabilities and out of "helped" and "hurt", and lists them
under `errors:` by reason, with the model, arm and count.

A file of a run that did not finish (`complete` is not true) opens with `interrupted run:
<done> of <planned> cells`. A file from before `planned` was written gets no such line. A
run whose ensure command failed (`failed_ensures`) opens with `run did not complete: <done>
of <planned> cells; ensure failed: <model> (<reason>)` instead: its cells of that model are
n/a, not interrupted.
A cell the endpoint streak cut short (`cut_short`) is listed under the agent table as
`cut short: <model> / <style> / <case>: <done> of <runs> runs; <why>`.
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


NOT_RUN = "not run"


def _headed(rows, width):
    """`rows` with the heading `not run` over the column of `(k n/a)` notes a row past
    `width` cells carries, when one does."""
    if any(len(r) > width for r in rows[1:]):
        return [rows[0] + [NOT_RUN]] + rows[1:]
    return rows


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


def _agent_sections(cells, styles, runs=None):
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
    out += _table(_headed(rows, 1 + len(names)))
    out += _na_lines(agent)
    # a cell the endpoint streak stopped ran fewer runs than --runs: say so, with why
    for c in agent:
        if c.get("cut_short"):
            done = len(c.get("runs") or [])
            out.append("cut short: %s / %s / %s: %s of %s runs; %s" % (
                c["model"], c["style"], c["case"], done, runs or "?", c["cut_short"]))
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


def _answered(cells):
    """The cells that ran and gave an answer: not n/a, no error `reason`."""
    return [c for c in cells if "na" not in c and c.get("reason") is None]


def _arm_cell(cs, with_prob):
    """(text, number of na cells) for a model's cells in one arm: right of answered, the
    errors apart, the mean seconds of the answered cells and, `with_prob`, the mean
    probability given to right and to wrong answers."""
    live = [c for c in cs if "na" not in c]
    na = len(cs) - len(live)
    if not cs:
        return "-", 0
    if not live:
        return "n/a", na
    answered = _answered(live)
    errors = len(live) - len(answered)
    text = "%d/%d" % (sum(1 for c in answered if c["correct"]), len(answered))
    if errors:
        text += "  (%d error%s)" % (errors, "" if errors == 1 else "s")
    if not answered:
        return text, na
    text += "  %.1fs" % _mean([c["seconds"] for c in answered])
    if with_prob:
        right, wrong = [], []
        for c in answered:
            for f in c.get("fields", {}).values():
                p = f.get("probability")
                if not f.get("missing") and isinstance(p, (int, float)) \
                        and not isinstance(p, bool):
                    (right if f.get("correct") else wrong).append(p)
        fmt = lambda xs: "%.2f" % _mean(xs) if xs else "-"
        text += "  p(right) %s  p(wrong) %s" % (fmt(right), fmt(wrong))
    return text, na


def _one_line(text):
    return " ".join(str(text).split())


def _error_lines(cells):
    """`errors:`, then per reason (in the order met) its models and arms with a count."""
    groups = {}
    for c in cells:
        if "na" in c or c.get("reason") is None:
            continue
        who = groups.setdefault(_one_line(c["reason"]), {})
        key = (c.get("model") or "classifier", c["arm"])
        who[key] = who.get(key, 0) + 1
    if not groups:
        return []
    out = ["errors:"]
    for why, who in groups.items():
        out.append("  %s:" % why)
        out += ["    %s / %s ×%d" % (m, arm, n) for (m, arm), n in who.items()]
    return out


def _chance(case_fields, cases):
    """`chance: 1 in N` when every case of `cases` has one and the same enum field of N
    choices in `case_fields`; None otherwise."""
    shapes = []
    for case in cases:
        fields = case_fields.get(case)
        if not isinstance(fields, dict) or len(fields) != 1:
            return None
        (name, f), = fields.items()
        if not isinstance(f, dict) or f.get("type") != "enum" \
                or not isinstance(f.get("choices"), list):
            return None
        shapes.append((name, sorted(map(str, f["choices"]))))
    if not shapes or any(s != shapes[0] for s in shapes):
        return None
    return "chance: 1 in %d" % len(shapes[0][1])


def _abstained(cell):
    """Whether a wrong classifier answer is `unknown`: it named no mode."""
    return any(f.get("value") == "unknown" for f in cell.get("fields", {}).values()
               if isinstance(f, dict))


def _decide_sections(cells, case_fields):
    dec = [c for c in cells if c.get("kind") == "decide"]
    out = ["== Decision cases =="]
    if not dec:
        return out + ["none in this file"], ["== Where a decision helped ==", "none in this file"]
    dsp = [c for c in dec if c["arm"] == "dsp"]
    base_cells = _answered(dsp)
    wrong = [c for c in base_cells if not c["correct"]]
    if base_cells:
        quiet = sum(1 for c in wrong if _abstained(c))
        out.append("the classifier's first step does not name the mode on %d of %d cases "
                   "(%d abstained, %d chose wrong)"
                   % (len(wrong), len(base_cells), quiet, len(wrong) - quiet))
        if not wrong:
            out.append("this case set cannot show a model helping the classifier")
    elif dsp:
        why = _order([str(c["na"]) for c in dsp if "na" in c]
                     + ["errors, listed below" for c in dsp if "na" not in c])
        out.append("no classifier baseline in this file: %s" % "; ".join(why))
    else:
        out.append("no classifier baseline in this file")
    chance = _chance(case_fields, _order(c["case"] for c in dec))
    if chance:
        out.append(chance)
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
    out += _table(_headed(rows, 3))
    if base_cells:
        text, k = _arm_cell(dsp, False)
        out.append("classifier: %s%s" % (text, "  (%d n/a)" % k if k else ""))
    out += _na_lines(dec)
    out += _error_lines(dec)

    if not base_cells:
        return out, []
    helped = ["== Where a decision helped =="]
    base = {c["case"]: c["correct"] for c in base_cells}
    for m in models:
        for arm in ("decide", "chat"):
            mine = [c for c in _answered(dec) if c["model"] == m and c["arm"] == arm
                    and c["case"] in base]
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
            if c.get("reason") is not None and not isinstance(c["reason"], str):
                bad(i, "reason is not text")
        else:
            bad(i, "unknown kind %r" % (kind,))


def _check_run(results):
    """Raise BenchError for a malformed record of the run; each key is optional, since
    a file from before it was written lacks it."""
    planned = results.get("planned", 0)
    if isinstance(planned, bool) or not isinstance(planned, int) or planned < 0:
        raise BenchError("planned is not a whole number")
    if not isinstance(results.get("complete", False), bool):
        raise BenchError("complete is not true or false")
    models = results.get("models", [])
    if not isinstance(models, list) or not all(
            isinstance(m, dict) and isinstance(m.get("id"), str)
            and isinstance(m.get("llm", {}), dict)
            and isinstance(m.get("decide") or {}, dict) for m in models):
        raise BenchError("models is not a list of {id, llm, decide}")
    for key in ("filters", "case_fields"):
        if not isinstance(results.get(key, {}), dict):
            raise BenchError("%s is not an object" % key)


def _header(results):
    """The interrupted line, a line per recorded model with its settings, and the run's
    filters when it had any."""
    lines = []
    cells = results.get("cells", [])
    failed = results.get("failed_ensures") or []
    if failed and "planned" in results:
        lines.append("run did not complete: %d of %d cells; ensure failed: %s" % (
            len(cells), results["planned"],
            ", ".join("%s (%s)" % (f["model"], f["reason"]) for f in failed)))
    elif "planned" in results and results.get("complete") is not True:
        lines.append("interrupted run: %d of %d cells" % (len(cells), results["planned"]))
    for m in results.get("models", []):
        llm = m.get("llm") or {}
        decide = m.get("decide")
        lines.append("model %s: thinking %s, max_tokens %s, decide: %s" % (
            m["id"], "on" if llm.get("thinking") else "off",
            llm.get("max_tokens") or "default",
            "%s (%s)" % (decide.get("protocol"), decide.get("model")) if decide else "none"))
    filters = results.get("filters", {})
    kinds = filters.get("kinds")
    parts = ["kinds %s" % ", ".join(kinds)] if kinds and set(kinds) != {"agent", "decide"} \
        else []
    for key in ("only", "only_models", "only_styles"):
        if filters.get(key):
            parts.append("%s %s" % (key, ", ".join(map(str, filters[key]))))
    if parts:
        lines.append("filters: " + "; ".join(parts))
    return lines


def report(results):
    if not isinstance(results, dict) or results.get("format") != "bench":
        raise BenchError("not a bench results file")
    _check(results)
    _check_run(results)
    cells = results.get("cells", [])
    styles = results.get("styles", [])
    lines = _header(results)
    agent, failures = _agent_sections(cells, styles, results.get("runs"))
    decision, helped = _decide_sections(cells, results.get("case_fields", {}))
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


def _decide(model, arm, case, correct, prob, seconds=0.3, fields=None, reason=None):
    if fields is None:
        fields = {"mode": {"value": "x", "probability": prob, "correct": correct}}
    return {"model": model, "arm": arm, "kind": "decide", "case": case,
            "correct": correct, "fields": fields, "seconds": seconds, "reason": reason}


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


HTTP_404 = "HTTP 404 from http://llm-host:8080/v1/systemone: no route"
MODE = {"type": "enum", "choices": ["aprs_decode", "fm_demod", "unknown"],
        "description": "Which decoder mode fits this signal best?"}


def _canned_errors():
    """Decision cells of two models: example-7b with failed requests and an answer left
    out, example-12b clean with one n/a cell; the classifier abstains once and chooses
    wrong once. The file of a whole run that recorded its models, filters and fields."""
    unknown = {"mode": {"value": "unknown", "probability": None, "correct": False}}
    other = {"mode": {"value": "fm_demod", "probability": None, "correct": False}}
    left_out = {"mode": {"value": None, "probability": None, "correct": False}}
    cells = [
        _decide("example-7b", "chat", "d1", True, None),
        _decide("example-7b", "chat", "d2", False, None),
        _decide("example-7b", "chat", "d3", False, None, fields=left_out,
                reason="missing field mode"),
        _decide("example-7b", "decide", "d1", False, None, fields={}, reason=HTTP_404),
        _decide("example-7b", "decide", "d2", False, None, fields={}, reason=HTTP_404),
        _decide("example-7b", "decide", "d3", True, 0.8),
        _na_decide("example-12b", "chat", "d1", "no json schema on this endpoint"),
        _decide("example-12b", "chat", "d2", True, None),
        _decide("example-12b", "chat", "d3", True, None),
        _decide("example-12b", "decide", "d1", True, 0.9),
        _decide("example-12b", "decide", "d2", True, 0.7),
        _decide("example-12b", "decide", "d3", False, 0.6),
        _decide(None, "dsp", "d1", True, None, 0.01),
        _decide(None, "dsp", "d2", False, None, 0.01, fields=unknown),
        _decide(None, "dsp", "d3", False, None, 0.01, fields=other),
    ]
    return {"format": "bench", "zeta": "test", "started": "t", "runs": 1, "max_turns": 32,
            "timeout_s": 180,
            "models": [{"id": "example-7b", "llm": {"thinking": False, "max_tokens": None},
                        "decide": {"protocol": "systemone", "model": "example-7b"}},
                       {"id": "example-12b", "llm": {"thinking": True, "max_tokens": 8192},
                        "decide": {"protocol": "decision", "model": "example-12b-decide"}}],
            "filters": {"kinds": ["decide"], "only": None, "only_models": None,
                        "only_styles": None},
            "styles": [{"name": "default", "notes": None}], "planned": len(cells),
            "case_fields": {c: {"mode": MODE} for c in ("d1", "d2", "d3")},
            "cells": cells, "seconds": 9.0, "complete": True}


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
    cut = _canned()
    cut["runs"] = 4
    cut["cells"].append({"model": "example-4b", "style": "default", "kind": "agent",
                         "case": "decode-aprs", "passes": 0, "cut_short": "skipped after 3 "
                         "runs in a row with the same endpoint error: llm 401",
                         "runs": [{"pass": False, "seconds": 1, "turns": None,
                                   "reason": "x", "reason_kind": "other"}] * 3})
    tc = report(cut)
    ok("cut short: the report says how many of the runs ran, and why",
       "cut short: example-4b / default / decode-aprs: 3 of 4 runs; skipped after 3 runs in a "
       "row with the same endpoint error: llm 401" in tc)
    ok("cut short: a complete cell has no such line", "cut short" not in report(_canned()))
    eq(al[0], "model default terse not run", "agent header with a not run column")
    eq(_headed([["model", "a"], ["m", "1/1"]], 2), [["model", "a"], ["m", "1/1"]],
       "no not run heading without a note")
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
       ["the classifier's first step does not name the mode on 1 of 3 cases "
        "(0 abstained, 1 chose wrong)",
        "model decide chat not run",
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
    R3["planned"] = 20
    eq(report(R3).splitlines()[0], "interrupted run: 18 of 20 cells", "interrupted")
    R3["complete"] = True
    ok("interrupted" not in report(R3), "a complete run is not interrupted")
    ok("interrupted" not in report(_canned()), "an older file without planned reads as is")
    R4 = dict(R3, failed_ensures=[{"model": "example-12b", "reason": "ensure failed: boom"}])
    eq(report(R4).splitlines()[0], "run did not complete: 18 of 20 cells; ensure failed: "
       "example-12b (ensure failed: boom)", "failed ensure header")

    # failed requests are errors, apart from answers
    E = _canned_errors()
    te = report(E)
    eq(te.split("\n\n")[0].splitlines(),
       ["model example-7b: thinking off, max_tokens default, decide: systemone (example-7b)",
        "model example-12b: thinking on, max_tokens 8192, decide: decision "
        "(example-12b-decide)",
        "filters: kinds decide"], "header: a line per model, then the filters")
    eq(_norm(_section(te, "Decision cases")),
       ["the classifier's first step does not name the mode on 2 of 3 cases "
        "(1 abstained, 1 chose wrong)",
        "chance: 1 in 3",
        "model decide chat not run",
        "example-7b 1/1 (2 errors) 0.3s p(right) 0.80 p(wrong) - 1/2 (1 error) 0.3s",
        "example-12b 2/3 0.3s p(right) 0.80 p(wrong) 0.60 2/2 0.3s (1 n/a)",
        "classifier: 1/3 0.0s",
        "n/a: no json schema on this endpoint: example-12b",
        "errors:",
        "missing field mode:",
        "example-7b / chat ×1",
        HTTP_404 + ":",
        "example-7b / decide ×2"], "decision section with errors")
    eq(_norm(_section(te, "Where a decision helped")),
       ["example-7b / decide: helped: d3; hurt: none",
        "example-7b / chat: helped: none; hurt: none",
        "example-12b / decide: helped: d2; hurt: none",
        "example-12b / chat: helped: d2, d3; hurt: none"], "errors left out of helped")
    all_err = [c for c in E["cells"] if c["model"] != "example-7b" or c["arm"] != "decide"
               or c["reason"]]
    eq(_norm(_section(report(dict(E, cells=all_err)), "Decision cases"))[3],
       "example-7b 0/0 (2 errors) 1/2 (1 error) 0.3s", "an arm of errors only")
    eq(_norm(_section(report(dict(E, cells=all_err)), "Where a decision helped"))[0],
       "example-7b / chat: helped: none; hurt: none", "an arm of errors has no helped line")
    dsp_err = [dict(c, reason="missing field mode") if c["arm"] == "dsp" and c["case"] == "d1"
               else c for c in E["cells"]]
    td = _norm(_section(report(dict(E, cells=dsp_err)), "Decision cases"))
    eq((td[0], td[5], td[8:11]),
       ("the classifier's first step does not name the mode on 2 of 2 cases "
        "(1 abstained, 1 chose wrong)", "classifier: 0/2 (1 error) 0.0s",
        ["missing field mode:", "example-7b / chat ×1", "classifier / dsp ×1"]),
       "a classifier error")
    ok("example-12b / decide: helped: d2; hurt: none" in report(dict(E, cells=dsp_err)),
       "a classifier error is no baseline for helped")
    raises(dict(E, planned="20"), "planned is not a whole number", "planned not a number")
    raises(dict(E, complete="yes"), "complete is not true or false", "complete not bool")
    raises(dict(E, models=[{"llm": {}}]), "models is not a list of {id, llm, decide}",
           "models without id")
    raises(dict(E, filters=["x"]), "filters is not an object", "filters not an object")
    raises(dict(E, case_fields=[]), "case_fields is not an object", "case_fields")
    multi = dict(E["case_fields"], d3={"mode": MODE, "voice": {"type": "boolean"}})
    ok("chance:" not in report(dict(E, case_fields=multi)), "no chance line for two fields")
    other = dict(E["case_fields"], d3={"mode": dict(MODE, choices=["a", "b"])})
    ok("chance:" not in report(dict(E, case_fields=other)), "no chance line, other choices")
    ok("chance:" not in report(dict(E, case_fields={})), "no chance line without fields")
    flat = dict(E, cells=[dict(c, reason="HTTP 500 from u: <html>\n<body>boom</body>")
                          if c["case"] == "d1" and c["arm"] == "decide" and c["model"]
                          == "example-7b" else c for c in E["cells"]])
    ok("  HTTP 500 from u: <html> <body>boom</body>:" in report(flat),
       "an error's reason is one line")
    old = {k: v for k, v in E.items() if k not in ("models", "filters", "planned",
                                                    "case_fields", "complete")}
    to = report(old)
    ok(to.startswith("== Agent cases ==") and "chance:" not in to and "errors:" in to,
       "an older file without the run's record still reads")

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
