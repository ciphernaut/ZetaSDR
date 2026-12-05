#!/usr/bin/env bash
# Tests for scripts/hooks/scoped-tests.py: each case feeds the hook the JSON a Bash tool call
# carries and checks it denies or allows. The risky command words are built from pieces so
# this file does not itself look like a full run to the hook.
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
hook="$here/../hooks/scoped-tests.py"
if [ -n "${CLAUDE_JOB_DIR:-}" ]; then
  mkdir -p "$CLAUDE_JOB_DIR/tmp"
  base=$(mktemp -d "$CLAUDE_JOB_DIR/tmp/hook-test.XXXXXX")
else
  base=$(mktemp -d "${TMPDIR:-/tmp}/hook-test.XXXXXX")
fi
trap 'rm -rf "$base"' EXIT

ct="cargo te""st"
ws="--work""space"
fails=0

# call CMD: runs the hook on CMD in cwd $base; sets out and rc.
call() {
  local json
  json=$(python3 -I -c 'import json,sys; print(json.dumps({"cwd": sys.argv[2], "tool_input": {"command": sys.argv[1]}}))' "$1" "$base")
  out=$(printf '%s' "$json" | python3 -I "$hook")
  rc=$?
}
deny() { # NAME CMD
  call "$2"
  if [ $rc -eq 0 ] && grep -q '"permissionDecision": "deny"' <<<"$out" && grep -q 'scripts/gates.sh' <<<"$out" \
    && grep -q -- '--ui' <<<"$out" && grep -q 'ZETA_FULL_GATES=1' <<<"$out"; then echo "ok denied: $1"
  else echo "FAIL $1: expected a deny with advice, got rc=$rc out=$out" >&2; fails=$((fails + 1)); fi
}
allow() { # NAME CMD
  call "$2"
  if [ $rc -eq 0 ] && [ -z "$out" ]; then echo "ok allowed: $1"
  else echo "FAIL $1: expected silence, got rc=$rc out=$out" >&2; fails=$((fails + 1)); fi
}

deny workspace "$ct $ws -- --skip x"
deny all "$ct --all"
deny ui-suite "$ct -p zeta --test ui -- --nocapture"
deny ui-suite-eq "$ct --test=ui"
deny zeta-whole "$ct -p zeta"
deny zeta-whole-features "$ct -p zeta --features gpu --no-fail-fast"
deny gates-full "scripts/gates.sh --full"
deny gates-full-env-other "ZETA_X=1 bash scripts/gates.sh --full"
deny chained "echo hi && $ct $ws"
deny toolchain "cargo +1.97 test $ws"

printf '#!/usr/bin/env bash\n%s\n' "$ct $ws" >"$base/run-all.sh"
deny script-bash "bash $base/run-all.sh"
deny script-bash-rel "bash run-all.sh"
deny script-dot-slash "./run-all.sh"
deny script-source "source run-all.sh"
printf '#!/usr/bin/env bash\n%s\n' "$ct -p zeta --test ui" >"$base/ui.sh"
deny script-ui "sh ui.sh"

allow scoped "$ct -p zeta-core --features test-fixtures --test scan"
allow ui-only "ZETA_UI_ONLY=a $ct -p zeta --test ui"
allow ui-only-exported "export ZETA_UI_ONLY=a; $ct -p zeta --test ui -- --nocapture"
allow full-override "ZETA_FULL_GATES=1 $ct $ws"
allow full-override-gates "ZETA_FULL_GATES=1 scripts/gates.sh --full"
allow zeta-skip-ui "$ct -p zeta -- --skip ui_scenarios_pass_in_headless_chromium"
allow zeta-one-test "$ct -p zeta --test cli -- --exact a_test"
allow zeta-lib "$ct -p zeta --lib"
allow gates "scripts/gates.sh"
allow gates-dry "bash scripts/gates.sh --dry-run --ui a,b"
allow clippy-scoped "cargo clippy -p zeta-core --all-targets --all-features -- -D warnings"
allow unrelated "ls -la && git status"
allow grep-mention "grep -rn '$ct $ws' docs"
allow commit-mention "git commit -m 'no more $ct $ws'"
allow missing-script "bash no-such-file.sh"
printf '#!/usr/bin/env bash\n%s\n' "ZETA_FULL_GATES=1 $ct $ws" >"$base/ok.sh"
allow script-with-override "bash ok.sh"
printf '#!/usr/bin/env bash\necho fine\n' >"$base/fine.sh"
allow script-fine "bash fine.sh"

# Malformed input fails open.
for bad in '' 'not json' '{"tool_input": 3}' '{"tool_input": {"command": 7}}' '[]'; do
  out=$(printf '%s' "$bad" | python3 -I "$hook"); rc=$?
  if [ $rc -eq 0 ] && [ -z "$out" ]; then echo "ok failed open: ${bad:-empty}"
  else echo "FAIL malformed ${bad:-empty}: rc=$rc out=$out" >&2; fails=$((fails + 1)); fi
done

[ $fails -eq 0 ] || { echo "$fails failure(s)" >&2; exit 1; }
echo "all hook cases pass"
