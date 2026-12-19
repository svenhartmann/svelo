(function () {
  "use strict";
  var SVG_NS = ["http", "//www.w3.org/2000/svg"].join(":");
  var THEME_KEY = "svelo-report-theme";

  function parsePayload() {
    var node = document.getElementById("svelo-data");
    if (!node) {
      return null;
    }
    return JSON.parse(node.textContent || "{}");
  }

  function el(tag, attrs, children) {
    var node = document.createElement(tag);
    applyAttrs(node, attrs);
    appendChildren(node, children);
    return node;
  }

  function svgEl(tag, attrs, children) {
    var node = document.createElementNS(SVG_NS, tag);
    applyAttrs(node, attrs);
    appendChildren(node, children);
    return node;
  }

  function applyAttrs(node, attrs) {
    if (!attrs) {
      return;
    }
    var keys = Object.keys(attrs);
    for (var i = 0; i < keys.length; i += 1) {
      var key = keys[i];
      var val = attrs[key];
      if (val === null || val === undefined || val === false) {
        continue;
      }
      if (key === "className") {
        node.setAttribute("class", String(val));
      } else if (key === "text") {
        node.textContent = String(val);
      } else {
        node.setAttribute(key, val === true ? "" : String(val));
      }
    }
  }

  function appendChildren(node, children) {
    if (!children) {
      return;
    }
    var list = Array.isArray(children) ? children : [children];
    for (var i = 0; i < list.length; i += 1) {
      var child = list[i];
      if (child === null || child === undefined || child === false) {
        continue;
      }
      if (typeof child === "string" || typeof child === "number") {
        node.appendChild(document.createTextNode(String(child)));
      } else {
        node.appendChild(child);
      }
    }
  }

  function clear(node) {
    while (node.firstChild) {
      node.removeChild(node.firstChild);
    }
  }

  function t(lang, key) {
    var dict = (window.AG_I18N && window.AG_I18N[lang]) || {};
    if (Object.prototype.hasOwnProperty.call(dict, key)) {
      return dict[key];
    }
    var fallback = (window.AG_I18N && window.AG_I18N.en) || {};
    return Object.prototype.hasOwnProperty.call(fallback, key) ? fallback[key] : key;
  }

  function fmt(lang, key, vars) {
    var text = t(lang, key);
    if (!vars) {
      return text;
    }
    var keys = Object.keys(vars);
    for (var i = 0; i < keys.length; i += 1) {
      text = text.split("{" + keys[i] + "}").join(String(vars[keys[i]]));
    }
    return text;
  }

  function detectTheme() {
    try {
      var saved = window.localStorage && window.localStorage.getItem(THEME_KEY);
      if (saved === "light" || saved === "dark") {
        return saved;
      }
    } catch (_err) {
      // Sandboxed file:// contexts may forbid storage access.
    }
    if (window.matchMedia && window.matchMedia("(prefers-color-scheme: light)").matches) {
      return "light";
    }
    return "dark";
  }

  function applyTheme(theme, listeners) {
    document.documentElement.setAttribute("data-theme", theme);
    try {
      if (window.localStorage) {
        window.localStorage.setItem(THEME_KEY, theme);
      }
    } catch (_err) {
      // Ignore restricted storage.
    }
    if (listeners) {
      for (var i = 0; i < listeners.length; i += 1) {
        listeners[i](theme);
      }
    }
  }

  function pill(label, tone) {
    return el("span", { className: "badge badge-" + (tone || "muted"), text: label });
  }

  function makeSelect(options, selected) {
    var sel = el("select", { className: "select" });
    for (var i = 0; i < options.length; i += 1) {
      var opt = el("option", { value: options[i][0], text: options[i][1] });
      if (options[i][0] === selected) {
        opt.selected = true;
      }
      sel.appendChild(opt);
    }
    return sel;
  }

  function notMeasuredPill(lang) {
    return pill(t(lang, "notMeasured"), "muted");
  }

  function truncationBanner(lang, truncations, keys) {
    if (!truncations) {
      return null;
    }
    var parts = [];
    for (var i = 0; i < keys.length; i += 1) {
      var cap = truncations[keys[i]];
      if (cap && cap.shown < cap.total) {
        parts.push(keys[i] + " (" + cap.shown + "/" + cap.total + ")");
      }
    }
    if (!parts.length) {
      return null;
    }
    return el("div", { className: "banner banner-info" }, [
      fmt(lang, "truncationNotice", { items: parts.join(", ") })
    ]);
  }

  function renderEdgeInspector(state, edge, onClose) {
    var lang = state.lang;
    var closeBtn = el("button", { className: "btn", type: "button", text: t(lang, "inspectorClose") });
    closeBtn.addEventListener("click", onClose);
    var badges = [pill(t(lang, "inspectorWeight") + ": " + edge.weight, "info")];
    if (edge.cyclic) {
      badges.push(pill(t(lang, "cyclicLabel"), "error"));
    }
    if (edge.layer_violation) {
      badges.push(pill(t(lang, "layerViolationLabel"), "warn"));
    }
    var body = [];
    if (edge.refs_truncated) {
      body.push(
        el("div", {
          className: "banner",
          text: fmt(lang, "inspectorTruncated", {
            shown: edge.refs ? edge.refs.length : 0,
            total: edge.weight
          })
        })
      );
    }
    if (edge.refs && edge.refs.length) {
      var list = el("ul", { className: "evidence-list" });
      for (var i = 0; i < edge.refs.length; i += 1) {
        var r = edge.refs[i];
        list.appendChild(
          el("li", { className: "evidence-item" }, [
            el("div", { className: "mono", text: r.file + ":" + r.line }),
            el("div", { className: "mono kpi-sub", text: r.raw })
          ])
        );
      }
      body.push(list);
    } else {
      body.push(el("p", { className: "empty-state", text: t(lang, "inspectorNoRefs") }));
    }
    return el("aside", { className: "inspector-drawer" }, [
      el("div", { className: "inspector-head" }, [
        el("div", {}, [
          el("strong", { text: t(lang, "inspectorTitle") + ": " }),
          el("code", { text: edge.from_name + " \u2192 " + edge.to_name })
        ]),
        closeBtn
      ]),
      el("div", { className: "header-title-row" }, badges),
      el("div", { style: "margin-top:0.5rem" }, body)
    ]);
  }

  window.AG_CORE = {
    parsePayload: parsePayload,
    el: el,
    svgEl: svgEl,
    clear: clear,
    t: t,
    fmt: fmt,
    detectTheme: detectTheme,
    applyTheme: applyTheme,
    pill: pill,
    makeSelect: makeSelect,
    notMeasuredPill: notMeasuredPill,
    truncationBanner: truncationBanner,
    renderEdgeInspector: renderEdgeInspector
  };
})();
