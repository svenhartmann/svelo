(function () {
  "use strict";
  var core = window.AG_CORE;
  var LABEL_W = 190;
  var TOP_H = 128;
  var MIN_CELL = 14;
  var MAX_CELL = 36;

  function renderDsmView(container, state) {
    core.clear(container);
    var lang = state.lang;
    var trunc = core.truncationBanner(lang, state.data.truncations, ["dsm_nodes"]);
    if (trunc) {
      container.appendChild(trunc);
    }
    var dsm = state.data.dsm || { order: [], scc_of: [], cells: [] };
    if (!dsm.order || !dsm.order.length) {
      container.appendChild(
        core.el("section", { className: "section" }, [
          core.el("h2", { text: core.t(lang, "dsmHeading") }),
          core.el("p", { className: "empty-state", text: core.t(lang, "dsmEmpty") })
        ])
      );
      return;
    }
    var dsmState = state.dsmState;
    var model = buildDsmModel(dsm, dsmState.collapseMode, dsmState.collapsed);
    var stage = core.el("div", { className: "dsm-stage" });
    var canvas = core.el("canvas", { className: "dsm-canvas", tabindex: "0" });
    var statusBar = core.el("div", { className: "dsm-status mono", text: core.t(lang, "dsmHint") });
    var groupHost = core.el("div");

    var opts = {
      cellSize: dsmState.cellSize,
      query: (dsmState.query || "").trim().toLowerCase(),
      hoverRow: -1,
      hoverCol: -1
    };
    var redraw = function () {
      drawDsmCanvas(canvas, model, opts);
    };
    var fitSize = function () {
      var avail = Math.max(240, (stage.clientWidth || 720) - LABEL_W - 24);
      var size = Math.floor(avail / Math.max(1, model.rows.length));
      dsmState.cellSize = Math.max(MIN_CELL, Math.min(MAX_CELL, size));
      opts.cellSize = dsmState.cellSize;
      redraw();
    };
    var onSelectCell = function (cell) {
      core.clear(groupHost);
      if (!cell) {
        return;
      }
      if (cell.edgeIds.length === 1) {
        state.selectEdge(cell.edgeIds[0]);
      } else if (cell.edgeIds.length > 1) {
        groupHost.appendChild(renderGroupEdgesDrawer(state, cell));
      }
    };

    stage.appendChild(canvas);
    var controls = renderDsmControls(state, model, opts, redraw, fitSize);
    container.appendChild(
      core.el("section", { className: "section" }, [
        core.el("h2", {
          text: core.t(lang, "dsmHeading") + " (" + model.rows.length + " \u00d7 " + model.rows.length + ")"
        }),
        controls,
        statusBar,
        stage,
        groupHost
      ])
    );
    state.themeListeners = [redraw];
    bindDsmPointer(canvas, model, opts, {
      statusBar: statusBar,
      lang: state.lang,
      redraw: redraw,
      onSelectCell: onSelectCell
    });
    redraw();
  }

  function groupKeyFor(name, sccId, mode) {
    if (mode === "scc") {
      return sccId ? "SCC:" + sccId : null;
    }
    if (mode === "prefix") {
      var idx = name.indexOf("/");
      return idx > 0 ? name.slice(0, idx) + "/*" : null;
    }
    return null;
  }

  function buildDsmModel(dsm, mode, collapsed) {
    var order = dsm.order || [];
    var sccOf = dsm.scc_of || [];
    var groupMembers = {};
    var rows = [];
    var rowOfOrig = [];
    var groupRowIdx = {};
    for (var i = 0; i < order.length; i += 1) {
      var key = groupKeyFor(order[i], sccOf[i], mode);
      if (key) {
        groupMembers[key] = (groupMembers[key] || 0) + 1;
      }
    }
    for (var j = 0; j < order.length; j += 1) {
      var gKey = groupKeyFor(order[j], sccOf[j], mode);
      var shouldFold = gKey && groupMembers[gKey] > 1 && collapsed[gKey] !== false;
      if (shouldFold) {
        if (groupRowIdx[gKey] === undefined) {
          groupRowIdx[gKey] = rows.length;
          rows.push({
            label: gKey + " (" + groupMembers[gKey] + ")",
            scc: mode === "scc" ? sccOf[j] : null,
            groupKey: gKey,
            count: groupMembers[gKey]
          });
        }
        rowOfOrig.push(groupRowIdx[gKey]);
      } else {
        rowOfOrig.push(rows.length);
        rows.push({
          label: order[j],
          scc: sccOf[j] || null,
          groupKey: gKey,
          count: 1
        });
      }
    }
    var cellMap = aggregateDsmCells(dsm.cells || [], rowOfOrig);
    var groupKeys = Object.keys(groupMembers).filter(function (k) { return groupMembers[k] > 1; }).sort();
    return { rows: rows, cellMap: cellMap, groupKeys: groupKeys, sccBlocks: findSccBlocks(rows) };
  }

  function aggregateDsmCells(cells, rowOfOrig) {
    var cellMap = {};
    for (var c = 0; c < cells.length; c += 1) {
      var cell = cells[c];
      var r = rowOfOrig[cell.row];
      var col = rowOfOrig[cell.col];
      if (r === undefined || col === undefined || r === col) {
        continue;
      }
      var k = r + ":" + col;
      if (!cellMap[k]) {
        cellMap[k] = { row: r, col: col, weight: 0, cyclic: false, edgeIds: [] };
      }
      cellMap[k].weight += cell.weight;
      cellMap[k].cyclic = cellMap[k].cyclic || !!cell.cyclic;
      if (cell.edge_id && cellMap[k].edgeIds.indexOf(cell.edge_id) === -1) {
        cellMap[k].edgeIds.push(cell.edge_id);
      }
    }
    return cellMap;
  }

  function findSccBlocks(rows) {
    var blocks = [];
    var i = 0;
    while (i < rows.length) {
      var scc = rows[i].scc;
      if (!scc) {
        i += 1;
        continue;
      }
      var start = i;
      while (i + 1 < rows.length && rows[i + 1].scc === scc) {
        i += 1;
      }
      if (i > start || rows[start].count > 1) {
        blocks.push({ scc: scc, start: start, end: i });
      }
      i += 1;
    }
    return blocks;
  }

  function renderDsmControls(state, model, opts, redraw, fitSize) {
    var lang = state.lang;
    var ds = state.dsmState;
    var zoomOut = core.el("button", { className: "btn", type: "button", text: "-" });
    var zoomIn = core.el("button", { className: "btn", type: "button", text: "+" });
    var zoomFit = core.el("button", { className: "btn", type: "button", text: core.t(lang, "dsmFit") });
    zoomOut.addEventListener("click", function () {
      ds.cellSize = Math.max(MIN_CELL, ds.cellSize - 3);
      opts.cellSize = ds.cellSize;
      redraw();
    });
    zoomIn.addEventListener("click", function () {
      ds.cellSize = Math.min(MAX_CELL, ds.cellSize + 3);
      opts.cellSize = ds.cellSize;
      redraw();
    });
    zoomFit.addEventListener("click", fitSize);

    var search = core.el("input", {
      className: "input",
      type: "search",
      value: ds.query,
      placeholder: core.t(lang, "dsmSearchPlaceholder")
    });
    search.addEventListener("input", function () {
      ds.query = search.value;
      opts.query = ds.query.trim().toLowerCase();
      redraw();
    });

    var modeSelect = core.makeSelect(
      [
        ["none", core.t(lang, "dsmCollapseNone")],
        ["prefix", core.t(lang, "dsmCollapsePrefix")],
        ["scc", core.t(lang, "dsmCollapseScc")]
      ],
      ds.collapseMode
    );
    modeSelect.addEventListener("change", function () {
      ds.collapseMode = modeSelect.value;
      ds.collapsed = {};
      state.rerender();
    });

    var items = [zoomOut, zoomIn, zoomFit, search, modeSelect];
    if (ds.collapseMode !== "none" && model.groupKeys.length) {
      for (var i = 0; i < Math.min(model.groupKeys.length, 16); i += 1) {
        (function (gKey) {
          var isCollapsed = ds.collapsed[gKey] !== false;
          var btn = core.el("button", {
            className: "btn" + (isCollapsed ? " active" : ""),
            type: "button",
            text: (isCollapsed ? "+ " : "- ") + gKey
          });
          btn.addEventListener("click", function () {
            ds.collapsed[gKey] = !isCollapsed;
            state.rerender();
          });
          items.push(btn);
        })(model.groupKeys[i]);
      }
    }
    return core.el("div", { className: "filter-bar" }, items);
  }

  function readDsmColors() {
    var cs = window.getComputedStyle(document.documentElement);
    var get = function (name, fallback) {
      var v = cs.getPropertyValue(name);
      return v ? v.trim() : fallback;
    };
    return {
      surface: get("--surface", "#182231"),
      surfaceAlt: get("--surface-alt", "#131C29"),
      border: get("--border", "#2B3A4E"),
      borderSoft: get("--border-soft", "#213044"),
      text: get("--text", "#E6EDF7"),
      muted: get("--text-muted", "#93A1B5"),
      accent: get("--accent", "#5B9CF6"),
      accentSoft: get("--accent-soft", "#20374F"),
      cycle: get("--cycle", "#FF6B61"),
      failBg: get("--fail-bg", "rgba(255, 107, 97, 0.16)")
    };
  }

  function drawDsmCanvas(canvas, model, opts) {
    var n = model.rows.length;
    var cs = opts.cellSize;
    var width = LABEL_W + n * cs + 16;
    var height = TOP_H + n * cs + 16;
    var dpr = window.devicePixelRatio || 1;
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
    canvas.style.width = width + "px";
    canvas.style.height = height + "px";
    var ctx = canvas.getContext("2d");
    if (!ctx) {
      return;
    }
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    var colors = readDsmColors();
    ctx.fillStyle = colors.surface;
    ctx.fillRect(0, 0, width, height);
    drawHeaders(ctx, model, opts, colors);
    drawGridCells(ctx, model, opts, colors);
    drawSccFrames(ctx, model, opts, colors);
  }

  function drawHeaders(ctx, model, opts, colors) {
    var n = model.rows.length;
    var cs = opts.cellSize;
    ctx.font = "11px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace";
    for (var i = 0; i < n; i += 1) {
      var label = model.rows[i].label;
      var matched = opts.query && label.toLowerCase().indexOf(opts.query) !== -1;
      var shortLbl = label.length <= 22 ? label : "\u2026" + label.slice(label.length - 21);
      var y = TOP_H + i * cs;
      if (i === opts.hoverRow || matched) {
        ctx.fillStyle = colors.accentSoft;
        ctx.fillRect(0, y, LABEL_W + n * cs, cs);
      }
      ctx.fillStyle = i === opts.hoverRow || matched ? colors.accent : colors.text;
      ctx.textAlign = "right";
      ctx.textBaseline = "middle";
      ctx.fillText(i + " " + shortLbl, LABEL_W - 8, y + cs / 2);

      var x = LABEL_W + i * cs;
      if (i === opts.hoverCol || matched) {
        ctx.fillStyle = colors.accentSoft;
        ctx.fillRect(x, 0, cs, TOP_H + n * cs);
      }
      ctx.save();
      ctx.translate(x + cs / 2, TOP_H - 6);
      ctx.rotate(-Math.PI / 2);
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      ctx.fillStyle = i === opts.hoverCol || matched ? colors.accent : colors.muted;
      ctx.fillText(i + " " + shortLbl, 0, 0);
      ctx.restore();
    }
  }

  function drawGridCells(ctx, model, opts, colors) {
    var n = model.rows.length;
    var cs = opts.cellSize;
    ctx.font = "bold " + Math.max(9, Math.min(12, Math.floor(cs * 0.5))) + "px ui-monospace, monospace";
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    for (var r = 0; r < n; r += 1) {
      var y = TOP_H + r * cs;
      for (var c = 0; c < n; c += 1) {
        var x = LABEL_W + c * cs;
        var cell = model.cellMap[r + ":" + c];
        if (r === c) {
          ctx.fillStyle = colors.surfaceAlt;
          ctx.fillRect(x, y, cs, cs);
          ctx.fillStyle = colors.muted;
          ctx.fillText("-", x + cs / 2, y + cs / 2);
        } else if (cell) {
          ctx.fillStyle = cell.cyclic ? colors.failBg : colors.accentSoft;
          ctx.fillRect(x + 1, y + 1, cs - 2, cs - 2);
          ctx.fillStyle = cell.cyclic ? colors.cycle : colors.accent;
          if (cs >= 18) {
            ctx.fillText(String(cell.weight) + (cell.cyclic ? "*" : ""), x + cs / 2, y + cs / 2);
          }
        }
        ctx.strokeStyle = colors.borderSoft;
        ctx.lineWidth = 0.75;
        ctx.strokeRect(x, y, cs, cs);
      }
    }
  }

  function drawSccFrames(ctx, model, opts, colors) {
    var cs = opts.cellSize;
    ctx.strokeStyle = colors.cycle;
    ctx.lineWidth = 2;
    for (var i = 0; i < model.sccBlocks.length; i += 1) {
      var b = model.sccBlocks[i];
      var span = (b.end - b.start + 1) * cs;
      ctx.strokeRect(LABEL_W + b.start * cs, TOP_H + b.start * cs, span, span);
    }
  }

  function hitTestCell(canvas, evt, model, opts) {
    var rect = canvas.getBoundingClientRect();
    var col = Math.floor((evt.clientX - rect.left - LABEL_W) / opts.cellSize);
    var row = Math.floor((evt.clientY - rect.top - TOP_H) / opts.cellSize);
    var n = model.rows.length;
    if (row < 0 || col < 0 || row >= n || col >= n) {
      return null;
    }
    return { row: row, col: col };
  }

  function bindDsmPointer(canvas, model, opts, ctx) {
    var statusBar = ctx.statusBar;
    var lang = ctx.lang;
    var redraw = ctx.redraw;
    var onSelectCell = ctx.onSelectCell;
    var updateStatus = function (r, c) {
      if (r < 0 || c < 0) {
        statusBar.textContent = core.t(lang, "dsmHint");
        return;
      }
      var cell = model.cellMap[r + ":" + c];
      var base = model.rows[r].label + " \u2192 " + model.rows[c].label;
      if (r === c) {
        statusBar.textContent = model.rows[r].label + " (diagonal)";
      } else if (cell) {
        statusBar.textContent = base + " | " + core.t(lang, "inspectorWeight") + ": " + cell.weight + (cell.cyclic ? " * (" + core.t(lang, "cyclicLabel") + ")" : "");
      } else {
        statusBar.textContent = base + " (0)";
      }
    };
    canvas.addEventListener("mousemove", function (evt) {
      var hit = hitTestCell(canvas, evt, model, opts);
      var nr = hit ? hit.row : -1;
      var nc = hit ? hit.col : -1;
      if (nr !== opts.hoverRow || nc !== opts.hoverCol) {
        opts.hoverRow = nr;
        opts.hoverCol = nc;
        updateStatus(nr, nc);
        redraw();
      }
    });
    canvas.addEventListener("mouseleave", function () {
      opts.hoverRow = -1;
      opts.hoverCol = -1;
      updateStatus(-1, -1);
      redraw();
    });
    canvas.addEventListener("click", function (evt) {
      var hit = hitTestCell(canvas, evt, model, opts);
      if (hit) {
        onSelectCell(model.cellMap[hit.row + ":" + hit.col] || null);
      }
    });
    canvas.addEventListener("keydown", function (evt) {
      var n = model.rows.length;
      if (!n) {
        return;
      }
      var r = opts.hoverRow < 0 ? 0 : opts.hoverRow;
      var c = opts.hoverCol < 0 ? 0 : opts.hoverCol;
      if (evt.key === "ArrowDown") { r = Math.min(n - 1, r + 1); }
      else if (evt.key === "ArrowUp") { r = Math.max(0, r - 1); }
      else if (evt.key === "ArrowRight") { c = Math.min(n - 1, c + 1); }
      else if (evt.key === "ArrowLeft") { c = Math.max(0, c - 1); }
      else if (evt.key === "Enter") { onSelectCell(model.cellMap[r + ":" + c] || null); return; }
      else { return; }
      evt.preventDefault();
      opts.hoverRow = r;
      opts.hoverCol = c;
      updateStatus(r, c);
      redraw();
    });
  }

  function renderGroupEdgesDrawer(state, cell) {
    var lang = state.lang;
    var allEdges = (state.data.graph && state.data.graph.edges) || [];
    var byId = {};
    for (var i = 0; i < allEdges.length; i += 1) {
      byId[allEdges[i].id] = allEdges[i];
    }
    var ul = core.el("ul", { className: "evidence-list" });
    for (var j = 0; j < cell.edgeIds.length; j += 1) {
      var edge = byId[cell.edgeIds[j]];
      if (!edge) {
        continue;
      }
      var btn = core.el("button", {
        className: "btn",
        type: "button",
        text: edge.from_name + " \u2192 " + edge.to_name + " (" + edge.weight + ")"
      });
      (function (edgeId) {
        btn.addEventListener("click", function () { state.selectEdge(edgeId); });
      })(edge.id);
      ul.appendChild(core.el("li", { className: "evidence-item cut-row" }, [btn]));
    }
    return core.el("div", { className: "kpi-card", style: "margin-top:0.6rem" }, [
      core.el("div", { className: "kpi-label", text: core.t(lang, "dsmGroupEdges") }),
      ul
    ]);
  }

  window.AG_VIEWS = window.AG_VIEWS || {};
  window.AG_VIEWS.dsm = renderDsmView;
})();
