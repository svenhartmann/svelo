"""Runs report_html.sh with a fake svelo binary; no network."""
import os
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / "report_html.sh"
ACTION_YML = HERE.parents[1] / "action.yml"

FAKE_SVELO = textwrap.dedent("""\
    #!/bin/sh
    echo "$*" >> "$FAKE_LOG"
    while [ $# -gt 0 ]; do
        if [ "$1" = --out ]; then
            printf '<!DOCTYPE html><title>fake</title>\\n' > "$2"
        fi
        shift
    done
    exit "${FAKE_EXIT:-0}"
""")


class ReportHtmlScriptTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.binary = self.root / "svelo"
        self.binary.write_text(FAKE_SVELO)
        self.binary.chmod(0o755)
        self.output = self.root / "github_output"
        self.output.write_text("")
        self.log = self.root / "calls.log"
        self.env = dict(
            os.environ,
            SVELO_BIN=str(self.binary),
            FAKE_LOG=str(self.log),
            GITHUB_OUTPUT=str(self.output),
        )

    def outputs(self):
        return dict(
            line.split("=", 1) for line in self.output.read_text().splitlines() if "=" in line
        )

    def run_script(self, out_file, exit_code=0, path="."):
        env = dict(self.env, FAKE_EXIT=str(exit_code), SVELO_PATH=path)
        if out_file is not None:
            env["SVELO_HTML_REPORT_FILE"] = str(out_file)
        else:
            env.pop("SVELO_HTML_REPORT_FILE", None)
        return subprocess.run(["sh", str(SCRIPT)], env=env, capture_output=True, text=True)

    def test_success_writes_html_and_sets_github_output(self):
        target = self.root / "report.html"
        run = self.run_script(target, path="examples/demo")
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertIn("<!DOCTYPE html>", target.read_text())
        self.assertEqual(self.outputs()["html-report-file"], str(target))
        self.assertIn(f"report examples/demo --format html --out {target}", self.log.read_text())

    def test_creates_nested_parent_directories(self):
        target = self.root / "nested" / "sub" / "svelo-report.html"
        run = self.run_script(target)
        self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
        self.assertTrue(target.is_file())
        self.assertEqual(self.outputs()["html-report-file"], str(target))

    def test_nonzero_exit_codes_propagate_with_error_annotation(self):
        for code in (1, 2, 3):
            with self.subTest(code=code):
                target = self.root / f"fail-{code}.html"
                run = self.run_script(target, exit_code=code)
                self.assertEqual(run.returncode, code)
                self.assertIn("::error", run.stdout)

    def test_missing_output_env_var_fails_before_invoking_binary(self):
        run = self.run_script(None)
        self.assertNotEqual(run.returncode, 0)
        self.assertFalse(self.log.exists(), "must not invoke svelo when required env is missing")

    def test_action_yml_validates_input_and_uploads_before_gate(self):
        text = ACTION_YML.read_text(encoding="utf-8")
        for needle in (
            "html-report:",
            "html-report-file:",
            "html-report-artifact:",
            "HTML_REPORT:",
            "Generate HTML report",
            "Upload HTML report artifact",
            "actions/upload-artifact@v4",
        ):
            self.assertIn(needle, text)
        gen_idx = text.index("Generate HTML report")
        up_idx = text.index("Upload HTML report artifact")
        gate_idx = text.index("Gate on svelo check")
        self.assertLess(gen_idx, up_idx)
        self.assertLess(up_idx, gate_idx)


if __name__ == "__main__":
    unittest.main()
