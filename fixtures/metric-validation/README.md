# Stage 1 Public Textbook & Specification Metric Validation Suite (`fixtures/metric-validation/`)

Canonical, self-contained fixtures with explicit literature and specification references for
verifying Svelo's architectural and code metrics offline (R6).

Each fixture directory is copied into an isolated `tempfile::TempDir` by
`crates/svelo-engine/tests/metric_validation.rs` before analysis so the repository checkout
is never mutated.

## 1. SonarSource Cognitive Complexity Whitepaper (Appendix B & C)

- **Source**: G. Ann Campbell, *Cognitive Complexity — A new way of measuring understandability*
  (SonarSource, v1.7, 2021), Appendix B/C.
- **Fixtures**:
  - `cognitive/rust/src/lib.rs` (`syn`-AST scanner; always runs offline)
  - `cognitive/java/CognitiveRef.java` (JDK `javac` TreeScanner; runs when `javac` is on `PATH`)
  - `cognitive/ts/cognitive_ref.ts` (TypeScript Compiler API scanner; runs when `node` + trusted local `typescript` are available)
  - `cognitive/python/cognitive_ref.py` (Python `ast` scanner; runs when `python3` is on `PATH`)
- **Reference functions and expected scores**:
  - `sum_of_primes` / `sumOfPrimes`:
    - Rust, Java, TypeScript: outer `for` (`+1`, nesting 0) + inner `for` (`+2`, nesting 1) +
      `if` (`+3`, nesting 2) + labeled `continue` (`+1`) = **7**.
    - Python: outer `for` (`+1`) + inner `for` (`+2`) + `if` (`+3`) + unlabeled `break` (`+0`,
      Python has no labeled `continue`) + `for..else` (`+0`) = **6**.
  - `flat_match` / `flatSwitch` vs. `nested_if` / `nestedIf`:
    - Flat `match`/`switch` (`+1` regardless of arm/case count) = **1**.
    - Three-level nested `if` with inner `else` (`+1` + `+2` + `+3` + `+1`) = **7** (`1 < 7`).
  - `same_boolean_chain` / `sameBooleanChain` (`a && b && c && d` / `a and b and c and d`) = **1**.
  - `mixed_boolean_chain` / `mixedBooleanChain` (`a && b || c && d` / `a and b or c and d`) = **3**.
  - `early_return` / `earlyReturn` (`if` `+1`, `return` `+0`) = **1**.
  - `direct_recursion` / `directRecursion`:
    - **Documented semantic boundary (characterized gap)**: SonarSource's whitepaper adds `+1`
      for direct recursion (expected `2`), whereas Svelo's current AST cognitive scanners add
      **`+0`** for direct recursion (expected **1**: `if` `+1` + direct recursion `+0`).

## 2. Lakos (1996) Dependency Metrics & MacCormack (2006) System Propagation Cost

- **Sources**:
  - John Lakos, *Large-Scale C++ Software Design* (Addison-Wesley, 1996), Chapter 4 (`CCD`, `ACD`, `NCCD`).
  - Alan MacCormack, John Rusnak, Carliss Y. Baldwin, *Exploring the Structure of Complex Software Designs:
    An Empirical Study of Open Source and Proprietary Code*, Management Science 52(7), 2006 (`PC = CCD / N²`).
- **Fixtures & expected values**:
  - `lakos-chain/` (`a.ts -> b.ts -> c.ts -> d.ts`, `N = 4`, `E = 3`):
    - `CCD = 4 + 3 + 2 + 1 = 10`
    - `ACD = 10 / 4 = 2.5`
    - `NCCD = 10 / (5 * log2(5) - 4)`
    - `SystemPropagationCost.pc = 10 / 16 = 0.625`
    - `tangledness = 0.0`
  - `lakos-tree/` (balanced binary tree `root -> {l, r}`, `l -> {ll, lr}`, `r -> {rl, rr}`, `N = 7`, `E = 6`):
    - `CCD = 7 + 3 + 3 + 1 + 1 + 1 + 1 = 17`
    - `ACD = 17 / 7`
    - `NCCD = 1.0`
    - `SystemPropagationCost.pc = 17 / 49`
  - Canonical analytical bounds verified in `metric_validation.rs`:
    - Full cycle `N = 4`: `CCD = 16`, `PC = 1.0`, `tangledness = 1.0`.
    - Isolated `N = 4`: `CCD = 4`, `PC = 0.25`, `tangledness = 0.0`.

## 3. Mo, Cai, Kazman (ICSE 2016) Decoupling Level, MacCormack Core-Periphery, Arcan Hub-Like Dependencies & Wen/Tzerpos MoJoFM

- **Sources**:
  - Ran Mo, Yuanfang Cai, Rick Kazman, Lu Xiao, Qiong Feng, *Decoupling Level: A New Metric for Architectural
    Maintenance Complexity*, ICSE 2016 (`DL` over Design Rule Hierarchy).
  - Alan MacCormack, Carliss Y. Baldwin, John Rusnak, *The Architecture of Complex Systems: Do Core-Periphery
    Structures Dominate?*, HBS Working Paper / Research Policy (`Core`, `Shared`, `Control`, `Periphery`, `Isolated`).
  - Francesca Arcelli Fontana, Ilaria Pigazzini, Riccardo Roveda, Marco Zanoni, *Automatic Detection of Instability
    Architectural Smells*, ICSME 2016 — Arcan (`HubLikeDependency`).
  - Zhihua Wen, Vassilios Tzerpos, *An Effectiveness Measure for Software Clustering Algorithms*, IWPC 2004 (`MoJoFM`).
- **Fixtures & expected values**:
  - `design-rule-star/` (`leaf1..leaf4 -> dr`, `N = 5`, `E = 4`):
    - `DL = 4/5 + 1/25 = 0.84`, `design_rule_nodes = 1`, `independent_modules = 4`, `layers = 2`, `total_nodes = 5`.
    - `CorePeriphery`: `core = 0`, `shared = 1` (`dr.ts`), `control = 0`, `periphery = 4` (`leaf1..leaf4`), `isolated = 0`.
    - `hub_like_dependencies = []` (pure sink `dr.ts` must not be flagged).
  - `hub-and-cycle/` (`core_a <-> core_b`, `in1..in3 -> hub -> out1..out3`, `N = 9`):
    - Cyclic core `{core_a.ts, core_b.ts}` lands in `core_periphery.core >= 2`.
    - `hub.ts` (`fan_in = 3`, `fan_out = 3`, `balance_ratio = 1.0`) is detected as `HubLikeDependency`.
    - Pure sources (`in1..in3`) and pure sinks (`out1..out3`) are never reported as hub-like.
  - `ModularityAlignment` & `MoJoFM` (verified on `design-rule-star` and canonical two-component graphs):
    - Identical partition (`A == B`): `mojofm = 100.0`, `|modularity_gap| < 1e-9`.
    - Single-move shifted partition (`{{0,1,2},{3}}` vs. `{{0,1},{2,3}}`): `mojofm = 50.0`, `modularity_gap > 0.0`.

## 4. Robert C. Martin Package Metrics (`Ca`, `Ce`, `I`, `A`, `D'`, Zones, SDP)

- **Source**: Robert C. Martin, *Agile Software Development, Principles, Patterns, and Practices* (2002) &
  *Clean Architecture* (2017), Chapter 14 (Component Coupling: `I = Ce / (Ca + Ce)`, `A = Na / Nc`, `D' = |A + I - 1|`,
  Stable Dependencies Principle).
- **Fixture**: `martin-zones/` (`pain/Concrete.java`, `useless/AbstractOnly.java`, `client/App.java`):
  - `pain` (`Concrete`, `A = 0.0`, `I = 0.0`, `Ca = 2`, `Ce = 0`) -> **Zone of Pain** (`D' = 1.0`, `A + I = 0.0`).
  - `useless` (`AbstractOnly` interface importing `pain.Concrete`, `A = 1.0`, `I = 1.0`, `Ca = 0`, `Ce = 1`) -> **Zone of Uselessness** (`D' = 1.0`, `A + I = 2.0`).
  - `client` (`App` concrete class importing `pain.Concrete`, `A = 0.0`, `I = 1.0`, `Ca = 0`, `Ce = 1`) -> **Main Sequence** (`D' = 0.0`, `A + I = 1.0`).
  - Expected `ZoneStats`: `zone_of_pain = 1`, `zone_of_uselessness = 1`, `main_sequence = 1`, `unmeasured = 0` (plus offline SDP reference `I(stable) = 0.25 < I(unstable) = 0.75`).

## 5. Chidamber & Kemerer (1994) & Hitz & Montazeri (1995) Class Metrics (`CBO`, `RFC`, `DIT`, `NOC`, `WMC`, `LCOM4`)

- **Sources**:
  - Shyam R. Chidamber, Chris F. Kemerer, *A Metrics Suite for Object Oriented Design*, IEEE TSE 20(6), 1994
    (`WMC`, `DIT`, `NOC`, `CBO`, `RFC`).
  - Martin Hitz, Behzad Montazeri, *Measuring Coupling and Cohesion in Object-Oriented Systems*, ISAA 1995 (`LCOM4`).
- **Fixture**: `ck-lcom4/MetricsSample.java`:
  - Inheritance chain `java.lang.Object <- Base <- Mid <- Leaf`:
    - `Base`: `DIT = 1`, `NOC = 1`
    - `Mid`: `DIT = 2`, `NOC = 1`
    - `Leaf`: `DIT = 3`, `NOC = 0`, `CBO = 2` (`DepA`, `DepB`), `RFC = 4` (2 own methods + 2 distinct external calls), `WMC = 3` (`cyclomatic(m1)=2 + cyclomatic(m2)=1`).
  - Cohesion classes:
    - `CohesiveOne`: 2 methods sharing field `x` -> `LCOM4 = 1`.
    - `SplitTwo`: 2 methods touching disjoint fields `x`, `y` -> `LCOM4 = 2`.
    - `SplitThree`: 3 methods touching disjoint fields `x`, `y`, `z` -> `LCOM4 = 3`.
