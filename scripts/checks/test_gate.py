"""Runs gate.sh against stub tools: one exit code per step, red stays red."""
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
GATE = ROOT / "scripts/checks/gate.sh"

# One stub for every tool the gate calls. It logs the call and fails for the
# call prefix in $STUB_FAIL.
STUB = r"""#!/bin/sh
call="$(basename "$0") $*"
case "$call" in
  "svelo "*) echo "SVELO_TRUST_PROJECT_COMPILER=${SVELO_TRUST_PROJECT_COMPILER:-} $call" >> "$STUB_LOG" ;;
  *) echo "$call" >> "$STUB_LOG" ;;
esac
case "$call" in
  "sysctl -n vm.loadavg") echo "{ 1.00 1.00 1.00 }" ;;
  "sysctl -n hw.ncpu") echo 16 ;;
  "git diff"*) printf '%b' "${STUB_DIFF:-crates/svelo-search/src/x.rs\ndocs/y.md\n}" ;;
  "cargo tree"*) printf 'svelo-search v0.1.0 (/x)\nsvelo-cli v0.1.0 (/x)\n' ;;
esac
case "$call" in ${STUB_FAIL:-__none__}*) echo "stub failure"; exit 1 ;; esac
exit 0
"""


class GateTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        bin_dir = self.dir / "bin"
        bin_dir.mkdir()
        for tool in ("cargo", "python3", "sysctl", "git"):
            stub = bin_dir / tool
            stub.write_text(STUB)
            stub.chmod(0o755)
        target_debug = self.dir / "target" / "debug"
        target_debug.mkdir(parents=True)
        svelo_stub = target_debug / "svelo"
        svelo_stub.write_text(STUB)
        svelo_stub.chmod(0o755)
        self.env = {
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "STUB_LOG": str(self.dir / "calls"),
            "GATE_LOCK": str(self.dir / "lock"),
            "GATE_LOG_DIR": str(self.dir / "logs"),
            "CARGO_TARGET_DIR": str(self.dir / "target"),
        }

    def tearDown(self):
        self.tmp.cleanup()

    def gate(self, *args, fail=None, diff=None):
        env = dict(self.env, **({"STUB_FAIL": fail} if fail else {}), **({"STUB_DIFF": diff} if diff else {}))
        return subprocess.run([str(GATE), *args], cwd=ROOT, env=env, capture_output=True, text=True)

    def calls(self):
        return (self.dir / "calls").read_text().splitlines()

    def test_full_green_reports_every_step_and_frees_the_slot(self):
        result = self.gate("full")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        for step in ("fmt", "clippy", "test", "test-db", "checks", "architecture", "audit", "deny", "dogfood", "mcp-smoke"):
            self.assertRegex(result.stdout, rf"(?m)^{step}=0 ")
        calls = self.calls()
        self.assertIn("cargo clippy --workspace --all-targets --all-features --locked -- -D warnings", calls)
        self.assertIn("cargo test --workspace --features svelo-desktop/ui-live --locked --no-fail-fast", calls)
        self.assertIn("cargo test --workspace --all-features --locked --no-fail-fast", calls)
        svelo_bin = str(self.dir / "target" / "debug" / "svelo")
        for script_call in (
            f"python3 scripts/integration/smoke_cli.py {svelo_bin} --db",
            f"python3 scripts/integration/test_change_context.py {svelo_bin}",
            f"python3 scripts/integration/test_architecture_findings.py {svelo_bin}",
            f"python3 scripts/integration/test_development_mcp.py {svelo_bin}",
            f"python3 scripts/integration/test_staged_mcp.py {svelo_bin}",
            f"python3 scripts/integration/test_branch_mcp.py {svelo_bin}",
        ):
            self.assertIn(script_call, calls)
        self.assertEqual(list(self.dir.glob("lock.*")), [])

    def test_red_step_gives_its_code_and_a_red_gate(self):
        result = self.gate("full", fail="cargo clippy")
        self.assertEqual(result.returncode, 1)
        self.assertRegex(result.stdout, r"(?m)^clippy=1 ")
        # The log tail is indented: a log line like `gate=0` must not read as a step line.
        self.assertRegex(result.stdout, r"(?m)^    stub failure$")
        # Later steps still run: one review round sees every failure.
        self.assertRegex(result.stdout, r"(?m)^architecture=0 ")

    def test_crate_gate_takes_touched_crates_and_their_dependents(self):
        result = self.gate("crate", "integ/x")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        calls = self.calls()
        self.assertIn("git diff --name-only integ/x...HEAD", calls)
        self.assertIn(
            "cargo clippy -p svelo-cli -p svelo-search --all-targets --locked -- -D warnings", calls
        )
        self.assertIn("cargo test -p svelo-cli -p svelo-search --locked --no-fail-fast", calls)
        self.assertIn("cargo test --workspace --features svelo-desktop/ui-live --locked --no-run", calls)

    def test_rdeps_lib_runs_lib_tests_only_without_workspace_no_run(self):
        result = self.gate("rdeps-lib", "integ/x")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        calls = self.calls()
        self.assertIn("cargo test -p svelo-cli -p svelo-search --lib --locked --no-fail-fast", calls)
        self.assertNotIn("cargo test --workspace --features svelo-desktop/ui-live --locked --no-run", calls)
        self.assertRegex(result.stdout, r"(?m)^test-lib=0 ")
        self.assertRegex(result.stdout, r"(?m)^architecture=0 ")

    def test_cli_or_mcp_diff_includes_desktop_contract_tests(self):
        for diff in ("crates/svelo-cli/src/args.rs\n", "crates/svelo-cli/src/mcp/tools.rs\n"):
            result = self.gate("crate", "integ/x", diff=diff)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            calls = self.calls()
            self.assertTrue(any("-p svelo-desktop" in c for c in calls), diff)

    def test_gate_no_longer_references_removed_svelo_mcp_crate(self):
        self.assertNotIn("svelo-mcp", GATE.read_text(encoding="utf-8"))

    def test_unknown_base_or_crate_stops_before_any_check(self):
        for fail in ("git diff", "cargo tree"):
            result = self.gate("crate", "integ/x", fail=fail)
            self.assertEqual(result.returncode, 2, fail)
            self.assertNotIn("fmt=", result.stdout)

    def test_diff_without_a_crate_skips_clippy_and_test_only_for_harmless_paths(self):
        result = self.gate("crate", "integ/x", diff="docs/y.md\nREADME.md\nscripts/checks/x.py\n.github/workflows/ci.yml\n")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn("clippy=", result.stdout)
        self.assertNotIn("test-build=", result.stdout)
        # Anything else may feed a crate's tests: no silent skip.
        for diff in ("fixtures/es/a.json\n", "Cargo.lock\n", "Cargo.toml\n", "examples/shop/a.js\n", "fixtures/x/arc42.md\n", "docs/y.md\n.cargo/config.toml\n"):
            result = self.gate("crate", "integ/x", diff=diff)
            self.assertEqual(result.returncode, 2, diff)
            self.assertNotIn("fmt=", result.stdout)
        result = self.gate("crate", "integ/x", "svelo-search", diff="fixtures/es/a.json\n")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertRegex(result.stdout, r"(?m)^clippy=0 ")

    def test_crate_gate_runs_benchmark_and_release_unittests_when_touched(self):
        bench = self.gate("crate", "integ/x", diff="scripts/benchmarks/validate_metrics.py\n")
        self.assertEqual(bench.returncode, 0, bench.stdout + bench.stderr)
        self.assertRegex(bench.stdout, r"(?m)^checks-benchmarks=0 ")
        self.assertNotIn("test-build=", bench.stdout)
        rel = self.gate("crate", "integ/x", diff="scripts/release/release_report.py\n")
        self.assertEqual(rel.returncode, 0, rel.stdout + rel.stderr)
        self.assertRegex(rel.stdout, r"(?m)^checks-release=0 ")
        self.assertNotIn("test-build=", rel.stdout)

    def test_second_gate_takes_the_second_slot(self):
        (self.dir / "lock.1.lock").mkdir()
        result = self.gate("full")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue((self.dir / "lock.1.lock").is_dir())
        self.assertFalse((self.dir / "lock.2.lock").exists())

    def test_full_dogfood_builds_cli_and_enables_project_compiler(self):
        result = self.gate("full")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertRegex(result.stdout, r"(?m)^dogfood=0 ")
        calls = self.calls()
        build_call = "cargo build --workspace --bin svelo --all-features --locked"
        check_call = "SVELO_TRUST_PROJECT_COMPILER=1 svelo check . --format text"
        self.assertIn(build_call, calls)
        self.assertIn(check_call, calls)
        self.assertLess(calls.index(build_call), calls.index(check_call))

        red_check = self.gate("full", fail="svelo check")
        self.assertEqual(red_check.returncode, 1)
        self.assertRegex(red_check.stdout, r"(?m)^dogfood=1 ")

        (self.dir / "calls").unlink()
        red_build = self.gate("full", fail="cargo build")
        self.assertEqual(red_build.returncode, 1)
        self.assertRegex(red_build.stdout, r"(?m)^dogfood=1 ")
        self.assertNotIn(check_call, self.calls())

        crate_result = self.gate("crate", "integ/x")
        self.assertEqual(crate_result.returncode, 0, crate_result.stdout + crate_result.stderr)
        self.assertNotIn("dogfood=", crate_result.stdout)

    def test_svelo_toml_change_selects_svelo_cli(self):
        result = self.gate("crate", "integ/x", diff=".svelo/svelo.toml\n")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("crates: svelo-cli", result.stdout)

    def test_crate_gate_runs_mcp_smoke_for_cli_mcp_and_integration_diffs(self):
        svelo_bin = str(self.dir / "target" / "debug" / "svelo")
        expected_scripts = (
            f"python3 scripts/integration/smoke_cli.py {svelo_bin}",
            f"python3 scripts/integration/test_change_context.py {svelo_bin}",
            f"python3 scripts/integration/test_architecture_findings.py {svelo_bin}",
            f"python3 scripts/integration/test_development_mcp.py {svelo_bin}",
            f"python3 scripts/integration/test_staged_mcp.py {svelo_bin}",
            f"python3 scripts/integration/test_branch_mcp.py {svelo_bin}",
        )
        for diff in (
            "crates/svelo-cli/src/mcp/tools.rs\n",
            "crates/svelo-cli/src/args.rs\n",
            "scripts/integration/smoke_cli.py\n",
        ):
            log_file = self.dir / "calls"
            if log_file.exists():
                log_file.unlink()
            result = self.gate("crate", "integ/x", diff=diff)
            self.assertEqual(result.returncode, 0, f"{diff}: {result.stdout}{result.stderr}")
            self.assertRegex(result.stdout, r"(?m)^mcp-smoke=0 ", diff)
            calls = self.calls()
            self.assertIn("cargo build -p svelo-cli --locked", calls, diff)
            for script_call in expected_scripts:
                self.assertIn(script_call, calls, diff)
            self.assertFalse(any("smoke_cli.py" in c and "--db" in c for c in calls), diff)

        log_file = self.dir / "calls"
        if log_file.exists():
            log_file.unlink()
        doc_result = self.gate("crate", "integ/x", diff="docs/y.md\n")
        self.assertEqual(doc_result.returncode, 0, doc_result.stdout + doc_result.stderr)
        self.assertNotIn("mcp-smoke=", doc_result.stdout)

    def test_mcp_smoke_failure_marks_gate_red(self):
        result = self.gate("full", fail="python3 scripts/integration/smoke_cli.py")
        self.assertEqual(result.returncode, 1)
        self.assertRegex(result.stdout, r"(?m)^mcp-smoke=1 ")

    def test_rdeps_lib_skips_mcp_smoke(self):
        result = self.gate("rdeps-lib", "integ/x", diff="crates/svelo-cli/src/args.rs\n")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn("mcp-smoke=", result.stdout)

    def test_crate_gate_skips_deleted_diff_crates_but_fails_closed_on_explicit_args(self):
        fail_deleted = "cargo tree --workspace -i svelo-deleted"
        diff = (
            "crates/svelo-deleted/Cargo.toml\n"
            "crates/svelo-deleted/src/lib.rs\n"
            "crates/svelo-search/src/x.rs\n"
            "crates/svelo-search/src/y.rs\n"
        )
        result = self.gate("crate", "integ/x", diff=diff, fail=fail_deleted)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        calls = self.calls()
        self.assertFalse(any("-i svelo-deleted" in c for c in calls), calls)
        search_tree = "cargo tree --workspace -i svelo-search -e normal,build,dev --prefix none --format {p}"
        self.assertEqual(calls.count(search_tree), 1, calls)

        (self.dir / "calls").unlink()
        explicit = self.gate(
            "crate", "integ/x", "svelo-deleted", diff="crates/svelo-search/src/x.rs\n", fail=fail_deleted
        )
        self.assertEqual(explicit.returncode, 2, explicit.stdout + explicit.stderr)
        self.assertNotIn("fmt=", explicit.stdout)
        self.assertIn("cargo tree failed for svelo-deleted", explicit.stderr)
        self.assertTrue(any("-i svelo-deleted" in c for c in self.calls()))

    def test_full_dogfood_runs_review_after_check_and_fails_closed(self):
        result = self.gate("full")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertRegex(result.stdout, r"(?m)^dogfood=0 ")
        calls = self.calls()
        check_call = "SVELO_TRUST_PROJECT_COMPILER=1 svelo check . --format text"
        review_call = "SVELO_TRUST_PROJECT_COMPILER=1 svelo review . --format text"
        self.assertIn(check_call, calls)
        self.assertIn(review_call, calls)
        self.assertLess(calls.index(check_call), calls.index(review_call))

        (self.dir / "calls").unlink()
        red_check = self.gate("full", fail="svelo check")
        self.assertEqual(red_check.returncode, 1)
        self.assertRegex(red_check.stdout, r"(?m)^dogfood=1 ")
        self.assertNotIn(review_call, self.calls())

        (self.dir / "calls").unlink()
        red_review = self.gate("full", fail="svelo review")
        self.assertEqual(red_review.returncode, 1)
        self.assertRegex(red_review.stdout, r"(?m)^dogfood=1 ")
        self.assertIn(check_call, self.calls())
        self.assertIn(review_call, self.calls())

    def test_dogfood_config_declares_tight_review_gates_and_iso_25010_goals(self):
        cfg = tomllib.loads((ROOT / ".svelo/svelo.toml").read_text(encoding="utf-8"))
        review = cfg.get("review", {})
        self.assertEqual(review.get("max_sdp_violations"), 0)
        self.assertEqual(review.get("max_tangledness"), 0.0)
        self.assertEqual(review.get("max_propagation_cost"), 0.20)

        goals = cfg.get("architecture", {}).get("goals", [])
        self.assertEqual(len(goals), 5)
        for goal in goals:
            self.assertTrue(goal.get("name", "").strip(), f"missing goal name: {goal}")
        actual = [
            (
                goal.get("attribute"),
                goal.get("sub_attribute"),
                bool(goal.get("enforce", False)),
                goal.get("thresholds", {}),
            )
            for goal in goals
        ]
        expected = [
            ("maintainability", "analysability", True, {"max_tangledness": 0.0, "max_propagation_cost": 0.20}),
            ("portability", None, True, {"max_unpinned_images": 0}),
            ("maintainability", "modularity", False, {}),
            ("maintainability", "testability", False, {}),
            ("reliability", None, False, {"min_coverage_percent": 70.0}),
        ]
        self.assertEqual(actual, expected)


if __name__ == "__main__":
    unittest.main()
