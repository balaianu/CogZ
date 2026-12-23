---
id: b2c276f8-79ed-486a-8e27-be3db4ad9cc5
title: "Embedding provenance — content-hash stamps, model gates, heal-set semantics"
type: knowledge
status: active
created_at: "2026-12-23T11:59:49.540576Z"
updated_at: "2026-12-23T11:59:49.540576Z"
references: ["4ca52cd3-42f5-4483-9a7a-d3f97180894a"]
category: architecture
tags: ["embeddings", "provenance", "schema-v14", "degradation", "heal-set"]
verified_against: ["4ca52cd3-42f5-4483-9a7a-d3f97180894a=f543833c72dccb6d78d6855467f4c3c63ce76810e973b374ab05ae212ffe384a"]
---

# Embedding provenance

Every vector in the vec0 tables carries an answer to two questions:
which content was it computed from, and which model computed it.
Before schema v14 neither question had an answer — a vector was
trusted because it existed, and staleness or foreignness was
invisible.

## The mechanism

- **`embedding_content_hash` side table** (schema v14): one row per
  (entity_id, space), written in the same transaction as the vector
  store. The stamp is the content hash of the embedded text.
- **Write-side healing of changed content**:
  `ids_missing_embeddings` returns an entity when any of three
  conditions hold — no vector row, a vector row with no provenance
  row, or a provenance hash that `IS NOT` the entity's current
  content hash. Changed content therefore re-enters the embed set
  on the next index without any explicit invalidation step.
- **Read-side model gate**: `space_provenance_matches(conn, space,
  model_id)` compares the querying model against the model recorded
  for the space. Mismatch means the tables hold foreign vectors —
  comparing them against this model's query embedding computes
  nonsense similarity, so vector search degrades to FTS until the
  next store wipes and re-embeds. Consulted at every vector-search
  entry point: CLI search, MCP search tools, hook pack assembly.
- **Migration v14 wipe**: rows with vectors but no provenance are
  foreign by definition — the migration deletes them. Cost is a
  one-time re-embed on first index after upgrade.

## The unpinning-writer trap

Production callers pin the hash they embedded. A caller passing an
empty expected hash is still stamped with the entity's current DB
hash when one exists, because the immediate transaction holds the
write lock from the start — the DB hash IS the embedded content's
hash at that moment. Without this fallback, NULL-hash legacy rows
loop in the heal set forever: embedded every index, never stamped,
never healed.

## Failure modes this kills

- Embedding fails mid-run after content changed: previously the
  stale vector silently served wrong-semantics search results
  indefinitely. Now the hash mismatch puts the entity back in the
  heal set.
- Model swap (config change, downgrade, re-download): previously
  old-space vectors were compared against new-space queries —
  garbage similarity with plausible-looking distances. Now the
  space gate degrades to FTS loudly.
