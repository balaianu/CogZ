//! CLI embedding helpers — orchestrate model selection and the
//! lock-drop-reacquire pattern for embedding synced entities and
//! search queries.

use std::path::Path;

use cogz::config::Config;
use cogz::storage::Storage;

/// Embed synced entities, selecting the model per entity type.
/// Code entities use CodeRankEmbed; knowledge entities use bge-base.
/// Returns the count of entities successfully embedded. If a model
/// is unavailable, those entities are skipped (graceful degradation).
///
/// By default, only knowledge entities are embedded inline (fast —
/// usually <50 entities). Code entities are deferred to a background
/// process via `spawn_code_embed_background` to avoid blocking the
/// index command for minutes on large codebases.
///
/// Entity data is fetched under the DB lock, then the lock is dropped
/// during model inference, then re-acquired to store vectors.
pub fn embed_synced(
    storage: &Storage,
    config: &Config,
    entity_ids: &[String],
    cogz_dir: &Path,
    bg_lock_held: bool,
) -> usize {
    use cogz::embed::{EmbeddingCache, ModelType, OnnxEmbeddingModel};
    use cogz::storage::crud::EntityType;

    let models_dir = models_dir();
    let cache = EmbeddingCache::new();

    // Phase 1: fetch entity data under the lock, then drop it
    let entities: Vec<_> = {
        let conn = storage.conn();
        match cogz::storage::crud::get_entities_batch(&conn, entity_ids) {
            Ok(entities) => entities,
            Err(e) => {
                eprintln!("warning: failed to fetch entities for embedding: {e}");
                return 0;
            }
        }
    };

    let (code_entities, knowledge_entities): (Vec<_>, Vec<_>) =
        entities.iter().cloned().partition(|e| {
            EntityType::parse(&e.r#type)
                .map(|t| t.is_code())
                .unwrap_or(false)
        });

    // Phase 2: embed knowledge entities inline (fast — few entities)
    let mut all_embeddings = Vec::new();
    // The provenance stamp must be the resolved id — the raw config
    // string is empty when the default model is in use, while every
    // other write path stamps the resolved default.
    let mut knowledge_model_id = String::new();

    if !knowledge_entities.is_empty() {
        let model = OnnxEmbeddingModel::with_resource_config(
            ModelType::Knowledge,
            &models_dir,
            config.embedding.dimension,
            &config.embedding.knowledge_model,
            config.embedding.model_idle_ttl,
            config.embedding.model_min_free_mb,
        );
        if model.model_files_exist() {
            knowledge_model_id = model.model_id().to_string();
            all_embeddings.extend(cogz::files::embed_sync::embed_entities(
                &model,
                &cache,
                &knowledge_entities,
            ));
        }
    }

    // Phase 3: store knowledge vectors under the lock
    if !all_embeddings.is_empty() {
        let mut conn = storage.conn();
        cogz::files::embed_sync::store_embeddings(&mut conn, &all_embeddings, &knowledge_model_id);
    }

    // Phase 4: embed code entities inline if there are few enough,
    // otherwise defer to background. The threshold is 50 — below that,
    // inline embedding takes seconds. Above it, background is better.
    const INLINE_CODE_THRESHOLD: usize = 50;

    let code_count = code_entities.len();
    if code_count <= INLINE_CODE_THRESHOLD {
        return embed_code_inline(&code_entities, config, &cache, storage) + all_embeddings.len();
    }

    // Gate the spawn on model presence, same as the inline path —
    // without it a model-less corpus would spawn a process that exits
    // immediately on every index.
    let code_model = OnnxEmbeddingModel::with_resource_config(
        ModelType::Code,
        &models_dir,
        config.embedding.dimension,
        &config.embedding.code_model,
        config.embedding.model_idle_ttl,
        config.embedding.model_min_free_mb,
    );
    if !code_model.model_files_exist() {
        return all_embeddings.len();
    }

    // Defer code embedding to a background process.
    let code_ids: Vec<String> = code_entities.iter().map(|e| e.id.clone()).collect();
    spawn_code_embed_background(storage, config, &code_ids, cogz_dir, bg_lock_held);
    all_embeddings.len()
}

/// Embed code entities inline (synchronous). Used when the count is
/// small enough that blocking is acceptable.
fn embed_code_inline(
    code_entities: &[cogz::storage::crud::Entity],
    config: &Config,
    cache: &cogz::embed::EmbeddingCache,
    storage: &Storage,
) -> usize {
    use cogz::embed::{ModelType, OnnxEmbeddingModel};

    let models_dir = models_dir();
    let model = OnnxEmbeddingModel::with_resource_config(
        ModelType::Code,
        &models_dir,
        config.embedding.dimension,
        &config.embedding.code_model,
        config.embedding.model_idle_ttl,
        config.embedding.model_min_free_mb,
    );

    if !model.model_files_exist() {
        return 0;
    }

    let embeddings = cogz::files::embed_sync::embed_entities(&model, cache, code_entities);
    if embeddings.is_empty() {
        return 0;
    }
    let mut conn = storage.conn();
    cogz::files::embed_sync::store_embeddings(&mut conn, &embeddings, model.model_id())
}

/// Spawn a background process to embed code entities. The index
/// command returns immediately; embeddings fill in over time.
///
/// The background process is a `cogz embed-bg` invocation that
/// re-opens the DB, embeds the entities, and stores vectors. This
/// avoids holding the DB lock in the foreground process.
pub(crate) fn spawn_code_embed_background(
    storage: &Storage,
    config: &Config,
    entity_ids: &[String],
    cogz_dir: &Path,
    bg_lock_held: bool,
) {
    // Write the entity IDs under the per-user state dir — project
    // data has no business in a world-readable shared temp.
    let state_dir = cogz::paths::state_dir();
    let id_file = state_dir.join(format!(
        "cogz-embed-bg-{}-{}.txt",
        std::process::id(),
        chrono::Utc::now().timestamp()
    ));

    let wrote = std::fs::create_dir_all(&state_dir).is_ok()
        && std::fs::File::options()
            .create_new(true)
            .write(true)
            .open(&id_file)
            .and_then(|mut f| std::io::Write::write_all(&mut f, entity_ids.join("\n").as_bytes()))
            .is_ok();
    if !wrote {
        tracing::warn!("failed to write background embed ID file");
        return;
    }

    // Get the DB path for the background process to re-open.
    let db_path: Option<String> = {
        let conn = storage.conn();
        conn.query_row(
            "SELECT file FROM pragma_database_list() WHERE name='main'",
            [],
            |row| row.get(0),
        )
        .ok()
    };

    let Some(db_path) = db_path else {
        tracing::warn!("failed to get DB path for background embedding");
        let _ = std::fs::remove_file(&id_file);
        return;
    };

    // Find the cogz binary.
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("cogz"));

    // Spawn the background process. `--lock-held` tells the child that
    // this process holds `.bg.lock` and is about to exit, so it waits
    // for the lock rather than treating it as another worker's.
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("embed-bg")
        .arg("--db")
        .arg(&db_path)
        .arg("--ids-file")
        .arg(&id_file)
        .arg("--cogz-dir")
        .arg(cogz_dir)
        .arg("--code-model")
        .arg(&config.embedding.code_model)
        .arg("--dimension")
        .arg(config.embedding.dimension.to_string())
        .arg("--idle-ttl")
        .arg(config.embedding.model_idle_ttl.to_string())
        .arg("--min-free-mb")
        .arg(config.embedding.model_min_free_mb.to_string());
    if bg_lock_held {
        cmd.arg("--lock-held");
    }
    let result = cmd
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();

    match result {
        Ok(child) => {
            println!(
                "  Code embedding deferred to background ({} entities, pid={})",
                entity_ids.len(),
                child.id()
            );
            // Detach the child so it survives the parent's exit.
            drop(child);
        }
        Err(e) => {
            tracing::warn!("failed to spawn background embedding: {}", e);
            println!(
                "  Code embedding skipped ({} entities — run `cogz embed-bg` manually)",
                entity_ids.len()
            );
        }
    }

    // Clean up the ID file eventually (the background process reads it
    // and deletes it when done, but if spawn fails we clean up here).
    // We don't delete it here because the child may still be starting.
}

/// Get the models directory: `~/.local/share/cogz/models/`
pub fn models_dir() -> std::path::PathBuf {
    cogz::embed::models_dir()
}

/// Embed a search query using the configured knowledge model.
/// Returns None if the model is unavailable (graceful degradation
/// to FTS-only search).
pub fn embed_query(config: &Config, query: &str) -> Option<Vec<f32>> {
    embed_query_with_model(config, query, false)
}

/// Embed a search query. When `code` is true, uses the code model
/// (CodeRankEmbed with its query prefix). Otherwise uses the knowledge
/// model (bge-base).
pub fn embed_query_with_model(config: &Config, query: &str, code: bool) -> Option<Vec<f32>> {
    use cogz::embed::{EmbeddingModel, ModelType, OnnxEmbeddingModel};

    let model_type = if code {
        ModelType::Code
    } else {
        ModelType::Knowledge
    };
    let model_id = if code {
        &config.embedding.code_model
    } else {
        &config.embedding.knowledge_model
    };

    let models_dir = models_dir();
    let model = OnnxEmbeddingModel::with_resource_config(
        model_type,
        &models_dir,
        config.embedding.dimension,
        model_id,
        config.embedding.model_idle_ttl,
        config.embedding.model_min_free_mb,
    );

    if !model.model_files_exist() {
        return None;
    }

    match model.embed_query(&[query]) {
        Ok(embeddings) => embeddings.into_iter().next(),
        Err(e) => {
            tracing::warn!("query embedding failed: {}", e);
            None
        }
    }
}
