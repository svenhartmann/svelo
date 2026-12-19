(function () {
  "use strict";
  var core = window.AG_CORE;

  function renderOverview(container, state) {
    core.clear(container);
    var gapsBanner = renderEvidenceGaps(state);
    if (gapsBanner) {
      container.appendChild(gapsBanner);
    }
    container.appendChild(renderStructureSection(state));
    container.appendChild(renderReviewKpiSection(state));
    container.appendChild(renderFindingsSection(state));
    container.appendChild(renderReviewPriorities(state));
    container.appendChild(renderScansSection(state));
  }

  function renderEvidenceGaps(state) {
    var gaps = state.data.evidence_gaps || [];
    if (!gaps.length) {
      return null;
    }
    var list = core.el("ul", { className: "gap-list" });
    for (var i = 0; i < gaps.length; i += 1) {
      var g = gaps[i];
      list.appendChild(
        core.el("li", { className: "gap-item" }, [
          core.pill(g.category, g.severity === "warning" ? "warn" : "info"),
          core.el("span", { text: g.message })
        ])
      );
    }
    return core.el("details", { className: "banner", open: true }, [
      core.el("summary", {
        text: core.t(state.lang, "evidenceGapsTitle") + " (" + gaps.length + ")"
      }),
      list
    ]);
  }

  function kpiCard(label, valueNode, subNode) {
    var kids = [
      core.el("div", { className: "kpi-label", text: label }),
      core.el("div", { className: "kpi-value" }, [valueNode])
    ];
    if (subNode) {
      kids.push(core.el("div", { className: "kpi-sub" }, [subNode]));
    }
    return core.el("div", { className: "kpi-card" }, kids);
  }

  function renderStructureSection(state) {
    var s = state.data.summary || {};
    var lang = state.lang;
    var cards = [
      kpiCard(core.t(lang, "kpiModules"), String(s.nodes || 0)),
      kpiCard(core.t(lang, "kpiDependencies"), String(s.edges || 0)),
      kpiCard(
        core.t(lang, "kpiCycles"),
        String(s.sccs || 0),
        core.t(lang, "kpiLargestScc") + ": " + String(s.largest_scc || 0)
      ),
      kpiCard(core.t(lang, "kpiLayerViolations"), String(s.layer_violations || 0)),
      kpiCard(core.t(lang, "kpiAcd"), Number(s.acd || 0).toFixed(2)),
      kpiCard(core.t(lang, "kpiNccd"), Number(s.nccd || 0).toFixed(2))
    ];
    return core.el("section", { className: "section" }, [
      core.el("h2", { text: core.t(lang, "structureHeading") }),
      core.el("div", { className: "kpi-grid" }, cards)
    ]);
  }

  function renderReviewKpiSection(state) {
    var kpis = state.data.review_kpis;
    var lang = state.lang;
    var cards = [buildHealthCard(lang, kpis)]
      .concat(buildMetricCards(lang, kpis))
      .concat([buildSdpCard(lang, kpis)])
      .concat(buildAuditCards(lang, kpis));
    return core.el("section", { className: "section" }, [
      core.el("h2", { text: core.t(lang, "reviewKpisHeading") }),
      core.el("div", { className: "kpi-grid" }, cards)
    ]);
  }

  function buildHealthCard(lang, kpis) {
    var h = kpis && kpis.health;
    if (!h || h.score === null || h.score === undefined) {
      return kpiCard(core.t(lang, "kpiHealth"), core.notMeasuredPill(lang));
    }
    var val = core.el("span", {}, [
      Math.round(h.score) + "/100 ",
      h.level ? core.pill(h.level.toUpperCase(), h.level) : null
    ]);
    var parts = [];
    if (h.parts) {
      var pKeys = Object.keys(h.parts);
      for (var i = 0; i < pKeys.length; i += 1) {
        parts.push(pKeys[i] + ": " + Number(h.parts[pKeys[i]]).toFixed(2));
      }
    }
    var trend = h.trend !== null && h.trend !== undefined
      ? core.t(lang, "kpiHealthTrend") + ": " + (h.trend >= 0 ? "+" : "") + h.trend.toFixed(1)
      : null;
    var subText = [trend, parts.join(" · ")].filter(Boolean).join(" | ");
    return kpiCard(core.t(lang, "kpiHealth"), val, subText || null);
  }

  function buildMetricCards(lang, kpis) {
    var tg = kpis && kpis.tangledness;
    var hub = kpis && kpis.hub_gini;
    var z = kpis && kpis.zones;
    var d = kpis && kpis.layer_drift;
    var c1 = tg
      ? kpiCard(core.t(lang, "kpiTangledness"), (tg.quote * 100).toFixed(1) + " %", tg.tangled_nodes + " / " + tg.total)
      : kpiCard(core.t(lang, "kpiTangledness"), core.notMeasuredPill(lang));
    var c2 = hub
      ? kpiCard(core.t(lang, "kpiHubGini"), hub.gini.toFixed(2), core.t(lang, "kpiTopShare") + ": " + (hub.top_share * 100).toFixed(1) + " %")
      : kpiCard(core.t(lang, "kpiHubGini"), core.notMeasuredPill(lang));
    var c3 = z
      ? kpiCard(core.t(lang, "kpiZones"), "Pain " + z.zone_of_pain + " · Useless " + z.zone_of_uselessness, "Main " + z.main_sequence + " · " + core.t(lang, "notMeasured") + " " + z.unmeasured)
      : kpiCard(core.t(lang, "kpiZones"), core.notMeasuredPill(lang));
    var c4 = d && d.agreement !== null && d.agreement !== undefined
      ? kpiCard(core.t(lang, "kpiLayerDrift"), (d.agreement * 100).toFixed(1) + " %", "violated: " + (d.violated || []).length)
      : kpiCard(core.t(lang, "kpiLayerDrift"), core.notMeasuredPill(lang));
    return [c1, c2, c3, c4];
  }

  function buildSdpCard(lang, kpis) {
    if (!kpis) {
      return kpiCard(core.t(lang, "kpiSdp"), core.notMeasuredPill(lang));
    }
    var list = kpis.sdp_violations || [];
    var sub = null;
    if (list.length) {
      var ul = core.el("ul", { className: "evidence-list" });
      for (var i = 0; i < Math.min(list.length, 20); i += 1) {
        var v = list[i];
        var iFrom = v.i_from === null || v.i_from === undefined ? "\u2014" : v.i_from.toFixed(2);
        var iTo = v.i_to === null || v.i_to === undefined ? "\u2014" : v.i_to.toFixed(2);
        var ev = (v.evidence || []).slice(0, 3).join(", ");
        ul.appendChild(
          core.el("li", {
            className: "evidence-item mono",
            text: v.from + " (" + iFrom + ") \u2192 " + v.to + " (" + iTo + ")" + (ev ? " · " + ev : "")
          })
        );
      }
      sub = core.el("details", { className: "evidence-details" }, [
        core.el("summary", { text: core.t(lang, "showEvidence") }),
        ul
      ]);
    }
    return kpiCard(core.t(lang, "kpiSdp"), String(list.length), sub);
  }

  function buildAuditCards(lang, kpis) {
    var debt = kpis && kpis.debt;
    var debtCard = kpiCard(core.t(lang, "kpiDebt"), core.notMeasuredPill(lang));
    if (debt && debt.per_kloc !== null && debt.per_kloc !== undefined) {
      var byKind = debt.by_kind || {};
      var kinds = Object.keys(byKind);
      var parts = [];
      for (var i = 0; i < kinds.length; i += 1) {
        parts.push(kinds[i].toUpperCase() + ":" + byKind[kinds[i]]);
      }
      var sub = debt.markers + " / " + debt.loc + " LOC" + (parts.length ? " (" + parts.join(" ") + ")" : "");
      debtCard = kpiCard(core.t(lang, "kpiDebt"), debt.per_kloc.toFixed(2) + " / kLOC", sub);
    }
    var gaps = (kpis && kpis.risk_gaps) || [];
    var measured = 0;
    var uncovered = 0;
    for (var j = 0; j < gaps.length; j += 1) {
      if (gaps[j].coverage !== null && gaps[j].coverage !== undefined) {
        measured += 1;
        if (gaps[j].gap !== null && gaps[j].gap !== undefined && gaps[j].gap > 0) {
          uncovered += 1;
        }
      }
    }
    var riskCard = measured
      ? kpiCard(core.t(lang, "kpiRiskGaps"), String(uncovered), measured + " / " + gaps.length)
      : kpiCard(core.t(lang, "kpiRiskGaps"), core.notMeasuredPill(lang));
    var deps = kpis && kpis.dependencies;
    var depsCard = kpiCard(core.t(lang, "kpiExternalDeps"), core.notMeasuredPill(lang));
    if (deps) {
      var stale = deps.stale_count === null || deps.stale_count === undefined
        ? core.el("span", {}, [core.t(lang, "kpiStaleDeps") + ": ", core.notMeasuredPill(lang)])
        : core.t(lang, "kpiStaleDeps") + ": " + deps.stale_count;
      depsCard = kpiCard(core.t(lang, "kpiExternalDeps"), String(deps.total), stale);
    }
    return [debtCard, riskCard, depsCard];
  }

  function renderFindingsSection(state) {
    var lang = state.lang;
    var all = state.data.findings || [];
    var filter = state.overviewFilter;
    var kindSet = {};
    for (var i = 0; i < all.length; i += 1) {
      kindSet[all[i].kind] = true;
    }
    var kinds = Object.keys(kindSet).sort();
    var search = core.el("input", {
      className: "input",
      type: "search",
      value: filter.query,
      placeholder: core.t(lang, "searchPlaceholder")
    });
    var sevSelect = core.makeSelect(
      [["", core.t(lang, "allSeverities")], ["error", "error"], ["warning", "warning"], ["info", "info"]],
      filter.severity
    );
    var kindOpts = [["", core.t(lang, "allKinds")]];
    for (var k = 0; k < kinds.length; k += 1) {
      kindOpts.push([kinds[k], kinds[k]]);
    }
    var kindSelect = core.makeSelect(kindOpts, filter.kind);
    var tableHost = core.el("div", { className: "table-wrap" });

    var onUpdate = function () {
      filter.query = search.value;
      filter.severity = sevSelect.value;
      filter.kind = kindSelect.value;
      core.clear(tableHost);
      tableHost.appendChild(buildFindingsTable(lang, filterFindings(all, filter)));
    };
    search.addEventListener("input", onUpdate);
    sevSelect.addEventListener("change", onUpdate);
    kindSelect.addEventListener("change", onUpdate);
    onUpdate();

    var trunc = core.truncationBanner(lang, state.data.truncations, ["findings"]);
    return core.el("section", { className: "section" }, [
      core.el("h2", { text: core.t(lang, "findingsHeading") + " (" + all.length + ")" }),
      trunc,
      core.el("div", { className: "filter-bar" }, [search, sevSelect, kindSelect]),
      tableHost
    ]);
  }

  function filterFindings(items, filter) {
    var q = (filter.query || "").trim().toLowerCase();
    var out = [];
    for (var i = 0; i < items.length; i += 1) {
      var f = items[i];
      if (filter.severity && f.severity !== filter.severity) {
        continue;
      }
      if (filter.kind && f.kind !== filter.kind) {
        continue;
      }
      if (q && !matchesFinding(f, q)) {
        continue;
      }
      out.push(f);
    }
    return out;
  }

  function matchesFinding(f, q) {
    var parts = [f.id, f.kind, f.message || "", (f.nodes || []).join(" ")];
    var refs = f.evidence || [];
    for (var i = 0; i < refs.length; i += 1) {
      parts.push(refs[i].file + ":" + refs[i].line);
    }
    return parts.join(" ").toLowerCase().indexOf(q) !== -1;
  }

  function buildFindingsTable(lang, items) {
    if (!items.length) {
      return core.el("p", { className: "empty-state", text: core.t(lang, "noFindings") });
    }
    var tbody = core.el("tbody");
    for (var i = 0; i < items.length; i += 1) {
      var f = items[i];
      var refs = f.evidence || [];
      var evNode = core.el("span", { className: "kpi-sub", text: "\u2014" });
      if (refs.length) {
        var ul = core.el("ul", { className: "evidence-list" });
        for (var j = 0; j < refs.length; j += 1) {
          ul.appendChild(
            core.el("li", { className: "evidence-item mono", text: refs[j].file + ":" + refs[j].line })
          );
        }
        evNode = core.el("details", { className: "evidence-details" }, [
          core.el("summary", { text: core.t(lang, "showEvidence") + " (" + refs.length + ")" }),
          ul
        ]);
      }
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", {}, [core.pill(f.severity, f.severity)]),
          core.el("td", { className: "mono", text: f.kind }),
          core.el("td", { className: "mono", text: f.id }),
          core.el("td", { text: f.message || (f.nodes || []).join(", ") }),
          core.el("td", {}, [evNode])
        ])
      );
    }
    return core.el("table", { className: "ag-table" }, [
      core.el("thead", {}, [
        core.el("tr", {}, [
          core.el("th", { text: core.t(lang, "colSeverity") }),
          core.el("th", { text: core.t(lang, "colKind") }),
          core.el("th", { text: core.t(lang, "colId") }),
          core.el("th", { text: core.t(lang, "colDetails") }),
          core.el("th", { text: core.t(lang, "colEvidence") })
        ])
      ]),
      tbody
    ]);
  }

  function renderReviewPriorities(state) {
    var lang = state.lang;
    var rev = state.data.review;
    var body = [core.el("h2", { text: core.t(lang, "reviewPrioritiesHeading") })];
    var trunc = core.truncationBanner(lang, state.data.truncations, ["review_priorities"]);
    if (trunc) {
      body.push(trunc);
    }
    if (!rev || !rev.priorities || !rev.priorities.length) {
      body.push(core.el("p", { className: "empty-state", text: core.t(lang, "noReview") }));
      return core.el("section", { className: "section" }, body);
    }
    body.push(core.el("p", { className: "kpi-sub", text: core.t(lang, "reviewHeuristicNote") }));
    var tbody = core.el("tbody");
    for (var i = 0; i < rev.priorities.length; i += 1) {
      var p = rev.priorities[i];
      var loc = p.lines === null || p.lines === undefined ? "\u2014" : String(p.lines);
      var chg = p.changes === null || p.changes === undefined ? "\u2014" : String(p.changes);
      tbody.appendChild(
        core.el("tr", {}, [
          core.el("td", { text: String(p.rank) }),
          core.el("td", { text: String(p.score) }),
          core.el("td", {}, [core.pill(p.priority, p.priority)]),
          core.el("td", { className: "mono", text: p.name }),
          core.el("td", { text: p.fan_in + " / " + p.fan_out }),
          core.el("td", { text: loc + " / " + chg }),
          core.el("td", { text: (p.reasons || []).join("; ") })
        ])
      );
    }
    body.push(
      core.el("div", { className: "table-wrap" }, [
        core.el("table", { className: "ag-table" }, [
          core.el("thead", {}, [
            core.el("tr", {}, [
              core.el("th", { text: core.t(lang, "colRank") }),
              core.el("th", { text: core.t(lang, "colScore") }),
              core.el("th", { text: core.t(lang, "colPriority") }),
              core.el("th", { text: core.t(lang, "colModule") }),
              core.el("th", { text: core.t(lang, "colFan") }),
              core.el("th", { text: core.t(lang, "colChurn") }),
              core.el("th", { text: core.t(lang, "colReasons") })
            ])
          ]),
          tbody
        ])
      ])
    );
    return core.el("section", { className: "section" }, body);
  }

  function renderScansSection(state) {
    var lang = state.lang;
    var scans = state.data.scans || {};
    var q = scans.quality;
    var qKids = [core.el("div", { className: "kpi-label", text: core.t(lang, "qualityHeading") })];
    if (!q) {
      qKids.push(core.notMeasuredPill(lang));
    } else {
      qKids.push(
        core.el("div", { className: "kpi-value", text: q.open + " " + core.t(lang, "openFindings") }),
        core.el("div", {
          className: "kpi-sub",
          text: q.status + " · " + q.suppressed + " " + core.t(lang, "suppressedFindings") + " · " + (q.tools || []).join(", ")
        })
      );
    }
    return core.el("section", { className: "section" }, [
      core.el("h2", { text: core.t(lang, "scansHeading") }),
      core.el("div", { className: "scans-grid" }, [
        core.el("div", { className: "kpi-card" }, qKids),
        buildSecurityCard(lang, scans.security)
      ])
    ]);
  }

  function buildSecurityCard(lang, s) {
    var kids = [core.el("div", { className: "kpi-label", text: core.t(lang, "securityHeading") })];
    if (!s) {
      kids.push(core.notMeasuredPill(lang));
      return core.el("div", { className: "kpi-card" }, kids);
    }
    var vulnCount = (s.vulnerabilities || []).length;
    kids.push(
      core.el("div", {
        className: "kpi-value",
        text: s.status === "not_scanned" ? core.t(lang, "notMeasured") : String(vulnCount)
      }),
      core.el("div", {
        className: "kpi-sub",
        text: s.scanner + " · " + s.packages_scanned + " " + core.t(lang, "packagesScanned")
      })
    );
    var cfg = s.configuration || [];
    if (cfg.length) {
      var list = core.el("ul", { className: "evidence-list" });
      for (var i = 0; i < cfg.length; i += 1) {
        var c = cfg[i];
        list.appendChild(
          core.el("li", {
            className: "evidence-item mono",
            text: c.rule + " (" + c.key + ") · " + c.file + ":" + c.line
          })
        );
      }
      kids.push(core.el("div", { className: "kpi-sub", text: core.t(lang, "configFindings") }), list);
    }
    return core.el("div", { className: "kpi-card" }, kids);
  }

  window.AG_VIEWS = window.AG_VIEWS || {};
  window.AG_VIEWS.overview = renderOverview;
})();
