"""Typed decisions for the agent check's bench: two decision protocols, a chat arm and the
classifier's recorded baseline.

A case asks a typed question about one signal (`state` text, `fields`, the expected values in
`expect`, what the classifier chose in `dsp`). Each arm returns a value and, where the
protocol gives one, a probability per field. Standard library only. A key is read from the
environment only to send in a request header; it is never printed or stored.

    python3 -I scripts/agent-check/bench_decide.py --self-test
"""

import http.client
import json
import os
import socket
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from bench_profiles import BenchError, NO_DECIDE, route, urlopen  # noqa: E402

INSTRUCTIONS = "Answer each question about the state below; use only what it says."
SO_MAX_QUESTIONS = 64
SO_MAX_CHOICES = 26
SO_MAX_LEVELS = 10
CHAT_TOKENS = 512
CHAT_TOKENS_THINKING = 8192


def _num(x):
    return isinstance(x, (int, float)) and not isinstance(x, bool)


# ---------------------------------------------------------------- the compact fields


def _int(x):
    return isinstance(x, int) and not isinstance(x, bool)


def _check_field(name, f):
    """The field's type, after checking it is well formed; BenchError names the field."""
    if not isinstance(f, dict) or f.get("type") not in ("enum", "boolean", "integer"):
        raise BenchError(f"field {name}: type must be enum, boolean or integer")
    if f["type"] == "enum":
        c = f.get("choices")
        if not isinstance(c, list) or not c or not all(isinstance(x, str) for x in c):
            raise BenchError(f"field {name}: an enum needs a list of string choices")
    if f["type"] == "integer":
        if not _int(f.get("minimum")) or not _int(f.get("maximum")):
            raise BenchError(f"field {name}: an integer needs integer minimum and maximum")
        if f["maximum"] < f["minimum"]:
            raise BenchError(f"field {name}: maximum is below minimum")
    return f["type"]


def _range(name, field):
    _check_field(name, field)
    return field["minimum"], field["maximum"]


def allowed(field, value):
    """Whether `value` is one the (well-formed) field allows: one of an enum's choices, a
    boolean for a boolean, an integer in range for an integer."""
    if field["type"] == "enum":
        return isinstance(value, str) and value in field["choices"]
    if field["type"] == "boolean":
        return isinstance(value, bool)
    return _int(value) and field["minimum"] <= value <= field["maximum"]


def _shown(value):
    return json.dumps(value)


def case_problems(case):
    """What is wrong with a decision case, one line per problem; [] when nothing. `state`
    is non-empty text; `fields` a non-empty object of well-formed fields; `expect` a
    non-empty object of fields and values they allow; `dsp`, when present, the same."""
    problems, good = [], {}
    if not isinstance(case.get("state"), str) or not case["state"]:
        problems.append("state must be a non-empty string")
    fields = case.get("fields")
    if not isinstance(fields, dict) or not fields:
        problems.append("fields must be a non-empty object")
        fields = {}
    for name, f in fields.items():
        try:
            _check_field(name, f)
            good[name] = f
        except BenchError as e:
            problems.append(str(e))
    for key in ("expect", "dsp"):
        values = case.get(key)
        if key == "dsp" and values is None:
            continue
        if not isinstance(values, dict) or not values:
            problems.append(f"{key} must be a non-empty object")
            continue
        for name, value in values.items():
            if name not in fields:
                problems.append(f"{key} names {name}, which is not one of its fields")
            elif name in good and not allowed(good[name], value):
                problems.append(f"{key}: {_shown(value)} is not allowed for {name}")
    return problems


def protocol_problem(protocol, fields):
    """Why `protocol` cannot ask the (well-formed) `fields`, or None."""
    if protocol != "systemone":
        return None
    try:
        systemone_request("", "", fields)
    except BenchError as e:
        return str(e)
    return None


def check_decide_cases(cases, profiles):
    """BenchError, naming the case and the problem, for a decision case of `cases` that is
    malformed (`case_problems`), or that a profile's decision protocol cannot ask (named
    with the model); a profile that skips decision cases asks nothing."""
    decide = [c for c in cases if c.get("kind", "agent") == "decide"]
    problems = [f"decision case {c.get('id')}: {p}" for c in decide for p in case_problems(c)]
    if problems:
        raise BenchError("; ".join(problems))
    for p in profiles:
        if not p.get("decide") or (p.get("skip") or {}).get("decide"):
            continue
        for c in decide:
            why = protocol_problem(p["decide"]["protocol"], c["fields"])
            if why:
                problems.append(f"model {p['id']}, case {c['id']}: {why}")
    if problems:
        raise BenchError("; ".join(problems))


def _top(probs):
    """The key of the largest numeric probability, or None."""
    if not isinstance(probs, dict):
        return None
    nums = {k: v for k, v in probs.items() if _num(v)}
    return max(nums, key=nums.get) if nums else None


def json_schema(fields):
    """A strict JSON schema object over the compact fields; every field is required."""
    props = {}
    for name, f in fields.items():
        t, desc = _check_field(name, f), f.get("description", "")
        if t == "enum":
            props[name] = {"type": "string", "enum": list(f["choices"]),
                           "description": desc}
        elif t == "boolean":
            props[name] = {"type": "boolean", "description": desc}
        elif t == "integer":
            lo, hi = _range(name, f)
            props[name] = {"type": "integer", "minimum": lo, "maximum": hi,
                           "description": desc}
    return {"type": "object", "properties": props, "required": list(fields),
            "additionalProperties": False}


# ---------------------------------------------------------------- decision protocol


def decision_request(model, state, fields):
    return {"model": model, "instructions": INSTRUCTIONS, "schema": fields,
            "contexts": [state], "return_probs": True}


def decision_answers(resp, fields):
    try:
        got = resp["results"][0]["fields"]
    except (KeyError, IndexError, TypeError):
        got = {}
    out = {}
    for name in fields:
        a = got.get(name) if isinstance(got, dict) else None
        if isinstance(a, dict) and "value" in a:
            p = a.get("probability")
            out[name] = {"value": a["value"],
                         "probability": float(p) if _num(p) else None}
        else:
            out[name] = {"missing": True}
    return out


# ---------------------------------------------------------------- systemone protocol


def systemone_request(model, state, fields):
    if len(fields) > SO_MAX_QUESTIONS:
        raise BenchError(f"systemone takes at most {SO_MAX_QUESTIONS} questions, "
                         f"not {len(fields)}")
    questions = {}
    for name, f in fields.items():
        t, desc = _check_field(name, f), f.get("description", "")
        if t == "enum":
            if len(f["choices"]) > SO_MAX_CHOICES:
                raise BenchError(f"field {name}: systemone takes at most "
                                 f"{SO_MAX_CHOICES} choices, not {len(f['choices'])}")
            questions[name] = {"type": "choice", "instructions": desc,
                               "criteria": {c: None for c in f["choices"]}}
        elif t == "boolean":
            questions[name] = {"type": "noul", "instructions": desc}
        elif t == "integer":
            lo, hi = _range(name, f)
            if hi - lo + 1 > SO_MAX_LEVELS:
                raise BenchError(f"field {name}: systemone takes at most "
                                 f"{SO_MAX_LEVELS} levels, not {hi - lo + 1}")
            questions[name] = {"type": "score", "instructions": desc,
                               "criteria": [str(i) for i in range(lo, hi + 1)]}
    return {"model": model, "state": INSTRUCTIONS + "\n\n" + state,
            "questions": questions,
            "chat_template_kwargs": {"enable_thinking": False}}


def _confidence(a, probs):
    """The answer's `confidence`, else its top probability."""
    if _num(a.get("confidence")):
        return float(a["confidence"])
    top = _top(probs)
    return float(probs[top]) if top is not None else None


def systemone_answers(resp, fields):
    got = resp.get("answers") if isinstance(resp, dict) else None
    got = got if isinstance(got, dict) else {}
    out = {}
    for name, f in fields.items():
        a = got.get(name)
        out[name] = {"missing": True}
        if not isinstance(a, dict):
            continue
        probs = a.get("probabilities")
        top = _top(probs)
        t = _check_field(name, f)
        if t == "boolean":
            # `noul` is the probability of yes (spec, 2026-12-08)
            n = a.get("noul")
            if _num(n):
                yes = n >= 0.5
                out[name] = {"value": yes, "probability": float(n if yes else 1 - n)}
        elif t == "enum":
            c = a.get("choice")
            if c is None:
                c = top
            if isinstance(c, str):
                out[name] = {"value": c, "probability": _confidence(a, probs)}
        elif t == "integer" and top is not None:
            try:
                value = _range(name, f)[0] + int(top)  # keyed by index; `legend` unused
            except ValueError:
                continue
            out[name] = {"value": value, "probability": _confidence(a, probs)}
    return out


# ---------------------------------------------------------------- chat arm


def chat_request(model, state, fields, thinking, max_tokens):
    body = {"model": model,
            "messages": [{"role": "system", "content": INSTRUCTIONS},
                         {"role": "user", "content": state}],
            "response_format": {"type": "json_schema",
                                "json_schema": {"name": "decision",
                                                "schema": json_schema(fields),
                                                "strict": True}},
            "temperature": 0,
            "max_tokens": max_tokens or (CHAT_TOKENS_THINKING if thinking
                                         else CHAT_TOKENS)}
    if not thinking:
        body["chat_template_kwargs"] = {"enable_thinking": False}
    return body


def chat_answers(resp, fields):
    try:
        content = resp["choices"][0]["message"]["content"]
    except (KeyError, IndexError, TypeError):
        content = None
    if not isinstance(content, str) or not content.strip():
        raise BenchError("empty content")
    try:
        data = json.loads(content)
    except ValueError:
        data = None
    if not isinstance(data, dict):
        raise BenchError("unparseable: " + content.strip()[:80])
    return {name: ({"value": data[name], "probability": None} if name in data
                   else {"missing": True}) for name in fields}


# ---------------------------------------------------------------- running an arm


def post_json(url, body, key=None, timeout=120):
    """POST `body` as JSON; the parsed JSON answer. Failures are BenchErrors that name
    the URL, never the key; a redirect to another origin is followed without the key."""
    headers = {"Content-Type": "application/json"}
    if key:
        headers["Authorization"] = "Bearer " + key
    req = urllib.request.Request(url, json.dumps(body).encode(), headers)
    try:
        with urlopen(req, timeout) as r:
            raw = r.read()
    except urllib.error.HTTPError as e:
        try:
            text = e.read().decode("utf-8", "replace")[:200]
        except (OSError, http.client.HTTPException):
            text = ""
        raise BenchError(f"HTTP {e.code} from {url}: {text}")
    except (urllib.error.URLError, OSError, http.client.HTTPException) as e:
        why = getattr(e, "reason", e)
        if isinstance(e, TimeoutError) or isinstance(why, TimeoutError):
            raise BenchError(f"timed out after {timeout} s: {url}")
        raise BenchError(f"cannot reach {url}: {why}")
    try:
        return json.loads(raw)
    except ValueError:
        raise BenchError(f"{url} did not answer JSON: " + raw.decode("utf-8", "replace")[:80])


def _same_value(got, want):
    if isinstance(want, bool) or isinstance(got, bool):
        return isinstance(got, bool) and isinstance(want, bool) and got == want
    return got == want


def _ask(arm, profile, case, post):
    """The answers of one arm: {name: {"value", "probability"} | {"missing": True}}."""
    fields = case["fields"]
    if arm == "dsp":
        for name, f in fields.items():
            _check_field(name, f)
        rec = case.get("dsp") or {}
        return {n: ({"value": rec[n], "probability": None} if n in rec
                    else {"missing": True}) for n in fields}
    if arm not in ("chat", "decide"):
        raise BenchError(f"unknown arm {arm!r}")
    url = profile.get("url")
    if not url:
        raise BenchError("the profile has no url")
    key = os.environ.get(profile.get("key_env") or "")
    if arm == "chat":
        llm = profile.get("llm") or {}
        body = chat_request(profile["id"], case["state"], fields,
                            bool(llm.get("thinking")), llm.get("max_tokens"))
        return chat_answers(post(route(url, "chat/completions"), body, key), fields)
    d = profile.get("decide")
    if not d:
        raise BenchError(NO_DECIDE)
    if d.get("protocol") not in ("decision", "systemone"):
        raise BenchError(f"unknown decision protocol {d.get('protocol')!r}")
    if d["protocol"] == "systemone":
        body = systemone_request(d["model"], case["state"], fields)
        resp = post(route(url, d.get("path") or "systemone"), body, key)
        return systemone_answers(resp, fields)
    body = decision_request(d["model"], case["state"], fields)
    return decision_answers(post(route(url, "decision"), body, key), fields)


def run_arm(arm, profile, case, post=post_json):
    """One arm over one case: {"correct", "fields": {name: {"value", "probability",
    "correct"}}, "seconds", "reason"}. Every field of `case["expect"]` must match. A
    non-null `reason` makes the cell an error, not an answer: a request that failed, an
    answer that left an expected field out (`missing field <name>`), or one outside the
    field's allowed values (`answer <value> is not allowed for <name>`)."""
    started = time.monotonic()
    out = {"correct": False, "fields": {}, "seconds": 0.0, "reason": None}
    expect = case.get("expect")
    answers = None
    if not isinstance(expect, dict) or not expect:
        out["reason"] = "the case has no expect"
    else:
        try:
            answers = _ask(arm, profile, case, post)
        except BenchError as e:
            out["reason"] = str(e)
        except (KeyError, TypeError, ValueError, AttributeError) as e:  # a malformed
            # profile or case
            out["reason"] = f"malformed profile or case: {type(e).__name__}: {e}"
    if answers is not None:
        for name, want in expect.items():
            a = answers.get(name, {"missing": True})
            field = case["fields"].get(name)
            if a.get("missing"):
                out["fields"][name] = {"value": None, "probability": None,
                                       "correct": False}
                out["reason"] = out["reason"] or f"missing field {name}"
            elif isinstance(field, dict) and not allowed(field, a["value"]):
                out["fields"][name] = {"value": a["value"], "probability": a["probability"],
                                       "correct": False}
                out["reason"] = out["reason"] or (
                    f"answer {_shown(a['value'])} is not allowed for {name}")
            else:
                out["fields"][name] = {"value": a["value"],
                                       "probability": a["probability"],
                                       "correct": _same_value(a["value"], want)}
        out["correct"] = (out["reason"] is None
                          and all(f["correct"] for f in out["fields"].values()))
    out["seconds"] = time.monotonic() - started
    return out


# ---------------------------------------------------------------- self-test

FIELDS = {
    "mode": {"type": "enum", "choices": ["nfm_voice", "aprs", "unknown"],
             "description": "Which mode?"},
    "voice": {"type": "boolean", "description": "Is it voice?"},
    "level": {"type": "integer", "minimum": 0, "maximum": 9, "description": "Level"},
}


def _enum_of(n):
    return {"type": "enum", "choices": [f"c{i}" for i in range(n)], "description": "d"}


def _integer(lo, hi):
    return {"type": "integer", "minimum": lo, "maximum": hi, "description": "d"}


def _case(**expect):
    return {"state": "S", "fields": FIELDS, "expect": expect,
            "dsp": {"mode": "unknown", "voice": False, "level": 3}}


def _fake_server(routes):
    """A server on 127.0.0.1 answering each path with (status, body); records requests."""
    seen = []

    class H(BaseHTTPRequestHandler):
        def do_POST(self):
            n = int(self.headers.get("Content-Length") or 0)
            seen.append((self.path, json.loads(self.rfile.read(n)),
                         self.headers.get("Authorization")))
            status, body = routes.get(self.path, (404, "no route"))
            raw = body if isinstance(body, str) else json.dumps(body)
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(raw.encode())

        def log_message(self, *a):
            pass

    srv = HTTPServer(("127.0.0.1", 0), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv, f"http://127.0.0.1:{srv.server_address[1]}", seen


def self_test():
    """Run the cases; print each failure; return the number of failures."""
    bad = []

    def ok(cond, what):
        if not cond:
            bad.append(what)

    def raises(fn, args, needle, what):
        try:
            fn(*args)
        except BenchError as e:
            ok(needle in str(e), f"{what}: message {e}")
        else:
            bad.append(f"{what}: no BenchError")

    F = FIELDS
    # translation
    q = systemone_request("m", "S", F)
    ok(q["questions"]["mode"]["criteria"] == {"nfm_voice": None, "aprs": None,
                                              "unknown": None}, "choice criteria")
    ok(q["questions"]["voice"] == {"type": "noul", "instructions": "Is it voice?"}, "noul")
    ok(q["questions"]["level"]["criteria"] == [str(i) for i in range(10)], "score levels")
    ok(q["state"].startswith(INSTRUCTIONS + "\n\nS"), "state head")
    ok(q["chat_template_kwargs"] == {"enable_thinking": False}, "so thinking off")
    raises(systemone_request, ("m", "S", {"x": _enum_of(27)}), "x", "27 choices")
    ok(systemone_request("m", "S", {"x": _enum_of(26)}) is not None, "26 choices")
    raises(systemone_request, ("m", "S", {"x": _integer(0, 10)}), "x", "11 levels")
    raises(systemone_request, ("m", "S", {f"f{i}": _enum_of(2) for i in range(65)}),
           "64", "65 questions")
    d = decision_request("m", "S", F)
    ok(d == {"model": "m", "instructions": INSTRUCTIONS, "schema": F, "contexts": ["S"],
             "return_probs": True}, "decision request")
    js = json_schema(F)
    ok(js["additionalProperties"] is False and js["required"] == ["mode", "voice", "level"],
       "schema strict")
    ok(js["properties"]["mode"]["enum"] == ["nfm_voice", "aprs", "unknown"], "schema enum")
    ok(js["properties"]["level"]["maximum"] == 9, "schema integer")
    ok("chat_template_kwargs" not in chat_request("m", "S", F, True, None), "think: no kw")
    ok(chat_request("m", "S", F, False, None)["chat_template_kwargs"]
       == {"enable_thinking": False}, "no think: kw")
    ok(chat_request("m", "S", F, False, None)["max_tokens"] == 512, "tokens default")
    ok(chat_request("m", "S", F, True, None)["max_tokens"] == 8192, "tokens thinking")
    ok(chat_request("m", "S", F, True, 99)["max_tokens"] == 99, "tokens given")
    c = chat_request("m", "S", F, False, None)
    ok(c["temperature"] == 0 and c["response_format"]["json_schema"]["strict"] is True
       and c["messages"][0] == {"role": "system", "content": INSTRUCTIONS}
       and c["messages"][1] == {"role": "user", "content": "S"}, "chat shape")

    # answer parsing without a server
    so = systemone_answers({"answers": {
        "mode": {"type": "choice", "choice": "aprs",
                 "probabilities": {"aprs": 0.6, "unknown": 0.4}},
        "voice": {"type": "noul", "noul": 0.2},
        "level": {"type": "score", "score": 1.0, "probabilities": {"0": 0.1, "1": 0.7}}}}, F)
    ok(so["mode"] == {"value": "aprs", "probability": 0.6}, "so top probability")
    ok(so["voice"]["value"] is False and abs(so["voice"]["probability"] - 0.8) < 1e-9,
       "noul no")
    ok(so["level"]["value"] == 1, "score level")
    so = systemone_answers({"answers": {"voice": {"type": "noul"}}}, {"voice": F["voice"]})
    ok(so["voice"] == {"missing": True}, "noul without number")
    so = systemone_answers({"answers": {"x": {"type": "score",
                                              "probabilities": {"0": 0.1, "1": 0.9}}}},
                           {"x": _integer(5, 6)})
    ok(so["x"]["value"] == 6, "score offset by minimum")

    # against a fake endpoint
    decision_body = {"results": [{"fields": {
        "mode": {"value": "nfm_voice", "probability": 0.97},
        "voice": {"value": True, "probability": 0.9},
        "level": {"value": 3, "probability": 0.5}}}]}
    missing_body = {"results": [{"fields": {
        "mode": {"value": "nfm_voice", "probability": 0.97}}}]}
    so_body = {"model": "m", "usage": {}, "answers": {
        "mode": {"type": "choice", "choice": "nfm_voice",
                 "probabilities": {"nfm_voice": 0.99995, "aprs": 0.00005},
                 "confidence": 0.9999},
        "voice": {"type": "noul", "noul": 0.99997},
        "level": {"type": "score", "score": 7.94,
                  "probabilities": {"0": 0.0, "3": 0.01, "8": 0.95, "9": 0.0},
                  "confidence": 0.97}}}

    def chat_body(content):
        return {"choices": [{"message": {"role": "assistant", "content": content}}]}

    srv, url, seen = _fake_server({
        "/v1/decision": (200, decision_body),
        "/miss/v1/decision": (200, missing_body),
        "/v1/systemone": (200, so_body),
        "/v1/so2": (200, so_body),
        "/v1/chat/completions": (200, chat_body(
            '{"mode": "nfm_voice", "voice": true, "level": 3}')),
        "/e/v1/chat/completions": (200, chat_body("")),
        "/b/v1/chat/completions": (200, chat_body("not json " + "x" * 200)),
        "/bad/v1/decision": (500, "boom " + "y" * 300),
    })
    os.environ["BENCH_DECIDE_TEST_KEY"] = "sekrit"
    try:
        def prof(base="", protocol="decision", path=None, **llm):
            return {"id": "mdl", "url": url + base, "key_env": "BENCH_DECIDE_TEST_KEY",
                    "llm": {"thinking": llm.get("thinking", False),
                            "max_tokens": llm.get("max_tokens")},
                    "decide": {"protocol": protocol, "model": "dm", "path": path},
                    "skip": {}}

        r = run_arm("decide", prof(), _case(mode="nfm_voice"))
        ok(r["correct"] and abs(r["fields"]["mode"]["probability"] - 0.97) < 1e-9,
           f"decision arm {r}")
        ok(seen[-1][0] == "/v1/decision" and seen[-1][1]["model"] == "dm"
           and seen[-1][2] == "Bearer sekrit", "decision request sent")
        r = run_arm("decide", prof(protocol="systemone"),
                    _case(mode="nfm_voice", voice=True, level=8))
        ok(r["correct"], f"systemone arm {r}")
        ok(abs(r["fields"]["voice"]["probability"] - 0.99997) < 1e-9, "noul probability")
        ok(abs(r["fields"]["level"]["probability"] - 0.97) < 1e-9, "score confidence")
        r = run_arm("decide", prof(protocol="systemone", path="so2"), _case(mode="nfm_voice"))
        ok(r["correct"] and seen[-1][0] == "/v1/so2", f"systemone path {r}")
        r = run_arm("decide", prof(protocol="systemone"), _case(voice=False))
        ok(not r["correct"] and r["fields"]["voice"]["value"] is True, "wrong boolean")
        r = run_arm("decide", prof("/miss"), _case(mode="nfm_voice", voice=True))
        ok(not r["correct"] and r["reason"] == "missing field voice"
           and r["fields"]["mode"]["correct"], f"missing field {r}")
        r = run_arm("chat", prof(), _case(mode="nfm_voice", voice=True))
        ok(r["correct"] and r["fields"]["mode"]["probability"] is None, f"chat arm {r}")
        ok(seen[-1][1]["model"] == "mdl" and seen[-1][1]["max_tokens"] == 512
           and seen[-1][1]["chat_template_kwargs"] == {"enable_thinking": False},
           "chat request sent")
        run_arm("chat", prof(thinking=True), _case(mode="nfm_voice"))
        ok("chat_template_kwargs" not in seen[-1][1] and seen[-1][1]["max_tokens"] == 8192,
           "chat thinking request")
        r = run_arm("chat", prof("/e"), _case(mode="nfm_voice"))
        ok(not r["correct"] and r["reason"] == "empty content", f"empty content {r}")
        r = run_arm("chat", prof("/b"), _case(mode="nfm_voice"))
        ok(not r["correct"] and r["reason"].startswith("unparseable: not json")
           and len(r["reason"]) <= len("unparseable: ") + 80, f"unparseable {r}")
        r = run_arm("decide", prof("/bad"), _case(mode="nfm_voice"))
        ok(not r["correct"] and r["reason"].startswith("HTTP 500")
           and "boom" in r["reason"] and len(r["reason"]) < 400
           and "sekrit" not in r["reason"], f"http error {r}")
    finally:
        srv.shutdown()
        srv.server_close()
        os.environ.pop("BENCH_DECIDE_TEST_KEY", None)
    r = run_arm("decide", prof(), _case(mode="nfm_voice"))  # server is gone now
    ok(not r["correct"] and url in r["reason"] and "sekrit" not in r["reason"],
       f"unreachable {r}")
    r = run_arm("decide", dict(prof(), decide=None), _case(mode="aprs"))
    ok(not r["correct"] and r["reason"] == NO_DECIDE, "no decide section")

    # dsp arm: no request
    def must_not_be_called(*a, **k):
        raise AssertionError("dsp arm made a request")

    r = run_arm("dsp", None, _case(mode="aprs"), post=must_not_be_called)
    ok(not r["correct"] and r["fields"]["mode"]["value"] == "unknown", "dsp wrong")
    r = run_arm("dsp", None, _case(mode="unknown", voice=False), post=must_not_be_called)
    ok(r["correct"], "dsp right")
    ok(_same_value(True, 1) is False, "bool is not an integer")
    ok(_same_value("true", True) is False, "string is not a boolean")
    r = run_arm("dsp", None, dict(_case(voice=True), dsp={"voice": "true"}),
                post=must_not_be_called)
    ok(not r["correct"], "boolean expected against the string true")
    r = run_arm("dsp", None, dict(_case(mode="aprs"), dsp={"mode": "other"}),
                post=must_not_be_called)
    ok(not r["correct"] and not r["fields"]["mode"]["correct"]
       and r["reason"] == 'answer "other" is not allowed for mode', f"value outside choices {r}")

    # an empty or absent expect never scores right, and never crashes
    for case in (dict(_case(), expect={}), {k: v for k, v in _case().items() if k != "expect"}):
        r = run_arm("dsp", None, case, post=must_not_be_called)
        ok(not r["correct"] and r["reason"] == "the case has no expect", f"no expect {r}")

    # an answer outside the field's allowed values is an error, on every request arm
    def answering(content):
        return lambda *a: {"choices": [{"message": {"content": json.dumps(content)}}]}

    for got, want, needle in (({"mode": "APRS"}, {"mode": "aprs"}, '"APRS"'),
                              ({"voice": "true"}, {"voice": True}, '"true"'),
                              ({"level": 12}, {"level": 3}, "12"),
                              ({"level": 2.0}, {"level": 2}, "2.0")):
        name = next(iter(got))
        r = run_arm("chat", prof(), dict(_case(**want)), post=answering(got))
        ok(not r["correct"] and not r["fields"][name]["correct"]
           and r["reason"] == f"answer {needle} is not allowed for {name}",
           f"chat: {got} outside {name}: {r}")
    r = run_arm("decide", prof(), _case(level=3), post=lambda *a: {"results": [{"fields": {
        "level": {"value": -1, "probability": 0.9}}}]})
    ok(r["reason"] == "answer -1 is not allowed for level", f"decision: out of range {r}")
    r = run_arm("decide", prof(protocol="systemone"), _case(mode="aprs"),
                post=lambda *a: {"answers": {"mode": {"type": "choice", "choice": "am_voice",
                                                      "confidence": 0.9}}})
    ok(r["reason"] == 'answer "am_voice" is not allowed for mode', f"systemone: choice {r}")
    r = run_arm("decide", prof(protocol="systemone"), _case(level=3),
                post=lambda *a: {"answers": {"level": {"type": "score",
                                                       "probabilities": {"12": 0.9}}}})
    ok(r["reason"] == "answer 12 is not allowed for level", f"systemone: score index {r}")
    # a choice answer as a live systemone endpoint gives it: probabilities keyed by label
    live_choice = {"type": "choice", "choice": "nfm_voice",
                   "probabilities": {"nfm_voice": 0.976, "am_voice": 0.022, "aprs": 0.002},
                   "confidence": 0.971}
    r = run_arm("decide", prof(protocol="systemone"), _case(mode="nfm_voice"),
                post=lambda *a: {"answers": {"mode": live_choice}})
    ok(r["correct"] and r["reason"] is None
       and abs(r["fields"]["mode"]["probability"] - 0.971) < 1e-9, f"live choice {r}")

    # the cases a run is given are checked before it plans
    good = dict(_case(mode="aprs"), id="d1", kind="decide")
    ok(case_problems(good) == [], f"a good case {case_problems(good)}")
    for change, want in (
            ({"expect": {}}, ["expect must be a non-empty object"]),
            ({"expect": None}, ["expect must be a non-empty object"]),
            ({"expect": {"x": 1}}, ["expect names x, which is not one of its fields"]),
            ({"expect": {"mode": "other"}}, ['expect: "other" is not allowed for mode']),
            ({"expect": {"voice": 1}}, ["expect: 1 is not allowed for voice"]),
            ({"expect": {"level": 10}}, ["expect: 10 is not allowed for level"]),
            ({"state": ""}, ["state must be a non-empty string"]),
            ({"state": 5}, ["state must be a non-empty string"]),
            ({"fields": {}, "expect": {"mode": "aprs"}},
             ["fields must be a non-empty object", "expect names mode, which is not one of "
              "its fields", "dsp names mode, which is not one of its fields",
              "dsp names voice, which is not one of its fields",
              "dsp names level, which is not one of its fields"]),
            ({"fields": {"x": {"type": "text"}}, "expect": {"x": "a"}, "dsp": None},
             ["field x: type must be enum, boolean or integer"]),
            ({"dsp": {"voice": "true"}}, ['dsp: "true" is not allowed for voice']),
            ({"dsp": {}}, ["dsp must be a non-empty object"])):
        got = case_problems(dict(good, **change))
        ok(got == want, f"case_problems {change}: {got}")
    no_dsp = {k: v for k, v in good.items() if k != "dsp"}
    ok(case_problems(no_dsp) == [], "a case without dsp")
    so = {"id": "so-model", "decide": {"protocol": "systemone", "model": "so"}, "skip": {}}
    big = dict(good, id="d-big", fields={"x": _enum_of(27)}, expect={"x": "c0"}, dsp=None)
    raises(check_decide_cases, ([good, dict(good, id="d2", expect={})], [so]),
           "decision case d2: expect must be a non-empty object", "check: a bad case")
    raises(check_decide_cases, ([good, big], [so]),
           "model so-model, case d-big: field x: systemone takes at most 26 choices, not 27",
           "check: a field the protocol cannot ask")
    check_decide_cases([good, big], [dict(so, skip={"decide": "why"}),
                                     dict(so, decide={"protocol": "decision", "model": "d"}),
                                     dict(so, decide=None)])
    raises(check_decide_cases, ([dict(good, id="d-wide", fields={"x": _integer(0, 10)},
                                      expect={"x": 0}, dsp=None)], [so]),
           "model so-model, case d-wide: field x: systemone takes at most 10 levels, not 11",
           "check: too many levels")

    # answers shaped by a live endpoint
    so = systemone_answers({"answers": {"x": {"type": "score", "score": 5.0,
                            "legend": {"0": "3", "1": "4", "2": "5", "3": "6"},
                            "probabilities": {"0": 0.0, "1": 0.0, "2": 0.9999, "3": 0.0}}}},
                           {"x": _integer(3, 6)})
    ok(so["x"]["value"] == 5 and abs(so["x"]["probability"] - 0.9999) < 1e-9,
       f"score with a legend {so}")
    ok(systemone_request("m", "S", {"x": _integer(3, 6)})["questions"]["x"]["criteria"]
       == ["3", "4", "5", "6"], "criteria from the minimum")
    so = systemone_answers({"answers": {"mode": {"type": "choice",
                            "probabilities": {"aprs": 0.7, "unknown": 0.3}}}},
                           {"mode": F["mode"]})
    ok(so["mode"] == {"value": "aprs", "probability": 0.7}, f"choice from probabilities {so}")

    # malformed input becomes a reason, never an exception
    for bad_field in ({}, {"type": "integer", "minimum": "0", "maximum": 3},
                      {"type": "enum"}, {"type": "enum", "choices": []}):
        for arm in ("chat", "decide", "dsp"):
            r = run_arm(arm, prof(protocol="systemone"),
                        dict(_case(), fields={"x": bad_field}, expect={"x": 1}),
                        post=must_not_be_called)
            ok(not r["correct"] and "field x" in str(r["reason"]),
               f"bad field {bad_field} on {arm}: {r}")
    p = prof()
    del p["id"]
    r = run_arm("chat", p, _case(mode="aprs"), post=must_not_be_called)
    ok(not r["correct"] and r["reason"].startswith("malformed profile or case: KeyError"),
       f"profile without id {r}")
    r = run_arm("decide", dict(prof(), decide={"protocol": "systemon", "model": "m"}),
                _case(mode="aprs"), post=must_not_be_called)
    ok(not r["correct"] and "systemon" in r["reason"], f"unknown protocol {r}")
    r = run_arm("decide", dict(prof(), decide={"protocol": "decision"}),
                _case(mode="aprs"), post=must_not_be_called)
    ok(not r["correct"] and r["reason"].startswith("malformed"), f"decide without model {r}")
    r = run_arm("decide", prof(protocol="systemone"), _case(mode="aprs"),
                post=lambda *a: {"answers": {"mode": {"probabilities": {"a": "x", "b": None}}}})
    ok(not r["correct"] and r["reason"] == "missing field mode", f"non-numeric probs {r}")

    # transport failures: a broken status line, and a server that never answers
    def raw_server(reply):
        ls = socket.socket()
        ls.bind(("127.0.0.1", 0))
        ls.listen(4)
        held = []

        def serve():
            while True:
                try:
                    c, _ = ls.accept()
                except OSError:
                    return
                held.append(c)
                if reply is not None:
                    c.recv(65536)
                    c.sendall(reply)
                    c.close()

        threading.Thread(target=serve, daemon=True).start()
        return ls, held, f"http://127.0.0.1:{ls.getsockname()[1]}/v1/decision"

    ls, held, u = raw_server(b"garbage\r\n\r\n")
    try:
        post_json(u, {}, None, timeout=5)
        bad.append("a broken status line: no BenchError")
    except BenchError as e:
        ok(u in str(e), f"broken status line: {e}")
    ls.close()
    ls, held, u = raw_server(None)
    try:
        post_json(u, {}, None, timeout=0.3)
        bad.append("timeout: no BenchError")
    except BenchError as e:
        ok(str(e) == f"timed out after 0.3 s: {u}", f"timeout: {e}")
    ls.close()
    for c in held:
        c.close()

    for b in bad:
        print("bench_decide self-test FAIL:", b)
    return len(bad)


if __name__ == "__main__":
    if "--self-test" in sys.argv[1:]:
        n = self_test()
        print("bench_decide self-test:", "ok" if n == 0 else f"{n} failure(s)")
        sys.exit(1 if n else 0)
    print(__doc__)
    sys.exit(2)
