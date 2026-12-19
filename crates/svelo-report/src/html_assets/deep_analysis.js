(function () {
  "use strict";
  var core = window.AG_CORE;

  var SEVERITY_ORDER = { critical: 1, high: 2, medium: 3, low: 4 };

  function severityRank(sev) {
    return Object.prototype.hasOwnProperty.call(SEVERITY_ORDER, sev) ? SEVERITY_ORDER[sev] : 9;
  }

  function hasAnyMeasuredLanguage(cov) {
    if (!cov || !cov.length) {
      return false;
    }
    for (var i = 0; i < cov.length; i += 1) {
      if (cov[i].measured === true) {
        return true;
      }
    }
    return false;
  }

  function renderDeepView(container, state) {
    core.clear(container);
    container.appendChild(renderHotspotsPanel(state));
    container.appendChild(renderLoopDepthPanel(state));
    container.appendChild(renderDeadCodePanel(state));
    container.appendChild(renderServiceCouplingPanel(state));
  }

  function makePanel(title, badgeNode, bodyNodes) {
    var summary = core.el("summary", { className: "deep-panel-summary" }, [
      core.el("span", { className: "deep-panel-title", text: title }),
      badgeNode
    ]);
    return core.el(
      "details",
      { className: "section deep-panel", open: true },
      [summary].concat(bodyNodes)
    );
  }

  function renderLimitations(lang, items) {
    if (!items || !items.length) {
      return null;
    }
    var ul = core.el("ul", { className: "gap-list" });
    for (var i = 0; i < items.length; i += 1) {
      ul.appendChild(core.el("li", { className: "kpi-sub", text: items[i] }));
    }
    return core.el("details", { className: "evidence-details" }, [
      core.el("summary", { text: core.t(lang, "deepLimitations") + " (" + items.length + ")" }),
      ul
    ]);
  }

  function optMetricCell(lang, value, decimals) {
    if (value === null || value === undefined) {
      return core.el("td", {}, [core.notMeasuredPill(lang)]);
    }
    var text = typeof decimals === "number" ? Number(value).toFixed(decimals) : String(value);
    return core.el("td", { className: "mono", text: text });
  }

  function renderCallChain(lang, chain) {
    if (!chain || !chain.length) {
      return core.el("span", { className: "kpi-sub", text: "\u2014" });
    }
    var list = core.el("ol", { className: "chain-list" });
    for (var i = 0; i < chain.length; i += 1) {
      var step = chain[i];
      list.appendChild(
        core.el("li", {
          className: "evidence-item mono",
          text:
            step.from_method +
            " \u2192 " +
            step.to_method +
            " (" +
            step.file +
            ":" +
            step.line +
            ", d=" +
            step.loop_depth +
            ")"
        })
      );
    }
    return core.el("details", { className: "evidence-details" }, [
      core.el("summary", { text: core.t(lang, "deepCallChain") + " (" + chain.length + ")" }),
      list
    ]);
  }

  // -------------------------------------------------------------------------
  // 1. 5D Hotspot Profiles
  // -------------------------------------------------------------------------

  function renderHotspotsPanel(state) {
    var lang = state.lang;
    var hp = state.data.hotspot_profiles;
    if (!hp) {
      return makePanel(core.t(lang, "deepHotspotsHeading"), core.notMeasuredPill(lang), [
        core.el("p", { className: "empty-state", text: core.t(lang, "deepHotspotsNotMeasured") })
      ]);
    }
    var all = hp.profiles || [];
    var filter = state.deepFilter;
    var body = [];
    var trunc = core.truncationBanner(lang, state.data.truncations, ["hotspot_profiles"]);
    if (trunc) {
      body.push(trunc);
    }
    if (hp.unmeasured_dimensions && hp.unmeasured_dimensions.length) {
      body.push(
        core.el("div", { className: "banner banner-info" }, [
          core.notMeasuredPill(lang),
          " ",
          core.fmt(lang, "deepUnmeasuredDims", { dims: hp.unmeasured_dimensions.join(", ") })
        ])
      );
    }

    var search = core.el("input", {
      className: "input",
      type: "search",
      value: filter.hotspotQuery,
      placeholder: core.t(lang, "deepHotspotsSearch")
    });
    var archSelect = core.makeSelect(
      [
        ["", core.t(lang, "deepAllArchetypes")],
        ["bus_factor_risk", "bus_factor_risk"],
        ["chronic_hotspot", "chronic_hotspot"],
        ["unstable_module", "unstable_module"]
      ],
      filter.hotspotArchetype
    );
    var sevSelect = core.makeSelect(
      [
        ["", core.t(lang, "allSeverities")],
        ["critical", "critical"],
        ["high", "high"],
        ["medium", "medium"],
        ["low", "low"]
      ],
      filter.hotspotSeverity
    );
    var sortSelect = core.makeSelect(
      [
        ["score", core.t(lang, "deepSortScore")],
        ["churn", core.t(lang, "deepSortChurn")],
        ["complexity", core.t(lang, "deepSortComplexity")],
        ["lines", core.t(lang, "deepSortLines")],
        ["node", core.t(lang, "deepSortNode")]
      ],
      filter.hotspotSort
    );
    var host = core.el("div", { className: "table-wrap" });

    var update = function () {
      filter.hotspotQuery = search.value;
      filter.hotspotArchetype = archSelect.value;
      filter.hotspotSeverity = sevSelect.value;
      filter.hotspotSort = sortSelect.value;
      core.clear(host);
      host.appendChild(buildHotspotsTable(lang, filterAndSortHotspots(all, filter)));
    };
    search.addEventListener("input", update);
    archSelect.addEventListener("change", update);
    sevSelect.addEventListener("change", update);
    sortSelect.addEventListener("change", update);
    update();

    body.push(core.el("div", { className: "filter-bar" }, [search, archSelect, sevSelect, sortSelect]));
    body.push(host);
    var lim = renderLimitations(lang, hp.limitations);
    if (lim) {
      body.push(lim);
    }
    return makePanel(
      core.t(lang, "deepHotspotsHeading"),
      core.pill(String(all.length), all.length ? "warn" : "pass"),
      body
    );
  }

  function cmpOptDesc(a, b) {
    var aMiss = a === null || a === undefined;
    var bMiss = b === null || b === undefined;
    if (aMiss && bMiss) {
      return 0;
    }
    if (aMiss) {
      return 1;
    }
    if (bMiss) {
      return -1;
    }
    return Number(b) - Number(a);
  }

  function filterAndSortHotspots(items, filter) {
    var q = (filter.hotspotQuery || "").trim().toLowerCase();
    var out = [];
    for (var i = 0; i < items.length; i += 1) {
      var p = items[i];
      if (filter.hotspotSeverity && p.severity !== filter.hotspotSeverity) {
        continue;
      }
      if (filter.hotspotArchetype && (p.archetypes || []).indexOf(filter.hotspotArchetype) === -1) {
        continue;
      }
      if (q) {
        var hay = [p.node, (p.archetypes || []).join(" "), (p.reasons || []).join(" ")].join(" ").toLowerCase();
        if (hay.indexOf(q) === -1) {
          continue;
        }
      }
      out.push(p);
    }
    var key = filter.hotspotSort || "score";
    out.sort(function (a, b) {
      var da = a.dimensions || {};
      var db = b.dimensions || {};
      var diff = 0;
      if (key === "churn") {
        diff = cmpOptDesc(da.churn, db.churn);
      } else if (key === "complexity") {
        diff = cmpOptDesc(da.complexity, db.complexity);
      } else if (key === "lines") {
        diff = cmpOptDesc(da.lines, db.lines);
      } else if (key === "node") {
        diff = String(a.node).localeCompare(String(b.node));
      } else {
        diff = severityRank(a.severity) - severityRank(b.severity);
        if (!diff) {
          diff = Number(b.score || 0) - Number(a.score || 0);
        }
      }
      return diff || String(a.node).localeCompare(String(b.node));
    });
    return out;
  }

  function buildHotspotsTable(lang, items) {
    if (!items.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "deepHotspotsEmpty") });
    }
    var tbody = core.el("tbody");
    for (var i = 0; i < items.length; i += 1) {
      var p = items[i];
      var dims = p.dimensions || {};
      var archNodes = [];
      var archs = p.archetypes || [];
      for (var j = 0; j < archs.length; j += 1) {
        archNodes.push(core.pill(archs[j], "info"));
        if (j + 1 < archs.length) {
          archNodes.push(" ");
        }
      }
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", {}, [core.pill(p.severity, p.severity)]),
          core.el("td", { className: "mono", text: Number(p.score || 0).toFixed(1) }),
          core.el("td", { className: "mono", text: p.node }),
          core.el("td", {}, archNodes.length ? archNodes : [core.el("span", { className: "kpi-sub", text: "\u2014" })]),
          optMetricCell(lang, dims.complexity, 1),
          optMetricCell(lang, dims.lines),
          optMetricCell(lang, dims.churn),
          optMetricCell(lang, dims.bus_factor_50),
          optMetricCell(lang, dims.active_days),
          core.el("td", { text: (p.reasons || []).join("; ") })
        ])
      );
    }
    return core.el("table", { className: "ag-table" }, [
      core.el("thead", {}, [
        core.el("tr", {}, [
          core.el("th", { text: core.t(lang, "colSeverity") }),
          core.el("th", { text: core.t(lang, "colScore") }),
          core.el("th", { text: core.t(lang, "colModule") }),
          core.el("th", { text: core.t(lang, "deepColArchetypes") }),
          core.el("th", { text: core.t(lang, "deepColComplexity") }),
          core.el("th", { text: core.t(lang, "deepColLines") }),
          core.el("th", { text: core.t(lang, "deepColChurn") }),
          core.el("th", { text: core.t(lang, "deepColBusFactor") }),
          core.el("th", { text: core.t(lang, "deepColActiveDays") }),
          core.el("th", { text: core.t(lang, "colReasons") })
        ])
      ]),
      tbody
    ]);
  }

  // -------------------------------------------------------------------------
  // 2. Loop Depth & Static N+1 Candidates
  // -------------------------------------------------------------------------

  function renderLoopDepthPanel(state) {
    var lang = state.lang;
    var ld = state.data.loop_depth;
    if (!ld) {
      return makePanel(core.t(lang, "deepLoopsHeading"), core.notMeasuredPill(lang), [
        core.el("p", { className: "empty-state", text: core.t(lang, "deepLoopsNotMeasured") })
      ]);
    }
    var nplus = ld.n_plus_one_candidates || [];
    var nested = ld.nested_loop_hotspots || [];
    var cov = ld.language_coverage || [];
    var anyMeasured = hasAnyMeasuredLanguage(cov) || nplus.length > 0 || nested.length > 0;
    var body = [];
    var trunc = core.truncationBanner(lang, state.data.truncations, [
      "nested_loop_hotspots",
      "n_plus_one_candidates"
    ]);
    if (trunc) {
      body.push(trunc);
    }
    body.push(renderLoopCoverage(lang, cov));

    if (!anyMeasured) {
      body.push(core.el("p", { className: "empty-state", text: core.t(lang, "deepLoopsNoMeasuredLangs") }));
      var unmLim = renderLimitations(lang, ld.limitations);
      if (unmLim) {
        body.push(unmLim);
      }
      return makePanel(core.t(lang, "deepLoopsHeading"), core.notMeasuredPill(lang), body);
    }

    var filter = state.deepFilter;
    var search = core.el("input", {
      className: "input",
      type: "search",
      value: filter.loopQuery,
      placeholder: core.t(lang, "deepLoopsSearch")
    });
    var kindSelect = core.makeSelect(
      [
        ["", core.t(lang, "deepLoopFilterAll")],
        ["sql", "N+1: sql"],
        ["http", "N+1: http"],
        ["grpc", "N+1: grpc"],
        ["nested_loop", core.t(lang, "deepLoopFilterNested")]
      ],
      filter.loopKind
    );
    var sortSelect = core.makeSelect(
      [
        ["depth", core.t(lang, "deepLoopSortDepth")],
        ["local_depth", core.t(lang, "deepLoopSortLocal")],
        ["kind", core.t(lang, "deepLoopSortKind")],
        ["name", core.t(lang, "deepLoopSortName")]
      ],
      filter.loopSort || "depth"
    );
    var host = core.el("div");

    var update = function () {
      filter.loopQuery = search.value;
      filter.loopKind = kindSelect.value;
      filter.loopSort = sortSelect.value;
      core.clear(host);
      renderLoopTables(host, lang, nplus, nested, filter);
    };
    search.addEventListener("input", update);
    kindSelect.addEventListener("change", update);
    sortSelect.addEventListener("change", update);
    update();

    body.push(core.el("div", { className: "filter-bar" }, [search, kindSelect, sortSelect]));
    body.push(host);
    var lim = renderLimitations(lang, ld.limitations);
    if (lim) {
      body.push(lim);
    }
    var total = nplus.length + nested.length;
    return makePanel(
      core.t(lang, "deepLoopsHeading"),
      core.pill(String(nplus.length) + " N+1 / " + String(nested.length), total ? "warn" : "pass"),
      body
    );
  }

  function renderLoopCoverage(lang, cov) {
    if (!cov.length) {
      return core.el("div", { className: "coverage-chips" }, [core.notMeasuredPill(lang)]);
    }
    var chips = [];
    for (var i = 0; i < cov.length; i += 1) {
      var c = cov[i];
      var label = c.measured
        ? c.language + ": " + c.status + " (" + c.methods_analyzed + ")"
        : c.language + ": " + core.t(lang, "notMeasured");
      chips.push(core.pill(label, c.measured ? "pass" : "muted"));
    }
    return core.el("div", { className: "coverage-chips" }, chips);
  }

  function sortNPlusOne(items, sortKey) {
    var out = items.slice();
    out.sort(function (a, b) {
      var diff = 0;
      if (sortKey === "kind") {
        diff = String(a.kind).localeCompare(String(b.kind)) || String(a.target).localeCompare(String(b.target));
      } else if (sortKey === "name") {
        diff = String(a.target).localeCompare(String(b.target)) || String(a.file).localeCompare(String(b.file));
      } else {
        diff = Number(b.loop_depth || 0) - Number(a.loop_depth || 0);
      }
      return (
        diff ||
        String(a.kind).localeCompare(String(b.kind)) ||
        String(a.file).localeCompare(String(b.file)) ||
        Number(a.line || 0) - Number(b.line || 0) ||
        String(a.target).localeCompare(String(b.target))
      );
    });
    return out;
  }

  function sortNestedLoops(items, sortKey) {
    var out = items.slice();
    out.sort(function (a, b) {
      var diff = 0;
      if (sortKey === "local_depth") {
        diff =
          Number(b.local_loop_depth || 0) - Number(a.local_loop_depth || 0) ||
          Number(b.transitive_loop_depth || 0) - Number(a.transitive_loop_depth || 0);
      } else if (sortKey === "name") {
        diff = String(a.name).localeCompare(String(b.name));
      } else if (sortKey === "kind") {
        diff = String(a.file).localeCompare(String(b.file)) || Number(a.line || 0) - Number(b.line || 0);
      } else {
        diff =
          Number(b.transitive_loop_depth || 0) - Number(a.transitive_loop_depth || 0) ||
          Number(b.local_loop_depth || 0) - Number(a.local_loop_depth || 0);
      }
      return (
        diff ||
        String(a.file).localeCompare(String(b.file)) ||
        Number(a.line || 0) - Number(b.line || 0) ||
        String(a.name).localeCompare(String(b.name))
      );
    });
    return out;
  }

  function renderLoopTables(host, lang, nplus, nested, filter) {
    var q = (filter.loopQuery || "").trim().toLowerCase();
    var kind = filter.loopKind || "";
    var sortKey = filter.loopSort || "depth";
    if (kind !== "nested_loop") {
      var filteredN = sortNPlusOne(
        nplus.filter(function (c) {
          if (kind && c.kind !== kind) {
            return false;
          }
          if (!q) {
            return true;
          }
          return [c.kind, c.method_id, c.file, c.target, c.reason].join(" ").toLowerCase().indexOf(q) !== -1;
        }),
        sortKey
      );
      host.appendChild(core.el("h3", { className: "deep-subhead", text: core.t(lang, "deepNPlusOneHeading") + " (" + filteredN.length + ")" }));
      host.appendChild(buildNPlusOneTable(lang, filteredN));
    }
    if (!kind || kind === "nested_loop") {
      var filteredM = sortNestedLoops(
        nested.filter(function (m) {
          if (!q) {
            return true;
          }
          return [m.method_id, m.name, m.file].join(" ").toLowerCase().indexOf(q) !== -1;
        }),
        sortKey
      );
      host.appendChild(core.el("h3", { className: "deep-subhead", text: core.t(lang, "deepNestedLoopsHeading") + " (" + filteredM.length + ")" }));
      host.appendChild(buildNestedLoopTable(lang, filteredM));
    }
  }

  function buildNPlusOneTable(lang, items) {
    if (!items.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "deepNPlusOneEmpty") });
    }
    var tbody = core.el("tbody");
    for (var i = 0; i < items.length; i += 1) {
      var c = items[i];
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", {}, [core.pill(c.kind, c.kind === "sql" ? "error" : "warn")]),
          core.el("td", { className: "mono", text: String(c.loop_depth) }),
          core.el("td", { className: "mono", text: c.target }),
          core.el("td", { className: "mono", text: c.file + ":" + c.line }),
          core.el("td", { text: c.reason }),
          core.el("td", {}, [renderCallChain(lang, c.call_chain)])
        ])
      );
    }
    return core.el("div", { className: "table-wrap" }, [
      core.el("table", { className: "ag-table" }, [
        core.el("thead", {}, [
          core.el("tr", {}, [
            core.el("th", { text: core.t(lang, "colKind") }),
            core.el("th", { text: core.t(lang, "deepColDepth") }),
            core.el("th", { text: core.t(lang, "deepColTarget") }),
            core.el("th", { text: core.t(lang, "deepColLocation") }),
            core.el("th", { text: core.t(lang, "colDetails") }),
            core.el("th", { text: core.t(lang, "deepCallChain") })
          ])
        ]),
        tbody
      ])
    ]);
  }

  function buildNestedLoopTable(lang, items) {
    if (!items.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "deepNestedLoopsEmpty") });
    }
    var tbody = core.el("tbody");
    for (var i = 0; i < items.length; i += 1) {
      var m = items[i];
      var depthCell = [core.el("span", { className: "mono", text: m.local_loop_depth + " / " + m.transitive_loop_depth })];
      if (m.in_recursive_loop_cycle) {
        depthCell.push(" ", core.pill(core.t(lang, "deepRecursiveCycle"), "error"));
      }
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", { className: "mono", text: m.name }),
          core.el("td", { className: "mono", text: m.file + ":" + m.line }),
          core.el("td", {}, depthCell),
          core.el("td", {}, [renderCallChain(lang, m.call_chain)])
        ])
      );
    }
    return core.el("div", { className: "table-wrap" }, [
      core.el("table", { className: "ag-table" }, [
        core.el("thead", {}, [
          core.el("tr", {}, [
            core.el("th", { text: core.t(lang, "deepColMethod") }),
            core.el("th", { text: core.t(lang, "deepColLocation") }),
            core.el("th", { text: core.t(lang, "deepColLoopDepth") }),
            core.el("th", { text: core.t(lang, "deepCallChain") })
          ])
        ]),
        tbody
      ])
    ]);
  }

  // -------------------------------------------------------------------------
  // 3. Unreferenced Symbols (Dead Code Screening)
  // -------------------------------------------------------------------------

  function sortDeadSymbols(items, sortKey) {
    var out = items.slice();
    out.sort(function (a, b) {
      var diff = 0;
      if (sortKey === "name") {
        diff = String(a.name).localeCompare(String(b.name));
      } else if (sortKey === "kind") {
        diff = String(a.kind).localeCompare(String(b.kind)) || String(a.name).localeCompare(String(b.name));
      } else if (sortKey === "module") {
        diff = String(a.module).localeCompare(String(b.module)) || String(a.name).localeCompare(String(b.name));
      }
      return (
        diff ||
        String(a.file).localeCompare(String(b.file)) ||
        Number(a.line || 0) - Number(b.line || 0) ||
        String(a.name).localeCompare(String(b.name))
      );
    });
    return out;
  }

  function renderDeadCodePanel(state) {
    var lang = state.lang;
    var dc = state.data.dead_code;
    if (!dc) {
      return makePanel(core.t(lang, "deepDeadHeading"), core.notMeasuredPill(lang), [
        core.el("p", { className: "empty-state", text: core.t(lang, "deepDeadNotMeasured") })
      ]);
    }
    var internal = dc.internal_unreferenced || [];
    var exported = dc.exported_unreferenced || [];
    var cov = dc.language_coverage || [];
    var anyMeasured = hasAnyMeasuredLanguage(cov) || internal.length > 0 || exported.length > 0;
    var body = [];
    var trunc = core.truncationBanner(lang, state.data.truncations, [
      "dead_code_internal",
      "dead_code_exported"
    ]);
    if (trunc) {
      body.push(trunc);
    }
    body.push(
      core.el("div", { className: "banner banner-info" }, [
        core.el("span", { text: core.t(lang, "deepDeadDisclaimer") })
      ])
    );

    if (!anyMeasured) {
      body.push(core.el("p", { className: "empty-state", text: core.t(lang, "deepDeadNoMeasuredLangs") }));
      body.push(buildDeadCoverageTable(lang, cov));
      var unmLim = renderLimitations(lang, dc.limitations);
      if (unmLim) {
        body.push(unmLim);
      }
      return makePanel(core.t(lang, "deepDeadHeading"), core.notMeasuredPill(lang), body);
    }

    var filter = state.deepFilter;
    body.push(
      core.el("div", { className: "coverage-chips" }, [
        core.pill(core.t(lang, "deepDeadInternal") + ": " + internal.length, internal.length ? "warn" : "pass"),
        core.pill(core.t(lang, "deepDeadExported") + ": " + exported.length, "info"),
        core.pill(core.t(lang, "deepDeadExcluded") + ": " + String(dc.excluded_entry_points || 0), "muted"),
        core.pill(core.t(lang, "deepDeadUnresolved") + ": " + String(dc.unresolved_calls || 0), "muted")
      ])
    );

    var intBtn = core.el("button", {
      className: "btn" + (filter.deadExposure === "internal" ? " active" : ""),
      type: "button",
      text: core.t(lang, "deepDeadInternal") + " (" + internal.length + ")"
    });
    var expBtn = core.el("button", {
      className: "btn" + (filter.deadExposure === "exported" ? " active" : ""),
      type: "button",
      text: core.t(lang, "deepDeadExported") + " (" + exported.length + ")"
    });
    var search = core.el("input", {
      className: "input",
      type: "search",
      value: filter.deadQuery,
      placeholder: core.t(lang, "deepDeadSearch")
    });
    var sortSelect = core.makeSelect(
      [
        ["location", core.t(lang, "deepDeadSortLocation")],
        ["name", core.t(lang, "deepDeadSortName")],
        ["kind", core.t(lang, "deepDeadSortKind")],
        ["module", core.t(lang, "deepDeadSortModule")]
      ],
      filter.deadSort || "location"
    );
    var host = core.el("div", { className: "table-wrap" });

    var update = function () {
      filter.deadQuery = search.value;
      filter.deadSort = sortSelect.value;
      intBtn.setAttribute("class", "btn" + (filter.deadExposure === "internal" ? " active" : ""));
      expBtn.setAttribute("class", "btn" + (filter.deadExposure === "exported" ? " active" : ""));
      var list = filter.deadExposure === "exported" ? exported : internal;
      var q = (filter.deadQuery || "").trim().toLowerCase();
      var filtered = !q
        ? list
        : list.filter(function (s) {
            return [s.name, s.kind, s.file, s.module, s.reason].join(" ").toLowerCase().indexOf(q) !== -1;
          });
      var shown = sortDeadSymbols(filtered, filter.deadSort);
      core.clear(host);
      host.appendChild(buildDeadCodeTable(lang, shown));
    };
    intBtn.addEventListener("click", function () {
      filter.deadExposure = "internal";
      update();
    });
    expBtn.addEventListener("click", function () {
      filter.deadExposure = "exported";
      update();
    });
    search.addEventListener("input", update);
    sortSelect.addEventListener("change", update);
    update();

    body.push(
      core.el("div", { className: "filter-bar" }, [
        core.el("div", { className: "toggle-group" }, [intBtn, expBtn]),
        search,
        sortSelect
      ])
    );
    body.push(host);
    body.push(buildDeadCoverageTable(lang, cov));
    var lim = renderLimitations(lang, dc.limitations);
    if (lim) {
      body.push(lim);
    }
    return makePanel(
      core.t(lang, "deepDeadHeading"),
      core.pill(internal.length + " / " + exported.length, internal.length ? "warn" : "pass"),
      body
    );
  }

  function buildDeadCodeTable(lang, items) {
    if (!items.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "deepDeadEmpty") });
    }
    var tbody = core.el("tbody");
    for (var i = 0; i < items.length; i += 1) {
      var s = items[i];
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", {}, [core.pill(s.kind, "info")]),
          core.el("td", { className: "mono", text: s.name }),
          core.el("td", { className: "mono", text: s.module }),
          core.el("td", { className: "mono", text: s.file + ":" + s.line }),
          core.el("td", { text: s.reason })
        ])
      );
    }
    return core.el("table", { className: "ag-table" }, [
      core.el("thead", {}, [
        core.el("tr", {}, [
          core.el("th", { text: core.t(lang, "colKind") }),
          core.el("th", { text: core.t(lang, "deepColSymbol") }),
          core.el("th", { text: core.t(lang, "colModule") }),
          core.el("th", { text: core.t(lang, "deepColLocation") }),
          core.el("th", { text: core.t(lang, "colReasons") })
        ])
      ]),
      tbody
    ]);
  }

  function buildDeadCoverageTable(lang, cov) {
    if (!cov.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "notMeasured") });
    }
    var tbody = core.el("tbody");
    for (var i = 0; i < cov.length; i += 1) {
      var c = cov[i];
      var dash = function () {
        return core.el("td", { className: "kpi-sub", text: "\u2014" });
      };
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", { className: "mono", text: c.language }),
          core.el("td", {}, [
            c.measured ? core.pill(c.status, "pass") : core.notMeasuredPill(lang)
          ]),
          c.measured ? core.el("td", { className: "mono", text: String(c.total_symbols) }) : dash(),
          c.measured ? core.el("td", { className: "mono", text: String(c.unresolved_calls) }) : dash(),
          c.measured ? core.el("td", { className: "mono", text: String(c.unreferenced_internal) }) : dash(),
          c.measured ? core.el("td", { className: "mono", text: String(c.unreferenced_exported) }) : dash(),
          core.el("td", { text: c.reason || "\u2014" })
        ])
      );
    }
    return core.el("details", { className: "evidence-details" }, [
      core.el("summary", { text: core.t(lang, "deepCoverageHeading") + " (" + cov.length + ")" }),
      core.el("div", { className: "table-wrap" }, [
        core.el("table", { className: "ag-table" }, [
          core.el("thead", {}, [
            core.el("tr", {}, [
              core.el("th", { text: core.t(lang, "deepColLanguage") }),
              core.el("th", { text: core.t(lang, "colStatus") }),
              core.el("th", { text: core.t(lang, "deepColSymbols") }),
              core.el("th", { text: core.t(lang, "deepDeadUnresolved") }),
              core.el("th", { text: core.t(lang, "deepDeadInternal") }),
              core.el("th", { text: core.t(lang, "deepDeadExported") }),
              core.el("th", { text: core.t(lang, "colDetails") })
            ])
          ]),
          tbody
        ])
      ])
    ]);
  }

  // -------------------------------------------------------------------------
  // 4. Service Coupling & Self-Calls
  // -------------------------------------------------------------------------

  function sortCouplingPairs(items, sortKey) {
    var out = items.slice();
    out.sort(function (a, b) {
      var diff = 0;
      var aTypes = (a.shared_types || []).length;
      var bTypes = (b.shared_types || []).length;
      if (sortKey === "shared_types") {
        diff = bTypes - aTypes || Number(b.call_count || 0) - Number(a.call_count || 0);
      } else if (sortKey === "self_calls" || sortKey === "instability") {
        diff = Number(b.call_count || 0) - Number(a.call_count || 0) || bTypes - aTypes;
      }
      return (
        diff ||
        String(a.from_service).localeCompare(String(b.from_service)) ||
        String(a.to_service).localeCompare(String(b.to_service))
      );
    });
    return out;
  }

  function sortCouplingMetrics(items, sortKey) {
    var out = items.slice();
    out.sort(function (a, b) {
      var diff = 0;
      if (sortKey === "self_calls") {
        diff =
          Number(b.self_call_count || 0) - Number(a.self_call_count || 0) ||
          Number(b.shared_type_count || 0) - Number(a.shared_type_count || 0);
      } else if (sortKey === "shared_types") {
        diff =
          Number(b.shared_type_count || 0) - Number(a.shared_type_count || 0) ||
          Number(b.self_call_count || 0) - Number(a.self_call_count || 0);
      } else if (sortKey === "instability") {
        diff = Number(b.instability || 0) - Number(a.instability || 0);
      }
      return diff || String(a.service).localeCompare(String(b.service));
    });
    return out;
  }

  function renderServiceCouplingPanel(state) {
    var lang = state.lang;
    var sc = state.data.service_coupling;
    if (!sc) {
      return makePanel(core.t(lang, "deepCouplingHeading"), core.notMeasuredPill(lang), [
        core.el("p", { className: "empty-state", text: core.t(lang, "deepCouplingNotMeasured") })
      ]);
    }
    var filter = state.deepFilter;
    var body = [];
    var trunc = core.truncationBanner(lang, state.data.truncations, [
      "service_coupling_self_calls",
      "service_coupling_pairs",
      "service_coupling_metrics"
    ]);
    if (trunc) {
      body.push(trunc);
    }
    var libs = sc.attributed_shared_libraries || [];
    if (libs.length) {
      var chips = [core.el("span", { className: "kpi-sub", text: core.t(lang, "deepSharedLibs") + ": " })];
      for (var i = 0; i < libs.length; i += 1) {
        chips.push(core.pill(libs[i], "info"));
      }
      body.push(core.el("div", { className: "coverage-chips" }, chips));
    }

    var search = core.el("input", {
      className: "input",
      type: "search",
      value: filter.couplingQuery,
      placeholder: core.t(lang, "deepCouplingSearch")
    });
    var sortSelect = core.makeSelect(
      [
        ["self_calls", core.t(lang, "deepCouplingSortSelfCalls")],
        ["shared_types", core.t(lang, "deepCouplingSortSharedTypes")],
        ["instability", core.t(lang, "deepCouplingSortInstability")],
        ["service", core.t(lang, "deepCouplingSortService")]
      ],
      filter.couplingSort || "self_calls"
    );
    var host = core.el("div");

    var update = function () {
      filter.couplingQuery = search.value;
      filter.couplingSort = sortSelect.value;
      core.clear(host);
      renderCouplingTables(host, lang, sc, filter);
    };
    search.addEventListener("input", update);
    sortSelect.addEventListener("change", update);
    update();

    body.push(core.el("div", { className: "filter-bar" }, [search, sortSelect]));
    body.push(host);
    var lim = renderLimitations(lang, sc.limitations);
    if (lim) {
      body.push(lim);
    }
    var selfCount = (sc.self_calls || []).length;
    return makePanel(
      core.t(lang, "deepCouplingHeading"),
      core.pill(selfCount + " self / " + (sc.pairs || []).length + " pairs", selfCount ? "error" : "info"),
      body
    );
  }

  function renderCouplingTables(host, lang, sc, filter) {
    var q = (filter.couplingQuery || "").trim().toLowerCase();
    var sortKey = filter.couplingSort || "self_calls";
    var selfCalls = (sc.self_calls || []).filter(function (item) {
      return !q || [item.service, item.kind].join(" ").toLowerCase().indexOf(q) !== -1;
    });
    selfCalls.sort(function (a, b) {
      return String(a.service).localeCompare(String(b.service)) || String(a.kind).localeCompare(String(b.kind));
    });
    var pairs = sortCouplingPairs(
      (sc.pairs || []).filter(function (p) {
        if (!q) {
          return true;
        }
        var types = (p.shared_types || []).map(function (t) { return t.type_name + " " + t.file; }).join(" ");
        return [p.from_service, p.to_service, types, (p.shared_tables || []).join(" ")].join(" ").toLowerCase().indexOf(q) !== -1;
      }),
      sortKey
    );
    var metrics = sortCouplingMetrics(
      (sc.metrics || []).filter(function (m) {
        return !q || String(m.service).toLowerCase().indexOf(q) !== -1;
      }),
      sortKey
    );

    host.appendChild(core.el("h3", { className: "deep-subhead", text: core.t(lang, "deepSelfCallsHeading") + " (" + selfCalls.length + ")" }));
    host.appendChild(buildSelfCallsTable(lang, selfCalls));
    host.appendChild(core.el("h3", { className: "deep-subhead", text: core.t(lang, "deepPairsHeading") + " (" + pairs.length + ")" }));
    host.appendChild(buildPairsTable(lang, pairs));
    host.appendChild(core.el("h3", { className: "deep-subhead", text: core.t(lang, "deepMetricsHeading") + " (" + metrics.length + ")" }));
    host.appendChild(buildServiceMetricsTable(lang, metrics));
  }

  function buildSelfCallsTable(lang, items) {
    if (!items.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "deepSelfCallsEmpty") });
    }
    var tbody = core.el("tbody");
    for (var i = 0; i < items.length; i += 1) {
      var sc = items[i];
      var evList = core.el("ul", { className: "evidence-list" });
      var evs = sc.evidence || [];
      for (var j = 0; j < evs.length; j += 1) {
        var e = evs[j];
        var loc = e.line ? e.file + ":" + e.line : e.file;
        evList.appendChild(core.el("li", { className: "evidence-item mono", text: loc + " \u2014 " + e.description }));
      }
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", { className: "mono", text: sc.service }),
          core.el("td", {}, [core.pill(sc.kind, "error")]),
          core.el("td", {}, [evList])
        ])
      );
    }
    return core.el("div", { className: "table-wrap" }, [
      core.el("table", { className: "ag-table" }, [
        core.el("thead", {}, [
          core.el("tr", {}, [
            core.el("th", { text: core.t(lang, "deepColService") }),
            core.el("th", { text: core.t(lang, "colKind") }),
            core.el("th", { text: core.t(lang, "colEvidence") })
          ])
        ]),
        tbody
      ])
    ]);
  }

  function buildPairsTable(lang, items) {
    if (!items.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "deepPairsEmpty") });
    }
    var tbody = core.el("tbody");
    for (var i = 0; i < items.length; i += 1) {
      var p = items[i];
      var types = p.shared_types || [];
      var typesNode = core.el("span", { className: "kpi-sub", text: "0" });
      if (types.length) {
        var list = core.el("ul", { className: "evidence-list" });
        for (var j = 0; j < types.length; j += 1) {
          var t = types[j];
          list.appendChild(core.el("li", { className: "evidence-item mono", text: t.type_name + " (" + t.file + ":" + t.line + ")" }));
        }
        typesNode = core.el("details", { className: "evidence-details" }, [
          core.el("summary", { text: core.t(lang, "deepSharedTypes") + " (" + types.length + ")" }),
          list
        ]);
      }
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", { className: "mono", text: p.from_service + " \u2192 " + p.to_service }),
          core.el("td", { className: "mono", text: String(p.call_count) }),
          core.el("td", {}, [typesNode]),
          core.el("td", { className: "mono", text: (p.shared_tables || []).join(", ") || "\u2014" })
        ])
      );
    }
    return core.el("div", { className: "table-wrap" }, [
      core.el("table", { className: "ag-table" }, [
        core.el("thead", {}, [
          core.el("tr", {}, [
            core.el("th", { text: core.t(lang, "colDependency") }),
            core.el("th", { text: core.t(lang, "deepColCalls") }),
            core.el("th", { text: core.t(lang, "deepSharedTypes") }),
            core.el("th", { text: core.t(lang, "deepColSharedTables") })
          ])
        ]),
        tbody
      ])
    ]);
  }

  function buildServiceMetricsTable(lang, items) {
    if (!items.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "deepMetricsEmpty") });
    }
    var tbody = core.el("tbody");
    for (var i = 0; i < items.length; i += 1) {
      var m = items[i];
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", { className: "mono", text: m.service }),
          core.el("td", { className: "mono", text: m.fan_in + " / " + m.fan_out }),
          core.el("td", { className: "mono", text: Number(m.instability || 0).toFixed(2) }),
          core.el("td", { className: "mono", text: String(m.shared_type_count) }),
          core.el("td", {}, [
            m.self_call_count ? core.pill(String(m.self_call_count), "error") : core.el("span", { className: "mono", text: "0" })
          ])
        ])
      );
    }
    return core.el("div", { className: "table-wrap" }, [
      core.el("table", { className: "ag-table" }, [
        core.el("thead", {}, [
          core.el("tr", {}, [
            core.el("th", { text: core.t(lang, "deepColService") }),
            core.el("th", { text: core.t(lang, "colFan") }),
            core.el("th", { text: core.t(lang, "deepColInstability") }),
            core.el("th", { text: core.t(lang, "deepSharedTypes") }),
            core.el("th", { text: core.t(lang, "deepSelfCallsHeading") })
          ])
        ]),
        tbody
      ])
    ]);
  }

  window.AG_VIEWS = window.AG_VIEWS || {};
  window.AG_VIEWS.deep = renderDeepView;
})();
