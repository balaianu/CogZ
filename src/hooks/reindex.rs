//! Hook-triggered background reindex. Spawns a detached `cogz
//! reindex-bg` process so hooks return immediately without blocking
//! on reindex. Includes a debounce mechanism to avoid redundant
//! reindexes when multiple hooks fire in quick succession.

use std::path::{Path, PathBuf};

/// Debounce window in seconds. If a background reindex was triggered
/// within this window, subsequent triggers are skipped.
const DEBOUNCE_SECONDS: i64 = 60;

/// Age after which a debounce marker is considered dead. Markers
/// outlive their usefulness the moment the debounce window passes;
/// without a sweep, markers for deleted repos (worktrees, scratch
/// clones) accumulate in the temp dir forever.
const SWEEP_AGE_SECONDS: u64 = 3600;

/// What came of a spawn attempt — callers use it to pick the notice
/// they surface, since a skipped spawn and a tripped breaker are very
/// different states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnOutcome {
    Spawned,
    Debounced,
    NoDb,
    /// Too many consecutive worker failures — spawning more workers
    /// changes nothing, so the hook says so instead of looping.
    CircuitOpen,
    /// The process itself failed to spawn — systemic trouble (binary
    /// missing, resource exhaustion), counted toward the breaker.
    SpawnFailed,
}

/// Consecutive worker failures before the breaker trips. Below the
/// cap the next hook retries; at it, spawning stops until a worker
/// or a manual `cogz index` succeeds and clears the marker.
pub const FAILURE_BREAKER_LIMIT: u32 = 3;

/// Spawn a background reindex process for the given repo. The hook
/// returns immediately; the reindex runs in a detached process.
///
/// For `session_start`, `force` should be true (no debounce — this
/// is the primary recovery path and only fires once per session).
/// For `prompt_submit` and the migration handoff, `force` should be
/// false — a worker that is already running or already failing is not
/// helped by a spawn storm.
pub fn spawn_reindex_bg(repo: &Path, force: bool) -> SpawnOutcome {
    if failure_count(repo) >= FAILURE_BREAKER_LIMIT {
        tracing::warn!("reindex-bg: failure breaker open, not spawning");
        return SpawnOutcome::CircuitOpen;
    }
    if !force && is_debounced(repo) {
        tracing::debug!("reindex-bg: debounced, skipping");
        return SpawnOutcome::Debounced;
    }

    let db_path = match resolve_db_path(repo) {
        Some(p) => p,
        None => {
            tracing::debug!("reindex-bg: no DB found, skipping");
            return SpawnOutcome::NoDb;
        }
    };

    // Touch the debounce file BEFORE spawning. This closes the race
    // window where two hooks both check is_debounced (false), both
    // spawn, then both touch. If spawn fails, the debounce window
    // expires in 60s and the next call retries — acceptable since
    // spawn failures are usually systemic (binary missing, out of
    // memory) and won't resolve in seconds.
    if !force {
        let _ = touch_debounce_file(repo);
    }

    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("cogz"));

    // stderr goes to a log file, not the void: the worker is the only
    // migration and recovery path, and a silently failing worker is
    // a capture blackout nobody can diagnose. Appending is unbounded
    // in theory, but runs are debounced and failure loops stop at the
    // breaker, so growth stays small in practice.
    let log_path = repo.join(".cogz").join("reindex-bg.log");
    let log = crate::security::ensure_writeable_leaf(&log_path).and_then(|()| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
    });
    let stderr = match log {
        Ok(f) => std::process::Stdio::from(f),
        Err(e) => {
            tracing::warn!("reindex-bg: cannot open worker log: {e}");
            std::process::Stdio::null()
        }
    };

    let result = std::process::Command::new(&exe)
        .arg("reindex-bg")
        .arg("--repo")
        .arg(repo)
        .arg("--db")
        .arg(&db_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(stderr)
        .spawn();

    match result {
        Ok(child) => {
            tracing::info!(
                "reindex-bg: spawned background reindex (pid={})",
                child.id()
            );
            // Detach the child so it survives the parent's exit.
            drop(child);
            SpawnOutcome::Spawned
        }
        Err(e) => {
            tracing::warn!("reindex-bg: failed to spawn: {}", e);
            record_worker_failure(repo);
            SpawnOutcome::SpawnFailed
        }
    }
}

// ─── Failure circuit breaker ──────────────────────────────────────

/// The breaker's only state: a count of consecutive worker failures.
/// Lives in `.cogz` rather than the state dir because it is repo
/// state — the breaker must follow the repo, not the user.
fn failure_marker(repo: &Path) -> PathBuf {
    repo.join(".cogz").join(".bg.failures")
}

/// Consecutive worker failures recorded so far. A missing or
/// unreadable marker is zero — the breaker fails open, since a
/// spawn attempt is cheaper than a silent stall.
pub fn failure_count(repo: &Path) -> u32 {
    std::fs::read_to_string(failure_marker(repo))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// Record one worker failure. Returns the new count.
pub fn record_worker_failure(repo: &Path) -> u32 {
    let count = failure_count(repo).saturating_add(1);
    let marker = failure_marker(repo);
    // `write` truncates through a symlink — a planted marker leaf
    // would zero its target.
    if crate::security::ensure_writeable_leaf(&marker).is_ok() {
        let _ = std::fs::write(&marker, count.to_string());
    }
    count
}

/// Clear the failure count — a worker or a manual index succeeded,
/// so the breaker closes and background spawning resumes.
pub fn clear_worker_failures(repo: &Path) {
    let _ = std::fs::remove_file(failure_marker(repo));
}

/// Check whether a background reindex was triggered recently (within
/// the debounce window). Returns true if debounced (should skip).
fn is_debounced(repo: &Path) -> bool {
    let path = debounce_file(repo);
    let Some(metadata) = std::fs::metadata(&path).ok() else {
        return false;
    };
    let Some(modified) = metadata.modified().ok() else {
        return false;
    };
    let modified: chrono::DateTime<chrono::Utc> = modified.into();
    let elapsed = chrono::Utc::now().signed_duration_since(modified);
    elapsed.num_seconds() < DEBOUNCE_SECONDS
}

/// Write the debounce timestamp file — create_new on first touch,
/// mtime update on subsequent ones, never a follow through a
/// pre-planted link.
fn touch_debounce_file(repo: &Path) -> std::io::Result<()> {
    let path = debounce_file(repo);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        sweep_stale_debounce_files(parent);
    }
    match std::fs::File::options()
        .create_new(true)
        .write(true)
        .open(&path)
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let file = std::fs::File::options().write(true).open(&path)?;
            file.set_modified(std::time::SystemTime::now())
        }
        Err(e) => Err(e),
    }
}

/// Remove debounce markers older than `SWEEP_AGE_SECONDS` from the
/// given directory. Best-effort: failures are ignored so cleanup can
/// never break the hook path.
fn sweep_stale_debounce_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let cutoff = std::time::SystemTime::now() - std::time::Duration::from_secs(SWEEP_AGE_SECONDS);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with("cogz-reindex-debounce-") {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|m| m.modified()) else {
            continue;
        };
        if modified < cutoff {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Path for the debounce marker file under the per-user state dir —
/// shared `/tmp` let any user's process pre-plant or read another's
/// marker. Uses a hash of the canonical repo path to avoid collisions
/// when multiple repos are open simultaneously. Canonicalizes first
/// so that `.`, absolute paths, and symlinks to the same repo produce
/// the same marker.
fn debounce_file(repo: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let canonical = std::fs::canonicalize(repo).unwrap_or_else(|_| repo.to_path_buf());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    canonical.hash(&mut hasher);
    let hash = hasher.finish();
    crate::paths::state_dir().join(format!("cogz-reindex-debounce-{}.txt", hash))
}

/// Resolve the DB path for a repo by reading the config. Returns
/// None if config or DB doesn't exist (e.g. no `.cogz/` initialized).
fn resolve_db_path(repo: &Path) -> Option<PathBuf> {
    let cogz_dir = repo.join(".cogz");
    let config_path = cogz_dir.join("config.toml");
    if !config_path.exists() {
        return None;
    }
    let config = crate::config::load(&config_path).ok()?;
    let db_path = crate::config::resolve_db_path(repo, &config.storage.db_path).ok()?;
    if !db_path.exists() {
        return None;
    }
    Some(db_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_removes_only_stale_debounce_markers() {
        let dir = std::env::temp_dir().join(format!("cogz-sweep-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let stale = dir.join("cogz-reindex-debounce-stale.txt");
        let fresh = dir.join("cogz-reindex-debounce-fresh.txt");
        let unrelated = dir.join("unrelated.txt");
        std::fs::write(&stale, b"").unwrap();
        std::fs::write(&fresh, b"").unwrap();
        std::fs::write(&unrelated, b"").unwrap();

        let old =
            std::time::SystemTime::now() - std::time::Duration::from_secs(SWEEP_AGE_SECONDS + 60);
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();

        sweep_stale_debounce_files(&dir);

        assert!(!stale.exists());
        assert!(fresh.exists());
        assert!(unrelated.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sweep_ignores_missing_dir() {
        sweep_stale_debounce_files(Path::new("/nonexistent/cogz-sweep-test"));
    }

    #[test]
    fn debounce_marker_lives_in_per_user_state_dir() {
        let repo = tempfile::tempdir().unwrap();
        let path = debounce_file(repo.path());
        assert!(
            path.starts_with(crate::paths::state_dir()),
            "marker must not land in shared temp: {}",
            path.display()
        );
    }

    #[test]
    fn touch_creates_then_refreshes_mtime() {
        let repo = tempfile::tempdir().unwrap();
        let path = debounce_file(repo.path());
        let _ = std::fs::remove_file(&path);

        touch_debounce_file(repo.path()).unwrap();
        assert!(path.exists());
        let first = std::fs::metadata(&path).unwrap().modified().unwrap();
        // Second touch must not fail on AlreadyExists and must update
        // the timestamp — backdate first so the refresh is observable.
        let older = first - std::time::Duration::from_secs(120);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(older)
            .unwrap();
        touch_debounce_file(repo.path()).unwrap();
        let refreshed = std::fs::metadata(&path).unwrap().modified().unwrap();
        assert!(refreshed > older);
        assert!(is_debounced(repo.path()));

        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod breaker_tests {
    use super::*;

    fn repo_with_cogz() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".cogz")).unwrap();
        dir
    }

    #[test]
    fn failure_count_increments_and_clears() {
        let repo = repo_with_cogz();
        assert_eq!(failure_count(repo.path()), 0);
        assert_eq!(record_worker_failure(repo.path()), 1);
        assert_eq!(record_worker_failure(repo.path()), 2);
        assert_eq!(failure_count(repo.path()), 2);
        clear_worker_failures(repo.path());
        assert_eq!(failure_count(repo.path()), 0);
    }

    #[test]
    fn breaker_trips_at_the_limit_and_unreadable_marker_fails_open() {
        let repo = repo_with_cogz();
        for _ in 0..FAILURE_BREAKER_LIMIT {
            record_worker_failure(repo.path());
        }
        assert!(failure_count(repo.path()) >= FAILURE_BREAKER_LIMIT);

        // Garbage content reads as zero — a spawn attempt is cheaper
        // than a silent stall.
        std::fs::write(repo.path().join(".cogz/.bg.failures"), "junk").unwrap();
        assert_eq!(failure_count(repo.path()), 0);
    }

    #[test]
    fn tripped_breaker_refuses_the_spawn() {
        let repo = repo_with_cogz();
        for _ in 0..FAILURE_BREAKER_LIMIT {
            record_worker_failure(repo.path());
        }
        // No db, no config — irrelevant: the breaker check comes
        // first, so the refusal proves it.
        assert_eq!(
            spawn_reindex_bg(repo.path(), true),
            SpawnOutcome::CircuitOpen
        );
    }

    #[test]
    fn missing_db_reports_no_db() {
        let repo = repo_with_cogz();
        assert_eq!(spawn_reindex_bg(repo.path(), true), SpawnOutcome::NoDb);
    }
}
