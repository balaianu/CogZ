//! Title-match duplicate detection — exact uncapped lookup and the
//! fuzzy in-memory scan over capped candidates. Split from dedup.rs
//! for size.

use rusqlite::Connection;

use super::dedup::DuplicateWarning;
use crate::storage::crud::Entity;

/// Exact-title duplicate lookup, uncapped. Fuzzy matching needs the
/// in-memory candidate scan and inherits its cap; exact equality does
/// not — it is one SQL comparison, so large corpora never silently
/// miss a verbatim duplicate however old the original is.
pub(super) fn check_exact_title(
    conn: &Connection,
    new_id: &str,
    new_title: &str,
    entity_type: &str,
) -> Option<DuplicateWarning> {
    let mut stmt = conn
        .prepare(
            "SELECT id, title FROM entities
             WHERE type = ?1 AND status = 'active' AND title = ?2 COLLATE NOCASE AND id != ?3
             LIMIT 1",
        )
        .ok()?;
    let hit = stmt
        .query_row(rusqlite::params![entity_type, new_title, new_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .ok();
    hit.map(|(id, title)| DuplicateWarning {
        existing_id: id.clone(),
        existing_title: title,
        similarity: 1.0,
        title_match: "exact".to_string(),
        suggestion: format!(
            "This entry may duplicate existing entry {}. Use update_knowledge(id=\"{}\") to update the existing entry, or ignore if this is a distinct entry.",
            id, id
        ),
    })
}

pub(super) fn check_title_match(
    existing: &[Entity],
    new_id: &str,
    new_title: &str,
    threshold: f64,
) -> Option<DuplicateWarning> {
    let new_lower = new_title.to_lowercase();
    let new_normalized = normalize_title(new_title);

    for entity in existing {
        if entity.id == new_id {
            continue;
        }
        let Some(ref title) = entity.title else {
            continue;
        };

        // Exact match (case-insensitive)
        if title.to_lowercase() == new_lower && 1.0 >= threshold {
            return Some(DuplicateWarning {
                existing_id: entity.id.clone(),
                existing_title: title.clone(),
                similarity: 1.0,
                title_match: "exact".to_string(),
                suggestion: format!(
                    "This entry may duplicate existing entry {}. Use update_knowledge(id=\"{}\") to update the existing entry, or ignore if this is a distinct entry.",
                    entity.id, entity.id
                ),
            });
        }

        // Fuzzy match (normalized comparison)
        let existing_normalized = normalize_title(title);
        if new_normalized == existing_normalized && !new_normalized.is_empty() && 0.95 >= threshold
        {
            return Some(DuplicateWarning {
                existing_id: entity.id.clone(),
                existing_title: title.clone(),
                similarity: 0.95,
                title_match: "fuzzy".to_string(),
                suggestion: format!(
                    "This entry may duplicate existing entry {}. If correcting it, create a contradicts edge instead. If distinct, ignore this warning.",
                    entity.id
                ),
            });
        }
    }

    None
}

/// Normalize a title for fuzzy comparison: lowercase, remove
/// punctuation, collapse whitespace.
pub(crate) fn normalize_title(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
