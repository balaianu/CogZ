//! Embedding layer — ONNX model inference and content-hash caching.
//!
//! Provides the `EmbeddingModel` trait, an ONNX Runtime implementation,
//! and a content-hash cache that avoids re-embedding unchanged text.
//! Degrades gracefully when models are unavailable (FTS-only search).

pub mod cache;
pub(crate) mod checksum;
pub mod download;
pub mod inference;
pub mod model;
pub mod model_type;
pub mod nli;
mod nli_labels;
pub mod onnx;
pub mod pooling;
pub mod registry;
pub mod resources;
pub mod runtime;
pub mod similarity;
pub mod suppress;
pub mod verify;

pub use cache::EmbeddingCache;
pub use download::{
    DownloadError, DownloadedModel, clean_broken_cache, download_model, is_model_cached,
};
pub use model::{
    EmbeddingModel, EmbeddingResult, MockEmbeddingModel, MockNliModel, NliLabel, NliModel,
    NliProbabilities,
};
pub use model_type::ModelType;
pub use nli::OnnxNliModel;
pub use onnx::OnnxEmbeddingModel;
pub use registry::{ModelKind, lookup, onnx_filename, onnx_relative_path, resolve_source};
pub use runtime::{ensure_ort, set_code_embeddings, set_fts_only, set_ort_download_allowed};

/// Get the models directory: `~/.local/share/cogz/models/` on Linux,
/// `%LOCALAPPDATA%/cogz/models/` on Windows, or `cogz/models` under the
/// temp dir when the account has no home directory.
pub fn models_dir() -> std::path::PathBuf {
    // Never cwd-relative: that would put hundreds of MB inside the repo
    // and load an ONNX Runtime library a cloned repo could ship.
    crate::paths::data_dir()
        .unwrap_or_else(|| std::env::temp_dir().join("cogz"))
        .join("models")
}

/// Resolve the model id the same way model construction does: an
/// empty config value means the type's default. Provenance checks
/// must use the resolved id because that is what the write path
/// stamps — comparing against the raw config string would treat the
/// default model as a foreign model whenever config leaves it blank.
pub fn resolve_model_id(model_type: ModelType, config_id: &str) -> String {
    if config_id.is_empty() {
        model_type.default_model_id().to_string()
    } else {
        config_id.to_string()
    }
}
