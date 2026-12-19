(function () {
  "use strict";
  var core = window.AG_CORE;
  var BOX_W = 200;
  var BOX_H = 44;
  var ROW_STEP = 60;
  var COL_X = [36, 336, 636];

  function renderServicesView(container, state) {
    core.clear(container);
    var lang = state.lang;
    var svc = state.data.services || {};
    var trunc = core.truncationBanner(lang, state.data.truncations, [
      "services",
      "tables",
      "contracts"
    ]);
    if (trunc) {
      container.appendChild(trunc);
    }
    if (!svc.present) {
      container.appendChild(
        core.el("section", { className: "section" }, [
          core.el("h2", { text: core.t(lang, "servicesHeading") }),
          core.el("p", { className: "empty-state", text: core.t(lang, "servicesEmpty") })
        ])
      );
      return;
    }
    var view = filterServiceData(svc, state.servicesFilter);
    container.appendChild(
      core.el("section", { className: "section" }, [
        core.el("h2", { text: core.t(lang, "servicesHeading") }),
        renderServiceControls(state),
        renderServiceSvg(state, svc, view)
      ])
    );
    container.appendChild(renderSharedSection(state, view.shared));
    container.appendChild(renderContractsSection(state, view));
    if (state.servicesFilter.focusId) {
      container.appendChild(renderServiceInspector(state, svc, state.servicesFilter.focusId));
    }
  }

  function renderServiceControls(state) {
    var lang = state.lang;
    var f = state.servicesFilter;
    var search = core.el("input", {
      className: "input",
      type: "search",
      value: f.query,
      placeholder: core.t(lang, "servicesSearchPlaceholder")
    });
    search.addEventListener("input", function () {
      f.query = search.value;
      state.rerender();
    });
    var items = [search];
    if (f.focusId) {
      var reset = core.el("button", {
        className: "btn active",
        type: "button",
        text: core.t(lang, "servicesResetFocus") + ": " + f.focusId
      });
      reset.addEventListener("click", function () {
        f.focusId = null;
        state.rerender();
      });
      items.push(reset);
    }
    return core.el("div", { className: "filter-bar" }, items);
  }

  function computeServiceNeighbors(svc, focus) {
    var neighbors = {};
    neighbors[focus] = true;
    var allDeps = svc.dependencies || [];
    for (var d = 0; d < allDeps.length; d += 1) {
      if (allDeps[d].from === focus) { neighbors[allDeps[d].to] = true; }
      if (allDeps[d].to === focus) { neighbors[allDeps[d].from] = true; }
    }
    var allUsages = svc.datastore_usages || [];
    for (var u = 0; u < allUsages.length; u += 1) {
      if (allUsages[u].service === focus) { neighbors[allUsages[u].datastore] = true; }
      if (allUsages[u].datastore === focus) { neighbors[allUsages[u].service] = true; }
    }
    var allShared = svc.shared_datastores || [];
    for (var s = 0; s < allShared.length; s += 1) {
      var shKey = "shared:" + allShared[s].datastore;
      var members = allShared[s].services || [];
      if (shKey === focus || allShared[s].datastore === focus || members.indexOf(focus) !== -1) {
        neighbors[shKey] = true;
        neighbors[allShared[s].datastore] = true;
        for (var si = 0; si < members.length; si += 1) {
          neighbors[members[si]] = true;
        }
      }
    }
    return neighbors;
  }

  function filterServiceData(svc, filter) {
    var q = (filter.query || "").trim().toLowerCase();
    var focus = filter.focusId;
    var matchText = function (text) {
      return !q || String(text || "").toLowerCase().indexOf(q) !== -1;
    };
    var neighbors = focus ? computeServiceNeighbors(svc, focus) : null;
    var keepId = function (id, text) {
      return matchText(text) && (!neighbors || !!neighbors[id]);
    };
    var actors = (svc.services || []).map(function (s) {
      return { id: s.id, label: s.name, sub: s.compose_file, kind: "service" };
    }).concat((svc.projects || []).map(function (p) {
      return { id: "proj:" + p.id, label: p.name, sub: p.ecosystem + " · " + p.kind, kind: "project" };
    })).filter(function (a) { return keepId(a.id, a.label + " " + a.sub); });

    var stores = (svc.datastores || []).filter(function (ds) {
      return keepId(ds.id, ds.id + " " + (ds.engine || ""));
    });
    var shared = (svc.shared_datastores || []).filter(function (sh) {
      var hay = sh.datastore + " " + (sh.database || "") + " " + (sh.tables || []).join(" ") + " " + (sh.services || []).join(" ");
      return keepId("shared:" + sh.datastore, hay);
    });
    var deps = (svc.dependencies || []).filter(function (dep) {
      return !neighbors || (neighbors[dep.from] && neighbors[dep.to]);
    });
    var usages = (svc.datastore_usages || []).filter(function (us) {
      return !neighbors || (neighbors[us.service] && neighbors[us.datastore]);
    });
    var openapi = (svc.openapi || []).filter(function (c) {
      return matchText(c.provider + " " + c.source_path + " " + (c.consumers || []).join(" "));
    });
    var dataContracts = (svc.data_contracts || []).filter(function (c) {
      return matchText(c.id + " " + c.name + " " + (c.tables || []).join(" "));
    });
    return {
      actors: actors,
      stores: stores,
      shared: shared,
      deps: deps,
      usages: usages,
      openapi: openapi,
      graphql: svc.graphql || null,
      dataContracts: dataContracts
    };
  }

  function buildCycleNodes(cycles) {
    var map = {};
    for (var i = 0; i < (cycles || []).length; i += 1) {
      var members = cycles[i].nodes || [];
      for (var j = 0; j < members.length; j += 1) {
        map[members[j]] = true;
      }
    }
    return map;
  }

  function renderServiceSvg(state, svc, view) {
    var lang = state.lang;
    var rowsMax = Math.max(1, view.actors.length, view.stores.length, view.shared.length);
    var width = 880;
    var height = Math.max(200, 66 + rowsMax * ROW_STEP);
    var pos = {};
    var cycleNodes = buildCycleNodes(svc.cycles);
    var svg = core.svgEl("svg", { className: "graph-svg", viewBox: "0 0 " + width + " " + height });
    var colLabels = [
      core.t(lang, "svcColServices"),
      core.t(lang, "svcColDatastores"),
      core.t(lang, "svcColShared")
    ];
    for (var c = 0; c < colLabels.length; c += 1) {
      svg.appendChild(
        core.svgEl("text", { x: COL_X[c], y: 24, className: "svc-col-title", text: colLabels[c] })
      );
    }
    var edgeGroup = core.svgEl("g");
    var nodeGroup = core.svgEl("g");
    var selectFocus = function (id) {
      state.servicesFilter.focusId = state.servicesFilter.focusId === id ? null : id;
      state.rerender();
    };
    for (var a = 0; a < view.actors.length; a += 1) {
      var act = view.actors[a];
      var yA = 42 + a * ROW_STEP;
      pos[act.id] = { x: COL_X[0], y: yA, right: COL_X[0] + BOX_W, cy: yA + BOX_H / 2 };
      var aCls = "graph-node" + (cycleNodes[act.id] ? " is-cyclic" : "") + (state.servicesFilter.focusId === act.id ? " is-focused" : "");
      nodeGroup.appendChild(drawSvgBox({ x: COL_X[0], y: yA, title: act.label, sub: act.sub, cls: aCls, id: act.id }, selectFocus));
    }
    for (var s = 0; s < view.stores.length; s += 1) {
      var ds = view.stores[s];
      var yS = 42 + s * ROW_STEP;
      pos[ds.id] = { x: COL_X[1], y: yS, right: COL_X[1] + BOX_W, cy: yS + BOX_H / 2 };
      var sCls = "graph-node" + (state.servicesFilter.focusId === ds.id ? " is-focused" : "");
      nodeGroup.appendChild(drawSvgBox({ x: COL_X[1], y: yS, title: ds.id, sub: ds.engine || "datastore", cls: sCls, id: ds.id }, selectFocus));
    }
    for (var sh = 0; sh < view.shared.length; sh += 1) {
      var item = view.shared[sh];
      var shId = "shared:" + item.datastore;
      var yH = 42 + sh * ROW_STEP;
      pos[shId] = { x: COL_X[2], y: yH, right: COL_X[2] + BOX_W, cy: yH + BOX_H / 2 };
      var hasWriters = item.writers && item.writers.length > 0;
      var hCls = "graph-node" + (hasWriters ? " is-cyclic" : item.disjoint_tables ? "" : " is-violation") + (state.servicesFilter.focusId === shId ? " is-focused" : "");
      var subLbl = item.scope + (item.tables && item.tables.length ? ": " + item.tables.slice(0, 2).join(", ") : "");
      nodeGroup.appendChild(drawSvgBox({ x: COL_X[2], y: yH, title: item.datastore, sub: subLbl, cls: hCls, id: shId }, selectFocus));
    }
    drawServiceEdges(edgeGroup, view, pos, cycleNodes);
    svg.appendChild(edgeGroup);
    svg.appendChild(nodeGroup);
    return core.el("div", { className: "graph-stage" }, [svg]);
  }

  function drawSvgBox(box, onClick) {
    var t1 = box.title.length <= 24 ? box.title : "\u2026" + box.title.slice(box.title.length - 23);
    var t2 = box.sub.length <= 28 ? box.sub : box.sub.slice(0, 27) + "\u2026";
    var g = core.svgEl("g", { className: box.cls }, [
      core.svgEl("title", { text: box.title + " (" + box.sub + ")" }),
      core.svgEl("rect", { x: box.x, y: box.y, width: BOX_W, height: BOX_H, rx: 6, ry: 6 }),
      core.svgEl("text", { x: box.x + 10, y: box.y + 18, text: t1 }),
      core.svgEl("text", { x: box.x + 10, y: box.y + 34, className: "svc-sub-text", text: t2 })
    ]);
    g.addEventListener("click", function () { onClick(box.id); });
    return g;
  }

  function drawServiceEdges(edgeGroup, view, pos, cycleNodes) {
    for (var i = 0; i < view.deps.length; i += 1) {
      var dep = view.deps[i];
      var pf = pos[dep.from];
      var pt = pos[dep.to];
      if (!pf || !pt) { continue; }
      var isCyc = cycleNodes[dep.from] && cycleNodes[dep.to];
      var cx = pf.x - 24;
      var d = "M " + pf.x + " " + pf.cy + " Q " + cx + " " + ((pf.cy + pt.cy) / 2) + " " + pt.x + " " + pt.cy;
      edgeGroup.appendChild(
        core.svgEl("path", { d: d, className: "graph-edge" + (isCyc ? " is-cyclic" : "") }, [
          core.svgEl("title", { text: dep.from + " \u2192 " + dep.to + " (" + dep.kind + ")" })
        ])
      );
    }
    for (var u = 0; u < view.usages.length; u += 1) {
      var us = view.usages[u];
      var ps = pos[us.service];
      var pd = pos[us.datastore];
      if (!ps || !pd) { continue; }
      var mx = (ps.right + pd.x) / 2;
      var du = "M " + ps.right + " " + ps.cy + " C " + mx + " " + ps.cy + " " + mx + " " + pd.cy + " " + pd.x + " " + pd.cy;
      edgeGroup.appendChild(
        core.svgEl("path", { d: du, className: "graph-edge" }, [
          core.svgEl("title", { text: us.service + " \u2192 " + us.datastore + (us.database ? "/" + us.database : "") })
        ])
      );
    }
    for (var h = 0; h < view.shared.length; h += 1) {
      var sh = view.shared[h];
      var p1 = pos[sh.datastore];
      var p2 = pos["shared:" + sh.datastore];
      if (!p1 || !p2) { continue; }
      var dsh = "M " + p1.right + " " + p1.cy + " L " + p2.x + " " + p2.cy;
      edgeGroup.appendChild(
        core.svgEl("path", { d: dsh, className: "graph-edge is-violation" })
      );
    }
  }

  function renderSharedSection(state, shared) {
    var lang = state.lang;
    var kids = [core.el("h2", { text: core.t(lang, "svcSharedHeading") + " (" + shared.length + ")" })];
    if (!shared.length) {
      kids.push(core.el("p", { className: "empty-state", text: core.t(lang, "svcNoShared") }));
      return core.el("section", { className: "section" }, kids);
    }
    var grid = core.el("div", { className: "kpi-grid" });
    for (var i = 0; i < shared.length; i += 1) {
      var s = shared[i];
      var badges = [core.pill(s.scope, s.disjoint_tables ? "info" : "warn")];
      if (s.writers && s.writers.length) {
        badges.push(core.pill(core.t(lang, "svcSharedWriters"), "error"));
      } else if (s.disjoint_tables) {
        badges.push(core.pill(core.t(lang, "svcDisjointTables"), "pass"));
      }
      var writersText = (s.writers || []).map(function (w) {
        return w.table + " [" + (w.services || []).join(", ") + "]";
      }).join("; ");
      grid.appendChild(
        core.el("div", { className: "kpi-card" }, [
          core.el("div", { className: "header-title-row" }, [
            core.el("strong", { className: "mono", text: s.datastore + (s.database ? "/" + s.database : "") })
          ].concat(badges)),
          core.el("div", { className: "kpi-sub", text: core.t(lang, "svcColServices") + ": " + (s.services || []).join(", ") }),
          s.tables && s.tables.length ? core.el("div", { className: "kpi-sub mono", text: "Tables: " + s.tables.join(", ") }) : null,
          writersText ? core.el("div", { className: "kpi-sub mono", text: core.t(lang, "svcSharedWriters") + ": " + writersText }) : null
        ])
      );
    }
    kids.push(grid);
    return core.el("section", { className: "section" }, kids);
  }

  function renderContractsSection(state, view) {
    var lang = state.lang;
    var kids = [core.el("h2", { text: core.t(lang, "svcContractsHeading") })];
    var hasAny = view.openapi.length || (view.graphql && (view.graphql.schemas > 0 || (view.graphql.links || []).length)) || view.dataContracts.length;
    if (!hasAny) {
      kids.push(core.el("p", { className: "empty-state", text: core.t(lang, "svcNoContracts") }));
      return core.el("section", { className: "section" }, kids);
    }
    var grid = core.el("div", { className: "kpi-grid" });
    for (var i = 0; i < view.openapi.length; i += 1) {
      var api = view.openapi[i];
      grid.appendChild(
        core.el("div", { className: "kpi-card" }, [
          core.el("div", { className: "header-title-row" }, [
            core.pill("OpenAPI " + api.openapi, "info"),
            api.breaking_changes > 0 ? core.pill(api.breaking_changes + " breaking", "error") : null
          ]),
          core.el("div", { className: "kpi-value mono", text: api.provider }),
          core.el("div", { className: "kpi-sub mono", text: api.source_path }),
          core.el("div", { className: "kpi-sub", text: api.operations + " ops · " + (api.consumers || []).join(", ") })
        ])
      );
    }
    if (view.graphql && (view.graphql.schemas > 0 || (view.graphql.links || []).length)) {
      var gql = view.graphql;
      grid.appendChild(
        core.el("div", { className: "kpi-card" }, [
          core.el("div", { className: "header-title-row" }, [
            core.pill("GraphQL", "info"),
            gql.breaking_changes > 0 ? core.pill(gql.breaking_changes + " breaking", "error") : null
          ]),
          core.el("div", { className: "kpi-value", text: gql.schemas + " schemas / " + gql.operations + " ops" }),
          core.el("div", { className: "kpi-sub", text: (gql.links || []).length + " links · " + gql.unresolved + " unresolved" })
        ])
      );
    }
    for (var d = 0; d < view.dataContracts.length; d += 1) {
      var dc = view.dataContracts[d];
      grid.appendChild(
        core.el("div", { className: "kpi-card" }, [
          core.el("div", { className: "header-title-row" }, [
            core.pill("ODCS", "pass"),
            dc.status ? core.pill(dc.status, "info") : null
          ]),
          core.el("div", { className: "kpi-value mono", text: dc.name }),
          core.el("div", { className: "kpi-sub mono", text: dc.source_path }),
          core.el("div", { className: "kpi-sub mono", text: (dc.tables || []).join(", ") })
        ])
      );
    }
    kids.push(grid);
    return core.el("section", { className: "section" }, kids);
  }

  function renderServiceInspector(state, svc, focusId) {
    var lang = state.lang;
    var ev = collectEvidenceFor(svc, focusId);
    var closeBtn = core.el("button", { className: "btn", type: "button", text: core.t(lang, "inspectorClose") });
    closeBtn.addEventListener("click", function () {
      state.servicesFilter.focusId = null;
      state.rerender();
    });
    var list = core.el("ul", { className: "evidence-list" });
    for (var i = 0; i < Math.min(ev.length, 30); i += 1) {
      var item = ev[i];
      var loc = item.file + (item.line ? ":" + item.line : "") + (item.pointer ? " (" + item.pointer + ")" : "");
      list.appendChild(
        core.el("li", { className: "evidence-item" }, [
          core.el("div", { className: "mono", text: loc }),
          core.el("div", { className: "kpi-sub", text: item.description })
        ])
      );
    }
    return core.el("aside", { className: "inspector-drawer" }, [
      core.el("div", { className: "inspector-head" }, [
        core.el("strong", { text: core.t(lang, "svcEvidenceTitle") + ": " + focusId }),
        closeBtn
      ]),
      ev.length ? list : core.el("p", { className: "empty-state", text: core.t(lang, "inspectorNoRefs") })
    ]);
  }

  function collectEvidenceFor(svc, focusId) {
    var out = [];
    var target = focusId.indexOf("shared:") === 0 ? focusId.slice(7) : focusId;
    var deps = svc.dependencies || [];
    for (var d = 0; d < deps.length; d += 1) {
      if (deps[d].from === target || deps[d].to === target) {
        out = out.concat(deps[d].evidence || []);
      }
    }
    var stores = svc.datastores || [];
    for (var s = 0; s < stores.length; s += 1) {
      if (stores[s].id === target) {
        out = out.concat(stores[s].evidence || []);
      }
    }
    var usages = svc.datastore_usages || [];
    for (var u = 0; u < usages.length; u += 1) {
      if (usages[u].service === target || usages[u].datastore === target) {
        out = out.concat(usages[u].evidence || []);
      }
    }
    var tables = svc.tables || [];
    for (var t = 0; t < tables.length; t += 1) {
      if (tables[t].service === target) {
        out = out.concat(tables[t].evidence || []);
      }
    }
    return out;
  }

  window.AG_VIEWS = window.AG_VIEWS || {};
  window.AG_VIEWS.services = renderServicesView;
})();
