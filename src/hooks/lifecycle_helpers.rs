//! Helper functions for lifecycle event handling — extraction from
//! lifecycle.rs: stateless utilities for telemetry truncation, drift
//! notices, scoped rule packs, file-path normalization, busy-retry,
//! and pack assembly. Kept mechanically separate so the handler file
//! stays navigable; nothing here owns policy.

use std::path::Path;
use std::sync::Arc;

use crate::config::Config;
use crate::context::{
    AssembleParams, ContextMode, ContextPack, ContextSection, PackMetadata, assemble_context,
};
use crate::embed::OnnxEmbeddingModel;
use crate::storage::{Storage, events};

use super::lifecycle::LifecycleError;

/// a report. The full queue lives in `cogz doctor`.
const DRIFT_NOTICE_LIMIT: usize = 5;

/// Knowledge entities drifted on references to the saved file's code —
/// the write-time verify cue. `entities_for_file` maps the path to its
/// code entities; `entities_drifted_on` inverts the drift index to find
/// what the edit invalidated. The notice is persistent, not
/// causal-diffed: every save of a file with still-drifted referencers
/// re-surfaces them until someone verifies — same cue-until-closed
/// contract as the read-side footer. Returns None when nothing on the
/// path is drifted.
pub(crate) fn drift_notice_for_path(
    storage: &Arc<Storage>,
    cogz_dir: &Path,
    file_path: &str,
) -> Option<String> {
    let conn = storage.conn();
    let mut entity_ids: Vec<String> = Vec::new();
    for candidate in normalize_file_candidates(file_path, cogz_dir) {
        if let Ok(found) = crate::storage::usage::entities_for_file(&conn, &candidate) {
            entity_ids.extend(found);
        }
    }
    entity_ids.sort();
    entity_ids.dedup();

    let drifted = crate::index::drift::entities_drifted_on(&conn, &entity_ids);
    if drifted.is_empty() {
        return None;
    }

    let mut notice = if drifted.len() == 1 {
        format!(
            "**1 knowledge entity references code in `{file_path}` and drifted since last verified:**"
        )
    } else {
        format!(
            "**{} knowledge entities reference code in `{file_path}` and drifted since last verified:**",
            drifted.len()
        )
    };
    for (id, title) in drifted.iter().take(DRIFT_NOTICE_LIMIT) {
        notice.push_str(&format!("\n- {title} (`{id}`)"));
    }
    if drifted.len() > DRIFT_NOTICE_LIMIT {
        notice.push_str(&format!(
            "\n- … and {} more (`cogz doctor` lists the queue)",
            drifted.len() - DRIFT_NOTICE_LIMIT
        ));
    }
    notice.push_str(
        "\n\nIf still accurate: `cogz verify <id>` (or `verify_knowledge` via MCP) re-stamps \
         provenance. If outdated: update the knowledge file.",
    );
    Some(notice)
}

/// Max rules pushed per edit-scoped delivery — a reminder, not a
/// briefing. Files with more governing rules truncate to the most
/// recently updated.
const SCOPED_RULE_LIMIT: usize = 5;

/// Per-rule content cap (~200 tokens). Full text stays on disk —
/// the pack tells the agent a rule exists and gives enough to act on.
const SCOPED_CONTENT_CHARS: usize = 800;

/// Build an edit-scoped pack for a file_save event: entities on the
/// saved path → active rules referencing them (`references` +
/// `auto_references` edges). The delivery is recorded as
/// `DeliveryKind::Scoped` so its hit rate is measurable separately
/// from packs. Returns None when nothing references the file — the
/// hook stays silent rather than injecting noise.
pub(crate) fn scoped_rules_pack(
    storage: &Arc<Storage>,
    cogz_dir: &Path,
    event_id: Option<i64>,
    file_path: &str,
) -> Option<ContextPack> {
    let conn = storage.conn();

    let mut entity_ids: Vec<String> = Vec::new();
    for candidate in normalize_file_candidates(file_path, cogz_dir) {
        match crate::storage::usage::entities_for_file(&conn, &candidate) {
            Ok(found) => entity_ids.extend(found),
            Err(e) => tracing::warn!("scoped delivery: file lookup failed: {e}"),
        }
    }
    entity_ids.sort();
    entity_ids.dedup();

    let rules = match crate::storage::graph_queries::rules_referencing(
        &conn,
        &entity_ids,
        SCOPED_RULE_LIMIT,
    ) {
        Ok(rules) => rules,
        Err(e) => {
            tracing::warn!("scoped delivery: rule lookup failed: {e}");
            return None;
        }
    };
    if rules.is_empty() {
        return None;
    }

    // Rules on a just-saved file are prime drift candidates — surface
    // the marker so the pack's verify cue reaches edit-scoped pushes too.
    let drift = crate::index::drift::drift_counts(
        &conn,
        &rules.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
    );

    let sections: Vec<ContextSection> = rules
        .iter()
        .map(|rule| {
            let content = if rule.content.chars().count() > SCOPED_CONTENT_CHARS {
                let head: String = rule.content.chars().take(SCOPED_CONTENT_CHARS).collect();
                format!("{head}\n\n…")
            } else {
                rule.content.clone()
            };
            ContextSection {
                source: rule.r#type.clone(),
                entity_id: rule.id.clone(),
                title: rule.title.clone().unwrap_or_else(|| rule.id.clone()),
                content,
                relevance: 0.0,
                graph_path: vec![rule.id.clone()],
                graph_path_description: String::new(),
                tier: crate::storage::usage::DeliveryTier::Full,
                drift_count: drift.get(&rule.id).copied().unwrap_or(0),
                file_path: rule.file_path.clone(),
            }
        })
        .collect();
    let size_tokens: usize = sections.iter().map(|s| s.content.len() / 4).sum();
    let rule_ids: Vec<String> = rules.iter().map(|r| r.id.clone()).collect();

    // Same delivery bookkeeping as packs — scoped is its own kind so
    // hit rates split by delivery moment.
    if let Some(delivery_id) = with_busy_retry("record scoped delivery", || {
        crate::storage::usage::record_delivery(
            &conn,
            crate::storage::usage::DeliveryKind::Scoped,
            event_id,
        )
    }) {
        let entries: Vec<(String, crate::storage::usage::DeliveryTier)> = rule_ids
            .iter()
            .map(|id| (id.clone(), crate::storage::usage::DeliveryTier::Full))
            .collect();
        with_busy_retry("record scoped delivered", || {
            crate::storage::usage::record_delivered(&conn, delivery_id, &entries)
        });
    }
    if let Some(eid) = event_id {
        let meta = serde_json::json!({ "scoped_rules": rule_ids });
        with_busy_retry("annotate event", || {
            events::annotate_event(&conn, eid, &meta)
        });
    }

    Some(ContextPack {
        query: file_path.to_string(),
        mode: ContextMode::Task,
        sections,
        metadata: PackMetadata {
            size_tokens,
            selected_sources: vec!["rule".to_string()],
            dropped_sources: Vec::new(),
            search_mode: "scoped".to_string(),
            pointer_ids: Vec::new(),
            signals: None,
        },
    })
}

/// Entities the agent touched in a tool call. Attribution is
/// approximate: a file read/write credits every entity on that path
/// (file + its functions/classes), and a tool result mentioning a
/// pending entity's title or id credits that entity. Knowledge-entity
/// hits undercount — the agent can act on a rule without re-reading
/// its file.
pub(crate) fn detect_touched_entities(
    conn: &rusqlite::Connection,
    cogz_dir: &Path,
    file_paths: &[&str],
    tool_result: Option<&str>,
) -> Vec<String> {
    let mut ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    for raw in file_paths {
        for candidate in normalize_file_candidates(raw, cogz_dir) {
            match crate::storage::usage::entities_for_file(conn, &candidate) {
                Ok(found) => ids.extend(found),
                Err(e) => tracing::warn!("usage tracking: file lookup failed: {e}"),
            }
        }
    }

    if let Some(text) = tool_result
        && !text.is_empty()
        && let Ok(pending) = crate::storage::usage::pending_entities(conn)
    {
        for (id, title) in pending {
            if text.contains(&id) || (title.len() >= 8 && text.contains(&title)) {
                ids.insert(id);
            }
        }
    }

    ids.into_iter().collect()
}

/// Repo-relative form of a hook-supplied save path, best-effort:
/// absolute paths strip the canonical repo root, relative paths lose
/// their `./` prefix. Stored on file_save events so mining can match
/// `entities.file_path` without knowing `cogz_dir`.
pub(crate) fn repo_relative_path(raw: &str, cogz_dir: &Path) -> String {
    let path = Path::new(raw);
    let repo_root = cogz_dir.parent().unwrap_or_else(|| Path::new("."));
    let repo_abs = std::fs::canonicalize(repo_root).unwrap_or_else(|_| repo_root.to_path_buf());
    for base in [repo_root, repo_abs.as_path()] {
        if let Ok(rel) = path.strip_prefix(base) {
            return crate::index::normalize_path(&rel.to_string_lossy());
        }
    }
    crate::index::normalize_path(raw.trim_start_matches("./"))
}

/// Candidate `entities.file_path` forms for a hook-supplied path.
/// Code entities store repo-relative paths; entity files store
/// cogz-relative paths. cogz_dir may itself be relative (`./.cogz`
/// when --repo is `.`), so strip prefixes against its canonical
/// absolute form too. Returns every form worth matching.
pub(crate) fn normalize_file_candidates(raw: &str, cogz_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let path = Path::new(raw);

    let cogz_abs = std::fs::canonicalize(cogz_dir).unwrap_or_else(|_| cogz_dir.to_path_buf());
    for base in [cogz_dir, cogz_abs.as_path()] {
        if let Ok(rel) = path.strip_prefix(base) {
            out.push(crate::index::normalize_path(&rel.to_string_lossy()));
        }
        if let Some(repo_root) = base.parent()
            && let Ok(rel) = path.strip_prefix(repo_root)
        {
            let rel = crate::index::normalize_path(&rel.to_string_lossy());
            out.push(rel.clone());
            if let Some(inner) = rel.strip_prefix(".cogz/") {
                out.push(inner.to_string());
            }
        }
    }

    // Windows harnesses report `\`-separated paths; entities.file_path
    // stores forward slashes, so candidates must be normalized.
    let trimmed = crate::index::normalize_path(raw.trim_start_matches("./"));
    let trimmed = trimmed.trim_start_matches('/');
    out.push(trimmed.to_string());
    if let Some(inner) = trimmed.strip_prefix(".cogz/") {
        out.push(inner.to_string());
    }

    out.sort();
    out.dedup();
    out
}

/// Lifecycle DB writes retry on transient lock contention: the
/// detached reindex can hold the write lock past busy_timeout, and a
/// dropped close leaks deliveries open until the next boundary. Other
/// errors warn once and give up — telemetry must never break the hook.
pub(crate) fn with_busy_retry<T>(
    what: &str,
    mut f: impl FnMut() -> Result<T, crate::storage::StorageError>,
) -> Option<T> {
    for attempt in 0..4 {
        match f() {
            Ok(v) => return Some(v),
            Err(e) if is_busy(&e) => {
                std::thread::sleep(std::time::Duration::from_millis(150 * (attempt + 1)));
            }
            Err(e) => {
                tracing::warn!("usage tracking: {what} failed: {e}");
                return None;
            }
        }
    }
    tracing::warn!("usage tracking: {what} failed: lock still held after retries");
    None
}

pub(crate) fn is_busy(e: &crate::storage::StorageError) -> bool {
    matches!(
        e,
        crate::storage::StorageError::Sqlite(rusqlite::Error::SqliteFailure(code, _))
            if matches!(
                code.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    )
}

/// Source extensions worth treating as file references inside a
/// prompt. Keeps token extraction cheap — a bare word like `fix`
/// never becomes a file candidate.
const PROMPT_FILE_EXTS: &[&str] = &[
    ".rs", ".py", ".go", ".js", ".jsx", ".ts", ".tsx", ".sh", ".md", ".toml", ".json",
];

/// Tokens in a prompt that look like file paths — either contain a
/// path separator or end in a known source extension. Prompts are the
/// main hit surface on hosts without post_tool_use, and users
/// reference files by path constantly ("fix src/storage/usage.rs").
pub(crate) fn prompt_file_tokens(prompt: &str) -> Vec<String> {
    prompt
        .split(|c: char| c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '(' | ')' | ',' | ';'))
        .filter(|t| {
            t.contains('/') || t.contains('\\') || PROMPT_FILE_EXTS.iter().any(|e| t.ends_with(e))
        })
        .map(crate::index::normalize_path)
        .collect()
}

/// Assemble a context pack, embedding the query with both models
/// when available. The code embedding enables vector search over
/// code entities (functions, classes, files) alongside knowledge.
pub(crate) fn assemble_pack(
    storage: &Arc<Storage>,
    config: &Config,
    query_model: &OnnxEmbeddingModel,
    code_model: &OnnxEmbeddingModel,
    mode: ContextMode,
    query: Option<&str>,
) -> Result<ContextPack, LifecycleError> {
    let knowledge_embedding = query.and_then(|q| {
        use crate::embed::EmbeddingModel;
        query_model
            .embed_query(&[q])
            .ok()
            .and_then(|v| v.into_iter().next())
    });

    let code_embedding = query.and_then(|q| {
        use crate::embed::EmbeddingModel;
        code_model
            .embed_query(&[q])
            .ok()
            .and_then(|v| v.into_iter().next())
    });

    let pack = {
        let conn = storage.conn();
        assemble_context(
            &conn,
            &AssembleParams {
                mode,
                query,
                knowledge_embedding: knowledge_embedding.as_deref(),
                code_embedding: code_embedding.as_deref(),
                max_tokens: None,
                include_stale: false,
                // Hook-fired packs are real deliveries by definition.
                record_usage: true,
            },
            config,
        )?
    };

    Ok(pack)
}
