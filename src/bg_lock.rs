//! Single background worker per repository.
//!
//! `reindex-bg` and `embed-bg` are spawned detached — two events in
//! quick succession can start overlapping workers that redo the same
//! indexing and embedding work. Every background worker takes
//! `.cogz/.bg.lock` with `try_lock_exclusive` and exits when it is
//! already held.

use std::fs::File;
use std::path::Path;

/// Try to become the one background worker for this repo. Returns the
/// open lock file — the flock lives as long as the `File` — or `None`
/// when another worker holds the lock or `.cogz/` is missing.
pub fn try_acquire(cogz_dir: &Path) -> Option<File> {
    try_acquire_leaf(cogz_dir, ".bg.lock")
}

/// Try to take the foreground-index lock for this repo. Foreground
/// `cogz index`/`reindex` hold `.fg.lock` for their whole duration so
/// `cogz reset` can refuse to delete the database out from under them —
/// the same protection background workers already had via `.bg.lock`.
pub fn try_acquire_foreground(cogz_dir: &Path) -> Option<File> {
    try_acquire_leaf(cogz_dir, ".fg.lock")
}

fn try_acquire_leaf(cogz_dir: &Path, leaf: &str) -> Option<File> {
    use fs2::FileExt;
    let lock_path = cogz_dir.join(leaf);
    // The leaf must be a plain file: `.cogz` is partially committed,
    // so a clone can carry `.bg.lock` as a symlink, and opening it
    // for writing would truncate the target — the lock file's
    // content is irrelevant, only the flock matters.
    crate::security::ensure_writeable_leaf(&lock_path).ok()?;
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .ok()?;
    file.try_lock_exclusive().ok()?;
    Some(file)
}

/// Wait up to `timeout` to become the background worker. A `flock`
/// is not inherited across `exec`, so a worker handed off from a
/// lock-holding parent must take the lock itself once the parent exits.
pub fn acquire_within(cogz_dir: &Path, timeout: std::time::Duration) -> Option<File> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(lock) = try_acquire(cogz_dir) {
            return Some(lock);
        }
        if std::time::Instant::now() >= deadline || !cogz_dir.is_dir() {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_worker_is_refused_until_first_drops() {
        let dir = tempfile::tempdir().unwrap();
        let cogz_dir = dir.path().join(".cogz");
        std::fs::create_dir_all(&cogz_dir).unwrap();

        let first = try_acquire(&cogz_dir).expect("first worker takes the lock");
        // flock conflicts across open file descriptions, same process
        // included — this is the real double-worker condition.
        assert!(try_acquire(&cogz_dir).is_none());
        drop(first);
        assert!(try_acquire(&cogz_dir).is_some());
    }

    #[test]
    fn handed_off_worker_waits_for_the_parent_to_release() {
        let dir = tempfile::tempdir().unwrap();
        let cogz_dir = dir.path().join(".cogz");
        std::fs::create_dir_all(&cogz_dir).unwrap();
        let parent = try_acquire(&cogz_dir).unwrap();

        let short = std::time::Duration::from_millis(150);
        assert!(acquire_within(&cogz_dir, short).is_none());

        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(parent);
        });
        let child = acquire_within(&cogz_dir, std::time::Duration::from_secs(5));
        releaser.join().unwrap();
        assert!(child.is_some());
        // The handed-off worker now excludes any later spawn.
        assert!(try_acquire(&cogz_dir).is_none());
    }

    #[test]
    fn missing_cogz_dir_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(try_acquire(&dir.path().join(".cogz")).is_none());
    }
}
