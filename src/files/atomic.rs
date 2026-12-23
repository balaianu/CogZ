//! Crash-safe file writes for canonical entity files.

use std::io::Write;
use std::path::Path;

/// Write `content` to `path` atomically: a uniquely-named temp file in
/// the same directory is written, fsynced, and renamed over `path`.
/// The original is never truncated in place — either the rename
/// completes and the new content is visible, or the old file remains.
/// On Unix the parent directory is fsynced so the rename itself
/// survives a power loss.
pub(crate) fn atomic_write(path: &Path, content: &[u8]) -> Result<(), std::io::Error> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("entity");
    // A UUID temp name plus create_new: a crashed predecessor's temp
    // file can't collide, and a symlink pre-planted at a predictable
    // name can't redirect the write outside .cogz.
    let temp_path = parent.join(format!(".{stem}.{}.tmp", uuid::Uuid::new_v4()));
    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        let result = file.write_all(content).and_then(|()| file.sync_all());
        drop(file);
        if let Err(e) = result {
            let _ = std::fs::remove_file(&temp_path);
            return Err(e);
        }
    }
    if let Err(e) = replace_file(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }
    fsync_dir(parent);
    Ok(())
}

/// Copy `src` over `dest` atomically: concurrent readers (another
/// process `dlopen`ing a shared library, say) see the old file or the
/// complete new one, never a partial copy.
pub(crate) fn atomic_copy(src: &Path, dest: &Path) -> Result<(), std::io::Error> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stem = dest.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp_path = parent.join(format!(".{stem}.{}.tmp", uuid::Uuid::new_v4()));
    // The sync handle must be dropped before the replace: Windows
    // cannot move a file while any handle to it is still open.
    let copied = std::fs::copy(src, &temp_path).and_then(|_| {
        // FlushFileBuffers requires GENERIC_WRITE on Windows; POSIX
        // fsync accepts a read-only fd, so open for write explicitly.
        let file = std::fs::OpenOptions::new().write(true).open(&temp_path)?;
        let synced = file.sync_all();
        drop(file);
        synced
    });
    let result = copied.and_then(|()| replace_file(&temp_path, dest));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result?;
    fsync_dir(parent);
    Ok(())
}

#[cfg(unix)]
fn replace_file(temp: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::rename(temp, dest)
}

/// Windows `rename` fails when the destination exists. MoveFileExW
/// with MOVEFILE_REPLACE_EXISTING is the atomic-overwrite primitive.
#[cfg(windows)]
fn replace_file(temp: &Path, dest: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    const FLAGS: u32 = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;

    let temp_w: Vec<u16> = temp.as_os_str().encode_wide().chain(Some(0)).collect();
    let dest_w: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();
    // Scanners and the indexer transiently lock new files on
    // Windows; ACCESS_DENIED here is often that lock rather than a
    // real permission failure, so bounded retry before erroring.
    let mut attempt = 0u32;
    loop {
        let ok = unsafe { MoveFileExW(temp_w.as_ptr(), dest_w.as_ptr(), FLAGS) };
        if ok != 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        attempt += 1;
        if err.kind() != std::io::ErrorKind::PermissionDenied || attempt >= 10 {
            return Err(err);
        }
        std::thread::sleep(std::time::Duration::from_millis(u64::from(attempt) * 50));
    }
}

/// Best-effort directory fsync. Some filesystems can't fsync a
/// directory (FUSE mounts, network filesystems); the rename or
/// create is still ordered correctly at the VFS level, so failures
/// are ignorable.
#[cfg(unix)]
pub(crate) fn fsync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(not(unix))]
pub(crate) fn fsync_dir(_: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_copy_replaces_whole_file_or_leaves_it_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.so");
        let dest = dir.path().join("lib.so");
        std::fs::write(&dest, b"old").unwrap();

        assert!(atomic_copy(&dir.path().join("missing.so"), &dest).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"old");

        std::fs::write(&src, b"new library bytes").unwrap();
        atomic_copy(&src, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"new library bytes");

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }
}
