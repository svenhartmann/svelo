#!/bin/sh
# Svelo GitHub Action: generate the interactive offline HTML report
# (`svelo report --format html --out ...`).
#
# Environment:
#   SVELO_BIN               binary (default: svelo on PATH)
#   SVELO_PATH              project path (default: .)
#   SVELO_HTML_REPORT_FILE  HTML output file (required)
#   GITHUB_OUTPUT               step output: html-report-file
set -u

bin="${SVELO_BIN:-svelo}"
path="${SVELO_PATH:-.}"
out="${SVELO_HTML_REPORT_FILE:?SVELO_HTML_REPORT_FILE is required}"

mkdir -p "$(dirname "$out")" || exit 3
"$bin" report "$path" --format html --out "$out"
code=$?
if [ "$code" -ne 0 ]; then
    echo "::error title=Svelo::svelo report --format html failed with exit code $code"
    exit "$code"
fi
echo "html-report-file=$out" >> "${GITHUB_OUTPUT:-/dev/null}"
