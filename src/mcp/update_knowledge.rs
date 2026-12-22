//! `update_knowledge` helper — extracted from `helpers.rs` to keep
//! that file under the 400-line structural limit.

use std::sync::Arc;

use rmcp::ErrorData as McpError;
use serde_json::json;

use crate::embed::OnnxEmbeddingModel;
use crate::files::embed_sync::store_embeddings;
use crate::files::frontmatter::FmValue;
use crate::files::{read_entity_file, sync_single_file};
use crate::mcp::errors::mcp_error;
use crate::mcp::helpers::{embed_entity_text, write_entity_file_atomic};
use crate::mcp::params::UpdateKnowledgeParams;
use crate::storage::{Storage, crud, events};

/// Update a knowledge file in-place: read existing, modify, write, sync.
pub fn update_knowledge_file(
    storage: &Arc<Storage>,
    cogz_dir: &std::path::Path,
    params: &UpdateKnowledgeParams,
    embed_model: Option<&OnnxEmbeddingModel>,
) -> Result<serde_json::Value, McpError> {
    crate::mcp::validate::validate_uuid_list("references", params.references.as_deref())?;

    // 1. Get the existing entity from DB to find its file path
    let entity = {
        let conn = storage.conn();
        crud::get_entity(&conn, &params.id).map_err(|e| match e {
            crate::storage::StorageError::EntityNotFound(_) => mcp_error(
                "entity_not_found",
                &format!("Entity {} not found", params.id),
            ),
            other => mcp_error("db_error", &other.to_string()),
        })?
    };

    if entity.r#type != "knowledge" {
        return Err(mcp_error(
            "invalid_parameter",
            &format!("Entity {} is not a knowledge entry", params.id),
        ));
    }

    // 2. Read the existing file
    let file_path = entity
        .file_path
        .as_ref()
        .ok_or_else(|| mcp_error("entity_not_found", "Entity has no file path"))?;
    let abs_path = if file_path.starts_with(".cogz") {
        cogz_dir.parent().unwrap_or(cogz_dir).join(file_path)
    } else {
        cogz_dir.join(file_path)
    };

    // Defense-in-depth: verify the resolved path is inside cogz_dir.
    // file_path comes from the DB, which should only contain paths
    // written by the sync layer. But canonicalization prevents path
    // traversal if the DB were ever corrupted.
    if let (Ok(canonical_abs), Ok(canonical_cogz)) =
        (abs_path.canonicalize(), cogz_dir.canonicalize())
        && !canonical_abs.starts_with(&canonical_cogz)
    {
        return Err(mcp_error(
            "invalid_path",
            &format!("File path resolves outside .cogz/: {}", file_path),
        ));
    }

    // Scope the canonical-file write lock to the read-modify-write-
    // sync sequence only. Releasing it before embedding avoids
    // blocking other canonical writers during slow ONNX inference.
    let (entity_file, updated_fields, relative_new) = {
        let _file_lock = storage
            .file_lock()
            .map_err(|e| mcp_error("file_lock_timeout", &e.to_string()))?;

        let mut entity_file = read_entity_file(&abs_path)
            .map_err(|e| mcp_error("file_write_failed", &format!("Failed to read file: {}", e)))?;

        // Original bytes kept for rollback: when the update lands at
        // the same path, a sync failure must restore this content so
        // file and DB stay consistent.
        let original_bytes = std::fs::read(&abs_path).ok();

        // 3. Modify fields
        let mut updated_fields = Vec::new();
        entity_file.body = params.content.clone();
        updated_fields.push("content");
        if let Some(ref title) = params.title {
            entity_file.title = title.clone();
            updated_fields.push("title");
        }
        if let Some(ref category) = params.category {
            entity_file
                .frontmatter
                .insert("category", FmValue::String(category.clone()));
            updated_fields.push("category");
        }
        if let Some(ref tags) = params.tags {
            entity_file
                .frontmatter
                .insert("tags", FmValue::Array(tags.clone()));
            updated_fields.push("tags");
        }
        if let Some(ref refs) = params.references {
            entity_file.references = refs.clone();
            updated_fields.push("references");
            // Newly-declared references get provenance stamps; existing
            // entries keep their verified baseline.
            let conn = storage.conn();
            crate::index::drift::stamp_new_reference_hashes(&conn, &mut entity_file);
        }
        entity_file.updated_at = crate::timestamps::now_rfc3339();

        // 3.5. Scan for secrets before writing. Knowledge files are
        // committed to git — a secret there is nearly impossible to
        // remove from version history. Scan the whole serialized
        // file so frontmatter can't smuggle a credential through.
        if let Some(scan) = crate::security::scan_content("", &entity_file.to_file_content()) {
            return Err(mcp_error(
                "secret_detected",
                &format!(
                    "Content contains a suspected {} (starting with \"{}...\"). \
                     Remove the secret before updating this entity.",
                    scan.kind, scan.preview
                ),
            ));
        }

        // 4. Write the new file first, then sync, then remove the old
        // file. The old file is the last confirmed-good state — it is
        // only deleted once the DB agrees the new file synced, so a
        // sync failure never leaves the entity without a canonical
        // file.
        // Use file_path_safe + atomic write to avoid silent overwrites
        // when the new title/category slug collides with a different
        // entity's file (including concurrent creates).
        let new_path = entity_file.file_path_safe(cogz_dir);
        let new_path = write_entity_file_atomic(&new_path, &entity_file, cogz_dir)
            .map_err(|e| mcp_error("file_write_failed", &format!("Failed to write file: {}", e)))?;

        // 5. Sync to DB — only the single changed file, not the entire
        // .cogz/ directory. This avoids O(n) filesystem reads on every
        // MCP update call.
        let relative_new = new_path.strip_prefix(cogz_dir).unwrap_or(&new_path);
        let sync_result = sync_single_file(storage, cogz_dir, &relative_new.to_string_lossy());
        if !sync_result.errors.is_empty() {
            // Roll back the write: remove the new file when it landed
            // at a different path, restore original bytes when it
            // replaced the old file in place.
            if new_path != abs_path {
                let _ = std::fs::remove_file(&new_path);
            } else if let Some(ref bytes) = original_bytes
                && let Err(e) = crate::files::atomic::atomic_write(&abs_path, bytes)
            {
                tracing::warn!(
                    "failed to restore {} after sync failure: {}",
                    abs_path.display(),
                    e
                );
            }
            let err = &sync_result.errors[0];
            return Err(mcp_error(
                "db_error",
                &format!("Sync failed: {}", err.error),
            ));
        }

        // Remove the old file only after the new one is synced.
        if new_path != abs_path
            && let Err(e) = std::fs::remove_file(&abs_path)
        {
            tracing::warn!(
                "failed to remove old entity file {}: {}",
                abs_path.display(),
                e
            );
        }

        (entity_file, updated_fields, relative_new.to_path_buf())
    };

    // 6. Re-embed (no file lock during ONNX inference)
    let embedding =
        embed_model.and_then(|m| embed_entity_text(m, &entity_file.title, &entity_file.body));

    // 7. Store embedding + record update event (under DB lock only)
    {
        let mut conn = storage.conn();
        if let Some(ref emb) = embedding {
            let pinned = crate::files::content_hash(&entity_file.to_file_content());
            store_embeddings(
                &mut conn,
                &[(
                    entity_file.id.clone(),
                    "knowledge".to_string(),
                    pinned,
                    emb.clone(),
                )],
                embed_model.map(|m| m.model_id()).unwrap_or_default(),
            );
        }
        let payload = json!({"updated_fields": updated_fields});
        if let Err(e) = events::record_event(
            &conn,
            events::EventType::KnowledgeUpdated,
            Some(&entity_file.id),
            &payload,
        ) {
            tracing::warn!("failed to record knowledge_updated event: {e}");
        }
        // Citing delivered entities in updated memory is usage evidence.
        if !entity_file.references.is_empty()
            && let Err(e) = crate::storage::usage::record_hits(&conn, &entity_file.references)
        {
            tracing::warn!("usage tracking: reference hits failed: {e}");
        }
    }

    Ok(json!({
        "id": entity_file.id,
        "file_path": relative_new.display().to_string(),
        "status": entity_file.status,
        "updated_fields": updated_fields,
    }))
}
