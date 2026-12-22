//! Context-pack assembly for lifecycle hooks — embeds the query
//! with both models when available so vector search covers code
//! entities alongside knowledge.

use std::sync::Arc;

use crate::config::Config;
use crate::context::{AssembleParams, ContextMode, ContextPack, assemble_context};
use crate::embed::OnnxEmbeddingModel;
use crate::storage::Storage;

use super::lifecycle::LifecycleError;

/// Assemble a context pack, embedding the query with both models
/// when available. The code embedding enables vector search over
/// code entities (functions, classes, files) alongside knowledge.
pub(crate) fn assemble_pack(
    storage: &Arc<Storage>,
    config: &Config,
    query_model: &OnnxEmbeddingModel,
    code_model: &OnnxEmbeddingModel,
    mode: ContextMode,
    query: Option<&str>,
) -> Result<ContextPack, LifecycleError> {
    // Foreign-vector guard: after a model switch the tables hold
    // another model's vectors until the next store wipes them.
    // Comparing this model's query embedding against them computes
    // nonsense similarity — degrade to FTS exactly like model absence.
    let provenance_ok = |space| {
        let model_id = match space {
            crate::storage::embeddings::EmbeddingSpace::Knowledge => query_model.model_id(),
            crate::storage::embeddings::EmbeddingSpace::Code => code_model.model_id(),
        };
        let conn = storage.conn();
        crate::storage::embeddings::space_provenance_matches(&conn, space, model_id)
    };
    let knowledge_ok = provenance_ok(crate::storage::embeddings::EmbeddingSpace::Knowledge);
    let code_ok = provenance_ok(crate::storage::embeddings::EmbeddingSpace::Code);

    let knowledge_embedding = query.and_then(|q| {
        if !knowledge_ok {
            return None;
        }
        use crate::embed::EmbeddingModel;
        query_model
            .embed_query(&[q])
            .ok()
            .and_then(|v| v.into_iter().next())
    });

    let code_embedding = query.and_then(|q| {
        if !code_ok {
            return None;
        }
        use crate::embed::EmbeddingModel;
        code_model
            .embed_query(&[q])
            .ok()
            .and_then(|v| v.into_iter().next())
    });

    let pack = {
        let conn = storage.conn();
        assemble_context(
            &conn,
            &AssembleParams {
                mode,
                query,
                knowledge_embedding: knowledge_embedding.as_deref(),
                code_embedding: code_embedding.as_deref(),
                max_tokens: None,
                include_stale: false,
                // Hook-fired packs are real deliveries by definition.
                record_usage: true,
            },
            config,
        )?
    };

    Ok(pack)
}
