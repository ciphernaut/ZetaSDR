#!/usr/bin/env bash
# Tests for scripts/doc-lint.py: each case builds a small directory of
# Markdown files and runs the lint on it from there.
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
lint="$here/../doc-lint.py"
if [ -n "${CLAUDE_JOB_DIR:-}" ]; then
  mkdir -p "$CLAUDE_JOB_DIR/tmp"
  base=$(mktemp -d "$CLAUDE_JOB_DIR/tmp/dlint-test.XXXXXX")
else
  base=$(mktemp -d "${TMPDIR:-/tmp}/dlint-test.XXXXXX")
fi
trap 'rm -rf "$base"' EXIT

fail() { echo "FAIL $1: $2" >&2; exit 1; }
pass() { echo "ok $1"; }

# dir NAME: a fresh directory in $base/NAME; prints its path.
dir() { mkdir -p "$base/$1"; echo "$base/$1"; }
# run DIR ARGS...: lints from DIR; sets out and rc.
run() {
  local d=$1
  shift
  out=$(cd "$d" && python3 -I "$lint" "$@" 2>&1)
  rc=$?
}
# words N: N filler words, "w1 w2 ..." (no banned word among them).
words() { local i s=""; for ((i = 1; i <= $1; i++)); do s="$s w"; done; echo "${s# }"; }
has() { case $out in *"$1"*) return 0 ;; *) return 1 ;; esac; }

long_sentence_found() {
  local d
  d=$(dir long)
  printf '%s\n' "# A" "" "Lead sentence here." "" "The $(words 25) end." >"$d/p.md"
  run "$d" p.md
  has "p.md:5: sentence-long" || fail long_sentence_found "$out"
  printf '%s\n' "# A" "" "Lead sentence here." "" "The $(words 23) end." >"$d/p.md"
  run "$d" p.md
  has "sentence-long" && fail long_sentence_found "25 words flagged: $out"
  has "doc-lint: 0 findings, 0 opt-outs" || fail long_sentence_found "$out"
  pass long_sentence_found
}

step_limit_is_20() {
  local d
  d=$(dir step)
  # "Set" + 18 filler words + "end." = 20 words: allowed.
  printf '%s\n' "# A" "" "Lead sentence here." "" "1. Set $(words 18) end." >"$d/p.md"
  run "$d" p.md
  has "step-long" && fail step_limit_is_20 "20 words flagged: $out"
  # 21 words: a finding.
  printf '%s\n' "# A" "" "Lead sentence here." "" "1. Set $(words 19) end." >"$d/p.md"
  run "$d" p.md
  has "p.md:5: step-long" || fail step_limit_is_20 "21 words: $out"
  pass step_limit_is_20
}

code_is_not_counted() {
  local d
  d=$(dir code)
  {
    printf '%s\n' "# A" "" "Lead sentence here." "" '```'
    echo "$(words 40) may"
    printf '%s\n' '```' "" "| a | b |" "|---|---|" "| $(words 40) | x |" "" "    $(words 40) may"
  } >"$d/p.md"
  run "$d" p.md
  has "doc-lint: 0 findings" || fail code_is_not_counted "$out"
  pass code_is_not_counted
}

banned_word() {
  local d
  d=$(dir word)
  printf '%s\n' "# A" "" "Lead sentence here." "" "The probe may fail." >"$d/p.md"
  run "$d" p.md
  has "p.md:5: word: may" || fail banned_word "$out"
  printf '%s\n' "# A" "" "Lead sentence here." "" 'Set `may` to one.' >"$d/p.md"
  run "$d" p.md
  has "word" && fail banned_word "inline code flagged: $out"
  pass banned_word
}

plan_number() {
  local d
  d=$(dir plan)
  printf '%s\n' "# A" "" "Lead sentence here." "" "This came with plan 42 of the build." >"$d/p.md"
  run "$d" p.md
  has "p.md:5: word: plan 42" || fail plan_number "$out"
  printf '%s\n' "# A" "" "Lead sentence here." "" "The channel plan has four rows." >"$d/p.md"
  run "$d" p.md
  has "word" && fail plan_number "a channel plan was flagged: $out"
  pass plan_number
}

opt_out_needs_reason() {
  local d
  d=$(dir optout)
  printf '%s\n' "# A" "" "Lead sentence here." "" \
    "<!-- lint: allow may — quoted from the driver's error message -->" \
    "The probe may fail." >"$d/p.md"
  run "$d" p.md
  has "word" && fail opt_out_needs_reason "a reasoned opt-out did not hold: $out"
  has "doc-lint: 0 findings, 1 opt-outs" || fail opt_out_needs_reason "$out"
  printf '%s\n' "# A" "" "Lead sentence here." "" \
    "<!-- lint: allow may -->" \
    "The probe may fail." >"$d/p.md"
  run "$d" p.md
  has "p.md:5: opt-out" || fail opt_out_needs_reason "no finding for the bare opt-out: $out"
  has "p.md:6: word: may" || fail opt_out_needs_reason "a bare opt-out held: $out"
  pass opt_out_needs_reason
}

contributor_page_exempt() {
  local d
  d=$(dir contrib)
  printf '%s\n' "# A" "" "Lead sentence here." "" "UAT checks the plan 42 work." >"$d/AGENTS.md"
  run "$d" AGENTS.md
  has "word" && fail contributor_page_exempt "$out"
  printf '%s\n' "# A" "" "Lead sentence here." "" "The $(words 30) end." >"$d/AGENTS.md"
  run "$d" AGENTS.md
  has "AGENTS.md:5: sentence-long" || fail contributor_page_exempt "sentence rule skipped: $out"
  cp "$d/AGENTS.md" "$d/OTHER.md"
  printf '%s\n' "# A" "" "Lead sentence here." "" "UAT checks it." >"$d/OTHER.md"
  run "$d" OTHER.md
  has "OTHER.md:5: word: UAT" || fail contributor_page_exempt "$out"
  pass contributor_page_exempt
}

strict_exits_1() {
  local d
  d=$(dir strict)
  printf '%s\n' "# A" "" "Lead sentence here." "" "The probe may fail." >"$d/p.md"
  run "$d" --strict p.md
  [ $rc -eq 1 ] || fail strict_exits_1 "rc=$rc $out"
  printf '%s\n' "# A" "" "Lead sentence here." "" "The probe can fail." >"$d/p.md"
  run "$d" --strict p.md
  [ $rc -eq 0 ] || fail strict_exits_1 "clean page: rc=$rc $out"
  pass strict_exits_1
}

report_exits_0() {
  local d
  d=$(dir report)
  printf '%s\n' "# A" "" "Lead sentence here." "" "The probe may fail." >"$d/p.md"
  run "$d" p.md
  [ $rc -eq 0 ] || fail report_exits_0 "rc=$rc $out"
  has "doc-lint: 1 findings, 0 opt-outs" || fail report_exits_0 "$out"
  pass report_exits_0
}

lead_missing() {
  local d
  d=$(dir lead)
  printf '%s\n' "# A" "" "## B" "" "Text." >"$d/p.md"
  run "$d" p.md
  has "p.md:" && has "lead-missing" || fail lead_missing "$out"
  printf '%s\n' "# A" "" "Lead here." >"$d/p.md"
  run "$d" p.md
  has "lead-missing" && fail lead_missing "a page with a lead: $out"
  pass lead_missing
}

lead_skips_comments_and_status_line() {
  local d
  d=$(dir leadskip)
  printf '%s\n' "<!-- generated -->" "# A" "" "<!-- more -->" "" "Lead here." >"$d/p.md"
  run "$d" p.md
  has "lead-missing" && fail lead_skips_comments_and_status_line "comment: $out"
  printf '%s\n' "# A" "" "Verified: live radio" "" "Lead here." >"$d/p.md"
  run "$d" p.md
  has "lead-missing" && fail lead_skips_comments_and_status_line "status: $out"
  printf '%s\n' "# A" "" "Verified: live radio" "" "## B" >"$d/p.md"
  run "$d" p.md
  has "lead-missing" || fail lead_skips_comments_and_status_line "status only: $out"
  pass lead_skips_comments_and_status_line
}

sentence_ends_before_a_link() {
  local d
  d=$(dir link)
  printf '%s\n' "# A" "" "Lead here." "" "The $(words 20) end. [See the page](x.md) for $(words 20) more." >"$d/p.md"
  run "$d" p.md
  has "sentence-long" && fail sentence_ends_before_a_link "$out"
  has "doc-lint: 0 findings" || fail sentence_ends_before_a_link "$out"
  pass sentence_ends_before_a_link
}

paragraph_long() {
  local d
  d=$(dir para)
  printf '%s\n' "# A" "" "Lead here." "" "One. Two. Three. Four. Five. Six. Seven." >"$d/p.md"
  run "$d" p.md
  has "p.md:5: paragraph-long" || fail paragraph_long "$out"
  printf '%s\n' "# A" "" "Lead here." "" "One. Two. Three. Four. Five. Six." >"$d/p.md"
  run "$d" p.md
  has "paragraph-long" && fail paragraph_long "six flagged: $out"
  pass paragraph_long
}

not_in_summary() {
  local d
  d=$(dir summary)
  mkdir -p "$d/docs"
  printf '%s\n' "# A" "" "Lead here." >"$d/docs/in.md"
  printf '%s\n' "# B" "" "Lead here." >"$d/docs/out.md"
  run "$d" docs/in.md docs/out.md
  has "not-in-summary" && fail not_in_summary "no SUMMARY.md, rule must be off: $out"
  printf '%s\n' "# Summary" "" "- [A](in.md)" >"$d/docs/SUMMARY.md"
  run "$d" docs/in.md docs/out.md
  has "docs/out.md:1: not-in-summary" || fail not_in_summary "$out"
  has "docs/in.md:1: not-in-summary" && fail not_in_summary "listed page flagged: $out"
  pass not_in_summary
}

default_scope_skips_excluded() {
  local d
  d=$(dir scope)
  mkdir -p "$d/docs/superpowers" "$d/docs/uat"
  printf '%s\n' "# A" "" "The probe may fail." >"$d/README.md"
  printf '%s\n' "# A" "" "The probe may fail." >"$d/UAT.md"
  printf '%s\n' "# A" "" "The probe may fail." >"$d/docs/superpowers/x.md"
  printf '%s\n' "# A" "" "The probe may fail." >"$d/docs/uat/x.md"
  run "$d"
  has "README.md:3: word: may" || fail default_scope_skips_excluded "$out"
  has "UAT.md" && fail default_scope_skips_excluded "$out"
  has "superpowers" && fail default_scope_skips_excluded "$out"
  has "docs/uat" && fail default_scope_skips_excluded "$out"
  pass default_scope_skips_excluded
}

long_sentence_found
step_limit_is_20
code_is_not_counted
banned_word
plan_number
opt_out_needs_reason
contributor_page_exempt
strict_exits_1
report_exits_0
lead_missing
lead_skips_comments_and_status_line
sentence_ends_before_a_link
paragraph_long
not_in_summary
default_scope_skips_excluded
echo "all doc-lint tests passed"
