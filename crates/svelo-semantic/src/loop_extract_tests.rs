use std::path::{Path, PathBuf};
use std::process::Command;

use svelo_core::{CallAnalysis, CallLoopSite, Config};
use svelo_extract::Lang;

fn fixture_dir(lang: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/deep-analysis/loops")
        .join(lang)
}

fn method_loop(report: &CallAnalysis, name: &str) -> u32 {
    let method = report
        .methods
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("missing method {name} in {:?}", report.methods));
    let details = report
        .details
        .as_ref()
        .unwrap_or_else(|| panic!("missing SemanticDetails for {name}"));
    details
        .method_loops
        .iter()
        .find(|entry| entry.method_id == method.id)
        .unwrap_or_else(|| {
            panic!(
                "missing method_loops entry for {} ({name}); have {:?}",
                method.id, details.method_loops
            )
        })
        .max_loop_depth
}

fn call_loops_from<'a>(report: &'a CallAnalysis, from_name: &str) -> Vec<&'a CallLoopSite> {
    let method = report
        .methods
        .iter()
        .find(|m| m.name == from_name)
        .unwrap_or_else(|| panic!("missing method {from_name}"));
    report
        .details
        .as_ref()
        .map(|details| {
            details
                .call_loops
                .iter()
                .filter(|site| site.from_method == method.id)
                .collect()
        })
        .unwrap_or_default()
}

fn assert_sorted_loops(report: &CallAnalysis) {
    let details = report.details.as_ref().expect("SemanticDetails present");
    for pair in details.method_loops.windows(2) {
        assert!(
            pair[0].method_id < pair[1].method_id,
            "method_loops not strictly sorted/unique: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }
    for site in &details.call_loops {
        assert!(
            site.loop_depth > 0,
            "call_loops must omit depth 0: {site:?}"
        );
    }
    for pair in details.call_loops.windows(2) {
        let a = (
            &pair[0].file,
            pair[0].line,
            &pair[0].from_method,
            &pair[0].to_method,
            pair[0].loop_depth,
        );
        let b = (
            &pair[1].file,
            pair[1].line,
            &pair[1].from_method,
            &pair[1].to_method,
            pair[1].loop_depth,
        );
        assert!(
            a < b,
            "call_loops not strictly sorted/unique: {:?} vs {:?}",
            pair[0],
            pair[1]
        );
    }
}

#[test]
fn rust_fixture_extracts_loop_depths_and_ignores_lookalike() {
    let report = crate::rust_calls::analyze_with(&fixture_dir("rust"), &Config::default(), None);
    assert_sorted_loops(&report);
    assert_eq!(method_loop(&report, "leaf"), 0);
    assert_eq!(method_loop(&report, "no_loop"), 0);
    assert_eq!(method_loop(&report, "single_loop"), 1);
    assert_eq!(method_loop(&report, "nested_loop"), 2);
    assert_eq!(method_loop(&report, "lookalike"), 0);

    assert!(call_loops_from(&report, "no_loop").is_empty());
    assert!(call_loops_from(&report, "lookalike").is_empty());

    let single = call_loops_from(&report, "single_loop");
    assert_eq!(single.len(), 1, "single_loop call_loops: {single:?}");
    assert_eq!(
        (
            single[0].file.as_str(),
            single[0].line,
            single[0].loop_depth
        ),
        ("loops.rs", 12, 1)
    );

    let nested = call_loops_from(&report, "nested_loop");
    assert_eq!(nested.len(), 1, "nested_loop call_loops: {nested:?}");
    assert_eq!(
        (
            nested[0].file.as_str(),
            nested[0].line,
            nested[0].loop_depth
        ),
        ("loops.rs", 21, 2)
    );

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("forms.rs"),
        r#"
fn fetch() -> Vec<i32> { vec![1] }
fn work(x: i32) -> i32 { x }
fn header_vs_body() {
    for x in fetch() {
        work(x);
    }
}
fn while_and_loop(mut n: i32) {
    while n > 0 {
        loop {
            work(n);
            n -= 1;
            break;
        }
    }
}
"#,
    )
    .unwrap();
    let forms = crate::rust_calls::analyze_with(dir.path(), &Config::default(), None);
    assert_sorted_loops(&forms);
    assert_eq!(method_loop(&forms, "header_vs_body"), 1);
    let hb = call_loops_from(&forms, "header_vs_body");
    assert_eq!(
        hb.len(),
        1,
        "for-iterator header call must stay depth 0: {hb:?}"
    );
    assert_eq!(hb[0].line, 6);
    assert_eq!(method_loop(&forms, "while_and_loop"), 2);
    let wl = call_loops_from(&forms, "while_and_loop");
    assert_eq!(wl.len(), 1);
    assert_eq!(wl[0].loop_depth, 2);
}

#[test]
fn python_fixture_extracts_loops_comprehensions_and_ignores_lookalike() {
    let report =
        crate::python_calls::analyze_python_calls(&fixture_dir("python"), &Config::default());
    assert_eq!(report.status, "partial", "{:?}", report.diagnostics);
    assert_sorted_loops(&report);
    assert_eq!(method_loop(&report, "leaf"), 0);
    assert_eq!(method_loop(&report, "no_loop"), 0);
    assert_eq!(method_loop(&report, "single_loop"), 1);
    assert_eq!(method_loop(&report, "nested_loop"), 2);
    assert_eq!(method_loop(&report, "comp_nested"), 2);
    assert_eq!(method_loop(&report, "lookalike"), 0);

    let leaf_id = report
        .methods
        .iter()
        .find(|m| m.name == "leaf")
        .unwrap()
        .id
        .clone();
    assert!(call_loops_from(&report, "no_loop").is_empty());
    assert!(call_loops_from(&report, "lookalike").is_empty());

    let single = call_loops_from(&report, "single_loop");
    assert_eq!(single.len(), 1, "{single:?}");
    assert_eq!(
        (single[0].to_method.as_deref(), single[0].loop_depth),
        (Some(leaf_id.as_str()), 1)
    );

    let nested = call_loops_from(&report, "nested_loop");
    assert_eq!(nested.len(), 1, "{nested:?}");
    assert_eq!(
        (nested[0].to_method.as_deref(), nested[0].loop_depth),
        (Some(leaf_id.as_str()), 2)
    );

    let comp = call_loops_from(&report, "comp_nested");
    assert_eq!(comp.len(), 1, "{comp:?}");
    assert_eq!(
        (comp[0].to_method.as_deref(), comp[0].loop_depth),
        (Some(leaf_id.as_str()), 2)
    );

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("extra.py"),
        r#"
def fetch():
    return [1]

def work(x):
    return x

def header_vs_body():
    for x in fetch():
        work(x)

async def async_and_gen(xs):
    async for x in xs:
        _ = {work(y) for y in x}
        _ = {y: work(y) for y in x}
        _ = (work(y) for y in x)
"#,
    )
    .unwrap();
    let extra = crate::python_calls::analyze_python_calls(dir.path(), &Config::default());
    assert_sorted_loops(&extra);
    assert_eq!(method_loop(&extra, "header_vs_body"), 1);
    let hb = call_loops_from(&extra, "header_vs_body");
    assert_eq!(
        hb.len(),
        1,
        "for-iterable call must not count inside loop: {hb:?}"
    );
    assert_eq!(method_loop(&extra, "async_and_gen"), 2);
    let ag = call_loops_from(&extra, "async_and_gen");
    assert_eq!(ag.len(), 3, "{ag:?}");
    assert!(ag.iter().all(|site| site.loop_depth == 2));
}

#[test]
fn java_fixture_extracts_loop_depths_and_ignores_lookalike() {
    let report = crate::java_calls::analyze_java_calls(&fixture_dir("java"), &Config::default());
    assert_eq!(report.status, "ready", "{:?}", report.diagnostics);
    assert_sorted_loops(&report);
    assert_eq!(method_loop(&report, "leaf"), 0);
    assert_eq!(method_loop(&report, "noLoop"), 0);
    assert_eq!(method_loop(&report, "singleLoop"), 1);
    assert_eq!(method_loop(&report, "nestedLoop"), 2);
    assert_eq!(method_loop(&report, "lookalike"), 0);

    let leaf_id = report
        .methods
        .iter()
        .find(|m| m.name == "leaf")
        .unwrap()
        .id
        .clone();
    assert!(call_loops_from(&report, "noLoop").is_empty());
    assert!(call_loops_from(&report, "lookalike").is_empty());

    let single = call_loops_from(&report, "singleLoop");
    assert_eq!(single.len(), 1, "{single:?}");
    assert_eq!(
        (single[0].to_method.as_deref(), single[0].loop_depth),
        (Some(leaf_id.as_str()), 1)
    );

    let nested = call_loops_from(&report, "nestedLoop");
    assert_eq!(nested.len(), 1, "{nested:?}");
    assert_eq!(
        (nested[0].to_method.as_deref(), nested[0].loop_depth),
        (Some(leaf_id.as_str()), 2)
    );
}

#[test]
fn csharp_fixture_extracts_loop_depths_and_ignores_lookalike() {
    let report =
        crate::csharp_calls::analyze_csharp_calls(&fixture_dir("csharp"), &Config::default());
    assert_eq!(report.status, "ready", "{:?}", report.diagnostics);
    assert_sorted_loops(&report);
    assert_eq!(method_loop(&report, "Leaf"), 0);
    assert_eq!(method_loop(&report, "NoLoop"), 0);
    assert_eq!(method_loop(&report, "SingleLoop"), 1);
    assert_eq!(method_loop(&report, "NestedLoop"), 2);
    assert_eq!(method_loop(&report, "Lookalike"), 0);

    let leaf_id = report
        .methods
        .iter()
        .find(|m| m.name == "Leaf")
        .unwrap()
        .id
        .clone();
    assert!(call_loops_from(&report, "NoLoop").is_empty());
    assert!(call_loops_from(&report, "Lookalike").is_empty());

    let single = call_loops_from(&report, "SingleLoop");
    assert_eq!(single.len(), 1, "{single:?}");
    assert_eq!(
        (single[0].to_method.as_deref(), single[0].loop_depth),
        (Some(leaf_id.as_str()), 1)
    );

    let nested = call_loops_from(&report, "NestedLoop");
    assert_eq!(nested.len(), 1, "{nested:?}");
    assert_eq!(
        (nested[0].to_method.as_deref(), nested[0].loop_depth),
        (Some(leaf_id.as_str()), 2)
    );
}

const MOCK_TS_COMPILER: &str = r#"
'use strict';
const SK = {
  SourceFile: 1, FunctionDeclaration: 2, Block: 3, ReturnStatement: 4,
  CallExpression: 5, Identifier: 6, ForOfStatement: 7, ForStatement: 8,
  WhileStatement: 9, DoStatement: 10, StringLiteral: 11, ExpressionStatement: 12,
  ExportKeyword: 13, StaticKeyword: 14, AbstractKeyword: 15, ExtendsKeyword: 16,
  AmpersandAmpersandToken: 17, BarBarToken: 18, QuestionQuestionToken: 19,
  AmpersandAmpersandEqualsToken: 20, BarBarEqualsToken: 21, QuestionQuestionEqualsToken: 22,
  TrueKeyword: 23, FalseKeyword: 24, NullKeyword: 25, FirstAssignment: 26,
  EqualsToken: 26, LastAssignment: 27, PlusPlusToken: 28, MinusMinusToken: 29,
  PublicKeyword: 30, PrivateKeyword: 31, ProtectedKeyword: 32, ReadonlyKeyword: 33,
  ForInStatement: 34,
};
for (const [k, v] of Object.entries(SK)) SK[v] = k;

function makeLines(text) {
  const starts = [0];
  for (let i = 0; i < text.length; i++) if (text[i] === '\n') starts.push(i + 1);
  return pos => {
    let line = 0;
    while (line + 1 < starts.length && starts[line + 1] <= pos) line++;
    return { line, character: pos - starts[line] };
  };
}

function buildSourceFile(fileName, text) {
  const posToLC = makeLines(text);
  const sf = { kind: SK.SourceFile, fileName, text, isDeclarationFile: false, _children: [],
    getSourceFile: () => sf, getStart: () => 0, getEnd: () => text.length, getText: () => text,
    getLineAndCharacterOfPosition: posToLC };
  const node = (kind, start, end, extra = {}) => {
    const n = { kind, _start: start, _end: end, _children: [], parent: sf,
      getSourceFile: () => sf, getStart: () => start, getEnd: () => end,
      getText: () => text.slice(start, end), ...extra };
    return n;
  };
  const link = (parent, ...kids) => {
    for (const k of kids) if (k) { k.parent = parent; parent._children.push(k); }
    return parent;
  };
  const at = needle => { const i = text.indexOf(needle); if (i < 0) throw Error('missing ' + needle); return i; };
  const ident = (name, from = 0) => { const i = text.indexOf(name, from); return node(SK.Identifier, i, i + name.length); };
  const fnDecl = (name, bodyChildren) => {
    const start = at('export function ' + name);
    const end = text.indexOf('\n}', start) + 2;
    const id = ident(name, start);
    const body = link(node(SK.Block, text.indexOf('{', start), end), ...bodyChildren);
    const fn = node(SK.FunctionDeclaration, start, end, { name: id, parameters: [], body });
    return link(fn, id, body);
  };
  const callAt = (calleeName, from) => {
    const s = text.indexOf(calleeName + '(', from);
    const e = text.indexOf(')', s) + 1;
    const expr = node(SK.Identifier, s, s + calleeName.length);
    return link(node(SK.CallExpression, s, e, { expression: expr, arguments: [] }), expr);
  };

  const leafFn = fnDecl('leaf', []);
  const noLoopCall = callAt('leaf', at('export function noLoop'));
  const noLoopFn = fnDecl('noLoop', [noLoopCall]);

  const singleStart = at('export function singleLoop');
  const forOfStart = text.indexOf('for (const item of items)', singleStart);
  const forOfCall = callAt('leaf', forOfStart);
  const forOfStmt = link(node(SK.Block, forOfCall._start, forOfCall._end), forOfCall);
  const forOfInit = ident('item', forOfStart);
  const forOfExpr = ident('items', forOfStart);
  const forOf = link(node(SK.ForOfStatement, forOfStart, forOfCall._end + 1, {
    initializer: forOfInit, expression: forOfExpr, statement: forOfStmt
  }), forOfInit, forOfExpr, forOfStmt);
  const singleFn = fnDecl('singleLoop', [forOf]);

  const nestedStart = at('export function nestedLoop');
  const outerStart = text.indexOf('for (let i = 0;', nestedStart);
  const whileStart = text.indexOf('while (j < matrix[i].length)', nestedStart);
  const nestedCall = callAt('leaf', whileStart);
  const whileBody = link(node(SK.Block, nestedCall._start, nestedCall._end), nestedCall);
  const whileCond = ident('matrix', whileStart);
  const whileNode = link(node(SK.WhileStatement, whileStart, nestedCall._end + 1, {
    expression: whileCond, statement: whileBody
  }), whileCond, whileBody);
  const outerBody = link(node(SK.Block, whileStart, nestedCall._end + 2), whileNode);
  const outerInit = ident('i', outerStart);
  const outerNode = link(node(SK.ForStatement, outerStart, nestedCall._end + 3, {
    initializer: outerInit, condition: null, incrementor: null, statement: outerBody
  }), outerInit, outerBody);
  const nestedFn = fnDecl('nestedLoop', [outerNode]);

  const lookStart = at('export function lookalike');
  const strStart = text.indexOf('"for (let i = 0;', lookStart);
  const strEnd = text.indexOf('";', strStart) + 1;
  const lookLit = node(SK.StringLiteral, strStart, strEnd);
  const lookFn = fnDecl('lookalike', [lookLit]);

  sf._decls = { leaf: leafFn };
  return link(sf, leafFn, noLoopFn, singleFn, nestedFn, lookFn);
}

const isKind = k => n => !!n && n.kind === k;
module.exports = {
  version: '5.8.2-mock',
  SyntaxKind: SK,
  SymbolFlags: { Alias: 1, Class: 2 },
  TypeFlags: { Any: 1, Unknown: 2, Union: 4, Intersection: 8 },
  DiagnosticCategory: { Error: 1 },
  ScriptTarget: { ES2020: 7 },
  ModuleKind: { CommonJS: 1 },
  ModuleResolutionKind: { Node10: 2 },
  sys: { useCaseSensitiveFileNames: true, readDirectory: () => [] },
  createCompilerHost: () => ({}),
  createSourceFile: (file, text) => buildSourceFile(file, text),
  createProgram: ({ rootNames, options, host }) => {
    const sfs = rootNames.map(f => host.getSourceFile(f, options.target));
    const syms = new Map();
    const symFor = name => { if (!syms.has(name)) syms.set(name, { flags: 0, declarations: [], getName: () => name }); return syms.get(name); };
    for (const sf of sfs) for (const fn of sf._children) symFor(fn.name.getText()).declarations.push(fn);
    const checker = {
      getSymbolAtLocation: n => n && n.kind === SK.Identifier ? symFor(n.getText()) : null,
      getAliasedSymbol: s => s,
      getTypeAtLocation: () => ({ flags: 0 }),
      typeToString: () => 'number',
      getResolvedSignature: call => {
        const decl = call.getSourceFile()._decls[call.expression.getText()];
        return decl ? { declaration: decl } : null;
      },
      getFullyQualifiedName: s => s.getName(),
      signatureToString: () => '()',
      getBaseTypes: () => [],
    };
    return {
      getTypeChecker: () => checker,
      getSourceFiles: () => sfs,
      getSemanticDiagnostics: () => [],
      getSyntacticDiagnostics: () => [],
    };
  },
  getPreEmitDiagnostics: () => [],
  forEachChild: (n, cb) => { for (const c of (n && n._children) || []) cb(c); },
  canHaveModifiers: () => false,
  getModifiers: () => [],
  canHaveDecorators: () => false,
  getDecorators: () => [],
  isFunctionDeclaration: isKind(SK.FunctionDeclaration),
  isMethodDeclaration: () => false, isMethodSignature: () => false, isConstructorDeclaration: () => false,
  isGetAccessorDeclaration: () => false, isSetAccessorDeclaration: () => false, isArrowFunction: () => false,
  isFunctionExpression: () => false, isClassDeclaration: () => false, isClassExpression: () => false,
  isInterfaceDeclaration: () => false, isModuleDeclaration: () => false, isVariableDeclaration: () => false,
  isPropertyDeclaration: () => false, isPropertyAssignment: () => false, isPropertySignature: () => false,
  isBinaryExpression: () => false, isParenthesizedExpression: () => false, isAsExpression: () => false,
  isNonNullExpression: () => false, isArrayLiteralExpression: () => false, isSpreadElement: () => false,
  isObjectLiteralExpression: () => false, isShorthandPropertyAssignment: () => false, isSpreadAssignment: () => false,
  isPrefixUnaryExpression: () => false, isPostfixUnaryExpression: () => false, isDeleteExpression: () => false,
  isVariableDeclarationList: () => false, isPropertyAccessExpression: () => false, isElementAccessExpression: () => false,
  isCallExpression: isKind(SK.CallExpression), isNewExpression: () => false,
  isTypeReferenceNode: () => false, isTypeQueryNode: () => false, isParameter: () => false,
  isIdentifier: isKind(SK.Identifier), isPrivateIdentifier: () => false,
  isLiteralExpression: isKind(SK.StringLiteral),
  isExpressionNode: n => !!n && [SK.CallExpression, SK.Identifier, SK.StringLiteral].includes(n.kind),
  isStatement: n => !!n && [SK.ForOfStatement, SK.ForStatement, SK.WhileStatement, SK.DoStatement, SK.ForInStatement].includes(n.kind),
  isBlock: isKind(SK.Block), isCatchClause: () => false, isIfStatement: () => false,
  isForStatement: isKind(SK.ForStatement), isForOfStatement: isKind(SK.ForOfStatement),
  isForInStatement: isKind(SK.ForInStatement), isWhileStatement: isKind(SK.WhileStatement),
  isDoStatement: isKind(SK.DoStatement), isConditionalExpression: () => false,
  isCaseClause: () => false, isSwitchStatement: () => false, isBreakStatement: () => false,
  isContinueStatement: () => false,
};
"#;

#[test]
fn typescript_scanner_extracts_loop_depths_via_node_harness() {
    let dir = tempfile::tempdir().unwrap();
    let ts_src = std::fs::read_to_string(fixture_dir("ts").join("loops.ts")).unwrap();
    let src_path = dir.path().join("loops.ts");
    std::fs::write(&src_path, ts_src).unwrap();
    let compiler_lib = dir.path().join("node_modules/typescript/lib");
    std::fs::create_dir_all(&compiler_lib).unwrap();
    let compiler_path = compiler_lib.join("typescript.js");
    std::fs::write(&compiler_path, MOCK_TS_COMPILER).unwrap();

    let script = dir.path().join("scanner.cjs");
    std::fs::write(&script, include_str!("SveloCallScanner.cjs")).unwrap();
    let manifest = dir.path().join("input.json");
    let manifest_json = serde_json::json!({
        "root": dir.path(),
        "compiler": compiler_path,
        "project": null,
        "sources": [{
            "path": src_path,
            "file": "loops.ts",
            "graph_node": "loops.ts",
            "language": "typescript"
        }]
    });
    std::fs::write(&manifest, serde_json::to_vec(&manifest_json).unwrap()).unwrap();

    let output = Command::new("node")
        .arg(&script)
        .arg(&manifest)
        .output()
        .expect("node executable must run SveloCallScanner.cjs");
    assert!(
        output.status.success(),
        "SveloCallScanner.cjs failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let report: CallAnalysis = serde_json::from_value(parsed["analysis"].clone()).unwrap();
    assert_sorted_loops(&report);
    assert_eq!(method_loop(&report, "leaf"), 0);
    assert_eq!(method_loop(&report, "noLoop"), 0);
    assert_eq!(method_loop(&report, "singleLoop"), 1);
    assert_eq!(method_loop(&report, "nestedLoop"), 2);
    assert_eq!(method_loop(&report, "lookalike"), 0);

    let leaf_id = report
        .methods
        .iter()
        .find(|m| m.name == "leaf")
        .unwrap()
        .id
        .clone();
    assert!(call_loops_from(&report, "noLoop").is_empty());
    assert!(call_loops_from(&report, "lookalike").is_empty());

    let single = call_loops_from(&report, "singleLoop");
    assert_eq!(single.len(), 1, "{single:?}");
    assert_eq!(
        (single[0].to_method.as_deref(), single[0].loop_depth),
        (Some(leaf_id.as_str()), 1)
    );

    let nested = call_loops_from(&report, "nestedLoop");
    assert_eq!(nested.len(), 1, "{nested:?}");
    assert_eq!(
        (nested[0].to_method.as_deref(), nested[0].loop_depth),
        (Some(leaf_id.as_str()), 2)
    );
}

#[test]
fn go_fixture_and_scanner_contract_plus_legacy_roundtrip() {
    let go_dir = fixture_dir("go");
    let go_src = std::fs::read_to_string(go_dir.join("loops.go")).unwrap();
    assert!(go_src.contains("func singleLoop") && go_src.contains("func nestedLoop"));

    if Command::new("go")
        .arg("version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let report = crate::go_calls::analyze_go_calls(&go_dir, &Config::default());
        assert_eq!(report.status, "ready", "{:?}", report.diagnostics);
        assert_sorted_loops(&report);
        assert_eq!(method_loop(&report, "leaf"), 0);
        assert_eq!(method_loop(&report, "noLoop"), 0);
        assert_eq!(method_loop(&report, "singleLoop"), 1);
        assert_eq!(method_loop(&report, "nestedLoop"), 2);
        assert_eq!(method_loop(&report, "lookalike"), 0);
        assert!(call_loops_from(&report, "noLoop").is_empty());
        assert!(call_loops_from(&report, "lookalike").is_empty());
        assert_eq!(call_loops_from(&report, "singleLoop")[0].loop_depth, 1);
        assert_eq!(call_loops_from(&report, "nestedLoop")[0].loop_depth, 2);
    }

    let scanner = include_str!("SveloCallScanner.go");
    assert!(
        scanner.contains("\"method_loops\""),
        "Go scanner must emit method_loops"
    );
    assert!(
        scanner.contains("\"call_loops\""),
        "Go scanner must emit call_loops"
    );

    let legacy_json = serde_json::json!({
        "status": "ready", "java_release": 0, "files": 1, "analyzers": [],
        "classes": [], "methods": [], "calls": [], "diagnostics": [],
        "details": {
            "definition": "source-types-state/v1",
            "type_uses": [], "class_states": [], "cohesion": [],
            "method_metrics": [], "inheritance": []
        }
    });
    let decoded: CallAnalysis = serde_json::from_value(legacy_json).unwrap();
    let details = decoded.details.as_ref().unwrap();
    assert!(details.method_loops.is_empty());
    assert!(details.call_loops.is_empty());
    let reencoded = serde_json::to_string(details).unwrap();
    assert!(!reencoded.contains("method_loops") && !reencoded.contains("call_loops"));
}

#[test]
fn cross_language_combine_reidentifies_merges_and_sorts_loops() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("Loops.java"),
        std::fs::read_to_string(fixture_dir("java").join("Loops.java")).unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("loops.py"),
        std::fs::read_to_string(fixture_dir("python").join("loops.py")).unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("loops.rs"),
        std::fs::read_to_string(fixture_dir("rust").join("loops.rs")).unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("ignored.php"),
        "<?php\nfunction phpLoop($xs) { foreach ($xs as $x) { trim($x); } }\n",
    )
    .unwrap();

    let report = crate::semantic_calls::analyze_calls(dir.path(), &Config::default());
    assert_sorted_loops(&report);
    let details = report.details.as_ref().unwrap();
    let method_ids: std::collections::HashSet<&str> =
        report.methods.iter().map(|m| m.id.as_str()).collect();
    assert!(!details.method_loops.is_empty());
    assert!(!details.call_loops.is_empty());
    for entry in &details.method_loops {
        assert!(
            method_ids.contains(entry.method_id.as_str()),
            "reidentified method_loop {} not in methods",
            entry.method_id
        );
        assert!(
            !entry.method_id.starts_with("php:"),
            "PHP must stay unmeasured"
        );
    }
    for site in &details.call_loops {
        assert!(
            method_ids.contains(site.from_method.as_str()),
            "reidentified call_loop from_method {} not in methods",
            site.from_method
        );
    }
    assert!(
        details
            .method_loops
            .iter()
            .any(|m| m.method_id.starts_with("python:"))
    );
    assert!(
        details
            .method_loops
            .iter()
            .any(|m| m.method_id.starts_with("rust:"))
    );
    assert!(
        details
            .method_loops
            .iter()
            .any(|m| m.method_id.starts_with("demo.Loops#"))
    );
}

#[test]
fn uninstrumented_languages_leave_loop_lists_empty() {
    let cases = [
        (
            Lang::Php,
            "a.php",
            "<?php\nfunction f($xs) { for ($i = 0; $i < 3; $i++) { strlen($xs); } }\n",
        ),
        (
            Lang::Kotlin,
            "A.kt",
            "class A { fun f(xs: List<Int>) { for (x in xs) { println(x) } } }\n",
        ),
        (
            Lang::Ruby,
            "a.rb",
            "class A\n  def f(xs)\n    for x in xs\n      puts(x)\n    end\n  end\nend\n",
        ),
        (
            Lang::Scala,
            "A.scala",
            "class A { def f(xs: List[Int]) = { for (x <- xs) println(x) } }\n",
        ),
        (
            Lang::Swift,
            "A.swift",
            "struct A { func f(_ xs: [Int]) { for x in xs { print(x) } } }\n",
        ),
        (
            Lang::Cpp,
            "a.cpp",
            "void g(); void f() { for (int i = 0; i < 3; i++) { g(); } }\n",
        ),
    ];
    for (lang, file, source) in cases {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(Path::new(dir.path()).join(file), source).unwrap();
        let report = crate::semantic_calls::backend_report(lang, dir.path(), &Config::default());
        if let Some(details) = &report.details {
            assert!(
                details.method_loops.is_empty(),
                "{lang:?} must leave method_loops empty"
            );
            assert!(
                details.call_loops.is_empty(),
                "{lang:?} must leave call_loops empty"
            );
            let json = serde_json::to_string(details).unwrap();
            assert!(
                !json.contains("method_loops") && !json.contains("call_loops"),
                "{lang:?}: {json}"
            );
        }
    }
}

#[test]
fn java_and_csharp_iterable_header_calls_stay_outside_loop() {
    let java_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        java_dir.path().join("Header.java"),
        r#"
class Header {
    int[] fetch() { return new int[]{1}; }
    void work(int x) {}
    void run() {
        for (int x : fetch()) {
            work(x);
        }
        int n = 1;
        do {
            work(n--);
        } while (n > 0);
    }
}
"#,
    )
    .unwrap();
    let java = crate::java_calls::analyze_java_calls(java_dir.path(), &Config::default());
    assert_sorted_loops(&java);
    let java_loops = call_loops_from(&java, "run");
    assert_eq!(
        java_loops.len(),
        2,
        "fetch() must not be in call_loops: {java_loops:?}"
    );
    assert!(
        java_loops
            .iter()
            .all(|s| s.to_method.as_deref() == Some("Header#work(int)") && s.loop_depth == 1)
    );

    let cs_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        cs_dir.path().join("Header.cs"),
        r#"
public class Header
{
    int[] Fetch() => new[] { 1 };
    void Work(int x) {}
    public void Run()
    {
        foreach (var x in Fetch())
        {
            Work(x);
        }
        int n = 1;
        while (n > 0)
        {
            Work(n--);
        }
    }
}
"#,
    )
    .unwrap();
    let cs = crate::csharp_calls::analyze_csharp_calls(cs_dir.path(), &Config::default());
    assert_sorted_loops(&cs);
    let cs_loops = call_loops_from(&cs, "Run");
    assert_eq!(
        cs_loops.len(),
        2,
        "Fetch() must not be in call_loops: {cs_loops:?}"
    );
    assert!(cs_loops.iter().all(|s| {
        s.to_method
            .as_deref()
            .is_some_and(|t| t.ends_with("#Work(int)"))
            && s.loop_depth == 1
    }));
}

#[test]
fn rust_call_loops_attach_scip_resolved_targets() {
    let sites = vec![crate::rust_calls::RustLoopSite {
        from_method: "a.rs::(module)#run@1".into(),
        file: "a.rs".into(),
        line: 3,
        column: 9,
        loop_depth: 2,
    }];
    let calls = vec![svelo_core::MethodCall {
        from_class: "a.rs::(module)".into(),
        from_method: Some("a.rs::(module)#run@1".into()),
        to_class: Some("a.rs::(module)".into()),
        to_method: Some("a.rs::(module)#leaf@10".into()),
        target_label: "leaf".into(),
        dispatch: "static".into(),
        resolution: "project".into(),
        file: "a.rs".into(),
        line: 3,
        column: 9,
        code: "leaf()".into(),
    }];
    let built = crate::rust_calls::build_call_loops(sites, &calls);
    assert_eq!(built.len(), 1);
    assert_eq!(
        built[0].to_method.as_deref(),
        Some("a.rs::(module)#leaf@10")
    );
    assert_eq!(built[0].loop_depth, 2);
}

fn write_temp_files(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (rel, content) in files {
        let path = dir.path().join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }
    dir
}

#[test]
fn rust_out_of_line_cfg_test_mod_excluded_while_prod_kept() {
    let dir = write_temp_files(&[
        (
            "src/lib.rs",
            r#"
mod prod;
#[cfg(test)]
mod helper_tests;
#[cfg(all(test, unix))]
mod unix_tests;
#[cfg(not(test))]
mod prod_only;

pub fn entry() {
    prod::prod_nested();
}
"#,
        ),
        (
            "src/prod.rs",
            r#"
pub fn prod_leaf(x: i32) -> i32 {
    x
}

pub fn prod_single(xs: &[i32]) {
    for x in xs {
        prod_leaf(*x);
    }
}

pub fn prod_nested() {
    for i in 0..3 {
        for j in 0..3 {
            prod_leaf(i + j);
        }
    }
}
"#,
        ),
        (
            "src/helper_tests.rs",
            r#"
pub struct TestFixture;

impl TestFixture {
    pub fn helper_nested_loop() {
        for i in 0..4 {
            for j in 0..4 {
                let _ = i + j;
            }
        }
    }
}

fn helper_free_fn() {
    for i in 0..2 {
        for j in 0..2 {
            let _ = i * j;
        }
    }
}
"#,
        ),
        (
            "src/unix_tests.rs",
            r#"
fn unix_only_nested() {
    for i in 0..2 {
        for j in 0..2 {
            let _ = i + j;
        }
    }
}
"#,
        ),
        (
            "src/prod_only.rs",
            r#"
pub fn non_test_nested() {
    for i in 0..2 {
        for j in 0..2 {
            let _ = i + j;
        }
    }
}
"#,
        ),
    ]);

    let report = crate::rust_calls::analyze_with(dir.path(), &Config::default(), None);
    assert_sorted_loops(&report);
    let mut names: Vec<&str> = report.methods.iter().map(|m| m.name.as_str()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "entry",
            "non_test_nested",
            "prod_leaf",
            "prod_nested",
            "prod_single"
        ],
        "out-of-line #[cfg(test)] modules must be excluded while prod modules stay"
    );
    assert!(
        !report
            .classes
            .iter()
            .any(|c| c.file.ends_with("helper_tests.rs") || c.file.ends_with("unix_tests.rs")),
        "test-only classes must not be collected: {:?}",
        report.classes
    );
    assert_eq!(method_loop(&report, "prod_leaf"), 0);
    assert_eq!(method_loop(&report, "prod_single"), 1);
    assert_eq!(method_loop(&report, "prod_nested"), 2);
    assert_eq!(method_loop(&report, "non_test_nested"), 2);

    let loops = crate::loop_depth::analyze_loop_depth(&report);
    let mut hotspots: Vec<&str> = loops
        .nested_loop_hotspots
        .iter()
        .map(|h| h.name.as_str())
        .collect();
    hotspots.sort();
    assert_eq!(hotspots, ["non_test_nested", "prod_nested"]);
}

#[test]
fn rust_nested_out_of_line_cfg_test_children_excluded() {
    let dir = write_temp_files(&[
        (
            "src/lib.rs",
            r#"
mod prod;
#[cfg(test)]
mod t;
#[cfg(test)]
mod dir_t;
#[cfg(test)]
mod inline_t {
    mod inline_child;
}
"#,
        ),
        (
            "src/prod.rs",
            r#"
pub fn prod_work() {
    for i in 0..2 {
        for j in 0..2 {
            let _ = i + j;
        }
    }
}
"#,
        ),
        (
            "src/t.rs",
            r#"
mod sub;

fn parent_test_loop() {
    for i in 0..2 {
        for j in 0..2 {
            let _ = i + j;
        }
    }
}
"#,
        ),
        (
            "src/t/sub.rs",
            r#"
pub fn nested_child_test_loop() {
    for i in 0..2 {
        for j in 0..2 {
            let _ = i + j;
        }
    }
}
"#,
        ),
        ("src/dir_t/mod.rs", "mod leaf;\n"),
        (
            "src/dir_t/leaf.rs",
            r#"
pub fn dir_child_test_loop() {
    for i in 0..2 {
        for j in 0..2 {
            let _ = i + j;
        }
    }
}
"#,
        ),
        (
            "src/inline_t/inline_child.rs",
            r#"
pub fn inline_child_test_loop() {
    for i in 0..2 {
        for j in 0..2 {
            let _ = i + j;
        }
    }
}
"#,
        ),
    ]);

    let report = crate::rust_calls::analyze_with(dir.path(), &Config::default(), None);
    assert_sorted_loops(&report);
    let names: Vec<&str> = report.methods.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(
        names,
        ["prod_work"],
        "transitive out-of-line #[cfg(test)] children must be excluded"
    );
    let loops = crate::loop_depth::analyze_loop_depth(&report);
    let hotspots: Vec<&str> = loops
        .nested_loop_hotspots
        .iter()
        .map(|h| h.name.as_str())
        .collect();
    assert_eq!(hotspots, ["prod_work"]);
}

#[test]
fn rust_file_declared_in_prod_and_tests_stays_analyzed() {
    let dir = write_temp_files(&[
        (
            "src/lib.rs",
            r#"
mod shared;
mod shared_via_child;

#[cfg(test)]
#[path = "shared.rs"]
mod shared_in_cfg_test;

#[cfg(test)]
mod test_root;
"#,
        ),
        (
            "src/shared.rs",
            r#"
pub fn shared_nested_loop() {
    for i in 0..3 {
        for j in 0..3 {
            let _ = i + j;
        }
    }
}
"#,
        ),
        (
            "src/shared_via_child.rs",
            r#"
pub fn shared_child_nested() {
    for i in 0..3 {
        for j in 0..3 {
            let _ = i + j;
        }
    }
}
"#,
        ),
        (
            "src/test_root.rs",
            r#"
#[path = "shared_via_child.rs"]
mod reused_in_test;

fn test_only_nested() {
    for i in 0..3 {
        for j in 0..3 {
            let _ = i + j;
        }
    }
}
"#,
        ),
    ]);

    let report = crate::rust_calls::analyze_with(dir.path(), &Config::default(), None);
    assert_sorted_loops(&report);
    let mut names: Vec<&str> = report.methods.iter().map(|m| m.name.as_str()).collect();
    names.sort();
    assert_eq!(
        names,
        ["shared_child_nested", "shared_nested_loop"],
        "files declared both productively and in tests must stay analyzed while test-only files are excluded"
    );
    assert_eq!(method_loop(&report, "shared_nested_loop"), 2);
    assert_eq!(method_loop(&report, "shared_child_nested"), 2);
    let loops = crate::loop_depth::analyze_loop_depth(&report);
    let mut hotspots: Vec<&str> = loops
        .nested_loop_hotspots
        .iter()
        .map(|h| h.name.as_str())
        .collect();
    hotspots.sort();
    assert_eq!(hotspots, ["shared_child_nested", "shared_nested_loop"]);
}
