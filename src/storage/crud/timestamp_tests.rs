//! Timestamp normalization regression tests for the entity write
//! funnel — mixed RFC 3339 offsets must not survive into storage.

use super::super::ensure_vec_extension;
use super::super::schema::run_migrations;
use super::*;

use rusqlite::Connection;

fn setup() -> Connection {
    ensure_vec_extension();
    let conn = Connection::open_in_memory().unwrap();
    run_migrations(&conn, 768).unwrap();
    conn
}

#[test]
fn insert_normalizes_mixed_offset_timestamps_to_canonical_utc() {
    // Entity timestamps arrive as arbitrary valid RFC 3339 from
    // canonical files. Stored verbatim, mixed offsets corrupt every
    // lexicographic ORDER BY in the query layer. The DB funnel
    // normalizes to fixed-width UTC, where string order is instant
    // order.
    let conn = setup();
    let mut entity = Entity::new("uuid-ts", "observation", "T", "C");
    entity.created_at = "2026-10-13T00:00:00+03:00".to_string();
    entity.updated_at = "2026-10-12T22:30:00.5Z".to_string();
    insert_entity(&conn, &entity).unwrap();

    let fetched = get_entity(&conn, "uuid-ts").unwrap();
    assert_eq!(fetched.created_at, "2026-10-12T21:00:00.000000Z");
    assert_eq!(fetched.updated_at, "2026-10-12T22:30:00.500000Z");
}

#[test]
fn normalized_timestamps_order_as_instants_in_sql() {
    // The audit's inversion case: the +03:00 row is the earlier instant
    // but sorts after the Z row lexicographically in raw form.
    let conn = setup();
    let mut earlier = Entity::new("uuid-early", "observation", "T", "C");
    earlier.created_at = "2026-10-13T00:00:00+03:00".to_string(); // 21:00 UTC
    earlier.updated_at = earlier.created_at.clone();
    insert_entity(&conn, &earlier).unwrap();
    let mut later = Entity::new("uuid-late", "observation", "T", "C");
    later.created_at = "2026-10-12T22:30:00Z".to_string(); // 22:30 UTC
    later.updated_at = later.created_at.clone();
    insert_entity(&conn, &later).unwrap();

    let first: String = conn
        .query_row(
            "SELECT id FROM entities ORDER BY created_at DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(first, "uuid-late", "later instant must sort first");
}
