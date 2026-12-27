//! Reading literal values and references from HCL expressions (ADR 0015).
use hcl_edit::expr::{Expression, ObjectKey, Traversal, TraversalOperator};
use hcl_edit::structure::Body;
use hcl_edit::visit::{self, Visit};
use std::collections::BTreeMap;

pub fn attr<'b>(body: &'b Body, key: &str) -> Option<&'b Expression> {
    body.get_attribute(key).map(|a| &a.value)
}

pub fn block<'b>(body: &'b Body, ident: &'b str) -> Option<&'b Body> {
    body.get_blocks(ident).next().map(|b| &b.body)
}

/// A literal string, number or bool, or a template without interpolation.
pub fn literal(expr: &Expression) -> Option<String> {
    match expr {
        Expression::String(s) => Some(s.value().clone()),
        Expression::Number(n) => Some(n.value().to_string()),
        Expression::Bool(b) => Some(b.value().to_string()),
        Expression::StringTemplate(t) => t
            .iter()
            .map(|e| e.as_literal().map(|l| l.as_str()))
            .collect(),
        Expression::HeredocTemplate(h) => h
            .template
            .iter()
            .map(|e| e.as_literal().map(|l| l.as_str()))
            .collect(),
        _ => None,
    }
}

/// Entries of an object expression with literal keys.
pub fn object(expr: &Expression) -> Vec<(String, &Expression)> {
    let Expression::Object(object) = expr else {
        return vec![];
    };
    object
        .iter()
        .filter_map(|(k, v)| {
            let key = match k {
                ObjectKey::Ident(i) => i.as_str().to_owned(),
                ObjectKey::Expression(e) => literal(e)?,
            };
            Some((key, v.expr()))
        })
        .collect()
}

pub fn get<'e>(expr: &'e Expression, key: &str) -> Option<&'e Expression> {
    object(expr)
        .into_iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v)
}

pub fn labels(expr: Option<&Expression>) -> BTreeMap<String, String> {
    expr.map(object)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(k, v)| Some((k, literal(v)?)))
        .collect()
}

/// Paths of the references in an expression, e.g. `["aws_db_instance", "orders", "address"]`.
#[derive(Default)]
pub struct References(pub Vec<Vec<String>>);

impl Visit for References {
    fn visit_traversal(&mut self, node: &Traversal) {
        if let Expression::Variable(root) = &node.expr {
            let mut path = vec![root.as_str().to_owned()];
            path.extend(node.operators.iter().map_while(|op| match op.value() {
                TraversalOperator::GetAttr(name) => Some(name.as_str().to_owned()),
                _ => None,
            }));
            self.0.push(path);
        }
        visit::visit_traversal(self, node);
    }
}

pub fn http(expr: &Expression) -> bool {
    let start = match expr {
        Expression::StringTemplate(t) => t
            .iter()
            .next()
            .and_then(|e| e.as_literal())
            .map(|l| l.as_str()),
        _ => None,
    };
    start.is_some_and(|s| s.starts_with("http://") || s.starts_with("https://"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hcl_edit::parser::parse_body;

    #[test]
    fn attr_and_block_extract_nested_structures_and_first_matching_block() {
        let src = r#"
region = "eu-central-1"

resource "aws_db_instance" "orders" {
  engine = "postgres"
  port   = 5432

  backup {
    retention = 7
  }
  backup {
    retention = 30
  }
}
"#;
        let body = parse_body(src).unwrap();
        assert_eq!(
            literal(attr(&body, "region").unwrap()).as_deref(),
            Some("eu-central-1")
        );
        assert!(attr(&body, "missing").is_none());
        assert!(block(&body, "missing_block").is_none());

        let res = block(&body, "resource").unwrap();
        assert_eq!(
            literal(attr(res, "engine").unwrap()).as_deref(),
            Some("postgres")
        );
        assert_eq!(literal(attr(res, "port").unwrap()).as_deref(), Some("5432"));

        let first_backup = block(res, "backup").unwrap();
        assert_eq!(
            literal(attr(first_backup, "retention").unwrap()).as_deref(),
            Some("7")
        );
    }

    #[test]
    fn literal_handles_scalars_templates_and_heredocs_and_rejects_interpolation() {
        let src = r#"
str_val    = "orders"
num_val    = 5432
bool_val   = true
heredoc    = <<EOF
hello
world
EOF
indented   = <<-EOF
  trimmed
EOF
interp_str = "prefix-${var.env}"
interp_hd  = <<EOF
host=${var.host}
EOF
var_ref    = var.env
list_val   = ["a", "b"]
obj_val    = { k = "v" }
fn_val     = lower("ABC")
"#;
        let body = parse_body(src).unwrap();
        assert_eq!(
            literal(attr(&body, "str_val").unwrap()).as_deref(),
            Some("orders")
        );
        assert_eq!(
            literal(attr(&body, "num_val").unwrap()).as_deref(),
            Some("5432")
        );
        assert_eq!(
            literal(attr(&body, "bool_val").unwrap()).as_deref(),
            Some("true")
        );
        assert_eq!(
            literal(attr(&body, "heredoc").unwrap()).as_deref(),
            Some("hello\nworld\n")
        );
        assert_eq!(
            literal(attr(&body, "indented").unwrap()).as_deref(),
            Some("trimmed\n")
        );

        for non_literal in [
            "interp_str",
            "interp_hd",
            "var_ref",
            "list_val",
            "obj_val",
            "fn_val",
        ] {
            assert!(
                literal(attr(&body, non_literal).unwrap()).is_none(),
                "{non_literal} should not be a literal"
            );
        }
    }

    #[test]
    fn object_get_and_labels_read_ident_and_quoted_keys_with_comments() {
        let src = r#"
# Hash comment
// Double-slash comment
/* Block
   comment */
tags = {
  env                     = "prod" # inline hash
  retries                 = 3      // inline slash
  "app.kubernetes.io/app" = "billing"
  dynamic_val             = var.owner
  (var.dyn_key)           = "skipped"
}
not_an_object = "scalar"
"#;
        let body = parse_body(src).unwrap();
        let tags = attr(&body, "tags").unwrap();
        let entries = object(tags);
        let keys: Vec<&str> = entries.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            vec!["env", "retries", "app.kubernetes.io/app", "dynamic_val"]
        );
        assert_eq!(literal(get(tags, "env").unwrap()).as_deref(), Some("prod"));
        assert!(get(tags, "absent").is_none());
        assert!(object(attr(&body, "not_an_object").unwrap()).is_empty());

        let parsed_labels = labels(Some(tags));
        let expected = BTreeMap::from([
            ("app.kubernetes.io/app".to_string(), "billing".to_string()),
            ("env".to_string(), "prod".to_string()),
            ("retries".to_string(), "3".to_string()),
        ]);
        assert_eq!(parsed_labels, expected);
        assert!(labels(None).is_empty());
    }

    #[test]
    fn references_visitor_collects_traversal_paths_and_stops_at_index() {
        let src = r#"
endpoint = "https://${aws_lb.api.dns_name}/v1"
db_host  = aws_db_instance.orders.address
subnet   = aws_subnet.priv[0].id
bundle = {
  vpc = module.net.vpc_id
  arr = [aws_sqs_queue.events.url]
}
"#;
        let body = parse_body(src).unwrap();
        let mut refs = References::default();
        refs.visit_body(&body);

        let expected: Vec<Vec<&str>> = vec![
            vec!["aws_lb", "api", "dns_name"],
            vec!["aws_db_instance", "orders", "address"],
            vec!["aws_subnet", "priv"],
            vec!["module", "net", "vpc_id"],
            vec!["aws_sqs_queue", "events", "url"],
        ];
        let actual: Vec<Vec<&str>> = refs
            .0
            .iter()
            .map(|path| path.iter().map(String::as_str).collect())
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn http_detects_http_and_https_templates_only() {
        let src = r#"
http_plain  = "http://api.internal/health"
https_plain = "https://example.com"
https_tpl   = "https://${var.host}/v1"
http_tpl    = "http://${var.host}:8080"
ftp_tpl     = "ftp://${var.host}/files"
var_scheme  = "${var.scheme}://example.com"
non_url     = "orders-service"
num_val     = 443
"#;
        let body = parse_body(src).unwrap();
        assert!(http(attr(&body, "https_tpl").unwrap()));
        assert!(http(attr(&body, "http_tpl").unwrap()));
        // Plain quoted strings without interpolation parse as Expression::String
        // in hcl-edit; `http` intentionally inspects StringTemplate prefixes.
        assert!(!http(attr(&body, "ftp_tpl").unwrap()));
        assert!(!http(attr(&body, "var_scheme").unwrap()));
        assert!(!http(attr(&body, "non_url").unwrap()));
        assert!(!http(attr(&body, "num_val").unwrap()));
        assert!(!http(attr(&body, "http_plain").unwrap()));
        assert!(!http(attr(&body, "https_plain").unwrap()));
    }

    #[test]
    fn malformed_and_unclosed_hcl_inputs_fail_cleanly() {
        let malformed = [
            "resource \"aws_s3_bucket\" \"data\" {\n  bucket = \"x\"\n",
            "name = \"unterminated string",
            "script = <<EOF\nline1\n",
            "/* unclosed block comment\na = 1\n",
            "key = \n",
            "block { nested = [1, 2 }\n",
        ];
        for input in malformed {
            assert!(
                parse_body(input).is_err(),
                "expected parse error for malformed input: {input:?}"
            );
        }
    }
}
