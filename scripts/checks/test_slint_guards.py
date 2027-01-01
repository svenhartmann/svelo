"""Static Slint guards against recurring cross-platform shortcut and padded-width UX bugs (SPEC: P3)."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
UI_DIR = ROOT / "crates/svelo-desktop-ui/ui"
COMMAND_EXEMPT = {"widgets.slint", "command_palette.slint"}
DUP_CMD_TEXT = re.compile(r'\btext:[^;]*"[^"\n;]*⌘')
PARENT_WIDTH_DIV = re.compile(
    r"^\s*(?:(?:in|out|in-out|private)\s+)?property\s*<length>\s+[^:]+:[^;]*\bparent\.width\s*/"
)


def scan_slint(name: str, text: str) -> list[str]:
    lines = text.splitlines()
    issues: list[str] = []
    if name not in COMMAND_EXEMPT:
        for idx, line in enumerate(lines, 1):
            if line.lstrip().startswith("//"):
                continue
            if "Icons.command" in line:
                window = "\n".join(lines[max(0, idx - 6) : min(len(lines), idx + 8)])
                if "Theme.platform" not in window:
                    issues.append(
                        f"{name}:{idx}: Icons.command must branch on Theme.platform (Windows/Linux use Ctrl+K)"
                    )
                if DUP_CMD_TEXT.search(window):
                    issues.append(
                        f"{name}:{idx}: Icons.command paired with literal ⌘ text duplicates the command glyph"
                    )
    for idx, line in enumerate(lines, 1):
        if line.lstrip().startswith("//"):
            continue
        if PARENT_WIDTH_DIV.search(line):
            issues.append(
                f"{name}:{idx}: property <length> divides parent.width; use self.width inside padded containers"
            )
    return issues


class SlintGuardTests(unittest.TestCase):
    def test_all_ui_slint_files_pass_static_ux_guards(self):
        """SPEC: P3 — All UI .slint files pass static shortcut and padded-width guards."""
        slint_files = sorted(UI_DIR.glob("*.slint"))
        self.assertGreater(len(slint_files), 0, f"no .slint files found under {UI_DIR}")
        hits: list[str] = []
        for path in slint_files:
            hits.extend(scan_slint(path.name, path.read_text(encoding="utf-8")))
        self.assertEqual(hits, [], "\n".join(hits))

    def test_guards_catch_known_regression_patterns(self):
        """SPEC: P3 — Historical regression patterns (02/07/08) are caught deterministically."""
        dup = (
            "Button {\n"
            "  icon: Icons.command;\n"
            '  text: Theme.platform == 0 ? "⌘K" : "Ctrl+K";\n'
            "}"
        )
        dup_hits = scan_slint("app.slint", dup)
        self.assertEqual(len(dup_hits), 1, dup_hits)
        self.assertIn("⌘", dup_hits[0])

        dup_reversed = (
            "Button {\n"
            "  icon: Icons.command;\n"
            '  text: Theme.platform != 0 ? "Ctrl+K" : "⌘K";\n'
            "}"
        )
        self.assertEqual(len(scan_slint("app.slint", dup_reversed)), 1)

        unbranched = (
            "HorizontalLayout {\n"
            "  Icon { icon: Icons.command; }\n"
            '  Text { text: "K"; }\n'
            "}"
        )
        unbranched_hits = scan_slint("cockpit_rail.slint", unbranched)
        self.assertEqual(len(unbranched_hits), 1, unbranched_hits)
        self.assertIn("Theme.platform", unbranched_hits[0])

        padded = (
            "plot := Rectangle {\n"
            "  property <length> col-w: parent.width / self.count;\n"
            "}"
        )
        padded_hits = scan_slint("testability_cockpit.slint", padded)
        self.assertEqual(len(padded_hits), 1, padded_hits)
        self.assertIn("parent.width", padded_hits[0])

        qualified_padded = (
            "plot := Rectangle {\n"
            "  private property <length> col-w: parent.width / 4;\n"
            "}"
        )
        self.assertEqual(len(scan_slint("testability_cockpit.slint", qualified_padded)), 1)

    def test_guards_allow_valid_lookalikes_and_exempt_files(self):
        """SPEC: P3 — Valid platform branches, tooltips with ⌘, self.width, comments, and exempt files pass."""
        valid_button_with_tooltip = (
            "Button {\n"
            '  icon: Theme.platform == 0 ? Icons.command : "";\n'
            '  text: Theme.platform == 0 ? "K" : "Ctrl+K";\n'
            '  tip: Theme.platform == 0 ? @tr("Command palette") + " · ⌘K" : "Ctrl+K";\n'
            "}"
        )
        self.assertEqual(scan_slint("app.slint", valid_button_with_tooltip), [])

        exempt_snippet = 'Icon { icon: Icons.command; }\nText { text: "⌘K"; }'
        for exempt_name in ("widgets.slint", "command_palette.slint"):
            self.assertEqual(scan_slint(exempt_name, exempt_snippet), [])

        safe_widths = (
            "plot := Rectangle {\n"
            "  property <length> col-w: self.width / self.count;\n"
            "  x: (parent.width - self.width) / 2;\n"
            "  width: parent.width * 0.5;\n"
            "  // property <length> old-col-w: parent.width / self.count;\n"
            "  // Icons.command without Theme.platform in comment\n"
            "}"
        )
        self.assertEqual(scan_slint("testability_cockpit.slint", safe_widths), [])


if __name__ == "__main__":
    unittest.main()
