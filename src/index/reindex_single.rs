//! Exact-file reindexing — the hook/capture_event entry point that
//! reindexes one source file by path, skipping git diff and baseline
//! management.

use std::path::{Path, PathBuf};

use crate::index::{detection, reindex};
use crate::storage;

use super::ReindexResult;

/// Reindex a single source file. Used by hooks when a file_save event
/// provides the exact file path — skips git diff and baseline update.
///
/// Does NOT update the baseline commit. The next `cogz reindex` will
/// catch this file again via git diff, which is cheap and safe.
pub fn reindex_single_file(
    storage: &storage::Storage,
    repo_root: &Path,
    file_path: &str,
    index_config: &crate::config::IndexConfig,
) -> ReindexResult {
    let path = std::path::PathBuf::from(file_path);
    // Hooks report absolute paths; entities must key on repo-relative
    // paths or every save mints a duplicate entity set under different
    // UUIDv5s.
    //
    // Both branches are containment boundaries, and both must fail
    // closed: this function is reachable from the exposed `capture_event`
    // MCP tool, so a `../` or `/repo/../../etc` input is not a clerical
    // error but the expected shape of an indexing-escape attempt.
    // Canonicalization happens before any prefix comparison — lexical
    // stripping alone cannot see `..` components that climb above the
    // root.
    let rel = if path.is_absolute() {
        let root_abs = std::fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
        let resolved = std::fs::canonicalize(&path)
            .ok()
            .and_then(|abs| abs.strip_prefix(&root_abs).ok().map(PathBuf::from));
        match resolved {
            Some(r) => r,
            None => {
                tracing::warn!("file_save reindex: {} outside repo root", file_path);
                return ReindexResult::default();
            }
        }
    } else {
        // Normalize lexically: drop `.`, fold `a/../` pairs, and refuse
        // the moment a `..` would climb above the root.
        let mut segments: Vec<std::ffi::OsString> = Vec::new();
        let mut escaped = false;
        for component in path.components() {
            match component {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    if segments.pop().is_none() {
                        escaped = true;
                        break;
                    }
                }
                std::path::Component::Normal(seg) => segments.push(seg.to_os_string()),
                std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                    escaped = true;
                    break;
                }
            }
        }
        if escaped || segments.is_empty() {
            tracing::warn!("file_save reindex: {} escapes repo root", file_path);
            return ReindexResult::default();
        }
        segments.iter().collect()
    };

    // `.cogz/` files are memory, not source — the file sync layer owns
    // them, and the scan excludes them for the same reason.
    if rel.starts_with(".cogz") {
        return ReindexResult::default();
    }

    // The exact-file path bypasses the scan walker, so scan policy —
    // gitignore, hidden, `[index].deny` — must be re-applied here or a
    // save hook on a gitignored secrets file indexes it in full.
    if !crate::index::gitignore::is_indexable(
        repo_root,
        &rel,
        &index_config.allow,
        &index_config.deny,
    ) {
        tracing::debug!("file_save reindex: {} excluded by index policy", file_path);
        return ReindexResult::default();
    }

    let changed = vec![detection::ChangedFile {
        path: rel,
        change: detection::ChangeType::Modified,
    }];
    reindex::reindex_files(storage, repo_root, &changed, index_config.max_file_bytes)
}
