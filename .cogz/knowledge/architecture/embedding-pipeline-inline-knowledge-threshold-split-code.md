---
id: 255d325d-2e9d-45d9-a66d-557bb689b5c6
title: "Embedding pipeline — inline knowledge, threshold-split code, embed-bg subprocess"
type: knowledge
status: active
created_at: "2026-09-13T21:43:28.248328810+00:00"
updated_at: "2026-12-23T12:18:14.324419Z"
references: ["27d02160-8659-5285-8502-4df96c70537a", "c333b85b-1fea-530e-b07a-c402e21f8909"]
category: architecture
tags: ["architecture", "embedding", "background", "performance"]
verified_against: ["27d02160-8659-5285-8502-4df96c70537a=v2:991be8e50639fe899b0c22b4b7f94f1c133aae6f3b2650c9802114008e446390", "c333b85b-1fea-530e-b07a-c402e21f8909=v2:ddea681ce269a32b70e6d725456acafd2c0ccbcb49368b083e320c39e4329976"]
---

# Embedding pipeline

`embed_synced` processes `synced_entity_ids` ∪ `ids_missing_embeddings` — entities created/updated this sync plus active entities with no vector (the repair pass for model-down/interrupted/dropped embeddings). Entities whose stamped provenance hash matches current content are never re-embedded — presence alone is no longer the test.

**Split strategy:**
- Knowledge entities: always embedded inline — usually <50, fast.
- Code entities: inline only when ≤50 (`INLINE_CODE_THRESHOLD`); above that, deferred to a detached `cogz embed-bg --ids-file <tmp>` subprocess so `cogz index` returns immediately. The child re-opens the DB itself; IDs are passed via a temp file (PID+timestamp name for concurrent safety — see gotcha entry). The spawn itself is gated on `model_files_exist()` — without it a model-less corpus would spawn a useless process on every index.

**Lock pattern** (the reference implementation for lock-drop-infer-reacquire): fetch entity data under `conn()` → drop guard → model inference outside the lock → re-acquire to `store_embeddings`. Never hold the DB lock during ONNX inference.

**Model selection per entity type:** code → CodeRankEmbed (`code_embeddings` vec0 table), knowledge → bge-base (`knowledge_embeddings`). Separate tables because the spaces are incompatible — KNN must never compare across them.

**Provenance layer (schema v14):** every vector store stamps the
`embedding_content_hash` side table in the same transaction; changed
content re-enters the heal set by hash mismatch with no explicit
invalidation, and foreign-model vectors gate vector search off at
read time. Full mechanism in the embedding-provenance entity.

**Availability degradation:** `model_files_exist()` gate before any embed call (including the embed-bg spawn); missing model → skip with warn, entities remain unembedded but are picked up by `ids_missing_embeddings` on the next index once the model exists. Stale-marked code entities and deleted-file tombstones lose their vectors — the vector lives iff the described content exists.