//! Per-file indexed-content state — the content-aware half of change
//! detection. Git diff compares the working tree against the baseline
//! commit, but the baseline only says what was committed, not what was
//! indexed: a file edited, reindexed by the save hook, then reverted
//! to baseline content produces an empty diff while the index still
//! carries the intermediate content. This module records what content
//! was actually indexed, so drift is detectable independently of git.

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use sha2::Digest;

/// Hash a file's raw bytes and capture its stat metadata.
/// Returns `(sha256_hex, size, mtime_nanos)`, or `None` on I/O error.
pub fn hash_file(path: &Path) -> Option<(String, u64, i64)> {
    let bytes = std::fs::read(path).ok()?;
    let meta = std::fs::metadata(path).ok()?;
    let digest = sha2::Sha256::digest(&bytes);
    let hash = digest
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect::<String>();
    let mtime_nanos = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    Some((hash, bytes.len() as u64, mtime_nanos))
}

/// Record what content was indexed for a repo-relative file path.
/// Call only after the file's writes have actually landed — the row
/// is the claim "the index reflects exactly this content".
pub fn record_indexed(conn: &Connection, rel_path: &str, abs_path: &Path) {
    let Some((hash, size, mtime_nanos)) = hash_file(abs_path) else {
        return;
    };
    if let Err(e) = conn.execute(
        "INSERT INTO file_index_state (path, sha256, size, mtime_nanos) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(path) DO UPDATE SET sha256 = ?2, size = ?3, mtime_nanos = ?4",
        rusqlite::params![rel_path, hash, size as i64, mtime_nanos],
    ) {
        tracing::warn!("failed to record indexed state for {}: {}", rel_path, e);
    }
}

/// Record indexed content from the hash of the exact bytes the parse
/// pass produced. mtime is re-stat at record time purely as a fast-path
/// hint — the hash comparison is authoritative, and a stat mismatch
/// only costs one rehash, never a wrong verdict.
pub fn record_indexed_prehashed(
    conn: &Connection,
    rel_path: &str,
    abs_path: &Path,
    hash: &str,
    size: u64,
) {
    let mtime_nanos = std::fs::metadata(abs_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    if let Err(e) = conn.execute(
        "INSERT INTO file_index_state (path, sha256, size, mtime_nanos) \
         VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT(path) DO UPDATE SET sha256 = ?2, size = ?3, mtime_nanos = ?4",
        rusqlite::params![rel_path, hash, size as i64, mtime_nanos],
    ) {
        tracing::warn!("failed to record indexed state for {}: {}", rel_path, e);
    }
}

/// Drop the indexed-state row for a deleted file.
pub fn remove_indexed(conn: &Connection, rel_path: &str) {
    if let Err(e) = conn.execute(
        "DELETE FROM file_index_state WHERE path = ?1",
        rusqlite::params![rel_path],
    ) {
        tracing::warn!("failed to remove indexed state for {}: {}", rel_path, e);
    }
}

/// Rebuild the state table wholesale after a full scan. Deletes rows
/// for files no longer indexed, then upserts the freshly indexed set.
pub fn rebuild_indexed(conn: &Connection, repo_root: &Path, hashes: &[(String, String, u64)]) {
    if let Err(e) = conn.execute("DELETE FROM file_index_state", []) {
        tracing::warn!("failed to clear file index state: {}", e);
        return;
    }
    for (rel_str, hash, size) in hashes {
        record_indexed_prehashed(conn, rel_str, &repo_root.join(rel_str), hash, *size);
    }
}

/// Files whose on-disk content differs from what the index recorded.
///
/// The stat fast path skips hashing when size and mtime both match
/// the recorded values. A stat mismatch triggers a hash comparison:
/// identical content (touched file) silently refreshes the stored
/// stat so the next pass stays cheap; different content is drift.
/// Files with no recorded state are drift by definition — either
/// never indexed or indexed before this tracking existed.
pub fn detect_drift(conn: &Connection, repo_root: &Path, rel_paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut drifted = Vec::new();
    for rel in rel_paths {
        let rel_str = crate::index::path_to_string(rel);
        let abs = repo_root.join(rel);

        let recorded: Option<(String, i64, i64)> = conn
            .query_row(
                "SELECT sha256, size, mtime_nanos FROM file_index_state WHERE path = ?1",
                rusqlite::params![rel_str],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok();

        let meta = std::fs::metadata(&abs).ok();
        let Some(meta) = meta else { continue };
        let size = meta.len() as i64;
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);

        match recorded {
            Some((_, rsize, rmtime)) if rsize == size && rmtime == mtime_nanos => {
                // Stat match — content unchanged.
            }
            Some((rhash, _, _)) => {
                // Stat differs — the hash decides.
                match hash_file(&abs) {
                    Some((hash, _, _)) if hash == rhash => {
                        // Touched, not modified: refresh the stat so
                        // the next pass takes the fast path.
                        record_indexed(conn, &rel_str, &abs);
                    }
                    Some(_) => drifted.push(rel.clone()),
                    None => {}
                }
            }
            None => drifted.push(rel.clone()),
        }
    }
    drifted
}
