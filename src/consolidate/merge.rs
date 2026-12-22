//! Duplicate merging — superseded marking via canonical frontmatter.
//!
//! Confirmed duplicate observations are merged: one entity survives,
//! the other is marked `superseded` with a `superseded_by` field in
//! its frontmatter. The superseded entity's original edges are
//! preserved in its frontmatter; graph expansion follows the
//! `superseded_by` edge to reach the survivor. Knowledge is flagged,
//! not auto-merged (human-curated). Rules are surfaced for review,
//! not auto-merged.

use std::path::{Path, PathBuf};

use crate::config::ConsolidationConfig;
use crate::embed::NliModel;
use crate::files::frontmatter::FmValue;
use crate::files::{FrontmatterError, read_entity_file, write_entity_file};
use crate::storage::StorageError;
use crate::storage::events::{EventType, record_event};
use crate::storage::status::transition_status;

use merge_candidates::{MergeCandidate, find_merge_candidates};

#[path = "merge_candidates.rs"]
mod merge_candidates;

/// Errors from merge operations.
#[derive(Debug, thiserror::Error)]
pub enum MergeError {
    #[error("storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("frontmatter error: {0}")]
    Frontmatter(#[from] FrontmatterError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Result of a single merge decision.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MergeResult {
    pub survivor_id: String,
    pub superseded_id: String,
    pub reason: String,
}

/// Run merge across all active observations. Returns the list of
/// merged pairs. When `dry_run` is true, no changes are made.
///
/// NLI confirmation gates auto-merge: embedding similarity finds
/// candidates, then max-direction NLI entailment confirms true
/// duplicates before any merge occurs. When `nli_model` is `None`
/// or fails to load, candidates are still reported in dry-run mode,
/// but a non-dry-run returns without merging — superseding is
/// irreversible, so confirmation is not optional.
pub fn run_merge(
    storage: &crate::storage::Storage,
    cogz_dir: &Path,
    config: &ConsolidationConfig,
    nli_model: Option<&dyn NliModel>,
    dry_run: bool,
) -> Result<Vec<MergeResult>, StorageError> {
    // Probe the NLI model once here. The probe triggers lazy loading
    // and distinguishes "configured but unavailable" from "available
    // but didn't confirm" — a broken model must not silently merge.
    let nli_available = nli_model.is_some_and(|m| m.classify("test", "test").is_ok());
    let nli_model = if nli_available { nli_model } else { None };

    let pairs = find_merge_candidates(storage, config, nli_model)?;

    if dry_run {
        return Ok(pairs
            .into_iter()
            .map(|p| MergeResult {
                survivor_id: p.survivor_id,
                superseded_id: p.superseded_id,
                reason: p.reason,
            })
            .collect());
    }

    if !nli_available && !pairs.is_empty() {
        tracing::warn!(
            "skipping {} merge candidate(s): NLI model unavailable — \
             merges require NLI confirmation (re-run `cogz consolidate --dry-run` \
             with models to review)",
            pairs.len()
        );
        return Ok(Vec::new());
    }

    // Oldest-survivor-first: pair order is otherwise query-order
    // dependent, and processing a junior survivor's pair before its own
    // supersession writes links to soon-to-be-non-survivors.
    let mut pairs = pairs;
    pairs.sort_by(|a, b| {
        crate::timestamps::cmp_rfc3339(&a.survivor_created_at, &b.survivor_created_at)
    });

    let mut results = Vec::new();
    for pair in pairs {
        match merge_one(storage, cogz_dir, &pair) {
            Ok(root) => results.push(MergeResult {
                survivor_id: root,
                superseded_id: pair.superseded_id,
                reason: pair.reason,
            }),
            Err(MergeError::Storage(StorageError::IllegalTransition { .. })) => {
                // Expected when a prior merge in the same batch already
                // superseded this entity. Skip without warning — it's
                // not an error, just a no-op.
                tracing::debug!(
                    "skip merge {} → {}: already superseded",
                    pair.superseded_id,
                    pair.survivor_id
                );
            }
            Err(e) => {
                tracing::warn!(
                    "merge failed for {} → {}: {}",
                    pair.superseded_id,
                    pair.survivor_id,
                    e
                );
            }
        }
    }
    Ok(results)
}

/// Resolve a DB-stored file path to an absolute path. DB paths are
/// stored relative to `.cogz` (e.g. `observations/2026-08/uuid.md`).
/// The repo root is the parent of `cogz_dir`.
fn resolve_file_path(file_path: &str, cogz_dir: &Path) -> PathBuf {
    if file_path.starts_with(".cogz") {
        cogz_dir.parent().unwrap_or(cogz_dir).join(file_path)
    } else {
        cogz_dir.join(file_path)
    }
}

/// Follow `superseded_by` edges to the root survivor. A merge batch can
/// designate a survivor that a later merge in the same batch supersedes;
/// writing the chain link anyway would produce C→B→A chains instead of
/// every superseded entity pointing at the one survivor. Cycles (which
/// should not exist) terminate as errors after a bounded hop count.
fn resolve_root_survivor(
    conn: &rusqlite::Connection,
    start_id: &str,
) -> Result<String, StorageError> {
    let mut current = start_id.to_string();
    for _ in 0..8 {
        let status: String = conn.query_row(
            "SELECT status FROM entities WHERE id = ?1",
            rusqlite::params![current],
            |r| r.get(0),
        )?;
        if status != "superseded" {
            return Ok(current);
        }
        let next: Option<String> = conn
            .query_row(
                "SELECT target_id FROM edges WHERE source_id = ?1 AND edge_type = 'superseded_by' LIMIT 1",
                rusqlite::params![current],
                |r| r.get(0),
            )
            .ok();
        match next {
            Some(n) if n != current => current = n,
            _ => return Ok(current),
        }
    }
    Err(StorageError::EntityNotFound(format!(
        "superseded_by cycle at {start_id}"
    )))
}

/// Verify a DB-resolved root survivor against canonical files. The DB
/// chain is only a snapshot: a merge whose file write landed but whose
/// sync failed leaves the DB row active while the canonical file says
/// superseded — trusting the snapshot then chains the next merge to a
/// non-survivor. Files are canonical, so each hop re-checks the file's
/// own superseded_by frontmatter. Entities without readable files
/// (defensive: merges operate on epistemic entities, which always have
/// files) fall back to the DB answer rather than failing the merge.
fn resolve_root_survivor_canonical(
    conn: &rusqlite::Connection,
    cogz_dir: &Path,
    start_id: &str,
) -> Result<String, StorageError> {
    let mut current = resolve_root_survivor(conn, start_id)?;
    for _ in 0..8 {
        let file_path: Option<String> = conn
            .query_row(
                "SELECT file_path FROM entities WHERE id = ?1",
                rusqlite::params![current],
                |r| r.get(0),
            )
            .ok()
            .flatten();
        let Some(fp) = file_path else {
            return Ok(current);
        };
        let path = resolve_file_path(&fp, cogz_dir);
        let Ok(file) = read_entity_file(&path) else {
            return Ok(current);
        };
        if file.status != "superseded" {
            return Ok(current);
        }
        let next = file.frontmatter.get("superseded_by").and_then(|v| match v {
            crate::files::FmValue::String(s) if !s.is_empty() && *s != current => Some(s.clone()),
            _ => None,
        });
        match next {
            Some(n) => current = n,
            None => return Ok(current),
        }
    }
    Err(StorageError::EntityNotFound(format!(
        "canonical superseded_by cycle at {start_id}"
    )))
}

/// Merge one pair: redirect edges, mark the superseded entity's file
/// and DB row. File-first: the superseded entity's frontmatter is
/// updated on disk before the DB.
///
/// The status transition is validated before any file I/O — if the
/// entity was already superseded by a prior merge in the same batch,
/// the transition `superseded → superseded` is illegal and we skip
/// this pair without touching the file.
fn merge_one(
    storage: &crate::storage::Storage,
    cogz_dir: &Path,
    pair: &MergeCandidate,
) -> Result<String, MergeError> {
    // Hold the canonical-file write lock across the whole
    // resolve-then-write sequence. Resolution before the lock leaves
    // a window where a concurrent writer supersedes the survivor
    // between chain resolution and the write — the lock must cover
    // both, or the chain can still point at a non-survivor.
    let _file_lock = storage.file_lock()?;

    // 1. Fetch the entity's file path from the DB. Status is NOT
    //    validated here — the snapshot can predate a concurrent write.
    //    The survivor is resolved through the supersession chain with
    //    canonical-file verification: a prior merge whose file write
    //    landed but whose sync failed leaves the DB behind the files,
    //    and the DB chain alone would link this entity to a
    //    non-survivor.
    let (superseded_entity, root_survivor) = {
        let conn = storage.conn();
        let entity = crate::storage::crud::get_entity(&conn, &pair.superseded_id)?;
        let root = resolve_root_survivor_canonical(&conn, cogz_dir, &pair.survivor_id)?;
        (entity, root)
    };

    let file_path = superseded_entity
        .file_path
        .as_ref()
        .ok_or_else(|| StorageError::EntityNotFound(pair.superseded_id.clone()))?;

    let path = resolve_file_path(file_path, cogz_dir);

    let mut entity_file = read_entity_file(&path)?;

    // 2. Validate the transition against the canonical file state
    //    read under the lock — never the pre-lock DB snapshot. A
    //    concurrent rejection or a prior merge in the same batch may
    //    have already changed the status; trusting the snapshot
    //    clobbers that write.
    // A file already superseded means this pair is redundant — a
    // prior merge in this batch already wrote the canonical state.
    // But the divergence case matters: if that earlier write landed
    // and its sync failed, the DB row is still active, and returning
    // before any sync makes the divergence permanent. Heal with a
    // plain sync — no status validation, no merge event, no counting —
    // then skip the pair exactly as the illegal transition did before.
    if entity_file.status == "superseded" {
        let relative_path = path
            .strip_prefix(cogz_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        let heal = crate::files::sync_single_file(storage, cogz_dir, &relative_path);
        if let Some(err) = heal.errors.into_iter().next() {
            tracing::warn!(
                "merge skip: healing sync for already-superseded {} failed: {}",
                pair.superseded_id,
                err.error
            );
        }
        return Err(StorageError::IllegalTransition {
            from: "superseded".to_string(),
            to: "superseded".to_string(),
        }
        .into());
    }

    // 2b. Validate the transition — see step 2 above.
    transition_status(&entity_file.status, "superseded")?;

    // Set superseded_by in frontmatter.
    entity_file
        .frontmatter
        .insert("superseded_by", FmValue::String(root_survivor.clone()));
    entity_file.status = "superseded".to_string();
    entity_file.updated_at = crate::timestamps::now_rfc3339();

    // Write file first.
    write_entity_file(&path, &entity_file)?;

    // 3. Sync the superseded file to the DB. This updates the entity
    //    status to "superseded" and creates the `superseded_by` edge
    //    from frontmatter via sync_references. The superseded entity's
    //    original edges (references, supports, etc.) are preserved in
    //    its frontmatter and recreated on sync. Graph expansion follows
    //    the `superseded_by` edge to reach the survivor, so no DB-only
    //    edge redirection is needed — everything is canonical and
    //    rebuildable.
    let relative_path = path
        .strip_prefix(cogz_dir)
        .unwrap_or(&path)
        .to_string_lossy()
        .to_string();
    let sync_result = crate::files::sync_single_file(storage, cogz_dir, &relative_path);
    if let Some(err) = sync_result.errors.into_iter().next() {
        return Err(StorageError::FileSync {
            path: path.clone(),
            source: Box::new(err.error),
        }
        .into());
    }

    // 4. Record the merge event.
    let conn = storage.conn();
    let payload = serde_json::json!({
        "survivor_id": root_survivor,
        "superseded_id": pair.superseded_id,
        "reason": pair.reason,
    });
    if let Err(e) = record_event(
        &conn,
        EventType::KnowledgeMerged,
        Some(&root_survivor),
        &payload,
    ) {
        // The state change already succeeded — a journaling failure must
        // not report the merge as failed: a retry would be skipped as
        // already-superseded and the journal would contradict reality.
        tracing::warn!(
            "merge {} → {} succeeded but event journaling failed: {}",
            pair.superseded_id,
            root_survivor,
            e
        );
    }

    Ok(root_survivor)
}

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "merge_chain_tests.rs"]
mod chain_tests;
