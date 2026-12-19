"""Runs scripts/hooks/pre-push against throwaway git repos and a stub gate."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
HOOK = ROOT / "scripts/hooks/pre-push"
ZERO_SHA = "0" * 40

STUB_GATE = """#!/bin/sh
echo "$*" >> "$STUB_LOG"
exit "${STUB_EXIT:-0}"
"""


def git(repo, *args):
    result = subprocess.run(
        ["git", "-C", str(repo), *args],
        check=True,
        capture_output=True,
        text=True,
    )
    return result.stdout.strip()


class PrePushTests(unittest.TestCase):
    def setUp(self):
        self.repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.repo)
        self.log = self.repo.parent / f"{self.repo.name}.gate-calls"
        self.addCleanup(lambda: self.log.exists() and self.log.unlink())
        self.gate = self.repo.parent / f"{self.repo.name}.stub-gate.sh"
        self.gate.write_text(STUB_GATE)
        self.gate.chmod(0o755)
        self.addCleanup(lambda: self.gate.exists() and self.gate.unlink())

        git(self.repo, "init", "-q", "-b", "main")
        self.commit_file("README.md", "initial\n", "initial commit")
        self.base_sha = git(self.repo, "rev-parse", "HEAD")

    def commit_file(self, relpath, content, message):
        path = self.repo / relpath
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        git(self.repo, "add", relpath)
        git(
            self.repo,
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "--no-verify",
            "-m",
            message,
        )
        return git(self.repo, "rev-parse", "HEAD")

    def run_hook(self, lines, exit_code=0, skip=False):
        env = dict(
            os.environ,
            SVELO_GATE_BIN=str(self.gate),
            STUB_LOG=str(self.log),
            STUB_EXIT=str(exit_code),
        )
        if skip:
            env["SVELO_SKIP_PRE_PUSH"] = "1"
        else:
            env.pop("SVELO_SKIP_PRE_PUSH", None)
        return subprocess.run(
            [str(HOOK)],
            cwd=self.repo,
            env=env,
            input=lines,
            capture_output=True,
            text=True,
        )

    def calls(self):
        return self.log.read_text().splitlines() if self.log.exists() else []

    def test_feature_branch_push_skips_gate(self):
        head = self.commit_file("crates/svelo-core/src/lib.rs", "pub fn a() {}\n", "feat")
        result = self.run_hook(f"refs/heads/feat/x {head} refs/heads/feat/x {self.base_sha}\n")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.calls(), [])

    def test_deleting_main_skips_gate(self):
        result = self.run_hook(f"(delete) {ZERO_SHA} refs/heads/main {self.base_sha}\n")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.calls(), [])

    def test_main_push_with_crate_change_runs_crate_gate(self):
        head = self.commit_file("crates/svelo-core/src/lib.rs", "pub fn a() {}\n", "crate change")
        result = self.run_hook(f"refs/heads/main {head} refs/heads/main {self.base_sha}\n")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.calls(), [f"crate {self.base_sha}"])

    def test_main_push_blocked_when_gate_fails(self):
        head = self.commit_file("crates/svelo-core/src/lib.rs", "pub fn a() {}\n", "crate change")
        result = self.run_hook(f"refs/heads/main {head} refs/heads/main {self.base_sha}\n", exit_code=1)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(self.calls(), [f"crate {self.base_sha}"])

    def test_main_push_with_root_or_fixture_change_runs_full_gate(self):
        for relpath in ("Cargo.lock", "fixtures/x.json"):
            with self.subTest(relpath=relpath):
                if self.log.exists():
                    self.log.unlink()
                prev = git(self.repo, "rev-parse", "HEAD")
                head = self.commit_file(relpath, "data\n", f"touch {relpath}")
                result = self.run_hook(f"refs/heads/main {head} refs/heads/main {prev}\n")
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertEqual(self.calls(), ["full"])

    def test_skip_env_bypasses_gate(self):
        head = self.commit_file("crates/svelo-core/src/lib.rs", "pub fn a() {}\n", "crate change")
        result = self.run_hook(f"refs/heads/main {head} refs/heads/main {self.base_sha}\n", skip=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(self.calls(), [])
        self.assertIn("SVELO_SKIP_PRE_PUSH=1", result.stderr)


if __name__ == "__main__":
    unittest.main()
