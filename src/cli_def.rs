//! Clap command-line surface — declarative definitions only.
//! Dispatch lives in main.rs; execution helpers in cli.rs.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

pub use crate::cli_capture::CaptureEventArgs;

/// CogZ — local-first, code-aware engineering cognition runtime.
#[derive(Parser)]
#[command(name = "cogz", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Initialize .cogz/ in a repository.
    Init {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Gitignore all of .cogz/ — nothing is committed to git.
        /// Use this for solo projects where knowledge, rules, and
        /// observations should stay local. Default is team-sharing
        /// mode (knowledge, rules, and observations are committed;
        /// DB is gitignored).
        #[arg(long)]
        local_only: bool,

        /// Wire host-agent MCP + hook config after init.
        /// Comma-separated harness ids (claude-code, cursor, codex,
        /// gemini, copilot, devin) or `auto` to configure every
        /// detected agent.
        #[arg(long)]
        configure: Option<String>,

        /// With --configure: write user-level (global) agent config
        /// instead of project files.
        #[arg(long, requires = "configure")]
        global: bool,
    },

    /// Write host-agent MCP + hook configuration for this repo.
    /// Merges into existing files (with a .cogz.bak backup) and never
    /// clobbers other servers or hooks.
    Configure {
        /// Harness(es) to configure: claude-code, cursor, codex,
        /// gemini, copilot, devin — comma-separated, or `auto` to
        /// configure every detected agent.
        harnesses: String,

        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Write user-level (global) agent config instead of project
        /// files.
        #[arg(long)]
        global: bool,

        /// Remove cogz entries instead of writing them — unwires the
        /// MCP server and lifecycle hooks, preserving everything else.
        #[arg(long)]
        remove: bool,
    },

    /// Show system status — DB stats, entity counts, stale count.
    Status {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },

    /// Index the repository — scan .cogz/ files and sync to DB.
    Index {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Skip model download. Operates in FTS-only mode.
        #[arg(long)]
        no_download: bool,
    },

    /// Re-index changed files only (incremental sync).
    Reindex {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },

    /// Drop the database (rebuildable from files via `cogz index`).
    Reset {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Also remove observations. Keeps knowledge, rules, config,
        /// and the generated .gitignore. Prints a dry run unless
        /// --confirm is passed.
        #[arg(long)]
        purge: bool,

        /// Apply a --purge reset (without it, --purge only previews).
        #[arg(long)]
        confirm: bool,
    },

    /// Search entities with hybrid FTS + vector search.
    Search {
        /// Search query.
        query: String,

        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Filter by entity type (observation, rule, knowledge, function, class, file, module).
        #[arg(long)]
        entity_type: Option<String>,

        /// Filter by status. Default: active. Use "all" for everything.
        #[arg(long)]
        status: Option<String>,

        /// Max results before graph expansion. Defaults to search.max_results from config.
        #[arg(long)]
        limit: Option<u32>,

        /// Disable graph expansion.
        #[arg(long)]
        no_expand: bool,

        /// Use the code model (CodeRankEmbed) for query embedding instead of
        /// the knowledge model. Applies the CodeRankEmbed query prefix.
        #[arg(long)]
        code: bool,

        /// Only use git history committed before this unix timestamp
        /// for the co-change channel.
        #[arg(long)]
        before: Option<i64>,

        /// Inspection mode: read results without recording usage
        /// telemetry (access counts, delivery rows). Use for humans
        /// or tooling that look at results without consuming them.
        #[arg(long)]
        no_record: bool,
    },

    /// Assemble a context pack for agent consumption.
    Context {
        /// Context mode: cold_start, task, or escalation.
        /// Default: task. cold_start doesn't require a query.
        #[arg(long, default_value = "task")]
        mode: String,

        /// Search query (required for task and escalation modes).
        query: Option<String>,

        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Include stale entities in the context pack.
        #[arg(long)]
        include_stale: bool,

        /// Override the token budget from config.
        #[arg(long)]
        max_tokens: Option<usize>,

        /// Inspection mode: assemble the pack without recording usage
        /// telemetry or closing open deliveries. Use for humans or
        /// tooling that inspect packs without injecting them.
        #[arg(long)]
        no_record: bool,
    },

    /// List mined observation candidates — the review surface the
    /// write-back nudges point at. Nothing is written; confirming a
    /// candidate goes through `create_entity` or a manual file.
    Suggest {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// How far back to mine events and usage, in days.
        #[arg(long, default_value = "7")]
        days: u32,

        /// Max candidates to return.
        #[arg(long, default_value = "10")]
        limit: u32,
    },

    /// Run the MCP server over stdio (for AI agent integration).
    /// The server starts empty; every tool call must specify `repo`.
    McpStdio,

    /// Run background consolidation: promote supported observations
    /// to rules, merge confirmed duplicates. Dedup and contradiction
    /// detection happen automatically on every insert; this runs the
    /// deferred phases.
    Consolidate {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Report what would be consolidated without making changes.
        #[arg(long)]
        dry_run: bool,
    },

    /// Capture a lifecycle event from a host agent hook.
    CaptureEvent(CaptureEventArgs),

    /// Verify a knowledge entity against its referenced code —
    /// re-stamps `verified_against` provenance, clears drift rows,
    /// and reactivates the entity when all references resolve active.
    /// Use after confirming drifted or orphaned knowledge is still
    /// accurate.
    Verify {
        /// Entity UUID to verify. Omit when a selection flag is used.
        entity_id: Option<String>,
        /// Reactivate even when some references are dead.
        #[arg(long)]
        allow_dead_refs: bool,
        /// Batch: verify every entity with drift rows.
        #[arg(long, conflicts_with_all = ["entity_id", "stale", "unverified", "all"])]
        drifted: bool,
        /// Batch: verify every stale file-backed entity.
        #[arg(long, conflicts_with_all = ["entity_id", "unverified", "all"])]
        stale: bool,
        /// Batch: verify living entities with no provenance baseline.
        #[arg(long, conflicts_with_all = ["entity_id", "all"])]
        unverified: bool,
        /// Batch: verify every living file-backed entity.
        #[arg(long, conflicts_with = "entity_id")]
        all: bool,

        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },

    /// Reject a knowledge-layer entity — writes `status: rejected`
    /// into its file, validated against the status lattice. Only
    /// `active` entities can be rejected.
    Reject {
        /// Entity UUID to reject.
        entity_id: String,

        /// Why the entity is rejected — stored as `rejected_reason`
        /// in the file's frontmatter.
        #[arg(long)]
        reason: Option<String>,

        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },

    /// Model management — download, list, clean.
    Models {
        #[command(subcommand)]
        subcommand: ModelsSub,
    },

    /// Health check — DB integrity, model availability, policy violations.
    Doctor {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Report prunable observations (dry-run).
        #[arg(long)]
        prune_observations: bool,

        /// Purge stored telemetry (events, deliveries, entity_usage).
        /// Dry-run lists row counts; --confirm deletes them.
        #[arg(long)]
        purge_telemetry: bool,

        /// Confirm pruning (deletes files, creates tombstones).
        #[arg(long)]
        confirm: bool,

        /// Batch-verify knowledge claims: drifted | stale | unverified | all.
        /// Re-stamps provenance and reports dead references over the
        /// selected queue.
        #[arg(long, value_name = "MODE")]
        verify: Option<String>,
    },

    /// Self-update — download and install the latest release from GitHub.
    /// Use --check to see if an update is available without installing.
    Update {
        /// Check for updates without downloading or installing.
        #[arg(long)]
        check: bool,
    },

    /// Background code reindex — spawned by hooks to catch changes
    /// from non-hook events (branch switches, pulls, merges, human
    /// edits). Not intended for direct use.
    ReindexBg {
        /// Repository root directory.
        #[arg(long)]
        repo: PathBuf,

        /// Database path.
        #[arg(long)]
        db: PathBuf,
    },

    /// Background code embedding — spawned by `cogz index` for large
    /// codebases. Not intended for direct use.
    EmbedBg {
        /// Database path.
        #[arg(long)]
        db: PathBuf,

        /// File containing entity IDs (one per line).
        #[arg(long)]
        ids_file: PathBuf,

        /// Repo .cogz directory — holds .bg.lock for the
        /// single-background-worker gate.
        #[arg(long)]
        cogz_dir: PathBuf,

        /// Code model ID.
        #[arg(long)]
        code_model: String,

        /// Embedding dimension.
        #[arg(long)]
        dimension: usize,

        /// Model idle TTL in seconds (0 = never unload).
        #[arg(long, default_value_t = 300)]
        idle_ttl: u64,

        /// Minimum free memory in MB to load a model (0 = no check).
        #[arg(long, default_value_t = 512)]
        min_free_mb: u64,

        /// Parent holds .bg.lock and is exiting — wait for the lock.
        #[arg(long)]
        lock_held: bool,
    },
}

#[derive(Subcommand)]
pub enum ModelsSub {
    /// Download configured models from HuggingFace.
    Download {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,

        /// Download only the code embedding model.
        #[arg(long)]
        code: bool,

        /// Download only the knowledge embedding model.
        #[arg(long)]
        knowledge: bool,

        /// Download only the NLI model.
        #[arg(long)]
        nli: bool,
    },

    /// Show configured models and download status.
    List {
        /// Repository root directory. Defaults to current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },

    /// Remove broken cache files (.incomplete >1h old, empty refs/main).
    Clean {},
}
