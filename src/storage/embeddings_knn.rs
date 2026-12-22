//! K-nearest-neighbor vector search over the embedding spaces.
//! Split from embeddings.rs for size.

use rusqlite::{Connection, params};
use zerocopy::IntoBytes;

use super::embeddings::EmbeddingSpace;
use crate::storage::StorageError;

/// K-nearest-neighbor search within a specific embedding space.
/// Returns (entity_id, distance) pairs sorted by ascending distance.
pub fn knn_search(
    conn: &Connection,
    space: EmbeddingSpace,
    query: &[f32],
    k: i64,
) -> Result<Vec<(String, f32)>, StorageError> {
    let sql = format!(
        "SELECT entity_id, distance
         FROM {}
         WHERE embedding MATCH ?1 AND k = ?2
         ORDER BY distance",
        space.table()
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![query.as_bytes(), k], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, f32>(1)?))
    })?;
    let mut results = Vec::new();
    for row in rows {
        results.push(row?);
    }
    Ok(results)
}

/// KNN search filtered by entity type. Uses a subquery to restrict
/// results to entities of the specified type, preventing unrelated
/// entity types from consuming KNN slots. For example, when searching
/// for merge candidates among observations, this prevents knowledge
/// entries from crowding out observation neighbors.
pub fn knn_search_with_type_filter(
    conn: &Connection,
    space: EmbeddingSpace,
    query: &[f32],
    k: i64,
    entity_type: &str,
) -> Result<Vec<(String, f32)>, StorageError> {
    let sql = format!(
        "SELECT entity_id, distance
         FROM {}
         WHERE embedding MATCH ?1 AND k = ?2
           AND entity_id IN (SELECT id FROM entities WHERE type = ?3)
         ORDER BY distance",
        space.table()
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![query.as_bytes(), k, entity_type], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, f32>(1)?))
    })?;
    let mut results = Vec::new();
    for row in rows {
        results.push(row?);
    }
    Ok(results)
}

/// KNN search filtered by entity type, status, and test-path exclusion.
/// Pushes all filters into the KNN subquery so non-matching entities
/// don't consume KNN slots. This prevents stale/rejected/superseded
/// embeddings and test entities from starving out active production
/// results in a bounded KNN window.
pub fn knn_search_with_filters(
    conn: &Connection,
    space: EmbeddingSpace,
    query: &[f32],
    k: i64,
    entity_type: Option<&str>,
    status: Option<&str>,
    exclude_tests: bool,
) -> Result<Vec<(String, f32)>, StorageError> {
    let mut where_clause = String::new();
    let mut params: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(query.as_bytes()), Box::new(k)];
    let mut next_idx = 3usize;

    if let Some(et) = entity_type {
        where_clause.push_str(&format!(
            " AND entity_id IN (SELECT id FROM entities WHERE type = ?{next_idx})"
        ));
        params.push(Box::new(et.to_string()));
        next_idx += 1;
    }
    if let Some(st) = status {
        where_clause.push_str(&format!(
            " AND entity_id IN (SELECT id FROM entities WHERE status = ?{next_idx})"
        ));
        params.push(Box::new(st.to_string()));
    }
    if exclude_tests {
        // is_test_path is the registered scalar wrapping
        // `index::gitignore::is_test_file` — the same predicate the
        // indexer and FTS path use. NULL file_path rows are never
        // test files, so is_test_path(NULL) = 0 keeps them.
        where_clause.push_str(
            " AND entity_id NOT IN (SELECT id FROM entities WHERE is_test_path(file_path) = 1)",
        );
    }

    let sql = format!(
        "SELECT entity_id, distance
         FROM {}
         WHERE embedding MATCH ?1 AND k = ?2{}
         ORDER BY distance",
        space.table(),
        where_clause
    );
    let mut stmt = conn.prepare(&sql)?;
    let param_refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let rows = stmt.query_map(param_refs.as_slice(), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, f32>(1)?))
    })?;
    let mut results = Vec::new();
    for row in rows {
        results.push(row?);
    }
    Ok(results)
}
