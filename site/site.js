'use strict';
const german = document.documentElement.lang === 'de';
const assetBase = new URL('assets/', document.currentScript.src);

const heroViews = {
  'plan-gate': {
    panel: 'plan-gate',
    label: 'SVELO MCP · VALIDATE_PLAN',
    caption: german
      ? '<b>Echter Check</b> · Grafana-Frontend in 1,6 s gescannt (11× schneller als <code>madge</code>), riskanter Agenten-Plan vor dem Edit gestoppt'
      : '<b>Real repo check</b> · Grafana frontend scanned in 1.6 s (11× faster than <code>madge</code>), bad agent plan stopped before disk edit'
  },
  world: {
    panel: 'image',
    file: 'hero-world-dark.png',
    label: 'SVELO / WORLD VIEW (EXPLORE)',
    pills: german ? ['26 Rust-Crates', '0 Zyklen', '3.791 Elemente'] : ['26 Rust crates', '0 cycles', '3,791 elements'],
    caption: german
      ? '<b>World View</b> · Svelo analysiert seinen eigenen Rust-Workspace (26 Crates, Komplexitäts-Linse, 0 Zyklen)'
      : '<b>World View</b> · Svelo analyzing its own Rust workspace (26 crates, complexity lens, 0 cycles)',
    alt: german
      ? 'Svelo analysiert seinen eigenen Rust-Workspace in der Dark-Mode World View: 26 Crates nach Komplexität gefärbt'
      : "Svelo analyzing its own Rust workspace in dark-mode World View: 26 crates colored by complexity"
  },
  'eshop-world': {
    panel: 'image',
    file: 'hero-eshop-dark.png',
    label: 'SVELO / SERVICE MAP (DARK)',
    pills: german ? ['18 Services', 'Event-Zyklus', '.NET Aspire + RabbitMQ'] : ['18 services', 'Event cycle', '.NET Aspire + RabbitMQ'],
    caption: german
      ? '<b>Service-Karte</b> · Microsoft eShop — Event-Zyklus über 3 Services in .NET Aspire &amp; RabbitMQ'
      : '<b>Service Map</b> · Microsoft eShop — 3-service event cycle traced across .NET Aspire &amp; RabbitMQ',
    alt: german
      ? 'Microsoft eShop Services und Infrastruktur in der Svelo Dark-Mode Service-Karte mit markiertem Event-Zyklus'
      : 'Microsoft eShop services and infrastructure in Svelo dark-mode service map with inferred event cycle'
  }
};

const views = {
  'world-dark': {
    file: 'hero-world-dark.png',
    title: german ? 'World View: Module und Komplexitäts-Hotspots auf einen Blick' : 'World View: explore modules and complexity hotspots at a glance',
    description: german
      ? 'Zeigt Crates und Pakete als 3D-Bezirke nach Komplexität gefärbt – mit direktem Drill-down auf Dateien, Import-Zeilen und virtueller Refactoring-Simulation.'
      : 'Maps crates and packages as 3D isometric districts colored by complexity, with instant drill-down to files, imports, and virtual refactoring simulation.',
    project: german ? 'Svelo · Rust (26 Crates)' : 'Svelo · Rust (26 crates)',
    alt: german
      ? 'Svelo analysiert seinen eigenen Rust-Workspace in der Dark-Mode World View'
      : 'Svelo analyzing its own Rust workspace in dark-mode World View'
  },
  'eshop-dark': {
    file: 'hero-eshop-dark.png',
    title: german ? 'Service-Topologie: HTTP, gRPC, Datastores und Event-Zyklen' : 'Service topology: HTTP, gRPC, datastores, and event cycles',
    description: german
      ? 'Kombiniert Deployment-Manifeste (.NET Aspire, Compose, K8s, Terraform) und Handler-Code zu einer Service-Karte mit synchronen Aufrufen und asynchronen Event-Zyklen.'
      : 'Combines deployment manifests (.NET Aspire, Compose, K8s, Terraform) and handler code into one service map covering synchronous calls and asynchronous event cycles.',
    project: 'Microsoft eShop · .NET Aspire',
    alt: german
      ? 'Microsoft eShop in der Svelo Dark-Mode Service-Karte'
      : 'Microsoft eShop in Svelo dark-mode service map'
  },
  'kafka-dark': {
    file: 'kafka-world-dark.png',
    title: german ? 'Apache Kafka: 3.369 Java-Dateien ohne Projekt-Build' : 'Apache Kafka: 3,369 Java files without a project build',
    description: german
      ? 'Deckt 48 Zyklusgruppen (größte: 175 Dateien) direkt aus dem Quellcode auf und verweist bei jeder Kante auf Datei und Zeile.'
      : 'Surfaces 48 cycle groups (largest: 175 files) straight from source and traces every dependency edge to file and line.',
    project: 'Apache Kafka · Java',
    alt: german
      ? 'Apache Kafka in der Svelo Dark-Mode World View'
      : 'Apache Kafka in Svelo dark-mode World View'
  },
  'matrix-dark': {
    file: 'matrix-dark.png',
    title: german ? 'Abhängigkeitsmatrix' : 'Dependency Matrix',
    description: german
      ? 'Macht bei dichter Kopplung bidirektionale Abhängigkeiten, Schichtverstöße oberhalb der Diagonalen und Zykluscluster kompakt lesbar.'
      : 'Makes dense bidirectional coupling, layer violations above the diagonal, and cycle clusters legible where node-link graphs saturate.',
    project: 'Apache Commons Collections · Java',
    alt: german
      ? 'Svelo Dark-Mode Baum-Matrix für Apache Commons Collections'
      : 'Svelo dark-mode tree matrix for Apache Commons Collections'
  },
  'world-complexity': {
    file: 'world-complexity.png',
    title: german ? 'World View: Komplexität und Kopplung nach Paket' : 'World View: complexity and coupling by package',
    description: german
      ? 'Färbt Klassenflächen nach Komplexität und hebt Zyklusgruppen direkt in der Paketstruktur hervor.'
      : 'Colors classes by complexity and highlights cycle groups right inside the package layout.',
    project: 'Apache Commons Collections · Java',
    alt: german
      ? 'Apache Commons Collections in der World View, Klassenflächen nach zyklomatischer Komplexität eingefärbt'
      : 'Apache Commons Collections in World View, class surfaces coloured by cyclomatic complexity'
  },
  'eshop-world': {
    file: 'eshop-world.png',
    title: german ? 'Service-Topologie: HTTP, gRPC, Datastores und Event-Zyklen' : 'Service topology: HTTP, gRPC, datastores, and event cycles',
    description: german
      ? 'Kombiniert Deployment-Manifeste (.NET Aspire, Compose, K8s, Terraform) und Handler-Code zu einer Service-Karte mit synchronen Aufrufen und asynchronen Event-Zyklen.'
      : 'Combines deployment manifests (.NET Aspire, Compose, K8s, Terraform) and handler code into one service map covering synchronous calls and asynchronous event cycles.',
    project: 'Microsoft eShop · .NET Aspire',
    alt: german
      ? 'Microsoft eShop Services und Infrastruktur in der Svelo Service-Karte mit markiertem Event-Zyklus'
      : 'Microsoft eShop services and infrastructure in the Svelo service map with an inferred event cycle'
  },
  graph: {
    file: 'graph.png',
    title: german ? 'Hierarchischer Abhängigkeitsgraph mit Drill-down' : 'Hierarchical dependency graph with line-level drill-down',
    description: german
      ? 'Paketebenen im Strukturbaum auf- und zuklappen, einzelne Zyklusgruppen isolieren und jede Kante bis zur Import-Zeile prüfen.'
      : 'Expand or collapse any package level, isolate individual cycle groups, and inspect the exact import lines behind every edge.',
    project: 'Apache Commons Collections · Java',
    alt: german
      ? 'Abhängigkeitsgraph von Apache Commons Collections in der Svelo Desktop-App'
      : "Apache Commons Collections shown in Svelo's dependency graph"
  },
  screens: {
    file: 'screens.png',
    title: german ? 'UI-Flows und Rollen-Simulation' : 'UI flows and role-based access simulation',
    description: german
      ? 'Verfolgt Frontend-Screens, Routen und HTTP-Aktionen bis zu Backend-Handlern und simuliert anonyme sowie rollenbasierte Pfade auf Zugriffs-Abweichungen.'
      : 'Traces frontend screens, routes, and HTTP actions to backend handlers and simulates anonymous or role-based paths to flag access mismatches.',
    project: 'JHipster · Angular / Spring',
    alt: german
      ? 'JHipster in der Svelo Screens-Ansicht mit Navigation und Zugriffsdeklarationen'
      : 'JHipster in Svelo Screens view showing navigation paths and declared access rules'
  },
  quality: {
    file: 'quality.png',
    title: german ? 'Klassenmetriken-Heatmap' : 'Class metrics heatmap',
    description: german
      ? 'Zeigt CBO, RFC, DIT, WMC und LCOM4 pro Klasse nach Prüfpriorität sortiert — fehlende Messwerte bleiben sichtbar von 0 getrennt.'
      : 'Displays CBO, RFC, DIT, WMC, and LCOM4 per class ranked by review priority — keeping unmeasured values visibly distinct from zero.',
    project: 'Apache Commons Collections · Java',
    alt: german
      ? 'Svelo Qualitäts-Heatmap mit CBO-, RFC-, DIT-, WMC- und LCOM4-Werten pro Klasse'
      : 'Svelo quality heatmap with CBO, RFC, DIT, WMC and LCOM4 values per class'
  },
  matrix: {
    file: 'matrix.png',
    title: german ? 'Abhängigkeitsmatrix' : 'Dependency Matrix',
    description: german
      ? 'Macht bei dichter Kopplung bidirektionale Abhängigkeiten, Schichtverstöße oberhalb der Diagonalen und Zykluscluster kompakt lesbar.'
      : 'Makes dense bidirectional coupling, layer violations above the diagonal, and cycle clusters legible where node-link graphs saturate.',
    project: 'Apache Commons Collections · Java',
    alt: german
      ? 'Svelo Baum-Matrix mit Paketabhängigkeiten und Zyklusgruppen für Apache Commons Collections'
      : 'Svelo tree matrix showing package dependency counts and cycle groups for Apache Commons Collections'
  },
  'eshop-docs': {
    file: 'marketing/eshop-docs.png',
    title: german ? 'arc42-Kapitel direkt aus dem Modell' : 'arc42 chapters generated from the model',
    description: german
      ? 'Aktualisiert Kontext- und Bausteinsichten aus der Codebasis, behält handgeschriebene Architekturtexte bei und exportiert nach Markdown, AsciiDoc, Word (.docx) und Structurizr DSL.'
      : 'Refreshes context and building-block views from source while preserving hand-written prose; exports Markdown, AsciiDoc, Word (.docx), and Structurizr DSL.',
    project: 'Microsoft eShop · arc42 Ch. 3',
    alt: german
      ? 'Microsoft eShop Kontextabgrenzung in der Svelo arc42-Ansicht'
      : 'Microsoft eShop system context diagram in the Svelo desktop app arc42 view'
  },
  'es-filter-stop': {
    file: 'marketing/es-filter-stop.png',
    lightStage: true,
    title: german ? 'Elasticsearch- & OpenSearch-Lineage als UML-Diagramm' : 'Elasticsearch & OpenSearch static lineage diagram',
    description: german
      ? 'Zeigt Indizes, Felder, Analyzer-Ketten, Tokenizer, Filter sowie lesende und schreibende Services statisch aus Terraform, JSON/YAML, Spring Data, Python-DSL und Client-Code.'
      : 'Maps indices, fields, analyzer chains, tokenizers, filters, and reading/writing services statically from Terraform, JSON/YAML, Spring Data, Python DSL, and client code.',
    project: 'elastic/examples · Database view',
    alt: german
      ? 'Elasticsearch Index-Diagramm in Svelo: Index als UML-Box neben zwei Analyzern und dem gemeinsamen Stoppwort-Filter english_stop_questions'
      : 'Elasticsearch index diagram in Svelo showing an index box, two analyzers and the shared english_stop_questions stopword filter'
  }
};

const esViews = {
  filter: {
    file: 'marketing/es-filter-stop.png',
    caption: german
      ? '<strong>Stoppwort-Filter &amp; „Used by“:</strong> Ein Klick auf <code>english_stop_questions</code> zeigt sofort beide abhängigen Analyzer (<code>english_bigrams</code>, <code>english_questions</code>) und die betroffenen Felder.'
      : '<strong>Stopword filter &amp; Used by:</strong> Selecting <code>english_stop_questions</code> immediately shows both analyzers (<code>english_bigrams</code>, <code>english_questions</code>) and every affected field.',
    alt: german
      ? 'Elasticsearch Index-Diagramm: Index-Box mit zwei Analyzern und dem gemeinsamen Stoppwort-Filter english_stop_questions'
      : 'Elasticsearch index diagram showing an index, two analyzers and the shared english_stop_questions stopword filter'
  },
  tokenizer: {
    file: 'marketing/es-tokenizer-pattern.png',
    caption: german
      ? '<strong>Analyzer-Kette &amp; Pattern-Tokenizer:</strong> Vom <code>url</code>-Analyzer direkt bis zum <code>non_word_pattern_tokenizer</code> samt Regex-Pattern und Flags.'
      : '<strong>Analyzer chain &amp; pattern tokenizer:</strong> Follow the <code>url</code> analyzer straight to <code>non_word_pattern_tokenizer</code> with its exact regex pattern and flags.',
    alt: german
      ? 'Der Elasticsearch-Analyzer url mit seinem Pattern-Tokenizer non_word_pattern_tokenizer und dessen Parametern'
      : 'The Elasticsearch url analyzer linked to its non_word_pattern_tokenizer and parameters'
  },
  focus: {
    file: 'marketing/es-field-focus.png',
    caption: german
      ? '<strong>Feld-Fokus:</strong> Ein Klick auf das Feld <code>expansions</code> blendet alles andere ab und zeigt rechts die komplette Index- und Such-Kette Schritt für Schritt.'
      : '<strong>Field focus:</strong> Clicking the <code>expansions</code> field dims unrelated nodes and lists the complete index-time and search-time analyzer chains step by step.',
    alt: german
      ? 'Feld-Fokus auf expansions in Svelo: nur die zugehörige Analyse-Kette bleibt hervorgehoben, rechts stehen Index- und Such-Kette'
      : 'Field focus on expansions in Svelo highlighting only its analyzer chain with index and search chains on the right'
  }
};

const simViews = {
  before: {
    file: 'marketing/commons-before.png',
    caption: german
      ? '<strong>Ausgangszustand:</strong> Apache Commons Collections enthält 3 Paket-Zyklusgruppen — markiert direkt im Baumgraphen.'
      : '<strong>Before simulation:</strong> Apache Commons Collections contains 3 package cycle groups highlighted in the tree graph.',
    alt: german
      ? 'Vor der Simulation: Apache Commons Collections hat drei Zyklusgruppen.'
      : 'Before simulation: Apache Commons Collections has three cycle groups.'
  },
  after: {
    file: 'marketing/commons-after.png',
    caption: german
      ? '<strong>Nach 1 virtuellem Schnitt:</strong> Zyklusgruppen sinken 3 → 2 (Kopplung 24.68 → 24.67), ohne eine einzige Quelldatei zu ändern.'
      : '<strong>After 1 virtual cut:</strong> Cycle groups drop 3 → 2 (coupling 24.68 → 24.67) without touching a single source file.',
    alt: german
      ? 'Nach virtuellem Schnitt in Apache Commons Collections: Zwei Zyklusgruppen bleiben, ACD sinkt von 24.68 auf 24.67, Quelldateien bleiben unverändert.'
      : 'After the applied virtual cut in Apache Commons Collections: two cycle groups remain, ACD drops from 24.68 to 24.67, source files are unchanged.'
  }
};

// Hero interactive preview switch (Plan Gate / World View / Service Map)
for (const stage of document.querySelectorAll('[data-hero-stage]')) {
  for (const button of stage.querySelectorAll('[data-hero-view]')) {
    button.addEventListener('click', () => {
      const view = heroViews[button.dataset.heroView];
      if (!view) return;
      for (const other of stage.querySelectorAll('[data-hero-view]')) {
        other.setAttribute('aria-pressed', String(other === button));
      }
      const label = stage.querySelector('[data-hero-label]');
      const caption = stage.querySelector('[data-hero-caption]');
      if (label) label.textContent = view.label;
      if (caption) caption.innerHTML = view.caption;
      for (const panel of stage.querySelectorAll('[data-hero-panel]')) {
        panel.hidden = panel.dataset.heroPanel !== view.panel;
      }
      if (view.panel === 'image') {
        const href = new URL(view.file, assetBase).href;
        const img = stage.querySelector('[data-hero-image]');
        const link = stage.querySelector('[data-hero-link]');
        const pills = stage.querySelector('[data-hero-pills]');
        if (img) { img.src = href; img.alt = view.alt; }
        if (link) link.href = href;
        if (pills && view.pills) {
          pills.innerHTML = view.pills.map(p => `<span>${p}</span>`).join('');
        }
      }
    });
  }
}

// 3-tab workflow switcher (Agents / CI / Desktop)
for (const shell of document.querySelectorAll('[data-workflow-tabs]')) {
  const tabs = [...shell.querySelectorAll('[data-wf-tab]')];
  const panels = [...shell.querySelectorAll('[data-wf-panel]')];
  for (const tab of tabs) {
    tab.addEventListener('click', () => {
      const target = tab.dataset.wfTab;
      for (const t of tabs) t.setAttribute('aria-selected', String(t === tab));
      for (const p of panels) p.hidden = p.dataset.wfPanel !== target;
    });
  }
}

// Product tour gallery (supports controls inside [data-gallery] or in sibling [data-gallery-nav])
for (const block of document.querySelectorAll('[data-gallery]')) {
  const scope = block.closest('.wf-panel') || block;
  for (const button of scope.querySelectorAll('[data-view]')) {
    button.addEventListener('click', () => {
      const view = views[button.dataset.view];
      const part = name => block.querySelector(`[data-gallery-${name}]`);
      if (!view) return;
      for (const other of scope.querySelectorAll('[data-view]')) {
        other.setAttribute('aria-pressed', String(other === button));
      }
      const href = new URL(view.file, assetBase).href;
      part('image').src = href;
      part('image').alt = view.alt;
      part('link').href = href;
      part('link').classList.toggle('light-stage', Boolean(view.lightStage));
      part('title').textContent = view.title;
      part('description').textContent = view.description;
      part('project').textContent = view.project;
    });
  }
}

// Interactive Elasticsearch 3-view showcase
for (const stage of document.querySelectorAll('[data-es-stage]')) {
  for (const button of stage.querySelectorAll('[data-es-view]')) {
    button.addEventListener('click', () => {
      const view = esViews[button.dataset.esView];
      if (!view) return;
      for (const other of stage.querySelectorAll('[data-es-view]')) {
        other.setAttribute('aria-pressed', String(other === button));
      }
      const href = new URL(view.file, assetBase).href;
      const img = stage.querySelector('[data-es-image]');
      const link = stage.querySelector('[data-es-link]');
      const caption = stage.querySelector('[data-es-caption]');
      if (img) { img.src = href; img.alt = view.alt; }
      if (link) link.href = href;
      if (caption) caption.innerHTML = view.caption;
    });
  }
}

// Interactive refactoring simulation Before / After toggle
for (const stage of document.querySelectorAll('[data-sim-stage]')) {
  for (const button of stage.querySelectorAll('[data-sim-view]')) {
    button.addEventListener('click', () => {
      const view = simViews[button.dataset.simView];
      if (!view) return;
      for (const other of stage.querySelectorAll('[data-sim-view]')) {
        other.setAttribute('aria-pressed', String(other === button));
      }
      const href = new URL(view.file, assetBase).href;
      const img = stage.querySelector('[data-sim-image]');
      const link = stage.querySelector('[data-sim-link]');
      const caption = stage.querySelector('[data-sim-caption]');
      if (img) { img.src = href; img.alt = view.alt; }
      if (link) link.href = href;
      if (caption) caption.innerHTML = view.caption;
    });
  }
}

// Quickstart OS switch: shows one command set, preselected from the visitor's OS.
for (const group of document.querySelectorAll('.os-tabs')) {
  const box = group.closest('.terminal');
  const buttons = [...group.querySelectorAll('button')];
  const show = os => {
    for (const b of buttons) b.setAttribute('aria-pressed', String(b.dataset.os === os));
    for (const pre of box.querySelectorAll('pre[data-os]')) pre.hidden = pre.dataset.os !== os;
  };
  for (const b of buttons) b.addEventListener('click', () => show(b.dataset.os));
  if (/Windows/.test(navigator.userAgent)) show('windows');
}

// Copy buttons for .code, .hero-install, and .terminal blocks
let statusTimeout;
for (const button of document.querySelectorAll('.copy')) {
  button.addEventListener('click', async () => {
    const container = button.closest('.code, .terminal');
    if (!container) return;
    const code = container.querySelector('pre:not([hidden]) code');
    if (!code) return;
    const text = code.innerText.trim();
    let status = document.getElementById('copy-status');
    if (!status) {
      status = document.createElement('div');
      status.id = 'copy-status';
      status.setAttribute('role', 'status');
      status.setAttribute('aria-live', 'polite');
      document.body.append(status);
    }
    const originalLabel = button.textContent;
    try {
      await navigator.clipboard.writeText(text);
      status.textContent = german ? 'Befehl kopiert.' : 'Command copied.';
      button.textContent = german ? 'Kopiert ✓' : 'Copied ✓';
      setTimeout(() => { button.textContent = originalLabel; }, 1800);
    } catch {
      const range = document.createRange();
      range.selectNodeContents(code);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      status.textContent = german
        ? 'Befehl markiert. Mit Strg+C oder ⌘C kopieren.'
        : 'Command selected. Press Ctrl+C or ⌘C to copy.';
    }
    clearTimeout(statusTimeout);
    statusTimeout = setTimeout(() => { status.textContent = ''; }, 3500);
  });
}

// 12-language gallery interactive filter (gracefully degrades to anchor links without JS)
for (const bar of document.querySelectorAll('[data-lang-filter-bar]')) {
  const pills = [...bar.querySelectorAll('[data-lang-filter]')];
  const cards = [...document.querySelectorAll('.language-example[id]')];
  const status = bar.querySelector('[data-lang-filter-status]');
  const apply = (selected, updateHash) => {
    let visible = 0;
    for (const pill of pills) {
      const active = pill.dataset.langFilter === selected;
      pill.classList.toggle('is-active', active);
      pill.setAttribute('aria-pressed', String(active));
    }
    for (const card of cards) {
      const show = selected === 'all' || card.id === selected;
      card.hidden = !show;
      if (show) visible += 1;
    }
    if (status) {
      status.textContent = selected === 'all'
        ? (german ? `${cards.length} / ${cards.length} Sprachen` : `${cards.length} / ${cards.length} languages`)
        : (german ? `${visible} ausgewählt` : `${visible} selected`);
    }
    if (updateHash && selected !== 'all') {
      history.replaceState(null, '', `#${selected}`);
    } else if (updateHash && selected === 'all' && location.hash) {
      history.replaceState(null, '', location.pathname + location.search);
    }
  };
  for (const pill of pills) {
    pill.addEventListener('click', event => {
      event.preventDefault();
      apply(pill.dataset.langFilter, true);
      if (pill.dataset.langFilter !== 'all') {
        const gallery = document.getElementById('gallery-cards');
        if (gallery) gallery.scrollIntoView({ behavior: 'smooth', block: 'start' });
      }
    });
  }
  const initialHash = location.hash.slice(1);
  if (initialHash && cards.some(card => card.id === initialHash)) {
    apply(initialHash, false);
  }
}

// On narrow screens tables stack into one block per row; each cell names its column.
for (const table of document.querySelectorAll('.table-wrap table')) {
  const heads = [...table.querySelectorAll('thead th')].map(th => th.textContent.trim());
  for (const row of table.querySelectorAll('tbody tr')) {
    [...row.children].forEach((cell, i) => {
      if (i && heads[i]) cell.dataset.label = heads[i];
    });
  }
  table.classList.add('stackable');
}
