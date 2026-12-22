//! A byte-identical moved entity file (git mv rules/foo.md
//! rules/bar.md) must resync its stored path, not skip as unchanged —
//! skipping leaves the DB claiming the old path, and the deleted-file
//! sweep then marks the canonical active entity stale.

use std::path::Path;

use cogz::files::sync_all;
use cogz::storage::Storage;

fn write_file(dir: &Path, rel_path: &str, content: &str) {
    let path = dir.join(rel_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, content).unwrap();
}

fn rule_file(id: &str, title: &str, body: &str) -> String {
    format!(
        "---\nid: {}\ntitle: \"{}\"\ntype: rule\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\n---\n\n{}",
        id, title, body
    )
}

#[test]
fn moved_identical_file_resyncs_path_and_stays_active() {
    let dir = tempfile::tempdir().unwrap();
    let cogz = dir.path();
    let id = "11111111-1111-4111-8111-111111111111";
    write_file(cogz, "rules/foo.md", &rule_file(id, "Foo rule", "body"));

    let storage = Storage::open_memory().unwrap();
    sync_all(&storage, cogz);

    // git mv: identical content, new path.
    std::fs::rename(cogz.join("rules/foo.md"), cogz.join("rules/bar.md")).unwrap();
    sync_all(&storage, cogz);

    let conn = storage.conn();
    let (status, path): (String, String) = conn
        .query_row(
            "SELECT status, file_path FROM entities WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(status, "active", "moved file must not go stale");
    assert_eq!(path, "rules/bar.md", "stored path must follow the move");
}
