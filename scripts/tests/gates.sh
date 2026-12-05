#!/usr/bin/env bash
# Tests for scripts/gates.sh: the --dry-run plan for synthetic changed-path lists
# (injected with ZETA_GATES_CHANGED) and the --full refusal. Nothing here runs cargo
# tests; every case is a dry run or a refusal.
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
gates="$here/../gates.sh"
fails=0

fail() { echo "FAIL $1: $2" >&2; fails=$((fails + 1)); }
ok() { echo "ok $1"; }

# plan NAME CHANGED [ARGS...]: dry run for the changed list; sets out and rc.
plan() {
  local changed=$1; shift
  out=$(ZETA_GATES_CHANGED=$changed bash "$gates" --dry-run "$@" 2>&1)
  rc=$?
}
has() { # NAME PATTERN
  grep -qF -- "$2" <<<"$out" && ok "$1" || fail "$1" "missing: $2 in: $out"
}
lacks() { # NAME PATTERN
  grep -qF -- "$2" <<<"$out" && fail "$1" "unexpected: $2 in: $out" || ok "$1"
}

# docs only: the quick checks and nothing else.
plan 'docs/how-to/scan-a-span.md
README.md'
[ $rc -eq 0 ] && ok docs-rc || fail docs-rc "rc=$rc"
has docs-guide "PLAN operating-guide: cargo run -q -p zeta -- operating-guide --check"
has docs-skill "operating-guide --skill --check"
has docs-modes "PLAN modes-page: cargo run -q -p zeta -- operating-guide --page modes --check"
has docs-errors "PLAN errors-page: cargo run -q -p zeta -- operating-guide --page errors --check"
has docs-public "PLAN public-check: bash scripts/public-check.sh"
has docs-links "PLAN doc-links: bash scripts/check-doc-links.sh"
lacks docs-no-test "cargo test"
lacks docs-no-clippy "cargo clippy"
lacks docs-no-fmt "cargo fmt"
lacks docs-no-render "diagrams-render"

# a diagram change adds the diagrams' check and their render check.
plan 'docs/diagrams/overview.py'
has diagrams-check "PLAN diagrams: python3 docs/diagrams/build.py --check"
has diagrams-render "PLAN diagrams-render: bash -c"
has diagrams-render-cmd "render_check.py"
has diagrams-render-skip "gate skipped: uv not found"

# a core change with a page change: tests with features, fmt, clippy; no scenario without --ui.
plan 'crates/zeta-core/src/node/mod.rs
crates/zeta-ui/static/app.js
crates/zeta-agent/src/lib.rs'
has core-test "PLAN test:zeta-core: cargo test -p zeta-core --features test-fixtures --no-fail-fast -- --skip ui_scenarios_pass_in_headless_chromium"
has agent-features "cargo test -p zeta-agent --features test-fake"
has ui-crate "PLAN test:zeta-ui:"
has core-fmt "cargo fmt -p zeta-core -- --check"
has clippy "cargo clippy -p zeta-core -p zeta-ui -p zeta-agent --all-targets --all-features -- -D warnings"
has ui-note "no UI scenarios ran"
lacks no-ui-run "ZETA_UI_ONLY"
lacks no-workspace "--workspace"

plan 'crates/zeta-core/src/lib.rs
crates/zeta-ui/static/app.js' --ui scenario_login_and_tabs,theme_switch
has ui-only "ZETA_UI_ONLY=scenario_login_and_tabs,theme_switch cargo test -p zeta --test ui -- --nocapture"
lacks ui-no-note "no UI scenarios ran"

# --ui with no page change runs none.
plan 'crates/zeta-core/src/lib.rs' --ui theme_switch
lacks ui-unneeded "ZETA_UI_ONLY"

# dsp needs test-fixtures; the soapy driver is skipped with a note; a crate named zeta
# never runs the whole UI test.
plan 'crates/zeta-dsp/src/lib.rs
crates/zeta-source-soapy-driver/src/lib.rs
crates/zeta/src/main.rs'
has dsp-features "cargo test -p zeta-dsp --features test-fixtures"
has soapy-note "note: skipped crates/zeta-source-soapy-driver"
lacks soapy-no-gate "-p zeta-source-soapy-driver"
has zeta-skip "cargo test -p zeta --no-fail-fast -- --skip ui_scenarios_pass_in_headless_chromium"

# untracked and uncommitted work is part of the list when git supplies it: the default path
# runs without the injected list and must still plan only quick checks or crates.
out=$(bash "$gates" --dry-run 2>&1); rc=$?
[ $rc -eq 0 ] && grep -q "PLAN doc-links" <<<"$out" && ok git-diff-plan || fail git-diff-plan "rc=$rc out=$out"

# --full refuses without the environment variable, and says why.
out=$(env -u ZETA_FULL_GATES bash "$gates" --full 2>&1); rc=$?
[ $rc -ne 0 ] && ok full-refused-rc || fail full-refused-rc "rc=$rc"
grep -q "plan-sized" <<<"$out" && grep -q "operator asks" <<<"$out" && grep -q "ZETA_FULL_GATES=1" <<<"$out" \
  && ok full-refused-msg || fail full-refused-msg "$out"
out=$(env -u ZETA_FULL_GATES bash "$gates" --full --dry-run 2>&1); rc=$?
[ $rc -ne 0 ] && ok full-dry-refused || fail full-dry-refused "rc=$rc"

# With it, the plan is what CI runs.
out=$(ZETA_FULL_GATES=1 bash "$gates" --full --dry-run 2>&1); rc=$?
[ $rc -eq 0 ] && ok full-plan-rc || fail full-plan-rc "rc=$rc"
has full-clippy "cargo clippy --workspace --all-targets --all-features -- -D warnings"
has full-test "cargo test --workspace --no-fail-fast -- --skip ui_scenarios_pass_in_headless_chromium"
has full-ui "PLAN ui-full: cargo test -p zeta --test ui -- --nocapture"
lacks full-no-render "diagrams-render"

# Bad arguments.
out=$(bash "$gates" --nope 2>&1); rc=$?
[ $rc -eq 2 ] && ok bad-arg || fail bad-arg "rc=$rc"

[ $fails -eq 0 ] || { echo "$fails failure(s)" >&2; exit 1; }
echo "all gates cases pass"
