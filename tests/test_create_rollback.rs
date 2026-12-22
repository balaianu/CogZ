//! Regression test: create-entity rollback on sync failure (B13).

use std::sync::Arc;

use cogz::config::Config;
use cogz::storage::Storage;

/// write_and_sync reports failure → the canonical file must not stay
/// behind: the agent retries with a fresh UUID, and a leftover file
/// would later sync as a phantom duplicate. Injection: drop the
/// tables sync writes to, so the insert fails deterministically.
#[test]
fn create_sync_failure_rolls_back_file() {
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(cogz_dir.join("observations")).unwrap();
    let storage = Arc::new(Storage::open(&dir.path().join("cogz.db"), 768).unwrap());
    let config = Config::default_for("test-project");

    {
        let conn = storage.conn();
        conn.execute("DROP TABLE edges", []).unwrap();
        conn.execute("DROP TABLE entities", []).unwrap();
    }

    let entity = cogz::files::EntityFile::new(
        "Rollback test",
        cogz::files::FileEntityType::Observation,
        "body that must not persist",
    );
    let id = entity.id.clone();
    let result = cogz::mcp::helpers::write_and_sync(
        &storage,
        &config,
        &cogz_dir,
        &entity,
        "observation",
        None,
        None,
    );
    assert!(result.is_err(), "sync failure must be reported");

    let leftovers: Vec<_> = std::fs::read_dir(cogz_dir.join("observations"))
        .unwrap()
        .flat_map(|e| {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                std::fs::read_dir(e.path())
                    .unwrap()
                    .map(|inner| inner.unwrap().file_name())
                    .collect()
            } else {
                vec![e.file_name()]
            }
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "failed create must not leave the canonical file behind (id {id}): {leftovers:?}"
    );
}
