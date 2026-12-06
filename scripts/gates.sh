#!/usr/bin/env bash
# gates.sh [--dry-run] [--ui a,b] [--full]: the gates a change needs, and no more.
#
# Works out the changed paths (against `git merge-base HEAD main`, plus uncommitted
# and untracked files) and runs, for each touched crate under crates/: its tests (with
# the test-* features its test targets require, the `ui` suite excluded), fmt and
# clippy. Always the quick checks: operating-guide (both), the generated modes and
# errors pages, public-check, doc links. A change under docs/diagrams/ adds the diagrams'
# check and their render check in Chromium; the render check is skipped, with the
# reason printed, when uv or Playwright's Chromium is missing (it is not a CI gate).
#
#   --dry-run     print the plan, one command per line with its log, and exit
#   --ui a,b      when the page changed, run only those UI scenarios (names with or
#                 without the `scenario_` prefix); with none, no scenario runs
#   --full        what CI runs, the whole UI suite included; refuses unless
#                 ZETA_FULL_GATES=1 (the end of a plan-sized feature, or the operator asks)
#
# Output: `PASS <gate>`, `FAIL <gate> (log: <path>)`, `SKIPPED <gate> (<reason>)`; a failed test
# gate is rerun once alone (`FLAKY` if the rerun passes). Logs: target/gates/ (or
# $CARGO_TARGET_DIR/gates). Exit 1 on any FAIL.
#
# ZETA_GATES_CHANGED: newline-separated changed paths, used instead of git (tests).
set -uo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root" || exit 2

dry=0 full=0 ui=""
while [ $# -gt 0 ]; do
  case $1 in
    --dry-run) dry=1 ;;
    --full) full=1 ;;
    --ui) shift; ui=${1:-}; [ -n "$ui" ] || { echo "gates: --ui needs scenario names, comma separated" >&2; exit 2; } ;;
    --ui=*) ui=${1#--ui=} ;;
    -h|--help) sed -n '2,19p' "$0"; exit 0 ;;
    *) echo "gates: unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done

if [ "$full" = 1 ] && [ "${ZETA_FULL_GATES:-}" != 1 ]; then
  echo "gates: --full refused. The whole workspace and UI suites are for the end of a plan-sized" >&2
  echo "feature, or when the operator asks. Otherwise run scripts/gates.sh (--dry-run shows the plan," >&2
  echo "--ui a,b names the page scenarios a change touches). To run it: ZETA_FULL_GATES=1 scripts/gates.sh --full" >&2
  exit 2
fi

# crate_info DIR: "<package name> <features>" from crates/DIR/Cargo.toml. The features are
# the test-* ones a target (test, bin, example) requires, and `test-fixtures` when the crate defines it
# (lib unit tests are cfg(feature = "test-fixtures") gated in some crates).
crate_info() {
  python3 -I - "crates/$1/Cargo.toml" <<'PY'
import sys, tomllib
d = tomllib.load(open(sys.argv[1], "rb"))
feats = set()
for t in [t for k in ("test", "bin", "example") for t in d.get(k, [])]:
    feats.update(f for f in t.get("required-features", []) if f.startswith("test-"))
if "test-fixtures" in d.get("features", {}):
    feats.add("test-fixtures")
print(d["package"]["name"], ",".join(sorted(feats)))
PY
}

if [ -n "${ZETA_GATES_CHANGED+x}" ]; then
  changed=$ZETA_GATES_CHANGED
else
  base=$(git merge-base HEAD main 2>/dev/null || echo HEAD)
  changed=$( { git diff --name-only "$base"; git ls-files --others --exclude-standard; } | sort -u)
fi

crates=() pkgs=() feats=() notes=() uifiles=()
diagrams=0
if [ "$full" = 0 ]; then
  while IFS= read -r p; do
    [ -n "$p" ] || continue
    case $p in
      crates/zeta-source-soapy-driver/*)
        notes+=("skipped crates/zeta-source-soapy-driver (outside the workspace, links libSoapySDR)") ;;
      crates/*/*)
        d=${p#crates/}; d=${d%%/*}
        case " ${crates[*]:-} " in *" $d "*) ;; *)
          if [ -f "crates/$d/Cargo.toml" ]; then
            read -r name f < <(crate_info "$d")
            crates+=("$d"); pkgs+=("$name"); feats+=("$f")
          else
            notes+=("crates/$d has no Cargo.toml (removed?): no gates for it")
          fi ;;
        esac
        case $p in crates/zeta-ui/*|crates/zeta/tests/ui.rs) uifiles+=("$p") ;; esac ;;
      docs/diagrams/*) diagrams=1 ;;
      Cargo.toml|Cargo.lock|rust-toolchain.toml)
        notes+=("$p changed: workspace-wide; this run covers only the touched crates") ;;
    esac
  done <<<"$changed"
fi

# add NAME KIND ENV CMD...: one gate of the plan; a "test" kind is rerun once on failure.
names=() kinds=() cmds=() envs=()
add() { names+=("$1"); kinds+=("$2"); envs+=("$3"); shift 3; cmds+=("$(printf '%q ' "$@")"); }

add operating-guide quick "" cargo run -q -p zeta -- operating-guide --check
add operating-guide-skill quick "" cargo run -q -p zeta -- operating-guide --skill --check
add modes-page quick "" cargo run -q -p zeta -- operating-guide --page modes --check
add errors-page quick "" cargo run -q -p zeta -- operating-guide --page errors --check
add public-check quick "" bash scripts/public-check.sh
add doc-links quick "" bash scripts/check-doc-links.sh
add doc-lint quick "" python3 -I scripts/doc-lint.py --strict
add doc-lint-test quick "" bash scripts/tests/doc-lint.sh
if [ "$full" = 1 ] || [ "$diagrams" = 1 ]; then add diagrams quick "" python3 docs/diagrams/build.py --check; fi
# The render check needs uv and Playwright's Chromium; without them it prints why and passes
# as SKIPPED. CI does not run it.
# shellcheck disable=SC2016
render_check='if ! command -v uv >/dev/null 2>&1; then echo "gate skipped: uv not found"; exit 0; fi
if ! ls -d "${PLAYWRIGHT_BROWSERS_PATH:-$HOME/.cache/ms-playwright}"/chromium* >/dev/null 2>&1; then
  echo "gate skipped: no Chromium for Playwright (uv run --with playwright python -m playwright install chromium)"; exit 0
fi
uv run --quiet docs/diagrams/render_check.py docs/diagrams/*.svg'
if [ "$diagrams" = 1 ]; then add diagrams-render quick "" bash -c "$render_check"; fi

skip_ui=(--skip ui_scenarios_pass_in_headless_chromium)
if [ "$full" = 1 ]; then
  add fmt quick "" bash -c 'for d in crates/*/; do n=$(basename "$d"); [ "$n" = zeta-source-soapy-driver ] && continue; cargo fmt -p "$n" -- --check || exit 1; done'
  add clippy quick "" cargo clippy --workspace --all-targets --all-features -- -D warnings
  add test-workspace test "" cargo test --workspace --no-fail-fast -- "${skip_ui[@]}"
  add ui-full test "" cargo test -p zeta --test ui -- --nocapture
else
  for i in "${!crates[@]}"; do
    add "fmt:${pkgs[$i]}" quick "" cargo fmt -p "${pkgs[$i]}" -- --check
  done
  if [ ${#pkgs[@]} -gt 0 ]; then
    pargs=(); for p in "${pkgs[@]}"; do pargs+=(-p "$p"); done
    add clippy quick "" cargo clippy "${pargs[@]}" --all-targets --all-features -- -D warnings
  fi
  for i in "${!crates[@]}"; do
    fa=(); [ -n "${feats[$i]}" ] && fa=(--features "${feats[$i]}")
    add "test:${pkgs[$i]}" test "" cargo test -p "${pkgs[$i]}" "${fa[@]}" --no-fail-fast -- "${skip_ui[@]}"
  done
  if [ ${#uifiles[@]} -gt 0 ] && [ -n "$ui" ]; then
    add "ui:$ui" test "ZETA_UI_ONLY=$ui" cargo test -p zeta --test ui -- --nocapture
  fi
fi

say_notes() {
  local n
  for n in "${notes[@]:-}"; do [ -n "$n" ] && echo "note: $n"; done
  if [ ${#uifiles[@]} -gt 0 ] && [ -z "$ui" ]; then
    echo "note: UI files changed (${uifiles[*]}); no UI scenarios ran. Name them with --ui a,b"
  fi
  return 0
}

logdir=${CARGO_TARGET_DIR:-$root/target}/gates

# log_of NAME: the gate's log file, its name made safe for a file name. A name over 120
# characters (a long --ui list) keeps its first 100 and a checksum of the whole, so it
# stays under the file system's limit and two lists still get two logs.
log_of() {
  local safe=${1//[^A-Za-z0-9._-]/_}
  if [ ${#safe} -gt 120 ]; then
    safe="${safe:0:100}_$(printf %s "$1" | cksum | cut -d' ' -f1)"
  fi
  echo "$logdir/$safe.log"
}

if [ "$dry" = 1 ]; then
  echo "crates: ${pkgs[*]:-none}"
  say_notes
  for i in "${!names[@]}"; do
    echo "PLAN ${names[$i]}: ${envs[$i]:+${envs[$i]} }${cmds[$i]} (log: $(log_of "${names[$i]}"))"
  done
  exit 0
fi

say_notes
mkdir -p "$logdir"
bad=0

# run_one INDEX LOG: runs the gate's command into LOG; returns its status.
run_one() {
  if [ -n "${envs[$1]}" ]; then
    env "${envs[$1]}" bash -c "${cmds[$1]}" >"$2" 2>&1
  else
    bash -c "${cmds[$1]}" >"$2" 2>&1
  fi
}

for i in "${!names[@]}"; do
  n=${names[$i]}
  log=$(log_of "$n")
  if run_one "$i" "$log"; then
    if grep -q -E 'ui e2e skipped:|gate skipped:' "$log"; then
      echo "SKIPPED $n ($(grep -m1 -E 'ui e2e skipped:|gate skipped:' "$log"))"
    else
      echo "PASS $n"
    fi
  elif [ "${kinds[$i]}" = test ]; then
    log2="${log%.log}.rerun.log"
    if run_one "$i" "$log2"; then
      echo "FLAKY $n (passed on the rerun; first failure: $log)"
    else
      echo "FAIL $n (log: $log2)"; bad=1
    fi
  else
    echo "FAIL $n (log: $log)"; bad=1
  fi
done
exit $bad
