//! ONNX Runtime embedding model implementation.
//!
//! Loads ONNX models (CodeRankEmbed for code, bge-base for knowledge)
//! via `ort` with dynamic linking. Degrades gracefully when the ONNX
//! Runtime library or model files are unavailable.

use std::path::PathBuf;
use std::sync::Mutex;

use ort::session::Session;
use tracing::warn;

use super::inference::run_inference;
use super::model::{EmbeddingError, EmbeddingModel, EmbeddingResult};
use super::model_type::ModelType;

/// ONNX Runtime embedding model.
///
/// Loads the ONNX model and tokenizer lazily on first use. If the
/// ONNX Runtime library (`libonnxruntime.so`) is not found, or the
/// model files are missing, `is_available()` returns false and `embed`
/// returns `EmbeddingError::ModelUnavailable`.
pub struct OnnxEmbeddingModel {
    model_type: ModelType,
    model_dir: PathBuf,
    model_id: String,
    dimension: usize,
    session: Mutex<Option<Session>>,
    tokenizer: Mutex<Option<tokenizers::Tokenizer>>,
    available: Mutex<bool>,
    has_token_type_ids: Mutex<bool>,
    idle_tracker: super::resources::IdleTracker,
    min_free_mb: u64,
    /// ORT download policy for this instance; `None` defers to the
    /// process-wide policy.
    ort_download: Option<bool>,
}

impl OnnxEmbeddingModel {
    /// Create a new ONNX embedding model. Does not load the model yet —
    /// that happens on first `embed()` call (lazy loading).
    ///
    /// Uses the hardcoded model ID for `model_type` to locate the
    /// model directory under `models_base`.
    pub fn new(model_type: ModelType, models_base: &std::path::Path, dimension: usize) -> Self {
        Self::configured(model_type, models_base, dimension, "", 0, 0)
    }

    /// Create a model that will never load — `is_available()` always
    /// returns false. Used for FTS-only mode where model loading
    /// overhead should be avoided entirely.
    pub fn unavailable() -> Self {
        Self {
            model_type: ModelType::Knowledge,
            model_dir: PathBuf::new(),
            model_id: String::new(),
            dimension: 0,
            session: Mutex::new(None),
            tokenizer: Mutex::new(None),
            available: Mutex::new(false),
            has_token_type_ids: Mutex::new(true),
            idle_tracker: super::resources::IdleTracker::new(0),
            min_free_mb: 0,
            ort_download: None,
        }
    }

    /// Create a never-loading model of `model_type`.
    pub fn unavailable_for(model_type: ModelType) -> Self {
        let mut m = Self::unavailable();
        m.model_type = model_type;
        m
    }

    /// Set this instance's ORT download policy, overriding the
    /// process-wide one.
    pub fn with_ort_download(mut self, allowed: bool) -> Self {
        self.ort_download = Some(allowed);
        self
    }

    /// Create a new ONNX embedding model with a config-specified model ID.
    ///
    /// When `model_id` is non-empty, the model directory is
    /// `models_base/{model_id}` instead of the hardcoded default.
    /// This wires `[embedding].code_model` and `[embedding].knowledge_model`
    /// to actual model selection.
    pub fn with_model_id(
        model_type: ModelType,
        models_base: &std::path::Path,
        dimension: usize,
        model_id: &str,
    ) -> Self {
        Self::with_resource_config(model_type, models_base, dimension, model_id, 0, 0)
    }

    /// Create with resource-aware settings (idle TTL + memory floor).
    pub fn with_resource_config(
        model_type: ModelType,
        models_base: &std::path::Path,
        dimension: usize,
        model_id: &str,
        idle_ttl_secs: u64,
        min_free_mb: u64,
    ) -> Self {
        // `force_fts_only` produces a permanently-unavailable model:
        // try_load's empty-model_dir fast path skips ONNX init entirely.
        // `code_embeddings = false` does the same scoped to the code
        // model only — knowledge retrieval keeps its vector channel.
        if super::runtime::fts_only()
            || (model_type == ModelType::Code && !super::runtime::code_embeddings_enabled())
        {
            return Self::unavailable_for(model_type);
        }
        Self::configured(
            model_type,
            models_base,
            dimension,
            model_id,
            idle_ttl_secs,
            min_free_mb,
        )
    }

    /// `with_resource_config` without the process-wide model flags, for
    /// callers that apply model settings per repo (the MCP server).
    pub fn configured(
        model_type: ModelType,
        models_base: &std::path::Path,
        dimension: usize,
        model_id: &str,
        idle_ttl_secs: u64,
        min_free_mb: u64,
    ) -> Self {
        let (model_dir, resolved_id) = if model_id.is_empty() {
            (
                model_type.model_dir(models_base),
                model_type.default_model_id().to_string(),
            )
        } else {
            (models_base.join(model_id), model_id.to_string())
        };
        Self {
            model_type,
            model_dir,
            model_id: resolved_id,
            dimension,
            session: Mutex::new(None),
            tokenizer: Mutex::new(None),
            available: Mutex::new(false),
            has_token_type_ids: Mutex::new(true),
            idle_tracker: super::resources::IdleTracker::new(idle_ttl_secs),
            min_free_mb,
            ort_download: None,
        }
    }

    /// Resolved model identity — the provenance stamp for stored vectors.
    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    /// Try to load the model and tokenizer.
    fn try_load(&self) -> EmbeddingResult<()> {
        // Check if model is loaded. If loaded but idle (TTL expired),
        // unload it and fall through to the reload path. This ensures
        // idle models are reaped rather than staying resident forever.
        if self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            if self.idle_tracker.is_idle() {
                tracing::debug!("unloading idle model {} (TTL expired)", self.model_id);
                self.unload();
                // Fall through to reload.
            } else {
                self.idle_tracker.touch();
                return Ok(());
            }
        }

        // Fast path: no model configured (FTS-only mode). Skip ONNX
        // Runtime initialization entirely — it's the slow part.
        if self.model_dir.as_os_str().is_empty() {
            return Err(EmbeddingError::ModelUnavailable(
                "no model configured (FTS-only mode)".to_string(),
            ));
        }

        if !super::resources::has_enough_memory(self.min_free_mb) {
            return Err(EmbeddingError::ModelUnavailable(format!(
                "insufficient free memory (need >= {} MB)",
                self.min_free_mb
            )));
        }

        // Ensure the ONNX Runtime library is available and initialized.
        // This discovers or downloads the ORT shared library and calls
        // ort::init_from() to point ort to it.
        if !super::runtime::ensure_ort_policy(self.ort_download) {
            return Err(EmbeddingError::ModelUnavailable(
                "ONNX Runtime library not available".to_string(),
            ));
        }

        // Clean broken cache artifacts before loading. The cache root
        // is the parent of the model directory.
        if let Some(cache_root) = super::verify::cache_root_for(&self.model_dir) {
            super::download::clean_broken_cache(cache_root);
        }

        // Find the ONNX model file. The registry knows which layout
        // each model uses (root, onnx subdir, optimized, quantized).
        let model_path = self.find_onnx_file();
        let Some(model_path) = model_path else {
            return Err(EmbeddingError::ModelUnavailable(format!(
                "model file not found under: {}",
                self.model_dir.display()
            )));
        };

        let tokenizer_path = self.model_dir.join("tokenizer.json");
        if !tokenizer_path.exists() {
            return Err(EmbeddingError::ModelUnavailable(format!(
                "tokenizer file not found: {}",
                tokenizer_path.display()
            )));
        }

        // Integrity gate: pinned models must verify, and a mismatch
        // never loads — the cache is deleted for a clean refetch.
        if let Some(msg) = super::verify::load_guard(&self.model_id, &self.model_dir, &model_path) {
            warn!("{}", msg);
            return Err(EmbeddingError::ModelUnavailable(msg));
        }

        let session = {
            let mut builder = Session::builder().map_err(|e| {
                warn!("ONNX session builder failed: {}", e);
                EmbeddingError::ModelUnavailable(format!("session builder: {}", e))
            })?;
            builder = builder
                .with_optimization_level(ort::session::builder::GraphOptimizationLevel::Level3)
                .map_err(|e| {
                    warn!("ONNX optimization level failed: {}", e);
                    EmbeddingError::ModelUnavailable(format!("optimization level: {}", e))
                })?;
            // Disable memory pattern to prevent ORT's arena from
            // growing unbounded across batched inference calls. Without
            // this, RSS climbs to 5GB+ during large embedding workloads.
            builder = builder.with_memory_pattern(false).map_err(|e| {
                warn!("ONNX memory pattern failed: {}", e);
                EmbeddingError::ModelUnavailable(format!("memory pattern: {}", e))
            })?;
            // Only commit_from_file emits the C++ schema-registration
            // flood — capture stderr there alone so session-config
            // diagnostics stay visible, and replay the tail on failure.
            let (loaded, captured) = crate::embed::suppress::capture_stderr_during(|| {
                builder.commit_from_file(&model_path)
            });
            loaded.map_err(|e| {
                let msg = crate::embed::suppress::with_diagnostics(
                    format!("failed to load ONNX model: {e}"),
                    &captured,
                );
                warn!("ONNX session load failed: {msg}");
                EmbeddingError::ModelUnavailable(msg)
            })?
        };

        // Check whether the model declares token_type_ids as an input.
        // CodeRankEmbed does not; BERT-based models do. Passing an
        // extra input the model doesn't accept causes a runtime error.
        let has_tti = session
            .inputs()
            .iter()
            .any(|i| i.name() == "token_type_ids");
        *self
            .has_token_type_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = has_tti;

        let tokenizer = tokenizers::Tokenizer::from_file(&tokenizer_path).map_err(|e| {
            warn!("tokenizer load failed: {}", e);
            EmbeddingError::ModelUnavailable(format!("failed to load tokenizer: {}", e))
        })?;

        // Truncate to 256 tokens. BERT-based models support 512, but
        // 256 captures sufficient semantic information for code/knowledge
        // embedding while halving inference time for long sequences.
        // Also set padding to the longest in the batch — the tokenizer
        // handles padding automatically, which is much faster than
        // manual padding in Rust.
        let mut tokenizer = tokenizer;
        tokenizer
            .with_truncation(Some(tokenizers::TruncationParams {
                max_length: 256,
                ..Default::default()
            }))
            .map_err(|e| {
                warn!("tokenizer truncation setup failed: {}", e);
                EmbeddingError::ModelUnavailable(format!("truncation setup: {}", e))
            })?;
        tokenizer.with_padding(Some(tokenizers::PaddingParams {
            strategy: tokenizers::PaddingStrategy::BatchLongest,
            ..Default::default()
        }));
        let tokenizer = tokenizer;

        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(session);
        *self.tokenizer.lock().unwrap_or_else(|e| e.into_inner()) = Some(tokenizer);
        *self.available.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.idle_tracker.touch();
        Ok(())
    }

    /// Drop the loaded model and tokenizer, freeing memory.
    pub fn unload(&self) {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.tokenizer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        *self.available.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }

    /// Find the ONNX model file in the model directory, trying all
    /// known layouts: root model.onnx, root model_optimized.onnx,
    /// onnx/model.onnx, onnx/model_quantized.onnx.
    fn find_onnx_file(&self) -> Option<PathBuf> {
        [
            self.model_dir.join("model_optimized.onnx"),
            self.model_dir.join("model.onnx"),
            self.model_dir.join("onnx").join("model_quantized.onnx"),
            self.model_dir.join("onnx").join("model.onnx"),
        ]
        .into_iter()
        .find(|p| p.exists())
    }

    /// Check if the model files exist on disk (without loading them).
    pub fn model_files_exist(&self) -> bool {
        self.find_onnx_file().is_some() && self.model_dir.join("tokenizer.json").exists()
    }

    /// The query prefix for instruction-aware models. CodeRankEmbed
    /// requires "Represent this query for searching relevant code: "
    /// prepended to search queries (not documents). Other models
    /// return an empty string. Determined by the registry, not string
    /// matching on the model ID.
    fn query_prefix(&self) -> &str {
        super::registry::query_prefix_for(&self.model_id)
    }
}

#[path = "onnx_trait.rs"]
mod onnx_trait;

impl OnnxEmbeddingModel {
    /// Embed a single chunk of texts (≤ CHUNK_SIZE). Holds the session
    /// and tokenizer locks for the duration of inference.
    fn embed_chunk(&self, texts: &[&str]) -> EmbeddingResult<Vec<Vec<f32>>> {
        let mut session_guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
        let mut tokenizer_guard = self.tokenizer.lock().unwrap_or_else(|e| e.into_inner());
        if session_guard.is_none() || tokenizer_guard.is_none() {
            // A concurrent try_load can unload the model (idle TTL)
            // between our try_load and this lock — a long-running
            // embed loop keeps its tracker stale while another thread
            // reaps. Reload once; fail loudly if it is still gone.
            drop(tokenizer_guard);
            drop(session_guard);
            self.try_load()?;
            session_guard = self.session.lock().unwrap_or_else(|e| e.into_inner());
            tokenizer_guard = self.tokenizer.lock().unwrap_or_else(|e| e.into_inner());
        }
        let Some(session) = session_guard.as_mut() else {
            return Err(EmbeddingError::ModelUnavailable(
                "model unloaded during embed".to_string(),
            ));
        };
        let Some(tokenizer) = tokenizer_guard.as_ref() else {
            return Err(EmbeddingError::ModelUnavailable(
                "tokenizer unloaded during embed".to_string(),
            ));
        };
        let has_tti = *self
            .has_token_type_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        run_inference(session, tokenizer, texts, self.dimension, has_tti)
    }
}

#[cfg(test)]
#[path = "onnx_tests.rs"]
mod tests;
