//! Embedding-model provenance: vectors record which model produced
//! them, and a same-dimension model switch wipes the foreign space
//! so every entity re-embeds — mixing vector spaces silently corrupts
//! semantic search (C5).

use cogz::files::embed_sync::store_embeddings;
use cogz::storage::crud::{Entity, insert_entity};
use cogz::storage::{Storage, embeddings};

fn count_vectors(conn: &rusqlite::Connection, space_table: &str) -> i64 {
    conn.query_row(&format!("SELECT COUNT(*) FROM {space_table}"), [], |r| {
        r.get(0)
    })
    .unwrap()
}

fn provenance(conn: &rusqlite::Connection, space: &str) -> Option<String> {
    conn.query_row(
        "SELECT model_id FROM embedding_provenance WHERE space = ?1",
        [space],
        |r| r.get(0),
    )
    .ok()
}

/// Teeth: without provenance tracking there is no table to record
/// into and nothing wipes — the model-B vectors would pile in beside
/// model-A vectors in a mixed, meaningless space.
#[test]
fn model_switch_wipes_foreign_vectors_and_forces_reembed() {
    let storage = Storage::open_memory().unwrap();
    let mut conn = storage.conn();

    insert_entity(
        &conn,
        &Entity::new("o1", "observation", "one", "content one"),
    )
    .unwrap();
    insert_entity(
        &conn,
        &Entity::new("o2", "observation", "two", "content two"),
    )
    .unwrap();

    let emb = vec![0.1_f32; 768];
    let batch = vec![
        (
            "o1".to_string(),
            "observation".to_string(),
            String::new(),
            emb.clone(),
        ),
        (
            "o2".to_string(),
            "observation".to_string(),
            String::new(),
            emb.clone(),
        ),
    ];

    // First store with model A: both vectors land, provenance recorded.
    let stored = store_embeddings(&mut conn, &batch, "model-a");
    assert_eq!(stored, 2);
    assert_eq!(count_vectors(&conn, "knowledge_embeddings"), 2);
    assert_eq!(provenance(&conn, "knowledge").as_deref(), Some("model-a"));

    // Same model again: no wipe, count unchanged.
    let stored = store_embeddings(&mut conn, &batch, "model-a");
    assert_eq!(stored, 2);
    assert_eq!(count_vectors(&conn, "knowledge_embeddings"), 2);

    // Model switch, same dimension: the foreign space is wiped so
    // mixed-space similarity can never happen. Only the batch's own
    // vectors come back; everything else is now missing and will be
    // re-embedded by the next embed run.
    let one_only = vec![batch[0].clone()];
    let stored = store_embeddings(&mut conn, &one_only, "model-b");
    assert_eq!(stored, 1);
    assert_eq!(
        count_vectors(&conn, "knowledge_embeddings"),
        1,
        "foreign model-A vectors must be wiped on the switch"
    );
    assert_eq!(provenance(&conn, "knowledge").as_deref(), Some("model-b"));

    // The wiped entity is reported missing — the re-embed forcing
    // mechanism is the existing missing-embedding discovery.
    let missing =
        embeddings::ids_missing_embeddings(&conn, embeddings::EmbeddingSpace::Knowledge).unwrap();
    assert!(
        missing.iter().any(|id| id == "o2"),
        "wiped entities must surface as missing so they re-embed: {missing:?}"
    );
}

/// Spaces are independent: a knowledge-model switch must not wipe
/// code vectors produced by an unchanged code model.
#[test]
fn provenance_is_tracked_per_space() {
    let storage = Storage::open_memory().unwrap();
    let mut conn = storage.conn();

    insert_entity(&conn, &Entity::new("f1", "function", "f", "fn f() {}")).unwrap();
    insert_entity(&conn, &Entity::new("o1", "observation", "o", "content")).unwrap();

    let emb = vec![0.1_f32; 768];
    store_embeddings(
        &mut conn,
        &[(
            "f1".to_string(),
            "function".to_string(),
            String::new(),
            emb.clone(),
        )],
        "code-model-1",
    );
    store_embeddings(
        &mut conn,
        &[(
            "o1".to_string(),
            "observation".to_string(),
            String::new(),
            emb.clone(),
        )],
        "know-model-1",
    );
    assert_eq!(count_vectors(&conn, "code_embeddings"), 1);

    // Knowledge model switches; code does not.
    store_embeddings(
        &mut conn,
        &[(
            "o1".to_string(),
            "observation".to_string(),
            String::new(),
            emb.clone(),
        )],
        "know-model-2",
    );
    assert_eq!(
        count_vectors(&conn, "code_embeddings"),
        1,
        "code space must survive an unrelated knowledge-model switch"
    );
    assert_eq!(provenance(&conn, "code").as_deref(), Some("code-model-1"));
    assert_eq!(
        provenance(&conn, "knowledge").as_deref(),
        Some("know-model-2")
    );
}
