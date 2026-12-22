//! `cogz reindex` — incremental re-sync of entity files and source
//! code, with embedding refresh and post-index maintenance.

use std::path::Path;

use crate::cli;
use crate::commands::{embed_targets, load_config, models, sync_cochange_report};

pub fn run_reindex(repo: &Path) -> anyhow::Result<()> {
    let (config, db_path) = load_config(repo)?;
    let _fg_guard =
        cogz::bg_lock::try_acquire_foreground(&repo.join(".cogz")).ok_or_else(|| {
            anyhow::anyhow!(
                "another foreground {} is active on this repo — concurrent indexing races \
             entity writes; wait for it to finish",
                "index"
            )
        })?;
    let cogz_dir = repo.join(".cogz");

    if !db_path.exists() {
        anyhow::bail!(
            "Database not found at {}. Run `cogz index` first.",
            db_path.display()
        );
    }

    let storage = cogz::storage::Storage::open(&db_path, config.embedding.dimension)?;

    println!("Reindexing (incremental) {}...", cogz_dir.display());
    let result = cogz::files::sync_incremental(&storage, &cogz_dir);

    println!(
        "  Created: {}\n  Updated: {}\n  Stale: {}\n  Skipped: {}",
        result.created, result.updated, result.marked_stale, result.skipped
    );

    if !result.errors.is_empty() {
        println!("\n  Errors ({}):", result.errors.len());
        for err in &result.errors {
            println!("    {}: {}", err.file_path.display(), err.error);
        }
    }

    let file_targets = embed_targets(
        &storage,
        &result.synced_entity_ids,
        cogz::storage::embeddings::EmbeddingSpace::Knowledge,
    );
    if !file_targets.is_empty() {
        let embedded = cli::embed_synced(&storage, &config, &file_targets, &cogz_dir, false);
        if embedded > 0 {
            println!("  Embedded: {}", embedded);
        }
    }

    println!("\nReindexing source code...");
    let code_result = cogz::index::reindex_code(&storage, repo, &config);

    if code_result.incremental {
        println!("  (incremental — git diff)");
    } else {
        println!("  (full scan — no git baseline)");
    }
    println!(
        "  Code entities: {} created, {} updated, {} stale, {} skipped, {} hash-migrated",
        code_result.created,
        code_result.updated,
        code_result.marked_stale,
        code_result.skipped,
        code_result.hash_migrated
    );
    if code_result.had_write_failures {
        println!(
            "  WARNING: some writes failed — the baseline was NOT advanced, \
             so the next reindex retries these files"
        );
    }

    let code_targets = embed_targets(
        &storage,
        &code_result.synced_entity_ids,
        cogz::storage::embeddings::EmbeddingSpace::Code,
    );
    if !code_targets.is_empty() {
        let embedded = cli::embed_synced(&storage, &config, &code_targets, &cogz_dir, false);
        if embedded > 0 {
            println!("  Code embedded: {}", embedded);
        }
    }

    sync_cochange_report(&storage, repo)?;

    let post = cogz::index::drift::post_index_pass(&storage, &cogz_dir);
    if post.stale_flagged > 0 || post.healed > 0 || post.drifted_entities > 0 || post.reanchored > 0
    {
        println!(
            "  Stale knowledge flagged: {} | drifted: {} | healed: {} | provenance stamped: {} | re-anchored: {}",
            post.stale_flagged,
            post.drifted_entities,
            post.healed,
            post.verified_backfilled,
            post.reanchored
        );
    }

    Ok(())
}

pub fn run_index(repo: &Path, no_download: bool) -> anyhow::Result<()> {
    let (config, db_path) = load_config(repo)?;
    let _fg_guard =
        cogz::bg_lock::try_acquire_foreground(&repo.join(".cogz")).ok_or_else(|| {
            anyhow::anyhow!(
                "another foreground {} is active on this repo — concurrent indexing races \
             entity writes; wait for it to finish",
                "index"
            )
        })?;
    // --no-download must also cover the ORT binary fetch inside model
    // loading — not just the HuggingFace model downloads below.
    cogz::embed::set_ort_download_allowed(config.embedding.auto_download && !no_download);
    // HEAD at pass start: the full index scans and parses a moving
    // worktree but can only certify the HEAD that held still for the
    // whole pass — see advance_if_head_unchanged.
    let pass_start_head = cogz::index::detection::head_sha(repo);
    let cogz_dir = repo.join(".cogz");
    let storage = cogz::storage::Storage::open(&db_path, config.embedding.dimension)?;
    let rewritten = cogz::storage::search_terms::apply_split_identifiers(
        &storage.conn(),
        config.index.split_identifiers,
    )?;
    if rewritten > 0 {
        println!("Rewrote identifier search terms for {rewritten} entities");
    }
    match cogz::init::upgrade_gitignore(&cogz_dir) {
        Ok(true) => println!("Added new ignore patterns to .cogz/.gitignore"),
        Ok(false) => {}
        Err(e) => eprintln!("warning: could not update .cogz/.gitignore: {e}"),
    }

    if config.embedding.auto_download && !no_download {
        models::auto_download_models(&config);
    }

    println!("Indexing {}...", cogz_dir.display());
    let result = cogz::files::sync_all(&storage, &cogz_dir);

    println!(
        "  Created: {}\n  Updated: {}\n  Stale: {}\n  Skipped: {}",
        result.created, result.updated, result.marked_stale, result.skipped
    );

    if !result.errors.is_empty() {
        println!("\n  Errors ({}):", result.errors.len());
        for err in &result.errors {
            println!("    {}: {}", err.file_path.display(), err.error);
        }
    }

    let file_targets = embed_targets(
        &storage,
        &result.synced_entity_ids,
        cogz::storage::embeddings::EmbeddingSpace::Knowledge,
    );
    if !file_targets.is_empty() {
        let embedded = cli::embed_synced(&storage, &config, &file_targets, &cogz_dir, false);
        if embedded > 0 {
            println!("  Embedded: {}", embedded);
        }
    }

    println!("\nIndexing source code...");
    let code_result = cogz::index::index_code(&storage, repo, &config);
    println!(
        "  Code entities: {} created, {} updated, {} stale, {} skipped, {} hash-migrated",
        code_result.created,
        code_result.updated,
        code_result.marked_stale,
        code_result.skipped,
        code_result.hash_migrated
    );
    if code_result.had_write_failures {
        println!(
            "  WARNING: some writes failed — the baseline was NOT advanced, \
             so the next reindex retries these files"
        );
    }

    let code_targets = embed_targets(
        &storage,
        &code_result.synced_entity_ids,
        cogz::storage::embeddings::EmbeddingSpace::Code,
    );
    if !code_targets.is_empty() {
        let embedded = cli::embed_synced(&storage, &config, &code_targets, &cogz_dir, false);
        if embedded > 0 {
            println!("  Code embedded: {}", embedded);
        }
    }

    sync_cochange_report(&storage, repo)?;

    let post = cogz::index::drift::post_index_pass(&storage, &cogz_dir);
    if post.stale_flagged > 0
        || post.healed > 0
        || post.drifted_entities > 0
        || post.verified_backfilled > 0
        || post.reanchored > 0
    {
        println!(
            "  Stale knowledge flagged: {} | drifted: {} | healed: {} | provenance stamped: {} | re-anchored: {}",
            post.stale_flagged,
            post.drifted_entities,
            post.healed,
            post.verified_backfilled,
            post.reanchored
        );
    }

    if result.created + result.updated + code_result.created + code_result.updated == 0 {
        println!("  Already up to date — no file or source changes since last index.");
    }

    // Scope the guard: update_baseline re-acquires the connection.
    let total = {
        let conn = storage.conn();
        cogz::storage::crud::count_all(&conn)?
    };
    println!("\n  Total entities: {}", total);

    // Only advance the baseline if every file was read AND every
    // write landed. On any failure, preserve the previous baseline
    // so the next reindex retries — advancing past a failure
    // permanently skips the files whose writes never landed.
    if cogz::index::baseline::should_update_baseline(code_result.had_failures())
        && let Some(expected) = pass_start_head.as_deref()
    {
        cogz::index::baseline::advance_if_head_unchanged(&storage, repo, expected);
    }

    // A successful manual index is the breaker's reset path: the
    // migration it ran is the same one the background worker was
    // failing, so background spawning resumes.
    cogz::hooks::reindex::clear_worker_failures(repo);

    Ok(())
}
