//! Spring Data `@Field` vector/special parameters and embedded `Nested`/`Object` class expansion.
use super::constants::literal;
use super::spring_syntax::{Arg, Class, Scan, find};
use std::collections::{BTreeMap, HashMap, HashSet};
use svelo_core::SearchField;

pub(super) type EmbeddedMap = HashMap<(String, String), Vec<(SearchField, Option<String>)>>;

const FIELD_PARAMS: [(&str, &str); 6] = [
    ("dims", "dims"),
    ("similarity", "similarity"),
    ("index", "index"),
    ("copyTo", "copy_to"),
    ("inferenceId", "inference_id"),
    ("elementType", "element_type"),
];

pub(super) fn field_params(args: &[Arg]) -> BTreeMap<String, String> {
    let mut params = BTreeMap::new();
    for (arg_key, param_key) in FIELD_PARAMS {
        let Some(a) = find(args, arg_key) else {
            continue;
        };
        let v = literal(a.val).unwrap_or_else(|| a.val.trim().to_owned());
        if !v.is_empty() {
            params.insert(param_key.into(), v);
        }
    }
    params
}

/// Collects non-@Document classes with `@Field` annotations, keyed by (module, class name).
pub(super) fn collect_embedded(
    annotated: &[(&String, String)],
    module_of: fn(&str) -> (String, String),
) -> EmbeddedMap {
    let mut map = HashMap::new();
    for (rel, text) in annotated {
        let scan = Scan::new(text, rel.ends_with(".kt"));
        let module = module_of(rel).0;
        for class in &scan.classes {
            let head = scan.head(class);
            if scan.provides("Document") && head.iter().any(|a| a.name == "Document") {
                continue;
            }
            let fields = embedded_fields(&scan, class);
            if !fields.is_empty() {
                map.insert((module.clone(), class.name.clone()), fields);
            }
        }
    }
    map
}

fn embedded_fields(s: &Scan, class: &Class) -> Vec<(SearchField, Option<String>)> {
    let mut out = vec![];
    for (i, a) in s.anns.iter().enumerate() {
        let inside = a.start > class.name_end && a.end <= class.close;
        if !inside || !s.provides(&a.name) || a.name != "Field" {
            continue;
        }
        let args = s.args_of(a);
        let path = find(&args, "name")
            .and_then(|a| literal(a.val))
            .or_else(|| s.property(i));
        let Some(path) = path else { continue };
        let Some(field) = parse_field(&args, path) else {
            continue;
        };
        out.push((field, s.property_type(i)));
    }
    out
}

fn parse_field(args: &[Arg], path: String) -> Option<SearchField> {
    let kind = match find(args, "type") {
        None => String::new(),
        Some(a) => match a
            .val
            .split('.')
            .map(str::trim)
            .collect::<Vec<_>>()
            .as_slice()
        {
            [.., "FieldType", "Auto"] => String::new(),
            [.., "FieldType", "TokenCount"] => "token_count".into(),
            [.., "FieldType", t] => t.to_ascii_lowercase(),
            _ => return None,
        },
    };
    let lit = |k: &str| {
        find(args, k)
            .and_then(|a| literal(a.val))
            .filter(|s| !s.contains('{'))
    };
    let field = SearchField {
        path,
        kind,
        analyzer: lit("analyzer"),
        search_analyzer: lit("searchAnalyzer"),
        normalizer: lit("normalizer"),
        params: field_params(args),
    };
    let named =
        field.analyzer.is_some() || field.search_analyzer.is_some() || field.normalizer.is_some();
    (!field.kind.is_empty() || named).then_some(field)
}

pub(super) fn expand_embedded(
    embedded: &EmbeddedMap,
    (module, ty, prefix): (&str, &str, &str),
    seen: &mut HashSet<String>,
    out: &mut Vec<SearchField>,
) {
    if !seen.insert(ty.to_owned()) {
        return;
    }
    let Some(children) = embedded.get(&(module.to_owned(), ty.to_owned())) else {
        return;
    };
    for (child, child_ty) in children {
        let mut f = child.clone();
        f.path = format!("{prefix}.{}", child.path);
        let sub_prefix = f.path.clone();
        let nested = matches!(f.kind.as_str(), "nested" | "object");
        out.push(f);
        if let Some(ct) = child_ty.as_deref().filter(|_| nested) {
            expand_embedded(embedded, (module, ct, &sub_prefix), seen, out);
        }
    }
    seen.remove(ty);
}
