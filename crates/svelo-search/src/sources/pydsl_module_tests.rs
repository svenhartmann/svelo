//! Unit tests for `pydsl_module`: Python DSL imports, constants, class structure, and fields.
use super::pydsl_module::{Callee, Member, Module};
use svelo_flow_common::lang_python::Def;

fn class_def<'a>(m: &'a Module<'a>, name: &str) -> (usize, &'a Def) {
    let idx = m.class_index(name).expect("class found");
    (idx, &m.defs[idx])
}

// SPEC: R7
#[test]
fn parse_extracts_top_level_constants_and_skips_augmented_or_nested() {
    let src = "\
INDEX = 'orders'
LIMIT = 10
LIMIT += 5
class C:
    LOCAL = 'nested'
";
    let m = Module::parse(src);
    let (a, e) = m.constant("INDEX").expect("INDEX constant");
    assert_eq!(&m.src[a..e], "'orders'");
    let (la, le) = m.constant("LIMIT").expect("LIMIT constant");
    assert_eq!(&m.src[la..le], "10");
    assert_eq!(m.constant("LOCAL"), None);
    assert_eq!(m.constant("MISSING"), None);
}

// SPEC: R7
#[test]
fn dsl_and_imports_dsl_resolve_all_roots_and_reject_lookalikes() {
    let src = "\
from elasticsearch_dsl import Document, Text
import elasticsearch.dsl as esdsl
from django_elasticsearch_dsl import fields as dfields
from opensearch_dsl import Keyword
import opensearchpy.helpers as osh
from elasticsearch_dsl import *
import elasticsearch_dsl_fake as fake
";
    let m = Module::parse(src);
    assert!(m.imports_dsl());
    assert_eq!(m.dsl("Document"), Some(("Document".into(), "")));
    assert_eq!(m.dsl("esdsl.Keyword"), Some(("Keyword".into(), "")));
    assert_eq!(m.dsl("dfields.TextField"), Some(("TextField".into(), "")));
    assert_eq!(m.dsl("Keyword"), Some(("Keyword".into(), "opensearch")));
    assert_eq!(m.dsl("osh.Bulk"), Some(("Bulk".into(), "opensearch")));
    assert_eq!(m.dsl("fake.Text"), None);
    assert_eq!(m.dsl("Unbound"), None);

    let lookalike = Module::parse("from elasticsearch_dsl_fake import Document\n");
    assert!(!lookalike.imports_dsl());
    assert_eq!(lookalike.dsl("Document"), None);
}

// SPEC: R7
#[test]
fn classify_and_is_field_cover_analysis_list_and_field_aliases() {
    let src = "\
from elasticsearch_dsl import analyzer, tokenizer, token_filter, char_filter, normalizer
from elasticsearch_dsl import DateNanos, NumpyDenseVector, KNNVector
from django_elasticsearch_dsl.fields import TextField, TimeField, FileField, ListField
from custom import Keyword
x = DateNanos()
y = ListField(TextField())
z = analyzer('std')
w = Keyword()
bare = DateNanos
";
    let m = Module::parse(src);
    assert!(matches!(
        m.classify("analyzer"),
        Some(Callee::Analysis("analyzer"))
    ));
    assert!(matches!(
        m.classify("tokenizer"),
        Some(Callee::Analysis("tokenizer"))
    ));
    assert!(matches!(
        m.classify("token_filter"),
        Some(Callee::Analysis("filter"))
    ));
    assert!(matches!(
        m.classify("char_filter"),
        Some(Callee::Analysis("char_filter"))
    ));
    assert!(matches!(
        m.classify("normalizer"),
        Some(Callee::Analysis("normalizer"))
    ));
    assert!(matches!(m.classify("ListField"), Some(Callee::List)));
    assert!(matches!(m.classify("DateNanos"), Some(Callee::Field(ref t)) if t == "date_nanos"));
    assert!(
        matches!(m.classify("NumpyDenseVector"), Some(Callee::Field(ref t)) if t == "dense_vector")
    );
    assert!(matches!(m.classify("KNNVector"), Some(Callee::Field(ref t)) if t == "knn_vector"));
    assert!(matches!(m.classify("TextField"), Some(Callee::Field(ref t)) if t == "text"));
    assert!(matches!(m.classify("TimeField"), Some(Callee::Field(ref t)) if t == "keyword"));
    assert!(matches!(m.classify("FileField"), Some(Callee::Field(ref t)) if t == "text"));
    assert!(m.classify("Keyword").is_none());

    let (xa, xe) = m.constant("x").unwrap();
    let (ya, ye) = m.constant("y").unwrap();
    let (za, ze) = m.constant("z").unwrap();
    let (wa, we) = m.constant("w").unwrap();
    let (ba, be) = m.constant("bare").unwrap();
    assert!(m.is_field(xa, xe));
    assert!(m.is_field(ya, ye));
    assert!(!m.is_field(za, ze));
    assert!(!m.is_field(wa, we));
    assert!(!m.is_field(ba, be));
}

// SPEC: R7
#[test]
fn bases_nested_and_body_assigns_inspect_class_structure() {
    let src = "\
import elasticsearch_dsl as dsl
class Plain:
    pass
class Order(dsl.Document, Mixin):
    name = 'orders'
    count += 1
    class Index:
        name = 'inner-index'
    def helper(self):
        local = 1
";
    let m = Module::parse(src);
    let (_, plain) = class_def(&m, "Plain");
    assert!(m.bases(plain).is_empty());

    let (order_idx, order) = class_def(&m, "Order");
    assert_eq!(m.bases(order), ["dsl.Document", "Mixin"]);
    let nested = m.nested(order_idx, "Index").expect("nested Index class");
    assert_eq!(nested.name, "Index");
    assert!(m.nested(order_idx, "Missing").is_none());

    let assigns = m.body_assigns(order);
    assert_eq!(assigns.len(), 1);
    assert_eq!(assigns[0].0, "name");
    assert_eq!(&m.src[assigns[0].1..assigns[0].2], "'orders'");
}

// SPEC: R7
#[test]
fn members_extracts_field_calls_and_assigned_value_wins_over_annotation() {
    let src = "\
from elasticsearch_dsl import Document, Keyword, Text
class Article(Document):
    title = Text()
    code: int = Keyword()
    label: str = 'default'
    self.ignored = Text()
    x == y
";
    let m = Module::parse(src);
    let (_, cls) = class_def(&m, "Article");
    let members = m.members(cls);
    assert_eq!(members.len(), 3);
    assert_eq!(members[0].0, "title");
    assert!(matches!(members[0].1, Member::Call(a, e) if &m.src[a..e] == "Text()"));
    assert_eq!(members[1].0, "code");
    assert!(matches!(members[1].1, Member::Call(a, e) if &m.src[a..e] == "Keyword()"));
    assert_eq!(members[2].0, "label");
    assert!(matches!(members[2].1, Member::Typed(Some(ref t)) if t == "text"));
}

// SPEC: R7
#[test]
fn members_resolves_mapped_field_exclude_rename_and_fallbacks() {
    let src = "\
from elasticsearch.dsl import Document, Keyword, Text, mapped_field
class Item(Document):
    sku: str = mapped_field(Keyword(), es_name='item_sku')
    body = mapped_field(field=Text())
    hidden: str = mapped_field(exclude=True)
    qty: int = mapped_field()
    untyped = mapped_field()
    unknown_arg: int = mapped_field(other_call())
";
    let m = Module::parse(src);
    let (_, cls) = class_def(&m, "Item");
    let members = m.members(cls);
    assert_eq!(members.len(), 5);
    assert_eq!(members[0].0, "item_sku");
    assert!(matches!(members[0].1, Member::Call(a, e) if &m.src[a..e] == "Keyword()"));
    assert_eq!(members[1].0, "body");
    assert!(matches!(members[1].1, Member::Call(a, e) if &m.src[a..e] == "Text()"));
    assert_eq!(members[2].0, "qty");
    assert!(matches!(members[2].1, Member::Typed(Some(ref t)) if t == "integer"));
    assert_eq!(members[3].0, "untyped");
    assert!(matches!(members[3].1, Member::Typed(None)));
    assert_eq!(members[4].0, "unknown_arg");
    assert!(matches!(members[4].1, Member::Typed(None)));
}

// SPEC: R7
#[test]
fn members_resolves_local_field_subclass_chain_and_gaps() {
    let src = "\
from elasticsearch_dsl import Document, Text
class BaseText(Text):
    pass
class SubText(BaseText):
    pass
class LoopA(LoopB):
    pass
class LoopB(LoopA):
    pass
class Doc(Document):
    bare = SubText()
    with_args = SubText(analyzer='de')
    cyclic = LoopA()
    mystery = UnknownFactory()
";
    let m = Module::parse(src);
    let (_, cls) = class_def(&m, "Doc");
    let members = m.members(cls);
    assert_eq!(members.len(), 4);
    assert!(
        matches!(members[0], (ref n, Member::Typed(Some(ref t))) if n == "bare" && t == "text")
    );
    assert!(matches!(members[1], (ref n, Member::Typed(None)) if n == "with_args"));
    assert!(matches!(members[2], (ref n, Member::Typed(None)) if n == "cyclic"));
    assert!(matches!(members[3], (ref n, Member::Typed(None)) if n == "mystery"));
}

// SPEC: R7
#[test]
fn members_parses_typed_annotations_classvar_and_inner_doc() {
    let src = "\
from typing import ClassVar, List, Optional
from elasticsearch.dsl import Document, InnerDoc, Mapped as M
class Addr(InnerDoc):
    city: str
class User(Document):
    name: M[str]
    age: Optional[int]
    score: float | None
    active: None | bool
    raw: bytes
    created: datetime.datetime
    born: date
    tags: list[str]
    home: Addr
    other_addrs: List[Addr]
    meta: ClassVar[int]
    bare_cv: ClassVar
";
    let m = Module::parse(src);
    let (addr_idx, _) = class_def(&m, "Addr");
    let (_, user) = class_def(&m, "User");
    let members = m.members(user);
    let summary: Vec<(&str, String)> = members
        .iter()
        .map(|(n, kind)| {
            let tag = match kind {
                Member::Call(..) => "call".into(),
                Member::Typed(Some(t)) => format!("typed:{t}"),
                Member::Typed(None) => "gap".into(),
                Member::Doc(i, nested) => format!("doc:{i}:{nested}"),
            };
            (n.as_str(), tag)
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("name", "typed:text".into()),
            ("age", "typed:integer".into()),
            ("score", "typed:float".into()),
            ("active", "typed:boolean".into()),
            ("raw", "typed:binary".into()),
            ("created", "typed:date".into()),
            ("born", "typed:date".into()),
            ("tags", "typed:text".into()),
            ("home", format!("doc:{addr_idx}:false")),
            ("other_addrs", format!("doc:{addr_idx}:true")),
        ]
    );
}

// SPEC: R7
#[test]
fn members_reports_gaps_for_unsupported_or_unknown_annotations() {
    let src = "\
from typing import Annotated, Union
from elasticsearch.dsl import Document, Keyword, M
class Plain:
    pass
class Doc(Document):
    multi: str | int
    old_union: Union[str, None]
    annotated: Annotated[str, 'meta']
    field_ann: M[Keyword]
    non_inner: Plain
";
    let m = Module::parse(src);
    let (_, cls) = class_def(&m, "Doc");
    let members = m.members(cls);
    assert_eq!(members.len(), 5);
    assert!(
        members
            .iter()
            .all(|(_, k)| matches!(k, Member::Typed(None)))
    );
}
