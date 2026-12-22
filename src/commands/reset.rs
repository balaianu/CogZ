//! `cogz reset`: drop the derived database, optionally purging observations.

use std::path::Path;

use anyhow::Context;

use super::load_config;

pub fn run_reset(repo: &Path, purge: bool, confirm: bool) -> anyhow::Result<()> {
    let (_config, db_path) = load_config(repo)?;
    let cogz_dir = repo.join(".cogz");
    let obs_dir = cogz_dir.join("observations");

    if purge && !confirm {
        let obs_count = walkdir::WalkDir::new(&obs_dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .count();
        println!("Dry run — pass --confirm to apply.\n");
        println!("  would drop database: {}", db_path.display());
        println!(
            "  would purge {obs_count} observation files in {}",
            obs_dir.display()
        );
        println!("  knowledge, rules, config, and .gitignore are preserved.");
        return Ok(());
    }

    // Refuse to run under an active background worker, then take the
    // canonical write lock — deleting the DB under either is the
    // corruption window this guards.
    let _fg_guard = cogz::bg_lock::try_acquire_foreground(&cogz_dir).ok_or_else(|| {
        anyhow::anyhow!(
            "a foreground index is active on this repo — deleting the database now \
             would silently discard all of its work; wait for it to finish"
        )
    })?;
    let _bg_guard = cogz::bg_lock::try_acquire(&cogz_dir).ok_or_else(|| {
        anyhow::anyhow!(
            "a background worker is active on this repo — wait for it to finish or check {}",
            cogz_dir.join(".bg.lock").display()
        )
    })?;
    let _file_guard = cogz::storage::lock_repo_file(&db_path)
        .context("cannot acquire .cogz/.lock — another cogz process holds it")?;

    // A symlinked db leaf is how a hostile clone redirects the WAL
    // checkpoint's writes into a victim database outside the repo —
    // enforce the same leaf guard storage open does before touching it.
    if db_path.exists() {
        cogz::security::ensure_writeable_leaf(&db_path).map_err(|e| {
            anyhow::anyhow!("refusing to reset through symlinked database leaf: {e}")
        })?;
    }

    // Flush the WAL into the main file before unlinking so a concurrent
    // reader's committed rows aren't stranded in a deleted -wal.
    if db_path.exists() {
        let conn = rusqlite::Connection::open(&db_path)
            .with_context(|| format!("cannot open {}", db_path.display()))?;
        conn.pragma_update(None, "busy_timeout", "5000")?;
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        drop(conn);
    }

    for suffix in &["", "-wal", "-shm"] {
        let path = format!("{}{}", db_path.display(), suffix);
        let path = std::path::Path::new(&path);
        if path.exists() {
            std::fs::remove_file(path)?;
        }
    }
    println!("Dropped database: {}", db_path.display());

    if purge {
        if obs_dir.exists() {
            std::fs::remove_dir_all(&obs_dir)?;
            std::fs::create_dir_all(&obs_dir)?;
            println!("Purged observations: {}", obs_dir.display());
        }
        println!("\n  Knowledge, rules, config, and .gitignore preserved.");
    }

    println!("\nRun `cogz index` to rebuild the database from files.");
    println!(
        "Restart any running `cogz mcp-stdio` servers — they hold a handle to the deleted DB file."
    );

    Ok(())
}
