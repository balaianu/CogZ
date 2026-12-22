//! Code indexing — tree-sitter parsing, gitignore-aware scanning,
//! and code entity synchronization.
//!
//! Phase 8: extract functions, classes, files, and modules from
//! source code into the entity graph with structural edges.

pub mod auto_link;
pub mod baseline;
pub mod cochange;
pub mod code_graph;
pub mod content_state;
pub mod detection;
pub mod drift;
pub mod git_diff;
pub mod gitignore;
pub mod parse;
pub(crate) mod post_index;
pub mod reanchor;
pub(crate) mod refstate;
pub mod reindex;
pub mod reindex_single;
pub mod stale_flagging;
pub mod sync;
pub mod tree_sitter;
pub(crate) mod verify;

#[cfg(test)]
pub(crate) mod drift_test_support;

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::storage;
use crate::storage::crud::EntityType;

/// Normalize a path to use forward slashes regardless of platform.
/// Git stores paths with forward slashes internally; we do the same
/// so that code entity UUIDs are consistent across Linux, macOS, and
/// Windows. Without this, `src\main.rs` on Windows would produce a
/// different UUID than `src/main.rs` on Linux, breaking cross-platform
/// team collaboration.
pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/")
}

/// Convert a Path to a normalized string with forward slashes.
pub fn path_to_string(path: &Path) -> String {
    normalize_path(&path.to_string_lossy())
}

pub use gitignore::is_test_file;
pub use reindex::ReindexResult;
pub use reindex_single::reindex_single_file;
pub use sync::{CodeSyncResult, mark_stale_for_deleted_files};

/// Index code entities from the repository.
///
/// Scans source files (respecting `.gitignore` + `[index].allow`),
/// parses them with tree-sitter, syncs code entities to the DB,
/// and extracts structural edges (calls, imports, extends).
///
/// Returns the sync result with counts for the CLI output.
pub fn index_code(storage: &storage::Storage, repo_root: &Path, config: &Config) -> CodeSyncResult {
    // Phase 1: scan for source files (no lock held).
    let source_paths = gitignore::scan_source_files(&gitignore::ScanConfig {
        root: repo_root,
        allow: &config.index.allow,
        deny: &config.index.deny,
    });

    // Phase 2: read and parse all source files in a single pass.
    // extract_all produces both entities and raw edges from one AST
    // walk, eliminating the need for a second parse during edge sync.
    let parsed = parse::parse_source_files(repo_root, &source_paths, config.index.max_file_bytes);

    // Phase 3: sync code entities to DB (lock held). Pass failed_paths
    // so that stale marking excludes files that failed to read — their
    // entities should not be marked stale just because of an I/O error.
    let mut result =
        sync::sync_code_entities(storage, &parsed.entities_by_file, &parsed.failed_paths);
    result.failed_files = parsed.failed_paths.len();

    // Phase 4: sync structural edges (lock held).
    // Skip the edge rebuild when any source file failed to read —
    // sync_code_edges deletes all existing edges before rebuilding,
    // which would remove outgoing edges from preserved entities.
    // Aborting the full rebuild keeps the previous edge set intact
    // until the next successful full index.
    if parsed.failed_paths.is_empty() {
        if !code_graph::sync_code_edges(
            storage,
            &parsed.entities_by_file,
            &parsed.raw_edges_by_file,
        ) {
            result.had_write_failures = true;
        }
    } else {
        tracing::warn!(
            "skipping structural edge rebuild due to {} failed source read(s)",
            parsed.failed_paths.len()
        );
    }

    // Rebuild the indexed-content state wholesale: a full scan is
    // the one place the entire indexed set is known. Skipped on
    // write failure — the rows are claims about what the index
    // reflects, and a failed scan reflects nothing new.
    if !result.had_write_failures {
        let conn = storage.conn();
        let indexed: Vec<PathBuf> = parsed
            .entities_by_file
            .iter()
            .map(|(p, _)| PathBuf::from(p))
            .collect();
        content_state::rebuild_indexed(&conn, repo_root, &indexed);
    }

    // Phase 5: auto-link knowledge entities to code entities.
    match auto_link::sync_auto_links(storage) {
        Some(link_count) if link_count > 0 => {
            tracing::info!("auto-linked {} knowledge→code edges", link_count);
        }
        None => result.had_write_failures = true,
        _ => {}
    }

    result
}

/// Count code entities by type for status reporting.
pub fn count_code_entities(conn: &rusqlite::Connection) -> (usize, usize, usize, usize) {
    let count = |entity_type: &str| -> usize {
        conn.query_row(
            "SELECT COUNT(*) FROM entities WHERE type = ?1 AND status = 'active'",
            rusqlite::params![entity_type],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0) as usize
    };

    (
        count(EntityType::Function.as_str()),
        count(EntityType::Class.as_str()),
        count(EntityType::File.as_str()),
        count(EntityType::Module.as_str()),
    )
}

/// Incremental code reindex — only re-parses files that changed since
/// the last index (detected via git diff). Falls back to a full
/// `index_code` if git is unavailable or no baseline commit is stored.
///
/// After syncing changed entities, records the current HEAD SHA as
/// the new baseline for the next reindex.
pub fn reindex_code(
    storage: &storage::Storage,
    repo_root: &Path,
    config: &Config,
) -> ReindexResult {
    let baseline = baseline::read_baseline(storage);

    // HEAD at pass start: the baseline may only advance to a HEAD that
    // did not move while the pass ran — see advance_if_head_unchanged.
    let pass_start_head = detection::head_sha(repo_root);

    let changed = detection::detect_changed_files(repo_root, baseline.as_deref());

    // Content-aware drift detection: git diff compares against the
    // baseline commit, but the baseline says what was committed, not
    // what was indexed. A file edited, hook-reindexed, then reverted
    // produces an empty diff while the index carries intermediate
    // content. Comparing disk content against the recorded
    // indexed-content state catches what git cannot see.
    let drifted: Vec<detection::ChangedFile> = match &changed {
        Some(_) => {
            let source_paths = gitignore::scan_source_files(&gitignore::ScanConfig {
                root: repo_root,
                allow: &config.index.allow,
                deny: &config.index.deny,
            });
            let conn = storage.conn();
            content_state::detect_drift(&conn, repo_root, &source_paths)
                .into_iter()
                .map(|path| detection::ChangedFile {
                    path,
                    change: detection::ChangeType::Modified,
                })
                .collect()
        }
        None => Vec::new(),
    };

    match changed {
        Some(files) if !files.is_empty() => {
            // Git reports every changed tracked file, but scan policy
            // is the single source of truth for what may be indexed:
            // a `[index].deny` addition, a gitignore rule matching a
            // tracked file, or a hidden-path rename must not re-enter
            // the index through the incremental path. Deleted files are
            // exempt — they are only stale-marked, never read.
            let mut files: Vec<_> = files
                .into_iter()
                .filter(|f| {
                    f.change == detection::ChangeType::Deleted
                        || crate::index::gitignore::is_indexable(
                            repo_root,
                            &f.path,
                            &config.index.allow,
                            &config.index.deny,
                        )
                })
                .collect();
            {
                let present: std::collections::HashSet<_> =
                    files.iter().map(|f| f.path.clone()).collect();
                files.extend(
                    drifted
                        .iter()
                        .filter(|f| !present.contains(&f.path))
                        .cloned(),
                );
            }
            if files.is_empty() {
                if let Some(expected) = pass_start_head.as_deref() {
                    baseline::advance_if_head_unchanged(storage, repo_root, expected);
                }
                return ReindexResult {
                    incremental: true,
                    ..Default::default()
                };
            }
            let result =
                reindex::reindex_files(storage, repo_root, &files, config.index.max_file_bytes);
            // Advance the baseline only if all changed files were
            // successfully read. On partial failure, preserve the
            // previous baseline so the next reindex retries them.
            if baseline::should_update_baseline(result.had_failures())
                && let Some(expected) = pass_start_head.as_deref()
            {
                baseline::advance_if_head_unchanged(storage, repo_root, expected);
            }
            result
        }
        Some(_files) => {
            // Git sees no changes — but content drift is invisible to
            // git. Drifted files are processed exactly like a diff hit.
            if !drifted.is_empty() {
                let result = reindex::reindex_files(
                    storage,
                    repo_root,
                    &drifted,
                    config.index.max_file_bytes,
                );
                if baseline::should_update_baseline(result.had_failures())
                    && let Some(expected) = pass_start_head.as_deref()
                {
                    baseline::advance_if_head_unchanged(storage, repo_root, expected);
                }
                return result;
            }
            // No changes — advance the baseline commit if HEAD held still.
            if let Some(expected) = pass_start_head.as_deref() {
                baseline::advance_if_head_unchanged(storage, repo_root, expected);
            }
            ReindexResult {
                incremental: true,
                ..Default::default()
            }
        }
        None => {
            // No git or no baseline — full scan.
            let result = index_code(storage, repo_root, config);
            // The full scan marks deleted code entities as stale via
            // mark_stale_code_entities, but CodeSyncResult doesn't
            // return their IDs. Query them so flag_stale_knowledge can
            // be notified — otherwise knowledge referencing deleted
            // code silently remains active in the no-git path.
            let deleted_code_ids = if result.marked_stale > 0 {
                query_stale_code_ids(storage)
            } else {
                Vec::new()
            };
            ReindexResult {
                incremental: false,
                created: result.created,
                updated: result.updated,
                marked_stale: result.marked_stale,
                skipped: result.skipped,
                hash_migrated: result.hash_migrated,
                synced_entity_ids: result.synced_entity_ids.clone(),
                changed_code_ids: result.synced_entity_ids,
                deleted_code_ids,
                had_read_failures: result.failed_files > 0,
                had_write_failures: result.had_write_failures,
            }
        }
    }
}

/// Query all stale code entity IDs (function, class, file, module).
/// Used by the full-scan reindex fallback to populate
/// `deleted_code_ids` so `flag_stale_knowledge` can be notified about
/// code entities that were marked stale because their source files no
/// longer exist on disk.
fn query_stale_code_ids(storage: &storage::Storage) -> Vec<String> {
    let conn = storage.conn();
    let code_types = ["function", "class", "file", "module"];
    let placeholders = (0..code_types.len())
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT id FROM entities \
         WHERE type IN ({placeholders}) AND status = 'stale'"
    );
    let params: Vec<&dyn rusqlite::ToSql> = code_types
        .iter()
        .map(|t| t as &dyn rusqlite::ToSql)
        .collect();
    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("failed to query stale code IDs: {}", e);
            return Vec::new();
        }
    };
    let rows = match stmt.query_map(params.as_slice(), |r| r.get::<_, String>(0)) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!("failed to query stale code IDs: {}", e);
            return Vec::new();
        }
    };
    rows.flatten().collect()
}
