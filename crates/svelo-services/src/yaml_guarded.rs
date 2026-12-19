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
