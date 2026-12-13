//! Containment guards for files the tooling writes.
//!
//! `.cogz/` is partially committed and harness configs live beside
//! the agent, so a hostile clone or a pre-planted symlink can sit
//! exactly where a control file is expected. Writes through such a
//! leaf — or the backup copy that precedes them — land anywhere on
//! disk: `.bg.lock` opened with truncation zeroes its target, a
//! symlinked `cogz.db` spills migrations outside the repo, a
//! symlinked project config copies the target's secrets into the
//! repository as a committable backup. Reads through symlinks are
//! harmless; writes are guarded.

use std::path::Path;

/// Refuse `path` for writing when its leaf is a symlink. Parent
/// directories are not the concern — path resolution canonicalizes
/// those — but a symlink at the leaf itself redirects writes
/// anywhere on disk, and there is no legitimate reason for a file
/// this tooling manages to be one.
///
/// The check is a metadata read, so it is technically racy against a
/// symlink swapped in afterward; the threat model is the static
/// symlink — committed in a clone, planted in a shared directory —
/// not an active local adversary racing individual writes.
pub fn ensure_writeable_leaf(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "{} is a symlink — refusing to write through it",
                path.display()
            ),
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symlink_leaf_is_refused_plain_file_and_missing_pass() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, b"important").unwrap();
        let link = dir.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&victim, &link).unwrap();

        assert!(ensure_writeable_leaf(&link).is_err());
        assert!(ensure_writeable_leaf(&victim).is_ok());
        assert!(ensure_writeable_leaf(&dir.path().join("missing")).is_ok());
    }
}
