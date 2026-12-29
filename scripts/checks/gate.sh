#!/usr/bin/env bash
# Review gate of the agent loop. Prints one line `<step>=<exit code> (<seconds>s)`
# per step and exits 1 when any step failed. Run it in the worktree root.
#
#   gate.sh crate <base> [crate...]   touched crates plus every workspace crate
#                                     depending on them (ticket review); name
#                                     extra crates for a fixtures-only diff
#   gate.sh rdeps-lib <base>          fast builder check: fmt, --lib tests of
#                                     touched + reverse-dep crates, checks, arch
#   gate.sh full                      the workspace as CI checks it (before main)
#
# Waits for one of two slots and a calm machine. Logs: $GATE_LOG_DIR.
# Toolchain-free CLI/MCP smoke scripts (scripts/integration) run here; only
# external-toolchain scripts (Java, Roslyn, TypeScript compiler) remain CI-only.
set -u

die() { echo "gate: $*" >&2; exit 2; }
usage() { die "usage: gate.sh crate <base> [crate...] | gate.sh rdeps-lib <base> | gate.sh full"; }

mode=${1:-}
[ -f Cargo.lock ] || die "run in the worktree root (no Cargo.lock here)"
lock=${GATE_LOCK:-/tmp/svelo-gate}
logs=${GATE_LOG_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/svelo-gate.XXXXXX")}
mkdir -p "$logs"

pkgs=
case $mode in
crate|rdeps-lib)
    base=${2:-}
    [ -n "$base" ] || usage
    shift 2
    files=$(git diff --name-only "$base"...HEAD) || die "cannot diff against $base"
    touched=$(
        printf '%s\n' "$files" | sed -n 's#^crates/\([^/]*\)/.*#\1#p' | sort -u |
            while IFS= read -r crate; do
                if [ -f "crates/$crate/Cargo.toml" ]; then
                    printf '%s\n' "$crate"
                fi
            done
    )
    for crate in $touched "$@"; do
        tree=$(cargo tree --workspace -i "$crate" -e normal,build,dev --prefix none --format '{p}') ||
            die "cargo tree failed for $crate"
        pkgs="$pkgs $(printf '%s\n' "$tree" | awk '{print $1}')"
    done
    # svelo-desktop contract tests (help_ui.rs, quality_ui/empty.rs) read
    # svelo-cli/src/args.rs and svelo-cli/src/mcp directly without a Cargo edge.
    if printf '%s\n' "$touched" | grep -qx 'svelo-cli'; then
        pkgs="$pkgs svelo-desktop"
    fi
    # Repo policy changes in .svelo/svelo.toml exercise svelo-cli.
    if printf '%s\n' "$files" | grep -qx '.svelo/svelo.toml'; then
        pkgs="$pkgs svelo-cli"
    fi
    pkgs=$(printf '%s\n' $pkgs | sort -u)
    # Without a crate, clippy and test are skipped only for paths no crate reads.
    if [ -z "$pkgs" ] && printf '%s\n' "$files" | grep -qvE '^(docs/|scripts/|\.github/|[^/]*\.md$|$)'; then
        die "the diff changes files outside docs/, scripts/, .github/ and root *.md but no crate: name the crates or run gate.sh full"
    fi
    ;;
full) ;;
*) usage ;;
esac

slot=
until [ -n "$slot" ]; do
    for s in 1 2; do mkdir "$lock.$s.lock" 2>/dev/null && { slot=$s; break; }; done
    [ -n "$slot" ] || sleep 20
done
trap 'rmdir "$lock.$slot.lock"' EXIT
trap 'exit 130' INT TERM HUP
while [ "$(sysctl -n vm.loadavg | awk '{printf "%d",$2}')" -ge "$(sysctl -n hw.ncpu)" ]; do sleep 30; done

# lbug (feature `db`, built from source) accepts only OpenSSL 3; Homebrew's default is newer.
if [ -z "${OPENSSL_ROOT_DIR:-}" ] && [ -d /opt/homebrew/opt/openssl@3 ]; then
    export OPENSSL_ROOT_DIR=/opt/homebrew/opt/openssl@3
fi

# Keep test-spawned svelo logs/caches out of worktrees and host ~/Library.
export SVELO_LOG_DIR="${SVELO_LOG_DIR:-$logs/svelo-logs}"
export SVELO_CACHE_DIR="${SVELO_CACHE_DIR:-$logs/svelo-cache}"
export DOTNET_CLI_TELEMETRY_OPTOUT=1
export DOTNET_SKIP_FIRST_TIME_EXPERIENCE=1
# Mirror CI (.github/workflows/ci.yml): avoid ~10 min debug-symbol linking on lbug/desktop test binaries.
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"

failed=0
run() {
    local name=$1 start=$SECONDS rc
    shift
    "$@" >"$logs/$name.log" 2>&1
    rc=$?
    echo "$name=$rc ($((SECONDS - start))s)"
    if [ $rc -ne 0 ]; then
        failed=1
        # Indented: a log line such as `gate=0` must not read as a step line.
        tail -n 40 "$logs/$name.log" | sed 's/^/    /'
    fi
}

run_dogfood() {
    local target_dir=${CARGO_TARGET_DIR:-./target}
    cargo build --workspace --bin svelo --all-features --locked || return $?
    SVELO_TRUST_PROJECT_COMPILER=1 "${target_dir%/}/debug/svelo" check . --format text || return $?
    SVELO_TRUST_PROJECT_COMPILER=1 "${target_dir%/}/debug/svelo" review . --format text
}

run_mcp_smoke() {
    local target_dir=${CARGO_TARGET_DIR:-./target}
    local bin="${target_dir%/}/debug/svelo"
    if [ "${1:-}" = "--db" ]; then
        cargo build --workspace --bin svelo --all-features --locked || return $?
        python3 scripts/integration/smoke_cli.py "$bin" --db || return $?
    else
        cargo build -p svelo-cli --locked || return $?
        python3 scripts/integration/smoke_cli.py "$bin" || return $?
    fi
    python3 scripts/integration/test_change_context.py "$bin" || return $?
    python3 scripts/integration/test_architecture_findings.py "$bin" || return $?
    python3 scripts/integration/test_development_mcp.py "$bin" || return $?
    python3 scripts/integration/test_staged_mcp.py "$bin" || return $?
    python3 scripts/integration/test_branch_mcp.py "$bin" || return $?
}

run fmt cargo fmt --all -- --check
if [ "$mode" = full ]; then
    run clippy cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
    run test cargo test --workspace --features svelo-desktop/ui-live --locked --no-fail-fast
    run test-db cargo test --workspace --all-features --locked --no-fail-fast
elif [ "$mode" = rdeps-lib ]; then
    if [ -n "$pkgs" ]; then
        echo "crates: $(echo $pkgs)"
        args=$(printf -- '-p %s ' $pkgs)
        run test-lib cargo test $args --lib --locked --no-fail-fast
    else
        echo "crates: none touched, test-lib skipped"
    fi
elif [ -n "$pkgs" ]; then
    echo "crates: $(echo $pkgs)"
    args=$(printf -- '-p %s ' $pkgs)
    run clippy cargo clippy $args --all-targets --locked -- -D warnings
    run test cargo test $args --locked --no-fail-fast
    run test-build cargo test --workspace --features svelo-desktop/ui-live --locked --no-run
else
    echo "crates: none touched, clippy, test and test-build skipped"
fi
run checks python3 -m unittest discover -s scripts/checks -p 'test_*.py'
run architecture python3 scripts/checks/check_architecture.py
if [ "$mode" = full ]; then
    run checks-release python3 -m unittest discover -s scripts/release -p 'test_*.py'
    run checks-benchmarks python3 -m unittest discover -s scripts/benchmarks -p 'test_*.py'
    run audit cargo audit --file Cargo.lock
    run deny cargo deny check licenses sources
    run dogfood run_dogfood
    run mcp-smoke run_mcp_smoke --db
elif [ "$mode" = crate ]; then
    if printf '%s\n' "$files" | grep -qE '^scripts/release/'; then
        run checks-release python3 -m unittest discover -s scripts/release -p 'test_*.py'
    fi
    if printf '%s\n' "$files" | grep -qE '^scripts/benchmarks/'; then
        run checks-benchmarks python3 -m unittest discover -s scripts/benchmarks -p 'test_*.py'
    fi
    need_mcp_smoke=0
    if printf '%s\n' "$pkgs" | grep -qx 'svelo-cli'; then
        need_mcp_smoke=1
    elif printf '%s\n' "$files" | grep -qE '^scripts/integration/'; then
        need_mcp_smoke=1
    fi
    if [ "$need_mcp_smoke" -eq 1 ]; then
        run mcp-smoke run_mcp_smoke
    fi
fi

echo "gate=$failed logs=$logs"
exit $failed
