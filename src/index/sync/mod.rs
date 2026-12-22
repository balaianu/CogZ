//! Code entity synchronization — insert/update/stale-mark code entities.
//!
//! Code entities (function, class, file, module) are not file-backed.
//! They are extracted from source code by tree-sitter and exist only
//! in the DB. Their UUIDs are deterministic (UUID v5) so that
//! `cogz reset` + `cogz index` produces identical IDs, preserving
//! `references` edges from observations.
//!
//! Sync rules mirror file sync:
//! - New entity → insert into DB, index in FTS
//! - Changed entity (content hash differs) → update DB entity
//! - Deleted source file → mark all its code entities as stale

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

mod db_sync;

pub use db_sync::mark_stale_for_deleted_files;
pub(crate) use db_sync::{
    mark_stale_code_entities, mark_stale_for_removed_entities, sync_entities_to_db,
};

use std::collections::HashMap;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::storage;
use crate::storage::crud::{Entity, EntityType};

/// Parsed entity ready for DB sync: (id, entity).
pub(crate) type ParsedEntity = (String, Entity);

/// UUID v5 namespace for CogZ code entities. Deterministic across
/// rebuilds — the same source file + entity name always maps to the
/// same UUID.
const CODE_ENTITY_NAMESPACE: Uuid = Uuid::from_bytes([
    0xc0, 0x9e, 0x4a, 0x7b, 0x1f, 0x2d, 0x4b, 0x8c, 0xa3, 0x56, 0xd1, 0xe4, 0xf2, 0x8a, 0x9c, 0x6b,
]);

/// Result of a code entity sync operation.
#[derive(Debug, Default)]
pub struct CodeSyncResult {
    pub created: usize,
    pub updated: usize,
    pub marked_stale: usize,
    pub skipped: usize,
    /// Entities whose stored hash was silently upgraded from the
    /// legacy scheme to the `v2:` structural hash — semantically
    /// unchanged, so not re-embedded.
    pub hash_migrated: usize,
    /// IDs of entities that were created or updated (for embedding).
    pub synced_entity_ids: Vec<String>,
    /// IDs of entities marked stale because they're no longer present
    /// in the new parse (renamed or removed within a changed file).
    pub removed_entity_ids: Vec<String>,
    /// Number of source files that failed to read or parse. Callers
    /// should not advance the incremental baseline when this is non-zero,
    /// so the next reindex retries the failed files.
    pub failed_files: usize,
    /// Whether any entity write failed (per-row errors or a rolled-back
    /// commit). Callers must not advance the incremental baseline when
    /// set — the writes never landed, so the next reindex must retry.
    pub had_write_failures: bool,
}

impl CodeSyncResult {
    /// Any failure — read or write — that must block baseline advancement.
    pub fn had_failures(&self) -> bool {
        self.failed_files > 0 || self.had_write_failures
    }
}

/// Generate a deterministic UUID v5 for a code entity.
///
/// The name is `{file_path}:{entity_type}:{qualified_name}`. This
/// ensures the same code entity always gets the same UUID, even after
/// a full DB rebuild. Path separators are normalized to forward
/// slashes so the same source file produces the same UUID on all
/// platforms (Linux, macOS, Windows).
pub fn code_entity_uuid(file_path: &str, entity_type: &str, qualified_name: &str) -> String {
    let normalized = crate::index::normalize_path(file_path);
    let name = format!("{normalized}:{entity_type}:{qualified_name}");
    Uuid::new_v5(&CODE_ENTITY_NAMESPACE, name.as_bytes()).to_string()
}

/// Legacy SHA-256 content hash — the pre-AST text normalization.
/// Retained only for comparing against hashes stored by older
/// versions (`content_hash` column values and `verified_against`
/// baselines without the `v2:` prefix). Nothing new is hashed with
/// it; remove once legacy baselines have drained.
pub(crate) fn legacy_content_hash(content: &str, language: &str) -> String {
    let normalized = normalize_content(content, language);
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    let hash = hasher.finalize();
    hash.iter().map(|b| format!("{:02x}", b)).collect()
}

/// True for hashes produced by the current AST-based algorithm.
pub(crate) fn is_structural_hash(hash: &str) -> bool {
    hash.starts_with("v2:")
}

/// Strip comments and normalize whitespace for hash comparison.
///
/// Language-aware: `//` and `/* */` for C-like languages (rust, go,
/// javascript, typescript, tsx), `#` for python and bash.
fn normalize_content(content: &str, language: &str) -> String {
    let mut result = String::with_capacity(content.len());
    let bytes = content.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    let uses_slash_comments = matches!(
        language,
        "rust" | "go" | "javascript" | "typescript" | "tsx"
    );
    let uses_hash_comments = matches!(language, "python" | "bash");

    while i < len {
        // Line comment: // or #
        if uses_slash_comments && i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            // Skip to end of line
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if uses_hash_comments && bytes[i] == b'#' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment: /* */ (C-like languages)
        if uses_slash_comments && i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i += 2; // skip closing */
            continue;
        }
        // String literal — skip to avoid stripping # or // inside strings
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            result.push(bytes[i] as char);
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    // Escaped character — keep both
                    result.push(bytes[i] as char);
                    result.push(bytes[i + 1] as char);
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    result.push(bytes[i] as char);
                    i += 1;
                    break;
                }
                result.push(bytes[i] as char);
                i += 1;
            }
            continue;
        }
        result.push(bytes[i] as char);
        i += 1;
    }

    // Normalize whitespace: trim trailing spaces, collapse blank lines
    result
        .lines()
        .map(|line| line.trim_end())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Sync code entities from a set of source files to the database.
///
/// `source_files` is a list of (relative_path, source_code, language)
/// tuples. The function parses each file, extracts entities, and
/// syncs them to the DB. Entities whose source file is no longer in
/// the list, or whose definition no longer appears in its file, are
/// marked stale.
///
/// File reads and parsing happen without holding the storage mutex;
/// DB operations acquire it in a second phase.
pub fn sync_code_entities(
    storage: &storage::Storage,
    entities_by_file: &[(String, Vec<crate::index::tree_sitter::CodeEntity>)],
    failed_paths: &std::collections::HashSet<String>,
) -> CodeSyncResult {
    let mut result = CodeSyncResult::default();

    // Phase 1: convert CodeEntity values to ParsedEntity (no lock held).
    let (all_entities, file_to_entity_ids) = convert_entities(entities_by_file);

    // Phase 2: DB operations (lock held).
    let conn = storage.conn();

    sync_entities_to_db(&conn, &all_entities, &mut result);

    // Mark stale: code entities whose file_path is not in the current
    // source file set AND not in the failed_paths set. Files that
    // failed to read are not deleted — their entities must not be
    // marked stale just because of an I/O error.
    let (path_stale, path_stale_failures) =
        mark_stale_code_entities(&conn, &file_to_entity_ids, failed_paths);
    result.marked_stale = path_stale;
    result.had_write_failures |= path_stale_failures;

    // Per-file sweep: entities whose definitions vanished inside a
    // file that still exists (renamed or removed functions, classes,
    // methods). Without this a full index leaves ghost entities for
    // deleted code — stale bodies retrievable by search.
    let (removed_count, removed_ids, removed_failures) =
        mark_stale_for_removed_entities(&conn, &file_to_entity_ids);
    result.marked_stale += removed_count;
    result.removed_entity_ids = removed_ids;
    result.had_write_failures |= removed_failures;

    // Record last code index timestamp.
    let now = crate::timestamps::now_rfc3339();
    if let Err(e) = storage::set_meta(&conn, "last_code_index", &now) {
        tracing::warn!("failed to record last_code_index: {}", e);
    }

    result
}

/// Incremental sync — same as `sync_code_entities` but skips the
/// full stale-marking sweep. Used by `reindex_code` when git diff
/// provides the exact set of changed files. Deleted files are
/// handled separately by the caller via `mark_stale_for_deleted_files`.
///
/// Per-file stale marking: for each changed file, any active code
/// entity in the DB whose ID is not in the new parse is marked stale.
/// This catches renamed or removed entities within files that still
/// exist on disk.
pub fn sync_code_entities_incremental(
    storage: &storage::Storage,
    entities_by_file: &[(String, Vec<crate::index::tree_sitter::CodeEntity>)],
) -> CodeSyncResult {
    let mut result = CodeSyncResult::default();

    let (all_entities, file_to_entity_ids) = convert_entities(entities_by_file);

    let conn = storage.conn();
    sync_entities_to_db(&conn, &all_entities, &mut result);

    // Per-file stale marking: mark entities no longer present in the
    // new parse as stale (renamed or removed within changed files).
    let (stale_count, stale_ids, stale_failures) =
        mark_stale_for_removed_entities(&conn, &file_to_entity_ids);
    result.marked_stale += stale_count;
    result.removed_entity_ids = stale_ids;
    result.had_write_failures |= stale_failures;

    let now = crate::timestamps::now_rfc3339();
    if let Err(e) = storage::set_meta(&conn, "last_code_index", &now) {
        tracing::warn!("failed to record last_code_index: {}", e);
    }

    result
}

/// Convert pre-parsed CodeEntity values into ParsedEntity values
/// ready for DB sync. No lock held — pure CPU work.
fn convert_entities(
    entities_by_file: &[(String, Vec<crate::index::tree_sitter::CodeEntity>)],
) -> (Vec<ParsedEntity>, HashMap<String, Vec<String>>) {
    let mut all_entities: Vec<ParsedEntity> = Vec::new();
    let mut file_to_entity_ids: HashMap<String, Vec<String>> = HashMap::new();
    let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for (file_path_str, entities) in entities_by_file {
        for ce in entities {
            // File entities use the full path as qualified_name so that
            // code_graph can compute the same UUID from the path alone.
            // Other entity types use qualified_name/module_path/title.
            let qualified_name = if ce.entity_type == "file" {
                file_path_str.clone()
            } else {
                ce.properties
                    .get("qualified_name")
                    .and_then(|v| v.as_str())
                    .or_else(|| ce.properties.get("module_path").and_then(|v| v.as_str()))
                    .unwrap_or(&ce.title)
                    .to_string()
            };

            let id = code_entity_uuid(file_path_str, ce.entity_type, &qualified_name);

            // Multiple impl blocks for the same type produce the same
            // UUID. Keep the first; methods from all blocks are still
            // extracted as separate function entities.
            if !seen_ids.insert(id.clone()) {
                continue;
            }

            let hash = ce.semantic_hash.clone();

            let entity_type = match ce.entity_type {
                "function" => EntityType::Function,
                "class" => EntityType::Class,
                "file" => EntityType::File,
                "module" => EntityType::Module,
                _ => continue,
            };

            let now = crate::timestamps::now_rfc3339();
            let entity = Entity {
                id: id.clone(),
                r#type: entity_type.as_str().to_string(),
                title: Some(ce.title.clone()),
                content: ce.content.clone(),
                properties: ce.properties.clone(),
                file_path: Some(file_path_str.clone()),
                status: "active".to_string(),
                content_hash: Some(hash),
                created_at: now.clone(),
                updated_at: now,
            };

            file_to_entity_ids
                .entry(file_path_str.clone())
                .or_default()
                .push(id.clone());
            all_entities.push((id.clone(), entity));
        }
    }

    (all_entities, file_to_entity_ids)
}
