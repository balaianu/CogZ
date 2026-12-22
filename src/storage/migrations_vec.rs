//! Vector-table migrations (v10–v14): sqlite-vec virtual tables,
//! embedding provenance columns. Split from migrations.rs for size.

use rusqlite::Connection;

use crate::storage::StorageError;

/// Migration v10: `entities.search_terms` — camelCase/PascalCase/digit
/// subtokens derived from the entity title at write time, indexed as a
/// third FTS column. unicode61 treats `verifyAuthToken` as one opaque
/// token; the split subtokens let FTS match "auth" and "token"
/// directly. Existing rows keep '' — identical behavior until reindex.
/// The FTS table is external-content, so it is dropped, recreated with
/// the new column list, and rebuilt from `entities`.
pub(super) fn migrate_v10(conn: &Connection) -> Result<(), StorageError> {
    let has_col: bool = conn
        .prepare("PRAGMA table_info(entities)")?
        .query_map([], |r| r.get::<_, String>(1))?
        .any(|name| name.ok().as_deref() == Some("search_terms"));
    if !has_col {
        conn.execute_batch(
            "ALTER TABLE entities ADD COLUMN search_terms TEXT NOT NULL DEFAULT '';",
        )?;
    }
    conn.execute_batch(
        r#"
        DROP TRIGGER IF EXISTS entities_fts_ai;
        DROP TRIGGER IF EXISTS entities_fts_ad;
        DROP TRIGGER IF EXISTS entities_fts_au;
        DROP TABLE IF EXISTS entities_fts;

        CREATE VIRTUAL TABLE entities_fts USING fts5(
            title,
            content,
            search_terms,
            content='entities',
            content_rowid='rowid',
            tokenize='porter unicode61'
        );

        CREATE TRIGGER entities_fts_ai AFTER INSERT ON entities BEGIN
            INSERT INTO entities_fts(rowid, title, content, search_terms)
            VALUES (new.rowid, new.title, new.content, new.search_terms);
        END;

        CREATE TRIGGER entities_fts_ad AFTER DELETE ON entities BEGIN
            INSERT INTO entities_fts(entities_fts, rowid, title, content, search_terms)
            VALUES('delete', old.rowid, old.title, old.content, old.search_terms);
        END;

        CREATE TRIGGER entities_fts_au AFTER UPDATE ON entities BEGIN
            INSERT INTO entities_fts(entities_fts, rowid, title, content, search_terms)
            VALUES('delete', old.rowid, old.title, old.content, old.search_terms);
            INSERT INTO entities_fts(rowid, title, content, search_terms)
            VALUES (new.rowid, new.title, new.content, new.search_terms);
        END;

        INSERT INTO entities_fts(entities_fts) VALUES('rebuild');
        "#,
    )?;
    Ok(())
}

/// v11 normalizes entity timestamps to canonical fixed-width UTC form.
/// Entity timestamps arrive as arbitrary valid RFC 3339 from canonical
/// files, and mixed offsets or fractional precision make lexicographic
/// order diverge from instant order — recency ordering inverted, and
/// merge survivor selection could keep the newer entity's content over
/// the older one's in the wrong direction. Rows that fail to parse keep
/// their original value: file validation rejects malformed timestamps
/// upstream, so a pass-through can only be foreign hand-edited data,
/// and leaving it visible beats silently rewriting it.
pub(super) fn migrate_v11(conn: &Connection) -> Result<(), StorageError> {
    let rows: Vec<(i64, Option<String>, Option<String>)> = {
        let mut stmt = conn.prepare("SELECT rowid, created_at, updated_at FROM entities")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?
    };
    let mut update =
        conn.prepare("UPDATE entities SET created_at = ?2, updated_at = ?3 WHERE rowid = ?1")?;
    let mut changed = 0usize;
    for (rowid, created, updated) in rows {
        let nc = created.as_deref().map(crate::timestamps::normalize_rfc3339);
        let nu = updated.as_deref().map(crate::timestamps::normalize_rfc3339);
        if nc.as_deref() != created.as_deref() || nu.as_deref() != updated.as_deref() {
            update.execute(rusqlite::params![rowid, nc, nu])?;
            changed += 1;
        }
    }
    if changed > 0 {
        tracing::info!("v11 migration normalized timestamps on {changed} entity rows");
    }
    Ok(())
}

/// v12 adds `file_index_state` — per-file records of what content was
/// actually indexed (sha256 + stat metadata). Git diff compares the
/// working tree against the baseline commit, but the baseline says
/// what was committed, not what was indexed: modify-then-revert
/// produces an empty diff while the index carries intermediate
/// content. This table is the content-aware half of change detection.
pub(super) fn migrate_v12(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS file_index_state (
            path TEXT PRIMARY KEY,
            sha256 TEXT NOT NULL,
            size INTEGER NOT NULL,
            mtime_nanos INTEGER NOT NULL
        );
        "#,
    )?;
    Ok(())
}

/// v13 records embedding-model provenance per vector space. Without
/// it, a same-dimension model switch leaves foreign vectors in the
/// tables and semantic search silently compares across incompatible
/// spaces.
pub(super) fn migrate_v13(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS embedding_provenance (
            space TEXT PRIMARY KEY,
            model_id TEXT NOT NULL
        );
        "#,
    )?;
    Ok(())
}

/// v14 hardens embedding provenance. v13 created the provenance table
/// empty and the first store stamped the current model unconditionally
/// — falsely blessing legacy vectors of unknown origin. Any space that
/// has vectors but no provenance row is foreign by definition: wipe it
/// so mixed-space similarity can never be computed. The content-hash
/// side table records which bytes each vector was computed from, so a
/// failed or skipped re-embed no longer leaves a stale vector
/// permanently authoritative.
pub(super) fn migrate_v14(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        r#"
        DELETE FROM knowledge_embeddings
         WHERE NOT EXISTS (
             SELECT 1 FROM embedding_provenance WHERE space = 'knowledge'
         );
        DELETE FROM code_embeddings
         WHERE NOT EXISTS (
             SELECT 1 FROM embedding_provenance WHERE space = 'code'
         );
        DELETE FROM vec_rowid
         WHERE (space = 'knowledge' AND NOT EXISTS (
             SELECT 1 FROM embedding_provenance WHERE space = 'knowledge'
         ))
            OR (space = 'code' AND NOT EXISTS (
             SELECT 1 FROM embedding_provenance WHERE space = 'code'
         ));
        CREATE TABLE IF NOT EXISTS embedding_content_hash (
            space TEXT NOT NULL,
            entity_id TEXT NOT NULL,
            content_hash TEXT NOT NULL,
            PRIMARY KEY (space, entity_id)
        );
        "#,
    )?;
    Ok(())
}
