"""The model bench's run: the plan over model profiles, guide styles and cases, the ensure
commands that load each model, the probe before a model and guide, the endpoint-error streak,
and the decision cells, with the results file written after every cell.

This module starts no node and makes no request itself: the harness in
`scripts/agent-check.py` (the scratch nodes, the `zeta ask` runs) comes in through
`make_runners`, and a self-test injects canned cells. Standard library only, beside
`bench_profiles`, `bench_decide` and `bench_report`.
"""

import json
import os
import re
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import bench_profiles as bench  # noqa: E402
import bench_decide  # noqa: E402

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_CASES = os.path.join(HERE, "cases.json")
DECIDE_CASES = os.path.join(HERE, "decide-cases.json")
DEFAULT_CASE_FILES = [DEFAULT_CASES, DECIDE_CASES]
MAX_TURNS = 32  # what the page sends with POST /ask


# ---------------------------------------------------------------- the bench


AGENT_ERRORS = ("call_cut_off", "no_tool_call", "token_budget", "turn_limit")
ENSURE_S = 900


def reason_kind(record):
    """Why a run failed, as one word, or None for a pass. The agent's own error tag is in
    the reason (`agent failed: {"error": "turn_limit", ...}`, the JSON `zeta ask` prints)."""
    if record.get("pass"):
        return None
    reason = record.get("reason") or ""
    if reason.startswith("timeout after"):
        return "timeout"
    if reason.startswith("agent failed:"):
        m = re.search(r'"error":\s*"(\w+)"', reason)
        return m.group(1) if m and m.group(1) in AGENT_ERRORS else "other"
    if reason.startswith("failed:"):
        return "end_state"
    return "other"


def run_ensure_cmd(argv):
    """(ok, message): the ensure command's exit, and on failure the last non-empty line
    of its output, or the error that kept it from running."""
    try:
        p = subprocess.run(argv, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                           timeout=ENSURE_S, stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired:
        return False, f"timeout after {ENSURE_S} s"
    except OSError as e:
        return False, f"{argv[0]}: {e.strerror or e}"
    if p.returncode == 0:
        return True, ""
    lines = [ln.strip() for ln in p.stdout.splitlines() if ln.strip()]
    return False, lines[-1] if lines else f"exit {p.returncode}"


def save_results(path, out):
    """Write `out` to `path` through a temp file, so the file is always whole JSON."""
    tmp = path + ".tmp"
    with open(tmp, "w") as f:
        json.dump(out, f, indent=1)
    os.replace(tmp, path)


def decide_cell(block, cell, **extra):
    """A decision cell of the results file: its arm, case and model, then `extra`."""
    model = block["model"]["id"] if block.get("model") else None
    return dict({"model": model, "arm": cell["arm"], "kind": "decide", "case": cell["case"]},
                **extra)


def run_decide_block(block, by_id, out, save=lambda: None, run_arm=None):
    """Run the decision cells of a plan block, one `run_arm(arm, profile, case)` each
    (the profile is None for the dsp arm), appending each to `out["cells"]` and calling
    `save` after it. A cell the plan marked `na` is written with its reason, not run."""
    run_arm = run_arm or bench_decide.run_arm
    for cell in block["cells"]:
        if "na" in cell:
            out["cells"].append(decide_cell(block, cell, na=cell["na"]))
            save()
            continue
        r = run_arm(cell["arm"], block["model"], by_id[cell["case"]])
        out["cells"].append(decide_cell(block, cell, correct=bool(r["correct"]),
                                        fields=r["fields"], seconds=round(r["seconds"], 3),
                                        reason=r["reason"]))
        who = block["model"]["id"] if block.get("model") else "classifier"
        print(f"{who} {cell['arm']} {cell['case']}: {'right' if r['correct'] else 'WRONG'} "
              f"({round(r['seconds'], 1)} s){': ' + str(r['reason']) if r['reason'] else ''}",
              flush=True)
        save()


def warn_unlisted(profiles, get):
    """Warn about each profile id its endpoint does not list; never stops the run."""
    served, seen = {}, set()
    for p in profiles:
        key = (p["url"], p["key_env"])
        if not p["url"]:
            raise bench.BenchError("no endpoint: set ZETA_LLM_URL or `url` in the profile")
        if key not in served:
            try:
                served[key] = bench.list_models(p["url"], os.environ.get(p["key_env"]), get)
            except bench.BenchError as e:
                served[key] = e
        found = served[key]
        if isinstance(found, bench.BenchError):
            if key not in seen:
                print(f"agent-check: warning: {found}", file=sys.stderr)
        elif found is None:
            if key not in seen:
                print(f"agent-check: {p['url']} has no /v1/models route", file=sys.stderr)
        elif p["id"] not in found:
            print(f"agent-check: warning: {p['id']} is not in {p['url']}'s model list",
                  file=sys.stderr)
        seen.add(key)


def warn_keys(profiles, env=None):
    """Warn about each `key_env` a profile names itself, that is not set: the operator
    asked for a key the endpoint would then never get, so it would only say so as a 401.
    The default variable (ZETA_LLM_KEY, unnamed by the profile) is not warned about: a
    local endpoint that needs no key leaves it unset. Never stops the run."""
    env = os.environ if env is None else env
    named = [p for p in profiles if p.get("key_explicit")]
    for name in dict.fromkeys(p["key_env"] for p in named):
        if not env.get(name):
            users = ", ".join(p["id"] for p in named if p["key_env"] == name)
            print(f"agent-check: warning: {name} is not set, so {users} will be asked "
                  "without a key", file=sys.stderr)


ENDPOINT_RUNS = 3  # runs in a row with the same endpoint error before a style's rest is skipped
ENDPOINT_ERRORS = ("llm", "unreachable", "not_ready", "bad_response")
PROBE_REQUEST = "Reply with the word ok."
PROBE_TURNS = 1
PROBE_PASS = AGENT_ERRORS  # an agent error means the endpoint took the guide and the tools


def endpoint_error(reason):
    """The endpoint error a failed run's reason names, as `error` or `error status`, or
    None. Those come from the model server's answer or from none: the same request will
    not pass the next time either. A harness timeout is one too: `zeta ask` waits out a
    503 for longer than the run's timeout, so every run of a server that stays busy ends
    in `timeout after N s`, and those count as one repeated error whatever N is."""
    if reason and reason.startswith("timeout after"):
        return "timeout"
    if not reason or not reason.startswith("agent failed:"):
        return None
    m = re.search(r'"error":\s*"(\w+)"', reason)
    if not m or m.group(1) not in ENDPOINT_ERRORS:
        return None
    status = re.search(r'"status":\s*(\d+)', reason)
    return m.group(1) + (f" {status.group(1)}" if status else "")


def streak_cut(streak, style):
    """The streak entry of `style` once it has ENDPOINT_RUNS runs in a row, else None."""
    entry = streak.get(style)
    return entry if entry and entry[1] >= ENDPOINT_RUNS else None


def note_endpoint_run(streak, style, reason):
    """Count one run of `style` in `streak`: a run with the same endpoint error as the
    last extends the run of that error; any other run, a pass included, ends it."""
    error = endpoint_error(reason)
    if error is None:
        streak.pop(style, None)
    elif style in streak and streak[style][0] == error:
        streak[style][1] += 1
    else:
        streak[style] = [error, 1, str(reason)[:160]]


def probe_verdict(failure):
    """None when a probe's request got the endpoint's answer (its agent's own error counts,
    the turn limit and the like, as an answer), else why the pair cannot run."""
    if failure is None:
        return None
    m = re.search(r'"error":\s*"(\w+)"', failure)
    if m and m.group(1) in PROBE_PASS:
        return None
    return failure


def fmt_duration(seconds):
    h, rest = divmod(int(seconds), 3600)
    return f"{h} h {rest // 60} min" if h else f"{rest // 60} min"


def run_bench(args, run_cell=None, run_ensure=None, get=bench.http_get, run_arm=None,
              probe=None, make_runners=None):
    """Run the plan over the profiles, styles and cases, writing the bench results file
    after every cell. `run_cell(profile, style, case, n)` returns one run's record,
    `run_ensure(argv)` returns (ok, message), `run_arm(arm, profile, case)` one decision
    cell's answer and `probe(profile, style)` why a model and guide cannot run (None when
    they can). When `run_cell` is not given, `make_runners(args, cases)` returns
    (run_cell, probe, prepare) for a real run: `prepare()` runs once before the first agent
    cell that will run (the harness's fixture build). An injected `run_cell` runs no probe
    unless `probe` is given too."""
    for need in ("zeta", "out"):
        if need not in args:
            sys.exit("agent-check: --zeta BIN and --out RESULTS.json are required")
    profiles = bench_profiles(args)
    styles = pick(bench.load_styles(args.get("styles")), args.get("only-styles"), "style")
    cases = pick_cases(load_cases(args.get("cases") or DEFAULT_CASE_FILES), args.get("only"))
    kinds = set(args["kinds"].split(",")) if "kinds" in args else KINDS
    for c in cases:
        if c.get("kind", "agent") not in KINDS:
            raise bench.BenchError(f"case {c['id']}: unknown kind {c['kind']!r}")
    if "decide" in kinds:
        bench_decide.check_decide_cases(cases, profiles)
    runs = int(args.get("runs", 3))
    timeout = int(args.get("timeout", 180))
    max_turns = int(args.get("max-turns", MAX_TURNS))
    zeta = os.path.abspath(args["zeta"])
    folder = os.path.dirname(os.path.abspath(args["out"]))
    if not os.path.isdir(folder) or not os.access(folder, os.W_OK):
        raise bench.BenchError(f"{folder} does not exist or is not writable")
    blocks = bench.plan(profiles, styles, cases, runs, kinds)
    cmd = args.get("ensure-cmd")
    ids = list(dict.fromkeys(bench.ensure_sequence(blocks)))
    if cmd is None and len(ids) > 1:
        raise bench.BenchError(f"this run loads {len(ids)} model ids ({', '.join(ids)}); it "
                               "needs --ensure-cmd 'CMD {model}', or fewer ids "
                               "(--only-models, --kinds agent)")
    count, worst = bench.duration(blocks, timeout)
    print(f"agent-check: {count} cells to run, worst case {fmt_duration(worst)}", flush=True)
    warn_keys(profiles)
    warn_unlisted(profiles, get)
    if cmd and any(b["ensure"] for b in blocks):
        print("agent-check: the endpoint's model is about to change", flush=True)
    if run_cell is None:
        if make_runners is None:
            sys.exit("agent-check: a real bench run needs make_runners")
        run_cell, default_probe, prepare = make_runners(args, cases)
        probe = default_probe if probe is None else probe
        if any(b["kind"] == "agent" and any("na" not in c for c in b["cells"])
               for b in blocks):
            prepare()  # the harness's one-off work, e.g. the APRS fixture's cargo build
    run_ensure = run_ensure or run_ensure_cmd
    by_id = {c["id"]: c for c in cases}
    listed = lambda flag: args[flag].split(",") if args.get(flag) else None  # noqa: E731
    out = {"format": "bench", "zeta": zeta, "started": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
           "runs": runs, "max_turns": max_turns, "timeout_s": timeout,
           "models": [{"id": p["id"], "llm": dict(p["llm"]),
                       "decide": {"protocol": p["decide"]["protocol"],
                                  "model": p["decide"]["model"]} if p["decide"] else None}
                      for p in profiles],
           "filters": {"kinds": sorted(kinds), "only": listed("only"),
                       "only_models": listed("only-models"),
                       "only_styles": listed("only-styles")},
           "styles": [{"name": s["name"], "notes": s["notes"]} for s in styles],
           "planned": sum(len(b["cells"]) for b in blocks),
           "case_fields": {c["id"]: c["fields"] for c in cases
                           if "decide" in kinds and c.get("kind") == "decide"},
           "cells": []}
    began = time.time()

    def save():
        out["seconds"] = round(time.time() - began, 1)
        save_results(args["out"], out)

    last, asked, failed = None, None, {}
    code = 0
    try:
        for block in blocks:
            want = block["ensure"]
            if cmd and want is not None and want not in failed and want != last:
                asked = last = want
                ok_, why = run_ensure(bench.ensure_argv(cmd, want))
                if not ok_:
                    failed[want] = f"ensure failed: {why}"
                    # recorded now, not after the loop: an interrupt keeps it in the file
                    out["failed_ensures"] = [{"model": m, "reason": w}
                                             for m, w in failed.items()]
                    last = None
                    print(f"agent-check: {failed[want]} ({want})", file=sys.stderr)
            if want in failed:
                for cell in block["cells"]:
                    cell.setdefault("na", failed[want])
            if block["kind"] == "decide":
                run_decide_block(block, by_id, out, save, run_arm)
                continue
            if probe is not None:
                for style in styles:
                    own = [c for c in block["cells"] if c["style"] == style["name"]
                           and "na" not in c]
                    if not own:
                        continue
                    why = probe(block["model"], style)
                    print(f"probe {block['model']['id']} {style['name']}: "
                          f"{'ok' if why is None else 'FAILED: ' + why}", flush=True)
                    if why is not None:
                        for c in own:
                            # a harness fault is not the endpoint's: say so
                            c["na"] = why if why.startswith("harness:") else (
                                f"probe failed: {why}")
            streak = {}  # style -> [endpoint error, runs in a row, first reason]
            for cell in block["cells"]:
                base = {"model": block["model"]["id"], "style": cell["style"],
                        "kind": "agent", "case": cell["case"]}
                if "na" in cell:
                    out["cells"].append(dict(base, na=cell["na"]))
                    save()
                    continue
                style = next(s for s in styles if s["name"] == cell["style"])
                records = []
                for n in range(1, runs + 1):
                    # checked before every run, not only before a cell: the third failure
                    # of a cell stops its own remaining runs
                    cut = streak_cut(streak, cell["style"])
                    if cut:
                        break
                    r = run_cell(block["model"], style, by_id[cell["case"]], n)
                    records.append({"pass": bool(r["pass"]), "seconds": r.get("seconds"),
                                    "turns": r.get("turns"), "reason": r.get("reason"),
                                    "reason_kind": reason_kind(r)})
                    note_endpoint_run(streak, cell["style"], r.get("reason"))
                    print(f"{block['model']['id']} {cell['style']} {cell['case']} run {n}: "
                          f"{'pass' if r['pass'] else 'FAIL'} ({r.get('seconds')} s)"
                          f"{'' if r['pass'] else ': ' + str(r.get('reason'))}", flush=True)
                if streak_cut(streak, cell["style"]) and len(records) < runs:
                    error = streak[cell["style"]]
                    why = (f"skipped after {error[1]} runs in a row with the same endpoint "
                           f"error: {error[2]}")
                    if not records:
                        out["cells"].append(dict(base, na=why))
                        save()
                        continue
                    base["cut_short"] = why  # the cell ran fewer runs than --runs
                out["cells"].append(dict(base, passes=sum(r["pass"] for r in records),
                                         runs=records))
                save()
        if failed:
            # The cells of a model that could not be loaded are n/a, but the run is not
            # whole: it exits 1 and never says `complete`.
            code = 1
            print("agent-check: the run did not complete: ensure failed for "
                  + ", ".join(failed), file=sys.stderr)
        else:
            out["complete"] = True
    except KeyboardInterrupt:
        print("agent-check: interrupted; the results so far are saved", file=sys.stderr)
        code = 130
    save()
    if asked is not None:
        print(f"last model asked for: {asked}")
    return code


def load_cases(paths):
    """The cases of the files `paths` (one path or a list), joined in order. A file that
    cannot be read, is not a list of cases with ids, or repeats an id is a BenchError."""
    cases, seen = [], {}
    for path in [paths] if isinstance(paths, str) else paths:
        try:
            with open(path) as f:
                data = json.load(f)
        except (OSError, ValueError) as e:
            raise bench.BenchError(f"cases {path}: {e}")
        if not isinstance(data, list) or not all(
                isinstance(c, dict) and isinstance(c.get("id"), str) for c in data):
            raise bench.BenchError(f"cases {path}: not a list of cases with an id each")
        for c in data:
            if c["id"] in seen:
                raise bench.BenchError(f"duplicate case id {c['id']}: in {seen[c['id']]} "
                                       f"and {path}")
            seen[c["id"]] = path
            cases.append(c)
    return cases


def pick_cases(cases, only):
    """`cases` narrowed to the comma list `only`; an id that matches nothing is an error."""
    if not only:
        return cases
    want = set(only.split(","))
    unknown = want - {c["id"] for c in cases}
    if unknown:
        raise bench.BenchError(f"unknown case: {', '.join(sorted(unknown))}")
    return [c for c in cases if c["id"] in want]


KINDS = {"agent", "decide"}


def pick(items, only, what):
    """`items` (dicts with an id or name) narrowed to the comma list `only`."""
    if not only:
        return items
    want = set(only.split(","))
    key = "id" if what == "model" else "name"
    unknown = want - {i[key] for i in items}
    if unknown:
        raise bench.BenchError(f"unknown {what}: {', '.join(sorted(unknown))}")
    return [i for i in items if i[key] in want]


def bench_profiles(args):
    """The profiles of this run, narrowed by --only-models. Whether the run needs
    --ensure-cmd is decided on its plan (`run_bench`)."""
    if "models" in args:
        profiles = pick(bench.load_profiles(args["models"]), args.get("only-models"), "model")
    elif "only-models" in args:
        raise bench.BenchError("--only-models needs --models FILE")
    else:
        profiles = bench.single_profile()
    if "ensure-cmd" in args:
        bench.ensure_argv(args["ensure-cmd"], "model")  # fail early on a bad command
    return profiles
