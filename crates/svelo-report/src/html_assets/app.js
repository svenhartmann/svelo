(function () {
  "use strict";
  var core = window.AG_CORE;

  var TABS = [
    { id: "overview", labelKey: "tabOverview" },
    { id: "graph", labelKey: "tabGraph" },
    { id: "dsm", labelKey: "tabDsm" },
    { id: "services", labelKey: "tabServices" },
    { id: "deep", labelKey: "tabDeepAnalysis" }
  ];

  function createState(data) {
    var lang = (data.meta && data.meta.initial_lang) === "de" ? "de" : "en";
    return {
      data: data,
      lang: lang,
      theme: core.detectTheme(),
      tab: "overview",
      selectedEdgeId: null,
      themeListeners: [],
      overviewFilter: { query: "", severity: "", kind: "" },
      graphFilter: { query: "", scc: "all", violationsOnly: false, focusNode: null },
      graphZoom: { tx: 0, ty: 0, scale: 1 },
      dsmState: { cellSize: 22, query: "", collapseMode: "none", collapsed: {} },
      servicesFilter: { query: "", focusId: null },
      deepFilter: {
        hotspotArchetype: "",
        hotspotSeverity: "",
        hotspotSort: "score",
        hotspotQuery: "",
        loopKind: "",
        loopSort: "depth",
        loopQuery: "",
        deadExposure: "internal",
        deadSort: "location",
        deadQuery: "",
        couplingSort: "self_calls",
        couplingQuery: ""
      }
    };
  }

  function findEdgeById(data, edgeId) {
    if (!edgeId || !data.graph || !data.graph.edges) {
      return null;
    }
    var edges = data.graph.edges;
    for (var i = 0; i < edges.length; i += 1) {
      if (edges[i].id === edgeId) {
        return edges[i];
      }
    }
    return null;
  }

  function renderBrandLogo() {
    var gradBg = core.svgEl("linearGradient", { id: "svelo-logo-bg", x1: "0", y1: "0", x2: "0.8", y2: "1" }, [
      core.svgEl("stop", { offset: "0", "stop-color": "#1D2A3F" }),
      core.svgEl("stop", { offset: "1", "stop-color": "#0D1522" })
    ]);
    var gradTop = core.svgEl("linearGradient", { id: "svelo-logo-top", x1: "0", y1: "0", x2: "1", y2: "0.6" }, [
      core.svgEl("stop", { offset: "0", "stop-color": "#76B7FF" }),
      core.svgEl("stop", { offset: "1", "stop-color": "#3B82F6" })
    ]);
    var gradBot = core.svgEl("linearGradient", { id: "svelo-logo-bot", x1: "1", y1: "1", x2: "0", y2: "0.4" }, [
      core.svgEl("stop", { offset: "0", "stop-color": "#5BA0FF" }),
      core.svgEl("stop", { offset: "1", "stop-color": "#2563EB" })
    ]);
    var gradSpine = core.svgEl("linearGradient", { id: "svelo-logo-spine", x1: "0", y1: "0", x2: "1", y2: "1" }, [
      core.svgEl("stop", { offset: "0", "stop-color": "#F6FAFF" }),
      core.svgEl("stop", { offset: "1", "stop-color": "#D2E4FB" })
    ]);
    var mark = core.svgEl("g", { transform: "translate(256 256) scale(0.86) translate(-256 -256)" }, [
      core.svgEl("path", {
        fill: "none",
        stroke: "#273A54",
        "stroke-width": "2.5",
        opacity: "0.65",
        d: "M 126 256 L 256 181 L 386 256 L 256 331 Z"
      }),
      core.svgEl("path", {
        fill: "url(#svelo-logo-top)",
        d: "M 126 155 L 256 80 L 386 155 L 386 211 L 256 136 L 126 211 Z"
      }),
      core.svgEl("path", {
        fill: "url(#svelo-logo-bot)",
        d: "M 386 357 L 256 432 L 126 357 L 126 301 L 256 376 L 386 301 Z"
      }),
      core.svgEl("path", {
        fill: "url(#svelo-logo-spine)",
        d: "M 126 155 L 386 301 L 386 357 L 126 211 Z"
      })
    ]);
    return core.svgEl(
      "svg",
      {
        className: "svelo-brand-logo",
        viewBox: "0 0 512 512",
        width: "38",
        height: "38",
        role: "img",
        "aria-label": "Svelo"
      },
      [
        core.svgEl("defs", null, [gradBg, gradTop, gradBot, gradSpine]),
        core.svgEl("rect", { x: "16", y: "16", width: "480", height: "480", rx: "108", fill: "url(#svelo-logo-bg)" }),
        core.svgEl("rect", {
          x: "17.5",
          y: "17.5",
          width: "477",
          height: "477",
          rx: "106.5",
          fill: "none",
          stroke: "#2D405C",
          "stroke-width": "3"
        }),
        mark
      ]
    );
  }

  function renderHeader(state, rerender) {
    var lang = state.lang;
    var meta = state.data.meta || {};
    var status = (state.data.summary && state.data.summary.status) || "pass";
    var gateText = status === "fail" ? core.t(lang, "gateFail") : core.t(lang, "gatePass");
    var gateTone = status === "fail" ? "fail" : "pass";

    var langBtn = core.el("button", { className: "btn", type: "button", text: core.t(lang, "btnLang") });
    langBtn.addEventListener("click", function () {
      state.lang = state.lang === "de" ? "en" : "de";
      document.documentElement.setAttribute("lang", state.lang);
      rerender();
    });

    var themeBtn = core.el("button", {
      className: "btn",
      type: "button",
      text: state.theme === "dark" ? core.t(lang, "btnThemeLight") : core.t(lang, "btnThemeDark")
    });
    themeBtn.addEventListener("click", function () {
      state.theme = state.theme === "dark" ? "light" : "dark";
      core.applyTheme(state.theme, state.themeListeners);
      rerender();
    });

    var printBtn = core.el("button", { className: "btn", type: "button", text: core.t(lang, "btnPrint") });
    printBtn.addEventListener("click", function () {
      window.print();
    });

    var metaItems = [
      core.t(lang, "metaRevision") + ": " + (meta.revision || core.t(lang, "noGit")),
      meta.commit_date ? core.t(lang, "metaDate") + ": " + meta.commit_date : null,
      meta.scope ? core.t(lang, "metaScope") + ": " + meta.scope : null,
      meta.version ? core.t(lang, "metaVersion") + " v" + meta.version : null
    ].filter(Boolean);

    return core.el("header", { className: "ag-header" }, [
      core.el("div", { className: "header-top" }, [
        core.el("div", { className: "svelo-brand" }, [
          renderBrandLogo(),
          core.el("div", { className: "svelo-brand-text" }, [
            core.el("div", { className: "svelo-brand-kicker", text: "Svelo" }),
            core.el("div", { className: "header-title-row" }, [
              core.el("h1", { text: meta.project || core.t(lang, "appTitle") }),
              core.pill(gateText, gateTone)
            ])
          ])
        ]),
        core.el("div", { className: "header-actions" }, [langBtn, themeBtn, printBtn])
      ]),
      core.el(
        "div",
        { className: "header-meta" },
        metaItems.map(function (text) {
          return core.el("span", { text: text });
        })
      ),
      renderTabs(state, rerender)
    ]);
  }

  function renderTabs(state, rerender) {
    var nav = core.el("nav", { className: "tab-bar", role: "tablist" });
    for (var i = 0; i < TABS.length; i += 1) {
      (function (tab, index) {
        var emptySvc = tab.id === "services" && !(state.data.services && state.data.services.present);
        var emptyDeep = tab.id === "deep" && !(
          state.data.hotspot_profiles ||
          state.data.loop_depth ||
          state.data.dead_code ||
          state.data.service_coupling
        );
        var isEmpty = emptySvc || emptyDeep;
        var btn = core.el("button", {
          className: "tab-btn" + (state.tab === tab.id ? " active" : "") + (isEmpty ? " is-empty" : ""),
          type: "button",
          role: "tab",
          "aria-selected": state.tab === tab.id ? "true" : "false",
          text: core.t(state.lang, tab.labelKey) + (emptySvc ? " (0)" : "")
        });
        btn.addEventListener("click", function () {
          state.tab = tab.id;
          rerender();
        });
        btn.addEventListener("keydown", function (evt) {
          handleTabKey(evt, index, state, rerender);
        });
        nav.appendChild(btn);
      })(TABS[i], i);
    }
    return nav;
  }

  function handleTabKey(evt, index, state, rerender) {
    if (evt.key === "ArrowRight") {
      state.tab = TABS[(index + 1) % TABS.length].id;
      rerender();
    } else if (evt.key === "ArrowLeft") {
      state.tab = TABS[(index + TABS.length - 1) % TABS.length].id;
      rerender();
    }
  }

  function renderApp(root, state) {
    function rerender() {
      renderApp(root, state);
    }
    state.rerender = rerender;
    state.selectEdge = function (edgeId) {
      state.selectedEdgeId = edgeId;
      rerender();
    };
    state.openTab = function (tabId) {
      state.tab = tabId;
      rerender();
    };

    core.clear(root);
    root.appendChild(renderHeader(state, rerender));
    var main = core.el("main", { id: "ag-main" });
    root.appendChild(main);

    var views = window.AG_VIEWS || {};
    if (typeof views[state.tab] === "function") {
      views[state.tab](main, state);
    } else {
      main.appendChild(
        core.el("section", { className: "section" }, [
          core.el("p", { className: "empty-state", text: core.t(state.lang, "viewUnavailable") })
        ])
      );
    }

    var edge = findEdgeById(state.data, state.selectedEdgeId);
    if (edge) {
      root.appendChild(
        core.renderEdgeInspector(state, edge, function () {
          state.selectedEdgeId = null;
          rerender();
        })
      );
    }
  }

  function boot() {
    var root = document.getElementById("ag-app");
    if (!root || !core) {
      return;
    }
    var data = core.parsePayload();
    if (!data) {
      return;
    }
    var state = createState(data);
    core.applyTheme(state.theme, state.themeListeners);
    document.documentElement.setAttribute("lang", state.lang);
    renderApp(root, state);
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot);
  } else {
    boot();
  }
})();
