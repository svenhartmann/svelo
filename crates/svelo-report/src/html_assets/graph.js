(function () {
  "use strict";
  var core = window.AG_CORE;
  var NODE_W = 176;
  var NODE_H = 38;
  var COL_GAP = 204;
  var ROW_GAP = 94;

  function renderGraphView(container, state) {
    core.clear(container);
    var lang = state.lang;
    var trunc = core.truncationBanner(lang, state.data.truncations, [
      "graph_nodes",
      "graph_edges",
      "evidence_refs"
    ]);
    if (trunc) {
      container.appendChild(trunc);
    }
    var sub = filterGraph(state.data, state.graphFilter);
    var layout = computeLayout(sub.nodes, sub.edges);
    var cycles = state.data.cycles || [];
    var sccIds = [];
    for (var i = 0; i < cycles.length; i += 1) {
      sccIds.push(cycles[i].id);
    }
    container.appendChild(
      core.el("section", { className: "section" }, [
        core.el("h2", {
          text: core.t(lang, "graphHeading") + " (" + sub.nodes.length + " / " + sub.edges.length + ")"
        }),
        renderGraphControls(state, sccIds),
        renderGraphCanvas(state, sub, layout)
      ])
    );
    container.appendChild(renderCyclesPanel(state, (state.data.graph && state.data.graph.edges) || []));
    container.appendChild(renderEdgeList(state, sub.edges));
  }

  function renderGraphControls(state, sccIds) {
    var lang = state.lang;
    var filter = state.graphFilter;
    var search = core.el("input", {
      className: "input",
      type: "search",
      value: filter.query,
      placeholder: core.t(lang, "graphSearchPlaceholder")
    });
    search.addEventListener("input", function () {
      filter.query = search.value;
      state.rerender();
    });

    var sccOpts = [
      ["all", core.t(lang, "filterAll")],
      ["cycles", core.t(lang, "filterCyclesOnly")]
    ];
    for (var i = 0; i < sccIds.length; i += 1) {
      sccOpts.push([sccIds[i], sccIds[i]]);
    }
    var sccSelect = core.makeSelect(sccOpts, filter.scc);
    sccSelect.addEventListener("change", function () {
      filter.scc = sccSelect.value;
      state.rerender();
    });

    var violBtn = core.el("button", {
      className: "btn" + (filter.violationsOnly ? " active" : ""),
      type: "button",
      text: core.t(lang, "filterLayerViolations")
    });
    violBtn.addEventListener("click", function () {
      filter.violationsOnly = !filter.violationsOnly;
      state.rerender();
    });

    var controls = [search, sccSelect, violBtn];
    if (filter.focusNode) {
      var resetFocus = core.el("button", {
        className: "btn active",
        type: "button",
        text: core.t(lang, "resetFocus") + ": " + filter.focusNode
      });
      resetFocus.addEventListener("click", function () {
        filter.focusNode = null;
        state.rerender();
      });
      controls.push(resetFocus);
    }
    return core.el("div", { className: "filter-bar" }, controls);
  }

  function applyFocusFilter(nodeAllowed, allEdges, focusNode) {
    var focusSet = {};
    focusSet[focusNode] = true;
    for (var e = 0; e < allEdges.length; e += 1) {
      if (allEdges[e].from === focusNode) {
        focusSet[allEdges[e].to] = true;
      } else if (allEdges[e].to === focusNode) {
        focusSet[allEdges[e].from] = true;
      }
    }
    var out = {};
    var keys = Object.keys(nodeAllowed);
    for (var k = 0; k < keys.length; k += 1) {
      if (focusSet[keys[k]]) {
        out[keys[k]] = true;
      }
    }
    return out;
  }

  function filterGraph(data, filter) {
    var allNodes = (data.graph && data.graph.nodes) || [];
    var allEdges = (data.graph && data.graph.edges) || [];
    var q = (filter.query || "").trim().toLowerCase();
    var nodeAllowed = {};
    for (var i = 0; i < allNodes.length; i += 1) {
      var n = allNodes[i];
      if (filter.scc === "cycles" && !n.in_cycle) {
        continue;
      }
      if (filter.scc !== "all" && filter.scc !== "cycles" && n.scc_id !== filter.scc) {
        continue;
      }
      if (q && n.name.toLowerCase().indexOf(q) === -1) {
        continue;
      }
      nodeAllowed[n.id] = true;
    }
    if (filter.focusNode) {
      nodeAllowed = applyFocusFilter(nodeAllowed, allEdges, filter.focusNode);
    }
    var edges = [];
    var activeNodes = {};
    for (var j = 0; j < allEdges.length; j += 1) {
      var edge = allEdges[j];
      if (!nodeAllowed[edge.from] || !nodeAllowed[edge.to]) {
        continue;
      }
      if (filter.violationsOnly && !edge.layer_violation) {
        continue;
      }
      edges.push(edge);
      activeNodes[edge.from] = true;
      activeNodes[edge.to] = true;
    }
    var nodes = [];
    for (var m = 0; m < allNodes.length; m += 1) {
      var candidate = allNodes[m];
      if (nodeAllowed[candidate.id] && (!filter.violationsOnly || activeNodes[candidate.id])) {
        nodes.push(candidate);
      }
    }
    return { nodes: nodes, edges: edges };
  }

  function condensationRanks(nodes, edges) {
    var groupOf = {};
    var groups = {};
    for (var i = 0; i < nodes.length; i += 1) {
      var g = nodes[i].scc_id || nodes[i].id;
      groupOf[nodes[i].id] = g;
      groups[g] = true;
    }
    var gIds = Object.keys(groups).sort();
    var outMap = {};
    var indeg = {};
    var rank = {};
    for (var k = 0; k < gIds.length; k += 1) {
      outMap[gIds[k]] = {};
      indeg[gIds[k]] = 0;
      rank[gIds[k]] = 0;
    }
    for (var e = 0; e < edges.length; e += 1) {
      var ga = groupOf[edges[e].from];
      var gb = groupOf[edges[e].to];
      if (ga && gb && ga !== gb && !outMap[ga][gb]) {
        outMap[ga][gb] = true;
        indeg[gb] += 1;
      }
    }
    var ready = gIds.filter(function (id) { return indeg[id] === 0; });
    while (ready.length) {
      ready.sort();
      var cur = ready.shift();
      var nexts = Object.keys(outMap[cur]).sort();
      for (var m = 0; m < nexts.length; m += 1) {
        var nxt = nexts[m];
        if (rank[cur] + 1 > rank[nxt]) {
          rank[nxt] = rank[cur] + 1;
        }
        indeg[nxt] -= 1;
        if (indeg[nxt] === 0) {
          ready.push(nxt);
        }
      }
    }
    var nodeRank = {};
    for (var p = 0; p < nodes.length; p += 1) {
      nodeRank[nodes[p].id] = rank[groupOf[nodes[p].id]] || 0;
    }
    return nodeRank;
  }

  function barycenterPass(layers, edges, forward) {
    var start = forward ? 1 : layers.length - 2;
    var end = forward ? layers.length : -1;
    var step = forward ? 1 : -1;
    for (var r = start; r !== end; r += step) {
      var refLayer = layers[r - step];
      var refIndex = {};
      for (var i = 0; i < refLayer.length; i += 1) {
        refIndex[refLayer[i].id] = i;
      }
      var sums = {};
      var counts = {};
      for (var e = 0; e < edges.length; e += 1) {
        var src = forward ? edges[e].from : edges[e].to;
        var dst = forward ? edges[e].to : edges[e].from;
        if (refIndex[src] !== undefined) {
          sums[dst] = (sums[dst] || 0) + refIndex[src];
          counts[dst] = (counts[dst] || 0) + 1;
        }
      }
      layers[r].sort(function (a, b) {
        var ba = counts[a.id] ? sums[a.id] / counts[a.id] : 1e9;
        var bb = counts[b.id] ? sums[b.id] / counts[b.id] : 1e9;
        if (ba !== bb) {
          return ba - bb;
        }
        return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
      });
    }
  }

  function computeLayout(nodes, edges) {
    if (!nodes.length) {
      return { pos: {}, width: 640, height: 240 };
    }
    var ranks = condensationRanks(nodes, edges);
    var maxRank = 0;
    for (var i = 0; i < nodes.length; i += 1) {
      if (ranks[nodes[i].id] > maxRank) {
        maxRank = ranks[nodes[i].id];
      }
    }
    var layers = [];
    for (var r = 0; r <= maxRank; r += 1) {
      layers.push([]);
    }
    for (var k = 0; k < nodes.length; k += 1) {
      layers[ranks[nodes[k].id]].push(nodes[k]);
    }
    for (var m = 0; m < layers.length; m += 1) {
      layers[m].sort(function (a, b) {
        return a.name < b.name ? -1 : a.name > b.name ? 1 : 0;
      });
    }
    barycenterPass(layers, edges, true);
    barycenterPass(layers, edges, false);
    var maxCols = 1;
    for (var c = 0; c < layers.length; c += 1) {
      if (layers[c].length > maxCols) {
        maxCols = layers[c].length;
      }
    }
    var width = Math.max(680, maxCols * COL_GAP + 80);
    var height = Math.max(260, layers.length * ROW_GAP + 80);
    var pos = {};
    for (var row = 0; row < layers.length; row += 1) {
      var items = layers[row];
      var rowW = items.length * COL_GAP - (COL_GAP - NODE_W);
      var offsetX = Math.max(40, (width - rowW) / 2);
      var y = 40 + row * ROW_GAP;
      for (var col = 0; col < items.length; col += 1) {
        var x = offsetX + col * COL_GAP;
        pos[items[col].id] = { x: x, y: y, cx: x + NODE_W / 2, cy: y + NODE_H / 2 };
      }
    }
    return { pos: pos, width: width, height: height };
  }

  function buildEdgePath(pFrom, pTo, cyclic) {
    var x1 = pFrom.cx;
    var y1 = pFrom.y + NODE_H;
    var x2 = pTo.cx;
    var y2 = pTo.y;
    if (pTo.y <= pFrom.y) {
      var bend = cyclic ? 46 : 32;
      var midX = (x1 + x2) / 2 + (x1 <= x2 ? bend : -bend);
      var midY = (pFrom.cy + pTo.cy) / 2 - bend;
      return "M " + x1 + " " + pFrom.y + " Q " + midX + " " + midY + " " + x2 + " " + (pTo.y + NODE_H);
    }
    var cy = (y1 + y2) / 2;
    return "M " + x1 + " " + y1 + " C " + x1 + " " + cy + " " + x2 + " " + cy + " " + x2 + " " + y2;
  }

  function renderSvgEdges(state, edges, pos) {
    var group = core.svgEl("g");
    for (var i = 0; i < edges.length; i += 1) {
      var edge = edges[i];
      var pFrom = pos[edge.from];
      var pTo = pos[edge.to];
      if (!pFrom || !pTo) {
        continue;
      }
      var selected = state.selectedEdgeId === edge.id;
      var cls = "graph-edge" + (selected ? " is-selected" : edge.cyclic ? " is-cyclic" : edge.layer_violation ? " is-violation" : "");
      var marker = selected ? "url(#ag-arr-sel)" : edge.cyclic ? "url(#ag-arr-cyc)" : edge.layer_violation ? "url(#ag-arr-viol)" : "url(#ag-arr-norm)";
      var path = core.svgEl("path", {
        d: buildEdgePath(pFrom, pTo, edge.cyclic),
        className: cls,
        "marker-end": marker
      }, [
        core.svgEl("title", { text: edge.from_name + " \u2192 " + edge.to_name + " (" + edge.weight + ")" })
      ]);
      (function (edgeId) {
        path.addEventListener("click", function (evt) {
          evt.stopPropagation();
          state.selectEdge(edgeId);
        });
      })(edge.id);
      group.appendChild(path);
    }
    return group;
  }

  function renderSvgNodes(state, nodes, pos) {
    var group = core.svgEl("g");
    for (var n = 0; n < nodes.length; n += 1) {
      var node = nodes[n];
      var p = pos[node.id];
      if (!p) {
        continue;
      }
      var isFocus = state.graphFilter.focusNode === node.id;
      var cls = "graph-node" + (isFocus ? " is-focused" : "") + (node.in_cycle ? " is-cyclic" : "") + (node.layer_violation ? " is-violation" : "") + (node.synthetic ? " is-synthetic" : "");
      var tip = node.name + " | fan-in " + node.fan_in + ", fan-out " + node.fan_out + ", I=" + Number(node.instability || 0).toFixed(2) + (node.scc_id ? " [" + node.scc_id + "]" : "");
      var label = node.name.length <= 22 ? node.name : "\u2026" + node.name.slice(node.name.length - 21);
      var g = core.svgEl("g", { className: cls }, [
        core.svgEl("title", { text: tip }),
        core.svgEl("rect", { x: p.x, y: p.y, width: NODE_W, height: NODE_H, rx: 6, ry: 6 }),
        core.svgEl("text", { x: p.cx, y: p.cy + 4, "text-anchor": "middle", text: label })
      ]);
      (function (nodeId) {
        g.addEventListener("click", function () {
          state.graphFilter.focusNode = state.graphFilter.focusNode === nodeId ? null : nodeId;
          state.rerender();
        });
      })(node.id);
      group.appendChild(g);
    }
    return group;
  }

  function renderGraphCanvas(state, sub, layout) {
    var lang = state.lang;
    if (!sub.nodes.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "graphEmpty") });
    }
    var svg = core.svgEl("svg", {
      className: "graph-svg",
      viewBox: "0 0 " + layout.width + " " + layout.height
    });
    var specs = [
      ["ag-arr-norm", "var(--text-muted)"],
      ["ag-arr-cyc", "var(--cycle)"],
      ["ag-arr-viol", "var(--violation)"],
      ["ag-arr-sel", "var(--accent)"]
    ];
    var defs = core.svgEl("defs");
    for (var s = 0; s < specs.length; s += 1) {
      defs.appendChild(
        core.svgEl("marker", {
          id: specs[s][0],
          viewBox: "0 0 10 10",
          refX: "9",
          refY: "5",
          markerWidth: "6",
          markerHeight: "6",
          orient: "auto-start-reverse"
        }, [core.svgEl("path", { d: "M 0 1 L 10 5 L 0 9 z", fill: specs[s][1] })])
      );
    }
    var viewport = core.svgEl("g", { className: "graph-viewport" }, [
      renderSvgEdges(state, sub.edges, layout.pos),
      renderSvgNodes(state, sub.nodes, layout.pos)
    ]);
    svg.appendChild(defs);
    svg.appendChild(viewport);
    var toolbar = bindPanZoom(svg, viewport, state.graphZoom, lang);
    return core.el("div", { className: "graph-stage" }, [toolbar, svg]);
  }

  function bindPanZoom(svg, viewport, z, lang) {
    var apply = function () {
      viewport.setAttribute("transform", "translate(" + z.tx + " " + z.ty + ") scale(" + z.scale + ")");
    };
    apply();
    var zoomOut = core.el("button", { className: "btn", type: "button", text: "-" });
    var zoomIn = core.el("button", { className: "btn", type: "button", text: "+" });
    var reset = core.el("button", { className: "btn", type: "button", text: core.t(lang, "zoomReset") });
    zoomOut.addEventListener("click", function () { z.scale = Math.max(0.35, z.scale * 0.85); apply(); });
    zoomIn.addEventListener("click", function () { z.scale = Math.min(3.5, z.scale * 1.18); apply(); });
    reset.addEventListener("click", function () { z.tx = 0; z.ty = 0; z.scale = 1; apply(); });

    svg.addEventListener("wheel", function (evt) {
      evt.preventDefault();
      z.scale = Math.max(0.35, Math.min(3.5, z.scale * (evt.deltaY < 0 ? 1.1 : 0.9)));
      apply();
    }, { passive: false });

    var drag = null;
    svg.addEventListener("pointerdown", function (evt) {
      if (evt.target === svg) {
        drag = { x: evt.clientX, y: evt.clientY, tx: z.tx, ty: z.ty };
      }
    });
    svg.addEventListener("pointermove", function (evt) {
      if (!drag) {
        return;
      }
      z.tx = drag.tx + (evt.clientX - drag.x);
      z.ty = drag.ty + (evt.clientY - drag.y);
      apply();
    });
    var endDrag = function () { drag = null; };
    svg.addEventListener("pointerup", endDrag);
    svg.addEventListener("pointerleave", endDrag);

    return core.el("div", { className: "graph-toolbar" }, [
      zoomOut,
      zoomIn,
      reset,
      core.el("span", { className: "kpi-sub", text: core.t(lang, "graphHint") })
    ]);
  }

  function renderCyclesPanel(state, allEdges) {
    var lang = state.lang;
    var cycles = state.data.cycles || [];
    var kids = [core.el("h2", { text: core.t(lang, "cyclesHeading") + " (" + cycles.length + ")" })];
    if (!cycles.length) {
      kids.push(core.el("p", { className: "empty-state", text: core.t(lang, "noCycles") }));
      return core.el("section", { className: "section" }, kids);
    }
    for (var i = 0; i < cycles.length; i += 1) {
      var c = cycles[i];
      var header = [
        core.pill(c.id, "error"),
        core.el("span", {
          className: "kpi-sub",
          text: c.nodes.length + " " + core.t(lang, "kpiModules") + " · " + c.edge_count + " " + core.t(lang, "kpiDependencies")
        })
      ];
      if (c.sampling && !c.sampling.complete) {
        header.push(core.pill(core.t(lang, "samplingCaveat") + " (" + c.cycles_sampled + ")", "warn"));
      }
      var cardKids = [
        core.el("div", { className: "header-title-row" }, header),
        core.el("div", { className: "mono kpi-sub", style: "margin:0.35rem 0", text: c.nodes.join(", ") })
      ];
      if (c.suggested_cuts && c.suggested_cuts.length) {
        cardKids.push(
          core.el("div", { className: "kpi-label", text: core.t(lang, "suggestedCuts") }),
          buildCutsList(state, c, allEdges)
        );
      }
      kids.push(core.el("div", { className: "kpi-card", style: "margin-bottom:0.55rem" }, cardKids));
    }
    return core.el("section", { className: "section" }, kids);
  }

  function buildCutsList(state, cycle, allEdges) {
    var ul = core.el("ul", { className: "evidence-list" });
    for (var j = 0; j < cycle.suggested_cuts.length; j += 1) {
      var cut = cycle.suggested_cuts[j];
      var matched = null;
      for (var e = 0; e < allEdges.length; e += 1) {
        if (allEdges[e].from_name === cut.from && allEdges[e].to_name === cut.to) {
          matched = allEdges[e];
          break;
        }
      }
      var btn = core.el("button", {
        className: "btn",
        type: "button",
        text: cut.from + " \u2192 " + cut.to + " (" + Number(cut.score).toFixed(2) + ")"
      });
      (function (edgeObj, cycleId) {
        btn.addEventListener("click", function () {
          state.graphFilter.scc = cycleId;
          state.graphFilter.focusNode = null;
          if (edgeObj) {
            state.selectEdge(edgeObj.id);
          } else {
            state.rerender();
          }
        });
      })(matched, cycle.id);
      ul.appendChild(
        core.el("li", { className: "evidence-item cut-row" }, [
          btn,
          core.el("span", { className: "kpi-sub", text: cut.reason })
        ])
      );
    }
    return ul;
  }

  function renderEdgeList(state, edges) {
    var lang = state.lang;
    var kids = [core.el("h2", { text: core.t(lang, "edgesListHeading") + " (" + edges.length + ")" })];
    if (!edges.length) {
      kids.push(core.el("p", { className: "empty-state", text: core.t(lang, "graphEmpty") }));
      return core.el("section", { className: "section" }, kids);
    }
    var tbody = core.el("tbody");
    var limit = Math.min(edges.length, 200);
    for (var i = 0; i < limit; i += 1) {
      var e = edges[i];
      var badges = [];
      if (e.cyclic) {
        badges.push(core.pill(core.t(lang, "cyclicLabel"), "error"));
      }
      if (e.layer_violation) {
        badges.push(core.pill(core.t(lang, "layerViolationLabel"), "warn"));
      }
      var inspectBtn = core.el("button", {
        className: "btn" + (state.selectedEdgeId === e.id ? " active" : ""),
        type: "button",
        text: core.t(lang, "inspectEdge")
      });
      (function (edgeId) {
        inspectBtn.addEventListener("click", function () { state.selectEdge(edgeId); });
      })(e.id);
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", { className: "mono", text: e.from_name + " \u2192 " + e.to_name }),
          core.el("td", { text: String(e.weight) }),
          core.el("td", {}, badges),
          core.el("td", {}, [inspectBtn])
        ])
      );
    }
    kids.push(
      core.el("div", { className: "table-wrap" }, [
        core.el("table", { className: "ag-table" }, [
          core.el("thead", {}, [
            core.el("tr", {}, [
              core.el("th", { text: core.t(lang, "colDependency") }),
              core.el("th", { text: core.t(lang, "inspectorWeight") }),
              core.el("th", { text: core.t(lang, "colStatus") }),
              core.el("th", { text: core.t(lang, "colEvidence") })
            ])
          ]),
          tbody
        ])
      ])
    );
    return core.el("section", { className: "section" }, kids);
  }

  window.AG_VIEWS = window.AG_VIEWS || {};
  window.AG_VIEWS.graph = renderGraphView;
})();
