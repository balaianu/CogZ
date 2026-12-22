//! MCP server handler — implements `ServerHandler` for CogZ.
//!
//! The server holds a cache of `RepoState` entries keyed by canonical
//! repo path. Every tool call must provide a `repo` parameter — there
//! are no fallbacks. Models are shared across repos: if two repos use
//! the same model, they share one ONNX session instance.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rmcp::{
    ErrorData as McpError, ServerHandler, ServiceExt, model::*, tool_handler, transport::stdio,
};

use crate::embed::{ModelType, OnnxEmbeddingModel, OnnxNliModel};
use crate::mcp::errors::{mcp_internal_error, mcp_invalid_parameter};
use crate::mcp::repo_cache::{OpeningCleanup, RepoCache, RepoState, make_repo_state};
use crate::mcp::repo_open::{ModelSpec, open_repo};

/// Cache key for embedding models: (model_id, dimension, model_type).
type EmbeddingModelKey = (String, usize, ModelType, bool);

/// Cache key for NLI models: model_id only (no dimension or type).
type NliModelKey = (String, bool);

/// The MCP server. Holds a cache of repo states and a cache of model
/// instances shared across repos. Every tool call must specify which
/// repo it targets via the required `repo` parameter.
///
/// `Clone` is cheap (Arc internals) — handlers clone it into
/// `spawn_blocking` so repo resolution (canonicalize + SQLite open +
/// config stat) never runs on the async runtime thread.
#[derive(Clone)]
pub struct CogzServer {
    repo_cache: Arc<RepoCache>,
    models_dir: PathBuf,
    embedding_models: Arc<Mutex<HashMap<EmbeddingModelKey, Arc<OnnxEmbeddingModel>>>>,
    nli_models: Arc<Mutex<HashMap<NliModelKey, Arc<OnnxNliModel>>>>,
}

/// Resolve `repo` off the async thread. Equivalent to
/// `server.resolve_repo` but safe to call from a tool handler —
/// resolution opens a SQLite connection and stats config on cache
/// hit, which must not block the (single-threaded) runtime.
pub(crate) async fn resolve_repo_blocking(
    server: &CogzServer,
    repo: &str,
) -> Result<Arc<RepoState>, McpError> {
    let server = server.clone();
    let repo = repo.to_string();
    tokio::task::spawn_blocking(move || server.resolve_repo(&repo))
        .await
        .map_err(|e| mcp_internal_error("spawn_blocking", &e.to_string()))?
}

impl CogzServer {
    /// Create a server with no pre-loaded repos. Tool calls must
    /// provide `repo` explicitly. Used by `mcp-stdio` in production.
    pub fn with_models_dir_only(models_dir: &Path) -> Self {
        Self {
            repo_cache: Arc::new(RepoCache::new()),
            models_dir: models_dir.to_path_buf(),
            embedding_models: Arc::new(Mutex::new(HashMap::new())),
            nli_models: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Create a server with a pre-loaded repo. Used by tests to set
    /// up a server with an in-memory Storage without opening a real
    /// DB file. The repo is inserted into the cache so tool calls
    /// with the matching path find it without disk I/O.
    pub fn with_models_dir(
        storage: Arc<crate::storage::Storage>,
        config: crate::config::Config,
        cogz_dir: PathBuf,
        models_dir: &Path,
    ) -> Self {
        let repo_root = cogz_dir
            .parent()
            .unwrap_or(&cogz_dir)
            .canonicalize()
            .unwrap_or_else(|_| cogz_dir.parent().unwrap_or(&cogz_dir).to_path_buf());

        let query_model = Arc::new(
            OnnxEmbeddingModel::configured(
                ModelType::Knowledge,
                models_dir,
                config.embedding.dimension,
                &config.embedding.knowledge_model,
                config.embedding.model_idle_ttl,
                config.embedding.model_min_free_mb,
            )
            .with_ort_download(config.embedding.auto_download),
        );
        let code_model = Arc::new(
            OnnxEmbeddingModel::configured(
                ModelType::Code,
                models_dir,
                config.embedding.dimension,
                &config.embedding.code_model,
                config.embedding.model_idle_ttl,
                config.embedding.model_min_free_mb,
            )
            .with_ort_download(config.embedding.auto_download),
        );
        let nli_model = Arc::new(
            OnnxNliModel::configured(
                models_dir,
                &config.embedding.nli_model,
                config.embedding.model_idle_ttl,
                config.embedding.model_min_free_mb,
            )
            .with_ort_download(config.embedding.auto_download),
        );

        let knowledge_model_id = config.embedding.knowledge_model.clone();
        let code_model_id = config.embedding.code_model.clone();
        let nli_model_id = config.embedding.nli_model.clone();
        let dimension = config.embedding.dimension;
        let download = config.embedding.auto_download;

        let state = make_repo_state(
            storage,
            config,
            cogz_dir,
            None,
            query_model.clone(),
            code_model.clone(),
            nli_model.clone(),
        );

        let repo_cache = RepoCache::new();
        repo_cache.insert_ready(repo_root, state);

        let mut embedding_models = HashMap::new();
        embedding_models.insert(
            (
                knowledge_model_id,
                dimension,
                ModelType::Knowledge,
                download,
            ),
            query_model,
        );
        embedding_models.insert(
            (code_model_id, dimension, ModelType::Code, download),
            code_model,
        );

        let mut nli_models = HashMap::new();
        nli_models.insert((nli_model_id, download), nli_model);

        Self {
            repo_cache: Arc::new(repo_cache),
            models_dir: models_dir.to_path_buf(),
            embedding_models: Arc::new(Mutex::new(embedding_models)),
            nli_models: Arc::new(Mutex::new(nli_models)),
        }
    }

    /// Resolve a repo from the cache or open it on demand.
    /// `repo` is the absolute path to the project root.
    ///
    /// Thundering herd protection: if two concurrent calls target the
    /// same new repo, only one opens it. The other waits on a per-key
    /// mutex, then uses the cached result.
    ///
    /// Config staleness: on cache hit, checks if config.toml was
    /// modified since the entry was created. If so, evicts and reopens.
    pub fn resolve_repo(&self, repo: &str) -> Result<Arc<RepoState>, McpError> {
        let path = PathBuf::from(repo);
        let canonical = path.canonicalize().map_err(|e| {
            let mut msg = format!(
                "Cannot resolve repo path '{}': {}. Provide an absolute path to the project root.",
                repo, e
            );
            if e.kind() == std::io::ErrorKind::NotFound {
                msg.push_str(
                    " If cogz runs inside a container, the host path does not exist \
                     inside it — the repo must be volume-mounted at its exact host path \
                     (e.g. `-v /home/you/proj:/home/you/proj`), because tool calls pass \
                     absolute host paths.",
                );
            }
            mcp_invalid_parameter(&msg)
        })?;

        enforce_trusted_roots(&canonical, &crate::config::LocalConfig::load_machine())?;

        loop {
            // Fast path: cache hit, config fresh.
            match self.repo_cache.get(&canonical) {
                Ok(Some(state)) => return Ok(state),
                Ok(None) => {} // Not ready — fall through to open.
                Err(path) => {
                    // Config changed — evict and retry.
                    self.repo_cache.remove(&path);
                    continue;
                }
            }

            // Slow path: claim the Opening slot.
            let opening_lock = match self.repo_cache.begin_open(&canonical) {
                Some(lock) => lock,
                None => continue, // Another caller inserted — retry.
            };

            // Hold the per-key lock during I/O so concurrent callers wait.
            let _opening_guard = opening_lock.lock().unwrap_or_else(|e| e.into_inner());

            // The Opening marker must not survive this call under any
            // control flow: open_repo panicking would otherwise strand
            // it forever, and every later caller would wait, retry, see
            // the marker, and wait again — a livelock. The guard removes
            // the marker on drop unless disarmed by a successful finish.
            let mut cleanup = OpeningCleanup::new(&self.repo_cache, canonical.clone());

            match open_repo(
                &canonical,
                |spec| self.get_or_create_embedding_model(spec),
                |id, ttl, mb, dl| self.get_or_create_nli_model(id, ttl, mb, dl),
            ) {
                Ok(state) => {
                    self.repo_cache.finish_open(canonical, state.clone());
                    cleanup.disarm();
                    return Ok(state);
                }
                Err(e) => {
                    return Err(e);
                }
            }
        }
    }

    /// Get a shared embedding model from the cache, or create and
    /// cache a new one. Two repos with the same model_id and dimension
    /// share the same ONNX session, unless their ORT download policies
    /// differ — the policy belongs to the instance that loads.
    fn get_or_create_embedding_model(
        &self,
        spec: ModelSpec<'_>,
    ) -> Result<Arc<OnnxEmbeddingModel>, McpError> {
        let ModelSpec {
            model_type,
            model_id,
            dimension,
            idle_ttl,
            min_free_mb,
            ort_download,
        } = spec;
        let key = (model_id.to_string(), dimension, model_type, ort_download);

        {
            let cache = self
                .embedding_models
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(model) = cache.get(&key) {
                return Ok(model.clone());
            }
        }

        let model = Arc::new(
            OnnxEmbeddingModel::configured(
                model_type,
                &self.models_dir,
                dimension,
                model_id,
                idle_ttl,
                min_free_mb,
            )
            .with_ort_download(ort_download),
        );

        let mut cache = self
            .embedding_models
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = cache.get(&key) {
            return Ok(existing.clone());
        }
        cache.insert(key, model.clone());
        Ok(model)
    }

    /// Get a shared NLI model from the cache, or create and cache
    /// a new one.
    fn get_or_create_nli_model(
        &self,
        model_id: &str,
        idle_ttl: u64,
        min_free_mb: u64,
        ort_download: bool,
    ) -> Result<Arc<OnnxNliModel>, McpError> {
        let key = (model_id.to_string(), ort_download);
        {
            let cache = self.nli_models.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(model) = cache.get(&key) {
                return Ok(model.clone());
            }
        }

        let model = Arc::new(
            OnnxNliModel::configured(&self.models_dir, model_id, idle_ttl, min_free_mb)
                .with_ort_download(ort_download),
        );

        let mut cache = self.nli_models.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = cache.get(&key) {
            return Ok(existing.clone());
        }
        cache.insert(key, model.clone());
        Ok(model)
    }
}

/// Start the MCP server over stdio. Blocks until the client disconnects.
pub async fn run_stdio(server: CogzServer) -> anyhow::Result<()> {
    let service = server
        .serve(stdio())
        .await
        .inspect_err(|e| tracing::error!("MCP serve error: {:?}", e))?;
    service.waiting().await?;
    Ok(())
}

#[tool_handler]
impl ServerHandler for CogzServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_protocol_version(ProtocolVersion::LATEST)
            .with_server_info(Implementation::new("cogz", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "CogZ — local-first engineering cognition runtime. \
                 RETRIEVE: search (ranked hybrid retrieval), get_context \
                 (assembled task pack), get_callers/get_impact/find_orphans \
                 (code graph), query_entities (browse knowledge layer), \
                 list_entities (id+title enumeration). \
                 WRITE: create_entity (entity_type=observation|rule|knowledge — \
                 pick by lifecycle: obs=raw finding, rule=verified directive, \
                 knowledge=editable doc), update_knowledge (the only content \
                 edit), verify_knowledge (re-stamp provenance, clear drift). \
                 SYSTEM: get_status, suggest_observations, consolidate, \
                 capture_event (hooks only). \
                 Every tool requires a `repo` parameter — the absolute path \
                 to the project root containing .cogz/."
                    .to_string(),
            )
    }
}

/// Confine the MCP server to machine-owner-approved working trees.
/// Without this gate the server is a confused deputy: it runs with the
/// machine owner's filesystem powers, and any process that can reach
/// the stdio channel — including an agent session acting under
/// injected instructions — can point tools at any repo path on the
/// machine. Empty `trusted_roots` means unscoped (legacy behavior);
/// the machine owner opts into confinement, never the repo.
///
/// Component-aware matching: `starts_with` on paths compares whole
/// components, so `/home/me/src` does not trust `/home/me/src-evil`.
/// Roots are canonicalized before comparison because the repo path
/// is — a root spelled through a symlink must still match.
pub fn enforce_trusted_roots(
    canonical: &std::path::Path,
    local: &crate::config::LocalConfig,
) -> Result<(), McpError> {
    if local.trust.trusted_roots.is_empty() {
        return Ok(());
    }
    for root in &local.trust.trusted_roots {
        let root_path = std::path::PathBuf::from(root);
        let Ok(root_canonical) = root_path.canonicalize() else {
            tracing::warn!("trusted_root {root} does not resolve — skipped");
            continue;
        };
        if canonical.starts_with(&root_canonical) {
            return Ok(());
        }
    }
    Err(mcp_invalid_parameter(&format!(
        "Repo path {} is outside the machine-local trusted_roots —          add its parent to ~/.config/cogz/config.toml [trust] trusted_roots to allow it.",
        canonical.display()
    )))
}

#[cfg(test)]
#[path = "trust_tests.rs"]
mod trust_tests;
