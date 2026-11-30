pub mod github;
pub mod gitlab;
#[cfg(test)]
mod provider_test;

pub use github::GitHubClient;
pub use gitlab::GitLabClient;

use crate::domain::ApplicationError;
use std::net::IpAddr;
use std::time::Duration;

/// Validates a custom GitHub/GitLab instance URL to prevent SSRF and cleartext token leakage.
pub fn validate_provider_instance_url(raw_url: &str) -> Result<String, ApplicationError> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    let parsed = reqwest::Url::parse(trimmed).map_err(|error| {
        ApplicationError::InvalidInput(format!("Invalid provider instance URL: {}", error))
    })?;

    if parsed.scheme() != "https" {
        return Err(ApplicationError::InvalidInput(
            "Provider instance URL must use https://".into(),
        ));
    }

    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(ApplicationError::InvalidInput(
            "Provider instance URL cannot contain credentials, query parameters, or fragments"
                .into(),
        ));
    }

    let host = parsed.host_str().ok_or_else(|| {
        ApplicationError::InvalidInput("Provider instance URL must include a host".into())
    })?;

    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return Err(ApplicationError::InvalidInput(
            "Loopback provider instance hosts are not permitted".into(),
        ));
    }

    if let Ok(ip) = host.parse::<IpAddr>() {
        let is_disallowed_ip = match ip {
            IpAddr::V4(v4) => {
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_multicast()
            }
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        };
        if is_disallowed_ip {
            return Err(ApplicationError::InvalidInput(
                "Private, loopback, or link-local IP addresses are not permitted for provider instances".into(),
            ));
        }
    }

    Ok(trimmed.to_string())
}

/// Builds a hardened HTTP client with disabled redirects and a strict request timeout.
pub fn build_hardened_http_client() -> Result<reqwest::Client, ApplicationError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|error| {
            ApplicationError::ProviderError(format!("Failed to build HTTP client: {}", error))
        })
}

/// Percent-encodes a single URL path segment according to RFC 3986 unreserved characters.
pub fn percent_encode_path_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.as_bytes() {
        let is_unreserved = byte.is_ascii_alphanumeric()
            || *byte == b'-'
            || *byte == b'_'
            || *byte == b'.'
            || *byte == b'~';
        if is_unreserved {
            encoded.push(*byte as char);
        } else {
            encoded.push_str(&format!("%{:02X}", byte));
        }
    }
    encoded
}

/// Extracts a clean, human-readable error message from a GitHub/GitLab JSON or text response body.
pub fn extract_provider_error_detail(raw_body: &str) -> String {
    let trimmed = raw_body.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    if let Ok(json_value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        let base_message = json_value
            .get("message")
            .and_then(|v| v.as_str())
            .or_else(|| json_value.get("error_description").and_then(|v| v.as_str()))
            .or_else(|| json_value.get("error").and_then(|v| v.as_str()));

        let nested_detail = json_value
            .get("errors")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|first| {
                first
                    .get("message")
                    .and_then(|m| m.as_str())
                    .or_else(|| first.as_str())
            });

        match (base_message, nested_detail) {
            (Some(base), Some(detail)) if !detail.is_empty() && detail != base => {
                return format!("{}: {}", base, detail);
            }
            (Some(base), _) if !base.is_empty() => return base.to_string(),
            (_, Some(detail)) if !detail.is_empty() => return detail.to_string(),
            _ => {}
        }
    }

    trimmed.to_string()
}

/// Maps a non-2xx provider HTTP response into a structured, user-friendly ApplicationError.
pub async fn map_provider_http_error(
    provider_name: &str,
    action_label: &str,
    response: reqwest::Response,
) -> ApplicationError {
    let status = response.status();
    let retry_after_seconds = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.parse::<u64>().ok());

    let raw_body = response.text().await.unwrap_or_default();
    let detail = extract_provider_error_detail(&raw_body);

    if status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || (status == reqwest::StatusCode::FORBIDDEN && retry_after_seconds.is_some())
    {
        return ApplicationError::RateLimitExceeded {
            retry_after_seconds: retry_after_seconds.unwrap_or(60),
        };
    }

    if status == reqwest::StatusCode::UNAUTHORIZED {
        return ApplicationError::AuthenticationError(format!(
            "{} authentication failed (HTTP 401): {}",
            provider_name,
            if detail.is_empty() {
                "Invalid or expired access token".to_string()
            } else {
                detail
            }
        ));
    }

    if detail.is_empty() {
        ApplicationError::ProviderError(format!(
            "{} {} failed (HTTP {})",
            provider_name, action_label, status
        ))
    } else {
        ApplicationError::ProviderError(format!(
            "{} {} failed (HTTP {}): {}",
            provider_name, action_label, status, detail
        ))
    }
}
