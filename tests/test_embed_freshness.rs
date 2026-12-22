//! Regression tests for the embedding freshness guard: a vector
//! computed from stale content must never overwrite a fresh one.

use cogz::embed::{EmbeddingCache, MockEmbeddingModel};
use cogz::files::embed_sync::{embed_entities, store_embeddings};
use cogz::storage::{self, crud::Entity};

fn setup(dir: &std::path::Path) -> storage::Storage {
    storage::Storage::open(&dir.join(".cogz/cogz.db"), 768).unwrap()
}

fn insert_with_hash(conn: &rusqlite::Connection, id: &str, content: &str, hash: &str) {
    let mut e = Entity::new(id, "knowledge", "T", content);
    e.content_hash = Some(hash.to_string());
    storage::crud::insert_entity(conn, &e).unwrap();
}

#[test]
fn stale_embedding_does_not_overwrite_fresh_content() {
    let dir = tempfile::tempdir().unwrap();
    let storage = setup(dir.path());
    let mut conn = storage.conn();
    let model = MockEmbeddingModel::new();
    let cache = EmbeddingCache::new();

    insert_with_hash(&conn, "e1", "original content", "hash-v1");

    // Embed v1 content, pinned to hash-v1 — the baseline write lands.
    let mut entity = storage::crud::get_entity(&conn, "e1").unwrap();
    let stored = store_embeddings(
        &mut conn,
        &embed_entities(&model, &cache, &[entity.clone()]),
        "test-model",
    );
    assert_eq!(stored, 1);
    let v1_vec = storage::embeddings::get_embedding(&conn, "e1")
        .unwrap()
        .unwrap();

    // Content advances to v2 while the v1 embedding is in flight.
    entity.content = "rewritten content".to_string();
    entity.content_hash = Some("hash-v2".to_string());
    storage::crud::update_entity(&conn, &entity).unwrap();

    // The stale v1 embedding arrives late — it must be skipped, and
    // the previously stored vector must survive untouched.
    let stale = embed_entities(
        &model,
        &cache,
        &[{
            let mut e = entity.clone();
            e.content = "original content".to_string();
            e.content_hash = Some("hash-v1".to_string());
            e
        }],
    );
    assert_eq!(store_embeddings(&mut conn, &stale, "test-model"), 0);
    assert_eq!(
        storage::embeddings::get_embedding(&conn, "e1")
            .unwrap()
            .unwrap(),
        v1_vec,
        "stale write must not replace the existing vector"
    );

    // A correctly pinned write for the current content still lands.
    let fresh = embed_entities(&model, &cache, &[entity]);
    assert_eq!(store_embeddings(&mut conn, &fresh, "test-model"), 1);
}

#[test]
fn embedding_for_deleted_entity_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let storage = setup(dir.path());
    let mut conn = storage.conn();
    let model = MockEmbeddingModel::new();
    let cache = EmbeddingCache::new();

    insert_with_hash(&conn, "e1", "content", "hash-v1");
    let entity = storage::crud::get_entity(&conn, "e1").unwrap();
    let pinned = embed_entities(&model, &cache, &[entity]);
    storage::crud::delete_entity(&conn, "e1").unwrap();

    assert_eq!(store_embeddings(&mut conn, &pinned, "test-model"), 0);
    assert_eq!(storage::embeddings::count_embeddings(&conn).unwrap(), 0);
}
