//! MyBatis mapper XML (ticket 19): statements, parameters, dynamic SQL, lookalikes.
use super::service_table_access_jvm_tests::run;
use svelo_test_support::test_clock;

const MANY: &str = include_str!("../../../fixtures/sql-followups/12/unread/many_attributes.xml");
const AT_CAP: &str =
    include_str!("../../../fixtures/sql-followups/12/lookalike/attributes_at_cap.xml");

fn mapper(body: &str) -> (Vec<String>, Vec<String>) {
    run(
        "M.xml",
        &format!("<mapper namespace=\"a\">\n{body}\n</mapper>\n"),
    )
}

#[test]
fn the_four_statement_elements_are_sql_with_parameters_and_cdata() {
    let src = "<select id=\"a\">SELECT * FROM a WHERE x = #{x,jdbcType=INTEGER}</select>\n<insert id=\"b\"><![CDATA[INSERT INTO b (x) VALUES (#{x}) -- 1 < 2]]></insert>\n<update id=\"c\">UPDATE c SET y = 1</update>\n<delete id=\"d\">DELETE FROM d WHERE x = #{x}</delete>\n<sql id=\"frag\">e.id, e.name</sql>";
    let (got, notes) = mapper(src);
    assert_eq!(got, ["a read @2", "b write @3", "c write @4", "d write @5"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn dynamic_tags_and_text_substitution_are_one_diagnostic_per_statement() {
    let src = "<select id=\"a\">SELECT * FROM a <where><if test=\"x\">x = #{x}</if></where></select>\n<select id=\"b\">SELECT * FROM ${t}</select>\n<update id=\"c\">UPDATE c <set><trim>x = 1</trim></set> WHERE id IN <foreach item=\"i\" collection=\"l\">#{i}</foreach></update>\n<select id=\"d\"><include refid=\"frag\"/></select>\n<select id=\"e\"><bind name=\"p\" value=\"x\"/>SELECT * FROM e</select>\n<select id=\"f\"><choose><when test=\"x\">SELECT * FROM f</when></choose></select>";
    let (got, notes) = mapper(src);
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 6, "{notes:?}");
    assert!(
        notes.iter().all(|n| n.contains("built at run time")),
        "{notes:?}"
    );
    assert!(
        notes[0].starts_with("line 2:") && notes[1].starts_with("line 3:"),
        "{notes:?}"
    );
}

#[test]
fn a_select_key_child_and_a_callable_statement_stay_quiet() {
    let src = "<insert id=\"a\"><selectKey keyProperty=\"id\" resultType=\"long\" order=\"BEFORE\">SELECT nextval('s')</selectKey>INSERT INTO a (id) VALUES (#{id})</insert>\n<select id=\"b\" statementType=\"CALLABLE\">{call p(#{x, mode=IN})}</select>";
    let (got, notes) = mapper(src);
    assert_eq!(got, ["a write @2"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn the_root_decides_not_the_file_name() {
    for text in [
        "<project><select>SELECT * FROM a</select></project>",
        "<beans><update>UPDATE a SET x = 1</update></beans>",
        "<configuration><select>SELECT * FROM a</select></configuration>",
        "<mappers><select>SELECT * FROM a</select></mappers>",
        "<!-- <mapper> --><project><select>SELECT * FROM a</select></project>",
    ] {
        let got = run("mapper.xml", text);
        assert!(got.0.is_empty() && got.1.is_empty(), "{text}: {got:?}");
    }
    let doctype = "<?xml version=\"1.0\"?>\n<!-- c -->\n<!DOCTYPE mapper [ <!ENTITY e \"x\"> ]>\n<mapper><select>SELECT * FROM a</select></mapper>";
    assert_eq!(run("pom.xml", doctype).0, ["a read @4"]);
}

#[test]
fn an_external_entity_is_not_resolved_and_a_broken_mapper_is_one_diagnostic() {
    let xxe = "<!DOCTYPE mapper [ <!ENTITY x SYSTEM \"file:///etc/passwd\"> ]>\n<mapper><select>SELECT * FROM a WHERE n = '&x;'</select></mapper>";
    let (got, notes) = run("M.xml", xxe);
    assert!(got.is_empty() && notes.len() == 1, "{got:?} {notes:?}");
    let (got, notes) = run("M.xml", "<mapper><select>SELECT * FROM a</mapper>");
    assert!(got.is_empty() && notes.len() == 1, "{got:?} {notes:?}");
}

#[test]
fn many_statements_give_a_bounded_number_of_diagnostics() {
    let body: String = (0..2000)
        .map(|i| format!("<select id=\"s{i}\">SELECT * FROM ${{t{i}}}</select>\n"))
        .collect();
    let (_, notes) = mapper(&body);
    assert!(notes.len() <= 25, "{}", notes.len());
    assert!(
        notes.last().unwrap().contains("Further SQL strings"),
        "{notes:?}"
    );
}

#[test]
fn reading_grows_linearly_with_the_number_of_statements() {
    let file = |n: usize| -> String {
        let body: String = (0..n)
            .map(|i| format!("  <select id=\"s{i}\">\n    SELECT a, b FROM t{} WHERE id = #{{id}}\n  </select>\n", i % 50))
            .collect();
        format!("<mapper namespace=\"a\">\n{body}</mapper>\n")
    };
    let (small, large) = (file(3000), file(12_000));
    let (s, l) = test_clock::fastest_pair(
        3,
        || {
            run("M.xml", &small);
        },
        || {
            run("M.xml", &large);
        },
    );
    let ratio = l / s;
    eprintln!("growth ratio {ratio}");
    assert!(ratio < 8.0, "ratio {ratio}");
}

#[test]
fn a_mapper_over_the_limit_with_a_long_prolog_is_an_error_not_an_empty_file() {
    use super::access_mapper::read_source;
    let comment = format!(
        "<!--\n{}-->\n",
        "  licence header line, padding the prolog\n".repeat(250)
    );
    assert!(comment.len() > 9000);
    let limit = 1u64 << 20;
    let body = "<select id=\"a\">SELECT 1</select>\n".repeat(35_000);
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, root: &str| {
        let text = format!(
            "<?xml version=\"1.0\"?>\n{comment}<{root} namespace=\"a\">\n{body}</{root}>\n"
        );
        assert!(text.len() as u64 > limit);
        std::fs::write(dir.path().join(name), text).unwrap();
    };
    write("M.xml", "mapper");
    assert!(read_source(dir.path(), "M.xml", "xml", limit).is_err());
}

#[test]
fn a_select_key_text_is_read_like_a_statement_at_its_own_line() {
    let src = "<insert id=\"a\">\n<selectKey keyProperty=\"id\" resultType=\"long\" order=\"BEFORE\">\nSELECT max(id) + 1 FROM t\n</selectKey>INSERT INTO a (id) VALUES (#{id})</insert>\n<insert id=\"b\"><selectKey keyProperty=\"id\">SELECT * FROM ${t}</selectKey>INSERT INTO b (id) VALUES (1)</insert>";
    let (got, notes) = mapper(src);
    assert_eq!(got, ["a write @2", "b write @6", "t read @3"]);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("line 6:") && notes[0].contains("built"),
        "{notes:?}"
    );
}

#[test]
fn a_select_key_lookalike_outside_a_statement_is_no_sql() {
    let src = "<sql id=\"f\"><selectKey>SELECT * FROM t</selectKey></sql>\n<insert id=\"a\"><other>SELECT * FROM t</other>INSERT INTO a (id) VALUES (1)</insert>";
    let (got, _) = mapper(src);
    assert!(!got.iter().any(|g| g.starts_with("t ")), "{got:?}");
}

#[test]
fn an_element_with_too_many_attributes_is_one_diagnostic_and_not_read() {
    let (got, notes) = run("M.xml", MANY);
    assert!(got.is_empty(), "{got:?}");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].starts_with("line 3:"), "{notes:?}");
    let (got, notes) = run("M.xml", AT_CAP);
    assert_eq!(got, ["b read @3"]);
    assert!(notes.is_empty(), "{notes:?}");
}

#[test]
fn reading_grows_linearly_with_the_attributes_of_one_element() {
    let file = |n: usize| -> String {
        let attrs: String = (0..n).map(|i| format!(" a{i}=\"x\"")).collect();
        format!("<mapper namespace=\"a\">\n<select{attrs}>SELECT 1</select>\n</mapper>\n")
    };
    let (small, large) = (file(20_000), file(80_000));
    let (s, l) = test_clock::fastest_pair(
        3,
        || {
            run("M.xml", &small);
        },
        || {
            run("M.xml", &large);
        },
    );
    eprintln!("attribute growth ratio {} (small {s} s)", l / s);
    assert!(l / s < 8.0, "ratio {}", l / s);
}
