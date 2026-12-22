//! Integration tests for embedding integration with file sync.
//!
//! Tests that the sync pipeline correctly embeds entities using the
//! mock model, stores vectors in vec0, and degrades gracefully when
//! the model is unavailable.

use std::fs;

use cogz::embed::{EmbeddingCache, EmbeddingModel, MockEmbeddingModel};
use cogz::files::embed_sync::{embed_entities, store_embeddings};
use cogz::storage::{self, crud::Entity};

fn setup_storage(dir: &std::path::Path) -> storage::Storage {
    let db_path = dir.join(".cogz/cogz.db");
    storage::Storage::open(&db_path, 768).unwrap()
}

fn make_entity(id: &str, etype: &str, title: &str, content: &str) -> Entity {
    let mut e = Entity::new(id, etype, title, content);
    // Production rows always carry a content hash — file sync computes
    // one on every write. A hashless row is a test artifact no
    // production path creates, and the embedding freshness machinery
    // is defined in terms of these hashes.
    e.content_hash = Some(cogz::files::content_hash(content));
    e
}

/// Embed entities and store their vectors in one step. Convenience
/// for tests that don't need to test the split-phase flow.
fn embed_and_store(
    conn: &mut rusqlite::Connection,
    model: &dyn EmbeddingModel,
    cache: &EmbeddingCache,
    entities: &[Entity],
) -> usize {
    let embeddings = embed_entities(model, cache, entities);
    store_embeddings(conn, &embeddings, "mock-model")
}

#[test]
fn embed_entities_stores_vectors() {
    let dir = tempfile::tempdir().unwrap();
    let storage = setup_storage(dir.path());
    let mut conn = storage.conn();

    let e1 = make_entity("entity-1", "observation", "Test A", "content A");
    let e2 = make_entity("entity-2", "knowledge", "Test B", "content B");
    storage::crud::insert_entity(&conn, &e1).unwrap();
    storage::crud::insert_entity(&conn, &e2).unwrap();

    let model = MockEmbeddingModel::new();
    let cache = EmbeddingCache::new();

    let embedded = embed_and_store(&mut conn, &model, &cache, &[e1, e2]);

    assert_eq!(embedded, 2);
    assert_eq!(storage::embeddings::count_embeddings(&conn).unwrap(), 2);
}

#[test]
fn embed_entities_skips_when_model_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let storage = setup_storage(dir.path());
    let conn = storage.conn();

    let entity = make_entity("entity-1", "observation", "Test", "content");
    storage::crud::insert_entity(&conn, &entity).unwrap();

    let models_dir = dir.path().join("models");
    let model =
        cogz::embed::OnnxEmbeddingModel::new(cogz::embed::ModelType::Knowledge, &models_dir, 768);

    let cache = EmbeddingCache::new();
    let embeddings = embed_entities(&model, &cache, &[entity]);

    assert!(embeddings.is_empty());
    assert_eq!(storage::embeddings::count_embeddings(&conn).unwrap(), 0);
}

#[test]
fn embed_entities_uses_cache_on_second_call() {
    let dir = tempfile::tempdir().unwrap();
    let storage = setup_storage(dir.path());
    let mut conn = storage.conn();

    let entity = make_entity("entity-1", "observation", "Test", "content");
    storage::crud::insert_entity(&conn, &entity).unwrap();

    let model = MockEmbeddingModel::new();
    let cache = EmbeddingCache::new();

    let embeddings1 = embed_entities(&model, &cache, std::slice::from_ref(&entity));
    store_embeddings(&mut conn, &embeddings1, "mock-model");
    assert_eq!(cache.misses(), 1);
    assert_eq!(cache.hits(), 0);

    storage::embeddings::delete_embedding(&conn, "entity-1").unwrap();
    assert_eq!(storage::embeddings::count_embeddings(&conn).unwrap(), 0);

    let embeddings2 = embed_entities(&model, &cache, std::slice::from_ref(&entity));
    store_embeddings(&mut conn, &embeddings2, "mock-model");
    assert_eq!(cache.hits(), 1);
    assert_eq!(cache.misses(), 1);
    assert_eq!(storage::embeddings::count_embeddings(&conn).unwrap(), 1);
}

#[test]
fn embed_entities_handles_empty_list() {
    let model = MockEmbeddingModel::new();
    let cache = EmbeddingCache::new();

    let embeddings = embed_entities(&model, &cache, &[]);
    assert!(embeddings.is_empty());
}

#[test]
fn store_embeddings_replaces_existing() {
    let dir = tempfile::tempdir().unwrap();
    let storage = setup_storage(dir.path());
    let mut conn = storage.conn();

    let entity = make_entity("entity-1", "knowledge", "Test", "content");
    storage::crud::insert_entity(&conn, &entity).unwrap();

    let dummy = vec![0.5_f32; 768];
    storage::embeddings::insert_embedding(&conn, "entity-1", "knowledge", &dummy).unwrap();
    assert_eq!(storage::embeddings::count_embeddings(&conn).unwrap(), 1);

    let model = MockEmbeddingModel::new();
    let cache = EmbeddingCache::new();
    let embeddings = embed_entities(&model, &cache, &[entity]);
    let stored = store_embeddings(&mut conn, &embeddings, "mock-model");

    assert_eq!(stored, 1);
    assert_eq!(storage::embeddings::count_embeddings(&conn).unwrap(), 1);

    let results = storage::embeddings::knn_search(
        &conn,
        storage::embeddings::EmbeddingSpace::Knowledge,
        &dummy,
        1,
    )
    .unwrap();
    assert!(!results.is_empty());
    assert!(results[0].1 > 0.01);
}

#[test]
fn full_sync_with_mock_embedding() {
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    fs::create_dir_all(cogz_dir.join("observations")).unwrap();
    fs::create_dir_all(cogz_dir.join("rules")).unwrap();
    fs::create_dir_all(cogz_dir.join("knowledge")).unwrap();

    let config = cogz::config::default_toml("test-project");
    fs::write(cogz_dir.join("config.toml"), config).unwrap();

    let obs_content = "---\nid: 550e8400-e29b-41d4-a716-446655440000\ntitle: Test Observation\ntype: observation\nstatus: active\ncreated_at: 2025-01-01T00:00:00Z\nupdated_at: 2025-01-01T00:00:00Z\n---\n\nThis is a test observation about Rust.\n";
    fs::write(cogz_dir.join("observations/test-obs.md"), obs_content).unwrap();

    let db_path = dir.path().join(".cogz/cogz.db");
    let storage = storage::Storage::open(&db_path, 768).unwrap();
    let result = cogz::files::sync_all(&storage, &cogz_dir);

    assert_eq!(result.created, 1);
    assert_eq!(result.synced_entity_ids.len(), 1);

    let mut conn = storage.conn();
    let entity_id = &result.synced_entity_ids[0];
    let entity = storage::crud::get_entity(&conn, entity_id).unwrap();

    let model = MockEmbeddingModel::new();
    let cache = EmbeddingCache::new();
    let embedded = embed_and_store(&mut conn, &model, &cache, &[entity]);

    assert_eq!(embedded, 1);
    assert_eq!(storage::embeddings::count_embeddings(&conn).unwrap(), 1);

    let query = model
        .embed(&["This is a test observation about Rust."])
        .unwrap();
    let results = storage::embeddings::knn_search(
        &conn,
        storage::embeddings::EmbeddingSpace::Knowledge,
        &query[0],
        1,
    )
    .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, *entity_id);
}

#[test]
fn ids_missing_embeddings_finds_unembedded_searchable_entities() {
    use cogz::storage::embeddings::{EmbeddingSpace, ids_missing_embeddings};

    let dir = tempfile::tempdir().unwrap();
    let storage = setup_storage(dir.path());
    let mut conn = storage.conn();

    // Active knowledge + code entities with no vectors — must be found.
    for (id, ty) in [
        ("k1-0000-0000-0000-000000000001", "knowledge"),
        ("f1-0000-0000-0000-000000000001", "function"),
    ] {
        storage::crud::insert_entity(&conn, &make_entity(id, ty, "T", "body")).unwrap();
    }
    // Pruned + rejected tombstones — must NOT be found.
    for (id, ty, status) in [
        ("k2-0000-0000-0000-000000000001", "knowledge", "pruned"),
        ("o1-0000-0000-0000-000000000001", "observation", "rejected"),
    ] {
        let mut e = make_entity(id, ty, "T", "body");
        e.status = status.to_string();
        storage::crud::insert_entity(&conn, &e).unwrap();
    }
    // Stale entities are excluded from the heal set — flagged stales
    // keep whatever vector they had, tombstone stales never get one.
    // Verify reactivates → status becomes active → next index heals.
    let mut stale = make_entity("k3-0000-0000-0000-000000000001", "knowledge", "T", "body");
    stale.status = "stale".to_string();
    storage::crud::insert_entity(&conn, &stale).unwrap();

    let missing_k = ids_missing_embeddings(&conn, EmbeddingSpace::Knowledge).unwrap();
    let missing_c = ids_missing_embeddings(&conn, EmbeddingSpace::Code).unwrap();
    assert_eq!(
        missing_k,
        vec!["k1-0000-0000-0000-000000000001".to_string()]
    );
    assert_eq!(
        missing_c,
        vec!["f1-0000-0000-0000-000000000001".to_string()]
    );

    // Storing a vector removes the entity from the heal set.
    let model = MockEmbeddingModel::new();
    let cache = EmbeddingCache::new();
    let e = storage::crud::get_entity(&conn, "k1-0000-0000-0000-000000000001").unwrap();
    embed_and_store(&mut conn, &model, &cache, &[e]);
    let missing_k = ids_missing_embeddings(&conn, EmbeddingSpace::Knowledge).unwrap();
    assert!(missing_k.is_empty());
}
