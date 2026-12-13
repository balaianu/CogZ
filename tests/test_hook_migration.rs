//! A hook that finds a pending schema migration hands it to the
//! background worker instead of running it inside the hook's timeout.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const COGZ_BIN: &str = env!("CARGO_BIN_EXE_cogz");

fn cogz(repo: &Path, args: &[&str]) -> std::process::Output {
    Command::new(COGZ_BIN)
        .args(args)
        .arg("--repo")
        .arg(repo)
        .output()
        .unwrap()
}

fn user_version(db: &Path) -> u32 {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn hook_defers_pending_migration_to_background_worker() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    assert!(cogz(repo, &["init"]).status.success());
    std::fs::write(
        repo.join(".cogz/rules/r.md"),
        "---\nid: 3f0c1b8e-5a43-4a8e-9f1e-0b6c2d1a7e55\ntitle: \"Always run the gate\"\ntype: rule\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\n---\n\nRun the gate before committing.\n",
    )
    .unwrap();
    assert!(cogz(repo, &["index", "--no-download"]).status.success());
    let db = repo.join(".cogz/cogz.db");
    let current = user_version(&db);
    rusqlite::Connection::open(&db)
        .unwrap()
        .pragma_update(None, "user_version", current - 1)
        .unwrap();

    let mut child = Command::new(COGZ_BIN)
        .args([
            "capture-event",
            "session_start",
            "--hook-json",
            "--fts-only",
            "--repo",
        ])
        .arg(repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("Always run the gate"),
        "hook delivered a pack instead of deferring: {stdout}"
    );
    // The deferral is visible: a silent capture blackout reads as a
    // broken system, so the emission must say what is happening.
    assert!(
        stdout.contains("migration running in the background"),
        "migration handoff must surface a notice: {stdout}"
    );

    // The worker it spawned finishes the migration.
    let deadline = Instant::now() + Duration::from_secs(60);
    while user_version(&db) != current {
        assert!(
            Instant::now() < deadline,
            "background worker never migrated"
        );
        std::thread::sleep(Duration::from_millis(200));
    }

    // Once the migration completes the blackout ends: the next hook
    // firing captures and delivers normally.
    let mut child = Command::new(COGZ_BIN)
        .args([
            "capture-event",
            "session_start",
            "--hook-json",
            "--fts-only",
            "--repo",
        ])
        .arg(repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"{}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Always run the gate"),
        "capture must resume after the migration completes: {stdout}"
    );
}

#[test]
fn lock_contended_worker_does_not_clear_failure_breaker() {
    // A worker that exits because another worker holds `.bg.lock` did
    // no work — it must not reset the consecutive-failure count, or a
    // persistently failing long-running worker's breaker never opens.
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    assert!(cogz(repo, &["init"]).status.success());
    assert!(cogz(repo, &["index", "--no-download"]).status.success());

    // Seed two consecutive failures.
    std::fs::write(repo.join(".cogz/.bg.failures"), "2").unwrap();
    // Hold the background lock the way a running worker would.
    let _lock = cogz::bg_lock::try_acquire(&repo.join(".cogz")).expect("lock free in test");

    let out = Command::new(COGZ_BIN)
        .args(["reindex-bg", "--repo"])
        .arg(repo)
        .arg("--db")
        .arg(repo.join(".cogz/cogz.db"))
        .output()
        .unwrap();
    assert!(out.status.success(), "no-op worker still exits 0");
    assert_eq!(
        std::fs::read_to_string(repo.join(".cogz/.bg.failures")).unwrap(),
        "2",
        "contended no-op must not clear the failure count"
    );
}

#[test]
fn successful_worker_clears_failure_breaker() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    assert!(cogz(repo, &["init"]).status.success());
    assert!(cogz(repo, &["index", "--no-download"]).status.success());

    std::fs::write(repo.join(".cogz/.bg.failures"), "2").unwrap();
    let out = Command::new(COGZ_BIN)
        .args(["reindex-bg", "--repo"])
        .arg(repo)
        .arg("--db")
        .arg(repo.join(".cogz/cogz.db"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "worker run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !repo.join(".cogz/.bg.failures").exists(),
        "a completed pass clears the breaker"
    );
}
