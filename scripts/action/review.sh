#!/bin/sh
# Svelo GitHub Action: render the PR comment for `review --base`.
#
# The base commit must exist locally. actions/checkout fetches one commit by
# default, so a missing base is fetched from origin once (depth 1).
#
# Environment:
#   SVELO_BIN           binary (default: svelo on PATH)
#   SVELO_PATH          project path (default: .)
#   SVELO_BASE          base commit or ref
#   SVELO_COMMENT_FILE  Markdown output file
#   GITHUB_OUTPUT           step output: comment-file
#   GITHUB_STEP_SUMMARY     the comment is appended to the job summary
set -u

bin="${SVELO_BIN:-svelo}"
path="${SVELO_PATH:-.}"
base="${SVELO_BASE:?SVELO_BASE is required}"
comment="${SVELO_COMMENT_FILE:?SVELO_COMMENT_FILE is required}"

has_base() { git -C "$path" cat-file -e "$base^{commit}" 2>/dev/null; }

if ! has_base; then
    echo "Fetching base commit $base ..."
    git -C "$path" fetch --quiet --no-tags --depth=1 origin "$base" || true
fi
if ! has_base; then
    echo "::error title=Svelo::base commit $base is not available; use actions/checkout with fetch-depth: 0"
    exit 3
fi

mkdir -p "$(dirname "$comment")" || exit 3
"$bin" review "$path" --base "$base" --format pr-comment --out "$comment"
code=$?
if [ "$code" -ne 0 ]; then
    echo "::error title=Svelo::svelo review failed with exit code $code"
    exit "$code"
fi
echo "comment-file=$comment" >> "${GITHUB_OUTPUT:-/dev/null}"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    cat "$comment" >> "$GITHUB_STEP_SUMMARY"
fi
