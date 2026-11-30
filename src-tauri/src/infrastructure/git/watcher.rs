use notify_debouncer_mini::{DebounceEventResult, new_debouncer, notify::RecursiveMode};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// Checks if a file path belongs to high-frequency or build directories that should not trigger Git status refreshes.
pub fn is_ignored_path(path: &Path) -> bool {
    let mut previous_was_git_dir = false;
    for component in path.components() {
        let name = component.as_os_str().to_string_lossy();
        if name == "node_modules"
            || name == "target"
            || name == ".output"
            || name == ".nuxt"
            || name == "dist"
            || name == "build"
            || name == ".cache"
            || name == ".turbo"
            || name == ".next"
            || name == "vendor"
            || name == "__pycache__"
            || name == ".venv"
            || (previous_was_git_dir && (name == "objects" || name == "logs" || name == "hooks"))
        {
            return true;
        }
        previous_was_git_dir = name == ".git";
    }
    false
}

pub struct RepositoryWatcherManager {
    active_stop_flag: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl RepositoryWatcherManager {
    pub fn new() -> Self {
        Self {
            active_stop_flag: Arc::new(Mutex::new(None)),
        }
    }

    /// Starts watching the specified repository path and emits 'repository://status-changed' on file modifications.
    pub fn watch_repository(&self, app_handle: AppHandle, repository_path: &Path) {
        let repo_path = repository_path.to_path_buf();
        let stop_flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = self.active_stop_flag.lock() {
            if let Some(previous_flag) = guard.take() {
                previous_flag.store(true, Ordering::SeqCst);
            }
            *guard = Some(stop_flag.clone());
        }

        std::thread::spawn(move || {
            let (tx, rx) = std::sync::mpsc::channel();

            let mut debouncer = match new_debouncer(Duration::from_millis(350), tx) {
                Ok(debouncer) => debouncer,
                Err(error) => {
                    tracing::error!("Failed to create file debouncer: {:?}", error);
                    return;
                }
            };

            if let Err(error) = debouncer
                .watcher()
                .watch(&repo_path, RecursiveMode::Recursive)
            {
                let message = format!(
                    "Failed to watch repository directory {:?}: {:?}",
                    repo_path, error
                );
                crate::infrastructure::diagnostics::append_diagnostic_log("warn", &message);
                tracing::error!("{}", message);
                return;
            }

            tracing::info!("Started real-time file watcher on {:?}", repo_path);

            while !stop_flag.load(Ordering::SeqCst) {
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(DebounceEventResult::Ok(events)) => {
                        if stop_flag.load(Ordering::SeqCst) {
                            break;
                        }
                        let has_relevant_change =
                            events.iter().any(|event| !is_ignored_path(&event.path));

                        if has_relevant_change {
                            tracing::debug!(
                                "Detected relevant file change, emitting status event to frontend"
                            );
                            let _ = app_handle.emit("repository://status-changed", ());
                        }
                    }
                    Ok(DebounceEventResult::Err(errors)) => {
                        let message = format!("Watcher error events: {:?}", errors);
                        crate::infrastructure::diagnostics::append_diagnostic_log("warn", &message);
                        tracing::warn!("{}", message);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }

            tracing::info!("Stopped file watcher on {:?}", repo_path);
        });
    }

    pub fn stop_watching(&self) {
        if let Ok(mut guard) = self.active_stop_flag.lock()
            && let Some(flag) = guard.take()
        {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

impl Default for RepositoryWatcherManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_ignored_path() {
        assert!(is_ignored_path(Path::new(
            "/project/node_modules/vue/package.json"
        )));
        assert!(is_ignored_path(Path::new("/project/target/debug/app")));
        assert!(is_ignored_path(Path::new("/project/.git/objects/3a/d5d4c")));
        assert!(is_ignored_path(Path::new(
            "/project/.output/server/index.mjs"
        )));
        assert!(is_ignored_path(Path::new("/project/.nuxt/types/app.d.ts")));

        // Normal tracked source files must NOT be ignored
        assert!(!is_ignored_path(Path::new("/project/src/main.rs")));
        assert!(!is_ignored_path(Path::new("/project/app/pages/index.vue")));
        assert!(!is_ignored_path(Path::new("/project/.git/HEAD")));
        assert!(!is_ignored_path(Path::new("/project/.git/index")));
    }
}
