//! Datastore settings the reader does not understand: they yield a diagnostic with
//! the setting name, never the value (it may hold credentials).
use super::service_datastore_settings::{MAX_VALUE, Settings, parse_url, setting_name, url_key};
use svelo_core::ServiceTopology;
use svelo_flow_common::support::diagnostic;

/// Whether a setting is kept for datastore resolution: a datastore setting name, any
/// value that is a datastore connection URL, or a value that is reported as unread.
pub(super) fn relevant(key: &str, value: &str) -> bool {
    (value.len() <= MAX_VALUE && (setting_name(key) || parse_url(value).is_some()))
        || unread(key, value).is_some()
}

/// The diagnostic text for a setting that is read neither as a URL nor as a host,
/// port or name; `None` when it is read or is no datastore setting at all.
pub(super) fn unread(key: &str, value: &str) -> Option<String> {
    if value.len() > MAX_VALUE {
        return setting_name(key)
            .then(|| format!("datastore value over {MAX_VALUE} bytes not read: {key}"));
    }
    let lower = value.trim().to_ascii_lowercase();
    // Interpolated values are not literal; web URLs under a URL key are no datastores.
    if lower.contains('$') || parse_url(&lower).is_some() {
        return None;
    }
    let prefixed = lower.starts_with("jdbc:") || lower.starts_with("r2dbc:");
    let keyed = url_key(key)
        && lower.contains("://")
        && !lower.starts_with("http://")
        && !lower.starts_with("https://");
    (prefixed || keyed).then(|| format!("datastore URL not read: {key}"))
}

/// A Spring datasource property is a connection URL whatever its value looks like.
pub(super) fn unread_spring(key: &str, value: &str) -> Option<String> {
    if value.len() > MAX_VALUE {
        return Some(format!(
            "datastore value over {MAX_VALUE} bytes not read: {key}"
        ));
    }
    let value = value.trim();
    (!value.is_empty() && !value.contains('$') && parse_url(value).is_none())
        .then(|| format!("datastore URL not read: {key}"))
}

/// Reports every setting of one workload that is not read.
pub(super) fn report(report: &mut ServiceTopology, file: &str, service: &str, env: &Settings) {
    let service = service.rsplit(':').next().unwrap_or(service);
    for (key, (value, _)) in env {
        if let Some(message) = unread(key, value) {
            diagnostic(report, file, Some(service), message);
        }
    }
}
