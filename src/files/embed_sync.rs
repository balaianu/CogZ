//! Embedding integration for the file sync pipeline.
//!
//! After syncing a file to DB, embeds its content and stores the
//! vector in vec0. Uses the content-hash cache to skip re-embedding
//! unchanged text. Degrades gracefully when the model is unavailable.

use rusqlite::{Connection, params};

use crate::embed::{EmbeddingCache, EmbeddingModel};
use crate::storage::{self, crud::Entity};

/// Compute embeddings for a list of entities. Pure computation —
/// no DB access. Returns `(entity_id, entity_type, content_hash, embedding)`
/// tuples for entities that were successfully embedded. The entity type is
/// carried through so `store_embeddings` can route to the correct
/// vec0 table without a per-entity DB lookup. The content hash pins the
/// content the vector was computed from — `store_embeddings` skips the
/// write when the entity has since changed, so a stale vector never
/// overwrites a fresh one.
///
/// If the model is unavailable, `embed()` returns
/// `EmbeddingError::ModelUnavailable` on the first call, which is
/// logged and skipped. The caller is responsible for DB storage via
/// `store_embeddings`.
pub fn embed_entities(
    model: &dyn EmbeddingModel,
    cache: &EmbeddingCache,
    entities: &[Entity],
) -> Vec<(String, String, String, Vec<f32>)> {
    let texts: Vec<String> = entities
        .iter()
        .map(|e| match &e.title {
            Some(t) => format!("{}\n\n{}", t, e.content),
            None => e.content.clone(),
        })
        .collect();
    let text_refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();

    match cache.embed_batch_cached(model, &text_refs) {
        Ok(embeddings) => entities
            .iter()
            .zip(embeddings)
            .map(|(entity, embedding)| {
                (
                    entity.id.clone(),
                    entity.r#type.clone(),
                    entity.content_hash.clone().unwrap_or_default(),
                    embedding,
                )
            })
            .collect(),
        Err(e) => {
            tracing::warn!("batch embedding failed: {}", e);
            Vec::new()
        }
    }
}

/// Store embeddings in the vec0 tables. Replaces any existing
/// embedding for each entity. Requires a DB connection — caller
/// is responsible for lock acquisition. All writes are wrapped
/// in a single immediate transaction: the write lock is held from
/// the start, so no concurrent writer can slip a content update
/// between the freshness check and the vector write.
/// Each tuple is `(entity_id, entity_type, content_hash, embedding)`.
/// An entity whose current content hash differs from the hash the
/// vector was computed from is skipped — a stale vector must never
/// overwrite a fresh one. An empty expected hash means the caller
/// cannot pin the content and the write is unconditional.
///
/// `model_id` is the identity of the model that produced this batch.
/// Vectors are only comparable within one model's space, so the first
/// store after a same-dimension model switch wipes the affected
/// space's table: mixed-space similarity is silent corruption, while
/// missing vectors are visible and re-embedded by the next embed run.
pub fn store_embeddings(
    conn: &mut Connection,
    embeddings: &[(String, String, String, Vec<f32>)],
    model_id: &str,
) -> usize {
    if embeddings.is_empty() {
        return 0;
    }
    let mut stored = 0;
    let tx = match conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!("failed to begin embedding transaction: {}", e);
            return 0;
        }
    };
    let mut checked_spaces = std::collections::HashSet::new();
    for (_, entity_type, _, _) in embeddings {
        if let Some(space) = storage::embeddings::EmbeddingSpace::from_entity_type(entity_type)
            && checked_spaces.insert(space)
        {
            ensure_space_provenance(&tx, space, model_id);
        }
    }
    for (entity_id, entity_type, expected_hash, embedding) in embeddings {
        if !expected_hash.is_empty() {
            let current: Option<Option<String>> = tx
                .query_row(
                    "SELECT content_hash FROM entities WHERE id = ?1",
                    params![entity_id],
                    |r| r.get(0),
                )
                .ok();
            match current {
                Some(Some(h)) if h == *expected_hash => {}
                Some(_) => {
                    tracing::debug!(
                        "skipping stale embedding for {}: content changed since computation",
                        entity_id
                    );
                    continue;
                }
                None => {
                    tracing::debug!(
                        "skipping embedding for {}: entity no longer exists",
                        entity_id
                    );
                    continue;
                }
            }
        }
        if let Err(e) = storage::embeddings::delete_embedding(&tx, entity_id) {
            tracing::warn!("failed to replace embedding for {}: {}", entity_id, e);
        }
        if let Err(e) =
            storage::embeddings::insert_embedding(&tx, entity_id, entity_type, embedding)
        {
            tracing::warn!("failed to store embedding for {}: {}", entity_id, e);
        } else {
            // Record which bytes the vector was computed from — without
            // it a failed re-embed leaves the old vector permanently
            // authoritative for changed content, because the heal set
            // only sees entities with no vector at all. An unpinning
            // caller (empty expected hash) still gets stamped with the
            // entity's current DB hash when one exists: the immediate
            // transaction holds the write lock from the start, so the
            // DB hash IS the embedded content's hash — and without the
            // stamp the entity loops in the heal set forever.
            let stamp_hash = if expected_hash.is_empty() {
                tx.query_row(
                    "SELECT content_hash FROM entities WHERE id = ?1",
                    params![entity_id],
                    |r| r.get::<_, Option<String>>(0),
                )
                .ok()
                .flatten()
            } else {
                Some(expected_hash.clone())
            };
            if let Some(hash) = stamp_hash
                && let Some(space) =
                    storage::embeddings::EmbeddingSpace::from_entity_type(entity_type)
            {
                let space_name = match space {
                    storage::embeddings::EmbeddingSpace::Code => "code",
                    storage::embeddings::EmbeddingSpace::Knowledge => "knowledge",
                };
                if let Err(e) = tx.execute(
                    "INSERT OR REPLACE INTO embedding_content_hash (space, entity_id, content_hash) VALUES (?1, ?2, ?3)",
                    params![space_name, entity_id, hash],
                ) {
                    tracing::warn!("failed to record embedding content hash for {}: {}", entity_id, e);
                }
            }
            stored += 1;
        }
    }
    if let Err(e) = tx.commit() {
        tracing::warn!("failed to commit embedding transaction: {}", e);
        return 0;
    }
    stored
}

/// Record or enforce the producing model for one embedding space.
/// On a model switch the space's vectors are foreign: wipe them and
/// their rowid map entries so mixed-space similarity can never be
/// computed, then stamp the new model. Wiped entities surface through
/// `ids_missing_embeddings`, so the next embed run re-embeds them.
fn ensure_space_provenance(
    tx: &rusqlite::Transaction,
    space: storage::embeddings::EmbeddingSpace,
    model_id: &str,
) {
    let space_name = match space {
        storage::embeddings::EmbeddingSpace::Code => "code",
        storage::embeddings::EmbeddingSpace::Knowledge => "knowledge",
    };
    let recorded: Option<String> = tx
        .query_row(
            "SELECT model_id FROM embedding_provenance WHERE space = ?1",
            params![space_name],
            |r| r.get(0),
        )
        .ok();
    match recorded {
        None => {
            if let Err(e) = tx.execute(
                "INSERT INTO embedding_provenance (space, model_id) VALUES (?1, ?2)",
                params![space_name, model_id],
            ) {
                tracing::warn!("failed to record embedding provenance: {}", e);
            }
        }
        Some(existing) if existing == model_id => {}
        Some(existing) => {
            tracing::warn!(
                "embedding model for {space_name} changed ({existing} -> {model_id});                  wiping foreign vectors — affected entities will re-embed"
            );
            // The provenance stamp moves only after a successful wipe:
            // stamping over a failed wipe would reclassify the foreign
            // vectors as current-model, masking them permanently.
            match tx.execute_batch(&format!(
                "DELETE FROM {}; DELETE FROM vec_rowid WHERE space = '{}'; DELETE FROM embedding_content_hash WHERE space = '{}';",
                space.table(),
                space_name,
                space_name
            )) {
                Err(e) => {
                    tracing::warn!(
                        "failed to wipe foreign vectors: {} — provenance unchanged, retry on next store",
                        e
                    );
                }
                Ok(_) => {
                    if let Err(e) = tx.execute(
                        "UPDATE embedding_provenance SET model_id = ?2 WHERE space = ?1",
                        params![space_name, model_id],
                    ) {
                        tracing::warn!("failed to update embedding provenance: {}", e);
                    }
                }
            }
        }
    }
}
