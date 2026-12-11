//! Dead-code candidates: code entities nothing active depends on.

use rusqlite::Connection;

use super::StorageError;
use super::crud::Entity;
use super::graph_queries::ordered_batch;

/// Code entities with no incoming dependency edges from active
/// entities — dead-code
/// candidates. Test entities are excluded by default (they have no
/// callers by design). Entry points like `main` still surface — the
/// graph can't distinguish entry points from orphans, so the agent
/// judges.
pub fn orphan_code_entities(
    conn: &Connection,
    entity_types: &[&str],
    limit: usize,
) -> Result<Vec<Entity>, StorageError> {
    if entity_types.is_empty() {
        return Ok(Vec::new());
    }
    let type_placeholders = entity_types
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT id FROM entities e \
         WHERE e.type IN ({type_placeholders}) AND e.status = 'active' \
         AND NOT EXISTS ( \
             SELECT 1 FROM edges ed \
             JOIN entities src ON src.id = ed.source_id AND src.status = 'active' \
             WHERE ed.target_id = e.id \
             AND ed.edge_type IN ('calls', 'imports', 'extends') \
         ) \
         AND (e.file_path IS NULL OR NOT (\
             e.file_path LIKE 'tests/%' \
             OR e.file_path LIKE '%/tests/%' \
             OR e.file_path LIKE '%/tests.rs' \
             OR e.file_path LIKE '%_tests.rs' \
             OR e.file_path LIKE '%_test.go' \
             OR e.file_path LIKE '%/test_%.py' \
             OR e.file_path LIKE '%/_test.py' \
             OR e.file_path LIKE '%.test.js' \
             OR e.file_path LIKE '%.spec.js' \
             OR e.file_path LIKE '%.test.mjs' \
             OR e.file_path LIKE '%.spec.mjs' \
             OR e.file_path LIKE '%.test.cjs' \
             OR e.file_path LIKE '%.spec.cjs' \
             OR e.file_path LIKE '%.test.jsx' \
             OR e.file_path LIKE '%.spec.jsx' \
             OR e.file_path LIKE '%.test.ts' \
             OR e.file_path LIKE '%.spec.ts' \
             OR e.file_path LIKE '%.test.tsx' \
             OR e.file_path LIKE '%.spec.tsx' \
             OR e.file_path LIKE '%/__tests__/%' \
             OR e.file_path LIKE '%/test_%.sh' \
             OR e.file_path LIKE '%/_test.sh' \
             OR e.file_path LIKE '%/test_%.bash' \
             OR e.file_path LIKE '%/_test.bash')) \
         ORDER BY e.file_path, e.id"
    );
    let params: Vec<&dyn rusqlite::ToSql> = entity_types
        .iter()
        .map(|t| t as &dyn rusqlite::ToSql)
        .collect();
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params.as_slice(), |r| r.get::<_, String>(0))?;
    let mut ids = Vec::new();
    for r in rows {
        ids.push(r?);
    }
    ids.truncate(limit);
    ordered_batch(conn, &ids)
}
