//! Incremental edge sync — only re-syncs edges for changed files,
//! preserving edges from unchanged files.

use std::collections::HashMap;

use crate::index::code_graph::{CodeEdge, build_contains_edges, resolve_edges};
use crate::index::sync::code_entity_uuid;
use crate::index::tree_sitter::{CodeEntity, RawEdge};
use crate::storage;
use crate::storage::edges::Edge;

/// Incremental edge sync — only deletes and re-inserts edges for
/// entities in the changed files. Preserves edges from unchanged files.
///
/// Must be called after `sync_code_entities_incremental` so that
/// entities exist in the DB. Takes the entities and raw edges the
/// parse pass already produced — sources are not re-read or re-parsed.
///
/// The name → UUID map is built from all code entities in the DB (not
/// just changed files) so that cross-file call targets in unchanged
/// files can be resolved.
pub fn sync_code_edges_incremental(
    storage: &storage::Storage,
    entities_by_file: &[(String, Vec<CodeEntity>)],
    raw_edges_by_file: &[(String, Vec<RawEdge>)],
) -> bool {
    // Build name → UUID map from ACTIVE code entities in the DB.
    // One-to-many: duplicate names produce multiple candidates,
    // and resolve_edges skips ambiguous names. Stale rows are
    // excluded: a moved or re-created symbol otherwise leaves a
    // stale duplicate in the map forever, making the name
    // permanently ambiguous and silently dropping every edge to
    // the live entity.
    let conn = storage.conn();
    let mut name_to_uuid: HashMap<String, Vec<String>> = HashMap::new();
    let mut simple_name_candidates: HashMap<String, Vec<String>> = HashMap::new();
    let code_types = ["function", "class", "file", "module"];
    for entity_type in &code_types {
        if let Ok(entities) =
            storage::query::get_entities_by_type(&conn, entity_type, Some("active"), 100_000)
        {
            for entity in entities {
                // Keys must match build_name_map exactly: the qualified
                // name, not the bare title. Methods are stored with an
                // unqualified title (`open`) while their qualified name
                // (`Point::open`) lives in properties — and qualified
                // names are what raw edge sources carry. Keying by title
                // here resolves nothing for method bodies, so every
                // incremental reindex silently dropped their call edges.
                let key = if entity.r#type == "file" {
                    entity.file_path.clone()
                } else {
                    entity
                        .properties
                        .get("qualified_name")
                        .and_then(|v| v.as_str())
                        .or_else(|| {
                            entity
                                .properties
                                .get("module_path")
                                .and_then(|v| v.as_str())
                        })
                        .map(str::to_string)
                        .or_else(|| entity.title.clone())
                };
                let Some(key) = key else { continue };
                name_to_uuid
                    .entry(key.clone())
                    .or_default()
                    .push(entity.id.clone());
                // Use a set to avoid double-counting when the qualified
                // name has no separator (both rsplit("::") and
                // rsplit('.') return the whole string).
                let mut simples = std::collections::HashSet::new();
                if let Some(simple) = key.rsplit("::").next() {
                    simples.insert(simple.to_string());
                }
                if let Some(simple) = key.rsplit('.').next() {
                    simples.insert(simple.to_string());
                }
                for simple in simples {
                    simple_name_candidates
                        .entry(simple)
                        .or_default()
                        .push(entity.id.clone());
                }
            }
        }
    }
    drop(conn);

    // Entities and raw edges come from the parse pass — the same
    // AST walk, no re-read of sources.
    let mut changed_entity_ids: Vec<String> = Vec::new();
    let mut file_to_children: HashMap<String, Vec<String>> = HashMap::new();

    for (file_path_str, entities) in entities_by_file {
        for ce in entities {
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
            changed_entity_ids.push(id.clone());

            if ce.entity_type == "function" || ce.entity_type == "class" {
                file_to_children
                    .entry(file_path_str.clone())
                    .or_default()
                    .push(id);
            }
        }
    }

    // Resolve raw edges using the global name map.
    let mut edges: Vec<CodeEdge> = Vec::new();
    for (_, raw_edges) in raw_edges_by_file {
        edges.extend(resolve_edges(
            raw_edges,
            &name_to_uuid,
            &simple_name_candidates,
        ));
    }

    // Build `contains` edges from file entities to their functions/classes.
    edges.extend(build_contains_edges(&file_to_children));

    // Delete only edges sourced from changed entities, then re-insert.
    // Both are in a single transaction so a COMMIT failure rolls back
    // the DELETE too — otherwise changed files would lose all their
    // structural edges with no recovery.
    // Use unchecked_transaction so the guard rolls back on drop.
    let conn = storage.conn();

    let tx = match conn.unchecked_transaction() {
        Ok(tx) => tx,
        Err(e) => {
            tracing::warn!("failed to begin edge transaction: {}", e);
            return false;
        }
    };

    if let Err(e) = storage::edges::delete_structural_edges_by_sources(&tx, &changed_entity_ids) {
        tracing::warn!("failed to clear structural edges for changed files: {}", e);
        return false;
    }

    let now = crate::timestamps::now_rfc3339();

    for edge in &edges {
        let db_edge = Edge {
            source_id: edge.source_id.clone(),
            target_id: edge.target_id.clone(),
            edge_type: edge.edge_type.to_string(),
            weight: 1.0,
            created_at: now.clone(),
        };
        if let Err(e) = storage::edges::insert_edge_skip_fk_violation(&tx, &db_edge) {
            tracing::debug!("skipped edge {}: {}", edge.edge_type, e);
        }
    }
    if let Err(e) = tx.commit() {
        tracing::warn!("failed to commit edge transaction: {}", e);
        return false;
    }
    true
}
