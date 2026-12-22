//! Tests for observation-to-rule promotion.

use super::*;
use crate::files::read_entity_file;
use crate::storage::crud::{Entity, insert_entity};
use crate::storage::edges::{Edge, insert_edge};
use crate::storage::ensure_vec_extension;
use rusqlite::Connection;

fn setup() -> crate::storage::Storage {
    ensure_vec_extension();
    crate::storage::Storage::open_memory().unwrap()
}

fn config(threshold: u32) -> ConsolidationConfig {
    ConsolidationConfig {
        dedup_threshold: 0.85,
        title_match_threshold: 0.85,
        contradiction_check: true,
        promotion_threshold: threshold,
        contradiction_threshold: 0.70,
        contradiction_cosine_threshold: 0.85,
        contradiction_length_ratio: 5.0,
        dedup_nli_threshold: 0.85,
    }
}

fn add_supports_edge(conn: &Connection, source: &str, target: &str) {
    insert_edge(
        conn,
        &Edge {
            source_id: source.to_string(),
            target_id: target.to_string(),
            edge_type: "supports".to_string(),
            weight: 1.0,
            created_at: crate::timestamps::now_rfc3339(),
        },
    )
    .unwrap();
}

#[test]
fn dry_run_reports_candidates_without_changes() {
    let storage = setup();
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();

    {
        let conn = storage.conn();
        insert_entity(
            &conn,
            &Entity::new("obs-1", "observation", "Obs 1", "content"),
        )
        .unwrap();
        for i in 2..=4 {
            insert_entity(
                &conn,
                &Entity::new(&format!("sup-{i}"), "observation", &format!("Sup {i}"), "c"),
            )
            .unwrap();
            add_supports_edge(&conn, &format!("sup-{i}"), "obs-1");
        }
    }

    let results = run_promotion(&storage, &cogz_dir, &config(3), true).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].observation_id, "obs-1");
    assert!(results[0].new_rule_id.is_empty());

    // No rule entity should exist.
    let conn = storage.conn();
    let rule_count = crate::storage::crud::count_by_type(&conn, "rule").unwrap();
    assert_eq!(rule_count, 0);
}

#[test]
fn promotes_observation_with_enough_supporters() {
    let storage = setup();
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();

    {
        let conn = storage.conn();
        insert_entity(
            &conn,
            &Entity::new(
                "obs-1",
                "observation",
                "Test Obs",
                "Always use batched queries",
            ),
        )
        .unwrap();
        for i in 2..=4 {
            insert_entity(
                &conn,
                &Entity::new(&format!("sup-{i}"), "observation", &format!("Sup {i}"), "c"),
            )
            .unwrap();
            add_supports_edge(&conn, &format!("sup-{i}"), "obs-1");
        }
    }

    let results = run_promotion(&storage, &cogz_dir, &config(3), false).unwrap();
    assert_eq!(results.len(), 1);
    assert!(!results[0].new_rule_id.is_empty());

    let conn = storage.conn();
    let rule_count = crate::storage::crud::count_by_type(&conn, "rule").unwrap();
    assert_eq!(rule_count, 1);

    // Verify derived_from edge.
    let edges = crate::storage::edges::get_edges_from(&conn, &results[0].new_rule_id).unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e.edge_type == "derived_from" && e.target_id == "obs-1")
    );

    // Verify supports edges from supporting_ids frontmatter.
    // Without sync_references, these edges were missing — the rule file
    // had supporting_ids in frontmatter but no DB edges.
    let supports_edges: Vec<_> = edges.iter().filter(|e| e.edge_type == "supports").collect();
    assert_eq!(
        supports_edges.len(),
        3,
        "promoted rule should have supports edges to all 3 supporters"
    );
    for i in 2..=4 {
        assert!(
            supports_edges
                .iter()
                .any(|e| e.target_id == format!("sup-{i}")),
            "missing supports edge to sup-{i}"
        );
    }

    // Verify rule_promoted event.
    let events =
        crate::storage::events::get_events_for_entity(&conn, &results[0].new_rule_id).unwrap();
    assert!(events.iter().any(|e| e.event_type == "rule_promoted"));
}

#[test]
fn no_promotion_below_threshold() {
    let storage = setup();
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();

    {
        let conn = storage.conn();
        insert_entity(&conn, &Entity::new("obs-1", "observation", "Obs 1", "c")).unwrap();
        insert_entity(&conn, &Entity::new("sup-1", "observation", "Sup 1", "c")).unwrap();
        add_supports_edge(&conn, "sup-1", "obs-1");
    }

    let results = run_promotion(&storage, &cogz_dir, &config(3), false).unwrap();
    assert!(results.is_empty());
}

#[test]
fn no_duplicate_promotion_after_first() {
    let storage = setup();
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();

    {
        let conn = storage.conn();
        insert_entity(
            &conn,
            &Entity::new("obs-1", "observation", "Obs 1", "content"),
        )
        .unwrap();
        for i in 2..=4 {
            insert_entity(
                &conn,
                &Entity::new(&format!("sup-{i}"), "observation", &format!("Sup {i}"), "c"),
            )
            .unwrap();
            add_supports_edge(&conn, &format!("sup-{i}"), "obs-1");
        }
    }

    // First promotion should succeed.
    let results = run_promotion(&storage, &cogz_dir, &config(3), false).unwrap();
    assert_eq!(results.len(), 1);

    // Second promotion should not re-promote the same observation.
    let results2 = run_promotion(&storage, &cogz_dir, &config(3), false).unwrap();
    assert!(
        results2.is_empty(),
        "observation should not be promoted twice"
    );

    let conn = storage.conn();
    let rule_count = crate::storage::crud::count_by_type(&conn, "rule").unwrap();
    assert_eq!(rule_count, 1);
}

#[test]
fn promotion_supersedes_source_observation() {
    let storage = setup();
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    let obs_dir = cogz_dir.join("observations").join("2026-01");
    std::fs::create_dir_all(&obs_dir).unwrap();
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();

    let obs_id = "a1b2c3d4-e5f6-4789-abcd-000000000041";
    {
        let conn = storage.conn();
        let mut e = Entity::new(
            obs_id,
            "observation",
            "Test Obs",
            "Always use batched queries",
        );
        e.file_path = Some(format!("observations/2026-01/{obs_id}.md"));
        insert_entity(&conn, &e).unwrap();
        for i in 2..=4 {
            insert_entity(
                &conn,
                &Entity::new(&format!("sup-{i}"), "observation", &format!("Sup {i}"), "c"),
            )
            .unwrap();
            add_supports_edge(&conn, &format!("sup-{i}"), obs_id);
        }

        // Canonical file on disk — the supersede write is file-first.
        let mut fm = Frontmatter::new();
        fm.insert("id", FmValue::String(obs_id.to_string()));
        fm.insert("title", FmValue::String("Test Obs".to_string()));
        fm.insert("type", FmValue::String("observation".to_string()));
        fm.insert("status", FmValue::String("active".to_string()));
        fm.insert(
            "created_at",
            FmValue::String("2026-01-01T00:00:00Z".to_string()),
        );
        fm.insert(
            "updated_at",
            FmValue::String("2026-01-01T00:00:00Z".to_string()),
        );
        fm.insert("references", FmValue::Array(vec![]));
        std::fs::write(
            obs_dir.join(format!("{obs_id}.md")),
            format!(
                "---\n{}---\n\nAlways use batched queries",
                crate::files::frontmatter::serialize(&fm)
            ),
        )
        .unwrap();
    }

    let results = run_promotion(&storage, &cogz_dir, &config(3), false).unwrap();
    assert_eq!(results.len(), 1);
    let rule_id = results[0].new_rule_id.clone();

    // Source observation is superseded, not left active.
    let conn = storage.conn();
    let obs = crate::storage::crud::get_entity(&conn, obs_id).unwrap();
    assert_eq!(obs.status, "superseded");
    assert_eq!(
        obs.properties["superseded_by"],
        serde_json::Value::String(rule_id.clone())
    );

    // superseded_by edge from observation to the new rule — graph
    // expansion follows it to reach the survivor.
    let edges = crate::storage::edges::get_edges_from(&conn, obs_id).unwrap();
    assert!(
        edges
            .iter()
            .any(|e| e.edge_type == "superseded_by" && e.target_id == rule_id)
    );

    // Canonical file carries the same verdict.
    let file = read_entity_file(&obs_dir.join(format!("{obs_id}.md"))).unwrap();
    assert_eq!(file.status, "superseded");
    assert_eq!(
        file.frontmatter.get("superseded_by"),
        Some(&FmValue::String(rule_id))
    );
}

#[test]
fn dead_supporters_do_not_count_toward_promotion() {
    let storage = setup();
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();

    {
        let conn = storage.conn();
        insert_entity(
            &conn,
            &Entity::new("obs-1", "observation", "Obs 1", "content"),
        )
        .unwrap();
        // Three supporters — but all dead: rejected or superseded.
        // Their edges survive in the graph; the evidence does not.
        for (i, status) in [(2, "rejected"), (3, "superseded"), (4, "stale")] {
            insert_entity(
                &conn,
                &Entity::new(&format!("sup-{i}"), "observation", &format!("Sup {i}"), "c"),
            )
            .unwrap();
            conn.execute(
                "UPDATE entities SET status = ?1 WHERE id = ?2",
                rusqlite::params![status, format!("sup-{i}")],
            )
            .unwrap();
            add_supports_edge(&conn, &format!("sup-{i}"), "obs-1");
        }
    }

    let results = run_promotion(&storage, &cogz_dir, &config(3), true).unwrap();
    assert!(
        results.is_empty(),
        "dead evidence must not promote: {results:?}"
    );
}

#[test]
fn failed_supersession_is_retried_on_next_pass() {
    let storage = setup();
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    let obs_dir = cogz_dir.join("observations").join("2026-01");
    std::fs::create_dir_all(&obs_dir).unwrap();

    let obs_id = "a1b2c3d4-e5f6-4789-abcd-0000000000d1";
    let rule_id = "a1b2c3d4-e5f6-4789-abcd-0000000000e1";

    {
        let conn = storage.conn();
        let mut obs = Entity::new(obs_id, "observation", "Obs", "promoted content");
        obs.file_path = Some(format!("observations/2026-01/{obs_id}.md"));
        insert_entity(&conn, &obs).unwrap();
        insert_entity(
            &conn,
            &Entity::new(rule_id, "rule", "Rule", "promoted content"),
        )
        .unwrap();
        // The derived_from edge exists — evidence the promotion happened —
        // but the observation is still active: the supersede step failed.
        insert_edge(
            &conn,
            &Edge {
                source_id: rule_id.to_string(),
                target_id: obs_id.to_string(),
                edge_type: "derived_from".to_string(),
                weight: 1.0,
                created_at: crate::timestamps::now_rfc3339(),
            },
        )
        .unwrap();
    }

    // Canonical observation file, still active.
    let mut fm = crate::files::frontmatter::Frontmatter::new();
    fm.insert("id", FmValue::String(obs_id.to_string()));
    fm.insert("title", FmValue::String("Obs".to_string()));
    fm.insert("type", FmValue::String("observation".to_string()));
    fm.insert("status", FmValue::String("active".to_string()));
    fm.insert(
        "created_at",
        FmValue::String("2026-01-01T00:00:00Z".to_string()),
    );
    fm.insert(
        "updated_at",
        FmValue::String("2026-01-01T00:00:00Z".to_string()),
    );
    fm.insert("references", FmValue::Array(vec![]));
    std::fs::write(
        obs_dir.join(format!("{obs_id}.md")),
        format!(
            "---\n{}---\n\npromoted content",
            crate::files::frontmatter::serialize(&fm)
        ),
    )
    .unwrap();

    // A promotion pass must retry the failed supersession before
    // anything else — the derived_from edge otherwise suppresses the
    // source forever while it co-surfaces with its own rule.
    run_promotion(&storage, &cogz_dir, &config(3), false).unwrap();

    let content = std::fs::read_to_string(obs_dir.join(format!("{obs_id}.md"))).unwrap();
    assert!(
        content.contains("status: superseded"),
        "retry must supersede the source, got:\n{content}"
    );
    assert!(
        content.contains(rule_id),
        "superseded_by must name the rule"
    );
}
