#!/usr/bin/env bash
# Quality gate for Rust changes: formatting, clippy, tests, docs.
#
# Every step runs even when an earlier one fails, so a single pass shows
# everything that needs fixing. Passing steps print one line; failing steps
# print their output. Exit status is non-zero if any step failed.
#
# Usage: check.sh [--fix] [CARGO_SCOPE...]
#   --fix          apply rustfmt instead of only checking formatting
#   CARGO_SCOPE    package selection passed to every cargo command,
#                  e.g. `-p realsim`. Defaults to `--workspace`.
# Env:
#   CHECK_FEATURES   feature flags for clippy/test/doc (default: --all-features;
#                    set to "" if features are mutually exclusive)
#   CHECK_MAX_LINES  cap on printed output per failing step (default 200)

set -uo pipefail

FIX=0
SCOPE=()
for arg in "$@"; do
  case "$arg" in
    --fix) FIX=1 ;;
    -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
    *) SCOPE+=("$arg") ;;
  esac
done
[ ${#SCOPE[@]} -eq 0 ] && SCOPE=(--workspace)

command -v cargo >/dev/null 2>&1 || { echo "check.sh: cargo not found" >&2; exit 2; }
cargo locate-project >/dev/null 2>&1 || { echo "check.sh: not inside a Cargo project" >&2; exit 2; }

# Plain output: colour codes only cost tokens when this runs under an agent.
export CARGO_TERM_COLOR=never

read -r -a FEATURES <<< "${CHECK_FEATURES---all-features}"
# 200 lines is enough for the first several compiler/clippy diagnostics; fixing
# those and re-running is faster than reading a wall of follow-on errors.
MAX="${CHECK_MAX_LINES:-200}"
LOG="$(mktemp "${TMPDIR:-/tmp}/rust-check.XXXXXX")"
trap 'rm -f "$LOG"' EXIT

FAILED=()
SUMMARY=()

run_step() {
  local name="$1"; shift
  local start=$SECONDS
  printf '==> %s\n' "$name"
  if "$@" >"$LOG" 2>&1; then
    SUMMARY+=("PASS  $name ($((SECONDS - start))s)")
  else
    SUMMARY+=("FAIL  $name ($((SECONDS - start))s)")
    FAILED+=("$name")
    printf '    command: %s\n' "$*"
    awk -v max="$MAX" 'NR<=max {print "    " $0} END {if (NR>max) printf "    ... %d more lines; re-run the command above to see them\n", NR-max}' "$LOG"
  fi
}

# --- 1. formatting ---------------------------------------------------------
if [ "$FIX" -eq 1 ]; then
  run_step "rustfmt (apply)" cargo fmt --all
else
  run_step "rustfmt --check" cargo fmt --all -- --check --color never
fi

# --- 2. clippy: all targets so tests, benches and examples are linted too ---
run_step "clippy -D warnings" cargo clippy "${SCOPE[@]}" --all-targets ${FEATURES[@]+"${FEATURES[@]}"} -- -D warnings

# --- 3. tests ----------------------------------------------------------------
if cargo nextest --version >/dev/null 2>&1; then
  run_step "nextest" cargo nextest run "${SCOPE[@]}" ${FEATURES[@]+"${FEATURES[@]}"} --no-tests=pass
  # nextest does not run doctests; they only exist for library targets.
  if cargo metadata --no-deps --format-version 1 2>/dev/null | grep -q '"kind":\["lib"\]'; then
    run_step "doctests" cargo test "${SCOPE[@]}" ${FEATURES[@]+"${FEATURES[@]}"} --doc
  fi
else
  run_step "cargo test" cargo test "${SCOPE[@]}" ${FEATURES[@]+"${FEATURES[@]}"}
fi

# --- 4. docs: broken intra-doc links and malformed docs fail the build ------
run_step "rustdoc -D warnings" env RUSTDOCFLAGS="-D warnings" cargo doc "${SCOPE[@]}" ${FEATURES[@]+"${FEATURES[@]}"} --no-deps

echo
echo "Summary:"
printf '  %s\n' "${SUMMARY[@]}"
if [ ${#FAILED[@]} -gt 0 ]; then
  echo "Quality gate FAILED: ${FAILED[*]}"
  exit 1
fi
echo "Quality gate passed."
