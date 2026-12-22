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
