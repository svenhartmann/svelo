//! Unit tests for `http_parse`: `.http`, shell/Dockerfile/Makefile `curl`, and Kibana console.
use super::http_parse::{Body, console_requests, http_requests, is_console, shell_requests};

// SPEC: R7
#[test]
fn http_requests_parses_methods_headers_bodies_and_line_numbers() {
    let text = "\
# leading comment
PUT https://es:9200/orders
Content-Type: application/json
Authorization: Bearer secret

{
  \"mappings\": {\"properties\": {}}
}

### next request
DELETE https://es:9200/orders
";
    let reqs = http_requests(text);
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].method, "PUT");
    assert_eq!(reqs[0].url, "https://es:9200/orders");
    assert_eq!(reqs[0].line, 2);
    assert_eq!(
        reqs[0].body,
        Body::Inline("{\n  \"mappings\": {\"properties\": {}}\n}".into())
    );
    assert_eq!(reqs[1].method, "DELETE");
    assert_eq!(reqs[1].url, "https://es:9200/orders");
    assert_eq!(reqs[1].line, 11);
    assert_eq!(reqs[1].body, Body::None);
}

// SPEC: R7
#[test]
fn http_requests_handles_immediate_json_body_and_back_to_back_requests() {
    let text = "\
POST /logs/_bulk
[{\"index\":{}}]
HEAD /logs
PATCH /logs/_settings
{\"refresh_interval\":\"5s\"}
OPTIONS /logs
GET /logs/_search
";
    let reqs = http_requests(text);
    assert_eq!(reqs.len(), 5);
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(reqs[0].body, Body::Inline("[{\"index\":{}}]".into()));
    assert_eq!(reqs[1].method, "HEAD");
    assert_eq!(reqs[1].body, Body::None);
    assert_eq!(reqs[2].method, "PATCH");
    assert_eq!(
        reqs[2].body,
        Body::Inline("{\"refresh_interval\":\"5s\"}".into())
    );
    assert_eq!(reqs[3].method, "OPTIONS");
    assert_eq!(reqs[3].body, Body::None);
    assert_eq!(reqs[4].method, "GET");
    assert_eq!(reqs[4].line, 7);
}

// SPEC: R7
#[test]
fn http_requests_ignores_invalid_methods_and_incomplete_lines() {
    let text = "\
// not a request
get /lowercase
TRACE /unsupported
GET
### separator only
";
    assert!(http_requests(text).is_empty());
}

// SPEC: R7
#[test]
fn shell_requests_parses_methods_defaults_and_ignores_non_curl() {
    let text = "\
# curl http://commented/ignored
echo curl http://echoed/ignored
curl2 http://lookalike/ignored
curl -s http://es:9200/idx/_search
curl -d '{\"q\":1}' http://es:9200/idx/_search
curl -X put http://es:9200/idx
curl --request delete http://es:9200/idx
curl -Xpatch http://es:9200/idx -d '{}'
curl -X GET
";
    let reqs = shell_requests(text);
    assert_eq!(reqs.len(), 5);
    assert_eq!((reqs[0].method.as_str(), reqs[0].line), ("GET", 4));
    assert_eq!(reqs[0].body, Body::None);
    assert_eq!((reqs[1].method.as_str(), reqs[1].line), ("POST", 5));
    assert_eq!(reqs[1].body, Body::Inline(r#"{"q":1}"#.into()));
    assert_eq!((reqs[2].method.as_str(), reqs[2].line), ("PUT", 6));
    assert_eq!((reqs[3].method.as_str(), reqs[3].line), ("DELETE", 7));
    assert_eq!((reqs[4].method.as_str(), reqs[4].line), ("PATCH", 8));
}

// SPEC: R7
#[test]
fn shell_requests_parses_data_flags_attached_values_and_file_refs() {
    let text = "\
curl --data-raw '{\"a\":1}' http://es/1
curl --data-binary @bulk.ndjson http://es/2
curl --data-ascii '{\"a\":3}' http://es/3
curl --json '{\"a\":4}' http://es/4
curl -d@payload.json http://es/5
curl -d'{\"a\":6}' http://es/6
curl --data='{\"a\":7}' http://es/7
curl --data=@file8.json http://es/8
";
    let reqs = shell_requests(text);
    assert_eq!(reqs.len(), 8);
    assert_eq!(reqs[0].body, Body::Inline(r#"{"a":1}"#.into()));
    assert_eq!(reqs[1].body, Body::File("bulk.ndjson".into()));
    assert_eq!(reqs[2].body, Body::Inline(r#"{"a":3}"#.into()));
    assert_eq!(reqs[3].body, Body::Inline(r#"{"a":4}"#.into()));
    assert_eq!(reqs[4].body, Body::File("payload.json".into()));
    assert_eq!(reqs[5].body, Body::Inline(r#"{"a":6}"#.into()));
    assert_eq!(reqs[6].body, Body::Inline(r#"{"a":7}"#.into()));
    assert_eq!(reqs[7].body, Body::File("file8.json".into()));
}

// SPEC: R7
#[test]
fn shell_requests_skips_value_flags_and_supports_chained_and_wrapped_commands() {
    let text = "\
set -e && curl -s -H 'Content-Type: application/json' -u admin:pw -o /dev/null http://es/a | jq .
RUN curl -m 10 --header 'Accept: */*' http://es/b ; @-curl http://es/c || +curl http://es/d
";
    let reqs = shell_requests(text);
    let urls: Vec<&str> = reqs.iter().map(|r| r.url.as_str()).collect();
    assert_eq!(
        urls,
        ["http://es/a", "http://es/b", "http://es/c", "http://es/d"]
    );
    assert_eq!(reqs[0].line, 1);
    assert_eq!(reqs[1].line, 2);
}

// SPEC: R7
#[test]
fn shell_requests_handles_continuations_multiline_quotes_and_escapes() {
    let text = "\
curl -X POST \\
  -H \"Content-Type: application/json\" \\
  http://es/multiline \\
  -d '{
    \"query\": {\"match_all\": {}}
  }'
curl http://es/escaped -d \"{\\\"k\\\":\\\"a\\\\b\\$c\\`d\\n\\\"}\"
";
    let reqs = shell_requests(text);
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(reqs[0].url, "http://es/multiline");
    assert_eq!(reqs[0].line, 1);
    assert_eq!(
        reqs[0].body,
        Body::Inline("{\n    \"query\": {\"match_all\": {}}\n  }".into())
    );
    assert_eq!(reqs[1].line, 7);
    assert_eq!(reqs[1].body, Body::Inline(r#"{"k":"a\b$c`d\n"}"#.into()));
}

// SPEC: R7
#[test]
fn shell_requests_recovers_from_unclosed_quote_on_prior_line() {
    let text = "\
echo don't break the next line
curl -X GET http://es:9200/_cat/indices
";
    let reqs = shell_requests(text);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].url, "http://es:9200/_cat/indices");
    assert_eq!(reqs[0].line, 2);
}

// SPEC: R7
#[test]
fn is_console_accepts_kibana_console_and_rejects_non_console_forms() {
    assert!(is_console(
        "GET _search\n# comment\n\n{\n  \"size\": 1\n}\n"
    ));
    assert!(is_console("DELETE my-index\n"));
    assert!(!is_console("GET https://es:9200/_search\n{\n}\n"));
    assert!(!is_console("  GET _search\n{\n}\n"));
    assert!(!is_console("GET _search HTTP/1.1\n{\n}\n"));
    assert!(!is_console("GET _search\nAccept: application/json\n"));
}

// SPEC: R7
#[test]
fn console_requests_normalizes_paths_comments_blank_lines_and_triple_quotes() {
    let text = "\
// top comment
POST scripts/my-script
# hash comment outside body
{
  \"script\": {
    \"source\": \"\"\"
# not a comment
GET /not-a-request
return doc['a'].value;
\"\"\"

  }
}
GET /already-slashed
PUT _index_template/broken
{ \"x\": \"\"\"unclosed
";
    let reqs = console_requests(text);
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(reqs[0].url, "/scripts/my-script");
    assert_eq!(reqs[0].line, 2);
    let Body::Inline(ref body) = reqs[0].body else {
        panic!("expected inline body");
    };
    let parsed: serde_json::Value =
        serde_json::from_str(body).expect("valid JSON after triple quotes");
    assert_eq!(
        parsed["script"]["source"].as_str(),
        Some("\n# not a comment\nGET /not-a-request\nreturn doc['a'].value;\n")
    );

    assert_eq!(reqs[1].url, "/already-slashed");
    assert_eq!(reqs[1].body, Body::None);
    assert_eq!(reqs[2].url, "/_index_template/broken");
    assert_eq!(reqs[2].body, Body::Inline("{ \"x\": \"\"\"unclosed".into()));
}
