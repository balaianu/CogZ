//! `cogz doctor` subcommand handler — health check and pruning.

use std::path::Path;

use cogz::config::Config;

use super::load_config;

/// `cogz doctor` — health check, optional observation pruning, and
/// optional batch claim verification (`--verify <mode>`).
pub fn run_doctor(
    repo: &Path,
    prune_observations: bool,
    purge_telemetry: bool,
    confirm: bool,
    verify: Option<String>,
) -> anyhow::Result<()> {
    let (config, db_path) = load_config(repo)?;
    let cogz_dir = repo.join(".cogz");

    if prune_observations || purge_telemetry {
        if prune_observations {
            run_prune_report(&db_path, &config, &cogz_dir, confirm)?;
        }
        if purge_telemetry {
            run_purge_telemetry_report(&db_path, &config, confirm)?;
        }
        return Ok(());
    }

    if !db_path.exists() {
        anyhow::bail!(
            "Database not found at {}. Run `cogz index` first.",
            db_path.display()
        );
    }

    let storage = cogz::storage::Storage::open(&db_path, config.embedding.dimension)?;
    let report = cogz::doctor::run_doctor(&storage, &config, &cogz_dir, repo);

    println!("CogZ doctor — health check\n");
    println!(
        "  DB integrity: {}",
        if report.db_healthy { "ok" } else { "FAILED" }
    );
    println!("  Schema version: {}", report.schema_version);
    println!("  Entities: {}", report.entity_count);
    println!("  Edges: {}", report.edge_count);
    println!(
        "  Models: {}",
        if report.models_available {
            "available"
        } else {
            "not downloaded (FTS-only mode)"
        }
    );
    for (field, id) in config.unregistered_models() {
        println!(
            "  Custom model: {field} = {id} (not in the built-in registry; review its source)"
        );
    }

    if let Some(usage) = &report.usage {
        let pack_total = usage.pack_hits + usage.pack_misses;
        let pct = (usage.pack_hits * 100).checked_div(pack_total).unwrap_or(0);
        println!(
            "  Memory hit rate: {}% ({} hits / {} pack entities)",
            pct, usage.pack_hits, pack_total
        );
        let search_total = usage.search_hits + usage.search_misses;
        let spct = (usage.search_hits * 100)
            .checked_div(search_total)
            .unwrap_or(0);
        println!(
            "  Search hit rate: {}% ({} hits / {} search entities)",
            spct, usage.search_hits, search_total
        );
        println!(
            "  Dead weight: {} entities never retrieved in last 10 sessions",
            usage.dead_weight.len()
        );
        println!(
            "  Write quality: {} file entities never retrieved",
            usage.never_retrieved_files.len()
        );
        for (tier, hits, misses) in &usage.tier_rates {
            let total = hits + misses;
            if total == 0 {
                continue;
            }
            println!(
                "  Tier {tier}: {}% hit rate ({hits}/{total})",
                hits * 100 / total
            );
        }
        for (etype, hits, misses) in &usage.type_rates {
            let total = hits + misses;
            if total == 0 {
                continue;
            }
            println!(
                "  Type {etype}: {}% hit rate ({hits}/{total})",
                hits * 100 / total
            );
        }
    }

    if report.issues.is_empty() {
        println!("\n  No issues found.");
    } else {
        println!("\n  Issues ({}):", report.issues.len());
        for issue in &report.issues {
            let id = issue.entity_id.as_deref().unwrap_or("-");
            println!("    [{}] {} — {}", issue.kind, id, issue.message);
        }
    }

    print_review_queue(&storage);

    if let Some(mode) = verify {
        let selection = cogz::index::drift::VerifySelection::parse(&mode).ok_or_else(|| {
            anyhow::anyhow!("invalid --verify mode '{mode}' — use drifted|stale|unverified|all")
        })?;
        println!("\nBatch verification ({mode}):");
        let opts = cogz::index::drift::VerifyOptions::default();
        super::run_batch_verify(&storage, &cogz_dir, selection, &opts)?;
    }

    Ok(())
}

/// Print the staleness review queue — orphaned-stale knowledge plus
/// drifted entities awaiting verification. These are the entities the
/// automatic passes could not resolve: verify keeps them (`cogz
/// verify`), update rewrites them (`update_knowledge`).
fn print_review_queue(storage: &cogz::storage::Storage) {
    let conn = storage.conn();

    let stale: Vec<(String, String, String)> = conn
        .prepare(
            "SELECT id, COALESCE(title,''), COALESCE(json_extract(properties,'$.stale_reason'),'manual') \
             FROM entities WHERE status = 'stale' \
             AND type IN ('observation','rule','knowledge') ORDER BY updated_at DESC",
        )
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();

    let drifted: Vec<(String, String, i64)> = conn
        .prepare(
            "SELECT d.entity_id, COALESCE(e.title,''), COUNT(*) \
             FROM entity_drift d JOIN entities e ON e.id = d.entity_id \
             GROUP BY d.entity_id ORDER BY COUNT(*) DESC",
        )
        .and_then(|mut s| {
            s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default();

    if stale.is_empty() && drifted.is_empty() {
        return;
    }

    println!("\n  Review queue:");
    for (id, title, reason) in &stale {
        println!("    [stale:{reason}] {id} — {title}");
    }
    for (id, title, n) in &drifted {
        println!("    [drift:{n}] {id} — {title}");
    }
    println!("    → confirm accuracy, then `cogz verify <id>` to re-stamp provenance");
}

fn run_prune_report(
    db_path: &Path,
    config: &Config,
    cogz_dir: &Path,
    confirm: bool,
) -> anyhow::Result<()> {
    if !db_path.exists() {
        anyhow::bail!(
            "Database not found at {}. Run `cogz index` first.",
            db_path.display()
        );
    }

    let storage = cogz::storage::Storage::open(db_path, config.embedding.dimension)?;
    let report = cogz::doctor::run_prune(&storage, config, cogz_dir, confirm)?;

    if !confirm {
        println!("CogZ doctor — prune observations (dry-run)\n");
        if report.candidates.is_empty() {
            println!("  No prunable observations found.");
        } else {
            println!("  Prunable observations ({}):", report.candidates.len());
            for c in &report.candidates {
                println!(
                    "    {} [{}] age={}d — {}",
                    c.entity_id, c.status, c.age_days, c.file_path
                );
            }
            println!("\n  Run with --confirm to prune.");
        }
    } else {
        println!("CogZ doctor — prune observations (confirmed)\n");
        println!("  Pruned: {}", report.pruned);
        println!("  Skipped: {}", report.skipped);
        if report.tombstones_removed > 0 {
            println!("  Old tombstones removed: {}", report.tombstones_removed);
        }
    }

    Ok(())
}

fn run_purge_telemetry_report(
    db_path: &Path,
    config: &Config,
    confirm: bool,
) -> anyhow::Result<()> {
    if !db_path.exists() {
        anyhow::bail!(
            "Database not found at {}. Run `cogz index` first.",
            db_path.display()
        );
    }

    let storage = cogz::storage::Storage::open(db_path, config.embedding.dimension)?;
    let report = cogz::doctor::purge_telemetry(&storage, confirm)?;

    if !confirm {
        println!("CogZ doctor — purge telemetry (dry-run)\n");
        println!("  events: {} rows", report.events);
        println!("  deliveries: {} rows", report.deliveries);
        println!("  entity_usage: {} rows", report.entity_usage);
        println!("\n  Run with --confirm to delete.");
    } else {
        println!("CogZ doctor — purge telemetry (confirmed)\n");
        println!(
            "  Deleted: {} event, {} delivery, {} usage rows",
            report.events, report.deliveries, report.entity_usage
        );
    }

    Ok(())
}
