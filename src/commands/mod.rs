//! CLI command handlers — status, index, reindex, reset, consolidate.
//!
//! These functions are the dispatch targets for the CLI subcommands
//! defined in `main.rs`. They handle config loading, storage setup,
//! and user-facing output via `println!`.

pub mod doctor;
pub mod embed_bg;
pub mod models;
pub mod reindex;
pub mod reindex_bg;
mod reject;
mod reset;
mod verify;

use std::path::Path;

use cogz::config::Config;

use crate::cli;

pub use reindex::{run_index, run_reindex};
pub use reject::run_reject;
pub use reset::run_reset;
pub(crate) use verify::run_batch_verify;
pub use verify::run_verify;

pub use doctor::run_doctor;
pub use models::{run_models_clean, run_models_download, run_models_list};

/// Mine git history for the co-change channel — derived state,
/// rebuilt wholesale each index. Silent zero on non-git repos.
pub(crate) fn sync_cochange_report(
    storage: &cogz::storage::Storage,
    repo: &Path,
) -> anyhow::Result<()> {
    let rows = cogz::index::cochange::sync_cochange(storage, repo)?;
    if rows > 0 {
        println!("  Co-change index: {rows} rows");
    }
    Ok(())
}

pub(crate) fn load_config(repo: &Path) -> anyhow::Result<(Config, std::path::PathBuf)> {
    let cogz_dir = repo.join(".cogz");
    let config_path = cogz_dir.join("config.toml");

    if !config_path.exists() {
        anyhow::bail!(
            "No .cogz/ directory found in {}. Run `cogz init` first.",
            repo.display()
        );
    }

    let config = cogz::config::load(&config_path)?;
    // The config also governs the ORT binary download inside model
    // loading — `auto_download` must not leak past it.
    cogz::embed::set_ort_download_allowed(config.embedding.auto_download);
    cogz::embed::set_fts_only(config.embedding.force_fts_only);
    cogz::embed::set_code_embeddings(config.embedding.code_embeddings);
    let db_path = cogz::config::resolve_db_path(repo, &config.storage.db_path)?;
    Ok((config, db_path))
}

/// Load config, resolve the DB path, and open storage in one call —
/// the shared preamble for commands that need a live index. Fails
/// fast when `.cogz/` or the DB is missing.
pub(crate) fn open_repo_for_cli(repo: &Path) -> anyhow::Result<(Config, cogz::storage::Storage)> {
    let (config, db_path) = load_config(repo)?;
    if !db_path.exists() {
        anyhow::bail!(
            "Database not found at {}. Run `cogz index` first.",
            db_path.display()
        );
    }
    let storage = cogz::storage::Storage::open(&db_path, config.embedding.dimension)?;
    Ok((config, storage))
}

pub fn run_status(repo: &Path) -> anyhow::Result<()> {
    let (config, db_path) = load_config(repo)?;

    if !db_path.exists() {
        println!("CogZ status for project: {}\n", config.project.name);
        println!(
            "  DB not found at {}. Run `cogz index` to build it.",
            db_path.display()
        );
        return Ok(());
    }

    let storage = cogz::storage::Storage::open(&db_path, config.embedding.dimension)?;

    println!("CogZ status for project: {}\n", config.project.name);
    println!("  DB: {}", db_path.display());
    println!("  DB size: {} bytes", storage.db_size_bytes());

    let conn = storage.conn();
    let schema_version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    println!("  Schema version: {}", schema_version);

    let counts = cogz::storage::query::entity_counts_by_type(&conn)?;
    println!("\n  Entities by type:");
    if counts.is_empty() {
        println!("    (none)");
    } else {
        for (etype, count) in &counts {
            println!("    {:12} {}", etype, count);
        }
    }

    let total = cogz::storage::crud::count_all(&conn)?;
    println!("\n  Total entities: {}", total);

    let stale = cogz::storage::query::count_stale(&conn)?;
    println!("  Stale entities: {}", stale);

    let drifted: i64 = conn
        .query_row(
            "SELECT COUNT(DISTINCT entity_id) FROM entity_drift",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if drifted > 0 {
        println!("  Drifted entities: {} (verify or update)", drifted);
    }

    let edges = cogz::storage::edges::count_edges(&conn)?;
    println!("  Edges: {}", edges);

    let events = cogz::storage::events::count_events(&conn)?;
    println!("  Events: {}", events);

    let models_dir = cli::models_dir();
    let code_model = cogz::embed::OnnxEmbeddingModel::with_model_id(
        cogz::embed::ModelType::Code,
        &models_dir,
        config.embedding.dimension,
        &config.embedding.code_model,
    );
    let knowledge_model = cogz::embed::OnnxEmbeddingModel::with_model_id(
        cogz::embed::ModelType::Knowledge,
        &models_dir,
        config.embedding.dimension,
        &config.embedding.knowledge_model,
    );
    println!("\n  Models:");
    println!(
        "    Code ({}): {}",
        config.embedding.code_model,
        if code_model.model_files_exist() {
            "available"
        } else {
            "not found"
        }
    );
    println!(
        "    Knowledge ({}): {}",
        config.embedding.knowledge_model,
        if knowledge_model.model_files_exist() {
            "available"
        } else {
            "not found"
        }
    );
    let nli_model = cogz::embed::OnnxNliModel::new(&models_dir, &config.embedding.nli_model);
    println!(
        "    NLI ({}): {}",
        config.embedding.nli_model,
        if nli_model.model_files_exist() {
            "available"
        } else {
            "not found"
        }
    );
    let embedding_count = cogz::storage::embeddings::count_embeddings(&conn)?;
    println!("  Embeddings stored: {}", embedding_count);

    Ok(())
}

/// Union freshly-synced entity ids with entities that have no
/// embedding row — the embed pass heals coverage gaps, not just
/// freshly-changed entities (model down at index time, dropped
/// migration rows, interrupted background embed).
pub(crate) fn embed_targets(
    storage: &cogz::storage::Storage,
    synced: &[String],
    space: cogz::storage::embeddings::EmbeddingSpace,
) -> Vec<String> {
    let mut ids: std::collections::BTreeSet<String> = synced.iter().cloned().collect();
    {
        let conn = storage.conn();
        match cogz::storage::embeddings::ids_missing_embeddings(&conn, space) {
            Ok(missing) => ids.extend(missing),
            Err(e) => tracing::warn!("missing-embedding scan failed: {e}"),
        }
    }
    ids.into_iter().collect()
}

pub fn run_consolidate(repo: &Path, dry_run: bool) -> anyhow::Result<()> {
    let (config, db_path) = load_config(repo)?;
    let cogz_dir = repo.join(".cogz");

    if !db_path.exists() {
        anyhow::bail!(
            "Database not found at {}. Run `cogz index` first.",
            db_path.display()
        );
    }

    let storage = cogz::storage::Storage::open(&db_path, config.embedding.dimension)?;

    // Load the NLI model for merge confirmation. The model is
    // lazy-loaded — always pass it so NLI can load on demand.
    // If the model can't load, confirm_duplicate_nli returns false
    // and candidates are skipped (conservative — no merge without
    // confirmation).
    let nli_model = {
        let models_dir = crate::cli_embed::models_dir();
        cogz::embed::OnnxNliModel::with_resource_config(
            &models_dir,
            &config.embedding.nli_model,
            config.embedding.model_idle_ttl,
            config.embedding.model_min_free_mb,
        )
    };
    let nli_ref: Option<&dyn cogz::embed::NliModel> = Some(&nli_model);

    println!(
        "Consolidating{}...",
        if dry_run { " (dry run)" } else { "" }
    );

    let promoted = cogz::consolidate::promote::run_promotion(
        &storage,
        &cogz_dir,
        &config.consolidation,
        dry_run,
    )?;
    println!("\n  Promoted: {}", promoted.len());
    for p in &promoted {
        if dry_run {
            println!(
                "    [dry-run] observation {} → would create rule ({})",
                p.observation_id, p.reason
            );
        } else {
            println!(
                "    observation {} → rule {} ({})",
                p.observation_id, p.new_rule_id, p.reason
            );
        }
    }

    let merged = cogz::consolidate::merge::run_merge(
        &storage,
        &cogz_dir,
        &config.consolidation,
        nli_ref,
        dry_run,
    )?;
    println!("\n  Merged: {}", merged.len());
    for m in &merged {
        println!(
            "    {} superseded by {} ({}){}",
            m.superseded_id,
            m.survivor_id,
            m.reason,
            if dry_run { " [dry-run]" } else { "" }
        );
    }

    if dry_run {
        println!("\n  (dry run — no changes made)");
    }

    Ok(())
}

pub use embed_bg::run_embed_bg;
pub use reindex_bg::run_reindex_bg;
