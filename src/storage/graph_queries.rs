//! Tool-facing graph queries — callers, impact sets, orphans,
//! knowledge references. Built on `edges`/`graph` primitives; each
//! function answers one structural question an agent actually asks.

use std::collections::{HashMap, HashSet};

use rusqlite::Connection;

use super::StorageError;
use super::crud::{Entity, get_entities_batch};
use super::graph::get_edges_involving_batch;

pub use super::graph_orphans::orphan_code_entities;

/// Structural edge types that make one code entity depend on
/// another. `contains` is excluded — it encodes location, not
/// dependency. `get_impact` traverses these incoming (dependents);
/// `find_orphans` checks their absence.
const DEPENDENCY_EDGE_TYPES: [&str; 3] = ["calls", "imports", "extends"];

/// Edge types that link knowledge entities to code — both manual
/// `references` and generated `auto_references` mark code the
/// knowledge describes. Same set stale-flagging follows.
const KNOWLEDGE_LINK_TYPES: [&str; 2] = ["references", "auto_references"];

/// A node in an impact set: the entity, its hop distance from the
/// seed, and the edge type that first reached it.
#[derive(Debug, Clone)]
pub struct ImpactedEntity {
    pub entity: Entity,
    pub depth: usize,
    pub via_edge: String,
}

/// Active entities with `calls` edges pointing at `entity_id` — "who
/// calls this function?". Stale rows left by moved or deleted code
/// keep their edges and are excluded.
pub fn callers_of(
    conn: &Connection,
    entity_id: &str,
    limit: usize,
) -> Result<Vec<Entity>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT ed.source_id FROM edges ed JOIN entities e ON e.id = ed.source_id \
         WHERE ed.target_id = ?1 AND ed.edge_type = 'calls' AND e.status = 'active' \
         ORDER BY ed.weight DESC, ed.source_id LIMIT ?2",
    )?;
    let ids = stmt
        .query_map(rusqlite::params![entity_id, limit as i64], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    ordered_batch(conn, &ids)
}

/// Transitive active dependents of `entity_id` — entities that break
/// (or may need updating) when the seed changes. BFS over incoming
/// dependency edges up to `max_depth`, nearest first: a level is only
/// entered while `limit` has room, and within a level ids fill it in
/// sorted order. Stale nodes are neither reported nor traversed.
pub fn impact_set(
    conn: &Connection,
    entity_id: &str,
    max_depth: usize,
    limit: usize,
) -> Result<Vec<ImpactedEntity>, StorageError> {
    let mut depth_of: HashMap<String, usize> = HashMap::new();
    let mut via_of: HashMap<String, String> = HashMap::new();
    let mut frontier = vec![entity_id.to_string()];

    for depth in 1..=max_depth {
        if frontier.is_empty() || depth_of.len() >= limit {
            break;
        }
        let mut level: HashMap<String, String> = HashMap::new();
        for (source, target, edge_type) in get_edges_involving_batch(conn, &frontier)? {
            // Incoming only: the frontier node must be the target.
            if DEPENDENCY_EDGE_TYPES.contains(&edge_type.as_str())
                && frontier.contains(&target)
                && source != entity_id
                && !depth_of.contains_key(&source)
            {
                level.entry(source).or_insert(edge_type);
            }
        }
        let candidates: Vec<String> = level.keys().cloned().collect();
        let mut next = active_ids(conn, &candidates)?;
        next.sort();
        next.truncate(limit - depth_of.len());
        for id in &next {
            depth_of.insert(id.clone(), depth);
            via_of.insert(id.clone(), level[id].clone());
        }
        frontier = next;
    }

    let mut ids: Vec<String> = depth_of.keys().cloned().collect();
    ids.sort_by(|a, b| depth_of[a].cmp(&depth_of[b]).then(a.cmp(b)));
    let mut out = Vec::new();
    for entity in ordered_batch(conn, &ids)? {
        out.push(ImpactedEntity {
            depth: depth_of[&entity.id],
            via_edge: via_of[&entity.id].clone(),
            entity,
        });
    }
    Ok(out)
}

/// The subset of `ids` whose entities are active.
fn active_ids(conn: &Connection, ids: &[String]) -> Result<Vec<String>, StorageError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!("SELECT id FROM entities WHERE id IN ({placeholders}) AND status = 'active'");
    let mut stmt = conn.prepare(&sql)?;
    let params: Vec<&dyn rusqlite::ToSql> = ids.iter().map(|i| i as &dyn rusqlite::ToSql).collect();
    let found = stmt
        .query_map(params.as_slice(), |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(found)
}

/// Knowledge-layer entities pointing at `entity_id` via `references`
/// or `auto_references` — the set that goes stale when the seed's
/// behavior changes. Not transitive: these links document the entity
/// directly.
pub fn referencing_knowledge(
    conn: &Connection,
    entity_id: &str,
    limit: usize,
) -> Result<Vec<Entity>, StorageError> {
    let placeholders = KNOWLEDGE_LINK_TYPES
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT DISTINCT e.id FROM entities e \
         JOIN edges ed ON ed.source_id = e.id \
         WHERE ed.target_id = ? AND ed.edge_type IN ({placeholders}) \
         AND e.type IN ('observation', 'rule', 'knowledge') AND e.status = 'active'"
    );
    let mut params: Vec<&dyn rusqlite::ToSql> = vec![&entity_id];
    params.extend(
        KNOWLEDGE_LINK_TYPES
            .iter()
            .map(|t| t as &dyn rusqlite::ToSql),
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params.as_slice(), |r| r.get::<_, String>(0))?;
    let mut ids = Vec::new();
    for r in rows {
        ids.push(r?);
    }
    ids.truncate(limit);
    ordered_batch(conn, &ids)
}

/// Active rules pointing at any of `entity_ids` via `references` or
/// `auto_references` — the rule set governing a group of entities.
/// `referencing_knowledge` serves one entity; this serves a whole
/// file's entity set in one query (file_save edit-scoped delivery).
/// Ordered most-recently-updated first for a stable, recency-favoring
/// ranking.
pub fn rules_referencing(
    conn: &Connection,
    entity_ids: &[String],
    limit: usize,
) -> Result<Vec<Entity>, StorageError> {
    if entity_ids.is_empty() {
        return Ok(Vec::new());
    }
    let target_placeholders = entity_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let link_placeholders = KNOWLEDGE_LINK_TYPES
        .iter()
        .map(|_| "?")
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT DISTINCT e.id FROM entities e \
         JOIN edges ed ON ed.source_id = e.id \
         WHERE ed.target_id IN ({target_placeholders}) \
         AND ed.edge_type IN ({link_placeholders}) \
         AND e.type = 'rule' AND e.status = 'active' \
         ORDER BY e.updated_at DESC, e.id"
    );
    let mut params: Vec<&dyn rusqlite::ToSql> = Vec::new();
    params.extend(entity_ids.iter().map(|id| id as &dyn rusqlite::ToSql));
    params.extend(
        KNOWLEDGE_LINK_TYPES
            .iter()
            .map(|t| t as &dyn rusqlite::ToSql),
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params.as_slice(), |r| r.get::<_, String>(0))?;
    let mut ids = Vec::new();
    for r in rows {
        ids.push(r?);
    }
    ids.truncate(limit);
    ordered_batch(conn, &ids)
}

/// Hydrate ids preserving the caller's order.
pub(super) fn ordered_batch(
    conn: &Connection,
    ids: &[String],
) -> Result<Vec<Entity>, StorageError> {
    let entities = get_entities_batch(conn, ids)?;
    let by_id: HashMap<String, Entity> = entities.into_iter().map(|e| (e.id.clone(), e)).collect();
    let mut out = Vec::with_capacity(ids.len());
    let mut seen = HashSet::new();
    for id in ids {
        if seen.insert(id.clone())
            && let Some(e) = by_id.get(id)
        {
            out.push(e.clone());
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "graph_queries_tests.rs"]
mod tests;
