// Unit tests of the deployment YAML reader (ticket 04): the flow-bracket count limit.
use super::service_deployments::yaml;
use svelo_core::ServiceTopology;

const LIMIT: usize = 10_000;
const REPEATS: usize = 400;
const MESSAGE: &str = "YAML deployment input could not be read within the safe file limits.";

fn run(text: &str) -> (usize, ServiceTopology) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("k.yaml"), text).unwrap();
    let mut report = ServiceTopology::default();
    (yaml(dir.path(), "k.yaml", &mut report).len(), report)
}

/// `n` flow brackets in a file that still parses fast.
fn brackets(n: usize) -> String {
    format!("a: [{}]\n", "[],".repeat(n - 1))
}

/// Nested brackets: the form libyaml reads in quadratic time.
fn nested(n: usize) -> String {
    format!("a: {}1{}\n", "[".repeat(n), "]".repeat(n))
}

#[test]
fn a_file_over_the_bracket_limit_is_not_read_and_named() {
    let (documents, report) = run(&brackets(LIMIT + 2));
    assert_eq!(documents, 0);
    assert_eq!(report.diagnostics.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(report.diagnostics[0].file, "k.yaml");
    assert_eq!(report.diagnostics[0].message, MESSAGE);
}

#[test]
fn a_file_just_under_the_limit_is_read() {
    let (documents, report) = run(&brackets(LIMIT));
    assert_eq!(documents, 1);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

#[test]
fn a_normal_file_with_many_empty_mappings_is_read_as_before() {
    let mut text = String::from("services:\n");
    for i in 0..3_000 {
        text.push_str(&format!(
            "  s{i}:\n    image: x{i}\n    environment: {{}}\n    labels: {{a: b}}\n    command: [\"a\", \"b\"]\n"
        ));
    }
    let (documents, report) = run(&text);
    assert_eq!(documents, 1);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
}

/// Below the limit libyaml is quadratic by itself (12x for 4x at 5 000 brackets), so the ratio is
/// measured above it: the count is linear and nothing is parsed.
#[test]
fn growth_above_the_limit_is_linear() {
    let (small, large) = (nested(LIMIT * 2), nested(LIMIT * 8));
    assert_eq!(run(&large).0, 0);
    let (small_s, large_s) = svelo_test_support::test_clock::fastest_pair(
        3,
        || {
            for _ in 0..REPEATS {
                run(&small);
            }
        },
        || {
            for _ in 0..REPEATS {
                run(&large);
            }
        },
    );
    let ratio = large_s / small_s.max(1e-9);
    eprintln!("RATIO deployments {ratio:.2} small {small_s:.4}s");
    assert!(small_s >= 0.02, "small run too short: {small_s}");
    assert!(ratio < 8.0, "ratio {ratio}");
}

/// Exactly the limit is still read; the CPU time is the worst case per accepted file.
#[test]
fn exactly_the_limit_of_nested_brackets_is_read() {
    let text = nested(LIMIT);
    // serde_yaml_ng refuses 10 000 levels as malformed: the file reached the parser.
    let (_, report) = run(&text);
    assert!(report.diagnostics.iter().all(|d| d.message != MESSAGE));
    let seconds = svelo_test_support::test_clock::fastest(3, || {
        run(&text);
    });
    eprintln!("WORST-ACCEPTED {seconds:.3}s CPU");
}

#[test]
fn curly_braces_count_like_square_brackets() {
    let braces = |n: usize| {
        format!(
            "a: {{{}}}\n",
            (1..n).map(|i| format!("x{i}: {{}},")).collect::<String>()
        )
    };
    let (documents, report) = run(&braces(LIMIT));
    assert_eq!(documents, 1);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let (documents, report) = run(&braces(LIMIT + 1));
    assert_eq!(documents, 0);
    assert_eq!(report.diagnostics.len(), 1, "{:?}", report.diagnostics);
    assert_eq!(report.diagnostics[0].message, MESSAGE);
}
