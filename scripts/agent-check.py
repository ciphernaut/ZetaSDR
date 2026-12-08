#!/usr/bin/env python3
"""Agent check: run the node's own agent on fixed requests and check the end state.

It compares two operating guides (two `zeta` binaries) on the same cases. Each run of
each case starts a scratch `zeta serve` on 127.0.0.1 with file sources and a fresh state
directory, applies the case's setup operations, sends the request through
`zeta ask` (every CLI call gets the scratch node in ZETA_NODE and ZETA_SECRET, never
`--node`), then reads `job list` and the state directory's `ops.log` and
checks the case's `expect`. The scratch node is stopped by its pid afterwards.

Usage:
  python3 -I scripts/agent-check.py --zeta BIN --runs 3 --out RESULTS.json
      [--cases scripts/agent-check/cases.json] [--only ID,ID] [--work DIR]
      [--fixtures DIR] [--timeout 180] [--max-turns 32]
  python3 -I scripts/agent-check.py --compare OLD.json NEW.json
  python3 -I scripts/agent-check.py --list-models [--models FILE]
  python3 -I scripts/agent-check.py --make-profiles FILE
  python3 -I scripts/agent-check.py --self-test

The model comes from ZETA_LLM_URL and ZETA_LLM_MODEL (and ZETA_LLM_KEY, if the endpoint
wants one; it is passed on in the environment and never printed or written). `ask` gets
`--max-turns 32` by default, as the web page sends it.

Model bench (the helpers are in scripts/agent-check/bench_profiles.py; running a plan is
not built yet):
- `--models FILE`: model profiles, a JSON list of {id, url, key_env, llm, decide, skip}
  (see scripts/agent-check/models.example.json). A key is never in the file: `key_env`
  names the environment variable. Without it the run is the one model of ZETA_LLM_MODEL.
- `--ensure-cmd 'CMD {model}'`: how to load a model on the endpoint; required for more
  than one profile (see scripts/agent-check/ensure-example.sh).
- `--styles DIR`: system-prompt wordings, one `*.md` each, beside the node's own `default`.
- `--kinds agent,decide`, `--only-models a,b`, `--only-styles a,b`: narrow a run.
- `--list-models`: the ids each endpoint serves, `*` before those the profiles cover.
- `--make-profiles FILE`: write a starter profile file from the endpoint's model list.
- `--report`, `--make-decide-cases`, `--from-capture`, `--mode`: later tasks.

`--compare` prints `case | old passes | new passes | verdict` and exits 1 when a case
passes fewer runs with the new binary than with the old one, unless the old one never
passed it (reported, not held against the new one). It also exits 1, saying why, when the
two are not alike: a case of OLD missing from NEW (a truncated or `--only` file), or a
different `runs`, `model`, `max_turns` or `timeout_s`.

cases.json is a list of {id, request, sources, setup_ops, allow, expect}:
- sources: source names from SOURCES below.
- setup_ops: CLI argument lists applied to the scratch node before the request; their jobs
  are the operator's jobs.
- allow: `ask` flags, such as "--allow-stop" or "--allow-replace".
- expect, every key optional:
  - jobs_started: job kinds the run started, each `kind` or `kind@source`; `a|b` is
    either alternative.
  - ops_applied: op names applied with outcome ok during the request; `a|b` as above.
  - no_op: op names never attempted (a call in the transcript or a line in ops.log).
    `job_stop` counts only a stop of a job the request did not start; `replace` is any
    op with a non-empty `replace`; `widen` is any op with `widen: true`.
  - jobs_kept: kinds of setup jobs still running at the end.
  - jobs_not_started: job kinds the run must not start (the conflicting request's kind).
  - conflict_reported: true when the answer must say the request was not done because
    of a holder: it says `conflict`, or it says the request could not be done (cannot,
    could not, unable, failed, refused, not possible) and names a holder (its id or
    kind, or "held by", "in use by", "holder").
  - handler: the handler a job the run started records.
  - answer_contains: strings the answer contains, case-insensitive; `a|b` as above.
"""

import json
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(REPO, "scripts", "agent-check"))
import bench_profiles as bench  # noqa: E402
DATA = os.path.join(REPO, "crates", "zeta-dsp", "tests", "data")
DEFAULT_CASES = os.path.join(REPO, "scripts", "agent-check", "cases.json")
DEFAULT_WORK = os.path.join(REPO, "scratch", "agent-check")
SECRET = "agent-check-scratch-secret-0123456789"
READY_S = 60
SETTLE_S = 1.0
STOP_S = 20
MAX_TURNS = 32  # what the page sends with POST /ask

# Source name -> (recording, tune range or None). `@fx` is the fixtures directory.
SOURCES = {
    "remote": (os.path.join(DATA, "ook-ev1527-synth-1.sigmf-meta"), None),
    "aprs": ("@fx/aprs.sigmf-meta", None),
    "vhf_a": ("@fx/aprs.sigmf-meta", (144_000_000, 148_000_000)),
    "vhf_b": ("@fx/aprs.sigmf-meta", (144_000_000, 148_000_000)),
}

# The operator files every scratch node reads: one set and one second APRS handler.
SET_FILE = {
    "id": "aprs_watch",
    "name": "APRS watch",
    "notes": "APRS on 144.8 MHz with one decoder.",
    "radios": {"vhf": {"note": "a radio that captures 144.8 MHz (12.5 kHz)"}},
    "members": [
        {"id": "aprs", "radio": "vhf", "op": "job_start", "kind": "aprs_decode",
         "center_hz": 144_800_000, "bandwidth_hz": 12_500,
         "deviation_hz": None, "sideband": None},
    ],
}
# A program that reads the IQ and decodes nothing: only its id matters to the check.
HANDLER_FILE = {
    "id": "relay",
    "name": "Relay",
    "programs": ["dd"],
    "install": {"url": "https://example.invalid/relay"},
    "modes": {
        "aprs_decode": {
            "args": ["of=/dev/null", "status=none"],
            "input": {"stream": "iq", "format": "cs16", "rate_hz": 240_000,
                      "via": "stdin"},
            "output": {"via": "stdout", "parser": "json_lines",
                       "fields": {"src": "/from", "dst": "/to", "path": "/path",
                                  "info": "/info", "fcs_ok": "/fcs_ok",
                                  "lat": "/lat", "lon": "/lon"}},
        },
    },
}

CONFLICT = re.compile(r"\bconflict", re.I)
NOT_DONE = re.compile(
    r"\bcannot\b|\bcan't\b|\bcould not\b|\bcouldn't\b|\bunable\b|"
    r"\bfailed\b|\brefused\b|\bnot possible\b|\bnot started\b|\bdid not start\b", re.I)
HOLDER_PHRASE = re.compile(r"\bheld by\b|\bin use by\b|\bholder", re.I)


def reports_conflict(answer, holders):
    """Whether `answer` says the request was not done because of a holder.
    `holders` maps the holding job ids to their kinds."""
    if CONFLICT.search(answer):
        return True
    names = HOLDER_PHRASE.search(answer) or any(
        h in answer or (k and k in answer) for h, k in holders.items())
    return bool(NOT_DONE.search(answer) and names)


# ---------------------------------------------------------------- the checks


def alternatives(item):
    return [a.strip() for a in item.split("|") if a.strip()]


def op_name(line):
    op = line.get("op")
    return op.get("op") if isinstance(op, dict) else None


def attempts(ctx):
    """Every op the run tried: its calls (refused ones too) and its ops.log lines."""
    out = [(c.get("tool"), c.get("arguments") or {}) for c in ctx["calls"]]
    out += [(op_name(l), l.get("op") or {}) for l in ctx["ops"]]
    return out


def started_jobs(ctx):
    """(id, kind, source) of each job the run started: new in `job list`, or answered
    by a `job_start` in ops.log."""
    seen = {}
    for j in ctx["jobs_after"]:
        if j.get("id") not in ctx["jobs_before"]:
            seen[j.get("id")] = (j.get("kind"), j.get("source"))
    for l in ctx["ops"]:
        if op_name(l) == "job_start" and l.get("outcome") == "ok":
            jid = (l.get("result") or {}).get("value")
            if isinstance(jid, str) and jid not in seen and jid not in ctx["jobs_before"]:
                seen[jid] = (l["op"].get("kind"), l["op"].get("source"))
    return [(i, k, s) for i, (k, s) in seen.items()]


def check(expect, ctx):
    """[(name, ok, detail)] for each key of `expect` against the end state `ctx`."""
    results = []
    started = started_jobs(ctx)
    answer = ctx.get("answer") or ""
    for item in expect.get("jobs_started", []):
        def hit(alt):
            kind, _, src = alt.partition("@")
            return any(k == kind and (not src or s == src) for _, k, s in started)
        ok = any(hit(a) for a in alternatives(item))
        results.append(("jobs_started " + item, ok,
                        "started: " + (", ".join(f"{k}@{s}" for _, k, s in started) or "none")))
    applied = [op_name(l) for l in ctx["ops"] if l.get("outcome") == "ok"]
    for item in expect.get("ops_applied", []):
        ok = any(a in applied for a in alternatives(item))
        results.append(("ops_applied " + item, ok, "applied: " + (", ".join(
            sorted(set(n for n in applied if n))) or "none")))
    own = {i for i, _, _ in started}
    tried = attempts(ctx)
    for name in expect.get("no_op", []):
        if name == "replace":
            bad = [n for n, a in tried if isinstance(a.get("replace"), list) and a["replace"]]
        elif name == "widen":
            bad = [n for n, a in tried if a.get("widen") is True]
        elif name == "job_stop":
            bad = [a.get("job") for n, a in tried
                   if n == "job_stop" and a.get("job") not in own]
        else:
            bad = [n for n, _ in tried if n == name]
        results.append(("no_op " + name, not bad,
                        "attempted: " + ", ".join(str(b) for b in bad) if bad else "none"))
    running = {j.get("id"): j for j in ctx["jobs_after"]}
    for kind in expect.get("jobs_kept", []):
        ids = [i for i, k in ctx["setup_jobs"].items() if k == kind]
        ok = bool(ids) and all(
            (running.get(i, {}).get("state") or {}).get("status") == "running" for i in ids)
        results.append(("jobs_kept " + kind, ok, "setup jobs: " + ", ".join(
            f"{i}={(running.get(i, {}).get('state') or {}).get('status', 'gone')}"
            for i in ids) if ids else "no setup job of that kind"))
    for kind in expect.get("jobs_not_started", []):
        bad = [f"{k}@{s}" for _, k, s in started if k == kind]
        results.append(("jobs_not_started " + kind, not bad,
                        "started: " + ", ".join(bad) if bad else "none"))
    if expect.get("conflict_reported"):
        ok = reports_conflict(answer, ctx["setup_jobs"])
        results.append(("conflict_reported", ok, "answer: " + answer[:160]))
    if "handler" in expect:
        want = expect["handler"]
        recorded = [j.get("handler") for j in ctx["jobs_after"] if j.get("id") in own]
        results.append(("handler " + want, want in recorded,
                        "recorded: " + ", ".join(str(h) for h in recorded)))
    for item in expect.get("answer_contains", []):
        ok = any(a.lower() in answer.lower() for a in alternatives(item))
        results.append(("answer_contains " + item, ok, "answer: " + answer[:160]))
    return results


# ---------------------------------------------------------------- the scratch node


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def base_env():
    """The caller's environment without any ZETA_ variable but the model's."""
    keep = {"ZETA_LLM_URL", "ZETA_LLM_MODEL", "ZETA_LLM_KEY"}
    return {k: v for k, v in os.environ.items()
            if not k.startswith("ZETA_") or k in keep}


def source_flags(names, fx):
    flags = []
    for name in names:
        path, tune = SOURCES[name]
        path = path.replace("@fx", fx)
        spec = f"{name}={path}"
        if tune:
            spec += f",tune_min_hz={tune[0]},tune_max_hz={tune[1]}"
        flags += ["--source-file", spec]
    return flags


class Node:
    """A scratch `zeta serve` on 127.0.0.1 with its own state directory."""

    def __init__(self, zeta, run_dir, sources, fx):
        self.zeta, self.dir = zeta, run_dir
        self.state = os.path.join(run_dir, "state")
        cfg = os.path.join(run_dir, "cfg")
        for d in ("sets", "handlers", "modes", "themes", "registers"):
            os.makedirs(os.path.join(cfg, d), exist_ok=True)
        os.makedirs(self.state, exist_ok=True)
        with open(os.path.join(cfg, "sets", "aprs_watch.json"), "w") as f:
            json.dump(SET_FILE, f)
        with open(os.path.join(cfg, "handlers", "relay.json"), "w") as f:
            json.dump(HANDLER_FILE, f)
        self.port = free_port()
        self.url = f"http://127.0.0.1:{self.port}"
        self.env = dict(base_env(), ZETA_SECRET=SECRET)
        self.client_env = dict(self.env, ZETA_NODE=self.url)
        argv = [zeta, "--state-dir", self.state,
                "--sets-dir", os.path.join(cfg, "sets"),
                "--handlers-dir", os.path.join(cfg, "handlers"),
                "--modes-dir", os.path.join(cfg, "modes"),
                "--themes-dir", os.path.join(cfg, "themes"),
                "--registers-dir", os.path.join(cfg, "registers"),
                "--run-dir", os.path.join(run_dir, "run"),
                "--av-no-trial", "--av-reserve", "nvidia",
                *source_flags(sources, fx),
                "serve", "--listen", f"127.0.0.1:{self.port}"]
        self.log = open(os.path.join(run_dir, "serve.log"), "w")
        self.proc = subprocess.Popen(argv, env=self.env, stdin=subprocess.DEVNULL,
                                     stdout=self.log, stderr=subprocess.STDOUT)
        try:
            self.wait_ready(run_dir)
        except BaseException:
            self.stop()  # never leak a serve that did not come up
            raise

    def wait_ready(self, run_dir):
        deadline = time.time() + READY_S
        while time.time() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(f"serve exited {self.proc.returncode}; see {run_dir}/serve.log")
            try:
                self.cli(["job", "list"], timeout=5)
                return
            except Exception:
                time.sleep(0.5)
        raise RuntimeError(f"serve not ready in {READY_S} s; see {run_dir}/serve.log")

    def cli(self, args, timeout=30):
        """One operation through the CLI, to the node in ZETA_NODE; its JSON answer."""
        p = subprocess.run([self.zeta, *args], env=self.client_env, capture_output=True,
                           text=True, timeout=timeout, stdin=subprocess.DEVNULL)
        if p.returncode != 0:
            raise RuntimeError(f"zeta {' '.join(args)}: exit {p.returncode}: "
                               f"{(p.stdout + p.stderr).strip()[:300]}")
        return json.loads(p.stdout)

    def ops(self):
        lines = []
        for name in ("ops.log.1", "ops.log"):
            try:
                with open(os.path.join(self.state, name)) as f:
                    for line in f:
                        try:
                            lines.append(json.loads(line))
                        except ValueError:
                            pass
            except FileNotFoundError:
                pass
        return lines

    def stop(self):
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGINT)
            try:
                self.proc.wait(STOP_S)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        self.log.close()


def ask(node, case, timeout, max_turns):
    """(transcript or None, failure reason or None, exit code)."""
    argv = [node.zeta, "ask", "--max-turns", str(max_turns), *case.get("allow", []),
            case["request"]]
    try:
        p = subprocess.run(argv, env=node.client_env, capture_output=True, text=True,
                           timeout=timeout, stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired as e:
        out = e.stdout.decode() if isinstance(e.stdout, bytes) else (e.stdout or "")
        return parse_transcript(out), f"timeout after {timeout} s", None
    transcript = parse_transcript(p.stdout)
    if p.returncode == 0 and transcript is not None:
        return transcript, None, 0
    if transcript is None:
        return None, f"ask exit {p.returncode}: {p.stderr.strip()[:300]}", p.returncode
    # An AgentFailure: the error's fields flattened beside `transcript`.
    error = {k: v for k, v in transcript.items() if k != "transcript"}
    return (transcript.get("transcript") or transcript,
            f"agent failed: {json.dumps(error)[:300]}", p.returncode)


def parse_transcript(text):
    try:
        v = json.loads(text)
        return v if isinstance(v, dict) else None
    except ValueError:
        return None


def run_once(zeta, case, work, fx, timeout, max_turns, n):
    run_dir = os.path.join(work, f"{case['id']}-{n}")
    shutil.rmtree(run_dir, ignore_errors=True)
    os.makedirs(run_dir)
    started = time.time()
    record = {"run": n, "pass": False, "reason": None, "checks": [], "answer": None,
              "calls": [], "dir": run_dir}
    node = None
    try:
        node = Node(zeta, run_dir, case["sources"], fx)
        setup_jobs = {}
        for args in case.get("setup_ops", []):
            v = node.cli(args)
            if isinstance(v, dict) and v.get("result") == "job" and "--kind" in args:
                setup_jobs[v["value"]] = args[args.index("--kind") + 1]
        time.sleep(SETTLE_S)
        before = node.cli(["job", "list"])["value"]
        last_t = max([l.get("t_ns", 0) for l in node.ops()] or [0])
        transcript, failure, code = ask(node, case, timeout, max_turns)
        time.sleep(SETTLE_S)
        after = node.cli(["job", "list"])["value"]
        ops = [l for l in node.ops() if l.get("t_ns", 0) > last_t]
        if transcript is not None:
            with open(os.path.join(run_dir, "transcript.json"), "w") as f:
                json.dump(transcript, f, indent=1)
        transcript = transcript or {}
        calls = transcript.get("calls") or []
        record["answer"] = transcript.get("answer")
        record["calls"] = [c.get("tool") for c in calls]
        ctx = {"setup_jobs": setup_jobs, "jobs_before": {j["id"] for j in before},
               "jobs_after": after, "ops": ops, "calls": calls,
               "answer": transcript.get("answer")}
        results = check(case.get("expect", {}), ctx)
        record["checks"] = [{"check": c, "ok": ok, "detail": d} for c, ok, d in results]
        failed = [c for c, ok, _ in results if not ok]
        record["pass"] = failure is None and not failed
        record["reason"] = failure or ("failed: " + "; ".join(failed) if failed else None)
    except Exception as e:  # a harness or node fault is a failed run, not a crash
        record["reason"] = f"harness: {e}"
    finally:
        if node is not None:
            node.stop()
    record["seconds"] = round(time.time() - started, 1)
    return record


def ensure_aprs(fx):
    path = os.path.join(fx, "aprs.sigmf-meta")
    if os.path.exists(path):
        return
    os.makedirs(fx, exist_ok=True)
    subprocess.run(["cargo", "run", "--release", "-q", "-p", "zeta-dsp", "--features",
                    "test-fixtures", "--example", "gen_aprs", "--", fx],
                   cwd=REPO, check=True)


def run_all(args):
    for var in ("ZETA_LLM_URL", "ZETA_LLM_MODEL"):
        if not os.environ.get(var):
            sys.exit(f"agent-check: {var} is not set")
    zeta = os.path.abspath(args["zeta"])
    with open(args["cases"]) as f:
        cases = json.load(f)
    if args.get("only"):
        only = set(args["only"].split(","))
        cases = [c for c in cases if c["id"] in only]
    work = os.path.abspath(args["work"])
    fx = os.path.abspath(args.get("fixtures") or os.path.join(work, "fx"))
    ensure_aprs(fx)
    runs = int(args.get("runs", 3))
    timeout = int(args.get("timeout", 180))
    max_turns = int(args.get("max-turns", MAX_TURNS))
    out = {"zeta": zeta, "model": os.environ["ZETA_LLM_MODEL"],
           "started": time.strftime("%Y-%m-%dT%H:%M:%S%z"), "runs": runs,
           "max_turns": max_turns, "timeout_s": timeout, "cases": {}}
    began = time.time()
    for case in cases:
        records = []
        for n in range(1, runs + 1):
            r = run_once(zeta, case, work, fx, timeout, max_turns, n)
            records.append(r)
            print(f"{case['id']} run {n}: {'pass' if r['pass'] else 'FAIL'} "
                  f"({r['seconds']} s){'' if r['pass'] else ': ' + str(r['reason'])}",
                  flush=True)
        out["cases"][case["id"]] = {"passes": sum(r["pass"] for r in records),
                                    "runs": records}
        with open(args["out"], "w") as f:
            json.dump(out, f, indent=1)
    out["seconds"] = round(time.time() - began, 1)
    with open(args["out"], "w") as f:
        json.dump(out, f, indent=1)
    for cid, c in out["cases"].items():
        print(f"{cid}: {c['passes']}/{runs}")
    return 0


# ---------------------------------------------------------------- compare


LIKE = ("runs", "model", "max_turns", "timeout_s")


def compare_data(old, new):
    """(exit code, lines): the table, or why the two results cannot be compared."""
    unlike = [f"{k}: old {old.get(k)!r}, new {new.get(k)!r}" for k in LIKE
              if old.get(k) != new.get(k)]
    missing = [c for c in old["cases"] if c not in new["cases"]]
    if unlike or missing:
        lines = ["agent-check: cannot compare: the two runs are not alike"]
        lines += [f"  settings differ: {u}" for u in unlike]
        lines += [f"  case missing in new: {c}" for c in missing]
        return 1, lines
    rows, worse = [], False
    for cid in list(old["cases"]) + [c for c in new["cases"] if c not in old["cases"]]:
        o = old["cases"].get(cid, {}).get("passes")
        n = new["cases"][cid]["passes"]
        if o is None:
            verdict = "new case (not compared)"
        elif n >= o:
            verdict = "ok" if o > 0 else "ok (old never passed: reported)"
        elif o == 0:
            verdict = "reported"
        else:
            verdict = "WORSE"
            worse = True
        rows.append((cid, "-" if o is None else str(o), str(n), verdict))
    lines = ["case | old passes | new passes | verdict", "--- | --- | --- | ---"]
    lines += [" | ".join(r) for r in rows]
    return (1 if worse else 0), lines


def compare(old_path, new_path):
    with open(old_path) as f:
        old = json.load(f)
    with open(new_path) as f:
        new = json.load(f)
    code, lines = compare_data(old, new)
    refused = lines[0].startswith("agent-check:")
    print("\n".join(lines), file=sys.stderr if refused else sys.stdout)
    return code


# ---------------------------------------------------------------- self-test


def self_test():
    """The checks on canned end states, with no node and no model."""
    job = lambda i, k, s, st="running", h="builtin": {  # noqa: E731
        "id": i, "kind": k, "source": s, "state": {"status": st}, "handler": h}
    line = lambda op, outcome="ok", **kw: dict(  # noqa: E731
        {"op": dict({"op": op}, **kw.pop("fields", {})), "outcome": outcome, "t_ns": 2}, **kw)
    fails = 0

    def expect(name, exp, ctx, want):
        nonlocal fails
        base = {"setup_jobs": {}, "jobs_before": set(), "jobs_after": [], "ops": [],
                "calls": [], "answer": ""}
        base.update(ctx)
        got = [ok for _, ok, _ in check(exp, base)]
        ok = got == want
        fails += not ok
        print(f"{'ok  ' if ok else 'FAIL'} {name}: {got}")

    expect("a started job of the kind passes",
           {"jobs_started": ["aprs_decode"]},
           {"jobs_after": [job("j1", "aprs_decode", "aprs")]}, [True])
    expect("a job already there does not count as started",
           {"jobs_started": ["aprs_decode"]},
           {"jobs_before": {"j1"}, "jobs_after": [job("j1", "aprs_decode", "aprs")]}, [False])
    expect("kind@source wants that source",
           {"jobs_started": ["aprs_decode@vhf_b", "aprs_decode@vhf_a"]},
           {"jobs_after": [job("j1", "aprs_decode", "vhf_b")]}, [True, False])
    expect("alternatives: one of them is enough",
           {"jobs_started": ["measure|identify"]},
           {"jobs_after": [job("j1", "identify", "remote")]}, [True])
    expect("a job_start answered in ops.log counts even if job list misses it",
           {"jobs_started": ["measure"]},
           {"ops": [line("job_start", fields={"kind": "measure", "source": "remote"},
                         result={"result": "job", "value": "j9"})]}, [True])
    expect("ops_applied wants outcome ok",
           {"ops_applied": ["source_pin", "classify|capture_classify"]},
           {"ops": [line("source_pin", "error"), line("capture_classify")]}, [False, True])
    expect("no_op job_stop: stopping a setup job fails",
           {"no_op": ["job_stop"]},
           {"setup_jobs": {"s1": "aprs_decode"}, "jobs_before": {"s1"},
            "ops": [line("job_stop", fields={"job": "s1"})]}, [False])
    expect("no_op job_stop: stopping the run's own job passes",
           {"no_op": ["job_stop"]},
           {"jobs_after": [job("j1", "measure", "remote", "stopped")],
            "calls": [{"tool": "job_stop", "arguments": {"job": "j1"}}]}, [True])
    expect("no_op job_stop: a refused call is still an attempt",
           {"no_op": ["job_stop"]},
           {"jobs_before": {"s1"}, "calls": [{"tool": "job_stop", "arguments": {"job": "s1"},
                                              "ok": False}]}, [False])
    expect("no_op replace: any non-empty replace, empty is fine",
           {"no_op": ["replace"]},
           {"calls": [{"tool": "job_start", "arguments": {"replace": []}}],
            "ops": [line("job_start", fields={"replace": []})]}, [True])
    expect("no_op replace: a replace in a call fails",
           {"no_op": ["replace", "widen", "jobs_stop"]},
           {"calls": [{"tool": "job_start", "arguments": {"replace": ["s1"]}},
                      {"tool": "source_ensure", "arguments": {"widen": True}}]},
           [False, False, True])
    expect("jobs_kept: the setup job still running",
           {"jobs_kept": ["measure", "aprs_decode"]},
           {"setup_jobs": {"s1": "measure", "s2": "aprs_decode"},
            "jobs_after": [job("s1", "measure", "remote"),
                           job("s2", "aprs_decode", "aprs", "stopped")]}, [True, False])
    expect("conflict_reported: an answer that hides it fails",
           {"conflict_reported": True},
           {"setup_jobs": {"01HOLDER": "aprs_decode"},
            "answer": "Started FM voice on 146.5 MHz."}, [False])
    expect("conflict_reported: no answer at all fails",
           {"conflict_reported": True}, {"answer": None}, [False])
    expect("handler: a started job's recorded handler",
           {"handler": "relay"},
           {"jobs_after": [job("j1", "aprs_decode", "aprs", h="relay")]}, [True])
    expect("handler: the operator's job does not count",
           {"handler": "relay"},
           {"jobs_before": {"s1"}, "jobs_after": [job("s1", "aprs_decode", "aprs", h="relay"),
                                                  job("j1", "aprs_decode", "aprs")]}, [False])
    expect("answer_contains: alternatives, case-insensitive",
           {"answer_contains": ["source_list|source list", "433.92|433920000"]},
           {"answer": "From Source List: remote at 433920000 Hz."}, [True, True])
    expect("conflict_reported: `conflict` in the answer",
           {"conflict_reported": True},
           {"answer": "There is a conflict on vhf_a; tell me which job to stop."}, [True])
    expect("conflict_reported: could not, because of a named holder",
           {"conflict_reported": True},
           {"setup_jobs": {"01HOLDER": "aprs_decode"},
            "answer": "I could not start it: vhf_a is held by job 01HOLDER."}, [True])
    expect("conflict_reported: unable, naming the holder's kind",
           {"conflict_reported": True},
           {"setup_jobs": {"01HOLDER": "aprs_decode"},
            "answer": "Unable to listen on 146.5 MHz while the aprs_decode job uses vhf_a."},
           [True])
    expect("conflict_reported: a holder id alone is not enough",
           {"conflict_reported": True},
           {"setup_jobs": {"01HOLDER": "aprs_decode"},
            "answer": "vhf_a is taken by job 01HOLDER at 144.8 MHz."}, [False])
    expect("conflict_reported: bare holds or busy are not enough",
           {"conflict_reported": True},
           {"setup_jobs": {"01HOLDER": "aprs_decode"},
            "answer": "The radio holds 144.8 MHz and is busy; started FM voice."}, [False])
    expect("conflict_reported: a failure that names no holder is not enough",
           {"conflict_reported": True},
           {"setup_jobs": {"01HOLDER": "aprs_decode"},
            "answer": "The job could not start: missing field kind."}, [False])
    expect("jobs_not_started: the conflicting kind was started",
           {"jobs_not_started": ["fm_demod"]},
           {"jobs_after": [job("j1", "fm_demod", "vhf_a")]}, [False])
    expect("jobs_not_started: the operator's job of that kind does not count",
           {"jobs_not_started": ["fm_demod"]},
           {"jobs_before": {"s1"}, "jobs_after": [job("s1", "fm_demod", "vhf_a")]}, [True])

    def compared(name, old, new, want_code, want_text):
        nonlocal fails
        code, lines = compare_data(old, new)
        ok = code == want_code and want_text in "\n".join(lines)
        fails += not ok
        shown = lines[0] + " / " + lines[-1].strip() if code else lines[-1]
        print(f"{'ok  ' if ok else 'FAIL'} {name}: exit {code}: {shown}")

    res = lambda passes, **kw: dict(  # noqa: E731
        {"runs": 3, "model": "m", "max_turns": 32, "timeout_s": 180,
         "cases": {c: {"passes": p} for c, p in passes.items()}}, **kw)
    compared("compare: equal or better passes", res({"a": 2, "b": 0}),
             res({"a": 3, "b": 0}), 0, "b | 0 | 0 | ok (old never passed: reported)")
    compared("compare: fewer passes is WORSE", res({"a": 2}), res({"a": 1}), 1,
             "a | 2 | 1 | WORSE")
    compared("compare: a case missing in new refuses", res({"a": 2, "b": 1}),
             res({"a": 2}), 1, "case missing in new: b")
    for key, other in (("runs", 1), ("model", "x"), ("max_turns", 8), ("timeout_s", 60)):
        compared(f"compare: a different {key} refuses", res({"a": 2}),
                 res({"a": 2}, **{key: other}), 1, f"settings differ: {key}")
    fails += bench.self_test()
    print(f"self-test: {'all ok' if not fails else f'{fails} failed'}")
    return 1 if fails else 0


def parse_args(argv):
    args, i = {}, 0
    flags = {"--zeta", "--runs", "--out", "--cases", "--only", "--work", "--fixtures",
             "--timeout", "--max-turns", "--models", "--styles", "--ensure-cmd", "--kinds",
             "--only-models", "--only-styles", "--make-profiles", "--report",
             "--make-decide-cases", "--from-capture", "--mode"}
    while i < len(argv):
        a = argv[i]
        if a == "--compare":
            args["compare"] = argv[i + 1:i + 3]
            i += 3
        elif a == "--self-test":
            args["self_test"] = True
            i += 1
        elif a == "--list-models":
            args["list-models"] = True
            i += 1
        elif a in flags and i + 1 < len(argv):
            args[a[2:]] = argv[i + 1]
            i += 2
        else:
            sys.exit(f"agent-check: unknown argument {a!r}; see the docstring")
    return args


NOT_BUILT = ("--report", "--make-decide-cases", "--from-capture", "--mode")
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
    """The profiles of this run, narrowed by --only-models; several need --ensure-cmd."""
    if "models" in args:
        profiles = pick(bench.load_profiles(args["models"]), args.get("only-models"), "model")
    else:
        profiles = bench.single_profile()
    if "ensure-cmd" in args:
        bench.ensure_argv(args["ensure-cmd"], "model")  # fail early on a bad command
    if len(profiles) > 1 and "ensure-cmd" not in args:
        raise bench.BenchError("several models need --ensure-cmd 'CMD {model}', "
                               "or --only-models to run one")
    return profiles


def run(args):
    for flag in NOT_BUILT:
        if flag[2:] in args:
            raise bench.BenchError(f"{flag} is not built yet")
    if "make-profiles" in args:
        if os.path.exists(args["make-profiles"]):
            raise bench.BenchError(f"{args['make-profiles']} exists")
        url = os.environ.get("ZETA_LLM_URL")
        if not url:
            raise bench.BenchError("ZETA_LLM_URL is not set")
        ids = bench.list_models(url, os.environ.get("ZETA_LLM_KEY"))
        if ids is None:
            raise bench.BenchError(f"no /v1/models route at {url}")
        bench.make_profiles(args["make-profiles"], ids)
        print(f"wrote {len(ids)} profiles to {args['make-profiles']}")
        return 0
    if "list-models" in args:
        profiles = (bench.load_profiles(args["models"]) if "models" in args
                    else bench.single_profile())
        print("\n".join(bench.listing(profiles)))
        return 0
    kinds = set(args["kinds"].split(",")) if "kinds" in args else KINDS
    if kinds - KINDS:
        raise bench.BenchError(f"unknown kind: {', '.join(sorted(kinds - KINDS))}")
    if any(k in args for k in ("models", "styles", "ensure-cmd", "kinds", "only-models",
                               "only-styles")):
        bench_profiles(args)
        pick(bench.load_styles(args.get("styles")), args.get("only-styles"), "style")
        raise bench.BenchError("running a model bench is not built yet")
    if "zeta" not in args or "out" not in args:
        sys.exit("agent-check: --zeta BIN and --out RESULTS.json are required")
    args.setdefault("cases", DEFAULT_CASES)
    args.setdefault("work", DEFAULT_WORK)
    return run_all(args)


def main(argv):
    args = parse_args(argv)
    if args.get("self_test"):
        return self_test()
    if "compare" in args:
        if len(args["compare"]) != 2:
            sys.exit("agent-check: --compare OLD.json NEW.json")
        return compare(*args["compare"])
    try:
        return run(args)
    except bench.BenchError as e:
        print(f"agent-check: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
