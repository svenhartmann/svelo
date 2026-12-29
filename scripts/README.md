# Development scripts

These tools support development and release verification. Normal CLI and desktop use does not require running them. Run commands from the repository root.

| Directory | Purpose |
| --- | --- |
| `integration/` | CLI, MCP, language analysis and example integration tests. |
| `benchmarks/` | Context-token measurements, baseline capture, cross-tool metric validation (`validate_metrics.py`), cases and their tests. |
| `checks/` | Repository architecture checks and their tests. |
| `hooks/` | Git pre-commit hook that runs `svelo check` and a compactness ratchet for methods and classes on the staged files, with its test. |
| `release/` | Release packaging, verification, smoke tests, malware scans and report generation, with their tests. |

## Common commands

```sh
python3 scripts/checks/check_architecture.py
node scripts/integration/test_service_shop.js target/debug/svelo
python3 scripts/integration/smoke_cli.py target/debug/svelo --db
python3 scripts/benchmarks/validate_metrics.py --svelo target/debug/svelo --format text
```

Run Python unit tests separately by directory so each suite can import its adjacent helpers:

```sh
for suite in checks release benchmarks; do
  python3 -m unittest discover -s "scripts/$suite" -p 'test_*.py' || exit 1
done
python3 -m unittest discover -s scripts/integration -p test_jellyfin_example_import.py
```

Language and live integration tests can require a built CLI or language SDKs; see each script's usage header. Do not run every script blindly: some capture baselines, build archives or need external tools.

## Pre-commit hook

`scripts/hooks/pre-commit` runs the CI gate `svelo check` on the staged files: cycles, layer rules and the `[review]` ceilings in [`.svelo/svelo.toml`](../.svelo/svelo.toml). Unstaged changes are ignored. It uses `$SVELO_BIN`, else `target/release`, `target/debug`, then `svelo` on `PATH`.

Every staged Markdown file with generated `svelo:arc42` blocks must still match the staged code: the hook runs `svelo doc --arc42 --check --out <file>` and names the outdated chapters. To fix, run `svelo doc --arc42 --out <file>`, review the diff and stage it. Text outside the generated blocks is kept. Measurements under `.svelo/` that git does not track (traces, coverage, …) are taken from the working tree, as `svelo doc` sees them.

It then runs [`hooks/compact_metrics.py`](hooks/compact_metrics.py), which compares method and class metrics of `HEAD` and the staged tree: lines, cyclomatic and cognitive complexity, nesting, parameters and methods per class. New methods and classes must stay under the ceilings at the top of that script; existing outliers may stay or shrink, but not grow.

```sh
git config core.hooksPath scripts/hooks
python3 scripts/hooks/test_pre_commit.py target/debug/svelo
```

`git commit --no-verify` skips the hook.

The workflows in [`.github/workflows`](../.github/workflows/) define the CI, security and release commands. See [release documentation](../RELEASES.md) for packaging and scans, and [benchmark documentation](../examples/context-token-benchmark.md) for context measurements.
