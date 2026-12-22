//! Schema definitions, migrations, and version tracking.

use rusqlite::Connection;

use super::StorageError;
use super::schema_v1;
use super::{migrations, migrations_vec};

/// Current schema version. Increment when migrations are added.
/// Stored in `PRAGMA user_version`.
pub const SCHEMA_VERSION: u32 = 14;

/// Run all migrations to bring the database up to `SCHEMA_VERSION`.
///
/// Migrations are forward-only. On a fresh database, all tables are
/// created. On an existing database, only new migrations run.
///
/// `embedding_dim` is used for the vec0 virtual table dimension.
/// It must match the configured model dimension.
pub fn run_migrations(conn: &Connection, embedding_dim: usize) -> Result<(), StorageError> {
    // Connection-scoped functions the query layer relies on. Registered
    // before the version check — an already-current DB still needs them.
    crate::storage::register_functions(conn)?;

    // Migrations run inside one IMMEDIATE transaction: the write lock
    // is taken before `user_version` is read, so a second opener can't
    // race the version check, and a failed migration rolls back fully
    // instead of leaving half-applied DDL with the old version stamp.
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let result = migrate_inner(conn, embedding_dim);
    match result {
        Ok(()) => {
            conn.execute_batch("COMMIT")?;
            Ok(())
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

fn migrate_inner(conn: &Connection, embedding_dim: usize) -> Result<(), StorageError> {
    let current: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;

    if current >= SCHEMA_VERSION {
        return Ok(());
    }

    if current < 1 {
        schema_v1::migrate_v1(conn, embedding_dim)?;
    }

    if current < 2 {
        migrations::migrate_v2(conn)?;
    }

    if current < 3 {
        migrations::migrate_v3(conn, embedding_dim)?;
    }

    if current < 4 {
        migrations::migrate_v4(conn)?;
    }

    if current < 5 {
        migrations::migrate_v5(conn)?;
    }

    if current < 6 {
        migrations::migrate_v6(conn)?;
    }

    if current < 7 {
        migrations::migrate_v7(conn)?;
    }

    if current < 8 {
        migrations::migrate_v8(conn)?;
    }

    if current < 9 {
        migrations::migrate_v9(conn)?;
    }

    if current < 10 {
        migrations_vec::migrate_v10(conn)?;
    }

    if current < 11 {
        migrations_vec::migrate_v11(conn)?;
    }

    if current < 12 {
        migrations_vec::migrate_v12(conn)?;
    }
    if current < 13 {
        migrations_vec::migrate_v13(conn)?;
    }
    if current < 14 {
        migrations_vec::migrate_v14(conn)?;
    }

    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

/// Verify the database schema version matches what the binary expects.
pub fn check_version(conn: &Connection) -> Result<(), StorageError> {
    let current: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current != SCHEMA_VERSION {
        return Err(StorageError::SchemaVersionMismatch {
            db: current,
            expected: SCHEMA_VERSION,
        });
    }
    Ok(())
}

#[cfg(test)]
#[path = "schema_tests.rs"]
mod tests;
