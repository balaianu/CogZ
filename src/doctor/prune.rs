//! Observation pruning with tombstones.
//!
//! Pruned entities become minimal DB records: `status='pruned'`,
//! `content=''`, no embedding, no FTS entry. Graph edges to/from
//! tombstoned entities are preserved. Active and stale observations
//! are never pruned. Rules and knowledge are never pruned.
//!
//! The canonical file is kept on disk with `status: pruned` and an
//! empty body, so `cogz reset` + `cogz index` reproduces the pruned
//! state. The file's frontmatter (including references) is preserved
//! so graph edges are rebuildable.

use std::path::Path;

use chrono::{DateTime, Utc};

use crate::config::Config;
use crate::files::{read_entity_file, write_entity_file};
use crate::storage::Storage;
use crate::storage::crud::{delete_entities_cascade_batch, tombstone_entity_with_timestamp};
use crate::storage::embeddings::delete_embedding;
use crate::storage::query::{
    count_by_status, find_prune_candidates as find_prune_candidate_rows, get_oldest_tombstone_ids,
};

/// A candidate for pruning.
#[derive(Debug, Clone)]
pub struct PruneCandidate {
    pub entity_id: String,
    pub file_path: String,
    pub status: String,
    pub age_days: i64,
}

/// Result of a prune operation.
#[derive(Debug, Default)]
pub struct PruneReport {
    pub candidates: Vec<PruneCandidate>,
    pub pruned: usize,
    pub tombstones_removed: usize,
    pub skipped: usize,
}

/// Find observations eligible for pruning.
///
/// Eligible: status is `rejected` or `superseded`, and age exceeds
/// `observation_prune_after_days`. Active and stale observations are
/// never prunable.
pub fn find_prune_candidates(storage: &Storage, config: &Config) -> Vec<PruneCandidate> {
    let conn = storage.conn();
    let threshold_days = config.retention.observation_prune_after_days;
    let now = Utc::now();

    let rows = match find_prune_candidate_rows(&conn) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("failed to query prune candidates: {}", e);
            return Vec::new();
        }
    };

    let mut candidates = Vec::new();
    for row in rows {
        if let Ok(dt) = DateTime::parse_from_rfc3339(&row.updated_at) {
            let age_days = (now - dt.with_timezone(&Utc)).num_days();
            if age_days >= threshold_days as i64 {
                candidates.push(PruneCandidate {
                    entity_id: row.entity_id,
                    file_path: row.file_path,
                    status: row.status,
                    age_days,
                });
            }
        }
    }

    candidates
}

/// Run the prune operation.
///
/// If `confirm` is false, this is a dry run — it only reports
/// candidates. If `confirm` is true, it converts observation files
/// to tombstones (status=pruned, empty body) and replaces DB entities
/// with tombstones. The file is kept on disk for rebuildability.
pub fn run_prune(
    storage: &Storage,
    config: &Config,
    cogz_dir: &Path,
    confirm: bool,
) -> std::io::Result<PruneReport> {
    let candidates = find_prune_candidates(storage, config);

    if !confirm {
        return Ok(PruneReport {
            candidates,
            ..Default::default()
        });
    }

    let mut report = PruneReport {
        candidates: candidates.clone(),
        ..Default::default()
    };

    // Phase 1: Filesystem work — convert canonical files to tombstones
    // without holding the DB mutex. Collect the IDs and updated_at
    // timestamps of successfully tombstoned files for the DB phase.
    // Hold the canonical-file write lock to prevent concurrent writers
    // from clobbering tombstone writes.
    let _file_lock = storage.file_lock()?;
    let mut tombstoned: Vec<(String, String, std::path::PathBuf, crate::files::EntityFile)> =
        Vec::new();
    for candidate in &candidates {
        // DB-stored paths are not trustworthy: a force-added database
        // can carry absolute or traversing file_path values, and
        // joining an absolute path REPLACES the cogz_dir base —
        // the tombstone write would empty arbitrary files on disk.
        let rel = std::path::Path::new(&candidate.file_path);
        let escapes = rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir));
        if escapes {
            tracing::warn!(
                "refusing tombstone write for out-of-containment path {:?} — skipping",
                candidate.file_path
            );
            report.skipped += 1;
            continue;
        }
        let file_path = cogz_dir.join(rel);
        match read_entity_file(&file_path) {
            Ok(mut entity_file) => {
                // The canonical file's own status governs, not the DB
                // snapshot: a hand-edited file reactivated to `active`
                // leaves the DB row `rejected` when the transition is
                // illegal — and emptying an active canonical file
                // violates the never-prune-active invariant.
                if !matches!(entity_file.status.as_str(), "rejected" | "superseded") {
                    tracing::warn!(
                        "skipping prune of {} — canonical file status is {:?}, not prunable",
                        candidate.entity_id,
                        entity_file.status
                    );
                    report.skipped += 1;
                    continue;
                }
                let original = entity_file.clone();
                entity_file.status = "pruned".to_string();
                entity_file.title = String::new();
                entity_file.body = String::new();
                entity_file.updated_at = crate::timestamps::now_rfc3339();
                if let Err(e) = write_entity_file(&file_path, &entity_file) {
                    tracing::warn!(
                        "failed to write tombstone file {}: {} — skipping DB tombstone",
                        file_path.display(),
                        e
                    );
                    report.skipped += 1;
                    continue;
                }
                tombstoned.push((
                    candidate.entity_id.clone(),
                    entity_file.updated_at.clone(),
                    file_path.clone(),
                    original,
                ));
            }
            Err(e) => {
                tracing::warn!(
                    "failed to read file for tombstone {}: {} — skipping (no DB-only tombstone)",
                    file_path.display(),
                    e
                );
                report.skipped += 1;
                continue;
            }
        }
    }

    // Phase 2: DB work — tombstone entities and delete embeddings
    // under the storage lock. File I/O is already complete. Use the
    // file's updated_at so reset + index reproduces the same row.
    let mut restored: Vec<(std::path::PathBuf, crate::files::EntityFile)> = Vec::new();
    {
        let conn = storage.conn();
        // Roll back the file when the DB tombstone fails: an emptied
        // canonical file whose row never became `pruned` cannot be
        // reconciled by any later sync — the empty title fails
        // validation permanently. Restoring keeps file and DB
        // consistently un-pruned so a retry can succeed.
        for (entity_id, updated_at, file_path, original) in &tombstoned {
            if let Err(e) = tombstone_entity_with_timestamp(&conn, entity_id, updated_at) {
                tracing::warn!(
                    "failed to tombstone {}: {} — restoring canonical file",
                    entity_id,
                    e
                );
                restored.push((file_path.clone(), original.clone()));
                report.skipped += 1;
                continue;
            }
            if let Err(e) = delete_embedding(&conn, entity_id) {
                tracing::warn!("tombstone {} keeps stale embedding: {}", entity_id, e);
            }
            report.pruned += 1;
        }

        // Enforce tombstone_max_count — remove oldest tombstones.
        let max = config.retention.tombstone_max_count as usize;
        report.tombstones_removed = enforce_tombstone_limit(&conn, max, cogz_dir);
    }

    for (path, original) in restored {
        if let Err(e) = write_entity_file(&path, &original) {
            tracing::warn!(
                "rollback restore of {} failed: {} — file is empty but row is un-pruned; edit the file manually",
                path.display(),
                e
            );
        }
    }

    Ok(report)
}

/// Remove oldest tombstones that exceed the configured limit. Uses
/// storage-layer APIs for all DB operations — no direct SQL outside
/// the storage module. Also deletes the tombstone files so they don't
/// recreate the entities on the next sync. File paths are fetched
/// under the DB lock; file deletion happens after the lock is released.
fn enforce_tombstone_limit(conn: &rusqlite::Connection, max: usize, cogz_dir: &Path) -> usize {
    let count = count_by_status(conn, "pruned").unwrap_or(0);

    tracing::debug!("enforce_tombstone_limit: count={}, max={}", count, max);

    if count <= max as i64 {
        return 0;
    }

    let excess = count - max as i64;

    let old_tombstones = match get_oldest_tombstone_ids(conn, excess) {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!("failed to query oldest tombstones: {}", e);
            return 0;
        }
    };

    // Files before rows: deleting rows first means a crash or a failed
    // file deletion leaves canonical tombstone files behind, and the
    // next sync resurrects the pruned rows from them. Deleting the file
    // first is convergent — a crash then leaves a row whose file is
    // gone, which sync treats as a deletion, never a resurrection.
    // Only rows whose files are actually gone (or never existed) are
    // deleted; the rest stay for the next enforcement pass.
    let mut deletable: Vec<String> = Vec::new();
    for id in &old_tombstones {
        let file_path = crate::storage::crud::get_entity(conn, id)
            .ok()
            .and_then(|e| e.file_path);
        match file_path {
            None => deletable.push(id.clone()),
            Some(fp) => {
                // DB-stored paths are not trustworthy: a force-added
                // database can carry absolute or traversing file_path
                // values, and joining them verbatim would delete
                // arbitrary files outside the repository. Require a
                // relative, non-escaping path and verify canonical
                // containment before touching the filesystem.
                let rel = std::path::Path::new(&fp);
                let escapes = rel.is_absolute()
                    || rel
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir));
                if escapes {
                    tracing::warn!(
                        "refusing tombstone deletion for out-of-containment path {fp:?} — row kept"
                    );
                    continue;
                }
                let path = cogz_dir.join(rel);
                if path.exists()
                    && let (Ok(canonical_file), Ok(canonical_cogz)) =
                        (path.canonicalize(), cogz_dir.canonicalize())
                    && !canonical_file.starts_with(&canonical_cogz)
                {
                    tracing::warn!(
                        "refusing tombstone deletion for symlink-escaping path {fp:?} — row kept"
                    );
                    continue;
                }
                if !path.exists() {
                    deletable.push(id.clone());
                    continue;
                }
                match std::fs::remove_file(&path) {
                    Ok(()) => deletable.push(id.clone()),
                    Err(e) => tracing::warn!(
                        "failed to delete tombstone file {} — row kept for retry: {}",
                        path.display(),
                        e
                    ),
                }
            }
        }
    }

    let mut removed = 0;
    match delete_entities_cascade_batch(conn, &deletable) {
        Ok(n) => removed = n,
        Err(e) => {
            tracing::warn!("failed to batch delete tombstones: {}", e);
        }
    }

    removed
}
