//! CogZ CLI entry point.

mod cli;
mod cli_capture;
mod cli_def;
mod cli_embed;
mod cli_events;
mod commands;

use clap::Parser;
use cli_def::{Cli, Commands, ModelsSub};
/// Shared `configure` invocation: resolve home, scope, and the cogz
/// binary path, then write the harness config.
fn run_configure(
    repo: &std::path::Path,
    arg: &str,
    global: bool,
    remove: bool,
) -> anyhow::Result<()> {
    let home =
        std::env::home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
    let scope = if global {
        cogz::configure::Scope::User
    } else {
        cogz::configure::Scope::Project
    };
    if remove {
        print!("{}", cogz::configure::run_remove(repo, arg, scope, &home)?);
    } else {
        print!(
            "{}",
            cogz::configure::run(repo, arg, scope, &home, cogz::configure::invocation())?
        );
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    cli::init_tracing();
    cogz::paths::apply_git_owner_trust();

    let cli = Cli::parse();

    match cli.command {
        Commands::Init {
            repo,
            local_only,
            configure,
            global,
        } => {
            let msg = cogz::init::run(&repo, local_only)?;
            println!("{}", msg);
            match configure {
                Some(arg) => run_configure(&repo, &arg, global, false)?,
                None => {
                    let home = std::env::home_dir()
                        .ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
                    let detected = cogz::configure::detect(&repo, &home);
                    if !detected.is_empty() {
                        println!(
                            "  agents detected: {}\n  wire MCP + hooks: cogz configure auto",
                            detected.join(", ")
                        );
                    }
                }
            }
            Ok(())
        }
        Commands::Configure {
            harnesses,
            repo,
            global,
            remove,
        } => run_configure(&repo, &harnesses, global, remove),
        Commands::Status { repo } => commands::run_status(&repo),
        Commands::Index { repo, no_download } => commands::run_index(&repo, no_download),
        Commands::Reindex { repo } => commands::run_reindex(&repo),
        Commands::Reset {
            repo,
            purge,
            confirm,
        } => commands::run_reset(&repo, purge, confirm),
        Commands::Search {
            query,
            repo,
            entity_type,
            status,
            limit,
            no_expand,
            code,
            before,
            no_record,
        } => cli::run_search(
            &query,
            &repo,
            entity_type,
            status,
            limit,
            no_expand,
            code,
            before,
            no_record,
        ),
        Commands::Context {
            mode,
            query,
            repo,
            include_stale,
            max_tokens,
            no_record,
        } => cli::run_context(
            &mode,
            query.as_deref(),
            &repo,
            include_stale,
            max_tokens,
            no_record,
        ),
        Commands::Suggest { repo, days, limit } => cli_events::run_suggest(&repo, days, limit),
        Commands::McpStdio => cli_events::run_mcp_stdio(),
        Commands::Consolidate { repo, dry_run } => commands::run_consolidate(&repo, dry_run),
        Commands::Verify {
            entity_id,
            allow_dead_refs,
            drifted,
            stale,
            unverified,
            all,
            repo,
        } => {
            let selection = if drifted {
                Some(cogz::index::drift::VerifySelection::Drifted)
            } else if stale {
                Some(cogz::index::drift::VerifySelection::Stale)
            } else if unverified {
                Some(cogz::index::drift::VerifySelection::Unverified)
            } else if all {
                Some(cogz::index::drift::VerifySelection::All)
            } else {
                None
            };
            commands::run_verify(&repo, entity_id.as_deref(), selection, allow_dead_refs)
        }
        Commands::Reject {
            entity_id,
            reason,
            repo,
        } => commands::run_reject(&repo, &entity_id, reason.as_deref()),
        Commands::CaptureEvent(args) => {
            let cli_def::CaptureEventArgs {
                event_type,
                repo,
                prompt,
                prompt_file,
                tool_name,
                tool_result,
                file_path,
                hook_json,
                fts_only,
                hook_format,
                record_only,
            } = args;
            cli_events::run_capture_event(&cogz::hooks::CaptureInput {
                repo: &repo,
                event_str: &event_type,
                prompt: prompt.as_deref(),
                prompt_file: prompt_file.as_deref(),
                tool_name: tool_name.as_deref(),
                tool_result: tool_result.as_deref(),
                file_path: file_path.as_deref(),
                hook_json,
                fts_only,
                hook_format: cogz::hooks::format::HookFormat::parse(&hook_format)
                    .unwrap_or_default(),
                record_only,
            })
        }
        Commands::Models { subcommand } => match subcommand {
            ModelsSub::Download {
                repo,
                code,
                knowledge,
                nli,
            } => commands::run_models_download(&repo, code, knowledge, nli),
            ModelsSub::List { repo } => commands::run_models_list(&repo),
            ModelsSub::Clean {} => commands::run_models_clean(),
        },
        Commands::Doctor {
            repo,
            prune_observations,
            purge_telemetry,
            confirm,
            verify,
        } => commands::run_doctor(&repo, prune_observations, purge_telemetry, confirm, verify),
        Commands::Update { check } => {
            if check {
                match cogz::update::check_latest_version() {
                    Ok(cogz::update::VersionStatus::UpToDate(v)) => {
                        println!("CogZ is up to date (v{})", v)
                    }
                    Ok(cogz::update::VersionStatus::UpdateAvailable { current, latest }) => {
                        println!("Update available: v{} → v{}", current, latest)
                    }
                    Err(e) => anyhow::bail!("update check failed: {}", e),
                }
            } else {
                match cogz::update::run_update() {
                    Ok(msg) => println!("{}", msg),
                    Err(e) => anyhow::bail!("update failed: {}", e),
                }
            }
            Ok(())
        }
        Commands::EmbedBg {
            db,
            ids_file,
            cogz_dir,
            code_model,
            dimension,
            idle_ttl,
            min_free_mb,
            lock_held,
        } => commands::run_embed_bg(&commands::embed_bg::EmbedBgArgs {
            db_path: db,
            ids_file,
            cogz_dir,
            code_model,
            dimension,
            idle_ttl,
            min_free_mb,
            lock_held,
        }),
        Commands::ReindexBg { repo, db } => {
            if let Err(e) = commands::run_reindex_bg(&repo, &db) {
                eprintln!("reindex-bg: error: {}", e);
                std::process::exit(1);
            }
            Ok(())
        }
    }
}
