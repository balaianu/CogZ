//! Observation-to-rule promotion.
//!
//! An observation with enough supporting observations (count ≥
//! `promotion_threshold`) is promoted to a rule. Promotion creates a
//! new rule file with a `derived_from` edge to the source observation
//! and `supporting_ids` listing all supporters. The source observation
//! is then marked `superseded` — the rule replaces it in the corpus,
//! so the stale claim must stop co-surfacing.

use std::path::Path;
use std::path::PathBuf;

use crate::config::ConsolidationConfig;
use crate::files::frontmatter::{FmValue, Frontmatter};
use crate::files::{EntityFile, FileEntityType, read_entity_file, write_entity_file};
use crate::storage::StorageError;
use crate::storage::crud::Entity;
use crate::storage::events::{EventType, record_event};
use crate::storage::query::get_entities_by_type;
use crate::storage::status::transition_status;

/// Result of a single promotion decision.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PromotionResult {
    pub observation_id: String,
    pub new_rule_id: String,
    pub reason: String,
}

/// Run promotion across all active observations. Returns the list of
/// promoted observations. When `dry_run` is true, no files or DB
/// changes are made — only the candidates are reported.
pub fn run_promotion(
    storage: &crate::storage::Storage,
    cogz_dir: &Path,
    config: &ConsolidationConfig,
    dry_run: bool,
) -> Result<Vec<PromotionResult>, StorageError> {
    // Retry supersessions that failed in earlier runs before anything
    // else. The skip logic treats a `derived_from` edge as "already
    // promoted", so without this pass a source whose supersession
    // failed once would co-surface with its rule forever.
    if !dry_run {
        retry_failed_supersessions(storage, cogz_dir);
    }

    let candidates = find_promotion_candidates(storage, config)?;

    if dry_run {
        return Ok(candidates
            .into_iter()
            .map(|c| PromotionResult {
                observation_id: c.observation.id,
                new_rule_id: String::new(),
                reason: format!("{} supporting observations", c.supporting_ids.len()),
            })
            .collect());
    }

    let mut results = Vec::new();
    for candidate in candidates {
        match promote_one(storage, cogz_dir, &candidate) {
            Ok(rule_id) => results.push(PromotionResult {
                observation_id: candidate.observation.id,
                new_rule_id: rule_id.clone(),
                reason: format!("{} supporting observations", candidate.supporting_ids.len()),
            }),
            Err(e) => {
                tracing::warn!(
                    "promotion failed for observation {}: {}",
                    candidate.observation.id,
                    e
                );
            }
        }
    }
    Ok(results)
}

/// A promotion candidate — an observation with enough supporters.
struct PromotionCandidate {
    observation: Entity,
    supporting_ids: Vec<String>,
}

/// Find observations that meet the promotion threshold. An observation
/// is a candidate if it has ≥ `promotion_threshold` supporting
/// observations linked via `supports` edges pointing to it.
fn find_promotion_candidates(
    storage: &crate::storage::Storage,
    config: &ConsolidationConfig,
) -> Result<Vec<PromotionCandidate>, StorageError> {
    use crate::storage::graph::get_edges_involving_batch;

    let observations = {
        let conn = storage.conn();
        get_entities_by_type(&conn, "observation", Some("active"), 500)?
    };

    if observations.is_empty() {
        return Ok(Vec::new());
    }

    // Batch-fetch all edges involving these observations in a single
    // query set, instead of one get_edges_to call per observation.
    let obs_ids: Vec<String> = observations.iter().map(|o| o.id.clone()).collect();
    let all_edges = {
        let conn = storage.conn();
        get_edges_involving_batch(&conn, &obs_ids)?
    };

    // Group edges by target_id (observations receive edges as targets).
    use std::collections::HashMap;
    let mut edges_by_target: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    for (source_id, target_id, edge_type) in &all_edges {
        edges_by_target.entry(target_id.clone()).or_default().push((
            source_id.clone(),
            target_id.clone(),
            edge_type.clone(),
        ));
    }

    // Promotion evidence must come from active observations — edges
    // survive rejection and supersession, so dead supporters would
    // otherwise still count toward the threshold. `live` here means
    // the supporter is itself in the active-observation set.
    let live_observations: std::collections::HashSet<String> =
        observations.iter().map(|o| o.id.clone()).collect();

    let mut candidates = Vec::new();
    for obs in &observations {
        let edges = edges_by_target
            .get(&obs.id)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);

        // Skip if already promoted — a derived_from edge from a rule
        // means this observation was already promoted.
        let already_promoted = edges
            .iter()
            .any(|(source_id, _, edge_type)| edge_type == "derived_from" && source_id != &obs.id);
        if already_promoted {
            continue;
        }

        let supporting_ids: Vec<String> = edges
            .iter()
            .filter(|(_, _, edge_type)| edge_type == "supports")
            .map(|(source_id, _, _)| source_id.clone())
            .filter(|id| live_observations.contains(id))
            .collect();
        if supporting_ids.len() >= config.promotion_threshold as usize {
            candidates.push(PromotionCandidate {
                observation: obs.clone(),
                supporting_ids,
            });
        }
    }
    Ok(candidates)
}

/// Re-attempt supersession for observations that have a `derived_from`
/// edge from a rule but are still active — evidence that a previous
/// promotion's supersede step failed (lock timeout, I/O error). The
/// derived_from edge is the "already promoted" marker, so without this
/// retry the failure was permanent.
fn retry_failed_supersessions(storage: &crate::storage::Storage, cogz_dir: &Path) {
    let pairs: Vec<(String, String)> = {
        let conn = storage.conn();
        conn.prepare(
            "SELECT e.source_id, e.target_id FROM edges e \
             JOIN entities o ON o.id = e.target_id \
             WHERE e.edge_type = 'derived_from' \
             AND o.type = 'observation' AND o.status = 'active'",
        )
        .and_then(|mut stmt| {
            stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default()
    };
    for (rule_id, observation_id) in pairs {
        match supersede_source(storage, cogz_dir, &observation_id, &rule_id) {
            Ok(()) => tracing::info!(
                "promotion retry: source observation {} superseded by rule {}",
                observation_id,
                rule_id
            ),
            Err(e) => tracing::warn!(
                "promotion retry: superseding {} still fails: {}",
                observation_id,
                e
            ),
        }
    }
}

/// Promote a single observation to a rule. Writes the rule file first,
/// then syncs the DB: inserts the rule entity, creates a `derived_from`
/// edge from the new rule to the source observation, and records a
/// `rule_promoted` event.
fn promote_one(
    storage: &crate::storage::Storage,
    cogz_dir: &Path,
    candidate: &PromotionCandidate,
) -> Result<String, StorageError> {
    let title = candidate
        .observation
        .title
        .as_deref()
        .unwrap_or("Promoted rule");

    // Build the rule file with provenance frontmatter.
    let mut fm = Frontmatter::new();
    fm.insert("confidence", FmValue::Float(0.7));
    fm.insert("validation_count", FmValue::Int(0));
    fm.insert(
        "supporting_ids",
        FmValue::Array(candidate.supporting_ids.clone()),
    );
    fm.insert(
        "promoted_from",
        FmValue::String(candidate.observation.id.clone()),
    );
    // derived_from as frontmatter field — syncs to derived_from edge
    // via refs::sync_references, surviving DB rebuilds.
    fm.insert(
        "derived_from",
        FmValue::String(candidate.observation.id.clone()),
    );

    let mut rule_file =
        EntityFile::new(title, FileEntityType::Rule, &candidate.observation.content);
    rule_file.frontmatter = fm;

    // Scan for secrets before writing. Rules are committed to git.
    if let Some(scan) = crate::security::scan_content(&rule_file.title, &rule_file.body) {
        tracing::warn!(
            "skipping promotion of observation {}: content contains a suspected {}",
            candidate.observation.id,
            scan.kind
        );
        return Err(StorageError::SecretInContent {
            entity_id: candidate.observation.id.clone(),
            kind: scan.kind,
        });
    }

    // Write the file first (file-first invariant). Use file_path_safe
    // to avoid collisions with existing rules. Use atomic write to
    // prevent concurrent consolidations from overwriting each other.
    let file_path = rule_file.file_path_safe(cogz_dir);
    let file_path = crate::mcp::helpers::write_entity_file_atomic(&file_path, &rule_file, cogz_dir)
        .map_err(|e| StorageError::EntityFileWrite {
            path: file_path.clone(),
            source: e,
        })?;

    let rule_id = rule_file.id.clone();

    // Sync the file to the DB via sync_single_file. This ensures the
    // DB entity (properties, content_hash, edges) exactly matches the
    // canonical file, and survives `cogz reset` + `cogz index`.
    // sync_single_file calls sync_references internally, which creates
    // the derived_from and supports edges from the frontmatter.
    let relative_path = file_path
        .strip_prefix(cogz_dir)
        .unwrap_or(&file_path)
        .to_string_lossy()
        .to_string();
    let sync_result = crate::files::sync_single_file(storage, cogz_dir, &relative_path);
    if let Some(err) = sync_result.errors.into_iter().next() {
        // Roll the file back: leaving it stranded means a later
        // ordinary file sync picks it up and creates the rule anyway,
        // while a consolidation retry still sees the observation as
        // unpromoted (no derived_from edge landed) and mints a second
        // rule with another UUID. Same rollback shape as create-entity.
        if let Err(rm) = std::fs::remove_file(&file_path) {
            tracing::warn!(
                "promotion rollback failed to remove {}: {} — manual cleanup required",
                file_path.display(),
                rm
            );
        }
        return Err(StorageError::FileSync {
            path: file_path.clone(),
            source: Box::new(err.error),
        });
    }

    // Supersede the source observation — its claim now lives in the
    // rule. Failure degrades to a warning: the promoted rule is
    // already canonical and must not be rolled back.
    if let Err(e) = supersede_source(storage, cogz_dir, &candidate.observation.id, &rule_id) {
        tracing::warn!(
            "promotion: rule {} written but source observation {} could not be superseded: {}",
            rule_id,
            candidate.observation.id,
            e
        );
    }

    // Record the promotion event.
    let conn = storage.conn();
    let payload = serde_json::json!({
        "observation_id": candidate.observation.id,
        "supporting_ids": candidate.supporting_ids,
    });
    if let Err(e) = record_event(&conn, EventType::RulePromoted, Some(&rule_id), &payload) {
        // The promotion state change already succeeded — a journaling
        // failure must not report failure: the retry would produce a
        // duplicate rule and the report would contradict reality.
        tracing::warn!(
            "promotion of {} succeeded but event journaling failed: {}",
            rule_id,
            e
        );
    }

    Ok(rule_id)
}

/// Mark a promoted observation `superseded` — its claim now lives in
/// the rule. Mirrors `merge_one` in `consolidate/merge.rs`: transition
/// pre-check from current DB state, frontmatter `status` +
/// `superseded_by`, write, sync — all canonical, all rebuildable.
fn supersede_source(
    storage: &crate::storage::Storage,
    cogz_dir: &Path,
    observation_id: &str,
    rule_id: &str,
) -> Result<(), StorageError> {
    // Fetch the file path only — status validation must happen under
    // the write lock against canonical file state, never this snapshot.
    let file_path = {
        let conn = storage.conn();
        crate::storage::crud::get_entity(&conn, observation_id)?.file_path
    };
    let file_path =
        file_path.ok_or_else(|| StorageError::EntityNotFound(observation_id.to_string()))?;
    let path = resolve_file_path(&file_path, cogz_dir);

    // Canonical-file write lock scopes the read-modify-write-sync
    // sequence so a concurrent writer cannot interleave.
    let _file_lock = storage.file_lock().map_err(StorageError::FileLock)?;

    let mut entity_file = read_entity_file(&path).map_err(|e| StorageError::EntityFileRead {
        path: path.clone(),
        source: e,
    })?;

    // Validate against the canonical file state read under the lock —
    // a concurrent writer or a prior promotion in this batch may have
    // changed the status after the DB snapshot was taken.
    transition_status(&entity_file.status, "superseded")?;
    entity_file
        .frontmatter
        .insert("superseded_by", FmValue::String(rule_id.to_string()));
    entity_file.status = "superseded".to_string();
    entity_file.updated_at = chrono::Utc::now().to_rfc3339();

    write_entity_file(&path, &entity_file).map_err(|e| StorageError::EntityFileWrite {
        path: path.clone(),
        source: e,
    })?;

    // Sync creates the superseded_by edge from frontmatter via
    // sync_references and validates the transition in the lattice.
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
        });
    }
    Ok(())
}

/// Resolve a `file_path` field to an absolute path. `.cogz/`-prefixed
/// paths are relative to the repo root; bare paths are relative to
/// the `.cogz/` directory itself.
fn resolve_file_path(file_path: &str, cogz_dir: &Path) -> PathBuf {
    if file_path.starts_with(".cogz") {
        cogz_dir.parent().unwrap_or(cogz_dir).join(file_path)
    } else {
        cogz_dir.join(file_path)
    }
}

#[cfg(test)]
#[path = "promote_tests.rs"]
mod tests;
