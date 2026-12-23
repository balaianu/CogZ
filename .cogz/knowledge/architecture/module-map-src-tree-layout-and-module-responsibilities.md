---
id: 34a9b2ce-93b0-464d-8b26-43fdde9de2db
title: Module map — src/ tree layout and module responsibilities
type: knowledge
status: active
created_at: "2026-10-28T10:20:46Z"
updated_at: "2026-12-23T11:56:44.540753Z"
references: ["a9d8f4cd-a22a-4e0c-a25a-418c92564dcd"]
category: architecture
tags: ["architecture", "module-map", "orientation", "src-layout"]
verified_against: ["a9d8f4cd-a22a-4e0c-a25a-418c92564dcd=3145d032b6d1c1836af620ad7d3c5b8d852477de0c76889f2cadf8c2423a502c"]
---
Condensed map of `src/` (canonical version in
`docs/design/architecture.md`; layering invariants in the
module-layering entity):

- **Roots:** `lib.rs` (library root), `main.rs`/`cli.rs` +
  `cli_def.rs` (clap entry, command definitions, dispatch),
  `cli_embed.rs`/`cli_events.rs`/`cli_capture.rs` (embedding
  helpers, event/mining surface, capture-event implementation),
  `net.rs` (bounded-timeout HTTP), `seeds.rs` (init seed entries),
  `init.rs` (`cogz init`), `update/` (self-update from GitHub
  releases — checksum fail-closed, sigstore attestation verified
  against signer certificate and release tag),
  `timestamps.rs` (canonical fixed-width RFC 3339 micros — every
  DB write boundary funnels through `now_rfc3339`),
  `volatility.rs` (entity volatility classification behind drift
  tracking), `bg_lock.rs` (single background worker per repo),
  `paths.rs` (per-user filesystem locations shared across modules).
- **`config/`** — typed TOML config, startup validation, and the
  machine-local trust gate: `index.allow` entries are consulted at
  `config::load`, the single funnel every entry point passes.
- **`storage/`** — the only module that writes SQL. `schema.rs` +
  `migrations.rs` + `migrations_vec.rs` (vec-table migration
  cluster, v10-v14) migrations; `crud*.rs` entity ops; `edges.rs`
  graph edges; `embeddings.rs` facade + `embeddings_knn.rs` (the
  three KNN search functions, content-hash provenance gates at
  every entry); `embed_provenance*` (the
  `embedding_content_hash` side table stamping); `events.rs`
  domain log; `graph.rs` + `graph_queries.rs` +
  `graph_orphans.rs` traversal and callers/impact/orphans;
  `mining*.rs` write-path mining; `query.rs`, `status.rs` (state
  machine), `access.rs`, `usage.rs`, `search_terms.rs`.
- **`files/`** — canonical file I/O and file→DB sync:
  `frontmatter.rs` parser + `fm_serialize.rs` emitter +
  `yaml_escape.rs` (double-quoted scalar escaping, single-quote
  doubling per spec); `fm_json.rs` (frontmatter→JSON conversion);
  `entities.rs` (EntityFile read/write); `atomic.rs` (crash-safe
  canonical writes — every write path funnels here, containment
  validated); `scan.rs` (entity-file scanning of `.cogz/`
  subdirectories); `sync.rs`/`sync_ops.rs`, `hash.rs`
  (content_hash/semantic_hash), `embed_sync.rs` (bridges
  files→embeddings without holding the DB lock during inference),
  `events.rs`, `refs.rs` (frontmatter edge sync), `slugs.rs`
  (filename slugs), `duplicates.rs` (duplicate-id reconciliation
  when two files claim one id), `reject.rs` (the file-first
  rejection write path).
- **`embed/`** — model inference: `onnx.rs` (embedding models),
  `nli.rs` + `nli_labels.rs` (contradiction),
  `inference.rs`/`pooling.rs` (batched tokenization, mean
  pooling), `runtime.rs`/`download.rs`/`registry.rs`/
  `resources.rs`/`checksum.rs` (ORT init, hf-hub fetch, model IDs,
  RAM checks, lib verification), `verify.rs` (model-file integrity
  against registry SHA-256 pins — unregistered models refused
  before download), `platform.rs`, `cache.rs`, `model.rs` +
  `model_type.rs`, `suppress.rs`, `similarity.rs`.
- **`search/`** — query orchestration: `hybrid.rs` orchestrator +
  `hybrid_helpers.rs`, `graph_retrieval.rs` (graph-first channel),
  `prf.rs`, `rrf.rs`, `rank.rs` (floor/provenance/MMR),
  `expand.rs` (post-merge BFS), `balance.rs`, `scoring.rs`,
  `coverage.rs` (answer-evidence coverage for the silence gate),
  `describe.rs` (graph path text). Never loads models.
- **`context/`** — pack assembly: `assemble.rs` (tiered-push
  Tier 0/1/2, suspicious-rule filtering), `baseline.rs` (Tier-0
  orientation), `query_sections.rs`, `modes.rs`
  (cold_start/task/escalation), `compress.rs` (chars/4 token
  estimation, budget fitting), `code_map.rs`, `provenance.rs`
  (git provenance for injected rules — last commit + author).
- **`consolidate/`** — `dedup.rs` + `dedup_title.rs` (exact-title
  match bypassing the fuzzy-scan candidate cap), `contradict.rs`,
  `numgate.rs` (deterministic numeric-slot contradiction gate),
  `promote.rs` + `supersede.rs` (canonical-file-first supersession
  writes), `merge.rs` + `merge_candidates.rs` (chain resolution
  through canonical files inside the lock window, never the
  potentially-stale DB copy).
- **`index/`** — code indexing: `mod.rs` orchestrates
  index/reindex/single-file; `parse.rs` shared parsing (raw file
  bytes hashed before lossy tree-sitter extraction — provenance
  hashes must cover what the file actually contains);
  `detection.rs`/`git_diff.rs`/`baseline.rs`/`content_state.rs`
  change detection (content-aware per-file state);
  `reindex.rs` + `reindex_single.rs` processing; `tree_sitter/`
  per-language extractors (Python decorated definitions and Rust
  trait default methods recurse — skipping them drops most OO
  call-graph edges); `gitignore.rs` scanner (machine-layer veto:
  negation patterns cannot un-ignore machine-critical paths);
  `cochange.rs` (git-history co-change mining);
  `code_graph/` + `sync/` entity+edge DB sync; `auto_link.rs`
  knowledge→code mentions; `stale_flagging.rs`; `drift.rs` facade
  + `refstate.rs`; `post_index.rs` (edge repair, backfill, heal —
  tiered bounded passes, never ORDER-BY-then-LIMIT full
  materializations); `verify.rs`; `reanchor.rs` (rename/move
  re-linking — re-reads files at apply time, never trusts the
  detection-time read).
- **`mcp/`** — stateless MCP server: `server.rs` (repo/model
  caching; `resolve_repo` is the single trust choke point — repos
  outside the machine-local allowlist are refused), `repo_open.rs`
  (config+storage open), `repo_cache.rs` (herd
  protection/LRU/staleness), `tools.rs` router (15 tools) +
  `tools_*.rs` per group, `params.rs`/`responses.rs`,
  `validate.rs` (write-tool input validation, non-finite float
  rejection), `entity_helpers.rs` (create with
  dedup/contradiction), `dedup.rs` (re-export facade),
  `update_knowledge.rs`, `status.rs`, `helpers.rs`, `errors.rs`.
- **`hooks/`** — lifecycle: `lifecycle.rs` dispatch +
  `lifecycle_helpers.rs` (telemetry, scoped-pack injection
  scanning), `capture.rs` + `capture_models.rs`, `format.rs`
  (additionalContext JSON), `payload.rs` (capped tolerant stdin
  parsing), `handlers.rs`, `nudge.rs` (write-back nudges),
  `pack.rs`/`pack_record.rs` (hook-time pack assembly and
  record), `reindex.rs` (debounced background spawn).
- **`doctor/`** — `checks.rs` + `checks_analysis.rs` health
  checks (including suspicious-rule-content surfacing),
  `prune.rs` (tombstoning with canonical-path containment —
  DB-derived paths are validated inside the repo before any
  deletion), `telemetry.rs` (agent-activity log purge under user
  control).
- **`security/`** — secret pattern scanning plus the injection
  scanner shared by context assembly, scoped rule packs, and
  doctor — one implementation, because copies of security checks
  drift apart silently.
- **`configure/`** — agent MCP+hook config writer (claude-code,
  cursor, codex, gemini, copilot, devin), semantic merge + backups,
  npm-shim-aware invocation writing.
- **`commands/`** — CLI handlers: index/reindex/status/reset/
  consolidate/verify/reject, `doctor.rs`, `embed_bg.rs`,
  `models.rs`, `reindex_bg.rs`.

File-size ratchet note: most `*_tests.rs` siblings and the
extraction modules above exist because the 400-line ratchet
forces extraction over growth — when a module you need is not
where the map says, look for the nearest extraction-named file
first.
