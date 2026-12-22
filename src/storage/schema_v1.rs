//! Initial schema (v1) — all tables, indexes, FTS5 triggers.
//! Extracted from migrations.rs: the initial DDL is the single
//! largest migration blob and never changes once shipped.

use rusqlite::Connection;

use super::StorageError;

/// Migration v1: initial schema — all tables, indexes, FTS5 triggers.
pub(super) fn migrate_v1(conn: &Connection, embedding_dim: usize) -> Result<(), StorageError> {
    // --- Entities table ---
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS entities (
            id           TEXT PRIMARY KEY,
            type         TEXT NOT NULL,
            title        TEXT,
            content      TEXT NOT NULL,
            properties   TEXT DEFAULT '{}',
            file_path    TEXT,
            status       TEXT DEFAULT 'active',
            content_hash TEXT,
            created_at   TEXT NOT NULL,
            updated_at   TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_entities_type      ON entities(type);
        CREATE INDEX IF NOT EXISTS idx_entities_status    ON entities(status);
        CREATE INDEX IF NOT EXISTS idx_entities_file_path ON entities(file_path);
        "#,
    )?;

    // --- FTS5 external content table ---
    conn.execute_batch(
        r#"
        CREATE VIRTUAL TABLE IF NOT EXISTS entities_fts USING fts5(
            title,
            content,
            content='entities',
            content_rowid='rowid',
            tokenize='porter unicode61'
        );
        "#,
    )?;

    // --- FTS5 sync triggers ---
    conn.execute_batch(
        r#"
        CREATE TRIGGER IF NOT EXISTS entities_fts_ai AFTER INSERT ON entities BEGIN
            INSERT INTO entities_fts(rowid, title, content)
            VALUES (new.rowid, new.title, new.content);
        END;

        CREATE TRIGGER IF NOT EXISTS entities_fts_ad AFTER DELETE ON entities BEGIN
            INSERT INTO entities_fts(entities_fts, rowid, title, content)
            VALUES('delete', old.rowid, old.title, old.content);
        END;

        CREATE TRIGGER IF NOT EXISTS entities_fts_au AFTER UPDATE ON entities BEGIN
            INSERT INTO entities_fts(entities_fts, rowid, title, content)
            VALUES('delete', old.rowid, old.title, old.content);
            INSERT INTO entities_fts(rowid, title, content)
            VALUES (new.rowid, new.title, new.content);
        END;
        "#,
    )?;

    // --- Edges table ---
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS edges (
            source_id   TEXT NOT NULL REFERENCES entities(id),
            target_id   TEXT NOT NULL REFERENCES entities(id),
            edge_type   TEXT NOT NULL,
            weight      REAL DEFAULT 1.0,
            created_at  TEXT NOT NULL,
            PRIMARY KEY (source_id, target_id, edge_type)
        );

        CREATE INDEX IF NOT EXISTS idx_edges_source ON edges(source_id, edge_type);
        CREATE INDEX IF NOT EXISTS idx_edges_target ON edges(target_id, edge_type);
        "#,
    )?;

    // --- Embeddings (separate vec0 tables for code and knowledge) ---
    // Code and knowledge entities use different embedding models with
    // incompatible vector spaces even at the same dimensionality. Separate
    // tables ensure KNN only compares vectors within the same space.
    let code_vec0 = format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS code_embeddings USING vec0(\n            embedding FLOAT[{}],\n            entity_id TEXT\n        );",
        embedding_dim
    );
    conn.execute_batch(&code_vec0)?;

    let knowledge_vec0 = format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS knowledge_embeddings USING vec0(\n            embedding FLOAT[{}],\n            entity_id TEXT\n        );",
        embedding_dim
    );
    conn.execute_batch(&knowledge_vec0)?;

    // --- Events table ---
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS events (
            id          INTEGER PRIMARY KEY,
            event_type  TEXT NOT NULL,
            entity_id   TEXT REFERENCES entities(id),
            payload     TEXT DEFAULT '{}',
            created_at  TEXT NOT NULL
        );

        CREATE INDEX IF NOT EXISTS idx_events_type   ON events(event_type);
        CREATE INDEX IF NOT EXISTS idx_events_entity ON events(entity_id);
        "#,
    )?;

    // --- Entity access tracking (derived, not in canonical files) ---
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS entity_access (
            entity_id    TEXT PRIMARY KEY REFERENCES entities(id),
            access_count INTEGER DEFAULT 0,
            last_accessed TEXT
        );
        "#,
    )?;

    Ok(())
}
