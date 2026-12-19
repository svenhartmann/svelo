#!/bin/sh
# Svelo GitHub Action: run `svelo check` as SARIF and gate on its exit code.
#
#   check.sh run    runs the check, writes SARIF, records the exit code
#   check.sh gate   fails the job according to the recorded exit code
#
# `run` defers exit 1 (gate violations) so the PR comment can still be
# posted; `gate` then decides. Exit 2 (usage) and 3 (analysis/IO/config)
# or anything else fail at once and are never swallowed.
#
# Environment:
#   SVELO_BIN                binary (default: svelo on PATH)
#   SVELO_PATH               project path (default: .)
#   SVELO_SARIF              SARIF output file (run)
#   SVELO_FAIL_ON_VIOLATION  true or false
#   SVELO_EXIT_CODE          exit code recorded by run (gate)
#   GITHUB_OUTPUT                step outputs: exit-code, sarif-file
set -u

bin="${SVELO_BIN:-svelo}"
fail_on_violation="${SVELO_FAIL_ON_VIOLATION:-true}"

case "$fail_on_violation" in
    true | false) ;;
    *) echo "::error title=Svelo::fail-on-violation must be true or false, got '$fail_on_violation'"
       exit 2 ;;
esac

run() {
    sarif="${SVELO_SARIF:?SVELO_SARIF is required}"
    mkdir -p "$(dirname "$sarif")" || exit 3
    "$bin" check "${SVELO_PATH:-.}" --format sarif > "$sarif"
    code=$?
    {
        echo "exit-code=$code"
        echo "sarif-file=$sarif"
    } >> "${GITHUB_OUTPUT:-/dev/null}"
    case "$code" in
        0) echo "Svelo check passed." ;;
        1) echo "Svelo check found gate violations; see $sarif." ;;
        *) echo "::error title=Svelo::svelo check failed with exit code $code (2 = usage error, 3 = analysis, IO or config error)"
           exit "$code" ;;
    esac
}

gate() {
    code="${SVELO_EXIT_CODE:?SVELO_EXIT_CODE is required}"
    case "$code" in
        0) ;;
        1) if [ "$fail_on_violation" = true ]; then
               echo "::error title=Svelo::svelo check found gate violations (exit 1)"
               exit 1
           fi
           echo "::warning title=Svelo::svelo check found gate violations (exit 1); fail-on-violation is false" ;;
        *) echo "::error title=Svelo::svelo check failed with exit code $code"
           exit "$code" ;;
    esac
}

case "${1:-}" in
    run) run ;;
    gate) gate ;;
    *) echo "usage: check.sh run|gate" >&2; exit 2 ;;
esac
