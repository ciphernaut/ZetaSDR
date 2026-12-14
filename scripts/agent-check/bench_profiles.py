"""Model profiles, guide styles, model listing and the run plan of the agent check's bench.

Pure helpers, standard library only. `agent-check.py` imports this module; the run itself
(starting nodes, asking, scoring) lives there and in later modules. A key is never held
here: a profile names the environment variable (`key_env`) and the key is read from it
only to send in a request header.
"""

import contextlib
import hashlib
import json
import os
import re
import shlex
import sys
import threading
import urllib.error
import urllib.parse
import urllib.request

SECRET_KEYS = ("key", "api_key", "token")
PROFILE_KEYS = {"id", "url", "key_env", "llm", "decide", "skip"}
LLM_KEYS = {"thinking", "max_tokens"}
DECIDE_KEYS = {"protocol", "model", "path"}
PROTOCOLS = ("decision", "systemone")
SKIP_KINDS = ("agent", "decide")
DECIDE_CELL_S = 120  # worst case of one chat or decide-arm cell
NO_DECIDE = "no decision protocol in the profile"


class BenchError(Exception):
    """A usage error: `main` prints `agent-check: <message>` and exits 2."""


# ---------------------------------------------------------------- profiles


def scratch_name(what, name):
    """A name used as one directory of the scratch tree: never empty, `.` or `..`, so it
    cannot climb out of the tree it names a part of. A path separator is refused for a
    style name, which is a file name; a profile id may hold one (`org/model`), since the
    run's directory names are made with `safe_name`, which maps it to `_`."""
    if not name or name in (".", ".."):
        raise BenchError(f"{what} {name!r} cannot name a directory")
    return name


def scratch_part(name):
    """One directory component of the scratch tree for `name`: its characters outside
    [A-Za-z0-9._-] become `_`, and a hash of the raw name follows, so names that sanitise
    alike (`org/model`, `org_model`) keep apart. `.` and `..` are refused (scratch_name)."""
    scratch_name("scratch name", name)
    safe = re.sub(r"[^A-Za-z0-9._-]", "_", name)
    return f"{safe}-{hashlib.sha1(name.encode('utf-8')).hexdigest()[:8]}"


def disjoint(root, other):
    """BenchError when the realpaths of `root` and `other` are the same or nested, as when
    a symlink makes one scratch root a view of another: a cleanup of one would then remove
    the other's files, though each path is inside the tree."""
    a, b = os.path.realpath(root), os.path.realpath(other)
    if a == b or a.startswith(b + os.sep) or b.startswith(a + os.sep):
        raise BenchError(f"refusing to use {root}: it resolves onto {other}, another scratch "
                         "root, so a cleanup would remove that root's files")
    return root


def inside(root, path):
    """`path` when it resolves to a place inside `root` (never `root` itself), else a
    BenchError: a scratch directory is removed before it is made, so it must be checked."""
    real_root = os.path.realpath(root)
    real = os.path.realpath(path)
    if not real.startswith(real_root + os.sep):
        raise BenchError(f"refusing to use {path}: it is outside the scratch tree {root}")
    return path


def _check_keys(where, obj, allowed):
    if not isinstance(obj, dict):
        raise BenchError(f"{where} must be an object")
    for k in obj:
        if k in SECRET_KEYS:
            raise BenchError(f"{where}: `{k}` looks like a secret; name the environment "
                             "variable in `key_env` instead")
        if k not in allowed:
            raise BenchError(f"{where}: unknown key `{k}`")


def _text(where, field, value):
    if not isinstance(value, str) or not value:
        raise BenchError(f"{where}: {field} must be a non-empty string")


def route_leaf(where, path):
    """`decide.path` as the leaf `route` puts under `/v1`: a leading `/` and a leading
    `v1/` are dropped (`/v1/systemone` is `systemone`). A URL, whitespace or an empty leaf
    is a BenchError."""
    leaf = path.lstrip("/")
    if leaf == "v1" or leaf.startswith("v1/"):
        leaf = leaf[2:].lstrip("/")
    if "://" in path or any(ch.isspace() for ch in path) or not leaf:
        raise BenchError(f"{where}: decide.path is a route under /v1, such as "
                         f"systemone-backend, not {path!r}")
    return leaf


def parse_profiles(data, env=None):
    """The profiles of a parsed JSON list, with defaults filled in."""
    env = os.environ if env is None else env
    if not isinstance(data, list):
        raise BenchError("the profile file must hold a list of profiles")
    out, seen = [], set()
    for i, entry in enumerate(data):
        _check_keys(f"profile {i + 1}", entry, PROFILE_KEYS)
        pid = entry.get("id")
        if not isinstance(pid, str) or not pid:
            raise BenchError(f"profile {i + 1} has no id")
        scratch_name(f"profile {i + 1} id", pid)
        if pid in seen:
            raise BenchError(f"duplicate id {pid}")
        seen.add(pid)
        where = f"profile {pid}"
        llm = entry.get("llm")
        llm = {} if llm is None else llm
        _check_keys(where + " llm", llm, LLM_KEYS)
        thinking = llm.get("thinking", False)
        if not isinstance(thinking, bool):
            raise BenchError(f"{where}: llm.thinking must be true or false")
        max_tokens = llm.get("max_tokens")
        if max_tokens is not None and (isinstance(max_tokens, bool)
                                       or not isinstance(max_tokens, int) or max_tokens <= 0):
            raise BenchError(f"{where}: llm.max_tokens must be a positive integer")
        for field in ("url", "key_env"):
            if field in entry:
                _text(where, field, entry[field])
        decide = entry.get("decide")
        if decide is not None:
            _check_keys(where + " decide", decide, DECIDE_KEYS)
            if decide.get("protocol") not in PROTOCOLS:
                raise BenchError(f"{where}: protocol must be one of "
                                 f"{', '.join(PROTOCOLS)}, not {decide.get('protocol')!r}")
            if "model" in decide:
                _text(where, "decide.model", decide["model"])
            path = decide.get("path")
            if path is not None:
                _text(where, "decide.path", path)
                path = route_leaf(where, path)
            decide = {"protocol": decide["protocol"],
                      "model": decide.get("model") or pid,
                      "path": path}
        skip = entry.get("skip")
        skip = {} if skip is None else skip
        if not isinstance(skip, dict):
            raise BenchError(f"{where}: skip must map a kind to a reason")
        for kind, why in skip.items():
            if kind not in SKIP_KINDS:
                raise BenchError(f"{where}: skip kind `{kind}` is not one of "
                                 f"{', '.join(SKIP_KINDS)}")
            _text(where, f"skip.{kind}", why)
        out.append({"id": pid,
                    "url": entry.get("url") or env.get("ZETA_LLM_URL"),
                    "key_env": entry.get("key_env") or "ZETA_LLM_KEY",
                    # whether the profile names its key variable (a local endpoint that
                    # needs no key leaves it to the default)
                    "key_explicit": bool(entry.get("key_env")),
                    "llm": {"thinking": thinking, "max_tokens": max_tokens},
                    "decide": decide,
                    "skip": dict(skip)})
    return out


def load_profiles(path, env=None):
    try:
        with open(path) as f:
            data = json.load(f)
    except OSError as e:
        raise BenchError(f"cannot read {path}: {e.strerror}")
    except ValueError as e:
        raise BenchError(f"{path} is not JSON: {e}")
    return parse_profiles(data, env)


def single_profile(env=None):
    """The one profile of a run without `--models`, from ZETA_LLM_MODEL."""
    env = os.environ if env is None else env
    model = env.get("ZETA_LLM_MODEL")
    if not model:
        raise BenchError("ZETA_LLM_MODEL is not set")
    return parse_profiles([{"id": model}], env)


def starter_profiles(ids):
    return [{"id": i, "llm": {"thinking": False}} for i in ids]


def make_profiles(path, ids):
    """Write starter profiles for `ids` to `path`, never over an existing file."""
    try:
        f = open(path, "x")
    except FileExistsError:
        raise BenchError(f"{path} exists")
    with f:
        json.dump(starter_profiles(ids), f, indent=2)
        f.write("\n")


# ---------------------------------------------------------------- guide styles


def check_style(text):
    """The number of `### ` headings under `## Operations`; the style must also have
    a `## Rules` section."""
    heads = [ln.rstrip() for ln in text.splitlines() if ln.startswith("#")]
    if "## Rules" not in heads:
        raise BenchError("style lacks section ## Rules")
    if "## Operations" not in heads:
        raise BenchError("style lacks section ## Operations")
    count, inside = 0, False
    for h in heads:
        if h.startswith("## "):
            inside = h == "## Operations"
        elif inside and h.startswith("### "):
            count += 1
    return count


def load_styles(directory):
    """The default style, then one per `*.md` of `directory`, sorted by name."""
    styles = [{"name": "default", "path": None, "notes": None}]
    if directory is None:
        return styles
    try:
        names = sorted(n for n in os.listdir(directory) if n.endswith(".md"))
    except OSError as e:
        raise BenchError(f"cannot read styles directory {directory}: {e.strerror}")
    for name in names:
        if name == "default.md":
            raise BenchError("a style file may not be named default.md: "
                             "`default` is the node's own guide")
        stem = name[:-3]
        if "/" in stem or "\\" in stem or os.sep in stem:
            raise BenchError(f"style file {name}: its name may not hold a path separator")
        scratch_name(f"style file {name}: style name", stem)
        path = os.path.join(directory, name)
        try:
            with open(path, encoding="utf-8") as f:
                text = f.read()
        except OSError as e:
            raise BenchError(f"cannot read style {path}: {e.strerror or e}")
        except UnicodeDecodeError as e:
            raise BenchError(f"style {path} is not UTF-8 text: {e.reason} at byte {e.start}")
        try:
            notes = check_style(text)
        except BenchError as e:
            raise BenchError(f"{path}: {e}")
        styles.append({"name": name[:-3], "path": path, "notes": notes})
    return styles


# ---------------------------------------------------------------- swapping


def ensure_argv(cmd, model):
    """`cmd` split into arguments, `{model}` replaced inside each. The model id is
    never seen by a shell."""
    try:
        argv = shlex.split(cmd)
    except ValueError as e:
        raise BenchError(f"--ensure-cmd: {e}")
    if not any("{model}" in a for a in argv):
        raise BenchError("--ensure-cmd must contain {model}")
    return [a.replace("{model}", model) for a in argv]


# ---------------------------------------------------------------- listing


def route(url, leaf):
    """`url` resolved to the route `leaf`, by the rule `LlmConfig::endpoint` in
    crates/zeta-agent/src/llm.rs applies to the chat route: a URL that ends
    `/chat/completions` is that route itself, so `leaf` takes its place (no `/v1` is
    added); any other URL is a base, and the route is `<base>/v1/<leaf>`."""
    if url.endswith("/chat/completions"):
        return f"{url[:-len('/chat/completions')]}/{leaf}"
    base = url.rstrip("/")
    if not base.endswith("/v1"):
        base += "/v1"
    return f"{base}/{leaf}"


def _origin(url):
    parts = urllib.parse.urlsplit(url)
    return (parts.scheme.lower(), (parts.hostname or "").lower(), parts.port)


LOOPBACK_HOSTS = ("127.0.0.1", "localhost", "::1")
_GUARD = {"on": False, "tries": []}


class OffLoopback(Exception):
    """A self-test tried to reach a host that is not loopback. Not a BenchError, so no
    handler of the bench turns it into a cell's reason: the self-test fails loudly."""


def guard_network(url):
    """Under `loopback_only`, refuse (and record) a request to any host but loopback."""
    if _GUARD["on"] and urllib.parse.urlsplit(url).hostname not in LOOPBACK_HOSTS:
        _GUARD["tries"].append(url)
        raise OffLoopback(f"self-test: a request to {url} is not loopback")


@contextlib.contextmanager
def loopback_only():
    """Self-test mode: every request this module makes must go to loopback. Yields the list
    of refused URLs, which the caller checks is empty."""
    prev = _GUARD["on"]
    _GUARD["on"] = True
    _GUARD["tries"] = []
    try:
        yield _GUARD["tries"]
    finally:
        _GUARD["on"] = prev


class KeepKeyOnOrigin(urllib.request.HTTPRedirectHandler):
    """Follows a redirect as urllib does, but drops `Authorization` when it leads to
    another origin (scheme, host or port): the key is for the endpoint named, not for
    wherever it sends the request on."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        guard_network(newurl)
        new = super().redirect_request(req, fp, code, msg, headers, newurl)
        if new is not None and _origin(new.full_url) != _origin(req.full_url):
            new.remove_header("Authorization")
        return new


def _opener(direct):
    """An opener built now, so it reads the proxy environment as it is now. `direct` means
    no proxy at all (an empty ProxyHandler): a loopback endpoint, and every request in
    self-test mode, must never be handed to a proxy that carries the key."""
    handlers = [KeepKeyOnOrigin]
    if direct:
        handlers.insert(0, urllib.request.ProxyHandler({}))
    return urllib.request.build_opener(*handlers)


def urlopen(req, timeout):
    """`urllib.request.urlopen`, with the key kept off a redirect to another origin, and
    no proxy for a loopback host or in self-test mode."""
    guard_network(req.full_url)
    host = urllib.parse.urlsplit(req.full_url).hostname
    direct = _GUARD["on"] or host in LOOPBACK_HOSTS
    return _opener(direct).open(req, timeout=timeout)


def http_get(url, key=None, timeout=30):
    """(status, parsed JSON body or None). A refused or unreachable endpoint is a
    BenchError; the key is only ever sent as a header, and only to `url`'s origin."""
    req = urllib.request.Request(url)
    if key:
        req.add_header("Authorization", f"Bearer {key}")
    try:
        with urlopen(req, timeout) as r:
            status, raw = r.status, r.read()
    except urllib.error.HTTPError as e:
        status, raw = e.code, e.read()
    except (urllib.error.URLError, OSError) as e:
        raise BenchError(f"cannot reach {url}: {getattr(e, 'reason', e)}")
    try:
        body = json.loads(raw)
    except ValueError:
        body = None
    return status, body if isinstance(body, dict) else None


def list_models(url, key=None, get=http_get):
    """The model ids `url` serves, or None when it has no models route (404)."""
    status, body = get(route(url, "models"), key)
    if status == 404:
        return None
    if status != 200 or body is None or not isinstance(body.get("data"), list):
        raise BenchError(f"{route(url, 'models')} answered {status} without a model list")
    return [m["id"] for m in body["data"] if isinstance(m, dict) and "id" in m]


def listing(profiles, get=http_get, env=None):
    """The `--list-models` lines: one per id per endpoint, `*` before an id a profile
    covers (its `id` or its `decide.model`)."""
    env = os.environ if env is None else env
    covered = {}
    for p in profiles:
        key = (p["url"], p["key_env"])
        ids = covered.setdefault(key, set())
        ids.add(p["id"])
        if p["decide"]:
            ids.add(p["decide"]["model"])
    lines = []
    for (url, key_env), ids in covered.items():
        if not url:
            raise BenchError("no endpoint: set ZETA_LLM_URL or `url` in the profile")
        found = list_models(url, env.get(key_env), get)
        if found is None:
            lines.append(f"no /v1/models route at {url}")
            continue
        lines += [f"{url} {'*' if i in ids else ' '} {i}" for i in found]
    return lines


# ---------------------------------------------------------------- the run plan


def plan(profiles, styles, cases, runs, kinds):
    """The blocks of a run, model-major. Each block is
    `{"model": profile or None, "ensure": id to load or None, "kind", "cells"}`; a decide
    block also has `"arm"`. A cell that cannot run carries `"na": reason`. The dsp arm
    is one block last, with no model."""
    agent_cases = [c["id"] for c in cases if c.get("kind", "agent") == "agent"]
    decide_cases = [c["id"] for c in cases if c.get("kind", "agent") == "decide"]
    blocks = []

    def add(profile, ensure, kind, cells, arm=None):
        if not cells:
            return
        if all("na" in c for c in cells):
            ensure = None
        block = {"model": profile, "ensure": ensure, "kind": kind, "cells": cells}
        if arm:
            block["arm"] = arm
        blocks.append(block)

    for p in profiles:
        if "agent" in kinds:
            why = p["skip"].get("agent")
            cells = [dict({"style": s["name"], "case": c, "runs": runs},
                          **({"na": why} if why else {}))
                     for s in styles for c in agent_cases]
            add(p, p["id"], "agent", cells)
        if "decide" in kinds:
            why = p["skip"].get("decide")
            chat = [dict({"arm": "chat", "case": c}, **({"na": why} if why else {}))
                    for c in decide_cases]
            add(p, p["id"], "decide", chat, "chat")
            why = why or (None if p["decide"] else NO_DECIDE)
            arm = [dict({"arm": "decide", "case": c}, **({"na": why} if why else {}))
                   for c in decide_cases]
            add(p, p["decide"]["model"] if p["decide"] else None, "decide", arm, "decide")
    if "decide" in kinds:
        add(None, None, "decide", [{"arm": "dsp", "case": c} for c in decide_cases], "dsp")
    return blocks


def ensure_sequence(blocks):
    """The model ids to ensure, in order, consecutive repeats collapsed."""
    out = []
    for b in blocks:
        if b["ensure"] is not None and (not out or out[-1] != b["ensure"]):
            out.append(b["ensure"])
    return out


def duration(blocks, timeout_s):
    """(cells that will run, worst-case seconds). Agent cells take `runs` runs of
    `timeout_s`; chat and decide-arm cells take 120 s each; dsp cells cost nothing."""
    cells, seconds = 0, 0
    for b in blocks:
        for c in b["cells"]:
            if "na" in c:
                continue
            cells += 1
            if b["kind"] == "agent":
                seconds += c["runs"] * timeout_s
            elif c["arm"] in ("chat", "decide"):
                seconds += DECIDE_CELL_S
    return cells, seconds


# ---------------------------------------------------------------- self-test


def self_test():
    """The pure helpers on canned input and a local HTTP server; returns the failures."""
    import tempfile
    from http.server import BaseHTTPRequestHandler, HTTPServer

    fails = 0

    def ok(name, cond, shown=""):
        nonlocal fails
        fails += not cond
        print(f"{'ok  ' if cond else 'FAIL'} {name}{': ' + str(shown) if shown else ''}")

    def raises(name, fn, arg, text):
        try:
            fn(arg)
        except BenchError as e:
            ok(name, text in str(e), e)
        else:
            ok(name, False, "no BenchError")

    env = {"ZETA_LLM_URL": "http://llm-host:8080"}
    load = lambda d: parse_profiles(d, env)  # noqa: E731
    two = load([{"id": "a"}, {"id": "b", "key_env": "K", "llm": {"thinking": True}}])
    ok("profiles: defaults", two[0]["key_env"] == "ZETA_LLM_KEY"
       and two[0]["url"] == "http://llm-host:8080" and two[0]["llm"]["thinking"] is False
       and two[0]["llm"]["max_tokens"] is None and two[0]["decide"] is None)
    ok("profiles: explicit values", two[1]["key_env"] == "K" and two[1]["llm"]["thinking"])
    raises("profiles: duplicate id", load, [{"id": "a"}, {"id": "a"}], "duplicate id a")
    raises("profiles: a secret field", load, [{"id": "a", "api_key": "x"}], "api_key")
    raises("profiles: a token field", load, [{"id": "a", "token": "x"}], "token")
    raises("profiles: bad protocol", load,
           [{"id": "a", "decide": {"protocol": "other", "model": "a"}}], "protocol")
    raises("profiles: unknown key", load, [{"id": "a", "colour": 1}], "colour")
    raises("profiles: unknown llm key", load, [{"id": "a", "llm": {"temp": 1}}], "temp")
    example = load_profiles(os.path.join(os.path.dirname(os.path.abspath(__file__)),
                                         "models.example.json"), env)
    ok("profiles: the example file loads", [p["id"] for p in example]
       == ["example-12b", "example-30b", "example-7b"] and example[2]["skip"]
       and example[1]["decide"]["model"] == "example-30b-decide")
    ok("profiles: the example's decide.path is a leaf",
       route(example[2]["url"], example[2]["decide"]["path"])
       == "http://llm-host:8081/v1/systemone", example[2]["decide"])
    bad = lambda name, entry, text: raises(  # noqa: E731
        "profiles: " + name, load, [dict({"id": "a"}, **entry)], text)
    bad("thinking must be a boolean", {"llm": {"thinking": "false"}}, "a: llm.thinking")
    bad("max_tokens a string", {"llm": {"max_tokens": "9"}}, "a: llm.max_tokens")
    bad("max_tokens a bool", {"llm": {"max_tokens": True}}, "a: llm.max_tokens")
    bad("max_tokens zero", {"llm": {"max_tokens": 0}}, "a: llm.max_tokens")
    bad("url not a string", {"url": 5}, "a: url")
    bad("key_env empty", {"key_env": ""}, "a: key_env")
    bad("decide.model not a string", {"decide": {"protocol": "decision", "model": 3}},
        "a: decide.model")
    bad("decide.path empty", {"decide": {"protocol": "decision", "path": ""}},
        "a: decide.path")
    leaf = lambda path: load([{"id": "a", "decide": {  # noqa: E731
        "protocol": "systemone", "path": path}}])[0]["decide"]["path"]
    ok("profiles: decide.path is a leaf under /v1",
       [leaf(p) for p in ("systemone-backend", "/systemone", "/v1/systemone", "v1/so2",
                          "//v1//so2")] == ["systemone-backend", "systemone", "systemone",
                                            "so2", "so2"],
       [leaf(p) for p in ("systemone-backend", "/systemone", "/v1/systemone", "v1/so2",
                          "//v1//so2")])
    for path in ("http://llm-host:8080/v1/systemone", "/v1/system one", "so\t2", "/v1/", "/"):
        bad(f"decide.path {path!r} refused", {"decide": {"protocol": "systemone",
                                                        "path": path}},
            "a: decide.path is a route under /v1")
    bad("skip kind typo", {"skip": {"agnt": "why"}}, "skip kind `agnt`")
    bad("skip reason not a string", {"skip": {"agent": True}}, "a: skip.agent")
    bad("skip reason empty", {"skip": {"decide": ""}}, "a: skip.decide")
    bad("skip not an object", {"skip": ["agent"]}, "a: skip")
    raises("profiles: id not a string", load, [{"id": 4}], "profile 1 has no id")
    raises("profiles: a profile id of .. names no directory", load, [{"id": ".."}],
           "cannot name a directory")
    raises("profiles: a profile id of . names no directory", load, [{"id": "."}],
           "cannot name a directory")
    ok("profiles: a model id with a slash is allowed (safe_name maps it)",
       load([{"id": "org/model"}])[0]["id"] == "org/model")
    ok("profiles: null optional fields", load([{"id": "a", "llm": {"max_tokens": None},
       "decide": {"protocol": "decision", "path": None}, "skip": None}])[0]["llm"]
       ["max_tokens"] is None)
    raises("profiles: not a list", load, {"id": "a"}, "list")
    raises("profiles: missing id", load, [{}], "no id")
    ok("single profile", single_profile({"ZETA_LLM_MODEL": "m"})[0]["id"] == "m")
    # styles
    ok("style: counts operations",
       check_style("# T\n## Rules\nr\n## Operations\n### a\nx\n### b\ny\n") == 2)
    ok("style: notes after Operations are not counted",
       check_style("# T\n## Operations\n### a\n## Rules\n### r\n## Extra\n### z\n") == 1)
    raises("style: lacks Rules", check_style, "# T\n## Operations\n### a\n", "## Rules")
    raises("style: lacks Operations", check_style, "# T\n## Rules\nr\n", "## Operations")
    with tempfile.TemporaryDirectory() as d:
        for n in ("terse.md", "alpha.md"):
            with open(os.path.join(d, n), "w") as f:
                f.write("## Rules\n## Operations\n### a\n")
        with open(os.path.join(d, "readme.txt"), "w") as f:
            f.write("x")
        st = load_styles(d)
        ok("styles: default first, then sorted", [s["name"] for s in st]
           == ["default", "alpha", "terse"] and st[0]["path"] is None, st[1]["notes"])
        with open(os.path.join(d, "default.md"), "w") as f:
            f.write("x")
        raises("styles: default.md refused", load_styles, d, "default.md")
        with open(os.path.join(d, "...md"), "w") as f:
            f.write("## Rules\n## Operations\n### a\n")
        raises("styles: a file named ...md (style name ..) is refused", load_styles, d,
               "cannot name a directory")
        os.remove(os.path.join(d, "...md"))
        with open(os.path.join(d, ".md"), "w") as f:
            f.write("## Rules\n## Operations\n### a\n")
        raises("styles: a file named .md (no style name) is refused", load_styles, d,
               "cannot name a directory")
        os.remove(os.path.join(d, ".md"))
        os.remove(os.path.join(d, "default.md"))
        with open(os.path.join(d, "binary.md"), "wb") as f:
            f.write(b"## Rules\n\xff\xfe\n")
        raises("styles: a file that is not UTF-8 names it", load_styles, d,
               "binary.md is not UTF-8 text")
        os.remove(os.path.join(d, "binary.md"))
        os.mkdir(os.path.join(d, "dir.md"))
        raises("styles: a style that cannot be read names it", load_styles, d,
               "cannot read style " + os.path.join(d, "dir.md"))
        os.rmdir(os.path.join(d, "dir.md"))
        path = os.path.join(d, "profiles.json")
        make_profiles(path, ["example-12b"])
        ok("make_profiles: writes starter profiles",
           load_profiles(path, env)[0]["id"] == "example-12b")
        raises("make_profiles: never over a file", lambda p: make_profiles(p, []), path,
               "exists")
    ok("styles: no directory", load_styles(None)[0]["name"] == "default")
    with tempfile.TemporaryDirectory() as d:
        os.makedirs(os.path.join(d, "work", "m"))
        ok("inside: a path under the root", inside(os.path.join(d, "work"),
           os.path.join(d, "work", "m", "x")) == os.path.join(d, "work", "m", "x"))
        for bad in (os.path.join(d, "work", ".."), os.path.join(d, "work"),
                    os.path.join(d, "work", "m", "..", "..", "etc")):
            try:
                inside(os.path.join(d, "work"), bad)
                ok(f"inside: {bad} refused", False)
            except BenchError as e:
                ok(f"inside: {bad} refused", "outside the scratch tree" in str(e), e)
    # ensure
    ok("ensure: the id is one argument",
       ensure_argv("swap --to {model}", "a b;rm") == ["swap", "--to", "a b;rm"])
    ok("ensure: inside an argument", ensure_argv("swap --to={model}", "m") == ["swap", "--to=m"])
    raises("ensure: unbalanced quote", lambda a: ensure_argv(*a), ("x '{model}", "m"),
           "--ensure-cmd")
    raises("ensure: needs {model}", lambda a: ensure_argv(*a), ("swap", "m"), "{model}")
    # routes
    ok("route: base", route("http://h:1", "models") == "http://h:1/v1/models")
    ok("route: slash", route("http://h:1/", "models") == "http://h:1/v1/models")
    ok("route: v1", route("http://h:1/v1", "models") == "http://h:1/v1/models")
    ok("route: chat route", route("http://h:1/v1/chat/completions", "decision")
       == "http://h:1/v1/decision")
    ok("route: a chat route without /v1 gets none",
       route("http://h:1/chat/completions", "models") == "http://h:1/models")
    ok("route: the chat leaf is the agent's endpoint",
       [route(u, "chat/completions") for u in ("http://h:1", "http://h:1/v1/",
                                               "http://h:1/chat/completions",
                                               "http://h:1/api/v1/chat/completions")]
       == ["http://h:1/v1/chat/completions", "http://h:1/v1/chat/completions",
           "http://h:1/chat/completions", "http://h:1/api/v1/chat/completions"])

    # listing against a local server
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append((self.path, self.headers.get("Authorization")))
            if self.path == "/v1/models":
                body = json.dumps({"data": [{"id": "example-12b"}, {"id": "other-7b"}]})
                self.send_response(200)
            else:
                body = "{}"
                self.send_response(404)
            self.end_headers()
            self.wfile.write(body.encode())

        def log_message(self, *a):
            pass

    server = HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    ok("list_models: ids", list_models(base, "k1") == ["example-12b", "other-7b"])
    ok("list_models: key sent as a header", seen[-1] == ("/v1/models", "Bearer k1"))
    ok("list_models: 404 is None", list_models(base + "/nowhere") is None)
    prof = parse_profiles([{"id": "example-12b", "url": base}], env)
    ok("listing: * marks covered ids",
       listing(prof) == [f"{base} * example-12b", f"{base}   other-7b"])
    ok("listing: no route", listing(parse_profiles([{"id": "x", "url": base + "/nowhere"}],
                                                   env)) == [f"no /v1/models route at {base}/nowhere"])

    # a redirect to another origin loses the key; one on the same origin keeps it
    class Redirect(BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append((self.path, self.headers.get("Authorization")))
            if self.path == "/v1/models":  # the target answers; the redirects do not loop
                body = json.dumps({"data": [{"id": "example-12b"}]}).encode()
                self.send_response(200)
                self.end_headers()
                self.wfile.write(body)
                return
            self.send_response(302)
            self.send_header("Location", base + "/v1/models" if self.path == "/away"
                             else "/v1/models")
            self.end_headers()

        def log_message(self, *a):
            pass

    hop = HTTPServer(("127.0.0.1", 0), Redirect)
    threading.Thread(target=hop.serve_forever, daemon=True).start()
    hop_url = f"http://127.0.0.1:{hop.server_address[1]}"
    del seen[:]
    status, _ = http_get(hop_url + "/away", "k2")
    ok("redirect: another origin gets no key", status == 200 and seen
       == [("/away", "Bearer k2"), ("/v1/models", None)], seen)
    del seen[:]
    status, _ = http_get(hop_url + "/here", "k3")
    ok("redirect: the same origin keeps the key",
       status == 200 and seen == [("/here", "Bearer k3"), ("/v1/models", "Bearer k3")], seen)
    hop.shutdown()
    hop.server_close()
    server.shutdown()
    server.server_close()
    try:
        http_get(base + "/v1/models", timeout=2)
    except BenchError as e:
        ok("http_get: unreachable is a BenchError", "cannot reach" in str(e))
    else:
        ok("http_get: unreachable is a BenchError", False)

    # the plan
    A = parse_profiles([{"id": "A", "decide": {"protocol": "decision", "model": "A-decide"}}],
                       env)[0]
    B = parse_profiles([{"id": "B", "skip": {"agent": "no tool calling"}}], env)[0]
    styles = [{"name": "default", "path": None, "notes": None},
              {"name": "terse", "path": "t.md", "notes": 1}]
    cases = [{"id": "agent1"}, {"id": "decide1", "kind": "decide"}]
    p = plan([A, B], styles, cases, 3, {"agent", "decide"})

    def cell(model, kind, arm=None):
        for b in p:
            if b["model"] and b["model"]["id"] == model and b["kind"] == kind \
                    and b.get("arm") == arm:
                return b["cells"][0]
        raise KeyError((model, kind, arm))

    ok("plan: ensure sequence", ensure_sequence(p) == ["A", "A-decide", "B"],
       ensure_sequence(p))
    ok("plan: agent cells per style", [c["style"] for c in p[0]["cells"]]
       == ["default", "terse"] and p[0]["cells"][0]["runs"] == 3)
    ok("plan: a skipped kind is na", cell("B", "agent")["na"] == "no tool calling")
    ok("plan: no decide block is na", cell("B", "decide", "decide")["na"] == NO_DECIDE)
    ok("plan: chat arm still runs", "na" not in cell("B", "decide", "chat"))
    ok("plan: one dsp block, last", sum(1 for b in p if b["model"] is None) == 1
       and p[-1]["model"] is None and p[-1]["arm"] == "dsp")
    ok("plan: kinds filter", [b["kind"] for b in plan([A], styles, cases, 1, {"agent"})]
       == ["agent"])
    ok("duration", duration(p, 100) == (2 * 1 + 1 + 1 + 1 + 1, 2 * 3 * 100 + 3 * 120),
       duration(p, 100))
    return fails


if __name__ == "__main__":
    with loopback_only() as tries:
        failed = self_test()
    if tries:
        print(f"self-test FAIL: {len(tries)} non-loopback request(s): {tries}")
    sys.exit(1 if failed or tries else 0)
