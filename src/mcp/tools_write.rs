//! Write tools — create_entity (observation/rule/knowledge),
//! update_knowledge.
//!
//! All write tools follow the file-first invariant: the entity file
//! is written before the DB is touched. The actual write-and-sync
//! logic lives in `helpers.rs` and `update_knowledge.rs`.

use rmcp::{ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult};
use serde_json::json;

use crate::files::frontmatter::FmValue;
use crate::files::{EntityFile, FileEntityType};
use crate::mcp::helpers::{
    auto_title, create_entity_file, mcp_error, mcp_internal_error, mcp_invalid_parameter,
    update_knowledge_file, write_and_sync,
};
use crate::mcp::params::*;
use crate::mcp::responses::tool_success;
use crate::mcp::server::{CogzServer, resolve_repo_blocking};
use crate::mcp::validate::{validate_confidence, validate_uuid_list, validate_write_fields};

pub async fn record_observation(
    server: &CogzServer,
    Parameters(params): Parameters<RecordObservationParams>,
) -> Result<CallToolResult, McpError> {
    let title = params.title.unwrap_or_else(|| auto_title(&params.content));
    validate_write_fields(&title, &params.content, None)?;
    validate_uuid_list("references", params.references.as_deref())?;
    validate_uuid_list("supporting_ids", params.supporting_ids.as_deref())?;
    if let Some(source) = params.source.as_deref() {
        crate::mcp::validate::validate_bounded_field("source", source)?;
    }
    let repo = resolve_repo_blocking(server, &params.repo).await?;
    let storage = repo.storage.clone();
    let config = repo.config.clone();
    let cogz_dir = repo.cogz_dir.clone();
    let query_model = repo.query_model.clone();
    let nli_model = repo.nli_model.clone();

    let result = tokio::task::spawn_blocking(move || {
        let mut entity = EntityFile::new(&title, FileEntityType::Observation, &params.content);

        if let Some(refs) = params.references.as_deref() {
            entity.references = refs.to_vec();
        }

        if let Some(supporting) = params.supporting_ids.as_deref()
            && !supporting.is_empty()
        {
            entity
                .frontmatter
                .insert("supporting_ids", FmValue::Array(supporting.to_vec()));
        }

        let source = params.source.unwrap_or_else(|| "agent".to_string());
        entity.frontmatter.insert("source", FmValue::String(source));
        entity.frontmatter.insert("confidence", FmValue::Float(0.5));

        create_entity_file(
            &storage,
            &config,
            &cogz_dir,
            &entity,
            Some(&query_model),
            Some(&*nli_model),
        )
    })
    .await
    .map_err(|e| mcp_internal_error("spawn_blocking", &e.to_string()))??;

    Ok(tool_success(json!(result)))
}

pub async fn create_rule(
    server: &CogzServer,
    Parameters(params): Parameters<CreateRuleParams>,
) -> Result<CallToolResult, McpError> {
    let title = params.title.unwrap_or_else(|| auto_title(&params.content));
    validate_write_fields(&title, &params.content, None)?;
    validate_uuid_list("references", params.references.as_deref())?;
    validate_confidence(params.confidence)?;
    let repo = resolve_repo_blocking(server, &params.repo).await?;
    let storage = repo.storage.clone();
    let config = repo.config.clone();
    let cogz_dir = repo.cogz_dir.clone();
    let query_model = repo.query_model.clone();
    let nli_model = repo.nli_model.clone();

    let result = tokio::task::spawn_blocking(move || {
        let mut entity = EntityFile::new(&title, FileEntityType::Rule, &params.content);

        if let Some(refs) = params.references.as_deref() {
            entity.references = refs.to_vec();
        }

        let confidence = params.confidence.unwrap_or(1.0);
        entity
            .frontmatter
            .insert("confidence", FmValue::Float(confidence));

        create_entity_file(
            &storage,
            &config,
            &cogz_dir,
            &entity,
            Some(&query_model),
            Some(&*nli_model),
        )
    })
    .await
    .map_err(|e| mcp_internal_error("spawn_blocking", &e.to_string()))??;

    Ok(tool_success(json!(result)))
}

pub async fn create_knowledge(
    server: &CogzServer,
    Parameters(params): Parameters<CreateKnowledgeParams>,
) -> Result<CallToolResult, McpError> {
    validate_write_fields(&params.title, &params.content, params.tags.as_deref())?;
    validate_uuid_list("references", params.references.as_deref())?;
    let repo = resolve_repo_blocking(server, &params.repo).await?;
    let storage = repo.storage.clone();
    let config = repo.config.clone();
    let cogz_dir = repo.cogz_dir.clone();
    let query_model = repo.query_model.clone();

    let result = tokio::task::spawn_blocking(move || {
        let mut entity = EntityFile::new(&params.title, FileEntityType::Knowledge, &params.content);

        entity
            .frontmatter
            .insert("category", FmValue::String(params.category.clone()));

        if let Some(tags) = &params.tags {
            entity
                .frontmatter
                .insert("tags", FmValue::Array(tags.clone()));
        }

        if let Some(refs) = &params.references {
            entity.references = refs.clone();
        }

        write_and_sync(
            &storage,
            &config,
            &cogz_dir,
            &entity,
            "knowledge",
            Some(&query_model),
            None,
        )
    })
    .await
    .map_err(|e| mcp_internal_error("spawn_blocking", &e.to_string()))??;

    Ok(tool_success(json!(result)))
}

pub async fn update_knowledge(
    server: &CogzServer,
    Parameters(params): Parameters<UpdateKnowledgeParams>,
) -> Result<CallToolResult, McpError> {
    validate_write_fields(
        params.title.as_deref().unwrap_or(""),
        &params.content,
        params.tags.as_deref(),
    )?;
    let repo = resolve_repo_blocking(server, &params.repo).await?;
    let storage = repo.storage.clone();
    let cogz_dir = repo.cogz_dir.clone();
    let query_model = repo.query_model.clone();

    let result = tokio::task::spawn_blocking(move || {
        update_knowledge_file(&storage, &cogz_dir, &params, Some(&query_model))
    })
    .await
    .map_err(|e| mcp_internal_error("spawn_blocking", &e.to_string()))??;

    Ok(tool_success(json!(result)))
}

pub async fn verify_knowledge(
    server: &CogzServer,
    Parameters(params): Parameters<VerifyKnowledgeParams>,
) -> Result<CallToolResult, McpError> {
    let repo = resolve_repo_blocking(server, &params.repo).await?;
    let storage = repo.storage.clone();
    let cogz_dir = repo.cogz_dir.clone();
    let allow_dead_refs = params.allow_dead_refs;

    let result = tokio::task::spawn_blocking(move || {
        let opts = crate::index::drift::VerifyOptions { allow_dead_refs };
        let verify_result = crate::index::drift::verify_entity(
            &storage, &cogz_dir, &params.id, &opts,
        )
        .map(|o| {
            json!({
                "id": params.id,
                "refs_stamped": o.stamped,
                "refs_resolved": o.resolved,
                "dead_refs": o.dead_refs,
                "reactivated": o.reactivated,
            })
        })?;

        // A verify call is itself a knowledge moment — the agent just
        // confirmed something holds. If mining has other candidates
        // queued, surface them here while the write path is warm.
        let conn = storage.conn();
        let fresh = crate::hooks::nudge::fresh_suggestions(&conn, "verify_knowledge");
        let write_nudge = (!fresh.is_empty()).then(|| crate::hooks::nudge::format_json(&fresh));

        Ok::<_, crate::index::drift::DriftError>((verify_result, write_nudge))
    })
    .await
    .map_err(|e| mcp_internal_error("spawn_blocking", &e.to_string()))?
    .map_err(|e| mcp_internal_error("verify_knowledge", &e.to_string()))?;

    let (mut result, write_nudge) = result;
    if let Some(nudge) = write_nudge {
        result["write_nudge"] = nudge;
    }
    Ok(tool_success(result))
}

/// Reject an entity through the canonical file path — writes
/// `status: rejected` (+ optional `rejected_reason`) to the entity
/// file, then syncs so the status lattice validates the transition.
pub async fn reject_entity(
    server: &CogzServer,
    Parameters(params): Parameters<RejectEntityParams>,
) -> Result<CallToolResult, McpError> {
    use crate::files::reject::RejectError;
    let repo = resolve_repo_blocking(server, &params.repo).await?;
    let storage = repo.storage.clone();
    let cogz_dir = repo.cogz_dir.clone();

    let (mut result, write_nudge) = tokio::task::spawn_blocking(move || {
        let outcome = crate::files::reject::reject_entity_file(
            &storage,
            &cogz_dir,
            &params.id,
            params.reason.as_deref(),
        )
        .map_err(|e| {
            let (code, msg) = match &e {
                RejectError::NotFound(_) => ("entity_not_found", e.to_string()),
                RejectError::NotEpistemic { .. } => ("invalid_parameter", e.to_string()),
                RejectError::NoFile(_) => ("entity_not_found", e.to_string()),
                RejectError::Storage(crate::storage::StorageError::IllegalTransition {
                    ..
                }) => ("illegal_transition", e.to_string()),
                RejectError::Storage(_) => ("db_error", e.to_string()),
                RejectError::PathOutsideCogz { .. }
                | RejectError::Read { .. }
                | RejectError::Write { .. } => ("file_write_failed", e.to_string()),
                RejectError::Sync { .. } => ("db_error", e.to_string()),
                RejectError::Lock(_) => ("file_lock_timeout", e.to_string()),
            };
            mcp_error(code, &msg)
        })?;

        let conn = storage.conn();
        let fresh = crate::hooks::nudge::fresh_suggestions(&conn, "reject_entity");
        let write_nudge = (!fresh.is_empty()).then(|| crate::hooks::nudge::format_json(&fresh));

        Ok::<_, McpError>((
            json!({
                "id": outcome.id,
                "file_path": outcome.file_path.display().to_string(),
                "status": "rejected",
                "reason": outcome.reason,
            }),
            write_nudge,
        ))
    })
    .await
    .map_err(|e| mcp_internal_error("spawn_blocking", &e.to_string()))??;

    if let Some(nudge) = write_nudge {
        result["write_nudge"] = nudge;
    }
    Ok(tool_success(result))
}

/// Single write entry point for the three knowledge-layer lifecycle
/// classes. Validates per-type requirements, then dispatches to the
/// type-specific implementation.
pub async fn create_entity(
    server: &CogzServer,
    Parameters(params): Parameters<CreateEntityParams>,
) -> Result<CallToolResult, McpError> {
    match params.entity_type.as_str() {
        "observation" => {
            record_observation(
                server,
                Parameters(RecordObservationParams {
                    repo: params.repo,
                    content: params.content,
                    title: params.title,
                    references: params.references,
                    supporting_ids: params.supporting_ids,
                    source: params.source,
                }),
            )
            .await
        }
        "rule" => {
            create_rule(
                server,
                Parameters(CreateRuleParams {
                    repo: params.repo,
                    content: params.content,
                    title: params.title,
                    references: params.references,
                    confidence: params.confidence,
                }),
            )
            .await
        }
        "knowledge" => {
            let title = params
                .title
                .ok_or_else(|| mcp_invalid_parameter("title is required for knowledge entities"))?;
            let category = params.category.ok_or_else(|| {
                mcp_invalid_parameter("category is required for knowledge entities")
            })?;
            crate::mcp::validate::validate_bounded_field("category", &category)?;
            create_knowledge(
                server,
                Parameters(CreateKnowledgeParams {
                    repo: params.repo,
                    title,
                    content: params.content,
                    category,
                    tags: params.tags,
                    references: params.references,
                }),
            )
            .await
        }
        other => Err(mcp_invalid_parameter(&format!(
            "invalid entity_type '{other}': expected observation, rule, or knowledge"
        ))),
    }
}
