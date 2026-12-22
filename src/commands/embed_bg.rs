//! Background code embedding — spawned by `cogz index` to embed code
//! entities after the foreground indexing completes.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use crate::cli;

/// How long a handed-off worker waits for its parent to release
/// `.bg.lock`. The parent spawns it as its last step.
const HANDOFF_WAIT: Duration = Duration::from_secs(120);

/// Parameters for a `cogz embed-bg` invocation — mirrors the CLI
/// flags of the same names.
pub struct EmbedBgArgs {
    pub db_path: PathBuf,
    pub ids_file: PathBuf,
    pub cogz_dir: PathBuf,
    pub code_model: String,
    pub dimension: usize,
    pub idle_ttl: u64,
    pub min_free_mb: u64,
    /// Spawned by a parent that holds `.bg.lock` and is about to exit:
    /// wait for the lock instead of giving up on contention.
    pub lock_held: bool,
}

/// Embed code entities in the background after indexing.
///
/// Reads entity IDs from `ids_file`, opens the DB at `db_path`, loads
/// the code model, and embeds each entity in batches. The ID file is
/// removed on completion (including early returns when there's nothing
/// to embed or the model is unavailable).
///
/// On startup, sweeps the temp directory for stale `cogz-embed-bg-*.txt`
/// files older than 1 hour — these accumulate when background embed
/// processes crash before cleaning up their ID files.
pub fn run_embed_bg(args: &EmbedBgArgs) -> anyhow::Result<()> {
    use cogz::embed::{EmbeddingCache, ModelType, OnnxEmbeddingModel};
    use cogz::storage::crud::get_entities_batch;

    let ids_file = &args.ids_file;

    // One background worker per repo — a second spawn exits instead
    // of redoing the same embedding work. A worker handed off from
    // reindex-bg (`lock_held`) waits for that parent to exit and
    // release the lock, then holds it for its own run.
    let acquired = if args.lock_held {
        cogz::bg_lock::acquire_within(&args.cogz_dir, HANDOFF_WAIT)
    } else {
        cogz::bg_lock::try_acquire(&args.cogz_dir)
    };
    let Some(_bg_lock) = acquired else {
        tracing::debug!("embed-bg: another background worker holds .bg.lock, exiting");
        let _ = std::fs::remove_file(ids_file);
        return Ok(());
    };

    // Clean up stale ID files from crashed background embed processes.
    cleanup_stale_id_files();

    // Read entity IDs from the file.
    let ids_content = std::fs::read_to_string(ids_file)?;
    let entity_ids: Vec<String> = ids_content
        .lines()
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect();

    if entity_ids.is_empty() {
        let _ = std::fs::remove_file(ids_file);
        return Ok(());
    }

    // Open the DB. The dimension parameter must match the vec0 table
    // created during the initial index. It's passed from the parent.
    let storage = cogz::storage::Storage::open(&args.db_path, args.dimension)?;

    // Fetch entity data under the lock, then drop it.
    let entities: Vec<_> = {
        let conn = storage.conn();
        get_entities_batch(&conn, &entity_ids)?
    };

    if entities.is_empty() {
        let _ = std::fs::remove_file(ids_file);
        return Ok(());
    }

    // Load the code model.
    let models_dir = cli::models_dir();
    let model = OnnxEmbeddingModel::with_resource_config(
        ModelType::Code,
        &models_dir,
        args.dimension,
        &args.code_model,
        args.idle_ttl,
        args.min_free_mb,
    );

    if !model.model_files_exist() {
        tracing::warn!("background embed: code model not available");
        let _ = std::fs::remove_file(ids_file);
        return Ok(());
    }

    // Embed in chunks, storing after each chunk to show progress.
    let cache = EmbeddingCache::new();
    let chunk_size = 32;
    let mut total_embedded = 0;

    for chunk in entities.chunks(chunk_size) {
        let embeddings = cogz::files::embed_sync::embed_entities(&model, &cache, chunk);
        if !embeddings.is_empty() {
            let mut conn = storage.conn();
            total_embedded +=
                cogz::files::embed_sync::store_embeddings(&mut conn, &embeddings, model.model_id());
        }
    }

    tracing::info!("background embed: {} entities embedded", total_embedded);

    // Clean up the ID file.
    let _ = std::fs::remove_file(ids_file);

    Ok(())
}

/// Remove stale `cogz-embed-bg-*.txt` files from the per-user state
/// directory. These accumulate when background embed processes crash
/// before cleaning up their ID files. Files older than 1 hour are
/// removed — this preserves ID files from processes that are still
/// running.
fn cleanup_stale_id_files() {
    let one_hour_ago = SystemTime::now() - Duration::from_secs(3600);
    let state_dir = cogz::paths::state_dir();

    let Ok(entries) = std::fs::read_dir(&state_dir) else {
        return;
    };

    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("cogz-embed-bg-") || !name.ends_with(".txt") {
            continue;
        }
        if let Ok(metadata) = std::fs::metadata(&path)
            && let Ok(modified) = metadata.modified()
            && modified < one_hour_ago
            && std::fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }

    if removed > 0 {
        tracing::debug!("cleaned {} stale background embed ID file(s)", removed);
    }
}
