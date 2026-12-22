use std::path::{Path, PathBuf};

use crate::files::entities::{EntityFile, FileEntityType};
use crate::files::events;
use crate::files::fm_json::fm_value_to_json;
use crate::files::hash::{content_hash, semantic_hash};
use crate::files::sync::{SyncAction, SyncError, SyncFailure, SyncResult};
use crate::storage;
use crate::storage::crud::{ENTITY_COLUMNS, Entity, EntityType};

pub(crate) fn read_and_parse(
    file_path: &Path,
    cogz_dir: &Path,
) -> Result<(EntityFile, String, String), SyncError> {
    let raw_content = std::fs::read_to_string(file_path)?;
    let entity_file = EntityFile::from_content(&raw_content)?;
    // The MCP write path scans for secrets before a file is ever
    // created; canonical files can also arrive by hand edit or git
    // pull, so the scan must live at the sync boundary too. A file
    // carrying a secret must not reach FTS, embeddings, or (in team
    // mode) the commit — it stays on disk as a retained error.
    if let Some(scan) = crate::security::scan_content("", &raw_content) {
        return Err(SyncError::SecretDetected(scan.kind));
    }
    let hash = content_hash(&raw_content);
    // Forward slashes canonicalize file_path across platforms — code
    // entities already store `/`-normalized paths (normalize_path), so
    // hook hit-detection and mining comparisons match on Windows too.
    let relative_path = crate::index::normalize_path(
        &file_path
            .strip_prefix(cogz_dir)
            .unwrap_or(file_path)
            .to_string_lossy(),
    );
    Ok((entity_file, hash, relative_path))
}

/// Sync a parsed entity file to the DB. Requires the storage lock.
/// Files whose stored content hash matches are skipped — identical
/// bytes produce an identical entity row, so re-writing is dead work
/// and re-embedding is expensive churn.
pub(crate) fn sync_parsed_file(
    conn: &rusqlite::Connection,
    entity_file: &EntityFile,
    hash: &str,
    relative_path: &str,
) -> Result<SyncAction, SyncError> {
    // A pruned file is a tombstone — terminal status, empty title and
    // body. Reject files that claim pruned while still carrying
    // content: either a malformed tombstone or an attempt to mint a
    // terminal record through the parse path.
    if entity_file.status == "pruned"
        && (!entity_file.body.trim().is_empty() || !entity_file.title.trim().is_empty())
    {
        return Err(SyncError::Storage(
            storage::StorageError::IllegalTransition {
                from: "new".to_string(),
                to: "pruned".to_string(),
            },
        ));
    }

    retire_path_ghosts(conn, relative_path, &entity_file.id)?;
    match storage::crud::get_entity(conn, &entity_file.id) {
        Ok(existing) => {
            // Hash equality normally implies identical declared state —
            // except when the DB row was marked stale while the file was
            // missing (the only DB-only status write: the file can't be
            // updated when it's gone). A restored file is canonical:
            // falling through to Updated resyncs status and re-embeds.
            // The stored path must match too: a byte-identical moved
            // file (git mv rules/foo.md rules/bar.md) skipping here
            // would leave the DB claiming the old path — and the
            // deleted-file sweep then marks a canonical active entity
            // stale because that old path is gone. Falling through
            // resyncs the path with no other cost.
            if existing.content_hash.as_deref() == Some(hash)
                && existing.status == entity_file.status
                && existing.file_path.as_deref() == Some(relative_path)
            {
                return Ok(SyncAction::Skipped);
            }
            let content_changed = existing.content != entity_file.body;
            let entity = build_entity(entity_file, hash, relative_path);
            if !update_entity_preserving_status(conn, &existing, &entity)? {
                // A concurrent writer advanced the entity between our
                // snapshot read and this write. Their state is at least
                // as fresh as ours — the next sync re-converges.
                return Ok(SyncAction::Skipped);
            }
            if content_changed {
                events::record_edit_event(conn, entity_file, &existing.content);
            }
            Ok(SyncAction::Updated)
        }
        Err(storage::StorageError::EntityNotFound(_)) => {
            let entity = build_entity(entity_file, hash, relative_path);
            storage::crud::insert_entity(conn, &entity)?;
            events::record_create_event(conn, entity_file);
            Ok(SyncAction::Created)
        }
        Err(e) => Err(SyncError::Storage(e)),
    }
}

/// Mark rows that still claim `relative_path` under another id stale,
/// as if their file were deleted: the file now belongs to `id`.
fn retire_path_ghosts(
    conn: &rusqlite::Connection,
    relative_path: &str,
    id: &str,
) -> Result<(), SyncError> {
    for ghost in storage::crud::active_path_claimants(conn, relative_path, id)? {
        storage::crud::update_status(conn, &ghost, "stale")?;
        if let Err(e) = storage::embeddings::delete_embedding(conn, &ghost) {
            tracing::warn!("failed to drop embedding for replaced entity {ghost}: {e}");
        }
    }
    Ok(())
}

/// Update an entity. If the file's status would require an illegal
/// transition, return an error — the caller must perform sanctioned
/// status transitions before rewriting canonical frontmatter. This
/// prevents silent divergence between the canonical file and DB.
/// Returns `false` when the compare-and-set predicate rejected the
/// write: the entity was concurrently advanced after `existing` was
/// read, so writing would clobber newer state.
pub(crate) fn update_entity_preserving_status(
    conn: &rusqlite::Connection,
    existing: &Entity,
    new_entity: &Entity,
) -> Result<bool, SyncError> {
    if existing.status != new_entity.status
        && storage::status::transition_status(&existing.status, &new_entity.status).is_err()
    {
        return Err(SyncError::Storage(
            storage::StorageError::IllegalTransition {
                from: existing.status.clone(),
                to: new_entity.status.clone(),
            },
        ));
    }
    let written =
        storage::crud::update_entity_if_hash(conn, new_entity, existing.content_hash.as_deref())?;
    if !written {
        tracing::warn!(
            "sync: concurrent modification of {} — stale write skipped",
            new_entity.id
        );
    }
    Ok(written)
}

/// Build a storage Entity from an EntityFile.
pub(crate) fn build_entity(entity_file: &EntityFile, hash: &str, relative_path: &str) -> Entity {
    let entity_type = match entity_file.entity_type {
        FileEntityType::Observation => EntityType::Observation,
        FileEntityType::Rule => EntityType::Rule,
        FileEntityType::Knowledge => EntityType::Knowledge,
    };

    let mut properties = serde_json::Map::new();
    const COMMON_FIELDS: &[&str] = &[
        "id",
        "title",
        "type",
        "status",
        "created_at",
        "updated_at",
        "references",
    ];
    for (key, value) in &entity_file.frontmatter.entries {
        if !COMMON_FIELDS.contains(&key.as_str()) {
            properties.insert(key.clone(), fm_value_to_json(value));
        }
    }
    // Drift compares semantic content, not raw bytes — bookkeeping
    // writes (verify stamps, stale marks) must not re-drift referrers.
    properties.insert(
        "_semantic_hash".to_string(),
        serde_json::Value::String(semantic_hash(entity_file)),
    );

    Entity {
        id: entity_file.id.clone(),
        r#type: entity_type.as_str().to_string(),
        title: if entity_file.title.is_empty() {
            None
        } else {
            Some(entity_file.title.clone())
        },
        content: entity_file.body.clone(),
        properties: serde_json::Value::Object(properties),
        file_path: Some(relative_path.to_string()),
        status: entity_file.status.clone(),
        // Pruned tombstones have no content hash — matches
        // tombstone_entity which sets content_hash = NULL.
        content_hash: if entity_file.status == "pruned" {
            None
        } else {
            Some(hash.to_string())
        },
        created_at: entity_file.created_at.clone(),
        updated_at: entity_file.updated_at.clone(),
    }
}

/// Mark DB entities as stale if their file_path no longer exists on disk.
/// Deleted-file stale entities are a transitional DB state — after
/// `cogz reset` they are gone. References in surviving files'
/// frontmatter are the historical record; graph expansion skips
/// dangling references gracefully.
pub(crate) fn mark_deleted_as_stale(
    conn: &rusqlite::Connection,
    disk_paths: &std::collections::HashSet<PathBuf>,
    cogz_dir: &Path,
    result: &mut SyncResult,
) {
    let file_backed = match get_file_backed_entities(conn) {
        Ok(e) => e,
        Err(error) => {
            result.errors.push(SyncFailure {
                file_path: cogz_dir.to_path_buf(),
                error,
            });
            return;
        }
    };

    for entity in file_backed {
        // Only mark stale if the file is genuinely missing from disk.
        // A malformed or unreadable file is NOT a deletion.
        let entity_path = match &entity.file_path {
            Some(fp) => cogz_dir.join(fp),
            None => continue,
        };
        if disk_paths.contains(&entity_path) {
            continue;
        }
        match entity.status.as_str() {
            "active" => match storage::crud::update_status(conn, &entity.id, "stale") {
                Ok(()) => result.marked_stale += 1,
                Err(error) => {
                    result.errors.push(SyncFailure {
                        file_path: PathBuf::from(entity.file_path.unwrap_or_default()),
                        error: SyncError::Storage(error),
                    });
                    continue;
                }
            },
            // Already stale — the file existed when it was flagged, so
            // its vector was kept. Now the file is gone too.
            "stale" => {}
            _ => continue,
        }
        // The file is gone — the vector describes content that no
        // longer exists canonically. Drop it; a restored file re-embeds
        // through the normal sync path.
        if let Err(e) = storage::embeddings::delete_embedding(conn, &entity.id) {
            tracing::warn!(
                "failed to drop embedding for deleted-file entity {}: {e}",
                entity.id
            );
        }
    }
}

/// Get all file-backed entities (knowledge, rules, observations —
/// not code entities, which are derived from source files and managed
/// by the index layer).
pub(crate) fn get_file_backed_entities(
    conn: &rusqlite::Connection,
) -> Result<Vec<Entity>, SyncError> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {ENTITY_COLUMNS} FROM entities \
             WHERE type IN ('observation', 'rule', 'knowledge')"
        ))
        .map_err(|e| SyncError::Storage(e.into()))?;
    let rows = stmt
        .query_map([], storage::crud::row_to_entity)
        .map_err(|e| SyncError::Storage(e.into()))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| SyncError::Storage(e.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::sync_single_file;
    use crate::storage::Storage;
    use tempfile::TempDir;

    fn setup_storage(dir: &Path) -> Storage {
        let db_path = dir.join("test.db");
        Storage::open(&db_path, 768).unwrap()
    }

    #[test]
    fn sync_single_file_rejects_path_traversal() {
        let dir = TempDir::new().unwrap();
        let cogz_dir = dir.path().join(".cogz");
        std::fs::create_dir_all(&cogz_dir).unwrap();

        // A fully valid entity file OUTSIDE .cogz/. If the containment
        // guard were removed, the traversal path would parse and sync —
        // created would be 1 and this test would fail.
        let outside = dir.path().join("secret.md");
        std::fs::write(
            &outside,
            "---\nid: 3f4a5b6c-7d8e-4f9a-ab1c-2d3e4f5a6b7c\n\
                 title: Outside Entity\n\
                 type: observation\n\
                 status: active\n\
                 created_at: '2026-01-01T00:00:00Z'\n\
                 updated_at: '2026-01-01T00:00:00Z'\n\
                 references: []\n\
                 ---\nbody\n",
        )
        .unwrap();

        // Control: the same valid entity inside .cogz syncs, proving
        // the harness parses and the traversal path is the only
        // difference.
        let inside_dir = cogz_dir.join("observations");
        std::fs::create_dir_all(&inside_dir).unwrap();
        std::fs::write(
            inside_dir.join("inside.md"),
            "---\nid: 1a2b3c4d-5e6f-4789-abcd-111111111111\n\
                 title: Inside Entity\n\
                 type: observation\n\
                 status: active\n\
                 created_at: '2026-01-01T00:00:00Z'\n\
                 updated_at: '2026-01-01T00:00:00Z'\n\
                 references: []\n\
                 ---\nbody\n",
        )
        .unwrap();

        let storage = setup_storage(dir.path());

        let control = sync_single_file(&storage, &cogz_dir, "observations/inside.md");
        assert_eq!(control.created, 1, "control file inside .cogz must sync");

        // ../secret.md resolves to <repo>/secret.md — one level out of
        // .cogz — so the traversal guard is what must stop it.
        let result = sync_single_file(&storage, &cogz_dir, "../secret.md");
        assert_eq!(
            result.created, 0,
            "traversal to a valid entity outside .cogz/ must not sync"
        );
        assert!(
            result.errors.is_empty(),
            "traversal is refused silently, not errored"
        );
    }

    #[test]
    fn sync_single_file_handles_nonexistent_file() {
        let dir = TempDir::new().unwrap();
        let cogz_dir = dir.path().join(".cogz");
        std::fs::create_dir_all(&cogz_dir).unwrap();
        let storage = setup_storage(dir.path());

        let result = sync_single_file(&storage, &cogz_dir, "observations/nonexistent.md");
        assert_eq!(result.created, 0);
        assert_eq!(result.errors.len(), 0);
    }
}
