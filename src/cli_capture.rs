//! Args struct for `cogz capture-event` — extracted from cli_def.rs
//! to keep each file under the line budget.

use std::path::PathBuf;

use clap::Args;

/// Capture a lifecycle event. Called by agent hook systems or
/// manually — see cli-reference for per-event behavior.
#[derive(Args)]
pub struct CaptureEventArgs {
    /// Event type: session_start, prompt_submit, pre_tool_use,
    /// post_tool_use, file_save, session_end, stop.
    pub event_type: String,

    /// Repository root directory. Defaults to current directory.
    #[arg(long, default_value = ".")]
    pub repo: PathBuf,

    /// Prompt text (for prompt_submit).
    #[arg(long)]
    pub prompt: Option<String>,

    /// Read prompt from a file (for prompt_submit).
    #[arg(long)]
    pub prompt_file: Option<String>,

    /// Tool name (for pre_tool_use, post_tool_use).
    #[arg(long)]
    pub tool_name: Option<String>,

    /// Tool result summary (for post_tool_use).
    #[arg(long)]
    pub tool_result: Option<String>,

    /// Saved file path, relative to repo root (for file_save).
    #[arg(long)]
    pub file_path: Option<String>,

    /// Wrap output as JSON for agent hook systems
    /// ({"hookSpecificOutput": {...}}). Silent skip if no .cogz/
    /// found.
    #[arg(long)]
    pub hook_json: bool,

    /// Skip model loading — FTS-only search. Much faster but
    /// lower quality ranking. Recommended for hook calls.
    #[arg(long)]
    pub fts_only: bool,

    /// Hook response envelope for agents whose stdout contract
    /// isn't Claude-shaped: `cursor` emits {"additional_context"},
    /// `copilot` emits {"additionalContext"}. Requires --hook-json.
    #[arg(long, value_parser = ["claude", "cursor", "copilot"], default_value = "claude", requires = "hook_json")]
    pub hook_format: String,

    /// Record the event and run the lifecycle; emit nothing on stdout.
    #[arg(long)]
    pub record_only: bool,
}
