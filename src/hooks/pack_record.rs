//! What a hook records about a delivered context pack: the delivered
//! entities for usage tracking and the pack shape for later analysis.

use crate::context::ContextPack;

/// The (entity_id, tier) pairs a pack delivered: each section's own
/// tier plus every entity listed in the pointer index as `Pointer`.
pub(super) fn delivered_entries(
    pack: &ContextPack,
) -> Vec<(String, crate::storage::usage::DeliveryTier)> {
    use crate::storage::usage::DeliveryTier;
    let mut entries: Vec<(String, DeliveryTier)> = pack
        .sections
        .iter()
        .map(|s| (s.entity_id.clone(), s.tier))
        .collect();
    entries.extend(
        pack.metadata
            .pointer_ids
            .iter()
            .map(|id| (id.clone(), DeliveryTier::Pointer)),
    );
    entries
}

/// Pack shape (size, sections, pointers, signals) to annotate the
/// delivering event with.
pub(super) fn pack_event_meta(pack: &ContextPack) -> serde_json::Value {
    serde_json::json!({
        "pack": {
            "size_tokens": pack.metadata.size_tokens,
            "sections": pack.sections.len(),
            "pointers": pack.metadata.pointer_ids.len(),
            "search_mode": pack.metadata.search_mode,
            "signals": pack.metadata.signals.as_ref().map(|s| {
                serde_json::json!({
                    "code_strength": s.code_strength,
                    "code_gradient": s.code_gradient,
                    "knowledge_strength": s.knowledge_strength,
                    "knowledge_gradient": s.knowledge_gradient,
                    "answer_coverage": s.answer_coverage,
                })
            }),
        }
    })
}
