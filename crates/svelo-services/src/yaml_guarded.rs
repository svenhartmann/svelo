//! libyaml entry points that check the shared flow limit first, for readers whose functions
//! are at the compactness ceiling.
use serde::de::DeserializeOwned;
use svelo_core::yaml_limit::{too_many_flow_bytes, too_many_flow_bytes_in};

const LIMIT: &str = "more than the allowed number of `[` or `{` bytes";

pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    if too_many_flow_bytes_in(bytes) {
        return Err(LIMIT.into());
    }
    serde_yaml_ng::from_slice(bytes).map_err(|e| e.to_string())
}

pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    if too_many_flow_bytes(text) {
        return Err(LIMIT.into());
    }
    serde_yaml_ng::from_str(text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use svelo_core::yaml_limit::FLOW_BYTES;

    #[derive(Debug, Deserialize, PartialEq)]
    struct SampleDoc {
        name: String,
        ports: Vec<u16>,
        nested: Nested,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct Nested {
        enabled: bool,
        label: String,
    }

    #[test]
    fn valid_yaml_documents_parse_via_str_and_slice() {
        let yaml = "name: billing\nports:\n  - 8080\n  - 8443\nnested:\n  enabled: true\n  label: \"ütf8-wert\"\n";
        let expected = SampleDoc {
            name: "billing".into(),
            ports: vec![8080, 8443],
            nested: Nested {
                enabled: true,
                label: "ütf8-wert".into(),
            },
        };
        assert_eq!(from_str::<SampleDoc>(yaml).unwrap(), expected);
        assert_eq!(from_slice::<SampleDoc>(yaml.as_bytes()).unwrap(), expected);

        let err = from_str::<SampleDoc>("name: [unclosed").unwrap_err();
        assert_ne!(err, LIMIT);
    }

    #[test]
    fn flow_byte_limit_allows_exact_ceiling_and_rejects_excess() {
        let at_limit = format!("text: \"{}\"\n", "[".repeat(FLOW_BYTES));
        let parsed: serde_yaml_ng::Value = from_str(&at_limit).unwrap();
        assert_eq!(parsed["text"].as_str().unwrap().len(), FLOW_BYTES);
        assert!(from_slice::<serde_yaml_ng::Value>(at_limit.as_bytes()).is_ok());

        let cases = [
            format!("text: \"{}\"\n", "[".repeat(FLOW_BYTES + 1)),
            format!("text: \"{}\"\n", "{".repeat(FLOW_BYTES + 1)),
            format!(
                "text: \"{}{}\"\n",
                "[".repeat(FLOW_BYTES / 2 + 1),
                "{".repeat(FLOW_BYTES / 2)
            ),
            format!(
                "deep: {}{}",
                "[".repeat(FLOW_BYTES + 1),
                "]".repeat(FLOW_BYTES + 1)
            ),
        ];
        for case in &cases {
            assert_eq!(from_str::<serde_yaml_ng::Value>(case).unwrap_err(), LIMIT);
            assert_eq!(
                from_slice::<serde_yaml_ng::Value>(case.as_bytes()).unwrap_err(),
                LIMIT
            );
        }
    }

    #[test]
    fn deeply_nested_documents_below_flow_limit_are_rejected() {
        let deep_flow = format!("{}{}", "[".repeat(256), "]".repeat(256));
        assert!(from_str::<serde_yaml_ng::Value>(&deep_flow).is_err());
        assert!(from_slice::<serde_yaml_ng::Value>(deep_flow.as_bytes()).is_err());

        let mut deep_block = String::new();
        for depth in 0..256 {
            deep_block.push_str(&"  ".repeat(depth));
            deep_block.push_str("a:\n");
        }
        deep_block.push_str(&"  ".repeat(256));
        deep_block.push_str("1\n");
        assert!(from_str::<serde_yaml_ng::Value>(&deep_block).is_err());
        assert!(from_slice::<serde_yaml_ng::Value>(deep_block.as_bytes()).is_err());
    }

    #[test]
    fn yaml_alias_bomb_is_rejected_while_benign_alias_parses() {
        let benign = "base: &b\n  k: value\ncopy: *b\n";
        let ok: serde_yaml_ng::Value = from_str(benign).unwrap();
        assert_eq!(ok["copy"]["k"].as_str(), Some("value"));

        let mut bomb = String::from("items:\n  - &a0 [x, x, x, x, x, x, x, x, x]\n");
        for i in 1..10 {
            let refs = vec![format!("*a{}", i - 1); 9].join(", ");
            bomb.push_str(&format!("  - &a{i} [{refs}]\n"));
        }
        let err_str = from_str::<serde_yaml_ng::Value>(&bomb).unwrap_err();
        let err_slice = from_slice::<serde_yaml_ng::Value>(bomb.as_bytes()).unwrap_err();
        assert!(
            err_str.contains("repetition"),
            "expected repetition limit error, got: {err_str}"
        );
        assert!(
            err_slice.contains("repetition"),
            "expected repetition limit error, got: {err_slice}"
        );
    }

    #[test]
    fn invalid_utf8_slice_returns_error() {
        let bad_utf8: &[u8] = &[0xff, 0xfe, 0x00, 0x80];
        let err = from_slice::<serde_yaml_ng::Value>(bad_utf8).unwrap_err();
        assert_ne!(err, LIMIT);
    }
}
