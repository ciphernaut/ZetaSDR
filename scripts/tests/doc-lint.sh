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

# PENDING names no page today, so this case lints with a copy of the script whose PENDING
# names one temporary page.
pending_page_does_not_fail_strict() {
  local d copy
  d=$(dir pending)
  copy="$base/doc-lint-pending.py"
  python3 -I -c '
import re, sys
text = open(sys.argv[1], encoding="utf-8").read()
new, n = re.subn(r"^PENDING = \[.*?\]$", "PENDING = [\"pending.md\"]", text, count=1, flags=re.M | re.S)
open(sys.argv[2], "w", encoding="utf-8").write(new)
sys.exit(0 if n == 1 else 1)
' "$lint" "$copy" || fail pending_page_does_not_fail_strict "no PENDING line to override"
  printf '%s\n' "# A" "" "Lead sentence here." "" "The probe may fail." >"$d/pending.md"
  out=$(cd "$d" && python3 -I "$copy" --strict pending.md 2>&1)
  rc=$?
  [ $rc -eq 0 ] || fail pending_page_does_not_fail_strict "a pending page failed: rc=$rc $out"
  has "pending.md:5: word: may" || fail pending_page_does_not_fail_strict "not reported: $out"
  cp "$d/pending.md" "$d/p.md"
  out=$(cd "$d" && python3 -I "$copy" --strict pending.md p.md 2>&1)
  rc=$?
  [ $rc -eq 1 ] || fail pending_page_does_not_fail_strict "other page passed: rc=$rc $out"
  # The real script has no pending page: the same page fails --strict there.
  run "$d" --strict pending.md
  [ $rc -eq 1 ] || fail pending_page_does_not_fail_strict "the real PENDING let it pass: rc=$rc $out"
  pass pending_page_does_not_fail_strict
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

step_rules_apply_to_the_first_sentence() {
  local d
  d=$(dir stepfirst)
  printf '%s\n' "# A" "" "Lead sentence here." "" "1. Set $(words 10) end. Then $(words 13) end." >"$d/p.md"
  run "$d" p.md
  has "doc-lint: 0 findings" || fail step_rules_apply_to_the_first_sentence "12 + 15 words: $out"
  printf '%s\n' "# A" "" "Lead sentence here." "" "1. Set $(words 19) end. Ok." >"$d/p.md"
  run "$d" p.md
  has "p.md:5: step-long" || fail step_rules_apply_to_the_first_sentence "21-word first: $out"
  printf '%s\n' "# A" "" "Lead sentence here." "" "1. Set it. Then $(words 24) end." >"$d/p.md"
  run "$d" p.md
  has "p.md:5: sentence-long" || fail step_rules_apply_to_the_first_sentence "26-word second: $out"
  has "step-long" && fail step_rules_apply_to_the_first_sentence "$out"
  pass step_rules_apply_to_the_first_sentence
}

real_link_ends_a_sentence() {
  local d
  d=$(dir reallink)
  printf '%s\n' "# A" "" "Lead here." "" "See the docs. [next one](y.md) goes on. Also see CODE. [more](z.md) here. A. B. C." >"$d/p.md"
  run "$d" p.md
  has "paragraph-long" || fail real_link_ends_a_sentence "links did not split: $out"
  pass real_link_ends_a_sentence
}

field_craft_needs_no_lead() {
  local d
  d=$(dir fragment)
  mkdir -p "$d/docs/agents"
  printf '%s\n' "## Section" "" "Text here." >"$d/docs/agents/field-craft.md"
  run "$d" docs/agents/field-craft.md
  has "lead-missing" && fail field_craft_needs_no_lead "$out"
  cp "$d/docs/agents/field-craft.md" "$d/other.md"
  run "$d" other.md
  has "lead-missing" || fail field_craft_needs_no_lead "other pages still need one: $out"
  pass field_craft_needs_no_lead
}

abbreviations_do_not_split() {
  local d
  d=$(dir abbrev)
  printf '%s\n' "# A" "" "Lead here." "" "Dr. Smith went to St. Kilda, approx. ten km, Fig. 3 shows it, No. 5 too. Mr. X said so." >"$d/p.md"
  run "$d" p.md
  has "doc-lint: 0 findings" || fail abbreviations_do_not_split "$out"
  printf '%s\n' "# A" "" "Lead here." "" "Dr. Smith went there. One. Two. Three. Four. Five. Six." >"$d/p.md"
  run "$d" p.md
  has "(limit 6)" && has "7 sentences" || fail abbreviations_do_not_split "Dr. split: $out"
  pass abbreviations_do_not_split
}

snake_case_survives_emphasis() {
  local d
  d=$(dir snake)
  printf '%s\n' "# A" "" "Lead here." "" "Use foo_bar and baz_qux so you may go." >"$d/p.md"
  run "$d" p.md
  has "word: may" || fail snake_case_survives_emphasis "$out"
  printf '%s\n' "# A" "" "Lead here." "" "Set speech_level_just_so to one." >"$d/p.md"
  run "$d" p.md
  has "word" && fail snake_case_survives_emphasis "snake_case mangled: $out"
  pass snake_case_survives_emphasis
}

fenced_opt_out_is_not_counted() {
  local d
  d=$(dir fencedopt)
  {
    printf '%s\n' "# A" "" "Lead here." "" '```markdown'
    echo "<!-- lint: allow may — an example -->"
    printf '%s\n' '```'
  } >"$d/p.md"
  run "$d" p.md
  has "doc-lint: 0 findings, 0 opt-outs" || fail fenced_opt_out_is_not_counted "$out"
  pass fenced_opt_out_is_not_counted
}

month_may_is_not_a_word() {
  local d
  d=$(dir month)
  printf '%s\n' "# A" "" "Lead here." "" "Released on 4 May and May 2026 alike." >"$d/p.md"
  run "$d" p.md
  has "word" && fail month_may_is_not_a_word "$out"
  printf '%s\n' "# A" "" "Lead here." "" "May the probe fail." >"$d/p.md"
  run "$d" p.md
  has "p.md:5: word: may" || fail month_may_is_not_a_word "$out"
  pass month_may_is_not_a_word
}

long_sentence_found
step_limit_is_20
code_is_not_counted
banned_word
plan_number
opt_out_needs_reason
contributor_page_exempt
strict_exits_1
pending_page_does_not_fail_strict
report_exits_0
lead_missing
lead_skips_comments_and_status_line
sentence_ends_before_a_link
paragraph_long
not_in_summary
default_scope_skips_excluded
step_rules_apply_to_the_first_sentence
real_link_ends_a_sentence
field_craft_needs_no_lead
abbreviations_do_not_split
snake_case_survives_emphasis
fenced_opt_out_is_not_counted
month_may_is_not_a_word
echo "all doc-lint tests passed"
