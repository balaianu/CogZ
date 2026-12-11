//! Open a repo for the MCP server: config, storage, and the repo's
//! models resolved under that repo's own model settings.

use std::sync::Arc;

use rmcp::ErrorData as McpError;

use crate::mcp::errors::{mcp_internal_error, mcp_invalid_parameter};
use crate::mcp::repo_cache::{RepoState, make_repo_state};

/// What `open_repo` asks the server's shared model cache for.
pub struct ModelSpec<'a> {
    pub model_type: crate::embed::ModelType,
    pub model_id: &'a str,
    pub dimension: usize,
    pub idle_ttl: u64,
    pub min_free_mb: u64,
    pub ort_download: bool,
}

/// Open a repo: load config, open DB, get shared models.
/// Called by the server when a cache miss occurs. Per-repo model
/// settings stay on this repo's models: one server process serves
/// repos with different configs.
pub fn open_repo(
    canonical: &std::path::Path,
    get_embedding_model: impl Fn(
        ModelSpec<'_>,
    ) -> Result<Arc<crate::embed::OnnxEmbeddingModel>, McpError>,
    get_nli_model: impl Fn(&str, u64, u64, bool) -> Result<Arc<crate::embed::OnnxNliModel>, McpError>,
) -> Result<Arc<RepoState>, McpError> {
    use crate::embed::{ModelType, OnnxEmbeddingModel, OnnxNliModel};

    let cogz_dir = canonical.join(".cogz");
    let config_path = cogz_dir.join("config.toml");
    if !config_path.exists() {
        return Err(mcp_invalid_parameter(&format!(
            "No .cogz/ directory found in {}. Run `cogz init` first.",
            canonical.display()
        )));
    }

    let config = crate::config::load(&config_path)
        .map_err(|e| mcp_internal_error("config", &e.to_string()))?;

    let db_path = crate::config::resolve_db_path(canonical, &config.storage.db_path)
        .map_err(|e| mcp_internal_error("config", &e.to_string()))?;
    if !db_path.exists() {
        return Err(mcp_invalid_parameter(&format!(
            "Database not found at {}. Run `cogz index` first.",
            db_path.display()
        )));
    }

    let storage = Arc::new(
        crate::storage::Storage::open(&db_path, config.embedding.dimension)
            .map_err(|e| mcp_internal_error("storage", &e.to_string()))?,
    );

    let emb = &config.embedding;
    let spec = |model_type, model_id| ModelSpec {
        model_type,
        model_id,
        dimension: emb.dimension,
        idle_ttl: emb.model_idle_ttl,
        min_free_mb: emb.model_min_free_mb,
        ort_download: emb.auto_download,
    };
    let query_model = if emb.force_fts_only {
        Arc::new(OnnxEmbeddingModel::unavailable_for(ModelType::Knowledge))
    } else {
        get_embedding_model(spec(ModelType::Knowledge, &emb.knowledge_model))?
    };
    let code_model = if emb.force_fts_only || !emb.code_embeddings {
        Arc::new(OnnxEmbeddingModel::unavailable_for(ModelType::Code))
    } else {
        get_embedding_model(spec(ModelType::Code, &emb.code_model))?
    };
    let nli_model = if emb.force_fts_only {
        Arc::new(OnnxNliModel::unavailable())
    } else {
        get_nli_model(
            &emb.nli_model,
            emb.model_idle_ttl,
            emb.model_min_free_mb,
            emb.auto_download,
        )?
    };

    Ok(make_repo_state(
        storage,
        config,
        cogz_dir,
        Some(db_path),
        query_model,
        code_model,
        nli_model,
    ))
}

#[cfg(test)]
#[path = "repo_open_tests.rs"]
mod tests;
