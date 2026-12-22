//! Merge candidate discovery — embedding similarity gated by NLI.
//!
//! Extracted from `merge.rs`: candidate selection is a self-contained
//! pipeline (batch embeddings → KNN → cosine filter → NLI confirmation)
//! that only shares the `MergeCandidate` shape with the merge executor.

use crate::config::ConsolidationConfig;
use crate::consolidate::dedup::confirm_duplicate_nli;
use crate::embed::NliModel;
use crate::embed::similarity::l2_to_cosine;
use crate::storage::StorageError;
use crate::storage::embeddings::get_knowledge_embeddings_batch;
use crate::storage::query::get_entities_by_type;

/// A merge candidate — two entities deemed duplicates.
pub(super) struct MergeCandidate {
    pub(super) survivor_id: String,
    pub(super) superseded_id: String,
    pub(super) survivor_created_at: String,
    pub(super) reason: String,
}

/// Find duplicate observation pairs via embedding similarity, confirmed
/// by max-direction NLI entailment. The earlier-created entity survives;
/// the later one is superseded.
///
/// Embedding similarity (cosine ≥ `dedup_threshold`) finds candidates.
/// NLI confirmation (`confirm_duplicate_nli` with `dedup_nli_threshold`)
/// filters out related-but-distinct pairs and contradictions — only
/// true semantic duplicates survive. When the NLI model is unavailable,
/// candidates are still reported (for dry-run visibility) but the reason
/// notes that NLI confirmation was skipped.
pub(super) fn find_merge_candidates(
    storage: &crate::storage::Storage,
    config: &ConsolidationConfig,
    nli_model: Option<&dyn NliModel>,
) -> Result<Vec<MergeCandidate>, StorageError> {
    use crate::storage::embeddings::{EmbeddingSpace, knn_search_with_type_filter};

    let observations = {
        let conn = storage.conn();
        get_entities_by_type(&conn, "observation", Some("active"), 500)?
    };

    if observations.len() < 2 {
        return Ok(Vec::new());
    }

    let mut seen_pairs = std::collections::HashSet::new();

    // Phase 1 — DB work under the mutex: KNN similarity only. NLI
    // confirmation is pure computation with no DB access and must not
    // hold the lock: model inference blocks every other user of this
    // storage for its duration (the entity_helpers write path moves
    // NLI outside the lock for the same reason).
    struct Unconfirmed<'a> {
        survivor: &'a crate::storage::crud::Entity,
        superseded: &'a crate::storage::crud::Entity,
        similarity: f64,
    }
    let mut unconfirmed: Vec<Unconfirmed> = Vec::new();

    // Acquire the connection once for all KNN searches, instead of
    // re-acquiring the mutex per observation.
    let conn = storage.conn();

    // Batch-fetch all embeddings in one query instead of N queries.
    // Observations use the knowledge embedding space.
    let obs_ids: Vec<String> = observations.iter().map(|o| o.id.clone()).collect();
    let embedding_map = get_knowledge_embeddings_batch(&conn, &obs_ids)?;

    for obs in &observations {
        let own_embedding = match embedding_map.get(&obs.id) {
            Some(e) => e,
            None => continue,
        };

        // KNN search filtered to observations only. Without the type
        // filter, knowledge entries near an observation could consume
        // all KNN slots, leaving no observation candidates for merge.
        let neighbors = match knn_search_with_type_filter(
            &conn,
            EmbeddingSpace::Knowledge,
            own_embedding,
            10,
            "observation",
        ) {
            Ok(n) => n,
            Err(_) => continue,
        };

        for (neighbor_id, distance) in &neighbors {
            if neighbor_id == &obs.id {
                continue;
            }
            let similarity = l2_to_cosine(*distance as f64);
            if similarity < config.dedup_threshold {
                continue;
            }

            let neighbor = match observations.iter().find(|o| o.id == *neighbor_id) {
                Some(o) => o,
                None => continue,
            };

            let (survivor, superseded) =
                if crate::timestamps::cmp_rfc3339(&obs.created_at, &neighbor.created_at)
                    != std::cmp::Ordering::Greater
                {
                    (obs, neighbor)
                } else {
                    (neighbor, obs)
                };

            let pair_key = (survivor.id.clone(), superseded.id.clone());
            if seen_pairs.contains(&pair_key) {
                continue;
            }
            seen_pairs.insert(pair_key);

            unconfirmed.push(Unconfirmed {
                survivor,
                superseded,
                similarity,
            });
        }
    }

    // Phase 2 — NLI confirmation with the mutex released.
    drop(conn);
    let mut candidates = Vec::new();
    for pair in unconfirmed {
        // NLI confirmation: only merge if both directions entail
        // each other above the NLI threshold. This filters out
        // related-but-distinct pairs and contradictions that have
        // high embedding similarity but aren't true duplicates.
        let nli_confirmed = confirm_duplicate_nli(
            nli_model,
            &pair.survivor.content,
            &pair.superseded.content,
            config.dedup_nli_threshold,
        );

        if !nli_confirmed && nli_model.is_some() {
            tracing::debug!(
                "merge candidate {} ↔ {} skipped: NLI not confirmed (sim={:.2})",
                pair.survivor.id,
                pair.superseded.id,
                pair.similarity
            );
            continue;
        }

        let reason = if nli_model.is_some() {
            format!(
                "{:.2} embedding similarity (NLI confirmed)",
                pair.similarity
            )
        } else {
            format!(
                "{:.2} embedding similarity (NLI unavailable)",
                pair.similarity
            )
        };

        candidates.push(MergeCandidate {
            survivor_id: pair.survivor.id.clone(),
            superseded_id: pair.superseded.id.clone(),
            survivor_created_at: pair.survivor.created_at.clone(),
            reason,
        });
    }

    Ok(candidates)
}

