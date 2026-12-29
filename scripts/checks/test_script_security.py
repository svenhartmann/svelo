"""AST security guard for production Python scripts under scripts/{benchmarks,release,action}."""
import ast
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT_DIRS = ("scripts/benchmarks", "scripts/release", "scripts/action")
REQUIRED_GIT_CLONE_FLAGS = (
    "http.followRedirects=false",
    "protocol.allow=never",
    "core.symlinks=false",
    "submodule.recurse=false",
)


def _production_scripts():
    files = []
    for rel in SCRIPT_DIRS:
        directory = ROOT / rel
        if directory.is_dir():
            files.extend(p for p in sorted(directory.glob("*.py")) if not p.name.startswith("test_"))
    return files


def _uses_multiline(call):
    return any("MULTILINE" in ast.unparse(node) for node in [*call.args[1:], *(k.value for k in call.keywords)])


class ScriptSecurityGuardTests(unittest.TestCase):
    def test_no_shell_true_or_unanchored_dollar_regex(self):
        issues = []
        for path in _production_scripts():
            tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
            rel = path.relative_to(ROOT)
            for node in ast.walk(tree):
                if not isinstance(node, ast.Call):
                    continue
                name = ast.unparse(node.func)
                for kw in node.keywords:
                    if kw.arg == "shell" and isinstance(kw.value, ast.Constant) and kw.value.value is True:
                        issues.append(f"{rel}:{node.lineno}: shell=True forbidden")
                if name in ("re.compile", "re.match", "re.fullmatch") and node.args:
                    first = node.args[0]
                    if isinstance(first, ast.Constant) and isinstance(first.value, str):
                        if first.value.endswith("$") and not _uses_multiline(node):
                            issues.append(f"{rel}:{node.lineno}: use \\Z instead of $ to reject trailing newline")
        self.assertEqual(issues, [], "\n".join(issues))

    def test_git_clone_commands_set_hardening_flags(self):
        issues = []
        for path in _production_scripts():
            tree = ast.parse(path.read_text(encoding="utf-8"), filename=str(path))
            rel = path.relative_to(ROOT)
            for node in ast.walk(tree):
                if isinstance(node, (ast.List, ast.Tuple)):
                    elems = [e.value for e in node.elts if isinstance(e, ast.Constant) and isinstance(e.value, str)]
                    if len(elems) >= 2 and elems[0] == "git" and "clone" in elems:
                        missing = [f for f in REQUIRED_GIT_CLONE_FLAGS if f not in elems]
                        if missing:
                            issues.append(f"{rel}:{node.lineno}: git clone missing -c flags: {missing}")
        self.assertEqual(issues, [], "\n".join(issues))


if __name__ == "__main__":
    unittest.main()
