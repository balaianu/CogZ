//! Batch-merge chain regression tests — extracted from merge_tests.rs
//! under the file-size ratchet.

use super::*;
use crate::embed::MockNliModel;
use crate::files::frontmatter::Frontmatter;
use crate::storage::crud::{Entity, insert_entity};
use crate::storage::edges::{Edge, insert_edge};
use crate::storage::embeddings::insert_embedding;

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

fn setup() -> crate::storage::Storage {
    crate::storage::ensure_vec_extension();
    crate::storage::Storage::open_memory().unwrap()
}

fn write_obs_file(cogz_dir: &std::path::Path, id: &str, title: &str, created: &str) {
    let obs_dir = cogz_dir.join("observations").join("2026-01");
    std::fs::create_dir_all(&obs_dir).unwrap();
    let mut fm = Frontmatter::new();
    fm.insert("id", FmValue::String(id.to_string()));
    fm.insert("title", FmValue::String(title.to_string()));
    fm.insert("type", FmValue::String("observation".to_string()));
    fm.insert("status", FmValue::String("active".to_string()));
    fm.insert("created_at", FmValue::String(created.to_string()));
    fm.insert("updated_at", FmValue::String(created.to_string()));
    fm.insert("references", FmValue::Array(vec![]));
    std::fs::write(
        obs_dir.join(format!("{id}.md")),
        format!(
            "---\n{}---\n\nchain-test shared content",
            crate::files::frontmatter::serialize(&fm)
        ),
    )
    .unwrap();
}

/// Three pairwise duplicates merged in one batch must all point at the
/// single root survivor — never chained through an entity that a later
/// merge in the same batch supersedes. Pair ordering is deterministic
/// here: insertion order drives the candidate scan, so (A,B) and (A,C)
/// are processed before (B,C) — meaning B is already superseded when
/// C's turn arrives.
#[test]
fn batch_merge_never_chains_through_non_survivors() {
    let storage = setup();
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");

    let embedding = vec![0.1_f32; 768];
    let specs = [
        (
            "a1b2c3d4-e5f6-4789-abcd-0000000000a1",
            "2026-01-01T00:00:00Z",
        ),
        (
            "a1b2c3d4-e5f6-4789-abcd-0000000000b1",
            "2026-02-01T00:00:00Z",
        ),
        (
            "a1b2c3d4-e5f6-4789-abcd-0000000000c1",
            "2026-03-01T00:00:00Z",
        ),
    ];
    {
        let conn = storage.conn();
        for (id, created) in &specs {
            let mut e = Entity::new(id, "observation", id, "chain-test shared content");
            e.created_at = created.to_string();
            e.file_path = Some(format!("observations/2026-01/{id}.md"));
            insert_entity(&conn, &e).unwrap();
            insert_embedding(&conn, id, "observation", &embedding).unwrap();
        }
    }
    for (id, created) in &specs {
        write_obs_file(&cogz_dir, id, id, created);
    }

    let results = run_merge(&storage, &cogz_dir, &config(), Some(&MockNliModel), false).unwrap();
    assert_eq!(results.len(), 2, "two of three duplicates merge");

    // Every superseded file must reference the root survivor directly.
    for id in [
        "a1b2c3d4-e5f6-4789-abcd-0000000000b1",
        "a1b2c3d4-e5f6-4789-abcd-0000000000c1",
    ] {
        let content = std::fs::read_to_string(
            cogz_dir
                .join("observations/2026-01")
                .join(format!("{id}.md")),
        )
        .unwrap();
        assert!(
            content.contains("superseded_by: a1b2c3d4-e5f6-4789-abcd-0000000000a1"),
            "{id} must point at the root survivor, got:\n{content}"
        );
    }
    // The root itself is never superseded.
    let root = std::fs::read_to_string(
        cogz_dir.join("observations/2026-01/a1b2c3d4-e5f6-4789-abcd-0000000000a1.md"),
    )
    .unwrap();
    assert!(!root.contains("superseded_by"));
}

#[test]
fn root_survivor_resolution_terminates_on_cycles() {
    let storage = setup();
    let conn = storage.conn();
    for id in ["cyc-x", "cyc-y"] {
        insert_entity(&conn, &Entity::new(id, "observation", id, "c")).unwrap();
    }
    let mut edge = Edge {
        source_id: String::new(),
        target_id: String::new(),
        edge_type: "superseded_by".to_string(),
        weight: 1.0,
        created_at: String::new(),
    };
    for (src, dst) in [("cyc-x", "cyc-y"), ("cyc-y", "cyc-x")] {
        edge.source_id = src.to_string();
        edge.target_id = dst.to_string();
        insert_edge(&conn, &edge).unwrap();
    }
    conn.execute("UPDATE entities SET status='superseded'", [])
        .unwrap();

    assert!(
        resolve_root_survivor(&conn, "cyc-x").is_err(),
        "a supersession cycle must error, not loop forever"
    );
}

#[test]
fn canonical_resolution_follows_files_when_db_is_behind() {
    // A prior merge wrote B's file as superseded_by=S but its sync
    // failed, so the DB still shows B active with no superseded_by
    // edge. DB-only resolution returns B — chaining the next merge to
    // a non-survivor. Canonical resolution must follow the file to S.
    let storage = setup();
    let conn = storage.conn();
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();

    for id in [
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
    ] {
        insert_entity(&conn, &Entity::new(id, "observation", "t", "c")).unwrap();
        write_obs_file(&cogz_dir, id, "t", "2026-01-01T00:00:00Z");
        // Point the DB row at the file so resolution can find it.
        conn.execute(
            "UPDATE entities SET file_path = ?1 WHERE id = ?2",
            rusqlite::params![format!("observations/2026-01/{id}.md"), id],
        )
        .unwrap();
    }
    // Rewrite B's file as a post-merge canonical state: superseded,
    // superseded_by=S — exactly what a file-write-sync-failure leaves.
    let path = cogz_dir.join("observations/2026-01/11111111-1111-4111-8111-111111111111.md");
    let mut ef = crate::files::read_entity_file(&path).unwrap();
    ef.status = "superseded".to_string();
    ef.frontmatter.insert(
        "superseded_by",
        FmValue::String("22222222-2222-4222-8222-222222222222".to_string()),
    );
    crate::files::write_entity_file(&path, &ef).unwrap();

    let root = super::resolve_root_survivor_canonical(
        &conn,
        &cogz_dir,
        "11111111-1111-4111-8111-111111111111",
    )
    .unwrap();
    assert_eq!(
        root, "22222222-2222-4222-8222-222222222222",
        "resolution must follow canonical files, not the stale DB"
    );

    // DB-only resolution demonstrably returns the wrong answer — the
    // teeth of this test.
    let db_root =
        super::resolve_root_survivor(&conn, "11111111-1111-4111-8111-111111111111").unwrap();
    assert_eq!(
        db_root, "11111111-1111-4111-8111-111111111111",
        "precondition: DB is behind the files"
    );
}
