//! `application.yml` over the flow limit is a gap in the Micronaut and Quarkus readers (ticket 20).

use svelo_flow_jvm::{ui_flow_micronaut, ui_flow_quarkus};
use svelo_test_support::test_clock;

const MICRONAUT_POM: &str = "<dependency>micronaut-security</dependency>";
const MICRONAUT: &str = "package a;\nimport io.micronaut.http.annotation.Controller;\n\
    @Controller(\"/m\") public class M { }\n";
const QUARKUS: &str = "package a;\nimport jakarta.ws.rs.GET;\nimport jakarta.ws.rs.Path;\n\
    @Path(\"/q\") public class Q { @GET public String get() { return \"\"; } }\n";
const QUARKUS_POM: &str = "<project><dependencies><dependency><artifactId>quarkus-rest</artifactId></dependency></dependencies></project>";

type Extract = fn(&std::path::Path) -> svelo_core::UiFlow;

fn site(pom: &str, deep: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("pom.xml"), pom).unwrap();
    let java = if pom == MICRONAUT_POM {
        MICRONAUT
    } else {
        QUARKUS
    };
    std::fs::write(dir.path().join("A.java"), java).unwrap();
    let res = dir.path().join("src/main/resources");
    std::fs::create_dir_all(&res).unwrap();
    let text = format!("x: {}{}\n", "[".repeat(deep), "]".repeat(deep));
    std::fs::write(res.join("application.yml"), text).unwrap();
    // Linear padding keeps the run above the clock's noise once the deep file is skipped.
    let pad = format!("x: 1\n{}", "# x\n".repeat(200_000));
    for i in 0..4 {
        std::fs::write(res.join(format!("application-pad{i}.yml")), &pad).unwrap();
    }
    dir
}

fn is_a_gap(pom: &str, extract: Extract) {
    let flow = extract(site(pom, 10_001).path());
    assert!(
        !flow.complete
            && flow
                .diagnostics
                .iter()
                .any(|d| d.file.ends_with("application.yml")),
        "{:?}",
        flow.diagnostics
    );
}

fn grows_linearly(pom: &str, extract: Extract) {
    let (s_dir, l_dir) = (site(pom, 20_000), site(pom, 80_000));
    let (small, big) = test_clock::fastest_pair(
        3,
        || {
            extract(s_dir.path());
        },
        || {
            extract(l_dir.path());
        },
    );
    assert!(small >= 0.02, "small run too short: {small}");
    assert!(big / small < 8.0, "{small} -> {big}");
}

#[test]
fn micronaut_yaml_over_the_flow_limit_costs_no_more_cpu_when_it_grows() {
    grows_linearly(MICRONAUT_POM, ui_flow_micronaut::extract);
}

#[test]
fn quarkus_yaml_over_the_flow_limit_costs_no_more_cpu_when_it_grows() {
    grows_linearly(QUARKUS_POM, ui_flow_quarkus::extract);
}

#[test]
fn micronaut_yaml_over_the_flow_limit_is_a_gap() {
    is_a_gap(MICRONAUT_POM, ui_flow_micronaut::extract);
}

#[test]
fn quarkus_yaml_over_the_flow_limit_is_a_gap() {
    is_a_gap(QUARKUS_POM, ui_flow_quarkus::extract);
}
