//! Slug utilities for entity file names — lowercase,
//! hyphen-separated, length-capped, collision-suffixed.

/// Maximum slug length (per entity-spec.md).
pub(crate) const MAX_SLUG_LEN: usize = 60;

/// Generate a slug from a title: lowercase, spaces → hyphens,
/// non-alphanumeric stripped, max 60 chars.
pub fn slugify(title: &str) -> String {
    let slugified = slug::slugify(title);
    truncate_slug(&slugified)
}

/// Slug for filenames, falling back to the entity UUID when the
/// title slugifies to empty (no transliterable characters) — the
/// same fallback observations use unconditionally.
pub fn slug_or_id(title: &str, id: &str) -> String {
    let slug = slugify(title);
    if slug.is_empty() {
        id.to_string()
    } else {
        slug
    }
}

/// Sanitize a knowledge category for use as a directory name.
/// Rejects path traversal attempts (.., /, \, absolute paths) by
/// slugifying the value, which strips all path separators and
/// special characters.
pub fn sanitize_category(category: &str) -> String {
    let slugified = slug::slugify(category);
    if slugified.is_empty() {
        "uncategorized".to_string()
    } else {
        truncate_slug(&slugified)
    }
}

/// Truncate slug to MAX_SLUG_LEN, breaking on hyphen boundaries
/// when possible.
fn truncate_slug(s: &str) -> String {
    if s.len() <= MAX_SLUG_LEN {
        return s.to_string();
    }

    // Try to break at a hyphen within the limit
    let prefix = &s[..MAX_SLUG_LEN];
    if let Some(pos) = prefix.rfind('-')
        && pos > 0
    {
        return s[..pos].to_string();
    }
    prefix.to_string()
}

/// Append a short hash suffix to avoid slug collisions.
pub fn slug_with_hash(slug: &str, hash_seed: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(hash_seed.as_bytes());
    let hash = hasher.finalize();
    let suffix = &hash[..2]
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect::<String>();
    format!("{}-{}", slug, suffix)
}
