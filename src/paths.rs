//! Per-user filesystem locations shared across modules.

use std::path::PathBuf;

/// Per-user data root: `~/.local/share/cogz` on Unix,
/// `%LOCALAPPDATA%\cogz` on Windows. `None` when no home/app-data
/// directory is resolvable.
pub fn data_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        // home_dir() reads HOME, then falls back to the passwd entry, so
        // hooks and services started with an empty environment still
        // resolve the account's own directory.
        if let Some(home) = std::env::home_dir().filter(|h| !h.as_os_str().is_empty()) {
            return Some(home.join(".local/share/cogz"));
        }
    }
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("LOCALAPPDATA") {
            return Some(PathBuf::from(appdata).join("cogz"));
        }
    }
    None
}

/// Transient per-user state: debounce markers, background task ID
/// files. Shared `/tmp` is world-readable and lets one user's stale
/// marker shadow another's — state here is private to the account.
/// Falls back to the shared temp dir only when no per-user data dir
/// exists (e.g. a bare container with no HOME).
pub fn state_dir() -> PathBuf {
    data_dir()
        .map(|d| d.join("state"))
        .unwrap_or_else(std::env::temp_dir)
}

/// Environment variable that disables libgit2's repository-owner check.
pub const GIT_TRUST_ALL_OWNERS_ENV: &str = "COGZ_GIT_TRUST_ALL_OWNERS";

/// Disable libgit2's `safe.directory` owner check when
/// `COGZ_GIT_TRUST_ALL_OWNERS=1`. The container image sets it: its fixed
/// `cogz` user rarely matches the uid owning a mounted repo, and the
/// check would otherwise make every git-backed feature return nothing.
/// Call before any other thread starts.
pub fn apply_git_owner_trust() {
    if std::env::var(GIT_TRUST_ALL_OWNERS_ENV).as_deref() != Ok("1") {
        return;
    }
    // SAFETY: called at startup before other threads use libgit2.
    if let Err(e) = unsafe { git2::opts::set_verify_owner_validation(false) } {
        tracing::warn!("could not disable git owner validation: {e}");
    }
}
