"""Guard MCP 4-KiB pagination loops against multi-omitted-stub overflow (#05)."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[2]
MCP_DIR = ROOT / "crates/svelo-cli/src/mcp"
BUDGET_IF = re.compile(r"\bif\b[^{;]*MAX_RESPONSE_BYTES[^{;]*\{", re.DOTALL)
OMITTED_ASSIGN = re.compile(r"\bomitted\s*=\s*true\s*;")
RETURNED_GUARD = re.compile(r"\bif\s+returned\s*>\s*0\s*\{\s*break\s*;\s*\}")
PROCESSED_GUARD = re.compile(r"\bif\s+processed\s*>\s*0\s*\{\s*break\s*;\s*\}")
TRAILING_BREAK = re.compile(r"\bbreak\s*;\s*\Z")


def _extract_budget_blocks(text: str) -> list[tuple[int, str]]:
    """Return (line_number, body_text) for every `if ... MAX_RESPONSE_BYTES ... { ... }` block."""
    blocks = []
    for match in BUDGET_IF.finditer(text):
        start = match.end()
        depth = 1
        i = start
        while i < len(text) and depth > 0:
            ch = text[i]
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
            i += 1
        if depth == 0:
            line = text.count("\n", 0, match.start()) + 1
            blocks.append((line, text[start : i - 1]))
    return blocks


class McpPaginationGuardTests(unittest.TestCase):
    def test_no_mcp_omission_loop_can_emit_multiple_omitted_stubs(self):
        hits = []
        for path in sorted(MCP_DIR.glob("*.rs")):
            text = path.read_text(encoding="utf-8")
            rel = path.relative_to(ROOT)
            for line, body in _extract_budget_blocks(text):
                if not OMITTED_ASSIGN.search(body):
                    continue
                if RETURNED_GUARD.search(body) or not PROCESSED_GUARD.search(body) or not TRAILING_BREAK.search(body.rstrip()):
                    hits.append(f"{rel}:{line}")
        self.assertEqual(
            hits,
            [],
            "MCP pagination loops setting `omitted = true;` must guard with "
            "`if processed > 0 { break; }` and end the omission branch with `break;`: "
            f"{hits}",
        )


if __name__ == "__main__":
    unittest.main()
