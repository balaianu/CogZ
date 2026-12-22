//! Provenance and freshness regression tests for vector storage:
//! v14's foreign-vector wipe, the read-side provenance gate, and the
//! content-hash heal expansion.

use super::super::crud::{Entity, insert_entity};
use super::super::ensure_vec_extension;
use super::super::schema::run_migrations;
use super::*;

fn setup() -> Connection {
    ensure_vec_extension();
    let conn = Connection::open_in_memory().unwrap();
    run_migrations(&conn, 768).unwrap();
    conn
}

fn insert_active(conn: &Connection, id: &str, hash: &str) {
    let mut e = Entity::new(id, "observation", "t", "content");
    e.content_hash = Some(hash.to_string());
    insert_entity(conn, &e).unwrap();
}

#[test]
fn v14_wipes_vectors_lacking_provenance() {
    let conn = setup();
    insert_active(&conn, "u1", "h1");
    insert_embedding(&conn, "u1", "observation", &[0.1_f32; 768]).unwrap();
    // Simulate the v13 blessing hole: a vector exists with no
    // provenance row at all.
    assert!(conn.execute("DELETE FROM embedding_provenance", []).is_ok());
    assert!(get_embedding(&conn, "u1").unwrap().is_some());

    crate::storage::migrations_vec::migrate_v14(&conn).unwrap();

    assert!(
        get_embedding(&conn, "u1").unwrap().is_none(),
        "vectors without provenance are foreign by definition — wiped"
    );
}

#[test]
fn v14_keeps_vectors_with_provenance() {
    let conn = setup();
    insert_active(&conn, "u1", "h1");
    insert_embedding(&conn, "u1", "observation", &[0.1_f32; 768]).unwrap();
    conn.execute(
        "INSERT INTO embedding_provenance (space, model_id) VALUES ('knowledge', 'bge-base')",
        [],
    )
    .unwrap();

    crate::storage::migrations_vec::migrate_v14(&conn).unwrap();

    assert!(get_embedding(&conn, "u1").unwrap().is_some());
}

#[test]
fn provenance_gate_matches_only_the_same_model() {
    let conn = setup();
    // No row: empty space — nothing foreign to compare against.
    assert!(space_provenance_matches(
        &conn,
        EmbeddingSpace::Knowledge,
        "any-model"
    ));
    conn.execute(
        "INSERT INTO embedding_provenance (space, model_id) VALUES ('knowledge', 'model-a')",
        [],
    )
    .unwrap();
    assert!(space_provenance_matches(
        &conn,
        EmbeddingSpace::Knowledge,
        "model-a"
    ));
    assert!(!space_provenance_matches(
        &conn,
        EmbeddingSpace::Knowledge,
        "model-b"
    ));
}

#[test]
fn heal_set_includes_vectors_without_hash_rows() {
    let conn = setup();
    insert_active(&conn, "u1", "h1");
    insert_embedding(&conn, "u1", "observation", &[0.1_f32; 768]).unwrap();
    // A vector with no freshness evidence is re-embedded once so the
    // hash row materializes.
    let missing = ids_missing_embeddings(&conn, EmbeddingSpace::Knowledge).unwrap();
    assert!(missing.contains(&"u1".to_string()));
}

#[test]
fn heal_set_excludes_fresh_vectors() {
    let conn = setup();
    insert_active(&conn, "u1", "h1");
    insert_embedding(&conn, "u1", "observation", &[0.1_f32; 768]).unwrap();
    conn.execute(
        "INSERT INTO embedding_content_hash (space, entity_id, content_hash) VALUES ('knowledge', 'u1', 'h1')",
        [],
    )
    .unwrap();
    let missing = ids_missing_embeddings(&conn, EmbeddingSpace::Knowledge).unwrap();
    assert!(!missing.contains(&"u1".to_string()));
}

#[test]
fn heal_set_includes_hash_mismatched_vectors() {
    let conn = setup();
    insert_active(&conn, "u1", "h2-edited");
    insert_embedding(&conn, "u1", "observation", &[0.1_f32; 768]).unwrap();
    // The vector was computed from the pre-edit bytes.
    conn.execute(
        "INSERT INTO embedding_content_hash (space, entity_id, content_hash) VALUES ('knowledge', 'u1', 'h1-original')",
        [],
    )
    .unwrap();
    let missing = ids_missing_embeddings(&conn, EmbeddingSpace::Knowledge).unwrap();
    assert!(
        missing.contains(&"u1".to_string()),
        "a failed re-embed must not leave the old vector permanently authoritative"
    );
}
