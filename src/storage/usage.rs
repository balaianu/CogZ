//! Usage instrumentation for delivered context (Phase 2 measurement).
//!
//! `deliveries` marks each boundary where context was handed to the
//! agent (a context pack on prompt_submit/session_start, or a search
//! result list). `entity_usage` records each entity in a delivery as
//! `pending` until a post_tool_use event marks it `hit` or the next
//! delivery boundary closes it as `miss`. All rows are disposable
//! derived state — canonical data still lives in the entity files.

use rusqlite::Connection;

use crate::timestamps::{canonical_rfc3339, now_rfc3339};

use super::StorageError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryKind {
    Pack,
    Search,
    /// Results of a targeted pull tool (get_callers, get_impact,
    /// find_orphans) — the agent asked for these entities explicitly.
    Pull,
    /// Rules pushed when a governed file was saved — edit-scoped
    /// delivery via the file_save hook.
    Scoped,
}

impl DeliveryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pack => "pack",
            Self::Search => "search",
            Self::Pull => "pull",
            Self::Scoped => "scoped",
        }
    }
}

/// How an entity was delivered — the tiered-push axis. `Baseline` is
/// Tier-0 orientation (always shipped), `Full` is Tier-1 content,
/// `Pointer` is a Tier-2 index entry (presence without depth).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryTier {
    Baseline,
    Full,
    Pointer,
}

impl DeliveryTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Full => "full",
            Self::Pointer => "pointer",
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct UsageSummary {
    pub hits: usize,
    pub misses: usize,
    pub pending: usize,
    pub hit_entity_ids: Vec<String>,
    pub miss_entity_ids: Vec<String>,
}

/// Open a new delivery and return its id. Callers should close the
/// previous open deliveries first (see `close_open_deliveries`).
pub fn record_delivery(
    conn: &Connection,
    kind: DeliveryKind,
    event_id: Option<i64>,
) -> Result<i64, StorageError> {
    let now = now_rfc3339();
    conn.execute(
        "INSERT INTO deliveries (kind, event_id, closed, created_at) \
         VALUES (?, ?, 0, ?)",
        rusqlite::params![kind.as_str(), event_id, now],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Record each delivered entity as pending until a hit or the next
/// delivery boundary resolves it. `entries` pairs each entity id with
/// its delivery tier.
pub fn record_delivered(
    conn: &Connection,
    delivery_id: i64,
    entries: &[(String, DeliveryTier)],
) -> Result<(), StorageError> {
    let now = now_rfc3339();
    let tx = conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare(
            "INSERT OR IGNORE INTO entity_usage (delivery_id, entity_id, outcome, tier, created_at) \
             SELECT ?, ?, 'pending', ?, ? \
             WHERE EXISTS (SELECT 1 FROM entities WHERE id = ?)",
        )?;
        for (id, tier) in entries {
            stmt.execute(rusqlite::params![delivery_id, id, tier.as_str(), now, id])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Mark entities as used across every open delivery. One entity may
/// appear in both the latest pack and a search result; the hit counts
/// against each delivery that surfaced it.
pub fn record_hits(conn: &Connection, entity_ids: &[String]) -> Result<usize, StorageError> {
    if entity_ids.is_empty() {
        return Ok(0);
    }
    let tx = conn.unchecked_transaction()?;
    let mut updated = 0usize;
    {
        let mut stmt = tx.prepare(
            "UPDATE entity_usage SET outcome = 'hit' \
             WHERE entity_id = ? AND outcome = 'pending' \
             AND delivery_id IN (SELECT id FROM deliveries WHERE closed = 0)",
        )?;
        for id in entity_ids {
            updated += stmt.execute(rusqlite::params![id])?;
        }
    }
    tx.commit()?;
    Ok(updated)
}

/// A pull that resurfaces a pending pointer converts it: the pointer
/// menu steered the agent to fetch the full entity. Only pointer-tier
/// rows are credited — a full-tier entity re-appearing in results is
/// not evidence the push helped.
pub fn record_pointer_conversions(
    conn: &Connection,
    entity_ids: &[String],
) -> Result<usize, StorageError> {
    if entity_ids.is_empty() {
        return Ok(0);
    }
    let tx = conn.unchecked_transaction()?;
    let mut updated = 0usize;
    {
        let mut stmt = tx.prepare(
            "UPDATE entity_usage SET outcome = 'hit' \
             WHERE entity_id = ? AND outcome = 'pending' AND tier = 'pointer' \
             AND delivery_id IN (SELECT id FROM deliveries WHERE closed = 0)",
        )?;
        for id in entity_ids {
            updated += stmt.execute(rusqlite::params![id])?;
        }
    }
    tx.commit()?;
    Ok(updated)
}

/// Close all open deliveries: pending rows become misses and the
/// deliveries are marked closed. Called at each new delivery boundary
/// and at session_end.
pub fn close_open_deliveries(conn: &Connection) -> Result<usize, StorageError> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE entity_usage SET outcome = 'miss' WHERE outcome = 'pending' \
         AND delivery_id IN (SELECT id FROM deliveries WHERE closed = 0)",
        [],
    )?;
    let closed = tx.execute("UPDATE deliveries SET closed = 1 WHERE closed = 0", [])?;
    tx.commit()?;
    Ok(closed)
}

/// Entity ids whose file_path matches exactly, or sits under the given
/// path (useful when the hook reports a directory or a path with a
/// different leading prefix).
pub fn entities_for_file(conn: &Connection, file_path: &str) -> Result<Vec<String>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT id FROM entities \
         WHERE file_path = ? OR file_path LIKE ? ESCAPE '\\'",
    )?;
    let like = format!("%{}", escape_like(file_path));
    let rows = stmt.query_map(rusqlite::params![file_path, like], |r| r.get(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Entities still pending in open deliveries, with titles for
/// content-level hit detection.
pub fn pending_entities(conn: &Connection) -> Result<Vec<(String, String)>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT u.entity_id, e.title FROM entity_usage u \
         JOIN entities e ON e.id = u.entity_id \
         JOIN deliveries d ON d.id = u.delivery_id \
         WHERE u.outcome = 'pending' AND d.closed = 0",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Aggregate usage outcomes, optionally scoped to a delivery kind.
pub fn usage_summary(
    conn: &Connection,
    kind: Option<DeliveryKind>,
) -> Result<UsageSummary, StorageError> {
    let (sql, kind_param): (&str, Option<&str>) = match kind {
        Some(k) => (
            "SELECT u.outcome, u.entity_id FROM entity_usage u \
             JOIN deliveries d ON d.id = u.delivery_id WHERE d.kind = ?",
            Some(k.as_str()),
        ),
        None => ("SELECT outcome, entity_id FROM entity_usage", None),
    };
    let mut stmt = conn.prepare(sql)?;
    let mut summary = UsageSummary::default();
    let rows = stmt.query_map(rusqlite::params_from_iter(kind_param), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for r in rows {
        let (outcome, entity_id) = r?;
        match outcome.as_str() {
            "hit" => {
                summary.hits += 1;
                summary.hit_entity_ids.push(entity_id);
            }
            "miss" => {
                summary.misses += 1;
                summary.miss_entity_ids.push(entity_id);
            }
            _ => summary.pending += 1,
        }
    }
    Ok(summary)
}

/// Resolved hit/miss counts grouped by delivery tier — the
/// measurement the future learned gate reads. Callers should require
/// a minimum sample before acting on any row.
pub fn hit_rate_by_tier(conn: &Connection) -> Result<Vec<(String, usize, usize)>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT tier, \
                SUM(outcome = 'hit'), SUM(outcome = 'miss') \
         FROM entity_usage GROUP BY tier ORDER BY tier",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)? as usize,
            r.get::<_, i64>(2)? as usize,
        ))
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Resolved hit/miss counts grouped by entity type — which kinds of
/// memory actually get used when delivered.
pub fn hit_rate_by_type(conn: &Connection) -> Result<Vec<(String, usize, usize)>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT e.type, \
                SUM(u.outcome = 'hit'), SUM(u.outcome = 'miss') \
         FROM entity_usage u JOIN entities e ON e.id = u.entity_id \
         GROUP BY e.type ORDER BY e.type",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)? as usize,
            r.get::<_, i64>(2)? as usize,
        ))
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Entities never delivered in any recorded delivery — the dead-weight
/// candidates for doctor reporting.
pub fn never_delivered(conn: &Connection) -> Result<Vec<String>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT id FROM entities WHERE status != 'pruned' \
         AND id NOT IN (SELECT DISTINCT entity_id FROM entity_usage)",
    )?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Entities never delivered since a timestamp — dead weight scoped to
/// the recent window (e.g. "last N sessions").
pub fn never_delivered_since(conn: &Connection, since: &str) -> Result<Vec<String>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT id FROM entities WHERE status != 'pruned' \
         AND id NOT IN (SELECT DISTINCT u.entity_id FROM entity_usage u \
                        JOIN deliveries d ON d.id = u.delivery_id \
                        WHERE d.created_at >= ?)",
    )?;
    let rows = stmt.query_map(rusqlite::params![since], |r| r.get(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

/// Telemetry retention window — rows older than this are swept.
/// Exceeds every mining lookback (≤7d) with margin.
pub const TELEMETRY_RETENTION_DAYS: u32 = 30;

/// Sweep expired telemetry at most once per 24 h, gated on the
/// `last_telemetry_sweep` meta timestamp. Runs opportunistically on
/// any hook event — sessions that crash or never fire session_end
/// still get retention. Returns Some(swept) when the sweep ran.
pub fn maybe_sweep_telemetry(conn: &Connection) -> Option<usize> {
    const GATE: chrono::Duration = chrono::Duration::hours(24);
    let now = chrono::Utc::now();
    if let Some(last) = crate::storage::get_meta(conn, "last_telemetry_sweep")
        .and_then(|ts| chrono::DateTime::parse_from_rfc3339(&ts).ok())
        && now.signed_duration_since(last) < GATE
    {
        return None;
    }
    let swept = sweep_old_telemetry(conn, TELEMETRY_RETENTION_DAYS).ok()?;
    if let Err(e) = crate::storage::set_meta(conn, "last_telemetry_sweep", &canonical_rfc3339(now))
    {
        tracing::warn!("failed to record telemetry sweep timestamp: {e}");
    }
    Some(swept)
}

/// Delete telemetry rows older than `max_age_days` — events,
/// deliveries, and entity_usage are derived telemetry that otherwise
/// grows forever (every prompt, save, and session writes rows, some
/// carrying multi-KB tool_result payloads). Mining windows are ≤7
/// days, so a 30-day retention keeps signal intact. Entity-to-event
/// links (events.entity_id) and usage rows are removed oldest-first;
/// the canonical corpus is never touched.
///
/// Order matters: entity_usage references deliveries, so usage rows
/// for expired deliveries go first.
pub fn sweep_old_telemetry(conn: &Connection, max_age_days: u32) -> Result<usize, StorageError> {
    // v8 normalized legacy ' ' timestamps — plain string compare is
    // correct and rides idx_*_created_at.
    let cutoff =
        canonical_rfc3339(chrono::Utc::now() - chrono::Duration::days(max_age_days as i64));
    conn.execute(
        "DELETE FROM entity_usage WHERE delivery_id IN \
         (SELECT id FROM deliveries WHERE created_at < ?1)",
        rusqlite::params![cutoff],
    )?;
    conn.execute(
        "DELETE FROM deliveries WHERE created_at < ?1",
        rusqlite::params![cutoff],
    )?;
    let events = conn.execute(
        "DELETE FROM events WHERE created_at < ?1",
        rusqlite::params![cutoff],
    )?;
    Ok(events)
}

/// Timestamp of the N-th most recent session_start event — the cutoff
/// for "last N sessions" scoping. None when fewer than N sessions exist.
pub fn session_cutoff(conn: &Connection, n: usize) -> Result<Option<String>, StorageError> {
    conn.query_row(
        "SELECT created_at FROM events WHERE event_type = 'session_start' \
         ORDER BY id DESC LIMIT 1 OFFSET ?",
        rusqlite::params![n.saturating_sub(1) as i64],
        |r| r.get(0),
    )
    .map(Some)
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(other.into()),
    })
}

/// File-backed entity types never delivered — write-quality signal:
/// an observation, rule, or knowledge entry that retrieval never
/// surfaces may be unreadable, mis-titled, or irrelevant.
pub fn never_delivered_by_type(
    conn: &Connection,
    types: &[&str],
) -> Result<Vec<String>, StorageError> {
    if types.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = types.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT id FROM entities WHERE status != 'pruned' \
         AND type IN ({placeholders}) \
         AND id NOT IN (SELECT DISTINCT entity_id FROM entity_usage)"
    );
    let params: Vec<&dyn rusqlite::ToSql> =
        types.iter().map(|t| t as &dyn rusqlite::ToSql).collect();
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params.as_slice(), |r| r.get(0))?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r?);
    }
    Ok(out)
}

fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Storage;

    fn insert_entity(conn: &Connection, id: &str, file_path: &str) {
        conn.execute(
            "INSERT INTO entities (id, type, title, content, file_path, status, created_at, updated_at) \
             VALUES (?, 'knowledge', ?, 'c', ?, 'active', '2026-01-01', '2026-01-01')",
            rusqlite::params![id, format!("title-{id}"), file_path],
        )
        .unwrap();
    }

    #[test]
    fn delivery_records_pending_entities() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();
        insert_entity(&conn, "e1", "knowledge/x.md");
        insert_entity(&conn, "e2", "knowledge/y.md");
        let did = record_delivery(&conn, DeliveryKind::Pack, None).unwrap();
        record_delivered(
            &conn,
            did,
            &[
                ("e1".to_string(), DeliveryTier::Full),
                ("e2".to_string(), DeliveryTier::Pointer),
            ],
        )
        .unwrap();
        let s = usage_summary(&conn, Some(DeliveryKind::Pack)).unwrap();
        assert_eq!(s.pending, 2);
        assert_eq!(s.hits, 0);
    }

    #[test]
    fn hit_marks_entity_used_across_open_deliveries() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();
        insert_entity(&conn, "e1", "knowledge/x.md");
        let d1 = record_delivery(&conn, DeliveryKind::Pack, None).unwrap();
        let d2 = record_delivery(&conn, DeliveryKind::Search, None).unwrap();
        record_delivered(&conn, d1, &[("e1".to_string(), DeliveryTier::Full)]).unwrap();
        record_delivered(&conn, d2, &[("e1".to_string(), DeliveryTier::Full)]).unwrap();
        let updated = record_hits(&conn, &["e1".to_string()]).unwrap();
        assert_eq!(updated, 2);
        let s = usage_summary(&conn, None).unwrap();
        assert_eq!(s.hits, 2);
        assert_eq!(s.pending, 0);
    }

    #[test]
    fn boundary_close_flips_pending_to_miss() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();
        insert_entity(&conn, "e1", "knowledge/x.md");
        insert_entity(&conn, "e2", "knowledge/y.md");
        let d1 = record_delivery(&conn, DeliveryKind::Pack, None).unwrap();
        record_delivered(
            &conn,
            d1,
            &[
                ("e1".to_string(), DeliveryTier::Full),
                ("e2".to_string(), DeliveryTier::Full),
            ],
        )
        .unwrap();
        record_hits(&conn, &["e1".to_string()]).unwrap();
        close_open_deliveries(&conn).unwrap();
        let s = usage_summary(&conn, Some(DeliveryKind::Pack)).unwrap();
        assert_eq!(s.hits, 1);
        assert_eq!(s.misses, 1);
        assert_eq!(s.miss_entity_ids, vec!["e2".to_string()]);

        // Hits recorded after close must not resurrect misses.
        let updated = record_hits(&conn, &["e2".to_string()]).unwrap();
        assert_eq!(updated, 0);
    }

    #[test]
    fn pointer_conversion_marks_only_pointer_rows() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();
        insert_entity(&conn, "e1", "knowledge/x.md");
        insert_entity(&conn, "e2", "knowledge/y.md");
        let did = record_delivery(&conn, DeliveryKind::Pack, None).unwrap();
        record_delivered(
            &conn,
            did,
            &[
                ("e1".to_string(), DeliveryTier::Pointer),
                ("e2".to_string(), DeliveryTier::Full),
            ],
        )
        .unwrap();

        // A pull resurfacing both: only the pointer converts — the
        // full-tier entity was already delivered in full.
        let updated =
            record_pointer_conversions(&conn, &["e1".to_string(), "e2".to_string()]).unwrap();
        assert_eq!(updated, 1);
        let s = usage_summary(&conn, Some(DeliveryKind::Pack)).unwrap();
        assert_eq!(s.hits, 1);
        assert_eq!(s.pending, 1);
    }

    #[test]
    fn entities_for_file_matches_exact_and_partial() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();
        insert_entity(&conn, "e1", "src/storage/usage.rs");
        assert_eq!(
            entities_for_file(&conn, "src/storage/usage.rs").unwrap(),
            vec!["e1"]
        );
        assert_eq!(
            entities_for_file(&conn, "storage/usage.rs").unwrap(),
            vec!["e1"]
        );
        assert!(
            entities_for_file(&conn, "knowledge/other.md")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn never_delivered_excludes_delivered_and_pruned() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();
        insert_entity(&conn, "e1", "knowledge/x.md");
        insert_entity(&conn, "e2", "knowledge/y.md");
        insert_entity(&conn, "e3", "knowledge/z.md");
        conn.execute("UPDATE entities SET status = 'pruned' WHERE id = 'e3'", [])
            .unwrap();
        let did = record_delivery(&conn, DeliveryKind::Search, None).unwrap();
        record_delivered(&conn, did, &[("e1".to_string(), DeliveryTier::Full)]).unwrap();
        let mut dead = never_delivered(&conn).unwrap();
        dead.sort();
        assert_eq!(dead, vec!["e2".to_string()]);
    }

    #[test]
    fn sweep_removes_expired_telemetry_keeps_recent() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();
        insert_entity(&conn, "e1", "knowledge/x.md");

        let old = canonical_rfc3339(chrono::Utc::now() - chrono::Duration::days(40));
        conn.execute(
            "INSERT INTO events (event_type, payload, created_at) VALUES ('session_start', '{}', ?)",
            rusqlite::params![old],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO events (event_type, payload, created_at) VALUES ('session_start', '{}', ?)",
            rusqlite::params![now_rfc3339()],
        )
        .unwrap();
        // Old delivery + usage row should cascade-delete; recent one stays.
        conn.execute(
            "INSERT INTO deliveries (kind, closed, created_at) VALUES ('pack', 1, ?)",
            rusqlite::params![old],
        )
        .unwrap();
        let old_did: i64 = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO entity_usage (delivery_id, entity_id, outcome, created_at) VALUES (?, 'e1', 'hit', ?)",
            rusqlite::params![old_did, old],
        )
        .unwrap();
        let new_did = record_delivery(&conn, DeliveryKind::Pack, None).unwrap();
        record_delivered(&conn, new_did, &[("e1".to_string(), DeliveryTier::Full)]).unwrap();

        let swept = sweep_old_telemetry(&conn, 30).unwrap();
        assert_eq!(swept, 1);

        let events: i64 = conn
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(events, 1);
        let usage_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM entity_usage", [], |r| r.get(0))
            .unwrap();
        assert_eq!(usage_rows, 1);
        let deliveries: i64 = conn
            .query_row("SELECT COUNT(*) FROM deliveries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(deliveries, 1);
    }

    #[test]
    fn maybe_sweep_gates_on_meta_timestamp() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();

        // First call sweeps and stamps the gate.
        assert!(maybe_sweep_telemetry(&conn).is_some());
        assert!(crate::storage::get_meta(&conn, "last_telemetry_sweep").is_some());

        // Inside the 24h window the gate holds.
        assert_eq!(maybe_sweep_telemetry(&conn), None);

        // Backdate the stamp past the window — the sweep fires again.
        let old = canonical_rfc3339(chrono::Utc::now() - chrono::Duration::hours(25));
        crate::storage::set_meta(&conn, "last_telemetry_sweep", &old).unwrap();
        assert!(maybe_sweep_telemetry(&conn).is_some());
    }

    #[test]
    fn sweep_keeps_boundary_day_delivery() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();
        // A row one hour inside retention must survive the sweep —
        // string-compare cutoffs make boundary precision exact.
        let did = record_delivery(&conn, DeliveryKind::Pack, None).unwrap();
        let inside = chrono::Utc::now() - chrono::Duration::days(30) + chrono::Duration::hours(1);
        conn.execute(
            "UPDATE deliveries SET created_at = ? WHERE id = ?",
            rusqlite::params![inside.to_rfc3339(), did],
        )
        .unwrap();

        sweep_old_telemetry(&conn, 30).unwrap();
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM deliveries WHERE id = ?",
                rusqlite::params![did],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "delivery inside retention must survive the sweep");
    }

    #[test]
    fn never_delivered_counts_boundary_day_delivery() {
        let storage = Storage::open_memory().unwrap();
        let conn = storage.conn();
        insert_entity(&conn, "e1", "knowledge/x.md");
        let did = record_delivery(&conn, DeliveryKind::Pack, None).unwrap();
        record_delivered(&conn, did, &[("e1".to_string(), DeliveryTier::Full)]).unwrap();
        // Delivery 30 minutes after `since` must count — the entity
        // was delivered inside the window and is not dead weight.
        let since = chrono::Utc::now() - chrono::Duration::hours(1);
        conn.execute(
            "UPDATE deliveries SET created_at = ? WHERE id = ?",
            rusqlite::params![(since + chrono::Duration::minutes(30)).to_rfc3339(), did],
        )
        .unwrap();

        let out = never_delivered_since(&conn, &since.to_rfc3339()).unwrap();
        assert!(out.iter().all(|id| id != "e1"), "got: {out:?}");
    }
}
