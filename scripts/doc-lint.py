#!/usr/bin/env python3
"""Doc lint: enforces the style rules of docs/style.md on the user pages.

Usage: python3 -I scripts/doc-lint.py [--strict] [PATH ...]

No paths: the built-in scope (SCOPE minus EXCLUDE), read from the current
directory. Output: one line per finding, `path:line: <rule>: <detail>`, then
a count line. Exit 0, or with --strict exit 1 on any finding outside PENDING.

Opt-out: `<!-- lint: allow <rule-or-word> — <reason> -->` on the line before
the finding. An opt-out without a reason is itself a finding.
"""
import glob
import os
import re
import sys
from fnmatch import fnmatch

# The in-scope pages of spec section 3, plus the generated OPERATING.md.
# Globs; a missing file is not an error.
SCOPE = [
    "README.md", "GOVERNANCE.md", "SECURITY.md",
    "AGENTS.md", "CONTRIBUTING.md", "ROADMAP.md", "OPERATING.md",
    "docs/**/*.md",
    "handlers/README.md", "sets/README.md", "registers/README.md",
    "deploy/**/README.md", "sdk/python/README.md", "examples/python/README.md",
]
# Never restyled: kept in their own form.
EXCLUDE = [
    "UAT.md", "TODO.md", "CHANGELOG.md", "CODE_OF_CONDUCT.md",
    "docs/superpowers/**", "docs/research/**", "docs/uat/**",
    "themes/*/FONTS.md",
]
# Contributor pages: the sentence rules apply, the word list does not.
CONTRIBUTOR = ["AGENTS.md", "ROADMAP.md", "CONTRIBUTING.md"]
# Pages reported but never failing --strict, until their rewrite: field craft in Task 17,
# OPERATING.md and modes.md (generated from the mode rows' notes) in Task 19, which empties it.
PENDING = ["OPERATING.md", "docs/reference/modes.md", "docs/agents/field-craft.md"]
# Fragments that another page includes: no H1 or lead of their own.
LEAD_EXEMPT = ["docs/agents/field-craft.md"]

STEP_WORDS = 20
SENTENCE_WORDS = 25
PARAGRAPH_SENTENCES = 6

WORDS = [
    ("may", r"(?<!\d )\b(?:may|May(?!\s+\d))\b"),
    ("simply", r"\bsimply\b"),
    ("just", r"\bjust\b"),
    ("easy", r"\beasy\b"),
    ("easily", r"\beasily\b"),
    ("obviously", r"\bobviously\b"),
    ("note that", r"\bnote\s+that\b"),
    ("please", r"\bplease\b"),
    ("etc.", r"\betc\."),
    ("plan", r"\bplans?\s+\d+\b"),
    ("UAT", r"\bUAT\b"),
    ("(my call)", r"\(my call\)"),
    ("not run live", r"\bnot run live\b"),
    ("not verified", r"\bnot verified\b"),
    ("to decide", r"\bto decide\b"),
]
WORD_RES = [(n, re.compile(p, 0 if n in ("UAT", "may") else re.I)) for n, p in WORDS]

FENCE = re.compile(r"^\s*(`{3,}|~{3,})")
HEADING = re.compile(r"^\s{0,3}#{1,6}\s")
LIST_ITEM = re.compile(r"^(\s*)([-*+]|\d+[.)])\s+(.*)$")
ORDERED = re.compile(r"^\d+[.)]$")
OPTOUT = re.compile(r"<!--\s*lint:\s*allow\b(.*?)-->", re.S)
COMMENT = re.compile(r"<!--.*?-->")
ABBREV = re.compile(r"\b(e\.g|i\.e|vs|cf|etc|approx|Dr|Mr|Mrs|Ms|St|No|Fig)\.")


def clean(text):
    """Inline code to one token, links to their text, markup away."""
    text = re.sub(r"(`+)(.+?)\1", "CODE", text, flags=re.S)
    text = re.sub(r"!\[[^\]]*\]\([^)]*\)", " ", text)
    # \x01 marks where a link starts, so a sentence can end before a link.
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", "\x01\\1", text)
    text = re.sub(r"\[([^\]]*)\]\[[^\]]*\]", "\x01\\1", text)
    text = re.sub(r"<https?://[^>]*>|https?://\S+", "URL", text)
    text = re.sub(r"</?[A-Za-z][^>]*>", " ", text)
    text = re.sub(r"(?<!\w)[*_]{1,3}(\S(?:.*?\S)?)[*_]{1,3}(?!\w)", r"\1", text)
    return re.sub(r"\s+", " ", text).strip()


def sentences(text):
    """Split at ./!/? followed by whitespace and a capital, ( or [."""
    text = ABBREV.sub(lambda m: m.group(0).replace(".", "\x00"), text)
    parts = re.split(r"(?<=[.!?])\s+(?=[A-Z(\[\x01])", text)
    return [p.replace("\x00", ".").replace("\x01", "") for p in parts if p.strip()]


def nwords(s):
    return sum(1 for w in s.split() if re.search(r"[A-Za-z0-9]", w))


def unfenced(text):
    """The text with fenced code blanked out (newlines kept)."""
    out = []
    fence = None
    for line in text.split("\n"):
        m = FENCE.match(line)
        if fence:
            if m and m.group(1)[0] == fence[0] and len(m.group(1)) >= len(fence) \
                    and not line.strip().strip(fence[0]):
                fence = None
            out.append("")
        elif m:
            fence = m.group(1)
            out.append("")
        else:
            out.append(line)
    return "\n".join(out)


def parse(lines):
    """Blocks of prose: dict(kind, line, lines=[(no, text)]).

    kinds: heading, table, para, item, ostep (an ordered-list item).
    Fences, indented code and HTML comments are dropped.
    """
    blocks = []
    cur = None
    fence = None
    in_comment = False
    in_list = False

    def flush():
        nonlocal cur
        if cur:
            blocks.append(cur)
        cur = None

    for no, raw in enumerate(lines, 1):
        line = raw.rstrip("\n")
        if in_comment:
            if "-->" in line:
                in_comment = False
            continue
        if fence:
            m = FENCE.match(line)
            if m and m.group(1)[0] == fence[0] and len(m.group(1)) >= len(fence) \
                    and not line.strip().strip(fence[0]):
                fence = None
            continue
        m = FENCE.match(line)
        if m:
            flush()
            fence = m.group(1)
            continue
        if not line.strip():
            flush()
            continue
        s = line.strip()
        if s.startswith("<!--") and "-->" not in s:
            in_comment = True
            continue
        s = COMMENT.sub("", s).strip()
        if not s:
            continue
        line = s if not line.startswith((" ", "\t")) else line
        indent = len(raw) - len(raw.lstrip())
        if HEADING.match(raw):
            flush()
            blocks.append({"kind": "heading", "line": no, "lines": [(no, s)]})
            in_list = False
            continue
        if s.startswith("|"):
            if cur and cur["kind"] != "table":
                flush()
            if not cur:
                cur = {"kind": "table", "line": no, "lines": []}
            cur["lines"].append((no, s))
            continue
        quoted = re.match(r"^\s*>+\s?(.*)$", raw)
        li = None
        if quoted:
            s = quoted.group(1).strip()
            indent = 0
            if not s or re.fullmatch(r"\[![A-Z]+\]", s):
                flush()
                continue
        else:
            li = LIST_ITEM.match(raw)
        if li and (indent < 4 or in_list):
            flush()
            ordered = bool(ORDERED.match(li.group(2)))
            cur = {"kind": "ostep" if ordered else "item", "line": no,
                   "lines": [(no, COMMENT.sub("", li.group(3)).strip())]}
            in_list = True
            continue
        if indent >= 4 and not cur and not in_list:
            continue  # indented code
        if indent == 0 and not cur:
            in_list = False
        if cur and cur["kind"] == "table":
            flush()
        if not cur:
            cur = {"kind": "para", "line": no, "lines": []}
        cur["lines"].append((no, s))
    flush()
    return blocks


def lint(path, root):
    rel = os.path.relpath(path, root).replace(os.sep, "/")
    try:
        text = open(path, encoding="utf-8").read()
    except OSError as e:
        return [(rel, 1, "read", str(e))], 0
    findings = []
    optouts = []  # (line, key)
    n_opt = 0
    for m in OPTOUT.finditer(unfenced(text)):
        line = text.count("\n", 0, m.start()) + 1
        parts = re.split(r"\s+(?:—|–|--)\s+", m.group(1).strip(), maxsplit=1)
        key = parts[0].strip()
        if len(parts) < 2 or not parts[1].strip() or not key:
            findings.append((rel, line, "opt-out",
                             "an opt-out needs a reason: <!-- lint: allow <word> — <reason> -->"))
        else:
            n_opt += 1
            optouts.append((line, key.lower()))

    def add(start, line, rule, detail):
        for ol, key in optouts:
            if ol + 1 in (start, line) and (key == rule or detail.lower().startswith(key)):
                return
        findings.append((rel, line, rule, detail))

    contributor = rel in CONTRIBUTOR
    blocks = parse(text.splitlines())

    # Lead: the first paragraph after the H1. The parser drops comments; a
    # recipe's `Verified:` status line is skipped here.
    if rel in LEAD_EXEMPT:
        pass
    elif not blocks or blocks[0]["kind"] != "heading" or not re.match(r"^#\s", blocks[0]["lines"][0][1]):
        findings.append((rel, blocks[0]["line"] if blocks else 1, "lead-missing",
                         "the page does not open with an H1"))
    else:
        lead = None
        for b in blocks[1:]:
            if b["kind"] == "para" and b["lines"][0][1].startswith("Verified:"):
                continue
            lead = b
            break
        if lead is None or lead["kind"] != "para":
            add(blocks[0]["line"] + 1, lead["line"] if lead else blocks[0]["line"],
                "lead-missing", "no lead paragraph under the H1")

    for b in blocks:
        txt = clean(" ".join(t for _, t in b["lines"]))
        plain = txt.replace("\x01", "")
        if b["kind"] in ("para", "item", "ostep"):
            sents = sentences(txt)
            for i, s in enumerate(sents):
                n = nwords(s)
                if b["kind"] == "ostep" and i == 0:
                    if n > STEP_WORDS:
                        add(b["line"], b["line"], "step-long", f"{n} words (limit {STEP_WORDS})")
                elif n > SENTENCE_WORDS:
                    add(b["line"], b["line"], "sentence-long",
                        f"{n} words (limit {SENTENCE_WORDS}): {s[:50]}")
            if len(sents) > PARAGRAPH_SENTENCES:
                add(b["line"], b["line"], "paragraph-long",
                    f"{len(sents)} sentences (limit {PARAGRAPH_SENTENCES})")
        if contributor:
            continue
        for name, rx in WORD_RES:
            m = rx.search(plain)
            if not m:
                continue
            line = next((no for no, t in b["lines"] if rx.search(clean(t).replace("\x01", ""))), b["line"])
            add(b["line"], line, "word", m.group(0).lower() if name == "plan" else name)
    return findings, n_opt


def summary_missing(paths, root):
    """Pages of docs/ that docs/SUMMARY.md does not list (when it exists)."""
    sm = os.path.join(root, "docs", "SUMMARY.md")
    if not os.path.exists(sm):
        return []
    listed = set()
    for m in re.finditer(r"\]\(([^)#\s]+)", open(sm, encoding="utf-8").read()):
        listed.add(os.path.normpath(os.path.join("docs", m.group(1))).replace(os.sep, "/"))
    out = []
    for p in paths:
        rel = os.path.relpath(p, root).replace(os.sep, "/")
        if rel.startswith("docs/") and rel != "docs/SUMMARY.md" and rel not in listed:
            out.append((rel, 1, "not-in-summary", "docs/SUMMARY.md does not list this page"))
    return out


def default_paths(root):
    found = set()
    for pat in SCOPE:
        for p in glob.glob(os.path.join(root, pat), recursive=True):
            if os.path.isfile(p):
                found.add(os.path.relpath(p, root).replace(os.sep, "/"))
    return sorted(r for r in found if not any(fnmatch(r, e) for e in EXCLUDE))


def main(argv):
    strict = "--strict" in argv
    args = [a for a in argv if a != "--strict"]
    root = os.getcwd()
    paths = [os.path.join(root, p) for p in (args or default_paths(root))]
    findings = []
    opts = 0
    for p in paths:
        f, n = lint(p, root)
        findings += f
        opts += n
    findings += summary_missing(paths, root)
    findings.sort(key=lambda f: (f[0], f[1]))
    for rel, line, rule, detail in findings:
        print(f"{rel}:{line}: {rule}: {detail}")
    print(f"doc-lint: {len(findings)} findings, {opts} opt-outs")
    failing = [f for f in findings if f[0] not in PENDING]
    return 1 if strict and failing else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
