#!/usr/bin/env bash
# Capture the gallery screenshots from the Svelo desktop app.
# Needs: an app built with `cargo build --release -p svelo-desktop --features snapshot`
# (without the feature a real window opens), and the pinned checkouts from
# examples/ (Commons Collections and Kafka with their example configuration copied in).
# Run from the repository root: site/media/capture-app.sh [path/to/svelo-desktop]
set -euo pipefail
app=${1:-target/release/svelo-desktop}
out=site/assets
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

shot() { # shot <name> <project> [VAR=value ...]
  local name=$1 project=$2; shift 2
  mkdir -p "$tmp/cfg-$name"
  env SVELO_DESKTOP_CONFIG_DIR="$tmp/cfg-$name" SVELO_DESKTOP_LANG=en \
    SVELO_DESKTOP_THEME=cockpit-light SVELO_DESKTOP_SNAPSHOT_MS=4000 \
    SVELO_DESKTOP_SNAPSHOT="$out/$name.png" "$@" \
    "$app" "$project" >/dev/null 2>&1
  echo "captured $name"
}

shot_dark() { # shot_dark <name> <project> [VAR=value ...]
  local name=$1 project=$2; shift 2
  shot "$name" "$project" SVELO_DESKTOP_THEME=cockpit-dark SVELO_DESKTOP_SIZE=1480x920 "$@"
}

cc=examples/checkouts/commons-collections
# Flagship Cockpit Dark showcase captures (homepage hero, visual proof, desktop tour).
shot_dark hero-world-dark . SVELO_DESKTOP_TAB=start SVELO_DESKTOP_START_MODE=architecture
shot_dark hero-eshop-dark examples/checkouts/eshop SVELO_DESKTOP_TAB=start \
  SVELO_DESKTOP_START_MODE=services SVELO_DESKTOP_ISLAND_FILTER=1::3: SVELO_DESKTOP_ISLAND_FLAGS=cycles
shot_dark kafka-world-dark examples/checkouts/kafka SVELO_DESKTOP_TAB=start \
  SVELO_DESKTOP_WORLD=org/apache/kafka
shot_dark matrix-dark "$cc" SVELO_DESKTOP_TAB=dsm
shot_dark cockpit-goals-dark . SVELO_DESKTOP_TAB=architecture SVELO_DESKTOP_ARC_GOALS=1
shot_dark cockpit-testability-dark . SVELO_DESKTOP_TAB=quality SVELO_DESKTOP_QUALITY=testability
shot_dark cockpit-class-metrics-dark "$cc" \
  SVELO_DESKTOP_VIEW_TABS=file:org/apache/commons/collections4/map/AbstractHashedMap.java

# Home hero light variants: smaller window so UI stays readable at hero width.
shot hero-world "$cc" SVELO_DESKTOP_TAB=start SVELO_DESKTOP_START_MODE=architecture SVELO_DESKTOP_SIZE=1240x720
shot hero-eshop examples/checkouts/eshop SVELO_DESKTOP_TAB=start SVELO_DESKTOP_SIZE=1240x720 \
  SVELO_DESKTOP_START_MODE=services SVELO_DESKTOP_ISLAND_FILTER=1::3: SVELO_DESKTOP_ISLAND_FLAGS=cycles
shot world "$cc" SVELO_DESKTOP_TAB=start SVELO_DESKTOP_START_MODE=architecture
# KPI index: 0 complexity, 1 CBO, 5 WMC, 6 LCOM4 (selecting one switches to the Explore lens).
shot world-complexity "$cc" SVELO_DESKTOP_TAB=start SVELO_DESKTOP_KPI=0
shot world-cbo "$cc" SVELO_DESKTOP_TAB=start SVELO_DESKTOP_KPI=1
shot world-wmc "$cc" SVELO_DESKTOP_TAB=start SVELO_DESKTOP_KPI=5
shot world-lcom4 "$cc" SVELO_DESKTOP_TAB=start SVELO_DESKTOP_KPI=6
shot world-package "$cc" SVELO_DESKTOP_TAB=start SVELO_DESKTOP_KPI=0 \
  SVELO_DESKTOP_WORLD=org/apache/commons/collections4/map
shot graph "$cc" SVELO_DESKTOP_TAB=graph SVELO_DESKTOP_OPEN=org/apache/commons/collections4
shot matrix "$cc" SVELO_DESKTOP_TAB=dsm
shot calls "$cc" SVELO_DESKTOP_TAB=calls
shot quality "$cc" SVELO_DESKTOP_TAB=quality
# arc42 chapters: 5 building block view, 3 context and scope.
shot arc42 "$cc" SVELO_DESKTOP_TAB=architecture SVELO_DESKTOP_CHAPTER=5
shot arc42-context examples/checkouts/eshop SVELO_DESKTOP_TAB=architecture SVELO_DESKTOP_CHAPTER=3

# Island filter: deployment 1 (the Aspire app host), connection kind 3 (inferred event flow).
shot eshop-world examples/checkouts/eshop SVELO_DESKTOP_TAB=start \
  SVELO_DESKTOP_START_MODE=services SVELO_DESKTOP_ISLAND_FILTER=1::3: SVELO_DESKTOP_ISLAND_FLAGS=cycles
# Services relation index: 0 API configuration, 3 gRPC client, 4 event flow, 5 configuration reference.
shot eshop-services examples/checkouts/eshop SVELO_DESKTOP_TAB=services \
  SVELO_DESKTOP_SVC_KIND=4 SVELO_DESKTOP_SVC_SERVICE=catalog-api
shot services examples/service-shop SVELO_DESKTOP_TAB=services \
  SVELO_DESKTOP_SVC_KIND=0 SVELO_DESKTOP_SVC_SERVICE=pricing
shot otel-grpc examples/checkouts/opentelemetry-demo SVELO_DESKTOP_TAB=services \
  SVELO_DESKTOP_SVC_KIND=3 SVELO_DESKTOP_SVC_SERVICE=checkout
shot otel-cycle examples/checkouts/opentelemetry-demo SVELO_DESKTOP_TAB=services \
  SVELO_DESKTOP_SVC_KIND=5 SVELO_DESKTOP_SVC_SERVICE=otel-collector
shot kafka-world examples/checkouts/kafka SVELO_DESKTOP_TAB=start SVELO_DESKTOP_WORLD=org/apache/kafka
shot grafana-matrix examples/checkouts/grafana SVELO_DESKTOP_TAB=dsm
shot bitwarden-access examples/checkouts/bitwarden-server SVELO_DESKTOP_TAB=access
# security needs a scan first (Trivy): svelo security -- examples/checkouts/jellyfin
shot security examples/checkouts/jellyfin SVELO_DESKTOP_TAB=security
shot screens examples/checkouts/jhipster-sample-app SVELO_DESKTOP_TAB=screens
shot domain examples/checkouts/netbox-community-netbox SVELO_DESKTOP_TAB=domain
# Runtime case study: rebuild a project from the published OTLP recordings only
# (no application source). Tab name = directory name, hence shop-service-*.
for run in before after; do
  p="$tmp/shop-service-$run"
  mkdir -p "$p/.svelo/runtime/$run"
  cp "site/assets/marketing/performance/traces-$run.jsonl" "$p/.svelo/runtime/$run/traces-0001.jsonl"
  printf '[project]\nlanguages = ["java"]\n\n[runtime]\nn_plus_one_min_calls = 5\n' >"$p/.svelo/svelo.toml"
done
shot perf-nplusone-before "$tmp/shop-service-before" SVELO_DESKTOP_TAB=runtime \
  SVELO_DESKTOP_RUNTIME_PAGE=requests SVELO_DESKTOP_RUNTIME_REQUEST=3
shot perf-cpu-before "$tmp/shop-service-before" SVELO_DESKTOP_TAB=runtime \
  SVELO_DESKTOP_RUNTIME_PAGE=time SVELO_DESKTOP_RUNTIME_REQUEST=0
shot perf-nplusone-after "$tmp/shop-service-after" SVELO_DESKTOP_TAB=runtime \
  SVELO_DESKTOP_RUNTIME_PAGE=requests SVELO_DESKTOP_RUNTIME_REQUEST=3
