//! Open a URL in the default browser (security advisories, release pages, UI-flow screens).

use std::process::Command;

/// Validates that `url` is a clean `http://` or `https://` URL with a non-empty
/// host and no whitespace or control characters (blocks `file://`, UNC paths,
/// local binaries, and option-flag injection).
pub fn validate_browser_url(url: &str) -> Result<(), String> {
    if url.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("refusing URL with whitespace or control characters".into());
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| "only http:// and https:// URLs can be opened in the browser".to_string())?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("");
    if host.is_empty() || authority.contains('@') {
        return Err("invalid browser URL host".into());
    }
    Ok(())
}

/// Open `url` in the default browser. Always enforces `http://`/`https://`
/// validation first. On Windows uses `rundll32` instead of `cmd /C start`,
/// which would treat `&` in a URL as a command separator.
pub fn open_in_browser(url: &str) -> Result<(), String> {
    validate_browser_url(url)?;
    let status = if cfg!(target_os = "macos") {
        Command::new("open").args(["--", url]).status()
    } else if cfg!(windows) {
        Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .status()
    } else {
        Command::new("xdg-open").arg(url).status()
    };
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("browser opener exited with {s}")),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::validate_browser_url;

    #[test]
    fn browser_url_allows_http_and_rejects_dangerous_schemes() {
        assert!(validate_browser_url("https://localhost:3000/orders").is_ok());
        assert!(validate_browser_url("http://127.0.0.1:8080/a?b=1&c=2").is_ok());
        for bad in [
            "",
            "file:///etc/passwd",
            "\\\\attacker\\share\\evil.exe",
            "-a Calculator",
            "javascript:alert(1)",
            "https://example.com/a\nb",
            "https://user@example.com/",
        ] {
            assert!(validate_browser_url(bad).is_err(), "must reject: {bad}");
        }
    }
}
