//! MCP tool parameter structs.
//!
//! Each struct derives `serde::Deserialize` and `schemars::JsonSchema`
//! for automatic JSON Schema generation by rmcp's `#[tool]` macro.
//!
//! `repo` is the first field on every struct — the absolute path to
//! the project root containing `.cogz/`. It is required. The server
//! has no fallbacks; every tool call must specify which repo it
//! targets.

use rmcp::schemars;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct RecordObservationParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    pub content: String,
    /// Short title. Auto-generated from content if omitted.
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub references: Option<Vec<String>>,
    /// UUIDs of observations that this observation supports. Creates
    /// `supports` edges for promotion consolidation.
    #[serde(default)]
    pub supporting_ids: Option<Vec<String>>,
    /// Who or what produced this observation. Default: "agent".
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct QueryObservationsParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub references: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CreateRuleParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    pub content: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub references: Option<Vec<String>>,
    #[serde(default)]
    pub confidence: Option<f64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct QueryRulesParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub references: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CreateKnowledgeParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    pub title: String,
    pub content: String,
    pub category: String,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub references: Option<Vec<String>>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct VerifyKnowledgeParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// UUID of the knowledge entity to verify.
    pub id: String,
    /// Reactivate even when some references are dead — asserts the
    /// claim holds despite missing anchors.
    #[serde(default)]
    pub allow_dead_refs: bool,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct RejectEntityParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// UUID of the entity to reject.
    pub id: String,
    /// Why the entity is rejected — stored as `rejected_reason` in
    /// the file's frontmatter so the verdict carries its evidence.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct UpdateKnowledgeParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    pub id: String,
    pub content: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub references: Option<Vec<String>>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct QueryKnowledgeParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CreateEntityParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// Which lifecycle class to create: `observation` (raw finding,
    /// append-only, unvalidated), `rule` (verified directive, always
    /// delivered in packs, supersede to change), or `knowledge`
    /// (curated reference doc, editable via update_knowledge).
    pub entity_type: String,
    /// Entity body. Required for all types.
    pub content: String,
    /// Title. Required for `knowledge`; auto-generated for
    /// observation/rule when omitted.
    #[serde(default)]
    pub title: Option<String>,
    /// Category — required for `knowledge` (e.g. architecture,
    /// decisions, gotchas). Ignored otherwise.
    #[serde(default)]
    pub category: Option<String>,
    /// `knowledge` only.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// UUIDs of entities this entry references (code or knowledge).
    #[serde(default)]
    pub references: Option<Vec<String>>,
    /// `observation` only: UUIDs of observations this one supports —
    /// creates `supports` edges for promotion consolidation.
    #[serde(default)]
    pub supporting_ids: Option<Vec<String>>,
    /// `observation` only: who or what produced it. Default: "agent".
    #[serde(default)]
    pub source: Option<String>,
    /// `rule` only: confidence 0..1.
    #[serde(default)]
    pub confidence: Option<f64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct QueryEntitiesParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// `observation` | `rule` | `knowledge`. For code entities use
    /// `list_entities` or `search` instead.
    pub entity_type: String,
    /// Status filter. Default: active only; `all` for every status.
    #[serde(default)]
    pub status: Option<String>,
    /// `knowledge` only.
    #[serde(default)]
    pub category: Option<String>,
    /// `knowledge` only.
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    /// `observation`/`rule` only: filter to entities referencing this
    /// target UUID.
    #[serde(default)]
    pub references: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchToolParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    pub query: String,
    #[serde(default)]
    pub entity_type: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub expand: Option<bool>,
    /// Use the code model (CodeRankEmbed) for query embedding. Applies
    /// the CodeRankEmbed query prefix for code-focused search.
    #[serde(default)]
    pub code_search: Option<bool>,
    /// Only use git history committed before this unix timestamp for
    /// the co-change channel.
    #[serde(default)]
    pub before: Option<i64>,
    /// Record this call as a delivery in usage telemetry. Defaults to
    /// true — pass false for inspection reads that must not bump
    /// access counts, open deliveries, or feed mining signals.
    #[serde(default)]
    pub record: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetContextParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub include_stale: Option<bool>,
    #[serde(default)]
    pub max_tokens: Option<usize>,
    /// Record this call as a delivery in usage telemetry. Defaults to
    /// true — pass false to inspect a pack without bumping access
    /// counts, opening a delivery, or closing pending usage as misses.
    #[serde(default)]
    pub record: Option<bool>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetStatusParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ListEntitiesParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    pub entity_type: String,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ConsolidateParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// If true, report what would be consolidated without making changes.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetCallersParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// Entity ID whose callers to find (function, method).
    pub entity_id: String,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetImpactParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// Entity ID to analyze.
    pub entity_id: String,
    /// Max dependency hops to traverse (default 2, capped at 4).
    #[serde(default)]
    pub max_depth: Option<usize>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct FindOrphansParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// Code entity type to check: function, class, file, or module.
    /// Default: functions and classes.
    #[serde(default)]
    pub entity_type: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SuggestObservationsParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// How far back to mine events and usage, in days (default 7).
    #[serde(default)]
    pub days: Option<u32>,
    /// Max candidates to return (default 10, capped at 50).
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CaptureEventParams {
    /// Absolute path to the project root containing `.cogz/`.
    pub repo: String,
    /// Event type: session_start, prompt_submit, pre_tool_use, post_tool_use, file_save, session_end, stop.
    pub event_type: String,
    /// Prompt text (for prompt_submit).
    #[serde(default)]
    pub prompt: Option<String>,
    /// Tool name (for pre_tool_use, post_tool_use).
    #[serde(default)]
    pub tool_name: Option<String>,
    /// Tool result summary (for post_tool_use).
    #[serde(default)]
    pub tool_result: Option<String>,
    /// Saved file path, relative to repo root (for file_save).
    #[serde(default)]
    pub file_path: Option<String>,
}
