//! Growth of the Python and PHP helpers: 4x the input must cost less than 8x CPU time.

use svelo_flow_common::{lang_php, lang_python};
use svelo_test_support::test_clock;

fn assert_linear(label: &str, input: impl Fn(usize) -> String, run: impl Fn(&str)) {
    let (small, large) = (input(1_500), input(6_000));
    let (t_small, t_large) = test_clock::fastest_pair(3, || run(&small), || run(&large));
    assert!(
        t_small >= 0.020,
        "{label}: small run {t_small}s is below 20 ms"
    );
    let ratio = t_large / t_small;
    eprintln!("{label}: ratio {ratio:.1} ({t_small:.3}s -> {t_large:.3}s)");
    assert!(ratio < 8.0, "{label}: 4x input cost {ratio:.1}x CPU time");
}

#[test]
fn python_imports_grow_linearly() {
    assert_linear(
        "imports",
        |n| "import x\n".repeat(n),
        |s| {
            assert_eq!(
                lang_python::imports(&lang_python::mask(s)).len(),
                s.lines().count()
            );
        },
    );
}

#[test]
fn python_top_level_classes_grow_linearly() {
    assert_linear(
        "defs top level",
        |n| "class C(Base):\n    x = 1\n".repeat(n),
        |s| {
            assert!(
                lang_python::defs(&lang_python::mask(s))
                    .iter()
                    .all(|d| d.parent.is_none())
            );
        },
    );
}

#[test]
fn python_nested_defs_grow_linearly() {
    assert_linear(
        "defs nested",
        |n| "class C(Base):\n    def m(self):\n        pass\n".repeat(n / 2),
        |s| {
            let defs = lang_python::defs(&lang_python::mask(s));
            assert!(defs.iter().filter(|d| d.parent.is_some()).count() * 2 == defs.len());
        },
    );
}

#[test]
fn php_uses_grow_linearly() {
    assert_linear(
        "php uses",
        |n| (0..n).fold("<?php\n".to_string(), |s, i| s + &format!("use A\\B{i};\n")),
        |s| {
            assert_eq!(
                lang_php::uses(&lang_php::mask(s)).len(),
                s.lines().count() - 1
            );
        },
    );
}

// Edge cases: the rewrite changes how parents and lines are found, the results stay.

fn shape(src: &str) -> Vec<(String, u32, Option<usize>)> {
    let defs = lang_python::defs(&lang_python::mask(src));
    defs.iter()
        .map(|d| (d.name.clone(), d.line, d.parent))
        .collect()
}

fn named(v: &[(&str, u32, Option<usize>)]) -> Vec<(String, u32, Option<usize>)> {
    v.iter().map(|&(n, l, p)| (n.to_string(), l, p)).collect()
}

#[test]
fn python_parents_and_lines_after_dedents_and_decorators() {
    let src = "import os\n@dec\nclass A:\n    class B:\n        def f(self):\n            def g(): pass\n        async def h(\n            self,\n        ):\n            pass\n    def k(self): pass\ndef top(): pass\nclass C: pass\n";
    assert_eq!(
        shape(src),
        named(&[
            ("A", 3, None),
            ("B", 4, Some(0)),
            ("f", 5, Some(1)),
            ("g", 6, Some(2)),
            ("h", 7, Some(1)),
            ("k", 11, Some(0)),
            ("top", 12, None),
            ("C", 13, None),
        ])
    );
}

#[test]
fn python_tabs_blocks_and_lookalike_text() {
    let src = "if TYPE_CHECKING:\n\tclass T:\n\t\tdef m(self): pass\ntry:\n    def t(): pass\nexcept E:\n    pass\ns = 'def x(): class y: import z'  # def c(): pass\n";
    assert_eq!(
        shape(src),
        named(&[("T", 2, None), ("m", 3, Some(0)), ("t", 5, None)])
    );
    let imports = lang_python::imports(&lang_python::mask(
        "x = 'import a'\n# import b\nimport c, d\nfrom e import (\n    f,\n    g as h,\n)\n",
    ));
    let got: Vec<_> = imports
        .iter()
        .map(|i| (i.module.as_str(), i.local.as_str(), i.line))
        .collect();
    assert_eq!(
        got,
        [("c", "c", 3), ("d", "d", 3), ("e", "f", 5), ("e", "h", 6)]
    );
}

#[test]
fn php_uses_top_level_only() {
    let src = "<?php\nnamespace N;\nuse A\\B;\nuse C\\{D, E as F};\nuse function G\\h;\n$x = '{';\nclass K {\n    use T;\n    function m() { return function () use ($v) { }; }\n}\nuse Z\\Late;\n";
    let uses = lang_php::uses(&lang_php::mask(src));
    let got: Vec<_> = uses.iter().map(|(a, f)| (a.as_str(), f.as_str())).collect();
    assert_eq!(
        got,
        [
            ("B", "A\\B"),
            ("D", "C\\D"),
            ("F", "C\\E"),
            ("Late", "Z\\Late")
        ]
    );
}
