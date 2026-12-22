//! Entity-file scanning: walks the canonical `.cogz/` subdirectories
//! and returns every Markdown entity path, with symlink-escape
//! containment so committed symlinks can't import outside files.

use std::path::{Path, PathBuf};

use walkdir::WalkDir;

/// Subdirectories of `.cogz/` that contain entity files.
pub(crate) const ENTITY_DIRS: &[&str] = &["knowledge", "rules", "observations"];

/// Scan a `.cogz/` directory and return all entity file paths found.
pub fn scan_entity_files(cogz_dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();

    for subdir in ENTITY_DIRS {
        let dir = cogz_dir.join(subdir);
        if !dir.is_dir() {
            continue;
        }

        // WalkDir follows root links by default, so a committed
        // symlink at .cogz/knowledge (or rules/observations) would
        // import files from anywhere on disk into the index. Require
        // the canonical root to stay inside the canonical .cogz dir —
        // a legitimate symlinked .cogz itself resolves consistently
        // because both sides canonicalize.
        if let (Ok(canonical_dir), Ok(canonical_cogz)) =
            (dir.canonicalize(), cogz_dir.canonicalize())
            && !canonical_dir.starts_with(&canonical_cogz)
        {
            tracing::warn!("skipping symlink-escaping entity root {}", dir.display());
            continue;
        }

        for entry in WalkDir::new(&dir).into_iter().filter_map(|e| e.ok()) {
            if entry.file_type().is_file() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "md") {
                    files.push(path.to_path_buf());
                }
            }
        }
    }

    // Sorted order makes the winner of a duplicate-id collision
    // deterministic — the same file keeps the id across syncs.
    files.sort();
    files
}
