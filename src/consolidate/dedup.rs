//! Duplicate detection — title match and embedding similarity.
//!
//! Two checks run on every insert:
//! 1. Title match — exact (case-insensitive) or fuzzy (normalized
//!    comparison). Returns a `DuplicateWarning` with a suggestion.
//! 2. Embedding similarity — cosine similarity from KNN L2 distance,
//!    if the new entity has an embedding and the model is available.
//!    Sets `dedup_flagged` if similarity exceeds the configured
//!    threshold.
//!
//! Both checks degrade gracefully: without embeddings, only title
//! match runs. Without any existing entities, no checks run.

use rusqlite::Connection;

use crate::config::ConsolidationConfig;
use crate::embed::NliModel;
use crate::embed::similarity::l2_to_cosine;
use crate::storage::crud::Entity;
use crate::storage::embeddings::{EmbeddingSpace, knn_search};
use crate::storage::query::get_entities_by_type;

/// Result of a dedup check on a newly inserted entity.
#[derive(Debug, Clone)]
pub struct DedupResult {
    /// True if embedding similarity exceeded the dedup threshold.
    pub dedup_flagged: bool,
    /// True if an NLI contradiction was detected. Set by
    /// `contradict::check_contradiction`, not by dedup itself.
    pub contradiction_flagged: bool,
    /// Warning with details if a title match or high similarity was
    /// found. `None` if no duplicate detected.
    pub duplicate_warning: Option<DuplicateWarning>,
    /// Set when the new entity matches a `rejected` one — not a
    /// duplicate, but evidence: a claim like this was ruled wrong
    /// before. Surfaced to the writer, never a block.
    pub rejected_match: Option<RejectedMatch>,
}

impl DedupResult {
    /// Empty result — no flags, no warning. Used when dedup is skipped
    /// or when no duplicates are found.
    pub fn empty() -> Self {
        Self {
            dedup_flagged: false,
            contradiction_flagged: false,
            duplicate_warning: None,
            rejected_match: None,
        }
    }
}

/// A match against a `rejected` entity — surfaced so the writing
/// agent sees the prior verdict before a matching claim lands again.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RejectedMatch {
    pub existing_id: String,
    pub existing_title: String,
    pub similarity: f64,
    /// "exact", "fuzzy", or "embedding"
    pub title_match: String,
    /// The `rejected_reason` frontmatter value, if the rejected
    /// record carried one.
    pub rejected_reason: Option<String>,
}

/// A warning that a newly created entity may duplicate an existing one.
#[derive(Debug, Clone, serde::Serialize)]
pub struct DuplicateWarning {
    pub existing_id: String,
    pub existing_title: String,
    pub similarity: f64,
    /// "exact", "fuzzy", or "embedding"
    pub title_match: String,
    pub suggestion: String,
}

/// Run dedup checks against existing entities of the same type.
///
/// `new_id` is the UUID of the just-inserted entity. `new_title` is
/// its title. `new_embedding` is its embedding vector, if available.
/// `entity_type` is the string form ("observation", "rule", "knowledge").
/// Cap on dedup candidates per type. Cost math: the fetch is one
/// indexed query (~1 KB/row, so 2000 rows ≈ 2 MB), title matching is
/// in-memory short-string comparison, and the embedding pass runs
/// vec0 KNN whose cost is corpus-independent — the candidate list
/// only filters the neighbors it returns. 100 was wildly conservative
/// and silently missed duplicates of anything past it; 2000 bounds
/// the pathological while covering any corpus a curated knowledge
/// base realistically grows. The at-cap warning stays: past it, some
/// duplicates are missed and the operator should know.
const DEDUP_CANDIDATE_CAP: i64 = 2000;

pub fn check_duplicate(
    conn: &Connection,
    new_id: &str,
    new_title: &str,
    entity_type: &str,
    new_embedding: Option<&[f32]>,
    config: &ConsolidationConfig,
) -> DedupResult {
    let mut result =
        check_duplicate_active(conn, new_id, new_title, entity_type, new_embedding, config);
    // The rejected pass runs even when the active pass found a
    // duplicate — a prior rejection is evidence worth surfacing either
    // way, and rejected sets are small enough that the extra pass is
    // cheap.
    result.rejected_match =
        check_rejected_match(conn, new_id, new_title, entity_type, new_embedding, config);
    result
}

/// Dedup against `active` candidates — the duplicate check proper.
fn check_duplicate_active(
    conn: &Connection,
    new_id: &str,
    new_title: &str,
    entity_type: &str,
    new_embedding: Option<&[f32]>,
    config: &ConsolidationConfig,
) -> DedupResult {
    // Only compare against active entities. Stale, rejected, superseded,
    // and pruned entities should not trigger duplicate warnings — a new
    // observation that matches a rejected one is not a duplicate.
    let existing =
        match get_entities_by_type(conn, entity_type, Some("active"), DEDUP_CANDIDATE_CAP) {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!("dedup candidate fetch failed — duplicate check skipped: {err}");
                return DedupResult::empty();
            }
        };
    if existing.len() as i64 >= DEDUP_CANDIDATE_CAP {
        tracing::warn!(
            "dedup candidate set at cap ({DEDUP_CANDIDATE_CAP}) — duplicates of older {entity_type} entities may be missed"
        );
    }

    // 1. Title match check
    if let Some(warning) =
        check_title_match(&existing, new_id, new_title, config.title_match_threshold)
    {
        return DedupResult {
            dedup_flagged: false,
            contradiction_flagged: false,
            duplicate_warning: Some(warning),
            rejected_match: None,
        };
    }

    // 2. Embedding similarity check
    if let Some(embedding) = new_embedding
        && let Some((dedup_flagged, warning)) =
            check_embedding_similarity(conn, embedding, &existing, new_id, config.dedup_threshold)
    {
        return DedupResult {
            dedup_flagged,
            contradiction_flagged: false,
            duplicate_warning: warning,
            rejected_match: None,
        };
    }

    DedupResult::empty()
}

/// Match the new entity against `rejected` ones of the same type.
/// A rejected match is not a duplicate — the claim may legitimately
/// be new — but it is a prior verdict on the same claim, so the
/// writer should see it.
fn check_rejected_match(
    conn: &Connection,
    new_id: &str,
    new_title: &str,
    entity_type: &str,
    new_embedding: Option<&[f32]>,
    config: &ConsolidationConfig,
) -> Option<RejectedMatch> {
    let rejected =
        get_entities_by_type(conn, entity_type, Some("rejected"), DEDUP_CANDIDATE_CAP).ok()?;
    if rejected.is_empty() {
        return None;
    }
    let reason_of = |id: &str| {
        rejected
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.properties.get("rejected_reason"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let convert = |w: DuplicateWarning| RejectedMatch {
        rejected_reason: reason_of(&w.existing_id),
        existing_id: w.existing_id,
        existing_title: w.existing_title,
        similarity: w.similarity,
        title_match: w.title_match,
    };

    if let Some(w) = check_title_match(&rejected, new_id, new_title, config.title_match_threshold) {
        return Some(convert(w));
    }
    if let Some(embedding) = new_embedding
        && let Some((_, Some(w))) =
            check_embedding_similarity(conn, embedding, &rejected, new_id, config.dedup_threshold)
    {
        return Some(convert(w));
    }
    None
}

/// Check for title matches among existing entities.
///
/// `threshold` gates which matches are reported: only matches with
/// similarity >= threshold are returned. Exact match = 1.0, fuzzy
/// (normalized) match = 0.95. With the default threshold of 0.85,
/// both pass; raising to 0.99 suppresses fuzzy matches.
fn check_title_match(
    existing: &[Entity],
    new_id: &str,
    new_title: &str,
    threshold: f64,
) -> Option<DuplicateWarning> {
    let new_lower = new_title.to_lowercase();
    let new_normalized = normalize_title(new_title);

    for entity in existing {
        if entity.id == new_id {
            continue;
        }
        let Some(ref title) = entity.title else {
            continue;
        };

        // Exact match (case-insensitive)
        if title.to_lowercase() == new_lower && 1.0 >= threshold {
            return Some(DuplicateWarning {
                existing_id: entity.id.clone(),
                existing_title: title.clone(),
                similarity: 1.0,
                title_match: "exact".to_string(),
                suggestion: format!(
                    "This entry may duplicate existing entry {}. Use update_knowledge(id=\"{}\") to update the existing entry, or ignore if this is a distinct entry.",
                    entity.id, entity.id
                ),
            });
        }

        // Fuzzy match (normalized comparison)
        let existing_normalized = normalize_title(title);
        if new_normalized == existing_normalized && !new_normalized.is_empty() && 0.95 >= threshold
        {
            return Some(DuplicateWarning {
                existing_id: entity.id.clone(),
                existing_title: title.clone(),
                similarity: 0.95,
                title_match: "fuzzy".to_string(),
                suggestion: format!(
                    "This entry may duplicate existing entry {}. If correcting it, create a contradicts edge instead. If distinct, ignore this warning.",
                    entity.id
                ),
            });
        }
    }

    None
}

/// Check embedding similarity via KNN search.
///
/// KNN searches the knowledge embedding space, which contains
/// observations, rules, AND knowledge entries. The `existing` list is
/// already filtered to the same entity type, and only same-type
/// neighbors match (line 186). Use k=20 instead of k=5 so
/// different-type neighbors don't consume all slots — otherwise a new
/// rule might find zero rule candidates if 5 knowledge entries are
/// nearer in the embedding space.
fn check_embedding_similarity(
    conn: &Connection,
    new_embedding: &[f32],
    existing: &[Entity],
    new_id: &str,
    dedup_threshold: f64,
) -> Option<(bool, Option<DuplicateWarning>)> {
    let neighbors = knn_search(conn, EmbeddingSpace::Knowledge, new_embedding, 20).ok()?;

    let mut dedup_flagged = false;
    let mut best_warning: Option<DuplicateWarning> = None;

    for (entity_id, distance) in &neighbors {
        if entity_id == new_id {
            continue;
        }

        // Only consider neighbors that are in the active existing list.
        // KNN may return stale/rejected/superseded/pruned entities whose
        // embeddings are still in vec0 — those should not trigger dedup.
        let Some(entity) = existing.iter().find(|e| e.id == *entity_id) else {
            continue;
        };

        // Embeddings are L2-normalized at inference time, so L2
        // distance directly converts to cosine similarity.
        let similarity = l2_to_cosine(*distance as f64);

        if similarity >= dedup_threshold {
            dedup_flagged = true;
            if best_warning.is_none() {
                best_warning = Some(DuplicateWarning {
                    existing_id: entity.id.clone(),
                    existing_title: entity.title.clone().unwrap_or_default(),
                    similarity,
                    title_match: "embedding".to_string(),
                    suggestion: format!(
                        "This entry is semantically very similar to existing entry {} (similarity {:.2}). Consider merging or ignoring if distinct.",
                        entity.id, similarity
                    ),
                });
            }
        }
    }

    if dedup_flagged || best_warning.is_some() {
        Some((dedup_flagged, best_warning))
    } else {
        None
    }
}

/// Confirm a potential duplicate pair using NLI entailment scored in
/// both directions. The pair is confirmed when *either* direction's
/// P(entailment) exceeds the threshold — max-direction. Mutual
/// (min-direction) entailment is the stricter textbook check but is
/// unreachable in practice on spec-style text: measured on the
/// rule-pair corpus, min-dir recall stays ≤4% at any threshold, so
/// the confirmation would never fire. The cosine dedup prefilter
/// (which candidates must pass first) is what guards against
/// subset-facts.
///
/// If one direction fails (tokenization or inference error), falls back
/// to the other direction's score alone. Both directions failing
/// returns false.
///
/// Returns true if the pair is confirmed as duplicates, false otherwise.
/// Returns false if the NLI model is unavailable.
pub fn confirm_duplicate_nli(
    model: Option<&dyn NliModel>,
    text_a: &str,
    text_b: &str,
    threshold: f64,
) -> bool {
    let Some(model) = model else {
        return false;
    };

    let forward = model.classify(text_a, text_b);
    let reverse = model.classify(text_b, text_a);

    // Max-direction entailment. Mutual (min-dir) entailment is the
    // textbook dedup check but is unreachable in practice: on the
    // rule-style corpus, min-dir P(E) stays below ~0.05 even for true
    // duplicates, so the gate never fired. Max-dir at a calibrated
    // threshold keeps precision high for candidates that already
    // passed the cosine dedup filter.
    let max_entailment = match (forward, reverse) {
        (Ok(f), Ok(r)) => f.entailment.max(r.entailment),
        (Ok(f), Err(_)) => f.entailment,
        (Err(_), Ok(r)) => r.entailment,
        (Err(_), _) => return false,
    };

    max_entailment >= threshold as f32
}

/// Normalize a title for fuzzy comparison: lowercase, remove
/// punctuation, collapse whitespace.
fn normalize_title(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[path = "dedup_tests.rs"]
mod tests;
