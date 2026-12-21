//! Model registry — maps logical model names to actual HuggingFace
//! download sources.
//!
//! CogZ-py discovered that the canonical model names (e.g.
//! `nomic-ai/CodeRankEmbed-int8`) are often gated or lack ONNX files.
//! The solution is to download from community ONNX export repos that
//! are ungated and provide pre-optimized/quantized ONNX files.
//!
//! This registry mirrors CogZ-py's `_CUSTOM_MODELS` mapping, adapted
//! for the Rust implementation.

/// Which ONNX file to download for a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnnxLayout {
    /// `model.onnx` at the repo root (Qdrant's `all-MiniLM-L6-v2-onnx`).
    RootModel,
    /// `model_optimized.onnx` at the repo root (Qdrant's `-onnx-Q` repos).
    RootOptimized,
    /// `onnx/model.onnx` in a subdirectory (Xenova, cross-encoder exports).
    OnnxSubdir,
    /// `onnx/model_quint8_avx2.onnx` — INT8 quantized for AVX2 CPUs.
    OnnxSubdirQuantizedAvx2,
}

/// A model entry in the registry.
#[derive(Debug, Clone)]
pub struct ModelEntry {
    /// The HuggingFace repo to download from (e.g. `mrsladoje/CodeRankEmbed-onnx-int8`).
    pub hf_source: &'static str,
    /// Where the ONNX file lives in the repo.
    pub onnx_layout: OnnxLayout,
    /// Embedding dimension (must match config).
    pub dim: usize,
    /// Model size in MB (for progress reporting).
    pub size_mb: usize,
    /// Query prefix for instruction-aware models. CodeRankEmbed requires
    /// "Represent this query for searching relevant code: " prepended to
    /// search queries. Empty string for models that don't need a prefix.
    pub query_prefix: &'static str,
}

/// The logical model kind — determines which registry entry to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelKind {
    Code,
    Knowledge,
    Nli,
}

impl ModelKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Knowledge => "knowledge",
            Self::Nli => "nli",
        }
    }
}

/// Default model IDs — the values written into `config.toml` by
/// `cogz init`. These are the logical names users see. The registry
/// maps them to actual download sources.
pub const DEFAULT_CODE_MODEL: &str = "nomic-ai/CodeRankEmbed-int8";
pub const DEFAULT_KNOWLEDGE_MODEL: &str = "BAAI/bge-base-en-v1.5";
pub const DEFAULT_NLI_MODEL: &str = "cross-encoder/nli-deberta-v3-xsmall";
pub const DEFAULT_DIMENSION: usize = 768;

/// Look up a model ID in the registry. Returns the actual HF source
/// repo and ONNX file layout.
///
/// If the model ID is not in the registry, returns None — the caller
/// should treat it as a direct HF repo ID with `OnnxLayout::OnnxSubdir`
/// (the most common layout for community ONNX exports).
pub fn lookup(model_id: &str) -> Option<ModelEntry> {
    match model_id {
        // Code: INT8 quantized CodeRankEmbed — 139MB, 768d, code-specific.
        // Proven in CogZ-py: 74% less RAM, 38% faster, cosine ≥ 0.96 vs FP32.
        "nomic-ai/CodeRankEmbed-int8" => Some(ModelEntry {
            hf_source: "mrsladoje/CodeRankEmbed-onnx-int8",
            onnx_layout: OnnxLayout::OnnxSubdir,
            dim: 768,
            size_mb: 139,
            query_prefix: "Represent this query for searching relevant code: ",
        }),

        // Code: full-precision CodeRankEmbed — 548MB, 768d.
        "nomic-ai/CodeRankEmbed" => Some(ModelEntry {
            hf_source: "jamie8johnson/CodeRankEmbed-onnx",
            onnx_layout: OnnxLayout::OnnxSubdir,
            dim: 768,
            size_mb: 548,
            query_prefix: "Represent this query for searching relevant code: ",
        }),

        // Knowledge: Qdrant's graph-optimized bge-base — 210MB, 768d.
        // Uses model_optimized.onnx with graph optimizations baked in.
        "BAAI/bge-base-en-v1.5" => Some(ModelEntry {
            hf_source: "Qdrant/bge-base-en-v1.5-onnx-Q",
            onnx_layout: OnnxLayout::RootOptimized,
            dim: 768,
            size_mb: 210,
            query_prefix: "",
        }),

        // Knowledge: Qdrant's bge-small — 64MB, 384d. Lighter alternative.
        "BAAI/bge-small-en-v1.5" => Some(ModelEntry {
            hf_source: "Qdrant/bge-small-en-v1.5-onnx-Q",
            onnx_layout: OnnxLayout::RootOptimized,
            dim: 384,
            size_mb: 64,
            query_prefix: "",
        }),

        // NLI: cross-encoder deberta-v3-xsmall — 284MB full, 87MB quantized.
        // We use the quint8 AVX2 quantized variant for 3x smaller size.
        "cross-encoder/nli-deberta-v3-xsmall" => Some(ModelEntry {
            hf_source: "cross-encoder/nli-deberta-v3-xsmall",
            onnx_layout: OnnxLayout::OnnxSubdirQuantizedAvx2,
            dim: 768,
            size_mb: 87,
            query_prefix: "",
        }),

        // Fallback: Xenova NLI export (if someone has it cached).
        "Xenova/nli-deberta-v3-xsmall" => Some(ModelEntry {
            hf_source: "Xenova/nli-deberta-v3-xsmall",
            onnx_layout: OnnxLayout::OnnxSubdir,
            dim: 768,
            size_mb: 284,
            query_prefix: "",
        }),

        _ => None,
    }
}

/// Resolve a model ID to its HF download source. If the model is in
/// the registry, uses the mapped source. Otherwise, uses the model ID
/// directly (assuming it's a valid HF repo with `onnx/model.onnx`).
pub fn resolve_source(model_id: &str) -> (&'static str, OnnxLayout) {
    if let Some(entry) = lookup(model_id) {
        (entry.hf_source, entry.onnx_layout)
    } else {
        // Unknown model — try as direct repo with onnx/model.onnx layout.
        // Leak the string to get a 'static lifetime (this is called once
        // per model load, not in a hot loop).
        let leaked: &'static str = Box::leak(model_id.to_string().into_boxed_str());
        (leaked, OnnxLayout::OnnxSubdir)
    }
}

/// Look up the query prefix for a model ID. Returns the prefix
/// string (empty for models that don't need one).
pub fn query_prefix_for(model_id: &str) -> &'static str {
    lookup(model_id).map(|e| e.query_prefix).unwrap_or("")
}

/// The ONNX filename to download for a given layout.
pub fn onnx_filename(layout: OnnxLayout) -> &'static str {
    match layout {
        OnnxLayout::RootModel => "model.onnx",
        OnnxLayout::RootOptimized => "model_optimized.onnx",
        OnnxLayout::OnnxSubdir => "onnx/model.onnx",
        OnnxLayout::OnnxSubdirQuantizedAvx2 => "onnx/model_quint8_avx2.onnx",
    }
}

/// The ONNX file path relative to the snapshot root, for loader use.
pub fn onnx_relative_path(layout: OnnxLayout) -> &'static str {
    match layout {
        OnnxLayout::RootModel => "model.onnx",
        OnnxLayout::RootOptimized => "model_optimized.onnx",
        OnnxLayout::OnnxSubdir => "onnx/model.onnx",
        OnnxLayout::OnnxSubdirQuantizedAvx2 => "onnx/model_quint8_avx2.onnx",
    }
}

/// Pinned SHA-256 hashes for the files of each registered model,
/// keyed by logical model id: (repo-relative path, hex digest).
///
/// These are the supply-chain trust root for model downloads. The
/// registry sources are community re-exports — a compromised upstream
/// account could otherwise serve altered ONNX or tokenizer files that
/// every user would silently load. Verification fails closed: a
/// mismatching file makes the model unavailable, never a silent load.
///
/// Bootstrapped trust-on-first-use from known-good caches (same
/// posture as Cargo.lock). Models not in this table load with a
/// loud warning rather than a refusal — custom user models remain
/// possible — but they are unverified by construction.
pub fn pinned_files(model_id: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match model_id {
        "nomic-ai/CodeRankEmbed-int8" => Some(&[
            (
                "onnx/model.onnx",
                "4eae31d09b1843103a1ebd5e2b2e24b5a5cad441a33906b35b12b1e2ed91d1db",
            ),
            (
                "tokenizer.json",
                "91f1def9b9391fdabe028cd3f3fcc4efd34e5d1f08c3bf2de513ebb5911a1854",
            ),
            (
                "config.json",
                "d9cac600c987632c33d61a7ed7f7b3ff0a52e7eb41440b661266a9c88f75ebcd",
            ),
        ]),
        "nomic-ai/CodeRankEmbed" => Some(&[
            (
                "onnx/model.onnx",
                "a5454ae55b5ee6888b8f59f30c645c9da1c6ac887627b84dc62b30064bce9546",
            ),
            (
                "tokenizer.json",
                "91f1def9b9391fdabe028cd3f3fcc4efd34e5d1f08c3bf2de513ebb5911a1854",
            ),
            (
                "config.json",
                "96fc4007ae641a67e24cc7410d11f2c42b45cab9ce78bc6a6fd46fd872d5d389",
            ),
        ]),
        "BAAI/bge-base-en-v1.5" => Some(&[
            (
                "model_optimized.onnx",
                "4e556722bc4f65716c544c8a931f1e90fb3f866e5741fd93a96f051d673339c7",
            ),
            (
                "tokenizer.json",
                "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66",
            ),
            (
                "config.json",
                "86f84a5285de7f1ee673f712387219ef1e261ec27dcd870e793a80f9da1aaa3b",
            ),
        ]),
        "BAAI/bge-small-en-v1.5" => Some(&[
            (
                "model_optimized.onnx",
                "51f1bd0addd6e859e42c2c8021a5e5461385bb676a649f4b269aa445449f2431",
            ),
            (
                "tokenizer.json",
                "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66",
            ),
            (
                "config.json",
                "13582bcf2effc85b7bf3d3f5532e686bc1c9ce86bb009d10f0ec33cbe92299dd",
            ),
        ]),
        "cross-encoder/nli-deberta-v3-xsmall" => Some(&[
            (
                "onnx/model_quint8_avx2.onnx",
                "21b14751a95520953bfcc607ceeb617de7cbeaeb6d60f4c8966716c743985337",
            ),
            (
                "tokenizer.json",
                "5124ef2ead1a10a717703bc436de7f353da76d6340e4587719b42b1693707964",
            ),
            (
                "config.json",
                "8d9f07bf7ba54a6fc3b1962483056f94c39dcf188db4cf61843e1c88f94b2342",
            ),
        ]),
        "Xenova/nli-deberta-v3-xsmall" => Some(&[
            (
                "onnx/model.onnx",
                "2fd05dda1dd5a078b85857dfa23b751a680d8cc621e2450ea6d50d028eaaf104",
            ),
            (
                "tokenizer.json",
                "a86f883318afa11c8c10466f1bf4efaeb6ded28a52cbe57217a8fa0d0a2a87df",
            ),
            (
                "config.json",
                "ec0bd14cc28640326474399cd61d38ccd52b64900228799d0f81debda8c4bc53",
            ),
        ]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_maps_default_code_model() {
        let entry = lookup(DEFAULT_CODE_MODEL).unwrap();
        assert_eq!(entry.hf_source, "mrsladoje/CodeRankEmbed-onnx-int8");
        assert_eq!(entry.onnx_layout, OnnxLayout::OnnxSubdir);
        assert_eq!(entry.dim, 768);
    }

    #[test]
    fn registry_maps_default_knowledge_model() {
        let entry = lookup(DEFAULT_KNOWLEDGE_MODEL).unwrap();
        assert_eq!(entry.hf_source, "Qdrant/bge-base-en-v1.5-onnx-Q");
        assert_eq!(entry.onnx_layout, OnnxLayout::RootOptimized);
        assert_eq!(entry.dim, 768);
    }

    #[test]
    fn registry_maps_coderank_int8() {
        let entry = lookup("nomic-ai/CodeRankEmbed-int8").unwrap();
        assert_eq!(entry.hf_source, "mrsladoje/CodeRankEmbed-onnx-int8");
        assert_eq!(entry.onnx_layout, OnnxLayout::OnnxSubdir);
        assert_eq!(entry.dim, 768);
    }

    #[test]
    fn registry_maps_bge_base() {
        let entry = lookup("BAAI/bge-base-en-v1.5").unwrap();
        assert_eq!(entry.hf_source, "Qdrant/bge-base-en-v1.5-onnx-Q");
        assert_eq!(entry.onnx_layout, OnnxLayout::RootOptimized);
        assert_eq!(entry.dim, 768);
    }

    #[test]
    fn registry_maps_nli() {
        let entry = lookup(DEFAULT_NLI_MODEL).unwrap();
        assert_eq!(entry.hf_source, "cross-encoder/nli-deberta-v3-xsmall");
        assert_eq!(entry.onnx_layout, OnnxLayout::OnnxSubdirQuantizedAvx2);
    }

    #[test]
    fn unknown_model_falls_back_to_direct() {
        let (source, layout) = resolve_source("some/custom/model");
        assert_eq!(source, "some/custom/model");
        assert_eq!(layout, OnnxLayout::OnnxSubdir);
    }

    #[test]
    fn onnx_filename_matches_layout() {
        assert_eq!(
            onnx_filename(OnnxLayout::RootOptimized),
            "model_optimized.onnx"
        );
        assert_eq!(onnx_filename(OnnxLayout::OnnxSubdir), "onnx/model.onnx");
        assert_eq!(
            onnx_filename(OnnxLayout::OnnxSubdirQuantizedAvx2),
            "onnx/model_quint8_avx2.onnx"
        );
    }
}
