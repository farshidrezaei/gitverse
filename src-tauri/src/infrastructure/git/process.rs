use crate::domain::{ApplicationError, GitBinaryInformation};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const DEFAULT_LOCAL_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_NETWORK_COMMAND_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_GIT_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

/// Determines appropriate execution timeout based on command arguments.
fn resolve_command_timeout(arguments: &[&str]) -> Duration {
    if arguments.is_empty() {
        return DEFAULT_LOCAL_COMMAND_TIMEOUT;
    }
    match arguments[0] {
        "clone" | "fetch" | "pull" | "push" | "ls-remote" | "submodule" => {
            DEFAULT_NETWORK_COMMAND_TIMEOUT
        }
        _ => DEFAULT_LOCAL_COMMAND_TIMEOUT,
    }
}

/// Parses Git version string (e.g. "git version 2.43.0" or "git version 2.56.0.windows.1")
/// and determines if version >= 2.18.0 (when porcelain v2 stabilized).
fn check_porcelain_v2_support(raw_version: &str) -> bool {
    let lower = raw_version.to_lowercase();
    let prefix = "git version ";
    if let Some(version_part) = lower.strip_prefix(prefix) {
        let clean_version = version_part.split_whitespace().next().unwrap_or("");
        let mut segments = clean_version.split('.');
        match (segments.next(), segments.next()) {
            (Some(major_str), Some(minor_str)) => {
                match (major_str.parse::<u32>(), minor_str.parse::<u32>()) {
                    (Ok(major), Ok(minor)) => (major > 2) || (major == 2 && minor >= 18),
                    _ => false,
                }
            }
            _ => false,
        }
    } else {
        false
    }
}

/// Safe, argument-array-based runner for executing Git commands without shell interpolation.
#[derive(Debug, Clone)]
pub struct GitProcessExecutor {
    executable_path: std::sync::Arc<std::sync::RwLock<PathBuf>>,
}

impl GitProcessExecutor {
    pub fn new(executable_path: PathBuf) -> Self {
        Self {
            executable_path: std::sync::Arc::new(std::sync::RwLock::new(executable_path)),
        }
    }

    /// Sets the executable path for subsequent git commands.
    pub fn set_executable_path(&self, new_path: PathBuf) {
        if let Ok(mut lock) = self.executable_path.write() {
            *lock = new_path;
        }
    }

    /// Returns the currently configured executable path.
    pub fn executable_path(&self) -> PathBuf {
        self.executable_path
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| PathBuf::from("git"))
    }

    /// Discovers and validates the native Git binary on the host machine.
    pub async fn discover_system_git(
        custom_path: Option<&str>,
    ) -> Result<GitBinaryInformation, ApplicationError> {
        let binary_to_test = if let Some(custom) = custom_path {
            if !custom.trim().is_empty() {
                PathBuf::from(custom.trim())
            } else {
                PathBuf::from("git")
            }
        } else {
            PathBuf::from("git")
        };

        let mut command = Command::new(&binary_to_test);
        command.arg("version");
        command.kill_on_drop(true);

        let output = tokio::time::timeout(Duration::from_secs(5), command.output())
            .await
            .map_err(|_| {
                ApplicationError::TimeoutOrCancelled(
                    "Git binary discovery timed out after 5 seconds".into(),
                )
            })?
            .map_err(|error| {
                ApplicationError::GitBinaryNotFound(format!(
                    "Failed to execute {:?}: {}",
                    binary_to_test, error
                ))
            })?;

        if !output.status.success() {
            let stderr_string = String::from_utf8_lossy(&output.stderr).to_string();
            return Err(ApplicationError::GitExecutionFailed {
                exit_code: output.status.code().unwrap_or(-1),
                message: stderr_string,
            });
        }

        let raw_version = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let has_porcelain_v2 = check_porcelain_v2_support(&raw_version);

        let resolved_path = if binary_to_test == Path::new("git") {
            // Find absolute path via which/where if available or return "git"
            "git".to_string()
        } else {
            binary_to_test.to_string_lossy().to_string()
        };

        Ok(GitBinaryInformation {
            executable_path: resolved_path,
            version_string: raw_version,
            is_valid: true,
            has_porcelain_v2_support: has_porcelain_v2,
        })
    }

    /// Executes a Git command safely with structured argument arrays.
    pub async fn execute_git_command(
        &self,
        working_directory: Option<&Path>,
        arguments: &[&str],
    ) -> Result<String, ApplicationError> {
        let current_path = self.executable_path();
        let mut command = Command::new(&current_path);

        if let Some(directory) = working_directory {
            command.current_dir(directory);
        }

        for argument in arguments {
            command.arg(argument);
        }

        let debug_command = format!("git {}", arguments.join(" "));
        crate::infrastructure::diagnostics::append_diagnostic_log("debug", &debug_command);
        tracing::debug!(
            "Git execution: {}",
            crate::infrastructure::diagnostics::sanitize_sensitive_string(&debug_command)
        );

        // Standardize locale to C and disable interactive prompts
        command.env("LC_ALL", "C");
        command.env("GIT_TERMINAL_PROMPT", "0");
        command.kill_on_drop(true);

        let timeout_duration = resolve_command_timeout(arguments);
        let execution_result = tokio::time::timeout(timeout_duration, command.output())
            .await
            .map_err(|_| {
                let raw_message = format!(
                    "Command 'git {:?}' timed out after {:?}",
                    arguments, timeout_duration
                );
                let message =
                    crate::infrastructure::diagnostics::sanitize_sensitive_string(&raw_message);
                crate::infrastructure::diagnostics::append_diagnostic_log("error", &message);
                ApplicationError::TimeoutOrCancelled(message)
            })?
            .map_err(|error| {
                let raw_message = format!("Failed to spawn process {:?}: {}", current_path, error);
                let message =
                    crate::infrastructure::diagnostics::sanitize_sensitive_string(&raw_message);
                crate::infrastructure::diagnostics::append_diagnostic_log("error", &message);
                ApplicationError::FilesystemError(message)
            })?;

        if !execution_result.status.success() {
            let raw_stderr = String::from_utf8_lossy(&execution_result.stderr)
                .trim()
                .to_string();
            let raw_stdout = String::from_utf8_lossy(&execution_result.stdout)
                .trim()
                .to_string();
            let raw_detail = if !raw_stderr.is_empty() {
                raw_stderr
            } else {
                raw_stdout
            };
            let exit_code = execution_result.status.code().unwrap_or(-1);
            let detail = if raw_detail.is_empty() {
                format!(
                    "Git command '{}' exited with status {}",
                    arguments.first().copied().unwrap_or("git"),
                    exit_code
                )
            } else {
                crate::infrastructure::diagnostics::sanitize_sensitive_string(&raw_detail)
            };
            let message = format!("Git command failed (exit code {}): {}", exit_code, detail);
            crate::infrastructure::diagnostics::append_diagnostic_log("warn", &message);
            return Err(ApplicationError::GitExecutionFailed {
                exit_code,
                message: detail,
            });
        }

        if execution_result.stdout.len() > MAX_GIT_OUTPUT_BYTES {
            return Err(ApplicationError::GitExecutionFailed {
                exit_code: 0,
                message: format!(
                    "Git output exceeded maximum allowed size ({} MB)",
                    MAX_GIT_OUTPUT_BYTES / (1024 * 1024)
                ),
            });
        }

        Ok(String::from_utf8_lossy(&execution_result.stdout).to_string())
    }

    /// Executes a Git command and returns exit code, stdout, and stderr without erroring on non-zero exit code.
    pub async fn execute_git_command_with_status(
        &self,
        working_directory: Option<&Path>,
        arguments: &[&str],
    ) -> Result<(i32, String, String), ApplicationError> {
        let current_path = self.executable_path();
        let mut command = Command::new(&current_path);

        if let Some(directory) = working_directory {
            command.current_dir(directory);
        }

        for argument in arguments {
            command.arg(argument);
        }

        command.env("LC_ALL", "C");
        command.env("GIT_TERMINAL_PROMPT", "0");
        command.kill_on_drop(true);

        let timeout_duration = resolve_command_timeout(arguments);
        let execution_result = tokio::time::timeout(timeout_duration, command.output())
            .await
            .map_err(|_| {
                let raw_message = format!(
                    "Command 'git {:?}' timed out after {:?}",
                    arguments, timeout_duration
                );
                ApplicationError::TimeoutOrCancelled(
                    crate::infrastructure::diagnostics::sanitize_sensitive_string(&raw_message),
                )
            })?
            .map_err(|error| {
                ApplicationError::FilesystemError(format!(
                    "Failed to spawn process {:?}: {}",
                    current_path, error
                ))
            })?;

        let exit_code = execution_result.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&execution_result.stdout).to_string();
        let stderr = String::from_utf8_lossy(&execution_result.stderr).to_string();

        Ok((exit_code, stdout, stderr))
    }

    /// Executes a Git command safely with standard input piped into the child process.
    pub async fn execute_git_command_with_stdin(
        &self,
        working_directory: Option<&Path>,
        arguments: &[&str],
        standard_input_bytes: &[u8],
    ) -> Result<String, ApplicationError> {
        let current_path = self.executable_path();
        let mut command = Command::new(&current_path);

        if let Some(directory) = working_directory {
            command.current_dir(directory);
        }

        for argument in arguments {
            command.arg(argument);
        }

        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        command.env("LC_ALL", "C");
        command.env("GIT_TERMINAL_PROMPT", "0");
        command.kill_on_drop(true);

        let mut child = command.spawn().map_err(|error| {
            ApplicationError::FilesystemError(format!(
                "Failed to spawn process {:?}: {}",
                current_path, error
            ))
        })?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(standard_input_bytes).await;
            let _ = stdin.flush().await;
            drop(stdin);
        }

        let timeout_duration = resolve_command_timeout(arguments);
        let execution_result = tokio::time::timeout(timeout_duration, child.wait_with_output())
            .await
            .map_err(|_| {
                let raw_message = format!(
                    "Command 'git {:?}' timed out after {:?}",
                    arguments, timeout_duration
                );
                ApplicationError::TimeoutOrCancelled(
                    crate::infrastructure::diagnostics::sanitize_sensitive_string(&raw_message),
                )
            })?
            .map_err(|error| {
                ApplicationError::FilesystemError(format!(
                    "Failed to read child process output: {}",
                    error
                ))
            })?;

        if !execution_result.status.success() {
            let raw_stderr = String::from_utf8_lossy(&execution_result.stderr)
                .trim()
                .to_string();
            let raw_stdout = String::from_utf8_lossy(&execution_result.stdout)
                .trim()
                .to_string();
            let raw_detail = if !raw_stderr.is_empty() {
                raw_stderr
            } else {
                raw_stdout
            };
            let exit_code = execution_result.status.code().unwrap_or(-1);
            let detail = if raw_detail.is_empty() {
                format!(
                    "Git command '{}' exited with status {}",
                    arguments.first().copied().unwrap_or("git"),
                    exit_code
                )
            } else {
                crate::infrastructure::diagnostics::sanitize_sensitive_string(&raw_detail)
            };
            let message = format!(
                "Git command with stdin failed (exit code {}): {}",
                exit_code, detail
            );
            crate::infrastructure::diagnostics::append_diagnostic_log("warn", &message);
            return Err(ApplicationError::GitExecutionFailed {
                exit_code,
                message: detail,
            });
        }

        if execution_result.stdout.len() > MAX_GIT_OUTPUT_BYTES {
            return Err(ApplicationError::GitExecutionFailed {
                exit_code: 0,
                message: format!(
                    "Git output exceeded maximum allowed size ({} MB)",
                    MAX_GIT_OUTPUT_BYTES / (1024 * 1024)
                ),
            });
        }

        Ok(String::from_utf8_lossy(&execution_result.stdout).to_string())
    }

    /// Executes a Git command and returns the raw stdout bytes (for binary files, images, etc.).
    pub async fn execute_git_command_raw(
        &self,
        working_directory: Option<&Path>,
        arguments: &[&str],
    ) -> Result<Vec<u8>, ApplicationError> {
        let current_path = self.executable_path();
        let mut command = Command::new(&current_path);

        if let Some(directory) = working_directory {
            command.current_dir(directory);
        }

        for argument in arguments {
            command.arg(argument);
        }

        command.env("LC_ALL", "C");
        command.env("GIT_TERMINAL_PROMPT", "0");
        command.kill_on_drop(true);

        let timeout_duration = resolve_command_timeout(arguments);
        let execution_result = tokio::time::timeout(timeout_duration, command.output())
            .await
            .map_err(|_| {
                let raw_message = format!(
                    "Command 'git {:?}' timed out after {:?}",
                    arguments, timeout_duration
                );
                ApplicationError::TimeoutOrCancelled(
                    crate::infrastructure::diagnostics::sanitize_sensitive_string(&raw_message),
                )
            })?
            .map_err(|error| {
                ApplicationError::FilesystemError(format!(
                    "Failed to spawn process {:?}: {}",
                    current_path, error
                ))
            })?;

        if !execution_result.status.success() {
            let raw_stderr = String::from_utf8_lossy(&execution_result.stderr)
                .trim()
                .to_string();
            let raw_stdout = String::from_utf8_lossy(&execution_result.stdout)
                .trim()
                .to_string();
            let raw_detail = if !raw_stderr.is_empty() {
                raw_stderr
            } else {
                raw_stdout
            };
            let exit_code = execution_result.status.code().unwrap_or(-1);
            let detail = if raw_detail.is_empty() {
                format!(
                    "Git command '{}' exited with status {}",
                    arguments.first().copied().unwrap_or("git"),
                    exit_code
                )
            } else {
                crate::infrastructure::diagnostics::sanitize_sensitive_string(&raw_detail)
            };
            let message = format!(
                "Git raw command failed (exit code {}): {}",
                exit_code, detail
            );
            crate::infrastructure::diagnostics::append_diagnostic_log("warn", &message);
            return Err(ApplicationError::GitExecutionFailed {
                exit_code,
                message: detail,
            });
        }

        if execution_result.stdout.len() > MAX_GIT_OUTPUT_BYTES {
            return Err(ApplicationError::GitExecutionFailed {
                exit_code: 0,
                message: format!(
                    "Git raw output exceeded maximum allowed size ({} MB)",
                    MAX_GIT_OUTPUT_BYTES / (1024 * 1024)
                ),
            });
        }

        Ok(execution_result.stdout)
    }
}
