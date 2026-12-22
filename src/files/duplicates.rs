//! Duplicate-id reconciliation: when two canonical files claim one
//! entity id, ownership is decided by content, not scan order.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use super::EntityFile;
use super::sync::{SyncError, SyncFailure};

/// Decide which files lose a duplicate-id collision. Two canonical
/// files claiming one id happen in the wild (a moved knowledge file
/// whose old copy survived cleanup or a crash). Scan order must not
/// decide ownership — the newer `updated_at` wins, because the
/// survivor of a move is always the newer write. Ties keep scan-order
/// determinism. Every loser is still a reported error: the duplicate
/// state itself is wrong and needs manual cleanup.
pub fn reconcile_duplicate_ids(
    parsed: &[(PathBuf, EntityFile, String, String)],
) -> (HashSet<PathBuf>, Vec<SyncFailure>) {
    let mut losers = HashSet::new();
    let mut errors = Vec::new();
    let mut winners: HashMap<&str, usize> = HashMap::new();
    for (idx, (_, ef, _, _)) in parsed.iter().enumerate() {
        match winners.get(ef.id.as_str()) {
            None => {
                winners.insert(ef.id.as_str(), idx);
            }
            Some(&w) => {
                let newer_is_challenger =
                    crate::timestamps::cmp_rfc3339(&ef.updated_at, &parsed[w].1.updated_at)
                        == std::cmp::Ordering::Greater;
                let (loser_idx, winner_idx) = if newer_is_challenger {
                    (w, idx)
                } else {
                    (idx, w)
                };
                winners.insert(ef.id.as_str(), winner_idx);
                losers.insert(parsed[loser_idx].0.clone());
                errors.push(SyncFailure {
                    file_path: parsed[loser_idx].0.clone(),
                    error: SyncError::DuplicateId {
                        id: ef.id.clone(),
                        first: parsed[winner_idx].0.clone(),
                        second: parsed[loser_idx].0.clone(),
                    },
                });
            }
        }
    }
    (losers, errors)
}

/// Single-file sync edition of the reconciliation above. The write
/// path (hooks, MCP) otherwise performs no reconciliation at all:
/// touching the older duplicate after a full sync chose the newer
/// winner would overwrite ownership. When the DB points at a
/// different file for this id, apply the same newer-wins rule against
/// the other file on disk. No conflict when the row is missing, when
/// the row already points at this file, or when the other file is
/// gone or unparseable — this file is the only live claimant then.
pub(crate) fn check_single_file_duplicate(
    storage: &crate::storage::Storage,
    cogz_dir: &std::path::Path,
    entity_file: &EntityFile,
    relative_path: &str,
    abs_path: &std::path::Path,
) -> Option<SyncFailure> {
    let existing_path = {
        let conn = storage.conn();
        crate::storage::crud::get_entity(&conn, &entity_file.id)
            .ok()
            .and_then(|e| e.file_path)
    };
    let other_rel = existing_path?;
    if other_rel == relative_path {
        return None;
    }
    let other_abs = cogz_dir.join(&other_rel);
    let other_newer = other_abs.exists()
        && super::sync::read_and_parse(&other_abs, cogz_dir)
            .ok()
            .is_some_and(|(other_file, _, _)| {
                crate::timestamps::cmp_rfc3339(&other_file.updated_at, &entity_file.updated_at)
                    == std::cmp::Ordering::Greater
            });
    if other_newer {
        return Some(SyncFailure {
            file_path: abs_path.to_path_buf(),
            error: SyncError::DuplicateId {
                id: entity_file.id.clone(),
                first: other_abs,
                second: abs_path.to_path_buf(),
            },
        });
    }
    None
}
