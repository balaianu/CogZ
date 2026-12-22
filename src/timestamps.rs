//! Canonical timestamp form for entities: fixed-width UTC RFC 3339.
//!
//! Entity timestamps arrive as arbitrary valid RFC 3339 — files are
//! canonical and user-editable, so mixed UTC offsets and mixed
//! fractional precision are expected input. Plain string ordering on
//! that input is not instant ordering (`+03:00` sorts after `Z` at the
//! same instant, and a bare `Z` sorts after `.5Z` at a later one).
//! Normalizing every timestamp to one fixed-width UTC form makes
//! lexicographic order identical to instant order, which is what the
//! SQL `ORDER BY` clauses and merge survivor selection rely on.
//!
//! The canonical width is microseconds: nanosecond-precision input
//! truncates to micros, so two instants within the same microsecond
//! compare equal. That error is far below every decision the system
//! makes on timestamps (merge survivors, recency ordering), and a
//! wider canonical form would corrupt ordering against existing
//! micros-width rows, so micros is the deliberate width.

use chrono::{DateTime, SecondsFormat};

/// Canonical form: microsecond precision, UTC, `Z` suffix — fixed
/// width, so string comparison is instant comparison.
fn canonical(dt: DateTime<chrono::Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Micros, true)
}

/// The current time in canonical form.
pub fn now_rfc3339() -> String {
    canonical(chrono::Utc::now())
}

/// A computed instant (cutoff, expiry) in canonical form.
pub fn canonical_rfc3339(dt: DateTime<chrono::Utc>) -> String {
    canonical(dt)
}

/// Normalize any valid RFC 3339 timestamp to canonical form.
/// Unparseable input passes through unchanged — file validation
/// rejects malformed timestamps upstream, so this fallback is
/// defensive only and a pass-through string can never corrupt
/// ordering worse than it already would.
pub fn normalize_rfc3339(ts: &str) -> String {
    match DateTime::parse_from_rfc3339(ts) {
        Ok(dt) => canonical(dt.with_timezone(&chrono::Utc)),
        Err(_) => ts.to_string(),
    }
}

/// Compare two RFC 3339 timestamps as instants. Falls back to string
/// comparison when either side fails to parse — normalized rows never
/// hit the fallback, but merge survivor selection is destructive
/// enough that it must not trust format discipline alone.
pub fn cmp_rfc3339(a: &str, b: &str) -> std::cmp::Ordering {
    let pa = DateTime::parse_from_rfc3339(a);
    let pb = DateTime::parse_from_rfc3339(b);
    match (pa, pb) {
        (Ok(da), Ok(db)) => da.cmp(&db),
        _ => a.cmp(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_converts_offsets_to_utc() {
        assert_eq!(
            normalize_rfc3339("2026-10-13T00:00:00+03:00"),
            "2026-10-12T21:00:00.000000Z"
        );
        assert_eq!(
            normalize_rfc3339("2026-10-12T22:30:00Z"),
            "2026-10-12T22:30:00.000000Z"
        );
        assert_eq!(
            normalize_rfc3339("2026-10-12T22:30:00+00:00"),
            "2026-10-12T22:30:00.000000Z"
        );
    }

    #[test]
    fn canonical_form_orders_lexicographically_as_instants() {
        // The audit's case: the +03:00 timestamp is the EARLIER instant
        // but sorted later lexicographically in raw form.
        let earlier = normalize_rfc3339("2026-10-13T00:00:00+03:00");
        let later = normalize_rfc3339("2026-10-12T22:30:00Z");
        assert!(earlier < later, "normalized form must order as instants");
        // Mixed fractional precision: .5 seconds is later than the bare second.
        let bare = normalize_rfc3339("2026-10-12T21:00:00Z");
        let half = normalize_rfc3339("2026-10-12T21:00:00.5Z");
        assert!(bare < half, "fixed width must order fractional seconds");
        assert_eq!(bare.len(), half.len(), "canonical form is fixed width");
    }

    #[test]
    fn cmp_compares_instants_across_offsets() {
        assert_eq!(
            cmp_rfc3339("2026-10-13T00:00:00+03:00", "2026-10-12T22:30:00Z"),
            std::cmp::Ordering::Less
        );
    }

    #[test]
    fn invalid_input_passes_through() {
        assert_eq!(normalize_rfc3339("not-a-date"), "not-a-date");
    }
}
