#!/usr/bin/env python3
"""Stage 2 reproducible cross-tool metric benchmark runner (R7).

Verifies Svelo's architectural graph metrics against an independent Python
reference implementation of the exact formulas in spec.md (R1-R3). Runs offline
by default on `fixtures/metric-validation/`; pass `--live` to additionally
clone and verify pinned public OSS repositories from GitHub.
"""

import argparse
from collections import deque
import json
import math
import os
from pathlib import Path
import re
import selectors
import signal
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlsplit

MAX_OUTPUT_BYTES = 16 * 1024 * 1024
MAX_CASES_BYTES = 1 * 1024 * 1024
MAX_GRAPH_NODES = 10_000
MAX_GRAPH_EDGES = 200_000
FLOAT_TOLERANCE = 1e-6
MAX_HUB_LIKE = 100
MIN_HUB_DEGREE = 3
MIN_BALANCE_RATIO = 0.25
TOP_HUBS = 5
MAX_CELL_LEN = 240

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_CASES_PATH = Path(__file__).with_name("metric_benchmark_cases.json")
GITHUB_URL_RE = re.compile(
    r"\Ahttps://github\.com/([A-Za-z0-9._-]+)/([A-Za-z0-9._-]+?)(\.git)?\Z"
)
GIT_REF_RE = re.compile(r"\A[A-Za-z0-9][A-Za-z0-9._/@-]{0,127}\Z")


class RunnerError(Exception):
    """Raised on validation, security, subprocess, or schema errors."""


def sanitize_text(value, max_len=MAX_CELL_LEN):
    """Escape C0/C1/DEL/newlines/Unicode line separators and bound length."""
    text = str(value)
    out = []
    for ch in text:
        code = ord(ch)
        if code < 0x20 or 0x7F <= code <= 0x9F or ch in ("\u2028", "\u2029"):
            out.append(f"\\u{code:04x}")
        else:
            out.append(ch)
    cleaned = "".join(out)
    if len(cleaned) > max_len:
        return cleaned[: max_len - 3] + "..."
    return cleaned


def sanitize_markdown(value, max_len=MAX_CELL_LEN):
    """Sanitize a string for safe inclusion in a Markdown table cell."""
    cleaned = sanitize_text(value, max_len=max_len)
    cleaned = cleaned.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    cleaned = cleaned.replace("\\", "\\\\").replace("|", "\\|")
    return cleaned


def _median(values):
    m = len(values)
    if m == 0:
        return 0.0
    ordered = sorted(values)
    mid = m // 2
    if m % 2 == 1:
        return float(ordered[mid])
    return (ordered[mid - 1] + ordered[mid]) / 2.0


def _pop_scc(stack, on_stack, root):
    comp = []
    while True:
        w = stack.pop()
        on_stack[w] = False
        comp.append(w)
        if w == root:
            return comp


class GraphMetricsRef:
    """Independent Python reference calculator for Svelo graph metrics (R1-R3)."""

    def __init__(self, nodes, edges):
        self.nodes = list(nodes)
        n = len(self.nodes)
        if n > MAX_GRAPH_NODES:
            raise RunnerError(f"graph node count {n} exceeds MAX_GRAPH_NODES ({MAX_GRAPH_NODES})")
        if len(edges) > MAX_GRAPH_EDGES:
            raise RunnerError(f"graph edge count {len(edges)} exceeds MAX_GRAPH_EDGES ({MAX_GRAPH_EDGES})")
        seen = set()
        adj = [[] for _ in range(n)]
        rev_adj = [[] for _ in range(n)]
        for u, v in edges:
            if 0 <= u < n and 0 <= v < n and u != v and (u, v) not in seen:
                seen.add((u, v))
                adj[u].append(v)
                rev_adj[v].append(u)
        self.adj = [sorted(nbrs) for nbrs in adj]
        self.rev_adj = [sorted(nbrs) for nbrs in rev_adj]
        self.edges = sorted(seen)
        self.cyclic_sccs = self._tarjan_sccs()
        self._build_condensation()

    def _tarjan_sccs(self):
        n = len(self.nodes)
        state = {
            "index": [-1] * n,
            "low": [0] * n,
            "on_stack": [False] * n,
            "stack": [],
            "next_idx": 0,
            "sccs": [],
        }
        for start in range(n):
            if state["index"][start] == -1:
                self._tarjan_visit(start, state)
        return state["sccs"]

    def _tarjan_visit(self, start, state):
        index, low, on_stack, stack = (
            state["index"],
            state["low"],
            state["on_stack"],
            state["stack"],
        )
        call_stack = [(start, 0)]
        index[start] = low[start] = state["next_idx"]
        state["next_idx"] += 1
        stack.append(start)
        on_stack[start] = True
        while call_stack:
            v, pos = call_stack[-1]
            if pos < len(self.adj[v]):
                call_stack[-1] = (v, pos + 1)
                w = self.adj[v][pos]
                if index[w] == -1:
                    index[w] = low[w] = state["next_idx"]
                    state["next_idx"] += 1
                    stack.append(w)
                    on_stack[w] = True
                    call_stack.append((w, 0))
                elif on_stack[w]:
                    low[v] = min(low[v], index[w])
                continue
            call_stack.pop()
            if call_stack:
                parent = call_stack[-1][0]
                low[parent] = min(low[parent], low[v])
            if low[v] == index[v]:
                comp = _pop_scc(stack, on_stack, v)
                if len(comp) >= 2:
                    state["sccs"].append(comp)

    def _build_condensation(self):
        n = len(self.nodes)
        comp_of = [-1] * n
        comp_size = []
        for scc in self.cyclic_sccs:
            cid = len(comp_size)
            comp_size.append(len(scc))
            for u in scc:
                comp_of[u] = cid
        self.cyclic_count = len(comp_size)
        self._cyclic_mask = (1 << self.cyclic_count) - 1
        for u in range(n):
            if comp_of[u] == -1:
                comp_of[u] = len(comp_size)
                comp_size.append(1)
        num_comps = len(comp_size)
        succs = [set() for _ in range(num_comps)]
        preds = [set() for _ in range(num_comps)]
        for u, v in self.edges:
            cu, cv = comp_of[u], comp_of[v]
            if cu != cv:
                succs[cu].add(cv)
                preds[cv].add(cu)
        self.comp_of = comp_of
        self.comp_size = comp_size
        self.succs = [sorted(s) for s in succs]
        self.preds = [sorted(p) for p in preds]
        self.topo = self._topo_order()
        self.out_masks, self.in_masks = self._reach_masks()

    def _topo_order(self):
        num_comps = len(self.comp_size)
        indeg = [len(p) for p in self.preds]
        queue = deque(c for c in range(num_comps) if indeg[c] == 0)
        order = []
        while queue:
            c = queue.popleft()
            order.append(c)
            for s in self.succs[c]:
                indeg[s] -= 1
                if indeg[s] == 0:
                    queue.append(s)
        return order

    def _reach_masks(self):
        num_comps = len(self.comp_size)
        out_masks = [0] * num_comps
        for c in reversed(self.topo):
            mask = 0
            for s in self.succs[c]:
                mask |= (1 << s) | out_masks[s]
            out_masks[c] = mask
        in_masks = [0] * num_comps
        for c in self.topo:
            mask = 0
            for p in self.preds[c]:
                mask |= (1 << p) | in_masks[p]
            in_masks[c] = mask
        return out_masks, in_masks

    def _mask_node_count(self, mask):
        total = mask.bit_count()
        m = mask & self._cyclic_mask
        while m:
            lsb = m & -m
            idx = lsb.bit_length() - 1
            total += self.comp_size[idx] - 1
            m ^= lsb
        return total

    def lakos(self):
        n = len(self.nodes)
        if n == 0:
            return 0, 0.0, 0.0
        ccd = 0
        for c, size in enumerate(self.comp_size):
            reached = size + self._mask_node_count(self.out_masks[c])
            ccd += reached * size
        acd = ccd / n
        balanced = (n + 1.0) * math.log2(n + 1.0) - n
        nccd = (ccd / balanced) if balanced > 0.0 else 0.0
        return ccd, acd, nccd

    def system_propagation_cost(self):
        n = len(self.nodes)
        ccd, _, _ = self.lakos()
        pc = (ccd / (n * n)) if n > 0 else 0.0
        return {"ccd": ccd, "nodes": n, "pc": pc}

    def decoupling_level(self):
        n = len(self.nodes)
        if n == 0:
            return {
                "dl": 0.0,
                "independent_modules": 0,
                "design_rule_nodes": 0,
                "layers": 0,
                "total_nodes": 0,
            }
        layers = [0] * len(self.comp_size)
        for c in reversed(self.topo):
            if self.succs[c]:
                layers[c] = 1 + max(layers[s] for s in self.succs[c])
        layer_count, modules = self._drh_modules(layers)
        small_cap = max(5, math.floor(n * 0.05))
        dl = 0.0
        indep = 0
        dr_nodes = 0
        for mod in modules:
            size = sum(self.comp_size[c] for c in mod)
            anc = 0
            for c in mod:
                anc |= self.in_masks[c]
            for c in mod:
                anc &= ~(1 << c)
            dep_others = self._mask_node_count(anc)
            if dep_others == 0:
                indep += 1
            else:
                dr_nodes += size
            is_small = size == 1 or (size <= small_cap and size < n)
            s_ratio = size / n
            indep_ratio = 1.0 - (dep_others / n)
            if is_small:
                dl += s_ratio * indep_ratio
            else:
                dl += s_ratio * (1.0 - s_ratio) * indep_ratio
        return {
            "dl": max(0.0, min(1.0, dl)),
            "independent_modules": indep,
            "design_rule_nodes": dr_nodes,
            "layers": layer_count,
            "total_nodes": n,
        }

    def _drh_modules(self, layers):
        by_layer = {}
        for c, layer in enumerate(layers):
            by_layer.setdefault(layer, []).append(c)
        visited = [False] * len(layers)
        modules = []
        for layer in sorted(by_layer):
            for start in by_layer[layer]:
                if not visited[start]:
                    modules.append(self._collect_layer_wcc(start, layer, layers, visited))
        return len(by_layer), modules

    def _collect_layer_wcc(self, start, layer, layers, visited):
        visited[start] = True
        wcc = [start]
        idx = 0
        while idx < len(wcc):
            u = wcc[idx]
            idx += 1
            for v in self.succs[u] + self.preds[u]:
                if layers[v] == layer and not visited[v]:
                    visited[v] = True
                    wcc.append(v)
        return wcc

    @staticmethod
    def _classify_cp(connected, in_cyclic, in_r, out_r, medians):
        if not connected:
            return "isolated"
        med_in, med_out = medians
        hi_in = in_r > 0 and float(in_r) > med_in
        hi_out = out_r > 0 and float(out_r) > med_out
        if in_cyclic or (hi_in and hi_out):
            return "core"
        if hi_in:
            return "shared"
        if hi_out:
            return "control"
        return "periphery"

    def core_periphery(self):
        n = len(self.nodes)
        counts = {"core": 0, "shared": 0, "control": 0, "periphery": 0, "isolated": 0}
        if n == 0:
            return {
                **counts,
                "total": 0,
                "core_share": 0.0,
                "shared_share": 0.0,
                "control_share": 0.0,
                "periphery_share": 0.0,
                "isolated_share": 0.0,
            }
        in_reach = [
            (self.comp_size[c] - 1) + self._mask_node_count(self.in_masks[c])
            for c in range(len(self.comp_size))
        ]
        out_reach = [
            (self.comp_size[c] - 1) + self._mask_node_count(self.out_masks[c])
            for c in range(len(self.comp_size))
        ]
        connected = [bool(self.adj[u] or self.rev_adj[u]) for u in range(n)]
        medians = (
            _median([in_reach[self.comp_of[u]] for u in range(n) if connected[u]]),
            _median([out_reach[self.comp_of[u]] for u in range(n) if connected[u]]),
        )
        for u in range(n):
            c = self.comp_of[u]
            bucket = self._classify_cp(
                connected[u], c < self.cyclic_count, in_reach[c], out_reach[c], medians
            )
            counts[bucket] += 1
        return {
            **counts,
            "total": n,
            "core_share": counts["core"] / n,
            "shared_share": counts["shared"] / n,
            "control_share": counts["control"] / n,
            "periphery_share": counts["periphery"] / n,
            "isolated_share": counts["isolated"] / n,
        }

    def hub_like_dependencies(self):
        n = len(self.nodes)
        if n == 0:
            return []
        fan_in = [len(self.rev_adj[u]) for u in range(n)]
        fan_out = [len(self.adj[u]) for u in range(n)]
        med_in = _median(fan_in)
        med_out = _median(fan_out)
        hubs = []
        for u, name in enumerate(self.nodes):
            fi, fo = fan_in[u], fan_out[u]
            if fi < MIN_HUB_DEGREE or fo < MIN_HUB_DEGREE:
                continue
            if float(fi) <= med_in or float(fo) <= med_out:
                continue
            ratio = min(fi, fo) / max(fi, fo)
            if ratio >= MIN_BALANCE_RATIO:
                hubs.append({
                    "module": name,
                    "fan_in": fi,
                    "fan_out": fo,
                    "total_degree": fi + fo,
                    "balance_ratio": ratio,
                })
        hubs.sort(key=lambda h: (-h["total_degree"], h["module"]))
        return hubs[:MAX_HUB_LIKE]

    def tangledness(self):
        n = len(self.nodes)
        tangled = sum(len(scc) for scc in self.cyclic_sccs)
        return {
            "tangled_nodes": tangled,
            "total": n,
            "quote": (tangled / n) if n > 0 else 0.0,
        }

    def hub_gini(self):
        n = len(self.nodes)
        ordered = sorted(len(self.rev_adj[u]) for u in range(n))
        total = sum(ordered)
        if n == 0 or total == 0:
            return {"gini": 0.0, "top_share": 0.0}
        weighted = sum((2 * (idx + 1) - n - 1) * val for idx, val in enumerate(ordered))
        gini = weighted / (n * total)
        top_share = sum(ordered[-TOP_HUBS:]) / total
        return {"gini": gini, "top_share": top_share}

    def sdp_violations(self):
        instability = []
        for u in range(len(self.nodes)):
            fi, fo = len(self.rev_adj[u]), len(self.adj[u])
            total = fi + fo
            instability.append((fo / total) if total > 0 else 0.0)
        violations = []
        for u, v in self.edges:
            if instability[v] > instability[u]:
                violations.append({
                    "from": self.nodes[u],
                    "to": self.nodes[v],
                    "i_from": instability[u],
                    "i_to": instability[v],
                })
        violations.sort(key=lambda item: (item["from"], item["to"]))
        return violations

    def compute_all(self):
        ccd, acd, nccd = self.lakos()
        return {
            "ccd": ccd,
            "acd": acd,
            "nccd": nccd,
            "system_propagation_cost": self.system_propagation_cost(),
            "decoupling_level": self.decoupling_level(),
            "core_periphery": self.core_periphery(),
            "hub_like_dependencies": self.hub_like_dependencies(),
            "tangledness": self.tangledness(),
            "hub_gini": self.hub_gini(),
            "sdp_violations": self.sdp_violations(),
        }


class MetricComparator:
    """Compare Svelo vs reference metrics and render reports safely."""

    @classmethod
    def compare_all(cls, svelo_metrics, ref_metrics, tolerance=FLOAT_TOLERANCE):
        diffs = []
        cls._compare_int(diffs, "ccd", svelo_metrics.get("ccd"), ref_metrics["ccd"])
        cls._compare_float(diffs, "acd", svelo_metrics.get("acd"), ref_metrics["acd"], tolerance)
        cls._compare_float(diffs, "nccd", svelo_metrics.get("nccd"), ref_metrics["nccd"], tolerance)
        cls._compare_mapping(
            diffs, "system_propagation_cost", svelo_metrics.get("system_propagation_cost"),
            ref_metrics["system_propagation_cost"], (("ccd", "nodes"), ("pc",), tolerance),
        )
        cls._compare_mapping(
            diffs, "decoupling_level", svelo_metrics.get("decoupling_level"),
            ref_metrics["decoupling_level"],
            (("independent_modules", "design_rule_nodes", "layers", "total_nodes"), ("dl",), tolerance),
        )
        cls._compare_mapping(
            diffs, "core_periphery", svelo_metrics.get("core_periphery"),
            ref_metrics["core_periphery"],
            (
                ("core", "shared", "control", "periphery", "isolated", "total"),
                ("core_share", "shared_share", "control_share", "periphery_share", "isolated_share"),
                tolerance,
            ),
        )
        cls._compare_hubs(
            diffs, svelo_metrics.get("hub_like_dependencies"),
            ref_metrics["hub_like_dependencies"], tolerance,
        )
        cls._compare_mapping(
            diffs, "tangledness", svelo_metrics.get("tangledness"),
            ref_metrics["tangledness"], (("tangled_nodes", "total"), ("quote",), tolerance),
        )
        cls._compare_mapping(
            diffs, "hub_gini", svelo_metrics.get("hub_gini"),
            ref_metrics["hub_gini"], ((), ("gini", "top_share"), tolerance),
        )
        cls._compare_sdp(
            diffs, svelo_metrics.get("sdp_violations"),
            ref_metrics["sdp_violations"], tolerance,
        )
        return diffs

    @staticmethod
    def _compare_int(diffs, name, svelo_val, ref_val):
        if not isinstance(svelo_val, int) or isinstance(svelo_val, bool):
            diffs.append({"metric": name, "svelo": svelo_val, "reference": ref_val, "delta": "type_mismatch"})
            return
        if svelo_val != ref_val:
            diffs.append({"metric": name, "svelo": svelo_val, "reference": ref_val, "delta": svelo_val - ref_val})

    @staticmethod
    def _compare_float(diffs, name, svelo_val, ref_val, tolerance):
        if not isinstance(svelo_val, (int, float)) or isinstance(svelo_val, bool):
            diffs.append({"metric": name, "svelo": svelo_val, "reference": ref_val, "delta": "type_mismatch"})
            return
        try:
            svelo_f = float(svelo_val)
            ref_f = float(ref_val)
        except OverflowError as exc:
            raise RunnerError(
                f"numeric overflow comparing metric `{sanitize_text(name)}`: {exc}"
            ) from exc
        delta = svelo_f - ref_f
        if not math.isfinite(delta) or abs(delta) > tolerance:
            diffs.append({"metric": name, "svelo": svelo_f, "reference": ref_f, "delta": delta})

    @classmethod
    def _compare_mapping(cls, diffs, prefix, svelo_map, ref_map, spec):
        int_keys, float_keys, tolerance = spec
        if not isinstance(svelo_map, dict):
            diffs.append({"metric": prefix, "svelo": svelo_map, "reference": ref_map, "delta": "missing"})
            return
        for key in int_keys:
            cls._compare_int(diffs, f"{prefix}.{key}", svelo_map.get(key), ref_map[key])
        for key in float_keys:
            cls._compare_float(diffs, f"{prefix}.{key}", svelo_map.get(key), ref_map[key], tolerance)

    @classmethod
    def _compare_hubs(cls, diffs, svelo_hubs, ref_hubs, tolerance):
        if not isinstance(svelo_hubs, list):
            diffs.append({"metric": "hub_like_dependencies", "svelo": svelo_hubs, "reference": ref_hubs, "delta": "missing"})
            return
        s_names = [str(h.get("module", "")) for h in svelo_hubs if isinstance(h, dict)]
        r_names = [h["module"] for h in ref_hubs]
        if s_names != r_names:
            missing = [m for m in r_names if m not in s_names]
            extra = [m for m in s_names if m not in r_names]
            diffs.append({
                "metric": "hub_like_dependencies",
                "svelo": s_names,
                "reference": r_names,
                "delta": f"missing={missing} extra={extra}",
            })
            return
        for s_hub, r_hub in zip(svelo_hubs, ref_hubs):
            prefix = f"hub_like_dependencies[{r_hub['module']}]"
            cls._compare_mapping(
                diffs, prefix, s_hub, r_hub,
                (("fan_in", "fan_out", "total_degree"), ("balance_ratio",), tolerance),
            )

    @classmethod
    def _compare_sdp(cls, diffs, svelo_sdp, ref_sdp, tolerance):
        if not isinstance(svelo_sdp, list):
            diffs.append({"metric": "sdp_violations", "svelo": svelo_sdp, "reference": ref_sdp, "delta": "missing"})
            return
        s_by_pair = {
            (str(v.get("from", "")), str(v.get("to", ""))): v
            for v in svelo_sdp if isinstance(v, dict)
        }
        r_by_pair = {(v["from"], v["to"]): v for v in ref_sdp}
        if set(s_by_pair) != set(r_by_pair):
            s_pairs = [f"{u}->{v}" for u, v in sorted(s_by_pair)]
            r_pairs = [f"{u}->{v}" for u, v in sorted(r_by_pair)]
            diffs.append({
                "metric": "sdp_violations",
                "svelo": s_pairs,
                "reference": r_pairs,
                "delta": f"count_delta={len(s_pairs) - len(r_pairs)}",
            })
            return
        for pair in sorted(r_by_pair):
            sv, rv = s_by_pair[pair], r_by_pair[pair]
            prefix = f"sdp_violations[{pair[0]}->{pair[1]}]"
            if sv.get("i_from") is not None:
                cls._compare_float(diffs, f"{prefix}.i_from", sv.get("i_from"), rv["i_from"], tolerance)
            if sv.get("i_to") is not None:
                cls._compare_float(diffs, f"{prefix}.i_to", sv.get("i_to"), rv["i_to"], tolerance)

    @staticmethod
    def format_text(report):
        lines = [f"svelo metric validation ({sanitize_text(report['mode'])}, status={report['status']})"]
        for case in report["cases"]:
            cid = sanitize_text(case["id"])
            spc = case["reference"]["system_propagation_cost"]["pc"]
            dl = case["reference"]["decoupling_level"]["dl"]
            lines.append(
                f"[{case['status'].upper()}] {cid} "
                f"nodes={case['nodes']} edges={case['edges']} "
                f"pc={spc:.6f} dl={dl:.6f} diffs={len(case['diffs'])}"
            )
            for diff in case["diffs"]:
                lines.append(
                    f"  DIFF metric={sanitize_text(diff['metric'])} "
                    f"svelo={sanitize_text(diff['svelo'])} "
                    f"reference={sanitize_text(diff['reference'])} "
                    f"delta={sanitize_text(diff['delta'])}"
                )
        return "\n".join(lines) + "\n"

    @staticmethod
    def format_markdown(report):
        lines = [
            f"# Svelo Metric Validation ({sanitize_markdown(report['mode'])})",
            "",
            "| Case | Status | Graph | PC / DL | Diffs |",
            "| --- | --- | --- | --- | --- |",
        ]
        all_diffs = []
        for case in report["cases"]:
            cid = sanitize_markdown(case["id"])
            spc = case["reference"]["system_propagation_cost"]["pc"]
            dl = case["reference"]["decoupling_level"]["dl"]
            lines.append(
                f"| {cid} | {sanitize_markdown(case['status'])} | "
                f"{case['nodes']}n / {case['edges']}e | "
                f"{spc:.6f} / {dl:.6f} | {len(case['diffs'])} |"
            )
            for diff in case["diffs"]:
                all_diffs.append((case["id"], diff))
        if all_diffs:
            lines.extend([
                "",
                "## Metric Diffs",
                "",
                "| Case | Metric | Svelo | Reference | Delta |",
                "| --- | --- | --- | --- | --- |",
            ])
            for cid, diff in all_diffs:
                lines.append(
                    f"| {sanitize_markdown(cid)} | {sanitize_markdown(diff['metric'])} | "
                    f"{sanitize_markdown(diff['svelo'])} | {sanitize_markdown(diff['reference'])} | "
                    f"{sanitize_markdown(diff['delta'])} |"
                )
        return "\n".join(lines) + "\n"

    @staticmethod
    def format_json(report):
        return json.dumps(report, indent=2, ensure_ascii=True) + "\n"


def validate_offline_path(raw_path, repo_root):
    """Reject absolute paths, `..` traversal, and symlinks escaping `repo_root`."""
    if not isinstance(raw_path, str) or not raw_path or "\x00" in raw_path:
        raise RunnerError("offline case path must be a non-empty string without NUL")
    rel = Path(raw_path)
    if rel.is_absolute() or ".." in rel.parts:
        raise RunnerError(f"unsafe offline case path rejected: {sanitize_text(raw_path)}")
    root_resolved = repo_root.resolve(strict=True)
    candidate = repo_root / rel
    try:
        resolved = candidate.resolve(strict=True)
    except OSError as exc:
        raise RunnerError(f"offline case path not accessible: {sanitize_text(raw_path)} ({exc})") from exc
    if not resolved.is_relative_to(root_resolved):
        raise RunnerError(f"symlink escape outside repo root rejected: {sanitize_text(raw_path)}")
    if not resolved.is_dir():
        raise RunnerError(f"offline case path is not a directory: {sanitize_text(raw_path)}")
    return resolved


def _has_forbidden_chars(text):
    return any(
        ord(ch) < 0x20 or 0x7F <= ord(ch) <= 0x9F or ch in ("\u2028", "\u2029") or ch.isspace()
        for ch in text
    )


def _validate_live_url(url):
    match = (
        GITHUB_URL_RE.fullmatch(url)
        if isinstance(url, str) and not _has_forbidden_chars(url)
        else None
    )
    if not match or match.group(1) in (".", "..") or match.group(2) in (".", ".."):
        raise RunnerError(f"invalid live repository URL: {sanitize_text(url)}")
    parsed = urlsplit(url)
    bad_parts = (
        parsed.scheme != "https",
        parsed.netloc != "github.com",
        parsed.username is not None,
        parsed.password is not None,
        bool(parsed.query),
        bool(parsed.fragment),
    )
    if any(bad_parts):
        raise RunnerError(f"disallowed live URL components: {sanitize_text(url)}")
    return url


def _validate_live_ref(ref):
    bad_ref = (
        not isinstance(ref, str)
        or _has_forbidden_chars(ref)
        or not GIT_REF_RE.fullmatch(ref)
        or any(tok in ref for tok in ("..", "//", "@{"))
        or ref.endswith((".", ".lock"))
    )
    if bad_ref:
        raise RunnerError(f"invalid live git ref: {sanitize_text(ref)}")
    return ref


def validate_live_case(entry):
    """Validate pinned GitHub HTTPS URL and Git ref before any subprocess call."""
    return _validate_live_url(entry.get("url", "")), _validate_live_ref(entry.get("ref", ""))


def _terminate_proc(proc):
    if os.name == "posix":
        for sig in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.killpg(proc.pid, sig)
            except (ProcessLookupError, PermissionError):
                pass
            if sig == signal.SIGTERM:
                try:
                    proc.wait(timeout=0.2)
                except subprocess.TimeoutExpired:
                    pass
    elif proc.poll() is None:
        proc.kill()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        pass


def run_capped_command(cmd, timeout, max_output_bytes, env=None):
    """Run a command without shell=True, enforcing timeout and hard byte cap."""
    try:
        proc = subprocess.Popen(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
            start_new_session=(os.name == "posix"),
        )
    except OSError as exc:
        raise RunnerError(f"failed to execute `{sanitize_text(cmd[0])}`: {exc}") from exc

    deadline = time.monotonic() + timeout
    buffers = {"out": bytearray(), "err": bytearray()}
    sel = selectors.DefaultSelector()
    try:
        sel.register(proc.stdout, selectors.EVENT_READ, "out")
        sel.register(proc.stderr, selectors.EVENT_READ, "err")
        while sel.get_map():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise RunnerError(f"command timed out after {timeout}s: {sanitize_text(cmd[0])}")
            for key, _ in sel.select(timeout=min(remaining, 0.25)):
                chunk = os.read(key.fd, 65536)
                if not chunk:
                    sel.unregister(key.fileobj)
                    continue
                buf = buffers[key.data]
                buf.extend(chunk)
                if len(buf) > max_output_bytes:
                    raise RunnerError(
                        f"subprocess output size exceeded max limit of {max_output_bytes} bytes"
                    )
        remaining = max(0.05, deadline - time.monotonic())
        try:
            returncode = proc.wait(timeout=remaining)
        except subprocess.TimeoutExpired as exc:
            raise RunnerError(f"command timed out after {timeout}s: {sanitize_text(cmd[0])}") from exc
        return returncode, bytes(buffers["out"]), bytes(buffers["err"])
    finally:
        if proc.returncode is None:
            _terminate_proc(proc)
        sel.close()
        for stream in (proc.stdout, proc.stderr):
            if stream is not None:
                stream.close()


def _parse_json_stdout(raw_bytes, label):
    try:
        data = json.loads(raw_bytes.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError, RecursionError, ValueError, OverflowError) as exc:
        raise RunnerError(f"invalid JSON from {label}: {exc}") from exc
    if not isinstance(data, dict):
        raise RunnerError(f"expected JSON object from {label}")
    return data


def _extract_graph(dsm_doc):
    order = dsm_doc.get("order")
    cells = dsm_doc.get("cells")
    if not isinstance(order, list) or not isinstance(cells, list):
        raise RunnerError("dsm JSON missing `order` or `cells`")
    if len(order) > MAX_GRAPH_NODES:
        raise RunnerError(
            f"graph node count {len(order)} exceeds MAX_GRAPH_NODES ({MAX_GRAPH_NODES})"
        )
    if len(cells) > MAX_GRAPH_EDGES:
        raise RunnerError(
            f"graph edge count {len(cells)} exceeds MAX_GRAPH_EDGES ({MAX_GRAPH_EDGES})"
        )
    nodes = [str(name) for name in order]
    n = len(nodes)
    edges = []
    for cell in cells:
        if not isinstance(cell, list) or len(cell) < 2:
            raise RunnerError("malformed cell entry in dsm JSON")
        u, v = cell[0], cell[1]
        if isinstance(u, int) and isinstance(v, int) and 0 <= u < n and 0 <= v < n:
            edges.append((u, v))
    return nodes, edges


def extract_svelo_metrics(check_doc):
    """Extract the 10 validated metrics from `svelo check --format json` output."""
    summary = check_doc.get("summary")
    kpis = check_doc.get("review_kpis")
    if not isinstance(summary, dict) or not isinstance(kpis, dict):
        raise RunnerError("svelo check JSON missing `summary` or `review_kpis`")
    return {
        "ccd": summary.get("ccd"),
        "acd": summary.get("acd"),
        "nccd": summary.get("nccd"),
        "system_propagation_cost": kpis.get("system_propagation_cost"),
        "decoupling_level": kpis.get("decoupling_level"),
        "core_periphery": kpis.get("core_periphery"),
        "hub_like_dependencies": kpis.get("hub_like_dependencies", []),
        "tangledness": kpis.get("tangledness"),
        "hub_gini": kpis.get("hub_gini"),
        "sdp_violations": kpis.get("sdp_violations", []),
    }


def _run_svelo_on_dir(svelo_bin, target_dir, module_depth, timeout, max_output_bytes):
    cfg_args = []
    with tempfile.TemporaryDirectory(prefix="svelo-bench-cfg-") as cfg_tmp:
        if module_depth is not None:
            cfg_path = Path(cfg_tmp) / "svelo.toml"
            cfg_path.write_text(f"[modules]\ndepth = {int(module_depth)}\n", encoding="utf-8")
            cfg_args = ["--config", str(cfg_path)]
        check_cmd = [svelo_bin, "check", str(target_dir), "--format", "json", *cfg_args]
        code, out, err = run_capped_command(check_cmd, timeout, max_output_bytes)
        if code not in (0, 1):
            raise RunnerError(
                f"svelo check exited with code {code}: {sanitize_text(err.decode('utf-8', 'replace'))}"
            )
        check_doc = _parse_json_stdout(out, "svelo check")
        svelo_metrics = extract_svelo_metrics(check_doc)
        dsm_cmd = [svelo_bin, "dsm", str(target_dir), "--format", "json", *cfg_args]
        d_code, d_out, d_err = run_capped_command(dsm_cmd, timeout, max_output_bytes)
        if d_code != 0:
            raise RunnerError(
                f"svelo dsm exited with code {d_code}: {sanitize_text(d_err.decode('utf-8', 'replace'))}"
            )
        dsm_doc = _parse_json_stdout(d_out, "svelo dsm")
    nodes, edges = _extract_graph(dsm_doc)
    return nodes, edges, svelo_metrics


def evaluate_case(entry, mode, args):
    """Validate and run one offline or live benchmark case."""
    case_id = str(entry.get("id", "unnamed"))
    depth = entry.get("module_depth", entry.get("depth"))
    if depth is not None and (not isinstance(depth, int) or isinstance(depth, bool) or depth < 0):
        raise RunnerError(f"invalid module_depth for `{sanitize_text(case_id)}`")
    if mode == "offline":
        target_dir = validate_offline_path(entry.get("path", ""), REPO_ROOT)
        nodes, edges, svelo_metrics = _run_svelo_on_dir(
            args.svelo, target_dir, depth, args.timeout, args.max_output_bytes
        )
    else:
        url, ref = validate_live_case(entry)
        env = {**os.environ, "GIT_TERMINAL_PROMPT": "0"}
        with tempfile.TemporaryDirectory(prefix="svelo-bench-live-") as tmp_dir:
            clone_dir = Path(tmp_dir) / "repo"
            git_cmd = [
                "git",
                "-c", "http.followRedirects=false",
                "-c", "protocol.allow=never",
                "-c", "protocol.https.allow=always",
                "-c", "core.symlinks=false",
                "-c", "submodule.recurse=false",
                "clone", "--depth", "1", "--branch", ref,
                "--single-branch", "--", url, str(clone_dir),
            ]
            g_code, _, g_err = run_capped_command(git_cmd, args.timeout, args.max_output_bytes, env=env)
            if g_code != 0:
                raise RunnerError(
                    f"git clone failed ({g_code}) for {sanitize_text(case_id)}: "
                    f"{sanitize_text(g_err.decode('utf-8', 'replace'))}"
                )
            nodes, edges, svelo_metrics = _run_svelo_on_dir(
                args.svelo, clone_dir, depth, args.timeout, args.max_output_bytes
            )
    ref_metrics = GraphMetricsRef(nodes, edges).compute_all()
    diffs = MetricComparator.compare_all(svelo_metrics, ref_metrics, FLOAT_TOLERANCE)
    return {
        "id": case_id,
        "mode": mode,
        "status": "pass" if not diffs else "fail",
        "nodes": len(nodes),
        "edges": len(edges),
        "svelo": svelo_metrics,
        "reference": ref_metrics,
        "diffs": diffs,
    }


def _select_cases(cases_path, live_enabled):
    path = Path(cases_path)
    try:
        if path.stat().st_size > MAX_CASES_BYTES:
            raise RunnerError(f"cases file exceeds MAX_CASES_BYTES ({MAX_CASES_BYTES} bytes)")
        with path.open("rb") as handle:
            raw = handle.read(MAX_CASES_BYTES + 1)
    except OSError as exc:
        raise RunnerError(f"failed to load cases file: {exc}") from exc
    if len(raw) > MAX_CASES_BYTES:
        raise RunnerError(f"cases file exceeds MAX_CASES_BYTES ({MAX_CASES_BYTES} bytes)")
    try:
        doc = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError, RecursionError, ValueError, OverflowError) as exc:
        raise RunnerError(f"failed to load cases file: {exc}") from exc
    if not isinstance(doc, dict):
        raise RunnerError("cases JSON must be an object with `offline` and `live` lists")
    offline_list = doc.get("offline", [])
    live_list = doc.get("live", [])
    if not isinstance(offline_list, list) or not isinstance(live_list, list):
        raise RunnerError("cases JSON `offline` and `live` fields must be lists")
    selected = [("offline", item) for item in offline_list]
    if live_enabled:
        selected.extend(("live", item) for item in live_list)
    if not selected:
        raise RunnerError("no benchmark cases selected")
    for mode, item in selected:
        if not isinstance(item, dict):
            raise RunnerError("each benchmark case must be a JSON object")
        if mode == "offline":
            validate_offline_path(item.get("path", ""), REPO_ROOT)
        else:
            validate_live_case(item)
    return selected


def parse_args(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--svelo", default="svelo", help="Path to the svelo binary")
    parser.add_argument("--cases", type=Path, default=DEFAULT_CASES_PATH, help="Benchmark cases JSON")
    parser.add_argument("--format", choices=("text", "json", "markdown"), default="text")
    parser.add_argument("--live", action="store_true", help="Also clone and verify pinned live GitHub OSS repos")
    parser.add_argument("--timeout", type=float, default=120.0, help="Per-subprocess timeout in seconds")
    parser.add_argument("--max-output-bytes", type=int, default=MAX_OUTPUT_BYTES, help="Max captured stdout/stderr bytes")
    args = parser.parse_args(argv)
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        raise RunnerError("--timeout must be a positive finite number")
    if args.max_output_bytes <= 0:
        raise RunnerError("--max-output-bytes must be positive")
    return args


def main(argv=None):
    try:
        args = parse_args(argv)
        selected = _select_cases(args.cases, args.live)
        results = [evaluate_case(entry, mode, args) for mode, entry in selected]
    except RunnerError as exc:
        sys.stderr.write(f"error: {sanitize_text(exc)}\n")
        return 1
    any_fail = any(case["status"] != "pass" for case in results)
    report = {
        "mode": "live" if args.live else "offline",
        "tolerance": FLOAT_TOLERANCE,
        "status": "fail" if any_fail else "pass",
        "cases": results,
    }
    if args.format == "json":
        sys.stdout.write(MetricComparator.format_json(report))
    elif args.format == "markdown":
        sys.stdout.write(MetricComparator.format_markdown(report))
    else:
        sys.stdout.write(MetricComparator.format_text(report))
    return 1 if any_fail else 0


if __name__ == "__main__":
    sys.exit(main())
