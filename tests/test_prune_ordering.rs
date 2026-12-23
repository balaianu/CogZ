//! Tombstone enforcement ordering: canonical files are deleted before
//! their DB rows, so an undeletable file keeps its row — deletion the
//! other way around lets the surviving file resurrect it (B14).

use std::sync::Arc;

use chrono::{Duration, Utc};

use cogz::config::Config;
use cogz::doctor::run_prune;
use cogz::files::frontmatter::FmValue;
use cogz::files::{EntityFile, FileEntityType, sync_all, write_entity_file};
use cogz::storage::Storage;
use cogz::storage::crud::update_status;

fn setup() -> (Arc<Storage>, Config, std::path::PathBuf, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();
    std::fs::create_dir_all(cogz_dir.join("observations/2026-08")).unwrap();
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();
    std::fs::create_dir_all(cogz_dir.join("knowledge")).unwrap();

    let storage = Arc::new(Storage::open_memory().unwrap());
    let config = Config::default_for("test-doctor");
    (storage, config, cogz_dir, dir)
}

fn make_observation(title: &str, content: &str) -> EntityFile {
    let mut entity = EntityFile::new(title, FileEntityType::Observation, content);
    entity
        .frontmatter
        .insert("source", FmValue::String("test".to_string()));
    entity
}

fn make_old_and_rejected(storage: &Storage, cogz_dir: &std::path::Path, id: &str, days: i64) {
    // Mirror the production reject outcome: canonical file first, then
    // the DB row. Bare update_status leaves the file saying active —
    // exactly the incoherence prune must refuse to act on.
    let rel: String = {
        let conn = storage.conn();
        conn.query_row("SELECT file_path FROM entities WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap()
    };
    let path = if rel.starts_with(".cogz") {
        cogz_dir.parent().unwrap_or(cogz_dir).join(&rel)
    } else {
        cogz_dir.join(&rel)
    };
    let old_date = (Utc::now() - Duration::days(days)).to_rfc3339();
    let mut ef = cogz::files::read_entity_file(&path).unwrap();
    ef.status = "rejected".to_string();
    ef.updated_at = old_date.clone();
    write_entity_file(&path, &ef).unwrap();

    let conn = storage.conn();
    update_status(&conn, id, "rejected").unwrap();
    conn.execute(
        "UPDATE entities SET updated_at = ?1 WHERE id = ?2",
        [old_date, id.to_string()],
    )
    .unwrap();
}

/// Tombstone enforcement must delete canonical files before their DB
/// rows: a file that cannot be deleted keeps its row, because deleting
/// the row first would let the surviving file resurrect it on the next
/// sync. Injection: one tombstone's directory is made read-only.
#[test]
fn tombstone_rows_survive_when_file_deletion_fails() {
    let (storage, mut config, cogz_dir, _dir) = setup();

    let mut ids: Vec<String> = Vec::new();
    for i in 0..3 {
        let obs = make_observation(&format!("Old obs {}", i), "content");
        let path = cogz_dir
            .join("observations/2026-08")
            .join(format!("{}.md", obs.id));
        write_entity_file(&path, &obs).unwrap();
        ids.push(obs.id);
    }
    let _ = sync_all(&storage, &cogz_dir);
    for (i, id) in ids.iter().enumerate() {
        make_old_and_rejected(&storage, &cogz_dir, id, 100 + i as i64);
    }

    config.retention.tombstone_max_count = 0;

    // Control first: everything deletable, cap 0 removes all three.
    let report = run_prune(&storage, &config, &cogz_dir, true).unwrap();
    assert_eq!(report.tombstones_removed, 3, "control: all removable");

    // Rebuild the scenario, then inject the deletion failure.
    let (storage, mut config, cogz_dir, _dir) = setup();
    let mut ids: Vec<String> = Vec::new();
    for i in 0..3 {
        let obs = make_observation(&format!("Old obs {}", i), "content");
        let path = cogz_dir
            .join("observations/2026-08")
            .join(format!("{}.md", obs.id));
        write_entity_file(&path, &obs).unwrap();
        ids.push(obs.id);
    }
    let _ = sync_all(&storage, &cogz_dir);
    for (i, id) in ids.iter().enumerate() {
        make_old_and_rejected(&storage, &cogz_dir, id, 100 + i as i64);
    }
    // Prune once with a high cap — observations become tombstones,
    // enforcement removes nothing.
    config.retention.tombstone_max_count = 99;
    let report = run_prune(&storage, &config, &cogz_dir, true).unwrap();
    assert_eq!(report.pruned, 3);

    // Now tighten the directory and enforce with cap 0: every file
    // deletion fails, so every row must survive for retry.
    let dir_path = cogz_dir.join("observations/2026-08");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&dir_path).unwrap().permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(&dir_path, perms).unwrap();
    }
    #[cfg(windows)]
    {
        // The read-only attribute blocks deletion on Windows — the
        // same deletion-failure injection the mode bits give unix.
        for entry in std::fs::read_dir(&dir_path).unwrap() {
            let path = entry.unwrap().path();
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(&path, perms).unwrap();
        }
    }

    config.retention.tombstone_max_count = 0;
    let report = run_prune(&storage, &config, &cogz_dir, true);

    // Restore permissions before assertions so cleanup works.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&dir_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&dir_path, perms).unwrap();
    }
    #[cfg(windows)]
    {
        for entry in std::fs::read_dir(&dir_path).unwrap() {
            let path = entry.unwrap().path();
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            // Clearing read-only is the correct restore on Windows —
            // the lint's world-writable warning is unix semantics.
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            std::fs::set_permissions(&path, perms).unwrap();
        }
    }

    let report = report.unwrap();
    assert_eq!(
        report.tombstones_removed, 0,
        "no row may die while its file survives"
    );
    let conn = storage.conn();
    let tombstone_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entities WHERE status = 'pruned'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        tombstone_count, 3,
        "rows kept for the next enforcement pass"
    );
}
