//! Supersession writes for consolidation — canonical-file-first
//! superseded marking shared by promotion and merge retry paths.

use std::path::{Path, PathBuf};

use crate::files::frontmatter::FmValue;
use crate::files::{read_entity_file, write_entity_file};
use crate::storage::StorageError;
use crate::storage::status::transition_status;

/// Mark a promoted observation `superseded` — its claim now lives in
/// the rule. Mirrors `merge_one` in `consolidate/merge.rs`: transition
/// pre-check from current DB state, frontmatter `status` +
/// `superseded_by`, write, sync — all canonical, all rebuildable.
pub(crate) fn supersede_source(
    storage: &crate::storage::Storage,
    cogz_dir: &Path,
    observation_id: &str,
    rule_id: &str,
) -> Result<(), StorageError> {
    // Fetch the file path only — status validation must happen under
    // the write lock against canonical file state, never this snapshot.
    let file_path = {
        let conn = storage.conn();
        crate::storage::crud::get_entity(&conn, observation_id)?.file_path
    };
    let file_path =
        file_path.ok_or_else(|| StorageError::EntityNotFound(observation_id.to_string()))?;
    let path = resolve_file_path(&file_path, cogz_dir);

    // Canonical-file write lock scopes the read-modify-write-sync
    // sequence so a concurrent writer cannot interleave.
    let _file_lock = storage.file_lock().map_err(StorageError::FileLock)?;

    let mut entity_file = read_entity_file(&path).map_err(|e| StorageError::EntityFileRead {
        path: path.clone(),
        source: e,
    })?;

    // A file already superseded is evidence of a partially applied
    // prior attempt: the write landed, the sync did not. The identity
    // transition is illegal, so validating here would return before
    // the sync that heals the DB. Skip the mutation/write — the file
    // is already canonical — and fall through to the sync.
    if entity_file.status != "superseded" {
        // Validate against the canonical file state read under the lock —
        // a concurrent writer or a prior promotion in this batch may have
        // changed the status after the DB snapshot was taken.
        transition_status(&entity_file.status, "superseded")?;
        entity_file
            .frontmatter
            .insert("superseded_by", FmValue::String(rule_id.to_string()));
        entity_file.status = "superseded".to_string();
        entity_file.updated_at = crate::timestamps::now_rfc3339();

        write_entity_file(&path, &entity_file).map_err(|e| StorageError::EntityFileWrite {
            path: path.clone(),
            source: e,
        })?;
    }

    // Sync creates the superseded_by edge from frontmatter via
    // sync_references and validates the transition in the lattice.
    let relative_path = path
        .strip_prefix(cogz_dir)
        .unwrap_or(&path)
        .to_string_lossy()
        .to_string();
    let sync_result = crate::files::sync_single_file(storage, cogz_dir, &relative_path);
    if let Some(err) = sync_result.errors.into_iter().next() {
        return Err(StorageError::FileSync {
            path: path.clone(),
            source: Box::new(err.error),
        });
    }
    Ok(())
}

/// Resolve a `file_path` field to an absolute path. `.cogz/`-prefixed
/// paths are relative to the repo root; bare paths are relative to
/// the `.cogz/` directory itself.
fn resolve_file_path(file_path: &str, cogz_dir: &Path) -> PathBuf {
    if file_path.starts_with(".cogz") {
        cogz_dir.parent().unwrap_or(cogz_dir).join(file_path)
    } else {
        cogz_dir.join(file_path)
    }
}
