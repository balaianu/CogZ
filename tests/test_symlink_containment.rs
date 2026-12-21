//! Regression tests for the committed-symlink attack vectors:
//! `.cogz/` is partially committed, so a hostile clone can carry
//! symlinks where control files are expected. Writes through those
//! leaves — or the backup copy preceding them — must never happen.

#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::Path;

#[test]
fn bg_lock_symlink_does_not_truncate_victim() {
    let dir = tempfile::tempdir().unwrap();
    let victim = dir.path().join("victim.txt");
    std::fs::write(&victim, b"precious data").unwrap();

    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();
    symlink(&victim, cogz_dir.join(".bg.lock")).unwrap();

    // Acquisition must fail rather than open the victim for writing.
    assert!(cogz::bg_lock::try_acquire(&cogz_dir).is_none());
    assert_eq!(std::fs::read(&victim).unwrap(), b"precious data");
}

#[test]
fn symlinked_db_leaf_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let victim = dir.path().join("victim.db");
    std::fs::write(&victim, b"not a database").unwrap();

    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();
    let db = cogz_dir.join("cogz.db");
    symlink(&victim, &db).unwrap();

    let result = cogz::storage::Storage::open(&db, 768);
    assert!(result.is_err());
    let msg = result.err().unwrap().to_string();
    assert!(msg.contains("symlink"), "unexpected error: {msg}");
    // sqlite never opened the victim — no journal/WAL sidecars appeared.
    assert!(!dir.path().join("victim.db-wal").exists());
    assert_eq!(std::fs::read(&victim).unwrap(), b"not a database");
}

#[test]
fn symlinked_lock_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let victim = dir.path().join("victim");
    std::fs::write(&victim, b"important").unwrap();

    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();
    symlink(&victim, cogz_dir.join(".lock")).unwrap();
    let db = cogz_dir.join("cogz.db");

    assert!(cogz::storage::lock_repo_file(&db).is_err());
    assert_eq!(std::fs::read(&victim).unwrap(), b"important");
}

#[test]
fn failure_marker_write_does_not_zero_victim() {
    let dir = tempfile::tempdir().unwrap();
    let victim = dir.path().join("victim.txt");
    std::fs::write(&victim, b"precious data").unwrap();

    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();
    symlink(&victim, cogz_dir.join(".bg.failures")).unwrap();

    // Recording still returns the incremented count — the write is
    // skipped, not panicked — but the victim is untouched.
    let _count = cogz::hooks::reindex::record_worker_failure(dir.path());
    assert_eq!(std::fs::read(&victim).unwrap(), b"precious data");
}

#[test]
fn configure_refuses_symlinked_harness_config_without_backup_exfil() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join(".devin")).unwrap();

    // The hostile clone: project config is a symlink to a "secret"
    // outside the repo.
    let secret = dir.path().join("secret.json");
    std::fs::write(&secret, br#"{"api_key": "sk-live-secret"}"#).unwrap();
    symlink(&secret, repo.join(".devin").join("mcp_config.json")).unwrap();

    let cogz = env!("CARGO_BIN_EXE_cogz");
    let output = Command::new(cogz)
        .args(["configure", "devin"])
        .current_dir(&repo)
        .output()
        .unwrap();

    // No backup copy of the secret may exist inside the repo.
    let backup = repo.join(".devin").join("mcp_config.json.cogz.bak");
    assert!(
        !backup.exists(),
        "backup exfiltrated the secret into the repo"
    );
    // And nothing wrote through the link either.
    assert_eq!(
        std::fs::read_to_string(&secret).unwrap(),
        r#"{"api_key": "sk-live-secret"}"#
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stderr.contains("symlink") || stdout.contains("symlink"),
        "no symlink warning emitted — stdout: {stdout} stderr: {stderr}"
    );
}

#[test]
fn real_control_files_still_work() {
    // The guard must not break the legitimate case — plain control
    // files behave exactly as before.
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();

    assert!(cogz::bg_lock::try_acquire(&cogz_dir).is_some());
    assert!(Path::new(&cogz_dir.join(".bg.lock")).exists());

    let db = cogz_dir.join("cogz.db");
    let storage = cogz::storage::Storage::open(&db, 768);
    assert!(storage.is_ok());
}
