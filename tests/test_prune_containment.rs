//! Tombstone enforcement treats DB-stored file paths as untrusted:
//! a force-added database can carry absolute or traversing paths,
//! and joining them verbatim would delete arbitrary files outside
//! the repository. The row is kept, the victim untouched.

use std::sync::Arc;

use cogz::config::Config;
use cogz::doctor::run_prune;
use cogz::storage::Storage;

fn setup() -> (Arc<Storage>, Config, std::path::PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(cogz_dir.join("observations")).unwrap();
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();
    std::fs::create_dir_all(cogz_dir.join("knowledge")).unwrap();
    let storage = Arc::new(Storage::open_memory().unwrap());
    let config = Config::default_for("test-prune-containment");
    (storage, config, cogz_dir, dir)
}

fn insert_hostile_tombstone(storage: &Storage, file_path: &str) {
    let conn = storage.conn();
    conn.execute(
        "INSERT INTO entities (id, type, title, content, status, file_path, created_at, updated_at)
         VALUES ('11111111-1111-4111-8111-111111111111', 'observation', '', '', 'pruned', ?1,
                 '2026-01-01T00:00:00+00:00', '2026-01-01T00:00:00+00:00')",
        [file_path],
    )
    .unwrap();
}

#[test]
fn prune_refuses_traversing_tombstone_path() {
    let (storage, mut config, cogz_dir, dir) = setup();

    // Victim file outside .cogz but inside the temp repo root —
    // `../victim.txt` reaches it from a path joined under .cogz.
    let victim = dir.path().join("victim.txt");
    std::fs::write(&victim, "precious").unwrap();

    insert_hostile_tombstone(&storage, "../victim.txt");
    config.retention.tombstone_max_count = 0;

    let report = run_prune(&storage, &config, &cogz_dir, true).unwrap();

    assert!(
        victim.exists(),
        "traversing tombstone path must not delete outside files"
    );
    assert_eq!(
        report.tombstones_removed, 0,
        "hostile row must be kept, not acted on"
    );
    let conn = storage.conn();
    let row_alive: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM entities WHERE id = '11111111-1111-4111-8111-111111111111'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(row_alive, "hostile row stays for investigation");
}

#[test]
fn prune_refuses_absolute_tombstone_path() {
    let (storage, mut config, cogz_dir, dir) = setup();

    let victim = dir.path().join("abs-victim.txt");
    std::fs::write(&victim, "precious").unwrap();

    let abs = victim.to_string_lossy().to_string();
    insert_hostile_tombstone(&storage, &abs);
    config.retention.tombstone_max_count = 0;

    run_prune(&storage, &config, &cogz_dir, true).unwrap();

    assert!(
        victim.exists(),
        "absolute tombstone path must not delete outside files"
    );
}
