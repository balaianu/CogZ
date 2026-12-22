//! Duplicate-id reconciliation: two canonical files claiming one id
//! resolve toward the newer updated_at, never scan order (B12).

use std::path::{Path, PathBuf};

use cogz::files::sync::SyncError;
use cogz::files::sync_all;
use cogz::storage::Storage;

fn write_file(dir: &Path, rel_path: &str, content: &str) -> PathBuf {
    let path = dir.join(rel_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, content).unwrap();
    path
}

/// Two canonical files claiming one id — the residue of a moved
/// knowledge file whose old copy survived. Scan order must not decide
/// ownership: the newer updated_at wins even when it sorts later.
#[test]
fn duplicate_id_resolves_toward_newer_file() {
    let storage = Storage::open_memory().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cogz = dir.path().join(".cogz");

    let id = "a1b2c3d4-e5f6-4789-abcd-0000000000f1";
    // Alphabetically-first file carries the OLDER timestamp and stale content.
    let older = format!(
        "---\nid: {id}\ntitle: \"K\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\ncategory: general\n---\n\nstale content"
    );
    let newer = format!(
        "---\nid: {id}\ntitle: \"K\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-09-15T09:00:00Z\nreferences: []\ncategory: general\n---\n\nfresher content"
    );
    write_file(&cogz, "knowledge/aaa-old.md", &older);
    write_file(&cogz, "knowledge/zzz-new.md", &newer);

    let result = sync_all(&storage, &cogz);
    assert!(
        result
            .errors
            .iter()
            .any(|f| matches!(f.error, SyncError::DuplicateId { .. })),
        "the duplicate state must still be reported"
    );

    let conn = storage.conn();
    let content: String = conn
        .query_row("SELECT content FROM entities WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(
        content, "fresher content",
        "the newer file owns the id regardless of scan order"
    );
    let file_path: String = conn
        .query_row("SELECT file_path FROM entities WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        file_path.contains("zzz-new"),
        "db must point at the newer file, got {file_path}"
    );
}
