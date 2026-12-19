//! HTTP GET with a body size limit, strict URL validation, and safe redirect
//! handling, as used for release metadata and assets.

use std::io;
use std::time::Duration;

/// Same cap as the packaging scripts' `MAX_FILE`.
pub const MAX_DOWNLOAD: u64 = 200 * 1024 * 1024;
/// Cap for release metadata and checksum files.
pub const MAX_METADATA: u64 = 1024 * 1024;
/// Longest wait for the connection, the response head or any single read.
/// A slow but moving download never hits it; a silent server does.
pub const STALL: Duration = Duration::from_secs(30);

const MAX_REDIRECTS: usize = 5;

/// Extracts `(scheme, host)` from an ASCII HTTP(S) URL without control/whitespace chars.
fn parse_scheme_host(url: &str) -> Result<(&str, &str), String> {
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL contains invalid whitespace or control characters".into());
    }
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| "URL must include an http:// or https:// scheme".to_string())?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("URL authority is empty or contains userinfo".into());
    }
    let host = if let Some(after) = authority.strip_prefix('[') {
        after
            .split_once(']')
            .map(|(h, _)| h)
            .ok_or_else(|| "malformed IPv6 host".to_string())?
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Err("URL host is empty".into());
    }
    Ok((scheme, host))
}

/// True for GitHub release and asset CDN hosts.
pub fn is_github_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "api.github.com"
            | "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    ) || lower.ends_with(".githubusercontent.com")
}

fn is_loopback(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    matches!(lower.as_str(), "127.0.0.1" | "::1" | "localhost")
}

/// Validates an update URL: requires `https://` (allowing `http://` only on
/// loopback for local test stubs) and optionally pins the host to GitHub.
pub fn validate_url(url: &str, require_github_host: bool) -> Result<(), String> {
    let (scheme, host) = parse_scheme_host(url)?;
    match scheme {
        "https" => {
            if require_github_host && !is_github_host(host) {
                return Err(format!("refusing non-GitHub update host `{host}`"));
            }
            Ok(())
        }
        "http" if !require_github_host && is_loopback(host) => Ok(()),
        "http" => Err("plain HTTP update URLs are only permitted on loopback".into()),
        other => Err(format!("unsupported URL scheme `{other}`")),
    }
}

/// Downloads `url`, failing when the body exceeds `limit` bytes; the error
/// names the URL.
pub fn download(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    get(url, limit).map_err(|e| format!("{url}: {e}"))
}

/// Like [`download`], but keeps the `ureq` error so callers can tell a 404.
pub fn get(url: &str, limit: u64) -> Result<Vec<u8>, ureq::Error> {
    get_with_stall(url, limit, STALL)
}

/// [`get`] with its own stall timeout, so tests need not wait [`STALL`].
pub fn get_with_stall(url: &str, limit: u64, stall: Duration) -> Result<Vec<u8>, ureq::Error> {
    let invalid = |msg: String| ureq::Error::Io(io::Error::new(io::ErrorKind::InvalidInput, msg));
    validate_url(url, false).map_err(invalid)?;
    let (_, initial_host) = parse_scheme_host(url).map_err(invalid)?;
    let pin_github = is_github_host(initial_host);
    let mut current = url.to_string();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(stall))
        .timeout_recv_response(Some(stall))
        .timeout_per_read(Some(stall))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();

    for _ in 0..=MAX_REDIRECTS {
        let mut response = agent
            .get(&current)
            .header("User-Agent", concat!("svelo/", env!("CARGO_PKG_VERSION")))
            .header("Accept", "application/vnd.github+json")
            .call()?;
        let code = response.status().as_u16();
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| invalid("redirect without Location header".into()))?;
            if current.starts_with("https://") && !location.starts_with("https://") {
                return Err(invalid(
                    "refusing HTTPS-to-non-HTTPS redirect during update".into(),
                ));
            }
            validate_url(location, pin_github).map_err(invalid)?;
            current = location.to_string();
            continue;
        }
        if code >= 400 {
            return Err(ureq::Error::StatusCode(code));
        }
        return response.body_mut().with_config().limit(limit).read_to_vec();
    }
    Err(invalid("too many redirects".into()))
}

#[cfg(test)]
mod tests {
    use super::validate_url;

    #[test]
    fn rejects_non_https_and_non_github_hosts() {
        assert!(validate_url("https://api.github.com/repos/a/b", true).is_ok());
        assert!(validate_url("https://objects.githubusercontent.com/x", true).is_ok());
        assert!(validate_url("https://evil.example/x", true).is_err());
        assert!(validate_url("http://evil.example/x", false).is_err());
        assert!(validate_url("file:///etc/passwd", false).is_err());
        assert!(validate_url("http://127.0.0.1:8080/test", false).is_ok());
        assert!(validate_url("http://127.0.0.1:8080/test", true).is_err());
    }
}
