"""Offline unit and adversarial security tests for validate_metrics.py (R7).

Runs completely offline without network access or a compiled `svelo` binary by
using a self-contained Python CLI stub in an isolated `TemporaryDirectory`.
"""

import ast
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import time
import unittest

BENCH_DIR = Path(__file__).resolve().parent
REPO_ROOT = BENCH_DIR.parents[1]
RUNNER_PATH = BENCH_DIR / "validate_metrics.py"
CASES_PATH = BENCH_DIR / "metric_benchmark_cases.json"
README_PATH = REPO_ROOT / "scripts" / "README.md"
REQUIRED_OFFLINE_IDS = (
    "lakos-chain",
    "lakos-tree",
    "design-rule-star",
    "hub-and-cycle",
)
REQUIRED_LIVE_REPOS = (
    "google/gson",
    "junit-team/junit4",
    "pallets/flask",
)
REQUIRED_METRICS = (
    "ccd",
    "acd",
    "nccd",
    "system_propagation_cost",
    "decoupling_level",
    "core_periphery",
    "hub_like_dependencies",
    "tangledness",
    "hub_gini",
    "sdp_violations",
)
MALICIOUS_MODULE = "hub\x1b[31m\r\n\u2028\u2029\x00|<b>.ts"

STUB_SCRIPT = r'''#!/usr/bin/env python3
"""Minimal offline svelo CLI stub supporting check, dsm, graph, and scan."""
import json
import math
import os
from pathlib import Path
import sys
import time

VALUE_FLAGS = {"--format", "--config", "--out", "--focus", "--depth", "--expand", "--within"}


def _nccd(ccd, n):
    return ccd / ((n + 1.0) * math.log2(n + 1.0) - n)


def _fixtures(malicious=False):
    hub_name = "hub\x1b[31m\r\n\u2028\u2029\x00|<b>.ts" if malicious else "hub.ts"
    return {
        "lakos-chain": {
            "nodes": ["a.ts", "b.ts", "c.ts", "d.ts"],
            "edges": [("a.ts", "b.ts"), ("b.ts", "c.ts"), ("c.ts", "d.ts")],
            "cyclic": set(),
            "ccd": 10,
            "acd": 2.5,
            "nccd": _nccd(10, 4),
            "spc": {"ccd": 10, "nodes": 4, "pc": 10.0 / 16.0},
            "dl": {
                "dl": 0.625,
                "independent_modules": 1,
                "design_rule_nodes": 3,
                "layers": 4,
                "total_nodes": 4,
            },
            "cp": {
                "core": 0, "shared": 2, "control": 2, "periphery": 0, "isolated": 0, "total": 4,
                "core_share": 0.0, "shared_share": 0.5, "control_share": 0.5,
                "periphery_share": 0.0, "isolated_share": 0.0,
            },
            "hubs": [],
            "tangledness": {"tangled_nodes": 0, "total": 4, "quote": 0.0},
            "hub_gini": {"gini": 0.25, "top_share": 1.0},
            "sdp": [],
        },
        "lakos-tree": {
            "nodes": ["l.ts", "ll.ts", "lr.ts", "r.ts", "rl.ts", "root.ts", "rr.ts"],
            "edges": [
                ("root.ts", "l.ts"), ("root.ts", "r.ts"),
                ("l.ts", "ll.ts"), ("l.ts", "lr.ts"),
                ("r.ts", "rl.ts"), ("r.ts", "rr.ts"),
            ],
            "cyclic": set(),
            "ccd": 17,
            "acd": 17.0 / 7.0,
            "nccd": 1.0,
            "spc": {"ccd": 17, "nodes": 7, "pc": 17.0 / 49.0},
            "dl": {
                "dl": 39.0 / 49.0,
                "independent_modules": 1,
                "design_rule_nodes": 6,
                "layers": 3,
                "total_nodes": 7,
            },
            "cp": {
                "core": 0, "shared": 0, "control": 3, "periphery": 4, "isolated": 0, "total": 7,
                "core_share": 0.0, "shared_share": 0.0, "control_share": 3.0 / 7.0,
                "periphery_share": 4.0 / 7.0, "isolated_share": 0.0,
            },
            "hubs": [],
            "tangledness": {"tangled_nodes": 0, "total": 7, "quote": 0.0},
            "hub_gini": {"gini": 1.0 / 7.0, "top_share": 5.0 / 6.0},
            "sdp": [],
        },
        "design-rule-star": {
            "nodes": ["dr.ts", "leaf1.ts", "leaf2.ts", "leaf3.ts", "leaf4.ts"],
            "edges": [
                ("leaf1.ts", "dr.ts"), ("leaf2.ts", "dr.ts"),
                ("leaf3.ts", "dr.ts"), ("leaf4.ts", "dr.ts"),
            ],
            "cyclic": set(),
            "ccd": 9,
            "acd": 1.8,
            "nccd": _nccd(9, 5),
            "spc": {"ccd": 9, "nodes": 5, "pc": 9.0 / 25.0},
            "dl": {
                "dl": 0.84,
                "independent_modules": 4,
                "design_rule_nodes": 1,
                "layers": 2,
                "total_nodes": 5,
            },
            "cp": {
                "core": 0, "shared": 1, "control": 0, "periphery": 4, "isolated": 0, "total": 5,
                "core_share": 0.0, "shared_share": 0.2, "control_share": 0.0,
                "periphery_share": 0.8, "isolated_share": 0.0,
            },
            "hubs": [],
            "tangledness": {"tangled_nodes": 0, "total": 5, "quote": 0.0},
            "hub_gini": {"gini": 0.8, "top_share": 1.0},
            "sdp": [],
        },
        "hub-and-cycle": {
            "nodes": [
                "core_a.ts", "core_b.ts", hub_name,
                "in1.ts", "in2.ts", "in3.ts",
                "out1.ts", "out2.ts", "out3.ts",
            ],
            "edges": [
                ("core_a.ts", "core_b.ts"), ("core_b.ts", "core_a.ts"),
                ("in1.ts", hub_name), ("in2.ts", hub_name), ("in3.ts", hub_name),
                (hub_name, "out1.ts"), (hub_name, "out2.ts"), (hub_name, "out3.ts"),
            ],
            "cyclic": {("core_a.ts", "core_b.ts"), ("core_b.ts", "core_a.ts")},
            "ccd": 26,
            "acd": 26.0 / 9.0,
            "nccd": _nccd(26, 9),
            "spc": {"ccd": 26, "nodes": 9, "pc": 26.0 / 81.0},
            "dl": {
                "dl": 66.0 / 81.0,
                "independent_modules": 4,
                "design_rule_nodes": 4,
                "layers": 3,
                "total_nodes": 9,
            },
            "cp": {
                "core": 3, "shared": 3, "control": 3, "periphery": 0, "isolated": 0, "total": 9,
                "core_share": 3.0 / 9.0, "shared_share": 3.0 / 9.0, "control_share": 3.0 / 9.0,
                "periphery_share": 0.0, "isolated_share": 0.0,
            },
            "hubs": [{
                "module": hub_name,
                "fan_in": 3,
                "fan_out": 3,
                "total_degree": 6,
                "balance_ratio": 1.0,
            }],
            "tangledness": {"tangled_nodes": 2, "total": 9, "quote": 2.0 / 9.0},
            "hub_gini": {"gini": 17.0 / 36.0, "top_share": 7.0 / 8.0},
            "sdp": [],
        },
    }


def _parse_args(argv):
    pos, out_path, i = [], None, 0
    while i < len(argv):
        tok = argv[i]
        if tok in VALUE_FLAGS and i + 1 < len(argv):
            if tok == "--out":
                out_path = argv[i + 1]
            i += 2
        elif tok.startswith("-"):
            i += 1
        else:
            pos.append(tok)
            i += 1
    cmd = pos[0] if pos else "check"
    target = pos[1] if len(pos) > 1 else "."
    return cmd, target, out_path


def _detect_case(target):
    p = Path(target)
    files = {entry.name for entry in p.iterdir()} if p.is_dir() else set()
    if {"a.ts", "d.ts"} <= files:
        return "lakos-chain"
    if {"root.ts", "rr.ts"} <= files:
        return "lakos-tree"
    if {"dr.ts", "leaf1.ts"} <= files:
        return "design-rule-star"
    if {"hub.ts", "core_a.ts"} <= files:
        return "hub-and-cycle"
    return p.name


def _build_check_payload(data, case_id, mode):
    kpis = {
        "propagation_cost": [],
        "sdp_violations": list(data["sdp"]),
        "tangledness": dict(data["tangledness"]),
        "hub_gini": dict(data["hub_gini"]),
        "system_propagation_cost": dict(data["spc"]),
        "decoupling_level": dict(data["dl"]),
        "core_periphery": dict(data["cp"]),
        "hub_like_dependencies": [dict(h) for h in data["hubs"]],
    }
    if mode == "tamper:system_propagation_cost" and case_id == "lakos-chain":
        kpis["system_propagation_cost"]["pc"] += 0.05
    elif mode == "tamper:decoupling_level" and case_id == "design-rule-star":
        kpis["decoupling_level"]["dl"] -= 0.1
    elif mode == "tamper:core_periphery" and case_id == "design-rule-star":
        kpis["core_periphery"]["shared"] = 2
        kpis["core_periphery"]["periphery"] = 3
        kpis["core_periphery"]["shared_share"] = 0.4
        kpis["core_periphery"]["periphery_share"] = 0.6
    elif mode == "tamper:hub_like_dependencies" and case_id == "hub-and-cycle":
        kpis["hub_like_dependencies"] = []
    elif mode == "tamper:sdp_violations" and case_id == "lakos-chain":
        kpis["sdp_violations"] = [
            {"from": "d.ts", "to": "a.ts", "i_from": 0.0, "i_to": 1.0, "evidence": ["d.ts:1"]}
        ]
    elif mode == "malicious_name" and case_id == "hub-and-cycle":
        kpis["hub_like_dependencies"] = []

    has_cycle = bool(data["cyclic"])
    return {
        "schema_version": 1,
        "summary": {
            "nodes": len(data["nodes"]),
            "edges": len(data["edges"]),
            "sccs": 1 if has_cycle else 0,
            "largest_scc": 2 if has_cycle else 0,
            "layer_violations": 0,
            "ccd": data["ccd"],
            "acd": data["acd"],
            "nccd": data["nccd"],
            "status": "fail" if has_cycle else "pass",
        },
        "findings": [],
        "metrics": {},
        "review_kpis": kpis,
    }, (1 if has_cycle else 0)


def _build_graph_payload(target, data, kpis):
    index = {name: i for i, name in enumerate(data["nodes"])}
    return {
        "schema_version": 1,
        "root": str(target),
        "nodes": [
            {"id": i, "name": name, "kind": "file", "parent": None, "lang": "typescript"}
            for i, name in enumerate(data["nodes"])
        ],
        "edges": [
            {"from": index[u], "to": index[v], "refs": [], "count": 1}
            for u, v in data["edges"]
        ],
        "review_kpis": kpis,
    }


def _build_dsm_payload(data):
    index = {name: i for i, name in enumerate(data["nodes"])}
    return {
        "order": list(data["nodes"]),
        "cells": [
            [index[u], index[v], 1, (u, v) in data["cyclic"]]
            for u, v in data["edges"]
        ],
    }


def main():
    marker = os.environ.get("SVELO_STUB_MARKER")
    if marker:
        Path(marker).write_text("invoked\n", encoding="utf-8")
    mode = os.environ.get("SVELO_STUB_MODE", "")
    if mode == "fail":
        sys.stderr.write("stub forced analysis failure\n")
        return 3
    if mode == "invalid_json":
        sys.stdout.write("{not valid json\n")
        return 0
    if mode == "timeout":
        time.sleep(10)
        return 0

    cmd, target, out_path = _parse_args(sys.argv[1:])
    case_id = _detect_case(target)
    table = _fixtures(malicious=(mode == "malicious_name"))
    if case_id not in table:
        sys.stderr.write(f"unknown stub fixture: {case_id}\n")
        return 3
    data = table[case_id]
    report, check_exit = _build_check_payload(data, case_id, mode)
    if cmd == "dsm":
        payload, code = _build_dsm_payload(data), 0
    elif cmd == "graph":
        payload, code = _build_graph_payload(target, data, report["review_kpis"]), 0
    elif cmd == "scan":
        if out_path:
            Path(out_path).write_text(
                json.dumps(_build_graph_payload(target, data, report["review_kpis"])),
                encoding="utf-8",
            )
        payload, code = report, 0
    else:
        payload, code = report, check_exit

    body = json.dumps(payload).encode("utf-8") + b"\n"
    try:
        if mode == "oversize":
            chunk = b" " * 65536
            for _ in range(257):
                sys.stdout.buffer.write(chunk)
        sys.stdout.buffer.write(body)
        sys.stdout.buffer.flush()
    except BrokenPipeError:
        return 0
    return code


if __name__ == "__main__":
    sys.exit(main())
'''


def _write_executable(path, content):
    path.write_text(content, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return path


def _write_stub(directory):
    return _write_executable(Path(directory) / "svelo_stub.py", STUB_SCRIPT)


def _write_cases(directory, offline=(), live=()):
    path = Path(directory) / "cases.json"
    payload = {"offline": list(offline), "live": list(live)}
    path.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    return path


def _run_runner(args, extra_env=None, cwd=REPO_ROOT):
    env = os.environ.copy()
    if extra_env:
        env.update(extra_env)
    return subprocess.run(
        [sys.executable, str(RUNNER_PATH), *args],
        cwd=str(cwd),
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )


def _assert_diff_reported(test_case, proc, metric_prefix, fmt):
    test_case.assertEqual(
        proc.returncode,
        1,
        f"expected exit 1 on {metric_prefix} drift ({fmt}), got {proc.returncode}: {proc.stderr}",
    )
    if fmt == "json":
        doc = json.loads(proc.stdout)
        diffs = [d for case in doc.get("cases", []) for d in case.get("diffs", [])]
        matching = [d for d in diffs if str(d.get("metric", "")).startswith(metric_prefix)]
        test_case.assertTrue(matching, f"no diff for {metric_prefix} in {diffs}")
        for key in ("metric", "svelo", "reference", "delta"):
            test_case.assertIn(key, matching[0], f"missing `{key}` in diff {matching[0]}")
    else:
        lower = proc.stdout.lower()
        test_case.assertIn(metric_prefix, lower, proc.stdout)
        for token in ("svelo", "reference", "delta"):
            test_case.assertIn(token, lower, proc.stdout)


def _assert_no_raw_controls(test_case, text):
    bad = [
        ch
        for ch in text
        if (ord(ch) < 32 and ch not in ("\n", "\t"))
        or 0x7F <= ord(ch) <= 0x9F
        or ch in ("\u2028", "\u2029")
    ]
    test_case.assertEqual(bad, [], f"unsanitized control chars found: {[hex(ord(c)) for c in bad]}")


def _unescaped_pipe_count(line):
    count, escaped = 0, False
    for ch in line:
        if escaped:
            escaped = False
        elif ch == "\\":
            escaped = True
        elif ch == "|":
            count += 1
    return count


def _assert_json_offline_pass(test_case, stdout):
    doc = json.loads(stdout)
    by_id = {c["id"]: c for c in doc.get("cases", [])}
    for case_id in REQUIRED_OFFLINE_IDS:
        test_case.assertIn(case_id, by_id)
        test_case.assertEqual(by_id[case_id]["status"], "pass")
        test_case.assertEqual(by_id[case_id].get("diffs", []), [])
    blob = json.dumps(doc)
    for metric in REQUIRED_METRICS:
        test_case.assertIn(metric, blob)


def _assert_markdown_table_intact(test_case, stdout):
    test_case.assertNotIn("<b>", stdout)
    table_rows = [line for line in stdout.splitlines() if line.strip().startswith("|")]
    test_case.assertTrue(table_rows, "expected markdown table rows")
    col_counts = {_unescaped_pipe_count(row) for row in table_rows}
    test_case.assertEqual(len(col_counts), 1, f"pipe injection broke columns: {table_rows}")


class SchemaAndDocsTests(unittest.TestCase):
    # SPEC: R7
    def test_cases_file_defines_required_offline_and_pinned_live_cases(self):
        self.assertTrue(CASES_PATH.is_file(), f"missing cases file: {CASES_PATH}")
        data = json.loads(CASES_PATH.read_text(encoding="utf-8"))
        self.assertIsInstance(data, dict)
        offline = {entry["id"]: entry for entry in data.get("offline", [])}
        for case_id in REQUIRED_OFFLINE_IDS:
            self.assertIn(case_id, offline, f"missing offline case `{case_id}`")
            rel_path = offline[case_id]["path"]
            self.assertFalse(Path(rel_path).is_absolute(), rel_path)
            self.assertNotIn("..", Path(rel_path).parts, rel_path)
            self.assertTrue(rel_path.startswith("fixtures/metric-validation/"), rel_path)
            self.assertTrue((REPO_ROOT / rel_path).is_dir(), rel_path)
            depth = offline[case_id].get("module_depth", offline[case_id].get("depth"))
            self.assertIsInstance(depth, int)
            self.assertGreaterEqual(depth, 0)

        live_entries = data.get("live", [])
        live_urls = [entry["url"] for entry in live_entries]
        for repo_slug in REQUIRED_LIVE_REPOS:
            self.assertTrue(
                any(
                    url == f"https://github.com/{repo_slug}"
                    or url == f"https://github.com/{repo_slug}.git"
                    for url in live_urls
                ),
                f"missing pinned live repo `{repo_slug}` in {live_urls}",
            )
        for entry in live_entries:
            self.assertTrue(entry["url"].startswith("https://github.com/"), entry)
            ref = entry.get("ref", "")
            self.assertTrue(isinstance(ref, str) and ref and not ref.startswith("-"), entry)
            self.assertFalse(any(ch.isspace() or ord(ch) < 32 for ch in ref), entry)

    # SPEC: R7
    def test_scripts_readme_documents_validate_metrics(self):
        readme = README_PATH.read_text(encoding="utf-8")
        self.assertIn("validate_metrics.py", readme)


class OfflineValidationTests(unittest.TestCase):
    # SPEC: R7
    def test_offline_cases_match_in_text_json_and_markdown_formats(self):
        self.assertTrue(RUNNER_PATH.is_file(), f"missing runner: {RUNNER_PATH}")
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            for fmt in ("text", "json", "markdown"):
                with self.subTest(format=fmt):
                    proc = _run_runner(["--svelo", str(stub), "--format", fmt])
                    self.assertEqual(proc.returncode, 0, f"{fmt} failed: {proc.stderr}\n{proc.stdout}")
                    if fmt == "json":
                        _assert_json_offline_pass(self, proc.stdout)
                        continue
                    for case_id in REQUIRED_OFFLINE_IDS:
                        self.assertIn(case_id, proc.stdout)
                    if fmt == "markdown":
                        self.assertIn("|", proc.stdout)

    # SPEC: R7
    def test_detects_drift_in_system_propagation_cost(self):
        self._assert_tamper_detected("system_propagation_cost")

    # SPEC: R7
    def test_detects_drift_in_decoupling_level(self):
        self._assert_tamper_detected("decoupling_level")

    # SPEC: R7
    def test_detects_drift_in_core_periphery(self):
        self._assert_tamper_detected("core_periphery")

    # SPEC: R7
    def test_detects_drift_in_hub_like_dependencies(self):
        self._assert_tamper_detected("hub_like_dependencies")

    # SPEC: R7
    def test_detects_drift_in_sdp_violations(self):
        self._assert_tamper_detected("sdp_violations")

    def _assert_tamper_detected(self, metric_prefix):
        self.assertTrue(RUNNER_PATH.is_file(), f"missing runner: {RUNNER_PATH}")
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            env = {"SVELO_STUB_MODE": f"tamper:{metric_prefix}"}
            for fmt in ("json", "text"):
                with self.subTest(metric=metric_prefix, format=fmt):
                    proc = _run_runner(["--svelo", str(stub), "--format", fmt], extra_env=env)
                    _assert_diff_reported(self, proc, metric_prefix, fmt)

    # SPEC: R7
    def test_error_paths_missing_binary_nonzero_invalid_json_timeout(self):
        self.assertTrue(RUNNER_PATH.is_file(), f"missing runner: {RUNNER_PATH}")
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            cases = _write_cases(
                tmp,
                offline=[{"id": "lakos-chain", "path": "fixtures/metric-validation/lakos-chain", "module_depth": 1}],
            )
            with self.subTest(case="missing_binary"):
                missing = Path(tmp) / "does-not-exist-svelo"
                proc = _run_runner(["--svelo", str(missing), "--cases", str(cases)])
                self.assertNotEqual(proc.returncode, 0)

            for mode in ("fail", "invalid_json"):
                with self.subTest(case=mode):
                    proc = _run_runner(
                        ["--svelo", str(stub), "--cases", str(cases)],
                        extra_env={"SVELO_STUB_MODE": mode},
                    )
                    self.assertNotEqual(proc.returncode, 0)

            with self.subTest(case="timeout"):
                start = time.monotonic()
                proc = _run_runner(
                    ["--svelo", str(stub), "--cases", str(cases), "--timeout", "1"],
                    extra_env={"SVELO_STUB_MODE": "timeout"},
                )
                elapsed = time.monotonic() - start
                self.assertNotEqual(proc.returncode, 0)
                self.assertLess(elapsed, 8.0, f"timeout did not terminate promptly ({elapsed:.1f}s)")


class SecurityHygieneTests(unittest.TestCase):
    # SPEC: R7
    def test_rejects_path_traversal_and_absolute_paths(self):
        self.assertTrue(RUNNER_PATH.is_file(), f"missing runner: {RUNNER_PATH}")
        bad_paths = (
            "../etc/passwd",
            "fixtures/metric-validation/../../etc/passwd",
            "/tmp/evil",
        )
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            marker = Path(tmp) / "stub_invoked.flag"
            for bad in bad_paths:
                with self.subTest(path=bad):
                    cases = _write_cases(tmp, offline=[{"id": "bad", "path": bad, "module_depth": 1}])
                    proc = _run_runner(
                        ["--svelo", str(stub), "--cases", str(cases)],
                        extra_env={"SVELO_STUB_MARKER": str(marker)},
                    )
                    self.assertNotEqual(proc.returncode, 0, f"accepted unsafe path `{bad}`")
                    self.assertFalse(marker.exists(), f"stub ran before rejecting `{bad}`")

    # SPEC: R7
    def test_rejects_symlink_escape_outside_repo_root(self):
        self.assertTrue(RUNNER_PATH.is_file(), f"missing runner: {RUNNER_PATH}")
        with tempfile.TemporaryDirectory() as outside, tempfile.TemporaryDirectory(dir=BENCH_DIR) as inside:
            stub = _write_stub(outside)
            marker = Path(outside) / "stub_invoked.flag"
            escape_link = Path(inside) / "escape_target"
            escape_link.symlink_to(outside)
            rel_link = str(escape_link.relative_to(REPO_ROOT))
            cases = _write_cases(outside, offline=[{"id": "sym", "path": rel_link, "module_depth": 1}])
            proc = _run_runner(
                ["--svelo", str(stub), "--cases", str(cases)],
                extra_env={"SVELO_STUB_MARKER": str(marker)},
            )
            self.assertNotEqual(proc.returncode, 0, "accepted escaping symlink path")
            self.assertFalse(marker.exists(), "stub ran on escaping symlink")

    # SPEC: R7
    def test_rejects_invalid_live_urls_and_ref_option_injection(self):
        self.assertTrue(RUNNER_PATH.is_file(), f"missing runner: {RUNNER_PATH}")
        bad_live_cases = (
            {"id": "file-url", "url": "file:///etc/passwd", "ref": "v1.0", "module_depth": 1},
            {"id": "http-url", "url": "http://github.com/google/gson.git", "ref": "v1.0", "module_depth": 1},
            {"id": "flag-url", "url": "--upload-pack=sh", "ref": "v1.0", "module_depth": 1},
            {"id": "host-url", "url": "https://evil.example.com/google/gson.git", "ref": "v1.0", "module_depth": 1},
            {"id": "userinfo", "url": "https://user:pass@github.com/google/gson.git", "ref": "v1.0", "module_depth": 1},
            {"id": "dash-ref", "url": "https://github.com/google/gson.git", "ref": "--evil", "module_depth": 1},
            {"id": "short-flag", "url": "https://github.com/google/gson.git", "ref": "-c", "module_depth": 1},
            {"id": "space-ref", "url": "https://github.com/google/gson.git", "ref": "v1.0 --evil", "module_depth": 1},
            {"id": "nl-ref", "url": "https://github.com/google/gson.git", "ref": "v1.0\n--evil", "module_depth": 1},
        )
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            git_marker = Path(tmp) / "git_invoked.flag"
            fake_bin = Path(tmp) / "bin"
            fake_bin.mkdir()
            _write_executable(
                fake_bin / "git",
                f"#!/bin/sh\necho invoked > '{git_marker}'\nexit 99\n",
            )
            env = {"PATH": f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"}
            for entry in bad_live_cases:
                with self.subTest(case=entry["id"]):
                    cases = _write_cases(tmp, live=[entry])
                    proc = _run_runner(
                        ["--svelo", str(stub), "--cases", str(cases), "--live"],
                        extra_env=env,
                    )
                    self.assertNotEqual(proc.returncode, 0, f"accepted unsafe live case {entry}")
                    self.assertFalse(git_marker.exists(), f"git ran on unsafe live case {entry}")

    # SPEC: R7
    def test_sanitizes_control_chars_and_markdown_in_reports(self):
        self.assertTrue(RUNNER_PATH.is_file(), f"missing runner: {RUNNER_PATH}")
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            cases = _write_cases(
                tmp,
                offline=[{"id": "hub-and-cycle", "path": "fixtures/metric-validation/hub-and-cycle", "module_depth": 1}],
            )
            env = {"SVELO_STUB_MODE": "malicious_name"}
            for fmt in ("text", "markdown"):
                with self.subTest(format=fmt):
                    proc = _run_runner(
                        ["--svelo", str(stub), "--cases", str(cases), "--format", fmt],
                        extra_env=env,
                    )
                    self.assertEqual(proc.returncode, 1, proc.stderr)
                    _assert_no_raw_controls(self, proc.stdout)
                    self.assertIn("hub", proc.stdout)
                    if fmt == "markdown":
                        _assert_markdown_table_intact(self, proc.stdout)

    # SPEC: R7
    def test_enforces_max_output_bytes_cap(self):
        self.assertTrue(RUNNER_PATH.is_file(), f"missing runner: {RUNNER_PATH}")
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            cases = _write_cases(
                tmp,
                offline=[{"id": "lakos-chain", "path": "fixtures/metric-validation/lakos-chain", "module_depth": 1}],
            )
            proc = _run_runner(
                ["--svelo", str(stub), "--cases", str(cases)],
                extra_env={"SVELO_STUB_MODE": "oversize"},
            )
            self.assertNotEqual(proc.returncode, 0, "oversize subprocess output (>16 MiB) must be rejected")
            combined = (proc.stdout + "\n" + proc.stderr).lower()
            self.assertTrue(
                any(word in combined for word in ("limit", "size", "bytes", "exceed", "cap", "max")),
                f"expected output-cap error message, got: {combined[:300]}",
            )

    # SPEC: R7
    def test_runner_avoids_shell_true_and_defines_output_cap(self):
        self.assertTrue(RUNNER_PATH.is_file(), f"missing runner: {RUNNER_PATH}")
        tree = ast.parse(RUNNER_PATH.read_text(encoding="utf-8"), filename=str(RUNNER_PATH))
        has_cap = False
        for node in ast.walk(tree):
            if isinstance(node, ast.Call):
                is_shell_true = any(
                    kw.arg == "shell" and isinstance(kw.value, ast.Constant) and kw.value.value is True
                    for kw in node.keywords
                )
                self.assertFalse(is_shell_true, "shell=True is forbidden in scripts/**")
                if isinstance(node.func, ast.Attribute):
                    self.assertNotIn(node.func.attr, ("system", "popen"), "shell spawn forbidden")
            elif isinstance(node, ast.Assign):
                names = [t.id for t in node.targets if isinstance(t, ast.Name)]
                has_cap = has_cap or ("MAX_OUTPUT_BYTES" in names)
        self.assertTrue(has_cap, "validate_metrics.py must define MAX_OUTPUT_BYTES")


class SecurityHardeningTests(unittest.TestCase):
    @staticmethod
    def _write_custom_stub(directory, body):
        return _write_executable(Path(directory) / "custom_svelo.py", body)

    @staticmethod
    def _wait_pid_gone(pid, timeout=1.5):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return True
            except PermissionError:
                return False
            time.sleep(0.05)
        return False

    @staticmethod
    def _kill_pid_quiet(pid):
        import signal as _signal

        try:
            os.kill(pid, _signal.SIGKILL)
        except OSError:
            pass

    # SPEC: R7
    def test_rejects_trailing_newline_and_control_chars_in_live_url_and_ref(self):
        bad_entries = (
            {"id": "url-nl", "url": "https://github.com/google/gson\n", "ref": "v1.0", "module_depth": 1},
            {"id": "url-git-nl", "url": "https://github.com/google/gson.git\n", "ref": "v1.0", "module_depth": 1},
            {"id": "ref-nl", "url": "https://github.com/google/gson.git", "ref": "v1.0\n", "module_depth": 1},
            {"id": "ref-del", "url": "https://github.com/google/gson.git", "ref": "v1.0\x7f", "module_depth": 1},
        )
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            git_marker = Path(tmp) / "git_invoked.flag"
            fake_bin = Path(tmp) / "bin"
            fake_bin.mkdir()
            _write_executable(fake_bin / "git", f"#!/bin/sh\necho invoked > '{git_marker}'\nexit 99\n")
            env = {"PATH": f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}"}
            for entry in bad_entries:
                with self.subTest(case=entry["id"]):
                    git_marker.unlink(missing_ok=True)
                    cases = _write_cases(tmp, live=[entry])
                    proc = _run_runner(["--svelo", str(stub), "--cases", str(cases), "--live"], extra_env=env)
                    self.assertNotEqual(proc.returncode, 0, f"accepted {entry}")
                    self.assertNotIn("Traceback", proc.stderr)
                    self.assertFalse(git_marker.exists(), f"git ran on {entry}")

    # SPEC: R7
    def test_handles_json_overflow_deep_nesting_and_huge_int_without_traceback(self):
        stub_body = (
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "mode = os.environ['ADV_MODE']\n"
            "cmd = sys.argv[1]\n"
            "if mode == 'deep_json':\n"
            "    sys.stdout.write('[' * 5000 + ']' * 5000)\n"
            "elif mode == 'huge_int':\n"
            "    sys.stdout.write('{\"summary\": {\"ccd\": ' + '9' * 5000 + '}}')\n"
            "elif cmd == 'dsm':\n"
            "    sys.stdout.write(json.dumps({'order': ['a.ts'], 'cells': []}))\n"
            "else:\n"
            "    sys.stdout.write('{\"summary\": {\"ccd\": 1, \"acd\": ' + '1' + '0' * 400 + ', \"nccd\": 1.0}, '\n"
            "        '\"review_kpis\": {\"system_propagation_cost\": {\"ccd\": 1, \"nodes\": 1, \"pc\": 1.0}, '\n"
            "        '\"decoupling_level\": {\"dl\": 1.0, \"independent_modules\": 1, \"design_rule_nodes\": 0, \"layers\": 1, \"total_nodes\": 1}, '\n"
            "        '\"core_periphery\": {\"core\": 0, \"shared\": 0, \"control\": 0, \"periphery\": 0, \"isolated\": 1, \"total\": 1, '\n"
            "        '\"core_share\": 0.0, \"shared_share\": 0.0, \"control_share\": 0.0, \"periphery_share\": 0.0, \"isolated_share\": 1.0}, '\n"
            "        '\"hub_like_dependencies\": [], \"tangledness\": {\"tangled_nodes\": 0, \"total\": 1, \"quote\": 0.0}, '\n"
            "        '\"hub_gini\": {\"gini\": 0.0, \"top_share\": 0.0}, \"sdp_violations\": []}}')\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            stub = self._write_custom_stub(tmp, stub_body)
            cases = _write_cases(
                tmp,
                offline=[{"id": "lakos-chain", "path": "fixtures/metric-validation/lakos-chain", "module_depth": 1}],
            )
            for mode in ("overflow_float", "deep_json", "huge_int"):
                with self.subTest(mode=mode):
                    proc = _run_runner(
                        ["--svelo", str(stub), "--cases", str(cases)],
                        extra_env={"ADV_MODE": mode},
                    )
                    self.assertNotEqual(proc.returncode, 0, f"{mode} must fail cleanly")
                    self.assertNotIn("Traceback", proc.stderr, proc.stderr)
                    self.assertNotIn("Traceback", proc.stdout, proc.stdout)
                    self.assertIn("error:", proc.stderr.lower(), proc.stderr)

    # SPEC: R7
    def test_rejects_oversize_and_deeply_nested_cases_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            marker = Path(tmp) / "stub_invoked.flag"
            oversize = Path(tmp) / "oversize_cases.json"
            payload = {
                "offline": [{"id": "lakos-chain", "path": "fixtures/metric-validation/lakos-chain", "module_depth": 1}],
                "live": [],
                "pad": "x" * (1024 * 1024 + 4096),
            }
            oversize.write_text(json.dumps(payload), encoding="utf-8")
            proc = _run_runner(
                ["--svelo", str(stub), "--cases", str(oversize)],
                extra_env={"SVELO_STUB_MARKER": str(marker)},
            )
            self.assertNotEqual(proc.returncode, 0, "oversize --cases must be rejected")
            self.assertNotIn("Traceback", proc.stderr)
            self.assertFalse(marker.exists(), "stub ran on oversize --cases file")
            self.assertIn("error:", proc.stderr.lower())

            nested = Path(tmp) / "nested_cases.json"
            nested.write_text("[" * 5000 + "]" * 5000, encoding="utf-8")
            proc2 = _run_runner(["--svelo", str(stub), "--cases", str(nested)])
            self.assertNotEqual(proc2.returncode, 0, "deeply nested --cases must be rejected")
            self.assertNotIn("Traceback", proc2.stderr)
            self.assertIn("error:", proc2.stderr.lower())

    # SPEC: R7
    def test_rejects_oversize_graph_nodes_and_edges_and_uses_set_bit_iteration(self):
        stub_body = (
            "#!/usr/bin/env python3\n"
            "import json, os, sys\n"
            "mode = os.environ['GRAPH_MODE']\n"
            "if sys.argv[1] == 'dsm':\n"
            "    if mode == 'nodes':\n"
            "        doc = {'order': [f'n{i}' for i in range(10001)], 'cells': []}\n"
            "    else:\n"
            "        doc = {'order': ['a', 'b', 'c'], 'cells': [[0, 1, 1, False]] * 200001}\n"
            "    sys.stdout.write(json.dumps(doc))\n"
            "else:\n"
            "    sys.stdout.write(json.dumps({'summary': {'ccd': 0, 'acd': 0.0, 'nccd': 0.0}, 'review_kpis': {}}))\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            stub = self._write_custom_stub(tmp, stub_body)
            cases = _write_cases(
                tmp,
                offline=[{"id": "lakos-chain", "path": "fixtures/metric-validation/lakos-chain", "module_depth": 1}],
            )
            for mode in ("nodes", "edges"):
                with self.subTest(cap=mode):
                    proc = _run_runner(
                        ["--svelo", str(stub), "--cases", str(cases)],
                        extra_env={"GRAPH_MODE": mode},
                    )
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertNotIn("Traceback", proc.stderr)
                    err = proc.stderr.lower()
                    self.assertIn("error:", err, proc.stderr)
                    self.assertTrue(
                        any(w in err for w in ("max_graph", "exceed", "limit", "cap")),
                        f"expected graph cap error, got: {proc.stderr}",
                    )
        tree = ast.parse(RUNNER_PATH.read_text(encoding="utf-8"), filename=str(RUNNER_PATH))
        mask_fn = next(
            node for node in ast.walk(tree)
            if isinstance(node, ast.FunctionDef) and node.name == "_mask_node_count"
        )
        calls = [
            n.func.attr for n in ast.walk(mask_fn)
            if isinstance(n, ast.Call) and isinstance(n.func, ast.Attribute)
        ]
        self.assertIn("bit_length", calls, "_mask_node_count must iterate set bits via bit_length()")

    # SPEC: R7
    def test_live_git_clone_passes_hardening_config_flags(self):
        with tempfile.TemporaryDirectory() as tmp:
            stub = _write_stub(tmp)
            argv_log = Path(tmp) / "git_argv.json"
            fake_bin = Path(tmp) / "bin"
            fake_bin.mkdir()
            _write_executable(
                fake_bin / "git",
                "#!/usr/bin/env python3\n"
                "import json, os, sys\n"
                "from pathlib import Path\n"
                "Path(os.environ['GIT_ARGV_LOG']).write_text(json.dumps(sys.argv[1:]), encoding='utf-8')\n"
                "sys.exit(1)\n",
            )
            cases = _write_cases(
                tmp,
                live=[{"id": "gson", "url": "https://github.com/google/gson.git", "ref": "gson-parent-2.11.0", "module_depth": 1}],
            )
            env = {
                "PATH": f"{fake_bin}{os.pathsep}{os.environ.get('PATH', '')}",
                "GIT_ARGV_LOG": str(argv_log),
            }
            _run_runner(["--svelo", str(stub), "--cases", str(cases), "--live"], extra_env=env)
            self.assertTrue(argv_log.is_file(), "fake git was not invoked")
            argv = json.loads(argv_log.read_text(encoding="utf-8"))
            self.assertIn("clone", argv)
            prefix = argv[: argv.index("clone")]
            pairs = list(zip(prefix, prefix[1:]))
            for cfg in (
                "http.followRedirects=false",
                "protocol.allow=never",
                "protocol.https.allow=always",
                "core.symlinks=false",
                "submodule.recurse=false",
            ):
                self.assertIn(("-c", cfg), pairs, f"missing git hardening `-c {cfg}` in {argv}")

    # SPEC: R7
    def test_terminates_entire_process_group_on_timeout_and_output_cap(self):
        stub_body = (
            "#!/usr/bin/env python3\n"
            "import os, subprocess, sys, time\n"
            "from pathlib import Path\n"
            "child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
            "Path(os.environ['CHILD_PID_FILE']).write_text(str(child.pid), encoding='utf-8')\n"
            "if os.environ['PG_MODE'] == 'timeout':\n"
            "    time.sleep(30)\n"
            "else:\n"
            "    chunk = b' ' * 65536\n"
            "    for _ in range(260):\n"
            "        sys.stdout.buffer.write(chunk)\n"
            "        sys.stdout.buffer.flush()\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            stub = self._write_custom_stub(tmp, stub_body)
            cases = _write_cases(
                tmp,
                offline=[{"id": "lakos-chain", "path": "fixtures/metric-validation/lakos-chain", "module_depth": 1}],
            )
            for mode, extra_args in (("timeout", ["--timeout", "1"]), ("oversize", [])):
                with self.subTest(mode=mode):
                    pid_file = Path(tmp) / f"child_{mode}.pid"
                    proc = _run_runner(
                        ["--svelo", str(stub), "--cases", str(cases), *extra_args],
                        extra_env={"PG_MODE": mode, "CHILD_PID_FILE": str(pid_file)},
                    )
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertTrue(pid_file.is_file(), f"child pid file missing in {mode}")
                    child_pid = int(pid_file.read_text(encoding="utf-8").strip())
                    try:
                        dead = self._wait_pid_gone(child_pid)
                        self.assertTrue(dead, f"orphan child {child_pid} survived {mode}")
                    finally:
                        self._kill_pid_quiet(child_pid)


if __name__ == "__main__":
    unittest.main()
