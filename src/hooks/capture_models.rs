//! Embedding and NLI models for one hook invocation.

use crate::config::Config;
use crate::embed::{ModelType, OnnxEmbeddingModel, OnnxNliModel};

/// Build the query, code and NLI models a hook uses.
pub(super) fn hook_models(
    config: &Config,
    fts_only: bool,
) -> (OnnxEmbeddingModel, OnnxEmbeddingModel, Option<OnnxNliModel>) {
    // Create embedding models unless FTS-only mode is requested.
    // FTS-only mode skips ONNX runtime initialization entirely,
    // making hook calls fast (~2s vs ~40s with model loading).
    // Models are lazy-loaded — creating the objects is cheap; the
    // actual ONNX runtime loads on first embed call.
    if fts_only {
        (
            OnnxEmbeddingModel::unavailable(),
            OnnxEmbeddingModel::unavailable(),
            None,
        )
    } else {
        let models_dir = crate::embed::models_dir();
        let nli = OnnxNliModel::with_resource_config(
            &models_dir,
            &config.embedding.nli_model,
            config.embedding.model_idle_ttl,
            config.embedding.model_min_free_mb,
        );
        (
            OnnxEmbeddingModel::with_resource_config(
                ModelType::Knowledge,
                &models_dir,
                config.embedding.dimension,
                &config.embedding.knowledge_model,
                config.embedding.model_idle_ttl,
                config.embedding.model_min_free_mb,
            ),
            OnnxEmbeddingModel::with_resource_config(
                ModelType::Code,
                &models_dir,
                config.embedding.dimension,
                &config.embedding.code_model,
                config.embedding.model_idle_ttl,
                config.embedding.model_min_free_mb,
            ),
            Some(nli),
        )
    }
}
