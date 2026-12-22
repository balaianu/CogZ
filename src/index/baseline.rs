//! Baseline commit management — read, write, and decide whether to
//! advance the baseline after an incremental reindex.
//!
//! The baseline commit is stored in the `meta` table as
//! `last_indexed_commit`. It marks the last commit that was fully
//! indexed. Incremental reindex diffs the baseline tree against the
//! working directory to find changed files.

use std::path::Path;

use crate::index::detection;
use crate::storage::{self, Storage};

/// Meta key for the baseline commit SHA.
const BASELINE_KEY: &str = "last_indexed_commit";

/// Read the stored baseline commit SHA, or `None` if no baseline exists.
pub fn read_baseline(storage: &Storage) -> Option<String> {
    let conn = storage.conn();
    storage::get_meta(&conn, BASELINE_KEY)
}

/// Update the baseline to the current HEAD commit. Logs a warning on
/// failure — the baseline is best-effort, not a correctness invariant.
pub fn update_baseline(storage: &Storage, repo_root: &Path) {
    if let Some(sha) = detection::head_sha(repo_root) {
        let conn = storage.conn();
        if let Err(e) = storage::set_meta(&conn, BASELINE_KEY, &sha) {
            tracing::warn!("failed to record {}: {}", BASELINE_KEY, e);
        }
    }
}

/// Whether the baseline should advance after an incremental reindex.
///
/// Only advance when every changed file was read AND every write
/// landed. On any failure, preserve the previous baseline so the
/// next incremental reindex retries — advancing past a failure
/// permanently skips the files whose writes never landed.
pub fn should_update_baseline(had_failures: bool) -> bool {
    !had_failures
}

/// Advance the baseline only when HEAD is exactly what it was when the
/// indexing pass started — and to that captured SHA, never a resampled
/// one. A commit or pull landing mid-pass means the indexed worktree
/// does not correspond to the new HEAD: advancing anyway would
/// permanently skip whatever that commit changed (deletions included,
/// which content drift cannot heal).
pub fn advance_if_head_unchanged(storage: &Storage, repo_root: &Path, expected: &str) {
    match detection::head_sha(repo_root) {
        Some(current) if current == expected => {
            let conn = storage.conn();
            if let Err(e) = storage::set_meta(&conn, BASELINE_KEY, expected) {
                tracing::warn!("failed to record {}: {}", BASELINE_KEY, e);
            }
        }
        Some(current) => {
            tracing::warn!(
                "HEAD moved during indexing ({} → {}) — baseline preserved so the next pass covers the gap",
                expected,
                current
            );
        }
        None => {}
    }
}
