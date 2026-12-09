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
  python3 -I scripts/agent-check.py --report RESULTS.json
  python3 -I scripts/agent-check.py --self-test

The model comes from ZETA_LLM_URL and ZETA_LLM_MODEL (and ZETA_LLM_KEY, if the endpoint
wants one; it is passed on in the environment and never printed or written). `ask` gets
`--max-turns 32` by default, as the web page sends it.

Model bench (the helpers are in scripts/agent-check/bench_profiles.py, the run itself in
bench_run.py, which this file drives with its scratch nodes; a run with any of these writes a
bench results file, `"format": "bench"`, after every cell, and `--compare` refuses it):
- `--models FILE`: model profiles (the format is below). Without it the run is the one
  model of ZETA_LLM_MODEL: `--styles`, `--only-styles`, `--kinds` and `--ensure-cmd` work
  on that one model too, and `--only-models` is refused.
- `--only-models a,b`: run only those profile ids (needs `--models`).
- `--ensure-cmd 'CMD {model}'`: how to load a model on the endpoint. It is required when the
  run must load more than one model id: two profiles, or one profile whose `decide.model`
  differs from its `id` (`--kinds agent` asks for no decide.model). See
  scripts/agent-check/ensure-example.sh. `{model}` is replaced inside each argument, and no
  shell sees the id. The command must exit 0 once the model is loaded. A bench run changes
  which model the endpoint holds: restoring the model it held before is the ensure
  command's business, and the run prints a note naming the last model loaded.
- `--styles DIR`: system-prompt wordings (guide styles), one `*.md` each, run beside the
  node's own guide, which is always the style `default`. A style file is the text
  `zeta ask --guide-file` takes: a `## Rules` section and an `## Operations` section with a
  `### ` heading per operation. A file named default.md is refused. Two examples are in
  scripts/agent-check/styles/.
- `--only-styles a,b`: run only those styles (`default` is one).
- `--kinds agent,decide`: run only agent cases, or only decision cases.
- `--list-models`: the ids each profile's endpoint serves, `*` before those the profiles
  cover. Without `--models` it lists ZETA_LLM_URL, with `*` before ZETA_LLM_MODEL when that
  is set; no model id is needed.
- `--make-profiles FILE`: write a starter profile file from the model list at ZETA_LLM_URL
  (no model id is needed).
- `--report RESULTS.json`: print a bench results file: a line per model with its settings,
  then four sections (the agent table, the agent failures, the decision cases and where a
  decision helped). It contacts no one. A decision cell with a `reason` is an error, not an
  answer: a failed request (an HTTP error, a timeout, empty or unparseable content), an
  answer that left a field out, or a value the field does not allow. The report counts
  errors apart (`9/12  (2 errors)`: 12 answered), leaves them out of the probabilities and
  of "helped", and lists them under `errors:` by reason.
- `--cases FILE` may be given more than once; the lists are joined and an id repeated
  across them is an error. Without it the two tracked files are read: cases.json (agent
  cases) and decide-cases.json (decision cases). A run without the bench flags above
  runs only the agent cases, as before. A bench run refuses a case whose `kind` is not
  `agent` or `decide`.
- `--runs N` is the runs of an agent cell; a decision case runs once per arm.
- Before a model and guide's agent cells run, one request goes out with that guide and the
  tools (`zeta ask --max-turns 1` on a scratch node with the first agent case's sources).
  If the endpoint refuses it (a context too small, a schema refused, a model missing, a
  timeout), those cells are n/a with `probe failed: <reason>`, and the run goes on. A probe
  whose scratch node does not start is a harness fault, not the endpoint's: those cells are
  n/a with `harness: ...`, and the pair is skipped all the same, since each cell would start
  the same node. An agent
  error in the answer counts as taken.
- After `ENDPOINT_RUNS` (3) runs in a row of one guide fail with the same endpoint error
  (an `llm` HTTP status, `unreachable`, `not_ready`, `bad_response`, or a harness timeout,
  which `zeta ask` causes by waiting out a busy server), no further run of that guide is
  made: the rest of the cells are n/a with `skipped after ...`, and a cell the streak
  reaches stops with its remaining runs unmade (`cut_short`). A pass, another error or a
  turn limit ends the streak.
- An `--ensure-cmd` that fails marks that model's cells n/a as before, but the run exits 1
  and writes `failed_ensures` instead of `complete`.

Model profile file: a JSON list, one object per model (see
scripts/agent-check/models.example.json). A key is never in the file.
- `id`: the model id the endpoint serves (required, unique).
- `url`: the endpoint, for a model on a different server; default ZETA_LLM_URL.
- `key_env`: the name of the environment variable that holds the key; default ZETA_LLM_KEY.
- `llm.thinking`: true to let the model think (default false); `llm.max_tokens`: a token
  budget per turn (default the node's).
- `decide.protocol`: `decision` or `systemone`, the way this model answers a decision case;
  without a `decide` object the decide column reads `n/a`. `decide.model`: the id the
  decision arm is asked, when it is not `id` (the ensure command loads it, too).
  `decide.path`: for `systemone`, the route leaf under `/v1` the request goes to (default
  `systemone`; `systemone-backend` posts to `<url>/v1/systemone-backend`). A leading `/`
  or `/v1/` is dropped, and a URL or whitespace is refused. `decision` always posts to
  `<url>/v1/decision`. A `url` that ends `/chat/completions` is read as the agent reads
  it, as the chat route itself: the other routes take its place (`<base>/decision`,
  `<base>/models`), with no `/v1` added.
- `skip`: a map from a case kind (`agent` or `decide`) to the reason the model does not run
  it; the report shows `n/a` with the reason.

Decision cases (scripts/agent-check/bench_gen.py makes them; no model is asked). A case is
{id, kind: "decide", state, fields, expect, dsp}: `state` is the measurement text the model
reads, `fields` the typed questions (an `enum` with its `choices`, a `boolean`, or an
`integer` with `minimum` and `maximum`; each with a `description`), `expect` the right
answer for each field and `dsp` the classifier's answer, the baseline. Each case runs in up
to three arms: `decide` (the model's decision protocol), `chat` (a chat completion with a
JSON schema over the same fields) and `dsp` (scored, never asked). A bench run checks
every decision case before it starts: `state` non-empty text, `fields` well formed,
`expect` (and `dsp`, when present) a non-empty object of values its fields allow. It also
refuses a field a profile's protocol cannot ask (systemone: at most 64 questions, 26
choices, 10 integer levels), naming the model, case and field.
  python3 -I scripts/agent-check.py --make-decide-cases KEEP_DIR --zeta BIN --out FILE
      [--work DIR]
reads the captures `zeta modes check --keep KEEP_DIR` left, has a scratch node classify
each one's first two seconds, writes one case per capture with a measurement (the
others are printed as `skipped <mode>: <reason>`) and prints `N cases, M where the
classifier's answer differs from the mode`. The states leave out absolute frequencies
(the synthesised signals sit at arbitrary or well-known centres). The classify band is the
capture's whole sample rate, whatever the mode: a band sized from the mode's row would hint
at it. The tracked decide-cases.json was made before that, with the row's band, so it is
regenerated on purpose to match. To keep every capture, run `zeta modes check --keep` from
the repository root, or with ZETA_FIXTURES_DIR=<repo>/modes, so the fixture captures are
found. A mode whose external program is not installed is not kept, so the case set
depends on the host that made it.
  python3 -I scripts/agent-check.py --from-capture META --mode ID --cases FILE --zeta BIN
      [--work DIR]
appends the case of one of the operator's own captures (`decide-local-<stem>`, mode ID)
to FILE, creating it; ID must be a mode row of the scratch node (its modes are named when
it is not). It measures the capture's first two seconds at the capture's centre
frequency, so the signal must be present then and sit at the centre. Its state keeps the
frequencies: a real signal's is fair evidence. That makes it an observed frequency: FILE
must stay out of the repository (scripts/agent-check/*.local.json is ignored), and the two
tracked case files are refused.

Bench results file (written to --out after every cell), its keys in order:
  {"format": "bench", "zeta", "started", "runs", "max_turns", "timeout_s",
   "models": [{"id", "llm": {"thinking", "max_tokens"},
               "decide": {"protocol", "model"} | null}],
   "filters": {"kinds", "only", "only_models", "only_styles"},
   "styles": [{"name", "notes"}], "planned": <cells in the plan>,
   "case_fields": {<decision case id>: <its fields>},
   "cells": [...], "seconds", "complete": true}
(`failed_ensures` joins the keys when an ensure command failed; `complete` is then absent.)
An agent cell is {model, style, kind: "agent", case, passes, runs: [{pass, seconds, turns,
reason, reason_kind}]}. A cell the streak
stopped part-way has `cut_short` (its runs are fewer than `runs`; `--report` lists it). A decision cell is {model (null in the dsp arm), arm, kind:
"decide", case, correct, fields: {<name>: {value, probability, correct}}, seconds, reason}.
A cell that did not run is {model, style or arm, kind, case, na: <why>}. `complete` is
written only when the run ends normally and no ensure command failed: an interrupted run
leaves a valid file of the cells finished, which `--report` prints under `interrupted run:
<done> of <planned> cells`; a run with a failed ensure has `failed_ensures` (a list of
{model, reason}) and no `complete`.
The file holds no endpoint URL or key in its own keys, but it holds the operator's model
ids, and a `reason` may quote an endpoint URL: keep it untracked (scratch/ is ignored).

Worked command lines (the host and model ids are examples; every file written is one git
ignores):
  export ZETA_LLM_URL=http://llm-host:8080
  python3 -I scripts/agent-check.py --list-models
  python3 -I scripts/agent-check.py --make-profiles scripts/agent-check/models.json
  cp scripts/agent-check/ensure-example.sh scripts/agent-check/ensure.sh  # then edit it
  python3 -I scripts/agent-check.py --zeta target/debug/zeta --runs 3 --out scratch/bench.json \\
      --models scripts/agent-check/models.json --only-models example-12b,example-30b \\
      --styles scripts/agent-check/styles \\
      --ensure-cmd 'scripts/agent-check/ensure.sh {model}'
  python3 -I scripts/agent-check.py --report scratch/bench.json
  zeta modes check --keep scratch/kept
  python3 -I scripts/agent-check.py --make-decide-cases scratch/kept --zeta target/debug/zeta \\
      --out scratch/decide-cases.json
  python3 -I scripts/agent-check.py --from-capture my.sigmf-meta --mode pocsag_decode \\
      --cases scripts/agent-check/my.local.json --zeta target/debug/zeta
Copy scratch/decide-cases.json over scripts/agent-check/decide-cases.json only when
regenerating the tracked case set on purpose.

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
import tempfile
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(REPO, "scripts", "agent-check"))
import bench_profiles as bench  # noqa: E402
import bench_decide  # noqa: E402
import bench_gen  # noqa: E402
import bench_report  # noqa: E402
import bench_run  # noqa: E402
from bench_run import (  # noqa: E402
    DECIDE_CASES, DEFAULT_CASE_FILES, DEFAULT_CASES, KINDS, MAX_TURNS, PROBE_REQUEST,
    PROBE_TURNS, endpoint_error, load_cases, probe_verdict, reason_kind, run_decide_block,
    save_results, warn_keys)
DATA = os.path.join(REPO, "crates", "zeta-dsp", "tests", "data")
DEFAULT_WORK = os.path.join(REPO, "scratch", "agent-check")
SECRET = "agent-check-scratch-secret-0123456789"
READY_S = 60
SETTLE_S = 1.0
STOP_S = 20
GEN_CALL_S = 300  # one generator CLI call: an 8 Msps classify takes ~25 s in a debug build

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


def base_env(profile=None):
    """The caller's environment without any ZETA_ variable but the model's. With a
    profile, the model is the profile's: its url and id, and the key its `key_env` names
    when that variable is set (a key of another endpoint is never passed on)."""
    keep = {"ZETA_LLM_URL", "ZETA_LLM_MODEL", "ZETA_LLM_KEY"}
    env = {k: v for k, v in os.environ.items()
           if not k.startswith("ZETA_") or k in keep}
    if profile is not None:
        env["ZETA_LLM_URL"] = profile["url"]
        env["ZETA_LLM_MODEL"] = profile["id"]
        env.pop("ZETA_LLM_KEY", None)
        key = os.environ.get(profile["key_env"])
        if key:
            env["ZETA_LLM_KEY"] = key
    return env


def source_flags(names, fx):
    """`--source-file` flags for source names from SOURCES, or (id, path) pairs."""
    flags = []
    for name in names:
        if isinstance(name, tuple):
            (name, path), tune = name, None
        else:
            path, tune = SOURCES[name]
        path = path.replace("@fx", fx)
        spec = f"{name}={path}"
        if tune:
            spec += f",tune_min_hz={tune[0]},tune_max_hz={tune[1]}"
        flags += ["--source-file", spec]
    return flags


class Node:
    """A scratch `zeta serve` on 127.0.0.1 with its own state directory. With
    `operator_files` it reads the case's set and handler files (SET_FILE, HANDLER_FILE)."""

    def __init__(self, zeta, run_dir, sources, fx, profile=None, operator_files=True):
        self.zeta, self.dir = zeta, run_dir
        self.state = os.path.join(run_dir, "state")
        cfg = os.path.join(run_dir, "cfg")
        for d in ("sets", "handlers", "modes", "themes", "registers"):
            os.makedirs(os.path.join(cfg, d), exist_ok=True)
        os.makedirs(self.state, exist_ok=True)
        if operator_files:
            with open(os.path.join(cfg, "sets", "aprs_watch.json"), "w") as f:
                json.dump(SET_FILE, f)
            with open(os.path.join(cfg, "handlers", "relay.json"), "w") as f:
                json.dump(HANDLER_FILE, f)
        self.port = free_port()
        self.url = f"http://127.0.0.1:{self.port}"
        self.env = dict(base_env(profile), ZETA_SECRET=SECRET)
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

    def call(self, args, timeout=GEN_CALL_S):
        """One CLI call that may fail: (exit code, its JSON answer or None, stderr). An
        error answer (`{"error", "detail"}`) is printed on stdout with a non-zero exit."""
        try:
            p = subprocess.run([self.zeta, *args], env=self.client_env, capture_output=True,
                               text=True, timeout=timeout, stdin=subprocess.DEVNULL)
        except subprocess.TimeoutExpired:
            return None, None, f"zeta {args[0]}: timed out after {timeout} s"
        try:
            value = json.loads(p.stdout)
        except ValueError:
            value = None
        return p.returncode, value, p.stderr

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


def ask_argv(zeta, case, max_turns, profile=None, style=None):
    """The `zeta ask` command line: the profile's model settings and the style's guide
    file come before the case's `allow` flags and the request, which is last."""
    argv = [zeta, "ask", "--max-turns", str(max_turns)]
    if profile:
        if profile["llm"].get("thinking"):
            argv.append("--llm-thinking")
        if profile["llm"].get("max_tokens"):
            argv += ["--llm-max-tokens", str(profile["llm"]["max_tokens"])]
    if style and style.get("path"):
        argv += ["--guide-file", style["path"]]
    return argv + [*case.get("allow", []), case["request"]]


def ask(node, case, timeout, max_turns, profile=None, style=None):
    """(transcript or None, failure reason or None, exit code)."""
    argv = ask_argv(node.zeta, case, max_turns, profile, style)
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


def run_dir_of(work, case_id, n, profile=None, style=None):
    """The scratch directory of one run. Runs live under `runs/` and probes under
    `probes/`, so no run can share a directory with a probe; each name is a scratch_part,
    so no profile id, style name or case id can name another's directory."""
    parts = [bench.scratch_part(profile["id"]), bench.scratch_part(style["name"])] if profile else []
    root = bench.disjoint(os.path.join(work, "runs"), os.path.join(work, "probes"))
    path = os.path.join(root, *parts, f"{bench.scratch_part(case_id)}-{n}")
    bench.inside(work, path)  # the tree itself, past any symlinked root
    return bench.inside(root, path)


def probe_dir_of(work, profile, style):
    """The scratch directory of one probe of a model and guide (see run_dir_of)."""
    root = bench.disjoint(os.path.join(work, "probes"), os.path.join(work, "runs"))
    path = os.path.join(root, bench.scratch_part(profile["id"]),
                        bench.scratch_part(style["name"]))
    bench.inside(work, path)  # the tree itself, past any symlinked root
    return bench.inside(root, path)


def run_once(zeta, case, work, fx, timeout, max_turns, n, profile=None, style=None):
    run_dir = run_dir_of(work, case["id"], n, profile, style)
    shutil.rmtree(run_dir, ignore_errors=True)
    os.makedirs(run_dir)
    started = time.time()
    record = {"run": n, "pass": False, "reason": None, "checks": [], "answer": None,
              "calls": [], "dir": run_dir}
    node = None
    try:
        node = Node(zeta, run_dir, case["sources"], fx, profile)
        setup_jobs = {}
        for args in case.get("setup_ops", []):
            v = node.cli(args)
            if isinstance(v, dict) and v.get("result") == "job" and "--kind" in args:
                setup_jobs[v["value"]] = args[args.index("--kind") + 1]
        time.sleep(SETTLE_S)
        before = node.cli(["job", "list"])["value"]
        last_t = max([l.get("t_ns", 0) for l in node.ops()] or [0])
        transcript, failure, code = ask(
            node, case, timeout, max_turns, profile, style)
        time.sleep(SETTLE_S)
        after = node.cli(["job", "list"])["value"]
        ops = [l for l in node.ops() if l.get("t_ns", 0) > last_t]
        if transcript is not None:
            with open(os.path.join(run_dir, "transcript.json"), "w") as f:
                json.dump(transcript, f, indent=1)
        transcript = transcript or {}
        calls = transcript.get("calls") or []
        record["answer"] = transcript.get("answer")
        if profile:
            turns = transcript.get("turns")
            log = transcript.get("turn_log")
            record["turns"] = turns if isinstance(turns, int) else (
                len(log) if isinstance(log, list) else None)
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
    cases = [c for c in load_cases(args["cases"]) if c.get("kind", "agent") == "agent"]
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

def probe_pair(zeta, work, fx, case, profile, style, timeout):
    """One request with the style's guide and the tools, on a scratch node with the
    case's sources: None when the endpoint takes it, else why not (context too small, a
    schema refused, a model missing, a timeout)."""
    run_dir = probe_dir_of(work, profile, style)
    shutil.rmtree(run_dir, ignore_errors=True)
    os.makedirs(run_dir)
    try:
        node = Node(zeta, run_dir, case["sources"], fx, profile)
    except (RuntimeError, OSError) as e:
        return f"harness: the scratch node did not start: {e}"
    try:
        _, failure, _ = ask(node, {"request": PROBE_REQUEST, "allow": []}, timeout,
                            PROBE_TURNS, profile, style)
    finally:
        node.stop()
    return probe_verdict(failure)


# ---------------------------------------------------------------- the bench run


def bench_runners(args, cases):
    """The harness's runners for a real bench run: (run_cell, probe, prepare). The probe
    plays the first agent case's sources; `prepare` builds the APRS fixture once."""
    zeta = os.path.abspath(args["zeta"])
    work = os.path.abspath(args.get("work") or DEFAULT_WORK)
    fx = os.path.abspath(args.get("fixtures") or os.path.join(work, "fx"))
    timeout = int(args.get("timeout", 180))
    max_turns = int(args.get("max-turns", MAX_TURNS))
    agent = [c for c in cases if c.get("kind", "agent") == "agent"]

    def run_cell(profile, style, case, n):
        return run_once(zeta, case, work, fx, timeout, max_turns, n, profile, style)

    def probe(profile, style):
        return probe_pair(zeta, work, fx, agent[0], profile, style, timeout)

    return run_cell, (probe if agent else None), lambda: ensure_aprs(fx)


def run_bench(args, run_cell=None, run_ensure=None, get=bench.http_get, run_arm=None,
              probe=None):
    """`bench_run.run_bench` with this harness's runners; an injected `run_cell` (the
    self-test's) runs no node."""
    return bench_run.run_bench(args, run_cell=run_cell, run_ensure=run_ensure, get=get,
                               run_arm=run_arm, probe=probe, make_runners=bench_runners)


# ---------------------------------------------------------------- compare


LIKE = ("runs", "model", "max_turns", "timeout_s")


def compare_data(old, new):
    """(exit code, lines): the table, or why the two results cannot be compared."""
    if old.get("format") == "bench" or new.get("format") == "bench":
        return 1, ["agent-check: cannot compare: bench results files are read with --report, "
                   "not --compare"]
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
    missing = sorted(f for f in VALUE_FLAGS | OTHER_FLAGS
                     if not re.search(re.escape(f) + r"(?![\w-])", __doc__))
    fails += bool(missing)
    print(f"{'FAIL' if missing else 'ok  '} docstring names every flag parse_args accepts"
          f"{': missing ' + ', '.join(missing) if missing else ''}")
    fails += bench_self_test()
    fails += bench.self_test()
    for name, module in (("bench_decide", bench_decide), ("bench_report", bench_report),
                         ("bench_gen", bench_gen)):
        n = module.self_test()
        fails += n
        print(f"{'ok  ' if not n else 'FAIL'} {name} self-test{f': {n} failed' if n else ''}")
    print(f"self-test: {'all ok' if not fails else f'{fails} failed'}")
    return 1 if fails else 0


# ---------------------------------------------------------------- bench self-test


def _printed(fn):
    """What `fn()` prints on stdout and stderr."""
    import contextlib
    import io
    text = io.StringIO()
    with contextlib.redirect_stdout(text), contextlib.redirect_stderr(text):
        fn()
    return text.getvalue()


def _refused(fn):
    """The BenchError `fn` raises, or None."""
    try:
        fn()
    except bench.BenchError as e:
        return e
    return None


def bench_self_test():
    """The bench run on injected cells and ensure commands; returns the failures."""
    import contextlib
    import io

    fails = 0

    def ok(name, cond, shown=""):
        nonlocal fails
        fails += not cond
        print(f"{'ok  ' if cond else 'FAIL'} {name}{'' if cond or not shown else ': ' + str(shown)}")

    prof = lambda **llm: {"id": "m", "url": "http://llm-host:8080", "key_env": "K",  # noqa: E731
                          "llm": dict({"thinking": False, "max_tokens": None}, **llm),
                          "decide": None, "skip": {}}
    case = {"id": "c", "request": "do it", "allow": ["--allow-stop"]}
    argv = ask_argv("/z", case, 32, prof(thinking=True, max_tokens=8192),
                    {"name": "terse", "path": "/s/terse.md"})
    want = ["--llm-thinking", "--llm-max-tokens", "8192", "--guide-file", "/s/terse.md"]
    at = argv.index("--llm-thinking")
    ok("ask_argv: flags in order, request last",
       argv[at:at + 5] == want and argv[-1] == "do it" and argv.index("--allow-stop") > at + 4,
       argv)
    ok("ask_argv: no profile or style is today's argv",
       ask_argv("/z", case, 32) == ["/z", "ask", "--max-turns", "32", "--allow-stop", "do it"])
    ok("ask_argv: the default style adds no guide file",
       "--guide-file" not in ask_argv("/z", case, 32, prof(), {"name": "default", "path": None}))
    env = dict(os.environ)
    os.environ["ZETA_LLM_KEY"] = "other-endpoint"
    os.environ["K"] = "the-key"
    try:
        e = base_env(prof())
        none = base_env()
        os.environ.pop("K")
        e2 = base_env(prof())
    finally:
        os.environ.clear()
        os.environ.update(env)
    ok("base_env: the profile's url, model and key",
       e["ZETA_LLM_URL"] == "http://llm-host:8080" and e["ZETA_LLM_MODEL"] == "m"
       and e["ZETA_LLM_KEY"] == "the-key")
    ok("base_env: no key_env variable, no key", "ZETA_LLM_KEY" not in e2)
    ok("base_env: without a profile it is the caller's",
       none.get("ZETA_LLM_KEY") == "other-endpoint")

    kind = lambda reason, passed=False: reason_kind(  # noqa: E731
        {"pass": passed, "reason": reason})
    ok("reason_kind: pass is null", kind(None, True) is None)
    ok("reason_kind: agent errors",
       [kind('agent failed: {"error": "%s", "turns": 3}' % k)
        for k in ("call_cut_off", "no_tool_call", "token_budget", "turn_limit")]
       == ["call_cut_off", "no_tool_call", "token_budget", "turn_limit"])
    ok("reason_kind: another agent error is other",
       kind('agent failed: {"error": "unreachable", "url": "x"}') == "other")
    ok("reason_kind: timeout", kind("timeout after 180 s") == "timeout")
    ok("reason_kind: end state", kind("failed: jobs_started aprs_decode") == "end_state")
    ok("reason_kind: harness and ask exit are other",
       kind("harness: boom") == "other" and kind("ask exit 2: x") == "other")

    styles_dir = os.path.join(REPO, "scripts", "agent-check", "styles")
    try:
        found = bench.load_styles(styles_dir)
        ok("starter styles pass check_style", [s["name"] for s in found]
           == ["default", "examples", "terse"] and all(s["notes"] for s in found[1:]),
           [(s["name"], s["notes"]) for s in found])
        size = lambda n: os.path.getsize(os.path.join(styles_dir, n))  # noqa: E731
        ok("terse is much shorter than the generated guide",
           size("terse.md") * 3 < os.path.getsize(os.path.join(REPO, "OPERATING.md")))
    except (bench.BenchError, OSError) as e:
        ok("starter styles pass check_style", False, e)

    with tempfile.TemporaryDirectory() as d:
        join = lambda *p: os.path.join(d, *p)  # noqa: E731
        os.makedirs(join("styles"))
        with open(join("styles", "terse.md"), "w") as f:
            f.write("# T\n## Rules\n- r\n## Operations\n### a\nx\n")
        with open(join("cases.json"), "w") as f:
            json.dump([{"id": "c1", "request": "r"}, {"id": "c2", "request": "r"},
                       {"id": "c3", "request": "r"}], f)
        url = "http://llm-host:8080"
        with open(join("models.json"), "w") as f:
            json.dump([{"id": "A", "url": url}, {"id": "B", "url": url},
                       {"id": "S", "url": url, "skip": {"agent": "no tool calling"}},
                       {"id": "D", "url": url,
                        "decide": {"protocol": "decision", "model": "D-decide"}},
                       {"id": "SO", "url": url, "decide": {"protocol": "systemone"}}], f)
        mode = {"type": "enum", "choices": ["x", "y", "unknown"], "description": "Which?"}
        d1 = {"id": "d1", "kind": "decide", "state": "s", "fields": {"mode": mode},
              "expect": {"mode": "x"}, "dsp": {"mode": "unknown"}}
        with open(join("cases_d.json"), "w") as f:
            json.dump([{"id": "c1", "request": "r"}, d1], f)
        lists = []

        def listed(url, key=None):
            lists.append(url)
            return 200, {"data": [{"id": "A"}, {"id": "S"}]}

        armed = []

        def fake_arm(arm, profile, case):
            armed.append((arm, profile and profile["id"], case["id"]))
            return {"correct": arm != "chat", "seconds": 0.25, "reason": None,
                    "fields": {"mode": {"value": "x", "probability": None,
                                        "correct": arm != "chat"}}}

        def bench_run(only_models="A,B", run_cell=None, run_ensure=None, probe=None, **extra):
            args = {"zeta": "/z", "out": join("out.json"), "cases": join("cases.json"),
                    "work": d, "fixtures": d, "runs": "1", "models": join("models.json"),
                    "styles": join("styles"), "ensure-cmd": "swap {model}",
                    "only-models": only_models}
            args.update(extra)
            args = {k: v for k, v in args.items() if v is not None}
            asked, ensured = [], []

            def cell(p, st, c, n):
                asked.append((p["id"], st["name"], c["id"]))
                return (run_cell or (lambda *a: {"pass": True, "seconds": 1.5, "turns": 4,
                                                 "reason": None}))(p, st, c, n)

            def ens(argv):
                ensured.append(argv)
                return (run_ensure or (lambda a: (True, "")))(argv)

            out = err = io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                try:
                    code = run_bench(args, run_cell=cell, run_ensure=ens, get=listed,
                                     run_arm=fake_arm, probe=probe)
                except bench.BenchError as e:
                    code = str(e)
            data = None
            if os.path.exists(join("out.json")):
                with open(join("out.json")) as f:
                    data = json.load(f)
                os.remove(join("out.json"))
            return code, data, asked, ensured, out.getvalue()

        code, data, asked, ensured, text = bench_run()
        ok("bench: a plain run", code == 0 and len(data["cells"]) == 12 and len(asked) == 12
           and ensured == [["swap", "A"], ["swap", "B"]], (code, len(asked), ensured))
        ok("bench: results file shape", set(data) == {"format", "zeta", "started", "runs",
           "max_turns", "timeout_s", "models", "filters", "styles", "planned", "case_fields",
           "cells", "seconds", "complete"} and data["format"] == "bench"
           and data["styles"] == [{"name": "default", "notes": None},
                                  {"name": "terse", "notes": 1}], sorted(data))
        ok("bench: the file records the run: models, filters, plan size, an end",
           data["models"] == [{"id": i, "llm": {"thinking": False, "max_tokens": None},
                               "decide": None} for i in ("A", "B")]
           and data["filters"] == {"kinds": ["agent", "decide"], "only": None,
                                   "only_models": ["A", "B"], "only_styles": None}
           and data["planned"] == 12 and data["complete"] is True
           and data["case_fields"] == {} and "llm-host" not in json.dumps(data["models"]),
           {k: data[k] for k in ("models", "filters", "planned", "complete")})
        c0 = data["cells"][0]
        ok("bench: an agent cell", c0 == {
            "model": "A", "style": "default", "kind": "agent", "case": "c1", "passes": 1,
            "runs": [{"pass": True, "seconds": 1.5, "turns": 4, "reason": None,
                      "reason_kind": None}]}, c0)
        ok("bench: model-major order",
           [c["model"] for c in data["cells"]] == ["A"] * 6 + ["B"] * 6)
        ok("bench: prints the plan, the warning and the swap note, then the last model",
           "12 cells" in text and "agent-check: warning: B is not in http://llm-host:8080's "
           "model list" in text and "the endpoint's model is about to change" in text
           and text.rstrip().endswith("last model asked for: B"), text)

        code, data, asked, ensured, text = bench_run(run_ensure=lambda a: (
            (False, "manager: no such model") if a[-1] == "A" else (True, "")))
        a_cells = [c for c in data["cells"] if c["model"] == "A"]
        b_cells = [c for c in data["cells"] if c["model"] == "B"]
        ok("bench: a failed ensure marks that model na and goes on", code == 1
           and len(a_cells) == 6 and all(c["na"] == "ensure failed: manager: no such model"
                                         for c in a_cells)
           and all("passes" in c for c in b_cells) and len(b_cells) == 6
           and all(m == "B" for m, _, _ in asked), (a_cells[0], len(asked)))
        ok("bench: a failed ensure exits 1, is not complete, and says why",
           code == 1 and "complete" not in data and data["failed_ensures"] == [
               {"model": "A", "reason": "ensure failed: manager: no such model"}],
           (code, data.get("complete")))
        def interrupt_b(p, st, c, n):
            if p["id"] == "B":
                raise KeyboardInterrupt
            return {"pass": True, "seconds": 1, "turns": 1, "reason": None}

        code, data, *_ = bench_run(run_cell=interrupt_b, run_ensure=lambda a: (
            (False, "manager: no such model") if a[-1] == "A" else (True, "")))
        ok("bench: an ensure failure survives a Ctrl-C after it",
           code == 130 and data is not None and "complete" not in data
           and data["failed_ensures"] == [{"model": "A",
                                           "reason": "ensure failed: manager: no such model"}],
           (code, data and sorted(data)))
        ok("bench: a run with no failed ensure is complete",
           bench_run()[1].get("complete") is True and "failed_ensures" not in bench_run()[1])

        code, data, asked, ensured, text = bench_run("S,A")
        s_cells = [c for c in data["cells"] if c["model"] == "S"]
        ok("bench: a plan na cell is written as is and never run",
           len(s_cells) == 6 and s_cells[0] == {"model": "S", "style": "default",
           "kind": "agent", "case": "c1", "na": "no tool calling"}
           and not any(m == "S" for m, _, _ in asked) and ensured == [["swap", "A"]], ensured)

        seen = []

        def peek(p, st, c, n):
            if os.path.exists(join("out.json")):
                with open(join("out.json")) as f:
                    seen.append(len(json.load(f)["cells"]))
            return {"pass": True, "seconds": 1, "turns": None, "reason": None}

        bench_run("A", run_cell=peek)
        ok("bench: the file on disk is valid JSON after every cell",
           seen[-5:] == [1, 2, 3, 4, 5], seen)

        def interrupt(p, st, c, n):
            if len(done) == 2:
                raise KeyboardInterrupt
            done.append(c["id"])
            return {"pass": True, "seconds": 1, "turns": 1, "reason": None}

        done = []
        code, data, asked, ensured, text = bench_run("A", run_cell=interrupt)
        # The in-flight node is stopped by `run_once`'s `finally`, not here: what run_bench
        # owns is that it returns 130 and asks for no further cell.
        ok("bench: an interrupt leaves a valid file of the finished cells and exits 130",
           code == 130 and data is not None and len(data["cells"]) == 2
           and len(asked) == 3, (code, data and len(data["cells"]), len(asked)))
        ok("bench: an interrupted file is not complete, and the report says so",
           data["planned"] == 6 and "complete" not in data
           and bench_report.report(data).splitlines()[0]
           == "interrupted run: 2 of 6 cells", data and data.get("planned"))

        code, data, *_ = bench_run("A", run_cell=lambda p, st, c, n: {
            "pass": False, "seconds": 2, "turns": 7, "reason": "timeout after 180 s"})
        ok("bench: a failed run carries its reason kind", data["cells"][0]["passes"] == 0
           and data["cells"][0]["runs"][0]["reason_kind"] == "timeout")

        # the probe: a pair whose request the endpoint refuses runs no cell; its reason says why
        refused = "agent failed: {\"error\": \"llm\", \"status\": 400, \"body\": \"ctx\"}"
        probed = []

        def probe_terse(p, st):
            probed.append((p["id"], st["name"]))
            return refused if st["name"] == "terse" else None

        code, data, asked, ensured, text = bench_run("A", probe=probe_terse)
        terse = [c for c in data["cells"] if c["style"] == "terse"]
        ok("probe: a refused pair runs no cell and names the reason",
           code == 0 and probed == [("A", "default"), ("A", "terse")]
           and len(terse) == 3 and all(c["na"] == "probe failed: " + refused for c in terse)
           and not any(m == "A" and st == "terse" for m, st, _ in asked)
           and all("passes" in c for c in data["cells"] if c["style"] == "default")
           and "probe A terse: FAILED" in text and "probe A default: ok" in text, text)
        harness = "harness: the scratch node did not start: serve exited 1"
        code, data, *_ = bench_run("A", probe=lambda p, st: harness if st["name"] == "terse"
                                   else None)
        ok("probe: a node that does not start is a harness fault, named as one",
           [c["na"] for c in data["cells"] if c["style"] == "terse"] == [harness] * 3
           and not any("probe failed" in (c.get("na") or "") for c in data["cells"]),
           [c.get("na") for c in data["cells"]])
        ok("probe: an agent error with spaces or none around the colon is still an answer",
           probe_verdict('agent failed: {"error":"turn_limit","turns":1}') is None
           and probe_verdict('agent failed: {"error":   "no_tool_call"}') is None
           and probe_verdict('agent failed: {"error": "unreachable", "url": "x"}')
           is not None)
        ok("probe: an agent error is an answer, so the pair runs",
           bench_run("A", probe=lambda p, st: None)[0] == 0
           and probe_verdict(None) is None
           and probe_verdict('agent failed: {"error": "turn_limit", "turns": 1}') is None
           and probe_verdict("timeout after 180 s") == "timeout after 180 s"
           and probe_verdict(refused) == refused)
        ok("probe: the endpoint error names its status",
           endpoint_error(refused) == "llm 400"
           and endpoint_error('agent failed: {"error": "unreachable", "url": "x"}')
           == "unreachable"
           and endpoint_error('agent failed: {"error": "turn_limit"}') is None
           and endpoint_error("timeout after 180 s") == "timeout"
           and endpoint_error(None) is None)

        # the endpoint streak: three runs in a row with one endpoint error skip the rest
        with open(join("cases4.json"), "w") as f:
            json.dump([{"id": f"e{i}", "request": "r"} for i in range(1, 6)], f)
        streak_runs = []

        def failing(p, st, c, n):
            streak_runs.append(c["id"])
            return {"pass": False, "seconds": 1, "turns": None, "reason": refused}

        code, data, asked, ensured, text = bench_run("A", run_cell=failing,
                                                     cases=join("cases4.json"),
                                                     **{"only-styles": "default"})
        cells = data["cells"]
        ok("streak: three runs in a row skip the rest of the guide's cells",
           streak_runs == ["e1", "e2", "e3"] and len(cells) == 5
           and [("na" in c) for c in cells] == [False, False, False, True, True]
           and cells[3]["na"] == "skipped after 3 runs in a row with the same endpoint error: "
           + refused[:160], (streak_runs, [c.get("na") for c in cells]))
        streak_runs.clear()
        seq = iter(["fail", "fail", "pass", "fail", "fail"])

        def mixed(p, st, c, n):
            streak_runs.append(c["id"])
            kind = next(seq)
            return {"pass": kind == "pass", "seconds": 1, "turns": 1,
                    "reason": None if kind == "pass" else refused}

        code, data, *_ = bench_run("A", run_cell=mixed, cases=join("cases4.json"),
                                   **{"only-styles": "default"})
        ok("streak: a pass ends the run, so two failures after it do not skip",
           streak_runs == ["e1", "e2", "e3", "e4", "e5"]
           and all("na" not in c for c in data["cells"]), streak_runs)
        streak_runs.clear()

        def other(p, st, c, n):
            streak_runs.append(c["id"])
            return {"pass": False, "seconds": 1, "turns": 32,
                    "reason": 'agent failed: {"error": "turn_limit", "turns": 32}'}

        code, data, *_ = bench_run("A", run_cell=other, cases=join("cases4.json"),
                                   **{"only-styles": "default"})
        ok("streak: an agent error that is no endpoint error never skips",
           len(streak_runs) == 5 and all("na" not in c for c in data["cells"]), streak_runs)

        # finding 2: a timeout is an endpoint error; three in a row skip the rest
        timeouts = []

        def slow(p, st, c, n):
            timeouts.append(c["id"])
            return {"pass": False, "seconds": 180, "turns": None,
                    "reason": "timeout after 180 s"}

        code, data, *_ = bench_run("A", run_cell=slow, cases=join("cases4.json"),
                                   **{"only-styles": "default"})
        ok("streak: consecutive timeouts are one repeated error and skip the rest",
           timeouts == ["e1", "e2", "e3"] and [c.get("na") is not None
                                              for c in data["cells"]]
           == [False, False, False, True, True], timeouts)
        # finding 2, mixed: a timeout then a refusal is two errors, not one streak
        mixed_seq = iter(["timeout after 180 s", refused, "timeout after 180 s",
                          "timeout after 9 s", "timeout after 7 s"])
        timeouts.clear()

        def mixed_errors(p, st, c, n):
            timeouts.append(c["id"])
            return {"pass": False, "seconds": 1, "turns": None, "reason": next(mixed_seq)}

        code, data, *_ = bench_run("A", run_cell=mixed_errors, cases=join("cases4.json"),
                                   **{"only-styles": "default"})
        ok("streak: a different error in between resets it; a changed timeout counts the same",
           timeouts == ["e1", "e2", "e3", "e4", "e5"] and all("na" not in c
                                                             for c in data["cells"]),
           timeouts)
        # finding 3: --runs 4, three identical 401s: no fourth request
        four_runs = []

        def unauthorised(p, st, c, n):
            four_runs.append(n)
            return {"pass": False, "seconds": 1, "turns": None,
                    "reason": 'agent failed: {"error": "llm", "status": 401, "body": "x"}'}

        code, data, *_ = bench_run("A", run_cell=unauthorised, cases=join("cases4.json"),
                                   runs="4", **{"only-styles": "default"})
        cell = data["cells"][0]
        ok("streak: --runs 4 with three identical errors makes no fourth request",
           four_runs == [1, 2, 3] and cell["cut_short"].startswith("skipped after 3 runs")
           and len(cell["runs"]) == 3 and cell["passes"] == 0, (four_runs, cell))

        dcases = {"cases": join("cases_d.json")}
        del armed[:]
        code, data, asked, ensured, text = bench_run("D", **dcases)
        dec = [c for c in data["cells"] if c["kind"] == "decide"]
        ok("bench: decide cells run their arm, dsp has no model",
           [(c["arm"], c["model"], c["correct"]) for c in dec] == [
               ("chat", "D", False), ("decide", "D", True), ("dsp", None, True)]
           and armed == [("chat", "D", "d1"), ("decide", "D", "d1"), ("dsp", None, "d1")]
           and sum(c["kind"] == "agent" for c in data["cells"]) == 2, (dec, armed))
        ok("bench: a decide cell's shape", dec[0] == {
            "model": "D", "arm": "chat", "kind": "decide", "case": "d1", "correct": False,
            "fields": {"mode": {"value": "x", "probability": None, "correct": False}},
            "seconds": 0.25, "reason": None}, dec[0])
        ok("bench: a decide cell is printed",
           "D chat d1: WRONG (0.2 s)" in text and "classifier dsp d1: right" in text, text)
        ok("bench: the ensure ids are the profile id, then decide.model",
           ensured == [["swap", "D"], ["swap", "D-decide"]], ensured)
        del armed[:]
        code, data, *_ = bench_run("D", run_ensure=lambda a: (
            (False, "boom") if a[-1] == "D-decide" else (True, "")), **dcases)
        dec = {c["arm"]: c for c in data["cells"] if c["kind"] == "decide"}
        ok("bench: a failed decide.model ensure marks only the decide arm",
           dec["decide"] == {"model": "D", "arm": "decide", "kind": "decide", "case": "d1",
                             "na": "ensure failed: boom"}
           and "na" not in dec["chat"] and "na" not in dec["dsp"]
           and [a for a, _, _ in armed] == ["chat", "dsp"]
           and all("passes" in c for c in data["cells"] if c["kind"] == "agent"), dec)
        code, data, asked, ensured, text = bench_run("D", kinds="agent", **dcases)
        ok("bench: --kinds agent has no decide cells",
           code == 0 and len(data["cells"]) == 2
           and all(c["kind"] == "agent" for c in data["cells"]) and ensured == [["swap", "D"]],
           ensured)
        ok("bench: one profile with a decide model needs --ensure-cmd",
           bench_run("D", **{"ensure-cmd": None}, **dcases)[0]
           == "this run loads 2 model ids (D, D-decide); it needs --ensure-cmd 'CMD {model}', "
           "or fewer ids (--only-models, --kinds agent)")
        del lists[:]
        ok("bench: two profiles need --ensure-cmd, and no endpoint is asked first",
           bench_run("A,B", **{"ensure-cmd": None})[0]
           == "this run loads 2 model ids (A, B); it needs --ensure-cmd 'CMD {model}', "
           "or fewer ids (--only-models, --kinds agent)" and lists == [], lists)
        ok("bench: one profile with --kinds agent needs no ensure command",
           bench_run("D", kinds="agent", **{"ensure-cmd": None}, **dcases)[0] == 0)
        ok("bench: a run of decision cases records their fields",
           bench_run("D", **dcases)[1]["case_fields"] == {"d1": {"mode": mode}})

        def cases_file(name, cases):
            with open(join(name), "w") as f:
                json.dump(cases, f)
            return {"cases": join(name)}

        bad_d = cases_file("bad_d.json", [{"id": "c1", "request": "r"}, d1,
                                          dict(d1, id="d9", expect={})])
        del armed[:]
        code, data, asked, *_ = bench_run("D", **bad_d)
        ok("bench: a malformed decision case stops the run before it starts",
           code == "decision case d9: expect must be a non-empty object" and data is None
           and asked == [] and armed == [], code)
        ok("bench: --kinds agent does not read the decision cases",
           bench_run("D", kinds="agent", **bad_d)[0] == 0)
        wide = cases_file("wide_d.json", [dict(d1, fields={"mode": dict(
            mode, choices=[f"c{i}" for i in range(25)] + ["x", "unknown"])})])
        ok("bench: a field the model's protocol cannot ask is refused by name",
           bench_run("SO", **wide)[0] == "model SO, case d1: field mode: systemone takes "
           "at most 26 choices, not 27", bench_run("SO", **wide)[0])
        ok("bench: the same field on the decision protocol runs",
           bench_run("D", **wide)[0] == 0)
        ok("bench: an unknown case kind names the case",
           bench_run("A", **cases_file("kind.json", [{"id": "v1", "kind": "voice"}]))[0]
           == "case v1: unknown kind 'voice'")
        for name, body in (("...md", "## Rules\n## Operations\n### a\n"),):
            with open(join("styles", name), "w") as f:
                f.write(body)
        ok("bench: a style named .. is refused before any run",
           "cannot name a directory" in str(bench_run(**{"styles": join("styles")})[0]),
           bench_run(**{"styles": join("styles")})[0])
        os.remove(join("styles", "...md"))
        with open(join("dotdot.json"), "w") as f:
            json.dump([{"id": "..", "url": url}], f)
        ok("bench: a profile id of .. is refused before any run",
           "cannot name a directory" in str(bench_run(models=join("dotdot.json"))[0]))
        ok("bench: a run dir outside the scratch tree is refused, never removed",
           os.path.isdir(d) and "outside the scratch tree" in str(
               _refused(lambda: bench.inside(join("work"), join("work", "..", "x")))))
        # finding 2: a probe and a scored run can never share a directory
        w = join("work")
        probe_of_default = probe_dir_of(w, {"id": "probe"}, {"name": "default"})
        run_of_probe = run_dir_of(w, "c1", 1, {"id": "probe"}, {"name": "default"})
        probe_clash = probe_dir_of(w, {"id": "default"}, {"name": "c1-1"})
        run_clash = run_dir_of(w, "c1", 1, {"id": "default"}, {"name": "c1-1"})
        ok("bench: a probe of model default guide c1-1 is not the run dir of model probe",
           probe_clash != run_of_probe and run_clash != probe_of_default
           and probe_clash != run_clash, (probe_clash, run_of_probe))
        ok("bench: a probe is never inside a run dir, nor a run inside a probe",
           not probe_clash.startswith(os.path.join(w, "runs") + os.sep)
           and not run_clash.startswith(os.path.join(w, "probes") + os.sep))
        ok("bench: ids that sanitise alike (org/model, org_model) keep apart",
           run_dir_of(w, "c1", 1, {"id": "org/model"}, {"name": "d"})
           != run_dir_of(w, "c1", 1, {"id": "org_model"}, {"name": "d"})
           and probe_dir_of(w, {"id": "org/model"}, {"name": "d"})
           != probe_dir_of(w, {"id": "org_model"}, {"name": "d"}))
        ok("bench: a case id with a separator stays one directory under its run",
           os.path.relpath(run_dir_of(w, "../c1", 1, {"id": "m"}, {"name": "d"}), w)
           .split(os.sep)[:1] == ["runs"] and len(os.path.relpath(
               run_dir_of(w, "../c1", 1, {"id": "m"}, {"name": "d"}), w).split(os.sep)) == 4)
        # finding 2: probes symlinked onto runs: the probe cleanup must delete nothing
        sym = join("symwork")
        os.makedirs(os.path.join(sym, "runs", "A", "terse"))
        with open(os.path.join(sym, "runs", "A", "terse", "transcript.json"), "w") as f:
            f.write("scored")
        os.symlink(os.path.join(sym, "runs"), os.path.join(sym, "probes"))
        refused = _refused(lambda: probe_dir_of(sym, {"id": "A"}, {"name": "terse"}))
        ok("bench: probes symlinked onto runs: a probe dir is refused",
           refused is not None and "another scratch root" in str(refused), refused)
        ok("bench: probes symlinked onto runs: a run dir is refused too",
           _refused(lambda: run_dir_of(sym, "c1", 1, {"id": "A"}, {"name": "terse"}))
           is not None)
        cases_sym = [{"id": "c1", "request": "r", "sources": []}]
        with contextlib.redirect_stdout(io.StringIO()):
            probe_err = _refused(lambda: probe_pair(join("zeta-missing"), sym, join("fx"),
                                                    cases_sym[0], {"id": "A", "url": "u",
                                                                   "key_env": "K",
                                                                   "llm": {}, "decide": None,
                                                                   "skip": {}},
                                                    {"name": "terse"}, 5))
        ok("bench: probe cleanup with probes symlinked onto runs deletes nothing",
           probe_err is not None and os.path.exists(
               os.path.join(sym, "runs", "A", "terse", "transcript.json")),
           probe_err)
        outside = join("elsewhere")
        os.makedirs(outside)
        ext = join("extwork")
        os.makedirs(os.path.join(ext, "runs"))
        os.symlink(outside, os.path.join(ext, "probes"))
        out_err = _refused(lambda: probe_dir_of(ext, {"id": "A"}, {"name": "t"}))
        ok("bench: a probes root symlinked outside the tree is refused by inside()",
           out_err is not None and "outside the scratch tree" in str(out_err), out_err)
        ok("bench: an ordinary probe dir is accepted",
           _refused(lambda: probe_dir_of(join("plainwork"), {"id": "A"}, {"name": "t"})) is None)
        ok("bench: a run dir inside the scratch tree is used",
           bench.inside(join("work"), join("work", "m", "default")) == join("work", "m", "default"))
        ok("bench: a missing results directory is found before anything runs",
           "does not exist" in str(bench_run(out=join("nodir", "o.json"))[0]))
        out, saves = {"cells": []}, []
        block = {"model": prof(), "kind": "decide", "arm": "chat", "ensure": "m", "cells": [
            {"arm": "chat", "case": "d1"}, {"arm": "chat", "case": "d2", "na": "its own"}]}
        del armed[:]
        with contextlib.redirect_stdout(io.StringIO()):
            run_decide_block(block, {"d1": {"id": "d1"}, "d2": {"id": "d2"}}, out,
                             lambda: saves.append(len(out["cells"])), fake_arm)
        ok("bench: run_decide_block runs a cell, keeps a na cell's reason, saves after each",
           [c.get("na") for c in out["cells"]] == [None, "its own"]
           and out["cells"][0]["correct"] is False and armed == [("chat", "m", "d1")]
           and saves == [1, 2], (out, saves))

        # the tracked decision cases: one dsp cell each, scored without a request
        try:
            tracked = load_cases(DECIDE_CASES)
        except bench.BenchError as e:
            tracked = []
            ok("tracked decision cases load", False, e)

        def refuse(*a, **k):
            raise AssertionError("the dsp arm made a request")

        dsp = [b for b in bench.plan([], [], tracked, 1, {"decide"}) if b["arm"] == "dsp"]
        out = {"cells": []}
        with contextlib.redirect_stdout(io.StringIO()):
            for b in dsp:
                run_decide_block(b, {c["id"]: c for c in tracked}, out,
                                 run_arm=lambda a, p, c: bench_decide.run_arm(
                                     a, p, c, post=refuse))
        right = sum(c["dsp"] == c["expect"] for c in tracked)
        ok("tracked cases: one dsp cell each, model None, scored as recorded",
           len(tracked) >= 1 and [c["case"] for c in out["cells"]]
           == [c["id"] for c in tracked]
           and all(c["model"] is None and c["arm"] == "dsp" and c["reason"] is None
                   for c in out["cells"])
           and sum(c["correct"] for c in out["cells"]) == right, out["cells"][:2])
        problems = bench_gen.check_cases(tracked)
        ok("tracked cases are well formed", not problems, problems)

        with open(join("one.json"), "w") as f:
            json.dump([{"id": "a1", "request": "r"}], f)
        with open(join("two.json"), "w") as f:
            json.dump([{"id": "d9", "kind": "decide"}, {"id": "a1", "kind": "decide"}], f)
        with open(join("three.json"), "w") as f:
            json.dump([{"id": "d9", "kind": "decide"}], f)
        ok("load_cases: files joined in order",
           [c["id"] for c in load_cases([join("one.json"), join("three.json")])]
           == ["a1", "d9"])
        try:
            load_cases([join("one.json"), join("two.json")])
            ok("load_cases: a duplicate id is an error", False)
        except bench.BenchError as e:
            ok("load_cases: a duplicate id is an error", "duplicate case id a1" in str(e), e)
        for bad_file, body in (("bad1.json", "{"), ("bad2.json", '{"id": "x"}'),
                               ("bad3.json", '[{"request": "r"}]')):
            with open(join(bad_file), "w") as f:
                f.write(body)
            try:
                load_cases(join(bad_file))
                ok(f"load_cases: {bad_file} is an error", False)
            except bench.BenchError as e:
                ok(f"load_cases: {bad_file} is an error", bad_file in str(e), e)
        ok("parse_args: --cases given twice is a list",
           parse_args(["--cases", "a", "--cases", "b"])["cases"] == ["a", "b"])

        with open(join("bench.json"), "w") as f:
            json.dump({"format": "bench", "seconds": 1, "styles": [], "cells": [
                {"model": "M", "arm": "chat", "kind": "decide", "case": "d1",
                 "correct": True, "fields": {}, "seconds": 0.5, "reason": None},
                {"model": None, "arm": "dsp", "kind": "decide", "case": "d1",
                 "correct": False, "fields": {}, "seconds": 0.0, "reason": None}]}, f)
        shown, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(shown), contextlib.redirect_stderr(err):
            code_ok = main(["--report", join("bench.json")])
            code_bad = main(["--report", join("one.json")])
            code_gone = main(["--report", join("nofile.json")])
        ok("--report prints the tables", code_ok == 0
           and "== Decision cases ==" in shown.getvalue()
           and "the classifier's first step does not name the mode on 1 of 1 cases" in shown.getvalue(), shown.getvalue())
        ok("--report: not a bench file or no file exits 2 with the reason",
           code_bad == 2 and code_gone == 2
           and "agent-check: not a bench results file" in err.getvalue()
           and "agent-check: " + join("nofile.json") in err.getvalue(), err.getvalue())

        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            codes = [main(["--from-capture", join("x.sigmf-meta"), "--mode", "m",
                           "--cases", path, "--zeta", "/z"])
                     for path in (DEFAULT_CASES, DECIDE_CASES,
                                  os.path.join(REPO, "scripts", ".", "agent-check",
                                               "decide-cases.json"))]
        ok("--from-capture refuses the tracked case files", codes == [2, 2, 2]
           and err.getvalue().count("untracked file") == 3, (codes, err.getvalue()))
        try:
            tracked_modes(join("two.json"))
            ok("tracked_modes: a malformed file is an error", False)
        except bench.BenchError as e:
            ok("tracked_modes: a malformed file is an error",
               "two.json" in str(e) and "not a decide case" in str(e), e)
        try:
            ok("tracked_modes: the tracked file's choices",
               tracked_modes() == sorted({c["expect"]["mode"] for c in tracked}))
        except bench.BenchError as e:
            ok("tracked_modes: the tracked file's choices", False, str(e)[:200])

        saved_make = bench_gen.make_cases
        bench_gen.make_cases = lambda *a, **k: [tracked[0], tracked[0]] if tracked else []
        env = dict(os.environ)
        try:
            with contextlib.redirect_stdout(io.StringIO()):
                make_decide_cases({"make-decide-cases": d, "zeta": "/z", "work": d,
                                   "out": join("made.json")})
            ok("--make-decide-cases refuses a set check_cases faults", False)
        except bench.BenchError as e:
            ok("--make-decide-cases refuses a set check_cases faults",
               "a duplicate id" in str(e) and not os.path.exists(join("made.json")), e)
        finally:
            bench_gen.make_cases = saved_make
            os.environ.clear()
            os.environ.update(env)

        ok("bench: an unknown style filter names it",
           "unknown style: nope" in str(bench_run(**{"only-styles": "nope"})[0]))
        ok("bench: an unknown case filter names it", "unknown case: zz" in str(
            bench_run(only="zz")[0]))
        ok("bench: only narrows the cases", len(bench_run(only="c2")[1]["cells"]) == 4)
        ok("bench: only-styles narrows the styles",
           {c["style"] for c in bench_run(**{"only-styles": "terse"})[1]["cells"]} == {"terse"})
        text = bench_run("S")[4]
        ok("bench: no cell to run is no swap note",
           "the endpoint's model is about to change" not in text, text)
        with open(join("models_k.json"), "w") as f:
            json.dump([{"id": "A", "url": url, "key_env": "K"}], f)
        os.environ.pop("K", None)
        text = bench_run("A", models=join("models_k.json"))[4]
        ok("bench: an unset key_env is warned about at the start",
           "agent-check: warning: K is not set, so A will be asked without a key" in text
           and text.index("warning: K is not set") < text.index("A default c1"), text)
        os.environ["K"] = "a-key"
        try:
            text = bench_run("A", models=join("models_k.json"))[4]
        finally:
            os.environ.pop("K")
        ok("bench: a set key_env is no warning", "K is not set" not in text, text)
        ok("warn_keys: the default key variable unset is silent (a local endpoint)",
           _printed(lambda: warn_keys([dict(prof(), key_env="ZETA_LLM_KEY",
                                            key_explicit=False)], env={})) == "")
        ok("warn_keys: an explicit ZETA_LLM_KEY unset is warned about", (
            "warning: ZETA_LLM_KEY is not set" in _printed(lambda: warn_keys(
                [dict(prof(), key_env="ZETA_LLM_KEY", key_explicit=True)], env={}))))
        ok("warn_keys: a set key variable is not", _printed(lambda: warn_keys(
            [dict(prof(), key_env="K")], env={"K": "k"})) == "")
        ok("warn_keys: an unset named variable is warned about once, with each model",
           _printed(lambda: warn_keys([dict(prof(), id="a", key_env="K", key_explicit=True),
                                       dict(prof(), id="b", key_env="K", key_explicit=True)],
                                      env={}))
           == "agent-check: warning: K is not set, so a, b will be asked without a key\n")

        made = []
        saved_aprs = globals()["ensure_aprs"]
        globals()["ensure_aprs"] = made.append
        try:
            for kinds in ("decide", "agent"):
                with contextlib.redirect_stdout(io.StringIO()), \
                        contextlib.redirect_stderr(io.StringIO()):
                    try:
                        run_bench({"zeta": "/z", "out": join("out.json"), "work": d,
                                   "fixtures": d, "runs": "1", "kinds": kinds,
                                   "models": join("models.json"), "only-models": "D",
                                   "ensure-cmd": "swap {model}", "cases": join("cases_d.json"),
                                   "only": "d1"},
                                  run_ensure=lambda a: (True, ""), get=listed, run_arm=fake_arm)
                    except bench.BenchError as e:
                        made.append(str(e))
        finally:
            globals()["ensure_aprs"] = saved_aprs
        ok("bench: a run with no agent cell to run makes no APRS fixture", made == [], made)

    # a run without --models keeps today's file shape
    saved = {k: globals()[k] for k in ("run_once", "ensure_aprs")}
    env = dict(os.environ)
    os.environ["ZETA_LLM_URL"], os.environ["ZETA_LLM_MODEL"] = "http://llm-host:8080", "m"
    try:
        with tempfile.TemporaryDirectory() as d:
            globals()["run_once"] = lambda *a, **k: {
                "run": a[6], "pass": True, "reason": None, "seconds": 1.0}
            globals()["ensure_aprs"] = lambda fx: None
            with open(os.path.join(d, "cases.json"), "w") as f:
                json.dump([{"id": "c1", "request": "r"}], f)
            with open(os.path.join(d, "decide.json"), "w") as f:
                json.dump([{"id": "d1", "kind": "decide", "state": "s"}], f)
            with contextlib.redirect_stdout(io.StringIO()):
                run_all({"zeta": "/z", "out": os.path.join(d, "o.json"), "work": d,
                         "cases": [os.path.join(d, "cases.json"),
                                   os.path.join(d, "decide.json")], "runs": "1"})
            with open(os.path.join(d, "o.json")) as f:
                single = json.load(f)
    finally:
        globals().update(saved)
        os.environ.clear()
        os.environ.update(env)
    ok("single model run: today's file keys", set(single) == {
        "zeta", "model", "started", "runs", "max_turns", "timeout_s", "cases", "seconds"},
       sorted(single))
    ok("single model run: decision cases are left out", list(single["cases"]) == ["c1"],
       list(single["cases"]))
    ok("the default cases are both tracked files", parse_args([]).get("cases") is None
       and DEFAULT_CASE_FILES == [DEFAULT_CASES, DECIDE_CASES])
    bench_file = {"format": "bench", "cells": []}
    code, lines = compare_data(bench_file, bench_file)
    ok("compare refuses bench results files",
       code == 1 and "bench results" in "\n".join(lines), lines)
    return fails + endpoint_self_test() + real_path_self_test() + guard_self_test()


def guard_self_test():
    """The loopback guard refuses a GET and a decision POST to another host, loudly
    (OffLoopback, not a cell's reason), and records each; and a loopback request never
    goes to a proxy named in the environment. Returns the failures."""
    import threading
    from http.server import BaseHTTPRequestHandler, HTTPServer
    fails = 0

    def ok(name, cond, shown=""):
        nonlocal fails
        fails += not cond
        print(f"{'ok  ' if cond else 'FAIL'} {name}{'' if cond or not shown else ': ' + str(shown)}")

    hits = {"proxy": [], "endpoint": []}

    def recording(kind):
        class H(BaseHTTPRequestHandler):
            def do_GET(self):
                hits[kind].append(self.path)
                body = json.dumps({"data": [{"id": "A"}]}).encode()
                self.send_response(200)
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *a):
                pass
        srv = HTTPServer(("127.0.0.1", 0), H)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        return srv, f"http://127.0.0.1:{srv.server_address[1]}"

    proxy, proxy_url = recording("proxy")
    endpoint, endpoint_url = recording("endpoint")
    # no no_proxy: a loopback host named there is bypassed without any help from the bench
    env = {k: os.environ.get(k) for k in ("http_proxy", "HTTP_PROXY", "no_proxy", "NO_PROXY")}
    try:
        os.environ.pop("no_proxy", None)
        os.environ.pop("NO_PROXY", None)
        os.environ["http_proxy"] = os.environ["HTTP_PROXY"] = proxy_url
        with bench.loopback_only() as tries:
            status, _ = bench.http_get(endpoint_url + "/v1/models", "k")
            ok("guard: a loopback request under a proxy variable reaches the endpoint",
               status == 200 and hits["endpoint"] == ["/v1/models"], hits)
            ok("guard: a loopback request under a proxy variable never reaches the proxy",
               hits["proxy"] == [], hits["proxy"])
        status, _ = bench.http_get(endpoint_url + "/v1/models", "k")
        ok("a loopback request outside self-test mode is direct too",
           hits["proxy"] == [] and status == 200, hits["proxy"])
    finally:
        for k, v in env.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
        proxy.shutdown()
        proxy.server_close()
        endpoint.shutdown()
        endpoint.server_close()

    with bench.loopback_only() as tries:
        try:
            bench.http_get("http://llm-host:8080/v1/models", "k")
            ok("guard: a GET to another host is refused", False)
        except bench.OffLoopback:
            ok("guard: a GET to another host is refused", True)
        try:
            bench_decide.post_json("http://llm-host:8080/v1/decision", {}, "k")
            ok("guard: a decision POST to another host is refused", False)
        except bench.OffLoopback:
            ok("guard: a decision POST to another host is refused", True)
        ok("guard: both attempts are recorded", tries == [
            "http://llm-host:8080/v1/models", "http://llm-host:8080/v1/decision"], tries)
    return fails


def real_path_self_test():
    """The real-run path (`bench_runners`, `probe_pair`, the APRS build) with only
    `run_once`, `ensure_aprs` and the request `ask` mocked. The scratch node is a stub
    `zeta` script: it answers `job list` and stays up on `serve`, so `Node` runs for real
    without a model. Returns the failures."""
    import contextlib
    import io
    import stat

    fails = 0

    def ok(name, cond, shown=""):
        nonlocal fails
        fails += not cond
        print(f"{'ok  ' if cond else 'FAIL'} {name}{'' if cond or not shown else ': ' + str(shown)}")

    import threading
    from http.server import BaseHTTPRequestHandler, HTTPServer

    class Endpoint(BaseHTTPRequestHandler):  # a loopback stand-in: only the model list
        def do_GET(self):
            body = json.dumps({"data": [{"id": "A"}]}).encode()
            self.send_response(200 if self.path == "/v1/models" else 404)
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            self.rfile.read(int(self.headers.get("Content-Length") or 0))
            self.send_response(404)
            self.end_headers()

        def log_message(self, *a):
            pass

    server = HTTPServer(("127.0.0.1", 0), Endpoint)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    endpoint = f"http://127.0.0.1:{server.server_address[1]}"
    saved = {k: globals()[k] for k in ("run_once", "ensure_aprs", "ask")}
    with tempfile.TemporaryDirectory() as d:
        join = lambda *p: os.path.join(d, *p)  # noqa: E731
        stub = join("zeta")
        with open(stub, "w") as f:
            f.write("#!/usr/bin/env python3\n"
                    "import sys, time\n"
                    "if 'serve' in sys.argv:\n"
                    "    time.sleep(600)\n"
                    "print('{\"result\": \"jobs\", \"value\": []}')\n")
        os.chmod(stub, os.stat(stub).st_mode | stat.S_IEXEC)
        with open(join("cases.json"), "w") as f:
            json.dump([{"id": "c1", "request": "r", "sources": ["remote"]}], f)
        with open(join("models.json"), "w") as f:
            json.dump([{"id": "A", "url": endpoint}], f)
        with open(join("cases_d.json"), "w") as f:
            json.dump([{"id": "c1", "request": "r", "sources": ["remote"]},
                        {"id": "d1", "kind": "decide",
                        "state": "s", "fields": {"mode": {"type": "enum", "choices": ["x"],
                                                          "description": "q"}},
                        "expect": {"mode": "x"}}], f)
        os.makedirs(join("styles"))
        with open(join("styles", "terse.md"), "w") as f:
            f.write("## Rules\n## Operations\n### a\n")
        calls = {"aprs": [], "run": [], "ask": []}
        globals()["ensure_aprs"] = lambda fx: calls["aprs"].append(fx)
        globals()["run_once"] = lambda zeta, case, work, fx, timeout, max_turns, n, p, st: (
            calls["run"].append((p["id"], st["name"])) or
            {"pass": True, "seconds": 1, "turns": 2, "reason": None, "run": n})
        answer = {"value": (None, None, 0)}
        globals()["ask"] = lambda *a, **k: (calls["ask"].append(a[1]["request"]) or answer["value"])

        def run(kinds=None, cases="cases.json"):
            args = {"zeta": stub, "out": join("out.json"), "cases": join(cases), "work": d,
                    "fixtures": join("fx"), "runs": "1", "models": join("models.json"),
                    "styles": join("styles"), "ensure-cmd": "true {model}",
                    "only-models": "A"}
            if kinds:
                args["kinds"] = kinds
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                return main(["--zeta", stub, "--out", join("out.json")] + sum(
                    ([f"--{k}", v] for k, v in args.items() if k not in ("zeta", "out")), []))

        try:
            calls.update(aprs=[], run=[], ask=[])
            code = run(kinds="agent")
            ok("real path: an agent cell builds the APRS fixture, once", code == 0
               and calls["aprs"] == [join("fx")]
               and len(calls["aprs"]) == 1, (code, calls["aprs"]))
            ok("real path: the probe asks once per style, then each cell runs",
               calls["ask"] == [PROBE_REQUEST] * 2
               and calls["run"] == [("A", "default"), ("A", "terse")], calls)
            with open(join("out.json")) as f:
                data = json.load(f)
            ok("real path: a complete file of the agent cells", data.get("complete") is True
               and [c["style"] for c in data["cells"]] == ["default", "terse"], sorted(data))

            calls.update(aprs=[], run=[], ask=[])
            code = run(kinds="decide", cases="cases_d.json")
            ok("real path: a decide-only run builds no APRS fixture and runs no agent cell",
               calls["aprs"] == [] and calls["run"] == [], calls)

            # bench_runners: a refused probe names the endpoint, a missing stub is a harness fault
            args = {"zeta": stub, "work": d, "fixtures": join("fx"), "timeout": "5"}
            cases = load_cases(join("cases.json"))
            run_cell, probe, prepare = bench_runners(args, cases)
            prof = {"id": "A", "url": endpoint, "key_env": "K",
                    "llm": {"thinking": False, "max_tokens": None}, "decide": None,
                    "skip": {}}
            style = {"name": "terse", "path": join("styles", "terse.md")}
            answer["value"] = (None, 'agent failed: {"error": "llm", "status": 400}', 1)
            calls["ask"] = []
            ok("real path: a refused probe is the endpoint's, named",
               probe(prof, style) == 'agent failed: {"error": "llm", "status": 400}'
               and calls["ask"] == [PROBE_REQUEST], probe(prof, style))
            answer["value"] = (None, None, 0)
            ok("real path: an accepted probe passes", probe(prof, style) is None)
            ok("real path: the probe's scratch node sits under the work dir",
               os.path.isdir(probe_dir_of(join(), {"id": "A"}, {"name": "terse"})))
            ok("real path: the runner and the prepare hook are the harness's",
               callable(run_cell) and callable(prepare))
            prepare()
            ok("real path: prepare builds the fixture", calls["aprs"][-1] == join("fx"))
            bad = bench_runners({"zeta": join("no-such-zeta"), "work": d, "fixtures": join("fx")},
                                cases)[1]
            why = bad(prof, style)
            ok("real path: a node that does not start is a harness fault",
               why is not None and why.startswith("harness: the scratch node did not start"),
               why)
        finally:
            globals().update(saved)
            server.shutdown()
            server.server_close()
    return fails


def endpoint_self_test():
    """The tracked example profiles, `--list-models` and the flags that need `--models`,
    against a fake endpoint on 127.0.0.1; returns the failures."""
    import contextlib
    import io
    import threading
    from http.server import BaseHTTPRequestHandler, HTTPServer

    fails = 0

    def ok(name, cond, shown=""):
        nonlocal fails
        fails += not cond
        print(f"{'ok  ' if cond else 'FAIL'} {name}{'' if cond or not shown else ': ' + str(shown)}")

    posted = []
    answers = {
        "/v1/decision": {"results": [{"fields": {"mode": {"value": "unknown",
                                                          "probability": 0.6}}}]},
        "/v1/systemone": {"answers": {"mode": {"type": "choice", "choice": "unknown",
                                               "probabilities": {"unknown": 0.6},
                                               "confidence": 0.6}}},
        "/v1/chat/completions": {"choices": [{"message": {"content": '{"mode": "unknown"}'}}]},
    }

    class Endpoint(BaseHTTPRequestHandler):
        def reply(self, status, body):
            raw = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(raw)

        def do_GET(self):
            if self.path == "/v1/models":
                self.reply(200, {"data": [{"id": "example-12b"}, {"id": "other-4b"}]})
            else:
                self.reply(404, {"error": "no route"})

        def do_POST(self):
            self.rfile.read(int(self.headers.get("Content-Length") or 0))
            posted.append(self.path)
            self.reply(*((200, answers[self.path]) if self.path in answers
                         else (404, {"error": "no route"})))

        def log_message(self, *a):
            pass

    server = HTTPServer(("127.0.0.1", 0), Endpoint)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_address[1]}"
    env = dict(os.environ)
    try:
        with tempfile.TemporaryDirectory() as d:
            with open(os.path.join(REPO, "scripts", "agent-check", "models.example.json")) as f:
                example = json.load(f)
            for p in example:
                p["url"] = url
            models = os.path.join(d, "models.json")
            with open(models, "w") as f:
                json.dump(example, f)
            tracked = load_cases(DECIDE_CASES)
            out = os.path.join(d, "bench.json")
            args = {"zeta": "/z", "out": out, "runs": "1", "models": models, "work": d,
                    "ensure-cmd": "true {model}", "only": f"decode-aprs,{tracked[0]['id']}"}
            shown = io.StringIO()
            with contextlib.redirect_stdout(shown), contextlib.redirect_stderr(shown):
                code = run_bench(args, run_cell=lambda *a: {
                    "pass": True, "seconds": 1, "turns": 2, "reason": None},
                    run_ensure=lambda argv: (True, ""))
            with open(out) as f:
                data = json.load(f)
            dec = [c for c in data["cells"] if c["kind"] == "decide" and "na" not in c]
            text = bench_report.report(data)
            ok("the tracked example profiles run against an endpoint without an error",
               code == 0 and len(dec) == 6 and all(c["reason"] is None for c in dec)
               and "errors:" not in text and "/v1/systemone" in posted
               and set(posted) <= set(answers),
               (code, [c["reason"] for c in dec], sorted(set(posted))))
            ok("the report opens with the example's models",
               text.splitlines()[:3] == [
                   "model example-12b: thinking off, max_tokens default, decide: none",
                   "model example-30b: thinking on, max_tokens 8192, decide: decision "
                   "(example-30b-decide)",
                   "model example-7b: thinking off, max_tokens default, decide: systemone "
                   "(example-7b)"], text.splitlines()[:4])

            os.environ["ZETA_LLM_URL"] = url
            os.environ.pop("ZETA_LLM_MODEL", None)
            shown, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(shown), contextlib.redirect_stderr(err):
                code = main(["--list-models"])
            ok("--list-models needs only ZETA_LLM_URL", code == 0 and shown.getvalue()
               == f"{url}   example-12b\n{url}   other-4b\n", (code, shown.getvalue(),
                                                             err.getvalue()))
            os.environ["ZETA_LLM_MODEL"] = "other-4b"
            shown = io.StringIO()
            with contextlib.redirect_stdout(shown):
                main(["--list-models"])
            ok("--list-models marks ZETA_LLM_MODEL", f"{url} * other-4b" in shown.getvalue(),
               shown.getvalue())
            for flag in ("--only-models",):
                err = io.StringIO()
                with contextlib.redirect_stderr(err):
                    code = main([flag, "x", "--zeta", "/z", "--out", out])
                ok(f"{flag} without --models is refused", code == 2 and err.getvalue()
                   == f"agent-check: {flag} needs --models FILE\n", err.getvalue())
    finally:
        os.environ.clear()
        os.environ.update(env)
        server.shutdown()
        server.server_close()
    return fails


VALUE_FLAGS = {"--zeta", "--runs", "--out", "--only", "--work", "--fixtures",
               "--timeout", "--max-turns", "--models", "--styles", "--ensure-cmd", "--kinds",
               "--only-models", "--only-styles", "--make-profiles", "--report",
               "--make-decide-cases", "--from-capture", "--mode"}
OTHER_FLAGS = {"--compare", "--self-test", "--list-models", "--cases"}


def parse_args(argv):
    args, i = {}, 0
    flags = VALUE_FLAGS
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
        elif a == "--cases" and i + 1 < len(argv):
            args.setdefault("cases", []).append(argv[i + 1])
            i += 2
        elif a in flags and i + 1 < len(argv):
            args[a[2:]] = argv[i + 1]
            i += 2
        else:
            sys.exit(f"agent-check: unknown argument {a!r}; see the docstring")
    return args



def print_report(path):
    try:
        with open(path) as f:
            results = json.load(f)
    except (OSError, ValueError) as e:
        raise bench.BenchError(f"{path}: {e}")
    print(bench_report.report(results))
    return 0


def start_gen_node(zeta, run_dir, meta):
    """A scratch node playing the capture `meta` as its one file source, with no
    operator files; the generator's `start_node`."""
    return Node(zeta, run_dir, [(bench_gen.SOURCE, meta)], "", operator_files=False)


def gen_setup(args, need):
    """(zeta, work) for a generator command. The model variables are dropped from this
    process's environment: the scratch nodes need no model, and must contact none."""
    missing = [f"--{n}" for n in need if n not in args]
    if missing:
        raise bench.BenchError(f"{' and '.join(missing)} required")
    for var in ("ZETA_LLM_URL", "ZETA_LLM_MODEL", "ZETA_LLM_KEY"):
        os.environ.pop(var, None)
    return (os.path.abspath(args["zeta"]),
            os.path.join(os.path.abspath(args.get("work") or DEFAULT_WORK), "gen"))


def make_decide_cases(args):
    zeta, work = gen_setup(args, ("zeta", "out"))
    cases = bench_gen.make_cases(zeta, args["make-decide-cases"], work, start_gen_node)
    if not cases:
        raise bench.BenchError("no capture gave a measurement; nothing written")
    problems = bench_gen.check_cases(cases)
    if problems:
        raise bench.BenchError("the cases are not well formed; nothing written: "
                               + "; ".join(problems))
    with open(args["out"], "w") as f:
        json.dump(cases, f, indent=1)
        f.write("\n")
    print(bench_gen.summary(cases))
    return 0


def tracked_modes(path=DECIDE_CASES):
    """The mode choices of the tracked decision cases (without `unknown`); a file
    `check_cases` faults is a BenchError."""
    cases = load_cases(path)
    problems = bench_gen.check_cases(cases)
    if problems:
        raise bench.BenchError(f"{path}: " + "; ".join(problems))
    return sorted({m for c in cases for m in c["fields"]["mode"]["choices"]} - {"unknown"})


def from_capture(args):
    cases_arg = args.get("cases") or []
    if len(cases_arg) != 1:
        raise bench.BenchError("--from-capture appends to one --cases FILE")
    path, mode = cases_arg[0], args.get("mode")
    if mode is not None:  # checked before the work dir, or any path, is built from it
        bench.scratch_name("--mode", mode)
    tracked = {os.path.realpath(p) for p in DEFAULT_CASE_FILES}
    if os.path.realpath(path) in tracked:
        raise bench.BenchError(f"{path} is a tracked case file; a real capture's case "
                               "carries observed frequencies and goes in an untracked file")
    zeta, work = gen_setup(args, ("zeta", "mode"))
    cases = load_cases(path) if os.path.exists(path) else []
    modes = sorted(set(tracked_modes()) | {mode})
    case = bench_gen.case_from_capture(zeta, args["from-capture"], mode, modes, work,
                                       start_gen_node)
    if any(c["id"] == case["id"] for c in cases):
        raise bench.BenchError(f"{path} already has {case['id']}")
    save_results(path, cases + [case])
    print(f"{case['id']}: {mode}, the classifier answered {case['dsp']['mode']}; "
          f"appended to {path}")
    return 0


def run(args):
    if "report" in args:
        return print_report(args["report"])
    if "make-decide-cases" in args:
        return make_decide_cases(args)
    if "from-capture" in args:
        return from_capture(args)
    if "mode" in args:
        raise bench.BenchError("--mode goes with --from-capture META")
    if "make-profiles" in args:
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
        if "models" in args:
            profiles = bench.load_profiles(args["models"])
        elif os.environ.get("ZETA_LLM_URL"):
            # ZETA_LLM_URL alone: listing needs no model id; ZETA_LLM_MODEL, if set, is marked
            profiles = [{"id": os.environ.get("ZETA_LLM_MODEL"),
                         "url": os.environ["ZETA_LLM_URL"], "key_env": "ZETA_LLM_KEY",
                         "decide": None}]
        else:
            raise bench.BenchError("ZETA_LLM_URL is not set")
        print("\n".join(bench.listing(profiles)))
        return 0
    kinds = set(args["kinds"].split(",")) if "kinds" in args else KINDS
    if kinds - KINDS:
        raise bench.BenchError(f"unknown kind: {', '.join(sorted(kinds - KINDS))}")
    if any(k in args for k in ("models", "styles", "ensure-cmd", "kinds", "only-models",
                               "only-styles")):
        return run_bench(args)
    if "zeta" not in args or "out" not in args:
        sys.exit("agent-check: --zeta BIN and --out RESULTS.json are required")
    args.setdefault("cases", DEFAULT_CASE_FILES)
    args.setdefault("work", DEFAULT_WORK)
    return run_all(args)


def main(argv):
    args = parse_args(argv)
    if args.get("self_test"):
        with bench.loopback_only() as tries:  # no self-test request leaves loopback
            code = self_test()
        if tries:
            print(f"self-test FAIL: {len(tries)} non-loopback request(s): {tries}")
            return 1
        return code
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
