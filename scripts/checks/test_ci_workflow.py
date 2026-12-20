import re
import unittest
from pathlib import Path

CI = (Path(__file__).resolve().parents[2] / ".github/workflows/ci.yml").read_text()


def step(name):
    """Text of the step with this name (up to the next step or job)."""
    m = re.search(rf"- name: {re.escape(name)}\n(.*?)(?=\n      - |\n  \S|\Z)", CI, re.S)
    assert m, f"step {name!r} missing"
    return m.group(1)


class CiWorkflow(unittest.TestCase):
    def test_live_jobs_use_ui_live_without_job_limit(self):
        self.assertNotIn("-j 2", CI)
        self.assertIn("--features svelo-desktop/ui-live", step("Test slim"))
        self.assertIn("--all-features", step("Clippy"))
        self.assertIn("--all-features", step("Test DB feature"))

    def test_native_ui_job_checks_generated_code_without_ui_live(self):
        job = CI.split("\n  native-ui:\n", 1)
        self.assertEqual(len(job), 2, "job native-ui missing")
        body = job[1].split("\n  java21-complexity:", 1)[0]
        self.assertIn("cargo build -p svelo-desktop --locked", body)
        self.assertIn("cargo clippy -p svelo-desktop-ui -p svelo-desktop --all-targets --locked", body)
        self.assertIn("CARGO_BUILD_JOBS: '1'", step("Clippy compiled UI"))
        self.assertNotIn("ui-live", body)
        self.assertIn("swapon", body)

    def test_swap_only_in_native_ui(self):
        check = CI.split("\n  native-ui:", 1)[0]
        self.assertNotIn("swapon", check)

    def test_dogfood_step_enables_project_compiler(self):
        dogfood = step("Source analysis (dogfooding with R30 review gates)")
        self.assertIn("SVELO_TRUST_PROJECT_COMPILER: '1'", dogfood)
        self.assertIn("./target/debug/svelo check . --format text", dogfood)
        self.assertIn("./target/debug/svelo review . --format text", dogfood)

    def test_db_smoke_reuses_workspace_feature_graph_and_has_cold_cache_headroom(self):
        smoke = step("CLI and MCP transport smoke test with DB")
        self.assertIn("cargo build --workspace --bin svelo --all-features --locked", smoke)
        check = CI.split("\n  native-ui:\n", 1)[0]
        self.assertIn("timeout-minutes: 120", check)


if __name__ == "__main__":
    unittest.main()
