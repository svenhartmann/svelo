"""Runs gate.sh against stub tools: one exit code per step, red stays red."""
import os
from pathlib import Path
import subprocess
import tempfile
import time
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
GATE = ROOT / "scripts/checks/gate.sh"
EXPECTED_MANIFEST_DIR_CRATES = [
    "svelo-cli",
    "svelo-desktop",
    "svelo-engine",
    "svelo-flow-server",
    "svelo-search",
    "svelo-semantic",
    "svelo-services",
]

# One stub for every tool the gate calls. It logs the call and fails for the
# call prefix in $STUB_FAIL.
STUB = r"""#!/bin/sh
call="$(basename "$0") $*"
case "$call" in
  "svelo "*) echo "SVELO_TRUST_PROJECT_COMPILER=${SVELO_TRUST_PROJECT_COMPILER:-} $call" >> "$STUB_LOG" ;;
  *) echo "$call" >> "$STUB_LOG" ;;
esac
if [ -n "${STUB_ARGV_LOG:-}" ]; then
  out=$(printf '%d\037%s' "$#" "$(basename "$0")"; for arg in "$@"; do printf '\037%s' "$arg"; done)
  printf '%s\n' "$out" >> "$STUB_ARGV_LOG"
fi
case "$call" in
  "sysctl -n vm.loadavg") echo "{ 1.00 1.00 1.00 }" ;;
  "sysctl -n hw.ncpu") echo 16 ;;
  "git diff"*) printf '%b' "${STUB_DIFF:-crates/svelo-search/src/x.rs\ndocs/y.md\n}" ;;
  "git rev-parse"*"--git-common-dir"*) printf '%s\n' "${STUB_GIT_COMMON_DIR:-}" ;;
  "rustc --version") printf '%s\n' "${STUB_RUSTC_VERSION:-rustc 1.101.0 (stub)}" ;;
  "cargo tree"*) printf 'svelo-search v0.1.0 (/x)\nsvelo-cli v0.1.0 (/x)\n' ;;
esac
case "$call" in ${STUB_FAIL:-__none__}*) echo "stub failure"; exit 1 ;; esac
exit 0
"""

CAFFEINATE_STUB = r"""#!/bin/sh
if [ -n "${CAFFEINATE_LOG:-}" ]; then
  out=$(printf '%d\037%s' "$#" "$(basename "$0")"; for arg in "$@"; do printf '\037%s' "$arg"; done)
  printf '%s\n' "$out" >> "$CAFFEINATE_LOG"
fi
exit 0
"""


class GateTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        bin_dir = self.dir / "bin"
        bin_dir.mkdir()
        for tool in ("cargo", "python3", "sysctl", "git", "rustc"):
            stub = bin_dir / tool
            stub.write_text(STUB)
            stub.chmod(0o755)
        caff = bin_dir / "caffeinate"
        caff.write_text(CAFFEINATE_STUB)
        caff.chmod(0o755)
        self.git_common = self.dir / "git-common"
        self.git_common.mkdir()
        target_debug = self.dir / "target" / "debug"
        target_debug.mkdir(parents=True)
        svelo_stub = target_debug / "svelo"
        svelo_stub.write_text(STUB)
        svelo_stub.chmod(0o755)
        self.env = {
            "PATH": f"{bin_dir}:/usr/bin:/bin",
            "STUB_LOG": str(self.dir / "calls"),
            "STUB_ARGV_LOG": str(self.dir / "argv.log"),
            "STUB_GIT_COMMON_DIR": str(self.git_common),
            "GATE_LOCK": str(self.dir / "lock"),
            "GATE_LOG_DIR": str(self.dir / "logs"),
            "CARGO_TARGET_DIR": str(self.dir / "target"),
            "GATE_NO_CAFFEINATE": "1",
        }

    def tearDown(self):
        self.tmp.cleanup()

    def _build_env(self, fail=None, diff=None, extra_env=None):
        env = dict(self.env)
        if fail:
            env["STUB_FAIL"] = fail
        if diff:
            env["STUB_DIFF"] = diff
        if extra_env:
            for key, value in extra_env.items():
                if value is None:
                    env.pop(key, None)
                else:
                    env[key] = value
        return env

    def gate(self, *args, fail=None, diff=None, env=None):
        return subprocess.run(
            [str(GATE), *args],
            cwd=ROOT,
            env=self._build_env(fail=fail, diff=diff, extra_env=env),
            capture_output=True,
            text=True,
        )

    def _run_gate_with_pid(self, *args, fail=None, diff=None, env=None):
        proc = subprocess.Popen(
            [str(GATE), *args],
            cwd=ROOT,
            env=self._build_env(fail=fail, diff=diff, extra_env=env),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        stdout, stderr = proc.communicate()
        return proc.pid, proc.returncode, stdout, stderr

    def calls(self):
        log = self.dir / "calls"
        return log.read_text(encoding="utf-8").splitlines() if log.exists() else []

    def argv_calls(self, path=None):
        log = path or (self.dir / "argv.log")
        if not log.exists():
            return []
        entries = []
        for line in log.read_text(encoding="utf-8").splitlines():
            parts = line.split("\x1f")
            argc = int(parts[0])
            argv = parts[1:]
            self.assertEqual(len(argv), argc + 1, f"malformed argv entry: {line!r}")
            entries.append(argv)
        return entries

    def _clear_logs(self):
        for name in ("calls", "argv.log"):
            p = self.dir / name
            if p.exists():
                p.unlink()

    def _parse_cargo_clean_argv(self, argv):
        self.assertEqual(argv[:2], ["cargo", "clean"], argv)
        crates = []
        target_dirs = []
        i = 2
        while i < len(argv):
            if argv[i] == "-p" and i + 1 < len(argv):
                crates.append(argv[i + 1])
                i += 2
            elif argv[i] == "--target-dir" and i + 1 < len(argv):
                target_dirs.append(argv[i + 1])
                i += 2
            elif argv[i] in ("--locked", "-q", "--quiet"):
                i += 1
            else:
                self.fail(f"unexpected cargo clean argument in {argv!r}")
        return crates, target_dirs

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

    def test_shared_target_dir_cleans_manifest_dir_crates_on_worktree_switch(self):
        """SPEC: P1 — Switching worktrees cleans only CARGO_MANIFEST_DIR crates once."""
        deps_dir = self.dir / "target" / "debug" / "deps"
        deps_dir.mkdir(parents=True)
        stamp = self.dir / "target" / ".svelo-worktree-root"
        stamp.write_text("/tmp/deleted-other-worktree\n", encoding="utf-8")

        first = self.gate("rdeps-lib", "integ/x")
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        clean_argvs = [a for a in self.argv_calls() if a[:2] == ["cargo", "clean"]]
        self.assertEqual(len(clean_argvs), 1, self.argv_calls())
        cleaned_crates, target_dirs = self._parse_cargo_clean_argv(clean_argvs[0])
        self.assertEqual(sorted(cleaned_crates), EXPECTED_MANIFEST_DIR_CRATES)
        self.assertNotIn("svelo-desktop-ui", cleaned_crates)
        self.assertEqual(target_dirs, [str(self.dir / "target")])
        self.assertEqual(stamp.read_text(encoding="utf-8").strip(), str(ROOT.resolve()))

        self._clear_logs()
        second = self.gate("rdeps-lib", "integ/x")
        self.assertEqual(second.returncode, 0, second.stdout + second.stderr)
        self.assertEqual([a for a in self.argv_calls() if a[:2] == ["cargo", "clean"]], [])

        # Fail-closed when cargo clean fails: do not advance the worktree stamp or run fmt.
        stamp.write_text("/tmp/deleted-other-worktree\n", encoding="utf-8")
        self._clear_logs()
        failed_clean = self.gate("rdeps-lib", "integ/x", fail="cargo clean")
        self.assertEqual(failed_clean.returncode, 2, failed_clean.stdout + failed_clean.stderr)
        self.assertNotIn("fmt=", failed_clean.stdout)
        self.assertEqual(stamp.read_text(encoding="utf-8").strip(), "/tmp/deleted-other-worktree")
        self.assertEqual(list(self.dir.glob("lock.*")), [])

    def test_shared_target_dir_preserves_spaces_and_special_chars_in_argv(self):
        """SPEC: P1 — Target paths with spaces/glob chars stay a single --target-dir argv entry."""
        spaced_target = self.dir / "my target dir [1]"
        (spaced_target / "debug" / "deps").mkdir(parents=True)
        stamp = spaced_target / ".svelo-worktree-root"
        stamp.write_text("/tmp/other worktree [old]\n", encoding="utf-8")

        result = self.gate("rdeps-lib", "integ/x", env={"CARGO_TARGET_DIR": str(spaced_target)})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        clean_argvs = [a for a in self.argv_calls() if a[:2] == ["cargo", "clean"]]
        self.assertEqual(len(clean_argvs), 1, self.argv_calls())
        cleaned_crates, target_dirs = self._parse_cargo_clean_argv(clean_argvs[0])
        self.assertEqual(sorted(cleaned_crates), EXPECTED_MANIFEST_DIR_CRATES)
        self.assertEqual(target_dirs, [str(spaced_target)])
        self.assertEqual(stamp.read_text(encoding="utf-8").strip(), str(ROOT.resolve()))

        self._clear_logs()
        second = self.gate("rdeps-lib", "integ/x", env={"CARGO_TARGET_DIR": str(spaced_target)})
        self.assertEqual(second.returncode, 0, second.stdout + second.stderr)
        self.assertEqual([a for a in self.argv_calls() if a[:2] == ["cargo", "clean"]], [])

    def test_toolchain_check_caches_on_matching_rustc_and_skips_stamp_on_failure(self):
        """SPEC: P2 — toolchain-check caches by rustc --version, skips stamp on failure, full updates it."""
        stamp = self.git_common / ".svelo-clippy-all-rustc"
        clippy_cmd = "cargo clippy --workspace --all-targets --all-features --locked -- -D warnings"
        self.assertFalse(stamp.exists())

        # (a) Cold / cache miss runs --all-features clippy and writes rustc --version stamp.
        miss = self.gate("toolchain-check", env={"STUB_RUSTC_VERSION": "rustc 1.101.0 (test)"})
        self.assertEqual(miss.returncode, 0, miss.stdout + miss.stderr)
        self.assertRegex(miss.stdout, r"(?m)^toolchain-clippy=0 ")
        self.assertNotIn("fmt=", miss.stdout)
        self.assertIn(clippy_cmd, self.calls())
        self.assertTrue(stamp.is_file())
        self.assertEqual(stamp.read_text(encoding="utf-8").strip(), "rustc 1.101.0 (test)")
        self.assertEqual(list(self.dir.glob("lock.*")), [])

        # (b) Second run with matching rustc --version hits cache without invoking cargo clippy.
        self._clear_logs()
        hit = self.gate("toolchain-check", env={"STUB_RUSTC_VERSION": "rustc 1.101.0 (test)"})
        self.assertEqual(hit.returncode, 0, hit.stdout + hit.stderr)
        self.assertRegex(hit.stdout, r"(?m)^toolchain-clippy=0 ")
        self.assertFalse(any(c.startswith("cargo clippy") for c in self.calls()), self.calls())
        self.assertEqual(list(self.dir.glob("lock.*")), [])

        # (c) Failing clippy on toolchain upgrade exits non-zero and preserves previous stamp.
        self._clear_logs()
        red_upgrade = self.gate(
            "toolchain-check",
            fail="cargo clippy",
            env={"STUB_RUSTC_VERSION": "rustc 1.102.0 (test)"},
        )
        self.assertEqual(red_upgrade.returncode, 1, red_upgrade.stdout + red_upgrade.stderr)
        self.assertRegex(red_upgrade.stdout, r"(?m)^toolchain-clippy=1 ")
        self.assertIn(clippy_cmd, self.calls())
        self.assertEqual(stamp.read_text(encoding="utf-8").strip(), "rustc 1.101.0 (test)")

        # Failing clippy without an existing stamp does not create one.
        stamp.unlink()
        self._clear_logs()
        red_cold = self.gate(
            "toolchain-check",
            fail="cargo clippy",
            env={"STUB_RUSTC_VERSION": "rustc 1.102.0 (test)"},
        )
        self.assertEqual(red_cold.returncode, 1, red_cold.stdout + red_cold.stderr)
        self.assertFalse(stamp.exists())

        # (d) gate.sh full skips stamp on failing clippy and writes stamp on green clippy.
        self._clear_logs()
        full_red = self.gate("full", fail="cargo clippy", env={"STUB_RUSTC_VERSION": "rustc 1.102.0 (test)"})
        self.assertEqual(full_red.returncode, 1, full_red.stdout + full_red.stderr)
        self.assertFalse(stamp.exists())

        self._clear_logs()
        full_green = self.gate("full", env={"STUB_RUSTC_VERSION": "rustc 1.102.0 (test)"})
        self.assertEqual(full_green.returncode, 0, full_green.stdout + full_green.stderr)
        self.assertTrue(stamp.is_file())
        self.assertEqual(stamp.read_text(encoding="utf-8").strip(), "rustc 1.102.0 (test)")

        # Subsequent toolchain-check with the same rustc version now hits the cache written by full.
        self._clear_logs()
        post_full_hit = self.gate("toolchain-check", env={"STUB_RUSTC_VERSION": "rustc 1.102.0 (test)"})
        self.assertEqual(post_full_hit.returncode, 0, post_full_hit.stdout + post_full_hit.stderr)
        self.assertFalse(any(c.startswith("cargo clippy") for c in self.calls()), self.calls())

    def test_caffeinate_opt_out_and_pid_bound_invocation(self):
        """SPEC: P4 — gate.sh runs caffeinate -i -w <pid> unless GATE_NO_CAFFEINATE=1."""
        opt_out_log = self.dir / "caffeinate-opt-out.argv"
        _, rc, out, err = self._run_gate_with_pid(
            "rdeps-lib",
            "integ/x",
            env={"GATE_NO_CAFFEINATE": "1", "CAFFEINATE_LOG": str(opt_out_log)},
        )
        self.assertEqual(rc, 0, out + err)
        time.sleep(0.05)
        self.assertEqual(self.argv_calls(opt_out_log), [])

        for label, flag in (("unset", None), ("0", "0")):
            log = self.dir / f"caffeinate-{label}.argv"
            pid, rc, out, err = self._run_gate_with_pid(
                "rdeps-lib",
                "integ/x",
                env={"GATE_NO_CAFFEINATE": flag, "CAFFEINATE_LOG": str(log)},
            )
            self.assertEqual(rc, 0, out + err)
            deadline = time.monotonic() + 1.0
            entries = self.argv_calls(log)
            while not entries and time.monotonic() < deadline:
                time.sleep(0.01)
                entries = self.argv_calls(log)
            self.assertEqual(
                len(entries),
                1,
                f"expected caffeinate -i -w {pid} when GATE_NO_CAFFEINATE={label}, got {entries}",
            )
            self.assertEqual(entries[0], ["caffeinate", "-i", "-w", str(pid)])
            self.assertRegex(entries[0][3], r"^\d+\Z")

    def test_shared_target_dir_cleans_on_cargo_101_debug_build_layout_without_deps(self):
        """SPEC: P1 — Cargo 1.101 debug/build layout without debug/deps triggers stale crate clean."""
        build_dir = self.dir / "target" / "debug" / "build"
        build_dir.mkdir(parents=True)
        self.assertFalse((self.dir / "target" / "debug" / "deps").exists())
        stamp = self.dir / "target" / ".svelo-worktree-root"
        stamp.write_text("/tmp/deleted-other-worktree\n", encoding="utf-8")

        first = self.gate("rdeps-lib", "integ/x")
        self.assertEqual(first.returncode, 0, first.stdout + first.stderr)
        clean_argvs = [a for a in self.argv_calls() if a[:2] == ["cargo", "clean"]]
        self.assertEqual(len(clean_argvs), 1, self.argv_calls())
        cleaned_crates, target_dirs = self._parse_cargo_clean_argv(clean_argvs[0])
        self.assertEqual(sorted(cleaned_crates), EXPECTED_MANIFEST_DIR_CRATES)
        self.assertNotIn("svelo-desktop-ui", cleaned_crates)
        self.assertEqual(target_dirs, [str(self.dir / "target")])
        self.assertEqual(stamp.read_text(encoding="utf-8").strip(), str(ROOT.resolve()))

        self._clear_logs()
        second = self.gate("rdeps-lib", "integ/x")
        self.assertEqual(second.returncode, 0, second.stdout + second.stderr)
        self.assertEqual([a for a in self.argv_calls() if a[:2] == ["cargo", "clean"]], [])


if __name__ == "__main__":
    unittest.main()
