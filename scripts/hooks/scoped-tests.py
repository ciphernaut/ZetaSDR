#!/usr/bin/env python3
"""PreToolUse hook for Bash: keeps the expensive test runs for when they are asked for.

Denies, unless the command text contains ZETA_FULL_GATES=1:
  - `cargo test` with --workspace or --all;
  - the UI suite run whole: `cargo test ... --test ui` without ZETA_UI_ONLY, or
    `cargo test -p zeta` without `--skip ui_scenarios_pass_in_headless_chromium` and
    without a target selection (--test X, --lib, --bins, --doc, --bin X);
  - a bare `cargo test` (no -p/--package/--manifest-path) in a directory whose Cargo.toml
    has a [workspace] table (the input's cwd, moved by an earlier `cd` in the command);
  - `scripts/gates.sh --full`.
A command that runs a script file (`bash X`, `sh X`, `./X`, `X.sh`, `source X`) has the
file's text checked by the same rules; scripts/gates.sh itself is exempt (it guards --full).

Reads the tool input JSON on stdin. Fails open: bad input or any error allows the command.
"""
import json
import os
import re
import shlex
import sys

OVERRIDE = "ZETA_FULL_GATES=1"
MAX_SCRIPT = 200 * 1024
SKIP_UI = "ui_scenarios_pass_in_headless_chromium"
# Commands that only show or move text: a quoted `cargo test --workspace` in their
# arguments is not a run.
TEXT_ONLY = {"grep", "rg", "egrep", "fgrep", "echo", "printf", "cat", "git", "sed", "head",
             "tail", "awk", "less", "ls", "wc", "diff", "man", "tee", "gh"}

REASON = (
    "Blocked: {what}. The whole workspace and UI suites are for the end of a plan-sized "
    "feature, or when the operator asks. Instead: run scripts/gates.sh (scripts/gates.sh "
    "--dry-run shows its plan: only the touched crates' tests, fmt and clippy, plus the quick "
    "checks); for a page change name the scenarios with scripts/gates.sh --ui a,b (or "
    "ZETA_UI_ONLY=a,b cargo test -p zeta --test ui -- --nocapture); per fix run only its test "
    "and neighbours (cargo test -p <crate> --test <file> -- --exact <name>). If the operator "
    "has said to run the full suite, say so in the command: ZETA_FULL_GATES=1 <command>."
)


def deny(what: str) -> None:
    print(json.dumps({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": REASON.format(what=what),
        }
    }))
    sys.exit(0)


def segments(text: str):
    return [s for s in re.split(r"[;&|\n]+", text) if s.strip()]


def words(seg: str):
    try:
        return shlex.split(seg, comments=False, posix=True)
    except ValueError:
        return seg.split()


def is_workspace_root(d: str) -> bool:
    try:
        with open(os.path.join(d, "Cargo.toml"), encoding="utf-8", errors="replace") as f:
            return re.search(r"^\s*\[workspace\]", f.read(), re.M) is not None
    except OSError:
        return False


def violation(text: str, whole: str, cwd: str):
    """The first rule `text` breaks, or None. `whole` is the command it came from; `cwd`
    is the directory `text` starts in (a `cd` earlier in `text` moves it)."""
    ui_only = "ZETA_UI_ONLY" in whole or "ZETA_UI_ONLY" in text
    for seg in segments(text):
        w = words(seg)
        rest = [t for t in w if not re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", t)]
        if rest and os.path.basename(rest[0]) in TEXT_ONLY:
            continue
        if rest and rest[0] in ("cd", "pushd") and len(rest) > 1:
            cwd = os.path.normpath(os.path.join(cwd, os.path.expanduser(rest[1])))
            continue
        if re.search(r"scripts/gates\.sh\b", seg) and re.search(r"(?:^|\s)--full\b", seg):
            return "scripts/gates.sh --full"
        m = re.search(r"(?:^|\s)cargo\s+(?:\+\S+\s+)?test\b(.*)", seg)
        if not m:
            continue
        args = shlex_safe(m.group(1))
        if "--workspace" in args or "--all" in args:
            return "cargo test over the whole workspace"
        selects_pkg = any(
            a in ("-p", "--package", "--manifest-path")
            or a.startswith(("--package=", "--manifest-path="))
            for a in args
        )
        if not selects_pkg and is_workspace_root(cwd):
            return "a bare cargo test at the workspace root runs every member"
        tests = [args[i + 1] for i, a in enumerate(args[:-1]) if a == "--test"]
        tests += [a[len("--test="):] for a in args if a.startswith("--test=")]
        if "ui" in tests and not ui_only:
            return "the whole UI suite (cargo test --test ui without ZETA_UI_ONLY)"
        pkgs = [args[i + 1] for i, a in enumerate(args[:-1]) if a in ("-p", "--package")]
        pkgs += [a[len("--package="):] for a in args if a.startswith("--package=")]
        if "zeta" in pkgs and not ui_only and SKIP_UI not in m.group(1):
            selected = tests or any(a in ("--lib", "--bins", "--doc", "--bin") for a in args)
            if not selected:
                return "cargo test -p zeta runs the whole UI suite (no --skip %s)" % SKIP_UI
    return None


def shlex_safe(s: str):
    try:
        return shlex.split(s)
    except ValueError:
        return s.split()


def script_files(cmd: str, base: str):
    """Existing script files the command runs, resolved against `base`."""
    found = []
    for seg in segments(cmd):
        w = words(seg)
        w = [t for t in w if not re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", t)]
        cands = []
        for i, t in enumerate(w):
            if t in ("bash", "sh", "source", ".", "zsh", "dash") and i + 1 < len(w):
                nxt = [x for x in w[i + 1:] if not x.startswith("-")]
                if nxt:
                    cands.append(nxt[0])
            if t.startswith("./") or t.endswith(".sh"):
                cands.append(t)
        for c in cands:
            p = os.path.normpath(os.path.join(base, os.path.expanduser(c)))
            if p.endswith("scripts/gates.sh") or not os.path.isfile(p):
                continue
            try:
                if os.path.getsize(p) <= MAX_SCRIPT:
                    found.append(p)
            except OSError:
                pass
    return found


def main() -> None:
    try:
        data = json.load(sys.stdin)
        cmd = (data.get("tool_input") or {}).get("command") or ""
        if not isinstance(cmd, str) or OVERRIDE in cmd:
            return
        base = data.get("cwd") or os.environ.get("CLAUDE_PROJECT_DIR") or os.getcwd()
        what = violation(cmd, cmd, base)
        if what:
            deny(what)
        for p in script_files(cmd, base):
            with open(p, encoding="utf-8", errors="replace") as f:
                text = f.read()
            if OVERRIDE in text:
                continue
            what = violation(text, cmd, base)
            if what:
                deny("%s, in %s" % (what, p))
    except SystemExit:
        raise
    except Exception:
        return


main()
