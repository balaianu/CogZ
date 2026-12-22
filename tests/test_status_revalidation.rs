//! B3 regression: status validation must use the canonical file state
//! read under the write lock, not a pre-lock DB snapshot. A concurrent
//! writer that rejects an entity mid-flight leaves the file saying
//! `rejected`; a stale-flagging pass that trusts its snapshot clobbers
//! the rejection back. The divergent state here (DB active, file
//! rejected) is exactly what an interleaved or crashed writer produces
//! — file first, DB sync second.

use std::fs;
use std::path::Path;

use cogz::files::sync_single_file;
use cogz::index::stale_flagging::flag_stale_knowledge;
use cogz::storage::Storage;
use cogz::storage::crud::{Entity, insert_entity};
use cogz::storage::edges::{Edge, insert_edge};

fn observation_file(id: &str, status: &str, refs: &str) -> String {
    format!(
        "---\nid: {id}\ntitle: \"race target\"\ntype: observation\nstatus: {status}\ncreated_at: 2026-12-01T10:00:00Z\nupdated_at: 2026-12-01T10:00:00Z\nreferences: [{refs}]\nvolatility: living\n---\n\ncontent"
    )
}

/// Seed an active observation referencing a code entity, synced to DB.
/// Returns (observation_id, code_id, file_path).
fn seed(cogz_dir: &Path, storage: &Storage) -> (String, String, std::path::PathBuf) {
    let id = uuid::Uuid::new_v4().to_string();
    let code_id = uuid::Uuid::new_v4().to_string();
    let rel = format!("observations/2026-12/{id}.md");
    let path = cogz_dir.join(&rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        observation_file(&id, "active", &format!("\"{code_id}\"")),
    )
    .unwrap();
    let result = sync_single_file(storage, cogz_dir, &rel);
    assert!(
        result.errors.is_empty(),
        "seed sync failed: {:?}",
        result.errors
    );

    let now = chrono::Utc::now().to_rfc3339();
    let conn = storage.conn();
    insert_entity(
        &conn,
        &Entity {
            id: code_id.clone(),
            r#type: "function".to_string(),
            title: Some("target_fn".to_string()),
            content: "fn body".to_string(),
            properties: serde_json::json!({}),
            file_path: Some("src/lib.rs".to_string()),
            status: "active".to_string(),
            content_hash: Some("v2:def".to_string()),
            created_at: now.clone(),
            updated_at: now.clone(),
        },
    )
    .unwrap();
    insert_edge(
        &conn,
        &Edge {
            source_id: id.clone(),
            target_id: code_id.clone(),
            edge_type: "references".to_string(),
            weight: 1.0,
            created_at: now,
        },
    )
    .unwrap();
    drop(conn);
    (id, code_id, path)
}

fn setup() -> (tempfile::TempDir, std::path::PathBuf, Storage) {
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    fs::create_dir_all(&cogz_dir).unwrap();
    (dir, cogz_dir, Storage::open_memory().unwrap())
}

#[test]
fn stale_flagging_does_not_clobber_concurrent_rejection() {
    let (_dir, cogz_dir, storage) = setup();
    let (_id, code_id, path) = seed(&cogz_dir, &storage);

    // The divergence: a concurrent rejection wrote the file but the
    // flagging pass's snapshot (and the DB row) still says active.
    let rejected = fs::read_to_string(&path)
        .unwrap()
        .replace("status: active", "status: rejected");
    fs::write(&path, rejected).unwrap();

    let flagged = flag_stale_knowledge(&storage, &cogz_dir, &[code_id]);
    assert_eq!(flagged, 0, "rejected entity must not be flagged stale");
    let content = fs::read_to_string(&path).unwrap();
    assert!(
        content.contains("status: rejected"),
        "canonical file must keep the rejection — got:\n{}",
        &content[..content.len().min(300)]
    );
}

#[test]
fn stale_flagging_still_flags_genuinely_active() {
    let (_dir, cogz_dir, storage) = setup();
    let (_id, code_id, path) = seed(&cogz_dir, &storage);
    assert_eq!(
        flag_stale_knowledge(&storage, &cogz_dir, &[code_id]),
        1,
        "active entity must still be flagged"
    );
    let content = fs::read_to_string(&path).unwrap();
    assert!(content.contains("status: stale"));
}
