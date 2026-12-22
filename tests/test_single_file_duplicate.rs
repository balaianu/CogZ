//! Single-file sync must apply the same newer-wins duplicate
//! reconciliation as full sync — otherwise touching the older
//! duplicate after a full sync re-claims ownership through the write
//! path, undoing the reconciliation.

use std::path::Path;

use cogz::files::{sync_all, sync_single_file};
use cogz::storage::Storage;

fn write_file(dir: &Path, rel_path: &str, content: &str) {
    let path = dir.join(rel_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, content).unwrap();
}

fn knowledge_file(id: &str, title: &str, updated: &str) -> String {
    format!(
        "---\nid: {}\ntitle: \"{}\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: {}\nreferences: []\ncategory: arch\n---\n\nbody",
        id, title, updated
    )
}

#[test]
fn touching_older_duplicate_does_not_steal_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let cogz = dir.path();
    let id = "11111111-1111-4111-8111-111111111111";
    write_file(
        cogz,
        "knowledge/arch/older.md",
        &knowledge_file(id, "Older copy", "2026-08-27T14:30:00Z"),
    );
    write_file(
        cogz,
        "knowledge/arch/newer.md",
        &knowledge_file(id, "Newer copy", "2026-09-01T14:30:00Z"),
    );

    let storage = Storage::open_memory().unwrap();
    sync_all(&storage, cogz);

    let owner: String = storage
        .conn()
        .query_row("SELECT file_path FROM entities WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        owner.contains("newer.md"),
        "full sync picks the newer winner, got {owner}"
    );

    // The hook/write path touches the older duplicate — it must lose.
    let result = sync_single_file(&storage, cogz, "knowledge/arch/older.md");
    assert!(
        !result.errors.is_empty(),
        "syncing the older duplicate must report the collision"
    );

    let owner_after: String = storage
        .conn()
        .query_row("SELECT file_path FROM entities WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        owner_after.contains("newer.md"),
        "ownership must stay with the newer file, got {owner_after}"
    );
}
