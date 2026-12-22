//! Regression tests for content-hash compare-and-set on entity update:
//! a writer holding a stale snapshot must not clobber a concurrent
//! writer's newer state.

use cogz::storage::{self, crud::Entity};

fn setup(dir: &std::path::Path) -> storage::Storage {
    storage::Storage::open(&dir.join(".cogz/cogz.db"), 768).unwrap()
}

fn insert_with_hash(conn: &rusqlite::Connection, id: &str, content: &str, hash: &str) {
    let mut e = Entity::new(id, "observation", "T", content);
    e.content_hash = Some(hash.to_string());
    storage::crud::insert_entity(conn, &e).unwrap();
}

#[test]
fn update_with_matching_hash_lands() {
    let dir = tempfile::tempdir().unwrap();
    let storage = setup(dir.path());
    let conn = storage.conn();

    insert_with_hash(&conn, "e1", "v1", "hash-v1");
    let mut updated = storage::crud::get_entity(&conn, "e1").unwrap();
    updated.content = "v2".to_string();
    updated.content_hash = Some("hash-v2".to_string());

    assert!(
        storage::crud::update_entity_if_hash(&conn, &updated, Some("hash-v1")).unwrap(),
        "matching snapshot hash must allow the write"
    );
    assert_eq!(
        storage::crud::get_entity(&conn, "e1").unwrap().content,
        "v2"
    );
}

#[test]
fn update_with_stale_hash_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let storage = setup(dir.path());
    let conn = storage.conn();

    insert_with_hash(&conn, "e1", "v1", "hash-v1");

    // A concurrent writer advances the entity first.
    let mut competitor = storage::crud::get_entity(&conn, "e1").unwrap();
    competitor.content = "competitor".to_string();
    competitor.content_hash = Some("hash-v2".to_string());
    storage::crud::update_entity(&conn, &competitor).unwrap();

    // Our snapshot still expects hash-v1 — the write must not land,
    // and the competitor's state must survive untouched.
    let mut stale = competitor.clone();
    stale.content = "stale".to_string();
    stale.content_hash = Some("hash-v1b".to_string());
    assert!(
        !storage::crud::update_entity_if_hash(&conn, &stale, Some("hash-v1")).unwrap(),
        "stale snapshot must be rejected"
    );
    let current = storage::crud::get_entity(&conn, "e1").unwrap();
    assert_eq!(current.content, "competitor");
    assert_eq!(current.content_hash.as_deref(), Some("hash-v2"));
}
