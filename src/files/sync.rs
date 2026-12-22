//! File → database synchronization.
//!
//! Scans `.cogz/knowledge/`, `.cogz/rules/`, `.cogz/observations/`
//! for entity files, computes content hashes, and syncs the database
//! to match. Files are canonical; the DB is derived.
//!
//! Sync rules:
//! - New file → create DB entity, index in FTS
//! - Changed file (content hash differs) → update DB entity
//! - Deleted file → mark DB entity status = 'stale' (preserve edges)
//!
//! Deleted-file stale entities are a transitional DB state. After
//! `cogz reset`, they are gone — no canonical file exists to recreate
//! them. This is intentional: the file was deleted, so the entity
//! should not persist. References to the deleted entity in surviving
//! files' frontmatter are the historical record. Graph expansion
//! skips dangling references gracefully.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use walkdir::WalkDir;

#[path = "sync_ops.rs"]
mod sync_ops;

pub(crate) use sync_ops::{mark_deleted_as_stale, read_and_parse, sync_parsed_file};

use crate::storage;

use super::entities::{EntityFile, fm_value_to_json};

/// Subdirectories of `.cogz/` that contain entity files.
const ENTITY_DIRS: &[&str] = &["knowledge", "rules", "observations"];

/// Internal error type for sync operations.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("frontmatter error: {0}")]
    Frontmatter(#[from] super::FrontmatterError),
    #[error("storage error: {0}")]
    Storage(#[from] storage::StorageError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("suspected {0} in entity content — remove the secret before this file can sync")]
    SecretDetected(crate::security::scan::SecretKind),
    #[error("duplicate entity id {id}: {first} and {second}")]
    DuplicateId {
        id: String,
        first: PathBuf,
        second: PathBuf,
    },
}

/// A file-level sync failure — associates a file path with the error.
#[derive(Debug)]
pub struct SyncFailure {
    pub file_path: PathBuf,
    pub error: SyncError,
}

/// Result of a sync operation.
#[derive(Debug, Default)]
pub struct SyncResult {
    pub created: usize,
    pub updated: usize,
    pub marked_stale: usize,
    pub skipped: usize,
    pub errors: Vec<SyncFailure>,
    /// IDs of entities that were created or updated (for embedding).
    pub synced_entity_ids: Vec<String>,
}

/// Compute SHA-256 hash of file content.
pub fn content_hash(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let hash = hasher.finalize();
    hash.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Frontmatter keys rewritten by bookkeeping rather than by the author:
/// provenance stamps, timestamps, lifecycle status. Drift compares
/// semantic content — a `verify` re-stamp or stale mark on a target must
/// not re-drift every entity that references it.
const VOLATILE_FRONTMATTER_KEYS: &[&str] =
    &["status", "updated_at", "verified_against", "stale_reason"];

/// SHA-256 over the entity's semantic content — id, title, type,
/// created_at, references, non-volatile frontmatter, body — with
/// bookkeeping keys excluded. Deterministic across frontmatter key order.
/// `verified_against` stamps and drift comparison use this, not the raw
/// byte hash, so provenance writes don't cascade drift to referrers.
pub fn semantic_hash(entity_file: &EntityFile) -> String {
    let mut hasher = Sha256::new();
    for part in [
        entity_file.id.as_str(),
        entity_file.title.as_str(),
        entity_file.entity_type.as_str(),
        entity_file.created_at.as_str(),
    ] {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    for r in &entity_file.references {
        hasher.update(r.as_bytes());
        hasher.update([0]);
    }
    let mut entries: Vec<_> = entity_file
        .frontmatter
        .entries
        .iter()
        .filter(|(k, _)| !VOLATILE_FRONTMATTER_KEYS.contains(&k.as_str()))
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (k, v) in entries {
        hasher.update(k.as_bytes());
        hasher.update([0]);
        hasher.update(fm_value_to_json(v).to_string().as_bytes());
        hasher.update([0]);
    }
    hasher.update(entity_file.body.as_bytes());
    let hash = hasher.finalize();
    hash.iter().map(|b| format!("{:02x}", b)).collect()
}

/// Scan a `.cogz/` directory and return all entity file paths found.
pub fn scan_entity_files(cogz_dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();

    for subdir in ENTITY_DIRS {
        let dir = cogz_dir.join(subdir);
        if !dir.is_dir() {
            continue;
        }

        for entry in WalkDir::new(&dir).into_iter().filter_map(|e| e.ok()) {
            if entry.file_type().is_file() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "md") {
                    files.push(path.to_path_buf());
                }
            }
        }
    }

    // Sorted order makes the winner of a duplicate-id collision
    // deterministic — the same file keeps the id across syncs.
    files.sort();
    files
}

/// Full sync: scan all entity files and sync them to the database.
/// Also marks DB entities whose files have been deleted as stale.
/// Files whose stored hash matches are skipped — scanning is always
/// full-coverage, but writes and re-embeds only happen on change.
pub fn sync_all(storage: &storage::Storage, cogz_dir: &Path) -> SyncResult {
    sync_inner(storage, cogz_dir)
}

/// Incremental sync entry point. Same hash-gated semantics as
/// `sync_all` — kept as a distinct name because callers use it to
/// express intent (hook/reindex paths).
pub fn sync_incremental(storage: &storage::Storage, cogz_dir: &Path) -> SyncResult {
    sync_inner(storage, cogz_dir)
}

/// Sync a single entity file to the DB. Used by the file_save hook
/// to avoid scanning the entire `.cogz/` directory when only one file
/// changed. The file path is relative to the repo root (e.g.
/// `.cogz/knowledge/foo.md`).
pub fn sync_single_file(
    storage: &storage::Storage,
    cogz_dir: &Path,
    file_path: &str,
) -> SyncResult {
    // Normalize separators: hooks on Windows pass `.cogz\...` paths,
    // which must match the same prefix check instead of falling
    // through to a bogus `.cogz\.cogz\...` join.
    let normalized = file_path.replace('\\', "/");
    let abs_path = if normalized.starts_with(".cogz/") || normalized.starts_with("./.cogz/") {
        // Relative to repo root — resolve via cogz_dir's parent.
        let repo_root = cogz_dir.parent().unwrap_or(cogz_dir);
        repo_root.join(&normalized)
    } else {
        cogz_dir.join(&normalized)
    };

    if !abs_path.exists() {
        return SyncResult::default();
    }

    // Defense-in-depth: verify the resolved path is inside cogz_dir.
    // Inputs come from hook scripts and the sync layer (controlled
    // sources), but canonicalization prevents path traversal via
    // ../ sequences in file_path.
    if let (Ok(canonical_abs), Ok(canonical_cogz)) =
        (abs_path.canonicalize(), cogz_dir.canonicalize())
        && !canonical_abs.starts_with(&canonical_cogz)
    {
        tracing::warn!(
            "refusing to sync file outside .cogz/: {} (resolved to {})",
            file_path,
            canonical_abs.display()
        );
        return SyncResult::default();
    }

    let mut result = SyncResult::default();

    // Phase 1: read and parse the file (no lock held).
    let (entity_file, hash, relative_path) = match read_and_parse(&abs_path, cogz_dir) {
        Ok(parsed) => parsed,
        Err(error) => {
            result.errors.push(SyncFailure {
                file_path: abs_path,
                error,
            });
            return result;
        }
    };

    // Phase 2: DB operations (lock held, single transaction).
    // Wrapping entity + reference sync in one transaction avoids
    // partially synchronized state if a later write fails, and
    // matches the sync_inner pattern.
    {
        let conn = storage.conn();
        let tx = match conn.unchecked_transaction() {
            Ok(tx) => tx,
            Err(e) => {
                result.errors.push(SyncFailure {
                    file_path: abs_path.clone(),
                    error: SyncError::Storage(e.into()),
                });
                return result;
            }
        };
        match sync_parsed_file(&tx, &entity_file, &hash, &relative_path) {
            Ok(action) => {
                let was_skipped = action == SyncAction::Skipped;
                record_action(&mut result, action, &entity_file.id);
                // Sync reference edges for changed files. Skipped files
                // haven't changed, so their references are already correct.
                if !was_skipped && let Err(e) = super::refs::sync_references(&tx, &entity_file) {
                    result.errors.push(SyncFailure {
                        file_path: abs_path.clone(),
                        error: SyncError::Storage(e),
                    });
                }
            }
            Err(error) => {
                result.errors.push(SyncFailure {
                    file_path: abs_path.clone(),
                    error,
                });
            }
        }
        if let Err(e) = tx.commit() {
            tracing::warn!("failed to commit single-file sync transaction: {e}");
            result.errors.push(SyncFailure {
                file_path: abs_path,
                error: SyncError::Storage(e.into()),
            });
        }
    }

    result
}

/// Shared sync implementation. Every file is scanned and parsed; files
/// whose content hash matches the stored row are skipped, so unchanged
/// files cost a parse but no DB write and no re-embed.
///
/// File reads happen without holding the storage mutex; DB operations
/// acquire it in a second phase. This avoids blocking other callers
/// during filesystem I/O.
fn sync_inner(storage: &storage::Storage, cogz_dir: &Path) -> SyncResult {
    let mut result = SyncResult::default();

    // Phase 1: scan and parse all files (no lock held).
    let disk_files = scan_entity_files(cogz_dir);
    // Track all paths that exist on disk, independently of parse
    // success. A malformed file is NOT a deletion — only a missing
    // file is. Using the disk file set (not the parsed set) for
    // stale marking prevents false lifecycle transitions from I/O
    // or parse errors.
    let disk_paths: std::collections::HashSet<PathBuf> = disk_files.iter().cloned().collect();
    let mut parsed: Vec<(PathBuf, EntityFile, String, String)> = Vec::new();
    for file_path in &disk_files {
        match read_and_parse(file_path, cogz_dir) {
            Ok((ef, hash, rel_path)) => {
                parsed.push((file_path.clone(), ef, hash, rel_path));
            }
            Err(error) => result.errors.push(SyncFailure {
                file_path: file_path.clone(),
                error,
            }),
        }
    }

    // Phase 2: DB operations (lock held, single transaction).
    // Wrapping entity + reference sync in one transaction avoids
    // partially synchronized state if a later write fails, and reduces
    // commit overhead. Canonical files remain on disk for retry.
    let conn = storage.conn();
    let tx = match conn.unchecked_transaction() {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!("failed to begin sync transaction: {e}");
            result.errors.push(SyncFailure {
                file_path: cogz_dir.to_path_buf(),
                error: SyncError::Storage(e.into()),
            });
            return result;
        }
    };

    let mut seen_ids: HashMap<String, PathBuf> = HashMap::new();
    // Successfully parsed files — the reference pass needs skipped
    // files too, since an unchanged entity can reference one created
    // in this sync.
    let mut all_parsed_files: Vec<EntityFile> = Vec::new();
    // Ids whose entity row first appears in this sync — the only
    // targets whose incoming edges could still be FK-dropped.
    let mut created_ids: HashSet<String> = HashSet::new();

    for (file_path, ef, hash, rel_path) in &parsed {
        // Two files claiming one id is undefined ownership — the
        // first synced wins, the second is a reported error rather
        // than a silent overwrite that flip-flops between syncs.
        if let Some(first) = seen_ids.get(&ef.id) {
            result.errors.push(SyncFailure {
                file_path: file_path.clone(),
                error: SyncError::DuplicateId {
                    id: ef.id.clone(),
                    first: first.clone(),
                    second: file_path.clone(),
                },
            });
            continue;
        }
        match sync_parsed_file(&tx, ef, hash, rel_path) {
            Ok(action) => {
                if action == SyncAction::Created {
                    created_ids.insert(ef.id.clone());
                }
                record_action(&mut result, action, &ef.id);
                seen_ids.insert(ef.id.clone(), file_path.clone());
                all_parsed_files.push(ef.clone());
            }
            Err(error) => result.errors.push(SyncFailure {
                file_path: file_path.clone(),
                error,
            }),
        }
    }

    // Second pass: sync reference edges for changed files plus
    // referrers of entities created this sync. A skipped entity's own
    // edges are already correct — the only edges that can newly
    // materialize are forward references whose target row first
    // appeared now (updated entities had a row all along, so their
    // incoming edges never FK-dropped). Older dropped edges — a
    // skipped referrer whose target was created in an *earlier* sync —
    // are repaired by post_index_pass::repair_reference_edges, which
    // runs at the end of every index path.
    let synced_ids: HashSet<&str> = result
        .synced_entity_ids
        .iter()
        .map(String::as_str)
        .collect();
    for ef in &all_parsed_files {
        let refers_to_new = !created_ids.is_empty()
            && super::refs::declared_targets(ef)
                .iter()
                .any(|t| created_ids.contains(*t));
        if !synced_ids.contains(ef.id.as_str()) && !refers_to_new {
            continue;
        }
        if let Err(e) = super::refs::sync_references(&tx, ef) {
            result.errors.push(SyncFailure {
                file_path: ef.file_path(cogz_dir),
                error: SyncError::Storage(e),
            });
        }
    }

    mark_deleted_as_stale(&tx, &disk_paths, cogz_dir, &mut result);

    // Record last index timestamp in meta table.
    let now = crate::timestamps::now_rfc3339();
    if let Err(e) = storage::set_meta(&tx, "last_index", &now) {
        tracing::warn!("failed to record last_index: {}", e);
    }

    if let Err(e) = tx.commit() {
        tracing::warn!("failed to commit sync transaction: {e}");
        result.errors.push(SyncFailure {
            file_path: cogz_dir.to_path_buf(),
            error: SyncError::Storage(e.into()),
        });
    }

    result
}

/// Action taken for a single file during sync.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SyncAction {
    Created,
    Updated,
    Skipped,
}

/// Update result counts and synced IDs based on the sync action.
fn record_action(result: &mut SyncResult, action: SyncAction, entity_id: &str) {
    match action {
        SyncAction::Created => {
            result.created += 1;
            result.synced_entity_ids.push(entity_id.to_string());
        }
        SyncAction::Updated => {
            result.updated += 1;
            result.synced_entity_ids.push(entity_id.to_string());
        }
        SyncAction::Skipped => result.skipped += 1,
    }
}
