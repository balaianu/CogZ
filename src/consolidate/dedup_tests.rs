//! Tests for duplicate detection.

use super::*;
use crate::storage::crud::{Entity, insert_entity};
use crate::storage::ensure_vec_extension;
use crate::storage::schema::run_migrations;

fn setup() -> Connection {
    ensure_vec_extension();
    let conn = Connection::open_in_memory().unwrap();
    run_migrations(&conn, 768).unwrap();
    conn
}

fn config() -> ConsolidationConfig {
    ConsolidationConfig {
        dedup_threshold: 0.85,
        title_match_threshold: 0.85,
        contradiction_check: true,
        promotion_threshold: 3,
        contradiction_threshold: 0.70,
        contradiction_cosine_threshold: 0.85,
        contradiction_length_ratio: 5.0,
        dedup_nli_threshold: 0.85,
    }
}

#[test]
fn exact_title_match_detected() {
    let conn = setup();
    insert_entity(
        &conn,
        &Entity::new("u1", "observation", "FTS5 ranking bug", "content"),
    )
    .unwrap();
    insert_entity(
        &conn,
        &Entity::new("u2", "observation", "FTS5 ranking bug", "content"),
    )
    .unwrap();

    let result = check_duplicate(
        &conn,
        "u2",
        "FTS5 ranking bug",
        "observation",
        None,
        &config(),
    );
    let warning = result.duplicate_warning.expect("should detect duplicate");
    assert_eq!(warning.existing_id, "u1");
    assert_eq!(warning.title_match, "exact");
    assert_eq!(warning.similarity, 1.0);
}

#[test]
fn case_insensitive_title_match() {
    let conn = setup();
    insert_entity(
        &conn,
        &Entity::new("u1", "knowledge", "Search Architecture", "c"),
    )
    .unwrap();
    insert_entity(
        &conn,
        &Entity::new("u2", "knowledge", "search architecture", "c"),
    )
    .unwrap();

    let result = check_duplicate(
        &conn,
        "u2",
        "search architecture",
        "knowledge",
        None,
        &config(),
    );
    assert!(result.duplicate_warning.is_some());
    assert_eq!(result.duplicate_warning.unwrap().title_match, "exact");
}

#[test]
fn fuzzy_title_match_detected() {
    let conn = setup();
    insert_entity(
        &conn,
        &Entity::new("u1", "rule", "Use parameterized queries", "c"),
    )
    .unwrap();

    // Different punctuation/case, same normalized form
    let result = check_duplicate(
        &conn,
        "u2",
        "use-parameterized queries!",
        "rule",
        None,
        &config(),
    );
    assert!(result.duplicate_warning.is_some());
    assert_eq!(result.duplicate_warning.unwrap().title_match, "fuzzy");
}

#[test]
fn no_duplicate_when_titles_differ() {
    let conn = setup();
    insert_entity(
        &conn,
        &Entity::new("u1", "observation", "Bug in search", "c"),
    )
    .unwrap();

    let result = check_duplicate(
        &conn,
        "u2",
        "Feature request: dark mode",
        "observation",
        None,
        &config(),
    );
    assert!(result.duplicate_warning.is_none());
    assert!(!result.dedup_flagged);
}

#[test]
fn skips_self_in_title_match() {
    let conn = setup();
    insert_entity(&conn, &Entity::new("u1", "observation", "Same title", "c")).unwrap();

    let result = check_duplicate(&conn, "u1", "Same title", "observation", None, &config());
    assert!(result.duplicate_warning.is_none());
}

#[test]
fn embedding_similarity_flagged() {
    let conn = setup();
    insert_entity(&conn, &Entity::new("u1", "observation", "A", "c")).unwrap();
    insert_entity(&conn, &Entity::new("u2", "observation", "B", "c")).unwrap();

    // Identical embeddings → distance ~0 → similarity ~1.0
    let embedding = vec![0.1_f32; 768];
    crate::storage::embeddings::insert_embedding(&conn, "u1", "observation", &embedding).unwrap();

    let result = check_duplicate(&conn, "u2", "B", "observation", Some(&embedding), &config());
    assert!(result.dedup_flagged);
    assert!(result.duplicate_warning.is_some());
}

#[test]
fn no_embedding_check_without_embedding() {
    let conn = setup();
    insert_entity(&conn, &Entity::new("u1", "observation", "A", "c")).unwrap();

    let result = check_duplicate(
        &conn,
        "u2",
        "Different title",
        "observation",
        None,
        &config(),
    );
    assert!(!result.dedup_flagged);
    assert!(result.duplicate_warning.is_none());
}

#[test]
fn normalize_title_strips_punctuation() {
    assert_eq!(
        normalize_title("Use-Parameterized Queries!"),
        "use parameterized queries"
    );
    assert_eq!(normalize_title("FTS5: Ranking Bug"), "fts5 ranking bug");
    assert_eq!(normalize_title("  multiple   spaces  "), "multiple spaces");
}

#[test]
fn nli_confirms_identical_texts_as_duplicate() {
    use crate::embed::MockNliModel;
    assert!(confirm_duplicate_nli(
        Some(&MockNliModel),
        "The bug is in search",
        "The bug is in search",
        0.85,
    ));
}

#[test]
fn nli_rejects_unrelated_texts_as_duplicate() {
    use crate::embed::MockNliModel;
    assert!(!confirm_duplicate_nli(
        Some(&MockNliModel),
        "The bug is in search",
        "The config file is missing",
        0.85,
    ));
}

#[test]
fn nli_rejects_contradiction_as_duplicate() {
    use crate::embed::MockNliModel;
    assert!(!confirm_duplicate_nli(
        Some(&MockNliModel),
        "The bug is in search",
        "The bug is not in search",
        0.85,
    ));
}

#[test]
fn nli_dedup_without_model_returns_false() {
    assert!(!confirm_duplicate_nli(None, "same text", "same text", 0.85,));
}

#[test]
fn rejected_match_warns_without_flagging_duplicate() {
    let conn = setup();
    insert_entity(
        &conn,
        &Entity::new("r1", "observation", "Config lives in toml", "c"),
    )
    .unwrap();
    crate::storage::crud::update_status(&conn, "r1", "rejected").unwrap();

    let result = check_duplicate(
        &conn,
        "u9",
        "Config lives in toml",
        "observation",
        None,
        &config(),
    );
    // A rejected twin is evidence, not a duplicate: no flag, no
    // duplicate warning — but the match is surfaced.
    assert!(!result.dedup_flagged);
    assert!(result.duplicate_warning.is_none());
    let m = result.rejected_match.expect("rejected twin should surface");
    assert_eq!(m.existing_id, "r1");
    assert_eq!(m.title_match, "exact");
}

#[test]
fn rejected_match_carries_reason() {
    let conn = setup();
    insert_entity(
        &conn,
        &Entity::new("r1", "observation", "Config lives in toml", "c"),
    )
    .unwrap();
    conn.execute(
        "UPDATE entities SET status = 'rejected', properties = json_set(properties, '$.rejected_reason', 'measured wrong') WHERE id = 'r1'",
        [],
    )
    .unwrap();

    let result = check_duplicate(
        &conn,
        "u9",
        "Config lives in toml",
        "observation",
        None,
        &config(),
    );
    let m = result.rejected_match.unwrap();
    assert_eq!(m.rejected_reason.as_deref(), Some("measured wrong"));
}

#[test]
fn no_rejected_match_without_rejected_entities() {
    let conn = setup();
    insert_entity(&conn, &Entity::new("a1", "observation", "Some claim", "c")).unwrap();

    let result = check_duplicate(&conn, "u9", "Some claim", "observation", None, &config());
    assert!(result.rejected_match.is_none());
}

/// The candidate cap silently missed duplicates of anything past it:
/// with >100 active entities, a duplicate of an older one was never
/// detected. Teeth: at cap 100 the target below (position 150 by
/// recency) is invisible; the raised cap covers it. Entities share
/// updated_at granularity, so insertion order is made distinct by
/// direct timestamp updates.
#[test]
fn duplicate_detected_beyond_old_cap() {
    let conn = setup();
    // The duplicate target is inserted FIRST, making it the oldest —
    // exactly what the recency-ordered cap truncates away first.
    insert_entity(
        &conn,
        &Entity::new("ancient", "observation", "Oldest known issue", "content"),
    )
    .unwrap();
    for i in 0..150 {
        insert_entity(
            &conn,
            &Entity::new(
                &format!("filler-{i}"),
                "observation",
                &format!("Filler topic number {i}"),
                "content",
            ),
        )
        .unwrap();
    }
    // Distinct recency ordering: fillers newer than the target.
    conn.execute(
        "UPDATE entities SET updated_at = datetime('now', '+1 hour') WHERE id LIKE 'filler-%'",
        [],
    )
    .unwrap();

    let result = check_duplicate(
        &conn,
        "new-id",
        "Oldest known issue",
        "observation",
        None,
        &config(),
    );
    assert!(
        result.duplicate_warning.is_some(),
        "duplicate of entity past the old 100-cap must be detected"
    );
}

#[test]
fn exact_title_detected_beyond_candidate_cap() {
    // The fuzzy/embedding scan is capped at 2000 candidates ordered by
    // recency — without the uncapped exact pre-check, a verbatim
    // duplicate of an older entity is silently missed. Insert the
    // original first, then 2100 newer fillers to push it past the cap.
    let conn = setup();
    insert_entity(
        &conn,
        &Entity::new("old-dup", "observation", "cap probe title", "content"),
    )
    .unwrap();
    conn.execute(
        "UPDATE entities SET updated_at = '2020-01-01T00:00:00.000000Z' WHERE id = 'old-dup'",
        [],
    )
    .unwrap();
    for i in 0..2100 {
        insert_entity(
            &conn,
            &Entity::new(
                &format!("filler-{i}"),
                "observation",
                &format!("filler title {i}"),
                "filler",
            ),
        )
        .unwrap();
    }
    conn.execute(
        "UPDATE entities SET updated_at = '2026-06-01T00:00:00.000000Z' WHERE id LIKE 'filler-%'",
        [],
    )
    .unwrap();

    let result = check_duplicate(
        &conn,
        "new-entity",
        "cap probe title",
        "observation",
        None,
        &config(),
    );
    assert!(
        result.duplicate_warning.is_some(),
        "exact duplicate beyond the candidate cap must still be detected"
    );
    let w = result.duplicate_warning.unwrap();
    assert_eq!(w.existing_id, "old-dup");
    assert_eq!(w.title_match, "exact");
}
