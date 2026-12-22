//! CLI helpers — path resolution and command dispatch.
//!
//! These functions are only compiled into the `cogz` binary, not the
//! library crate. They bridge CLI commands to library functionality.

use cogz::storage::Storage;

pub use crate::cli_embed::{embed_query, embed_query_with_model, embed_synced, models_dir};

/// Run the `cogz search` command.
#[allow(clippy::too_many_arguments)]
pub fn run_search(
    query: &str,
    repo: &std::path::Path,
    entity_type: Option<String>,
    status: Option<String>,
    limit: Option<u32>,
    no_expand: bool,
    code: bool,
    before: Option<i64>,
    no_record: bool,
) -> anyhow::Result<()> {
    let (config, storage) = crate::commands::open_repo_for_cli(repo)?;

    // Embed the query with both models for dual-channel search.
    // When --code is set, only the code model is used.
    // When --code is not set, both models are used (knowledge + code).
    let knowledge_emb = if code {
        None
    } else {
        embed_query_with_model(&config, query, false)
    };
    let code_emb = embed_query_with_model(&config, query, true);

    let embeddings = cogz::search::QueryEmbeddings {
        knowledge: knowledge_emb.as_deref(),
        code: code_emb.as_deref(),
    };

    let params = cogz::search::SearchParams {
        entity_type,
        status,
        limit: limit.unwrap_or(config.search.max_results),
        expand: !no_expand,
        max_hops: if no_expand {
            0
        } else {
            config.context.task_max_hops
        },
        include_tests: true,
        silence_gate: true,
        window_quota: true,
        before_ts: before,
        record_usage: !no_record,
    };

    let results = {
        let conn = storage.conn();
        let results = cogz::search::search(&conn, query, embeddings, &params, &config.search)?;
        // Same usage tracking as the MCP path — a CLI pull is still a
        // pull. Best-effort: tracking failure must not fail the search.
        // Inspection runs (--no-record) skip it entirely.
        if !no_record {
            let delivered: Vec<(String, cogz::storage::usage::DeliveryTier)> = results
                .results
                .iter()
                .map(|r| {
                    (
                        r.entity.id.clone(),
                        cogz::storage::usage::DeliveryTier::Full,
                    )
                })
                .collect();
            match cogz::storage::usage::record_delivery(
                &conn,
                cogz::storage::usage::DeliveryKind::Search,
                None,
            ) {
                Ok(delivery_id) => {
                    if let Err(e) =
                        cogz::storage::usage::record_delivered(&conn, delivery_id, &delivered)
                    {
                        eprintln!("usage tracking: record delivered failed: {e}");
                    }
                }
                Err(e) => eprintln!("usage tracking: record delivery failed: {e}"),
            }
            let result_ids: Vec<String> = results
                .results
                .iter()
                .map(|r| r.entity.id.clone())
                .collect();
            if let Err(e) = cogz::storage::usage::record_pointer_conversions(&conn, &result_ids) {
                eprintln!("usage tracking: pointer conversion failed: {e}");
            }

            // Query telemetry — the MCP path logs the same event. CLI
            // searches are the more common path in practice; without this
            // the search_miss mining signal starves.
            if let Err(e) = cogz::storage::events::record_event(
                &conn,
                cogz::storage::events::EventType::SearchPerformed,
                None,
                &serde_json::json!({
                    "query": query,
                    "returned": results.results.len(),
                    "filtered": results.filtered_count,
                    "code_search": code,
                }),
            ) {
                eprintln!("search_performed event: {e}");
            }
        }
        results
    };

    println!("Search mode: {}", results.search_mode.as_str());
    println!("Results: {}\n", results.results.len());

    for (i, result) in results.results.iter().enumerate() {
        let title = result.entity.title.as_deref().unwrap_or("(untitled)");
        let relevance = if result.relevance > 0.0 {
            format!("{:.4}", result.relevance)
        } else {
            "expanded".to_string()
        };

        println!(
            "  {}. [{}] {} (relevance: {}){}",
            i + 1,
            result.entity.r#type,
            title,
            relevance,
            if result.drift_count > 0 {
                format!(" ⚠ drift:{}", result.drift_count)
            } else {
                String::new()
            }
        );

        if !result.graph_path_description.is_empty() {
            println!("     path: {}", result.graph_path_description);
        }

        let preview: String = result.entity.content.chars().take(120).collect();
        if !preview.is_empty() {
            println!("     {}", preview);
        }
        println!();
    }

    let drifted = results.results.iter().filter(|r| r.drift_count > 0).count();
    if drifted > 0 {
        println!("  ⚠ {drifted} result(s) drifted — review, then `cogz verify <id>` to re-stamp");
    }

    print_write_nudge(&storage, "cli_search");

    Ok(())
}

/// Run the `cogz context` command.
pub fn run_context(
    mode_str: &str,
    query: Option<&str>,
    repo: &std::path::Path,
    include_stale: bool,
    max_tokens: Option<usize>,
    no_record: bool,
) -> anyhow::Result<()> {
    use cogz::context::{AssembleError, ContextMode};

    let mode = ContextMode::parse(mode_str).ok_or_else(|| {
        anyhow::anyhow!(
            "invalid mode '{}': expected cold_start, task, or escalation",
            mode_str
        )
    })?;

    if mode.requires_query() && query.is_none() {
        anyhow::bail!("query is required for {} mode", mode);
    }

    let (config, storage) = crate::commands::open_repo_for_cli(repo)?;

    // Foreign-vector guard — see hooks/pack.rs. The provenance row is
    // compared against the resolved id the write path stamps.
    let (knowledge_ok, code_ok) = {
        let conn = storage.conn();
        (
            cogz::storage::embeddings::space_provenance_matches(
                &conn,
                cogz::storage::embeddings::EmbeddingSpace::Knowledge,
                &cogz::embed::resolve_model_id(
                    cogz::embed::ModelType::Knowledge,
                    &config.embedding.knowledge_model,
                ),
            ),
            cogz::storage::embeddings::space_provenance_matches(
                &conn,
                cogz::storage::embeddings::EmbeddingSpace::Code,
                &cogz::embed::resolve_model_id(
                    cogz::embed::ModelType::Code,
                    &config.embedding.code_model,
                ),
            ),
        )
    };
    let knowledge_embedding = query.and_then(|q| {
        if knowledge_ok {
            embed_query(&config, q)
        } else {
            None
        }
    });
    let code_embedding = query.and_then(|q| {
        if code_ok {
            embed_query_with_model(&config, q, true)
        } else {
            None
        }
    });

    let params = cogz::context::AssembleParams {
        mode,
        query,
        knowledge_embedding: knowledge_embedding.as_deref(),
        code_embedding: code_embedding.as_deref(),
        max_tokens,
        include_stale,
        record_usage: !no_record,
    };

    let pack = {
        let conn = storage.conn();
        // A pulled pack is the same delivery boundary as a pushed one.
        // Inspection runs (--no-record) never close deliveries — a read
        // must not resolve pending usage as misses.
        if !no_record && let Err(e) = cogz::storage::usage::close_open_deliveries(&conn) {
            eprintln!("usage tracking: close deliveries failed: {e}");
        }
        let pack =
            cogz::context::assemble_context(&conn, &params, &config).map_err(|e| match e {
                AssembleError::QueryRequired(m) => {
                    anyhow::anyhow!("query is required for {} mode", m)
                }
                other => anyhow::anyhow!("{other}"),
            })?;
        if !no_record {
            let mut delivered: Vec<(String, cogz::storage::usage::DeliveryTier)> = pack
                .sections
                .iter()
                .map(|s| (s.entity_id.clone(), s.tier))
                .collect();
            delivered.extend(
                pack.metadata
                    .pointer_ids
                    .iter()
                    .map(|id| (id.clone(), cogz::storage::usage::DeliveryTier::Pointer)),
            );
            match cogz::storage::usage::record_delivery(
                &conn,
                cogz::storage::usage::DeliveryKind::Pack,
                None,
            ) {
                Ok(delivery_id) => {
                    if let Err(e) =
                        cogz::storage::usage::record_delivered(&conn, delivery_id, &delivered)
                    {
                        eprintln!("usage tracking: record delivered failed: {e}");
                    }
                }
                Err(e) => eprintln!("usage tracking: record delivery failed: {e}"),
            }
        }
        pack
    };

    println!("Context pack (mode: {})", pack.mode);
    println!(
        "Query: {}",
        if pack.query.is_empty() {
            "(none)"
        } else {
            &pack.query
        }
    );
    println!("Search mode: {}", pack.metadata.search_mode);
    println!("Sections: {}", pack.sections.len());
    println!("Token estimate: {}", pack.metadata.size_tokens);

    if !pack.metadata.dropped_sources.is_empty() {
        println!(
            "\nDropped: {} sections over token budget",
            pack.metadata.dropped_sources.len()
        );
    }

    println!("\n---\n");
    for (i, section) in pack.sections.iter().enumerate() {
        let relevance = if section.relevance > 0.0 {
            format!("{:.4}", section.relevance)
        } else {
            "—".to_string()
        };

        println!(
            "## {}. [{}] {} (relevance: {}){}\n",
            i + 1,
            section.source,
            section.title,
            relevance,
            if section.drift_count > 0 {
                format!(
                    " ⚠ drift: {} ref(s) changed since verified",
                    section.drift_count
                )
            } else {
                String::new()
            }
        );

        if section.graph_path.len() > 1 {
            if !section.graph_path_description.is_empty() {
                println!("  graph path: {}\n", section.graph_path_description);
            } else {
                println!(
                    "  graph path: {} -> {}\n",
                    section.graph_path.first().unwrap_or(&section.entity_id),
                    section.entity_id
                );
            }
        }

        println!("{}\n", section.content);
    }

    let drifted = pack.sections.iter().filter(|s| s.drift_count > 0).count();
    if drifted > 0 {
        println!(
            "---\n⚠ {drifted} section(s) drifted — review, then `cogz verify <id>` to re-stamp"
        );
    }

    print_write_nudge(&storage, "cli_context");

    Ok(())
}

/// Append a write-back nudge to CLI output — measured usage says agents
/// pull via `cogz search`/`cogz context`, not MCP, so the CLI is the
/// surface nudges must reach. Best-effort: a nudge failure never fails
/// the command.
fn print_write_nudge(storage: &Storage, surface: &str) {
    let conn = storage.conn();
    // Mining reads untrusted tool-output payloads — a panic there must
    // not turn a successful search into a failed command.
    let fresh = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        cogz::hooks::nudge::fresh_suggestions(&conn, surface)
    }))
    .unwrap_or_else(|_| {
        eprintln!("write nudge: mining panicked — skipped");
        Vec::new()
    });
    if !fresh.is_empty() {
        println!("\n{}", cogz::hooks::nudge::format_markdown(&fresh));
    }
}

/// Install the stderr tracing subscriber (`RUST_LOG`, default `warn`).
pub fn init_tracing() {
    use std::io::IsTerminal;

    // Diagnostics never go to stdout: MCP stdio uses stdout as the
    // transport, and hook commands emit machine-readable JSON there.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
}
