---
id: b3c4d5e6-0001-4aaa-bbbb-000000000002
title: Context assembly pipeline
type: knowledge
status: active
created_at: "2026-08-28T19:40:00Z"
updated_at: "2026-12-23T12:18:14.099082Z"
references: ["ac43ee1b-2322-4ba1-afcf-cd2464a2d065"]
category: architecture
tags: ["context", "phase-6", "modes", "token-budget"]
verified_against: ["ac43ee1b-2322-4ba1-afcf-cd2464a2d065=9496ce1f565ee05d4c46f52476f2daff7eddfdaf997b5c7085b3ae79a6454548"]
---

The context assembly layer sits on top of search and produces
`ContextPack` — the primary output of CogZ for agent consumption.

## Tiered-push pipeline

- **Tier 0 (baseline)** — identity + top rules. Always ships for
  task and escalation packs when `context.tiered_push` is on.
  `baseline.rs` provides `baseline_rules` and
  `cold_start_sections`.
- **Tier 1 (retrieval)** — search-driven content. Ships whatever
  retrieval returns; an empty result set naturally yields an
  orientation-only pack rather than an error.
- **Tier 2 (overflow/pointer index)** — every dropped entity keeps
  a discoverable entry the agent can pull. Dropping is never
  silent disappearance.

## Module structure

- `src/context/mod.rs` — `ContextPack`, `ContextSection`,
  `PackMetadata`, `DeliveryTier` types
- `src/context/modes.rs` — `ContextMode` enum (cold_start, task,
  escalation)
- `src/context/assemble.rs` — `assemble_context()` orchestrator,
  tiered-push, delivery/usage accounting
- `src/context/baseline.rs` — Tier-0 orientation
- `src/context/compress.rs` — chars/4 token estimation, priority
  sorting, budget fitting
- `src/context/query_sections.rs`, `src/context/code_map.rs`
- `src/context/provenance.rs` — git provenance for injected rules
  (last commit + author), so the agent can weigh a rule's recency

## Injection-time scanning

Committed rules are adversarial input: anything with write access
to the repo plants text that lands inside agent instructions.
Assembly scans rule sections with the shared injection scanner
(one implementation in `security/`, also used by scoped rule packs
and doctor — one implementation, because copies of security
checks drift apart silently). A rule
carrying injection shapes is dropped from the pack with a warn
log and the drop is recorded in metadata — it is never silently
shipped and never silently trusted.

## Token budgeting

The chars/4 heuristic (`estimate_tokens`) approximates token
count. Sections are sorted by source priority (rules >
observations > knowledge > code), then by relevance. The
`fit_budget` function adds sections in priority order until the
budget is exhausted; overflow goes to the Tier-2 pointer index
rather than vanishing.

## Config

The `[context]` section in `config.toml` controls all defaults:
token budget, cold_start limits, task/escalation search
parameters, tiered_push toggle.
