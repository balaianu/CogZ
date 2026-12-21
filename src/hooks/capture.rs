//! CLI handler for `cogz capture-event`.
//!
//! Reads the event type and optional prompt/tool fields, dispatches
//! to the lifecycle handler, and prints the context pack (if any)
//! to stdout for the agent to consume as injected context.
//!
//! When `hook_json` is true, output is wrapped in the JSON format
//! expected by agent hook systems (Claude Code / Devin compatible):
//! `{"hookSpecificOutput": {"hookEventName": "...", "additionalContext": "..."}}`.
//! If no `.cogz/` directory is found, prints nothing and exits silently.

use std::path::Path;
use std::sync::Arc;

use crate::embed::NliModel;
use crate::hooks::lifecycle::{
    LifecycleError, LifecycleEvent, LifecycleInput, handle_lifecycle_event,
};
use crate::hooks::payload::{HookStdinFields, parse_hook_payload, parse_hook_stdin};
use crate::storage::Storage;

/// Error during capture-event execution.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("lifecycle error: {0}")]
    Lifecycle(#[from] LifecycleError),
    #[error("config error: {0}")]
    Config(#[from] crate::config::ConfigError),
    #[error("storage error: {0}")]
    Storage(#[from] crate::storage::StorageError),
    #[error(
        "invalid event type '{0}': expected session_start, prompt_submit, pre_tool_use, post_tool_use, file_save, session_end, or stop"
    )]
    InvalidEvent(String),
    #[error("failed to read prompt file {path}: {source}")]
    PromptFile {
        path: String,
        source: std::io::Error,
    },
}

/// Result of a capture-event call.
pub struct CaptureResult {
    pub event_id: Option<i64>,
    pub observation_id: Option<String>,
    pub context_pack: Option<crate::context::ContextPack>,
    pub reindex_summary: Option<crate::hooks::lifecycle::ReindexSummary>,
    pub notices: Option<String>,
    pub consolidation_summary: Option<crate::hooks::lifecycle::ConsolidationSummary>,
    pub suggestion_count: Option<usize>,
    /// Text the caller should print to stdout — the hook JSON
    /// envelope, or the rendered pack + notice. Empty when there is
    /// nothing to emit; the caller skips printing, which is how hook
    /// consumers see a no-op. Libraries return strings; binaries
    /// print them.
    pub emission: String,
}

impl CaptureResult {
    /// All-None result for the silent-skip early exits. Emission is
    /// empty: hook consumers treat absent stdout as a no-op, while a
    /// bare `{}` matches no strict output schema (Devin post_compact
    /// rejects it as invalid JSON output).
    fn empty(emission: &str) -> Self {
        Self {
            event_id: None,
            observation_id: None,
            context_pack: None,
            reindex_summary: None,
            notices: None,
            consolidation_summary: None,
            suggestion_count: None,
            emission: emission.to_string(),
        }
    }
}

/// Input parameters for `capture-event`, grouping the optional fields
/// to keep the function signature under clippy's argument limit.
pub struct CaptureInput<'a> {
    pub repo: &'a Path,
    pub event_str: &'a str,
    pub prompt: Option<&'a str>,
    pub prompt_file: Option<&'a str>,
    pub tool_name: Option<&'a str>,
    pub tool_result: Option<&'a str>,
    pub file_path: Option<&'a str>,
    pub hook_json: bool,
    pub fts_only: bool,
    pub hook_format: crate::hooks::format::HookFormat,
    /// Record the event and run the lifecycle but emit nothing. For
    /// hook firings whose consumer event cannot inject context
    /// (compact events on most agents) — empty stdout is the only
    /// no-op shape that validates everywhere.
    pub record_only: bool,
}

/// Run `cogz capture-event` — the CLI entry point for hook integration.
/// Returns the result plus `emission`, the text the binary prints to
/// stdout.
///
/// When `hook_json` is true:
/// - If no `.cogz/` is found, emission is empty (silent skip).
/// - Context packs are wrapped in `hookSpecificOutput.additionalContext`.
/// - Events without context packs emit nothing.
/// - Stdin is parsed for hook payload fields (prompt, tool_name,
///   tool_response, etc.) when the corresponding CLI args are not set.
///
/// When `fts_only` is true:
/// - Skips ONNX model creation entirely (no model loading overhead).
/// - Context assembly uses FTS-only search (fast, ~2s instead of ~40s).
pub fn run_capture_event(input: &CaptureInput) -> Result<CaptureResult, CaptureError> {
    run_capture_event_with(input, None)
}

/// Run a capture with `payload` standing in for the process stdin when
/// given. Tests use it: their inherited stdin may never reach EOF.
fn run_capture_event_with(
    input: &CaptureInput,
    payload: Option<&str>,
) -> Result<CaptureResult, CaptureError> {
    let event = LifecycleEvent::parse(input.event_str)
        .ok_or_else(|| CaptureError::InvalidEvent(input.event_str.to_string()))?;

    // Agent hook systems pass event data as JSON on stdin; fields given
    // as CLI args take precedence.
    let stdin = match (input.hook_json, payload) {
        (false, _) => HookStdinFields::default(),
        (true, Some(raw)) => parse_hook_payload(raw, false),
        (true, None) => parse_hook_stdin(),
    };

    let prompt = input.prompt.or(stdin.prompt.as_deref());
    let tool_name = input.tool_name.or(stdin.tool_name.as_deref());
    let tool_result = input.tool_result.or(stdin.tool_result.as_deref());
    let file_path = input.file_path.or(stdin.file_path.as_deref());

    let cogz_dir = input.repo.join(".cogz");
    let config_path = cogz_dir.join("config.toml");

    // Silent skip for hook integrations when no .cogz/ exists.
    if !config_path.exists() {
        if input.hook_json {
            return Ok(CaptureResult::empty(""));
        }
        return Err(CaptureError::Config(
            crate::config::ConfigError::CogzDirMissing(cogz_dir.clone()),
        ));
    }

    let config = crate::config::load(&config_path)?;
    crate::embed::set_ort_download_allowed(config.embedding.auto_download);
    crate::embed::set_fts_only(config.embedding.force_fts_only);
    crate::embed::set_code_embeddings(config.embedding.code_embeddings);
    let db_path = crate::config::resolve_db_path(input.repo, &config.storage.db_path)?;

    if !db_path.exists() {
        if input.hook_json {
            return Ok(CaptureResult::empty(""));
        }
        return Err(CaptureError::Config(crate::config::ConfigError::DbMissing(
            db_path.clone(),
        )));
    }

    // A pending schema migration (an FTS rebuild on a large repo) can
    // outlast the hook's timeout: hand it to the background worker and
    // skip this event rather than hold the agent up. The handoff is
    // not silent — a capture blackout with no visible cause read as a
    // broken system in practice — so the emission carries a notice,
    // and the spawn is debounced: a worker already running or already
    // failing is not helped by a storm of duplicates. Probe errors
    // propagate rather than swallowing to `false`, which would run
    // the migration inline and blow the hook timeout anyway.
    if input.hook_json && crate::storage::needs_migration(&db_path)? {
        let outcome = super::reindex::spawn_reindex_bg(input.repo, false);
        if input.record_only {
            return Ok(CaptureResult::empty(""));
        }
        let notice = if outcome == super::reindex::SpawnOutcome::CircuitOpen {
            "cogz: background indexing failed repeatedly — memory capture paused. \
              Run `cogz index` manually (worker errors are in .cogz/reindex-bg.log)."
        } else {
            "cogz: index schema migration running in the background — memory capture \
              paused until it finishes. Events in this window are not recorded."
        };
        let emission = crate::hooks::format::hook_json(
            &event,
            None,
            None,
            Some(notice),
            input.hook_format,
            Some(input.repo),
            None,
        );
        return Ok(CaptureResult::empty(&emission));
    }

    let storage = Arc::new(Storage::open(&db_path, config.embedding.dimension)?);

    // Read prompt from file if specified, otherwise use inline prompt.
    let prompt_text = match input.prompt_file {
        Some(path) => {
            Some(
                std::fs::read_to_string(path).map_err(|e| CaptureError::PromptFile {
                    path: path.to_string(),
                    source: e,
                })?,
            )
        }
        None => prompt.map(|s| s.to_string()),
    };

    let (query_model, code_model, nli_model) =
        super::capture_models::hook_models(&config, input.fts_only);
    let nli_ref: Option<&dyn NliModel> = nli_model.as_ref().map(|m| m as &dyn NliModel);

    let lifecycle_input = LifecycleInput {
        event,
        prompt: prompt_text.as_deref(),
        tool_name,
        tool_result,
        file_path,
        record_only: input.record_only,
    };

    let output = handle_lifecycle_event(
        &storage,
        &config,
        &cogz_dir,
        &query_model,
        &code_model,
        nli_ref,
        &lifecycle_input,
    )?;

    // Compose stdout text in the requested format — the caller
    // prints it, so the library stays pure for MCP and tests. A
    // record-only call records the event but assembles no pack and
    // emits nothing: compact firings whose native event cannot inject
    // context would otherwise push an output shape the consumer's
    // schema rejects.
    let emission = if input.record_only {
        String::new()
    } else if input.hook_json {
        crate::hooks::format::hook_json(
            &event,
            output.context_pack.as_ref(),
            file_path,
            output.notices.as_deref(),
            input.hook_format,
            Some(input.repo),
            stdin.hook_event_name.as_deref(),
        )
    } else {
        let mut text = String::new();
        if let Some(ref pack) = output.context_pack {
            text.push_str(&crate::hooks::format::context_pack_markdown(
                pack,
                Some(input.repo),
            ));
        }
        if let Some(ref notice) = output.notices {
            text.push_str(notice);
            text.push('\n');
        }
        text
    };

    Ok(CaptureResult {
        event_id: output.event_id,
        observation_id: output.observation_id,
        context_pack: output.context_pack,
        reindex_summary: output.reindex_summary,
        notices: output.notices,
        consolidation_summary: output.consolidation_summary,
        suggestion_count: output.suggestion_count,
        emission,
    })
}

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;
