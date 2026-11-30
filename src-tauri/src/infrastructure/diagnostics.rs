use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const MAXIMUM_DIAGNOSTIC_LOG_ENTRIES: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiagnosticLogEntry {
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticBundle {
    pub application_version: String,
    pub operating_system: String,
    pub architecture: String,
    pub git_binary_path: String,
    pub git_version: String,
    pub current_repository_path: Option<String>,
    pub generated_at_iso: String,
    pub connected_providers: Vec<String>,
    pub recent_log_entries: Vec<DiagnosticLogEntry>,
}

struct DiagnosticLoggerState {
    log_entries: VecDeque<DiagnosticLogEntry>,
    log_file_path: Option<PathBuf>,
}

static DIAGNOSTIC_LOGGER: OnceLock<Mutex<DiagnosticLoggerState>> = OnceLock::new();

fn get_logger_state() -> &'static Mutex<DiagnosticLoggerState> {
    DIAGNOSTIC_LOGGER.get_or_init(|| {
        Mutex::new(DiagnosticLoggerState {
            log_entries: VecDeque::with_capacity(MAXIMUM_DIAGNOSTIC_LOG_ENTRIES),
            log_file_path: None,
        })
    })
}

/// Redacts any sensitive tokens, passwords, or URLs before recording.
pub fn sanitize_sensitive_string(raw_text: &str) -> String {
    let mut sanitized = raw_text.to_string();

    // Redact Git HTTP URLs with credentials: protocol://user:token@host (preserving whitespace/newlines)
    if sanitized.contains("://") && sanitized.contains('@') {
        let mut rebuilt = String::with_capacity(sanitized.len());
        let mut cursor = 0;
        for (idx, ch) in sanitized.char_indices() {
            if ch.is_whitespace() {
                let token = &sanitized[cursor..idx];
                rebuilt.push_str(&redact_url_credentials(token));
                rebuilt.push(ch);
                cursor = idx + ch.len_utf8();
            }
        }
        rebuilt.push_str(&redact_url_credentials(&sanitized[cursor..]));
        sanitized = rebuilt;
    }

    // Redact GitHub Personal Access Tokens and installation/user tokens
    for token_prefix in ["ghp_", "gho_", "ghs_", "ghu_", "ghr_", "github_pat_"] {
        while let Some(index) = sanitized.find(token_prefix) {
            let end = find_token_end(&sanitized, index);
            sanitized.replace_range(index..end, "***REDACTED_GITHUB_TOKEN***");
        }
    }

    // Redact GitLab Personal Access Tokens (glpat-*)
    while let Some(index) = sanitized.find("glpat-") {
        let end = find_token_end(&sanitized, index);
        sanitized.replace_range(index..end, "***REDACTED_GITLAB_TOKEN***");
    }

    // Redact Bearer, Basic, and PRIVATE-TOKEN headers (ASCII case-insensitive, UTF-8 safe)
    redact_ascii_prefix(&mut sanitized, "bearer ", "***REDACTED_BEARER***");
    redact_ascii_prefix(&mut sanitized, "basic ", "***REDACTED_BASIC***");
    redact_ascii_prefix(&mut sanitized, "private-token:", "***REDACTED_TOKEN***");
    redact_ascii_prefix(&mut sanitized, "access_token=", "***REDACTED_TOKEN***");
    redact_ascii_prefix(&mut sanitized, "private_token=", "***REDACTED_TOKEN***");
    redact_ascii_prefix(&mut sanitized, "token=", "***REDACTED_TOKEN***");

    sanitized
}

fn redact_url_credentials(token: &str) -> String {
    if token.contains("://")
        && token.contains('@')
        && let Some((proto, rest)) = token.split_once("://")
        && let Some((_, host_and_path)) = rest.split_once('@')
    {
        return format!("{}://***@{}", proto, host_and_path);
    }
    token.to_string()
}

fn find_token_end(text: &str, start: usize) -> usize {
    text[start..]
        .find(|character: char| {
            character.is_whitespace()
                || character == '"'
                || character == '\''
                || character == '&'
                || character == ';'
        })
        .map(|offset| start + offset)
        .unwrap_or(text.len())
}

fn redact_ascii_prefix(text: &mut String, prefix_lower: &str, replacement: &str) {
    let prefix_bytes = prefix_lower.as_bytes();
    let mut search_from = 0;
    while search_from < text.len() {
        let bytes = text.as_bytes();
        let Some(relative_pos) = bytes[search_from..]
            .windows(prefix_bytes.len())
            .position(|window| window.eq_ignore_ascii_case(prefix_bytes))
        else {
            break;
        };
        let match_start = search_from + relative_pos;
        let value_start = match_start + prefix_bytes.len();
        if !text.is_char_boundary(value_start) {
            search_from = match_start + 1;
            continue;
        }
        let trimmed_offset = text[value_start..]
            .find(|c: char| !c.is_whitespace())
            .unwrap_or(0);
        let token_start = value_start + trimmed_offset;
        let token_end = find_token_end(text, token_start);
        if token_end > token_start && !text[token_start..token_end].starts_with("***REDACTED_") {
            text.replace_range(token_start..token_end, replacement);
            search_from = token_start + replacement.len();
        } else {
            search_from = token_end.max(value_start);
        }
    }
}

/// Sets the persistent log file destination on disk.
pub fn configure_diagnostic_log_file(file_path: PathBuf) {
    if let Ok(mut state) = get_logger_state().lock() {
        state.log_file_path = Some(file_path);
    }
}

/// Appends a sanitized log entry into the circular buffer and active log file.
pub fn append_diagnostic_log(level: &str, raw_message: &str) {
    let sanitized_message = sanitize_sensitive_string(raw_message);
    let entry = DiagnosticLogEntry {
        timestamp: Utc::now().to_rfc3339(),
        level: level.to_uppercase(),
        message: sanitized_message,
    };

    if let Ok(mut state) = get_logger_state().lock() {
        if state.log_entries.len() >= MAXIMUM_DIAGNOSTIC_LOG_ENTRIES {
            state.log_entries.pop_front();
        }
        state.log_entries.push_back(entry.clone());

        if let Some(ref path) = state.log_file_path {
            const MAX_LOG_FILE_BYTES: u64 = 5 * 1024 * 1024;
            let should_truncate = std::fs::metadata(path)
                .map(|meta| meta.len() >= MAX_LOG_FILE_BYTES)
                .unwrap_or(false);
            let mut options = OpenOptions::new();
            options.create(true).write(true);
            if should_truncate {
                options.truncate(true);
            } else {
                options.append(true);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            if let Ok(mut file) = options.open(path) {
                let _ = writeln!(
                    file,
                    "[{}] [{}] {}",
                    entry.timestamp, entry.level, entry.message
                );
            }
        }
    }
}

/// Retrieves the most recent diagnostic log entries.
pub fn get_recent_diagnostic_logs(maximum_count: usize) -> Vec<DiagnosticLogEntry> {
    if let Ok(state) = get_logger_state().lock() {
        let count = state.log_entries.len();
        let skip_count = count.saturating_sub(maximum_count);
        state.log_entries.iter().skip(skip_count).cloned().collect()
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_redacts_credentials_in_git_url() {
        let input = "remote add origin https://oauth2:secret_password@gitlab.com/group/project.git";
        let sanitized = sanitize_sensitive_string(input);
        assert!(!sanitized.contains("secret_password"));
        assert!(sanitized.contains("https://***@gitlab.com/group/project.git"));
    }

    #[test]
    fn test_sanitize_redacts_github_personal_access_token() {
        let input = "Connecting with token ghp_ABC123XYZ999 to API";
        let sanitized = sanitize_sensitive_string(input);
        assert!(!sanitized.contains("ghp_ABC123XYZ999"));
        assert!(sanitized.contains("***REDACTED_GITHUB_TOKEN***"));
    }

    #[test]
    fn test_sanitize_redacts_gitlab_personal_access_token() {
        let input = "Header PRIVATE-TOKEN: glpat-secrettoken123456";
        let sanitized = sanitize_sensitive_string(input);
        assert!(!sanitized.contains("glpat-secrettoken123456"));
        assert!(sanitized.contains("***REDACTED_GITLAB_TOKEN***"));
    }

    #[test]
    fn test_sanitize_redacts_bearer_token() {
        let input = "Authorization: Bearer eyJhbGciOiJIUzI1NiIsIn";
        let sanitized = sanitize_sensitive_string(input);
        assert!(!sanitized.contains("eyJhbGciOiJIUzI1NiIsIn"));
        assert!(sanitized.contains("***REDACTED_BEARER***"));
    }

    #[test]
    fn test_diagnostic_logger_stores_and_caps_entries() {
        for index in 0..10 {
            append_diagnostic_log("info", &format!("Log message {}", index));
        }

        let logs = get_recent_diagnostic_logs(5);
        assert_eq!(logs.len(), 5);
        assert_eq!(logs.last().unwrap().message, "Log message 9");
    }

    #[test]
    fn test_sanitize_handles_non_ascii_and_multiple_tokens() {
        let input = "İstanbul Bearer secret1 and Bearer secret2 Basic dXNlcjpwYXNz";
        let sanitized = sanitize_sensitive_string(input);
        assert!(!sanitized.contains("secret1"));
        assert!(!sanitized.contains("secret2"));
        assert!(!sanitized.contains("dXNlcjpwYXNz"));
    }
}
