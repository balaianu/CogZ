# Database Schema

CogZ uses SQLite with WAL mode. The schema is versioned via `PRAGMA user_version`. Migrations are forward-only and idempotent.

**Current schema version:** 14

## Tables

### `entities`

Primary entity storage. All entity types (file-backed and code) share this table.

| Column | Type | Notes |
|---|---|---|
| `id` | TEXT PRIMARY KEY | UUID string |
| `type` | TEXT NOT NULL | `observation`, `rule`, `knowledge`, `function`, `class`, `file`, `module` |
| `title` | TEXT | Nullable for code entities |
| `content` | TEXT NOT NULL | Markdown body |
| `properties` | TEXT DEFAULT '{}' | JSON: type-specific fields |
| `file_path` | TEXT | Relative path; null for code entities without files |
| `status` | TEXT DEFAULT 'active' | See entity model state machine |
| `content_hash` | TEXT | SHA-256 of content for change detection. Code entities carry the `v2:` AST structural hash (comments and whitespace are invisible); `verified_against` baselines stamped under the legacy text-normalized scheme are compared via recomputed legacy hashes until they drain |
| `created_at` | TEXT NOT NULL | RFC 3339 timestamp |
| `updated_at` | TEXT NOT NULL | RFC 3339 timestamp |

**Indexes:** `idx_entities_type`, `idx_entities_status`, `idx_entities_file_path`.

### `entities_fts`

FTS5 virtual table (external content table pointing to `entities`).

```sql
CREATE VIRTUAL TABLE entities_fts USING fts5(
    title,
    content,
    content='entities',
    content_rowid='rowid',
    tokenize='porter unicode61'
);
```

Synced via triggers:
- `entities_fts_ai` — AFTER INSERT
- `entities_fts_ad` — AFTER DELETE
- `entities_fts_au` — AFTER UPDATE (delete + insert)

### `edges`

Graph relationships between entities.

| Column | Type | Notes |
|---|---|---|
| `source_id` | TEXT NOT NULL | FK to `entities(id)` |
| `target_id` | TEXT NOT NULL | FK to `entities(id)` |
| `edge_type` | TEXT NOT NULL | See edge types in architecture doc |
| `weight` | REAL DEFAULT 1.0 | Edge weight |
| `created_at` | TEXT NOT NULL | RFC 3339 timestamp |

**Primary key:** `(source_id, target_id, edge_type)` — duplicate edges upsert (weight updated, `created_at` preserved).

**Indexes:** `idx_edges_source`, `idx_edges_target`.

### `code_embeddings`

sqlite-vec virtual table for code entity embeddings.

```sql
CREATE VIRTUAL TABLE code_embeddings USING vec0(
    embedding FLOAT[768],
    entity_id TEXT
);
```

Dimension matches `embedding.dimension` from config. Code and knowledge use separate tables because they use different embedding models with incompatible vector spaces.

### `knowledge_embeddings`

sqlite-vec virtual table for knowledge entity embeddings. Same structure as `code_embeddings`.

### `events`

Domain event log. Only domain events are recorded — never indexing operations. This keeps the table small and meaningful.

| Column | Type | Notes |
|---|---|---|
| `id` | INTEGER PRIMARY KEY | Auto-increment |
| `event_type` | TEXT NOT NULL | See event types below |
| `entity_id` | TEXT | FK to `entities(id)`, nullable |
| `payload` | TEXT DEFAULT '{}' | JSON payload |
| `created_at` | TEXT NOT NULL | RFC 3339 timestamp |

**Indexes:** `idx_events_type`, `idx_events_entity`.

**Event types:** `observation_created`, `observation_edited`, `observation_rejected`, `rule_created`, `rule_edited`, `rule_promoted`, `knowledge_created`, `knowledge_updated`, `knowledge_merged`, `contradiction_found`, `code_changed`, `session_start`, `prompt_submit`, `pre_tool_use`, `post_tool_use`, `file_save`, `session_end`, `stop`.

### `file_index_state`

Per-file record of what content was actually indexed — the content-aware half of change detection.

| Column | Type | Purpose |
|---|---|---|
| `path` | TEXT PRIMARY KEY | Repo-relative source file path. |
| `sha256` | TEXT | Hash of the indexed file bytes. |
| `size` | INTEGER | File size at index time (stat fast path). |
| `mtime_nanos` | INTEGER | Modification time at index time (stat fast path). |

### `meta`

Key-value metadata store.

| Column | Type | Notes |
|---|---|---|
| `key` | TEXT PRIMARY KEY | e.g. `last_indexed_commit` |
| `value` | TEXT NOT NULL | e.g. git SHA |

`split_identifiers` (`"1"`/`"0"`) records whether `search_terms` were derived with identifier splitting; `cogz index` and `reindex-bg` rewrite every row's `search_terms` when the configured value differs.

### `entity_access`

Access tracking (derived, not in canonical files).

| Column | Type | Notes |
|---|---|---|
| `entity_id` | TEXT PRIMARY KEY | FK to `entities(id)` |
| `access_count` | INTEGER DEFAULT 0 | Number of times accessed |
| `last_accessed` | TEXT | RFC 3339 timestamp |

### `deliveries`

Usage instrumentation — one row per context delivery (pack or search result). Derived state, disposable.

| Column | Type | Notes |
|---|---|---|
| `id` | INTEGER PRIMARY KEY | Auto-increment |
| `kind` | TEXT NOT NULL | `pack`, `search`, or `pull` |
| `event_id` | INTEGER | FK to `events(id)`, nullable |
| `closed` | INTEGER DEFAULT 0 | 1 once a new delivery boundary or session_end closes it |
| `created_at` | TEXT NOT NULL | RFC 3339 timestamp |

### `entity_usage`

One row per entity per delivery. `outcome` starts `pending`, becomes `hit` when a post_tool_use touches the entity, or `miss` when the delivery closes without a touch.

| Column | Type | Notes |
|---|---|---|
| `id` | INTEGER PRIMARY KEY | Auto-increment |
| `delivery_id` | INTEGER NOT NULL | FK to `deliveries(id)` |
| `entity_id` | TEXT NOT NULL | FK to `entities(id)` |
| `outcome` | TEXT DEFAULT 'pending' | `pending`, `hit`, `miss` |
| `tier` | TEXT DEFAULT 'full' | `baseline`, `full`, `pointer` — which push tier delivered it |
| `created_at` | TEXT NOT NULL | RFC 3339 timestamp |

**Indexes:** `idx_usage_unique` (delivery_id, entity_id), `idx_usage_delivery`, `idx_usage_entity`, `idx_usage_outcome`.

### `entity_drift`

One row per knowledge reference whose recorded `verified_against` provenance diverges from the referenced entity's current state. Derived state — fully rebuilt by `recompute()` on every index path; never written to canonical files.

| Column | Type | Notes |
|---|---|---|
| `entity_id` | TEXT NOT NULL | FK to `entities(id)` — the knowledge entity |
| `code_id` | TEXT NOT NULL | Referenced entity that diverged |
| `verified_hash` | TEXT | Hash recorded in `verified_against` (NULL when never stamped) |
| `current_hash` | TEXT | Referenced entity's current content hash (NULL when absent) |
| `cause` | TEXT NOT NULL | `changed`, `missing`, `unverified` |

Primary key `(entity_id, code_id)`. **Index:** `idx_drift_entity` on `entity_id` — powers `drift_counts()` batch lookups during search.

### `vec_rowid`

Map from `entity_id` to the vec0 `rowid` of its embedding row, per embedding space. vec0 auxiliary columns carry no index, so filtering `code_embeddings`/`knowledge_embeddings` by `entity_id` is a full vector-table scan — all entity-scoped embedding reads and deletes instead resolve the rowid here and hit vec0 by `rowid` only. KNN queries (`embedding MATCH`) are the vec0 index path and don't use the map.

| Column | Type | Notes |
|---|---|---|
| `entity_id` | TEXT NOT NULL | Entity the embedding belongs to |
| `space` | TEXT NOT NULL | `code` / `knowledge` — matches `EmbeddingSpace::name()` |
| `vec_rowid` | INTEGER NOT NULL | `rowid` of the row in the corresponding vec0 table |

Primary key `(entity_id, space)`. **Index:** `idx_vec_rowid_rowid` on `(space, vec_rowid)` — supports the rowid-subquery deletes.

### `cochange`

Commit-message terms paired with the entities each commit touched. Derived from git history by `cogz index`/`cogz reindex`; never written to canonical files.

| Column | Type | Notes |
|---|---|---|
| `term` | TEXT NOT NULL | Normalized commit-message term |
| `entity_id` | TEXT NOT NULL | Entity whose line range the commit's diff touched |
| `commit_id` | TEXT NOT NULL | Commit hash |
| `commit_ts` | INTEGER NOT NULL | Commit time (Unix seconds) for temporal filtering |

Primary key `(term, entity_id, commit_id)`. **Indexes:** `idx_cochange_term` on `term`, `idx_cochange_entity_ts` on `(entity_id, commit_ts)`.

## Migrations

Migrations are forward-only and idempotent. On a fresh database, all migrations run in order. On an existing database, only new migrations run. All migrations in one `run_migrations` call execute inside a single `BEGIN IMMEDIATE … COMMIT` transaction: the write lock is held before `user_version` is read, so concurrent openers can't race the version check, and a failed migration rolls back cleanly instead of leaving half-applied DDL.

### v1 — Initial schema

Creates all tables, indexes, FTS5 virtual table, FTS5 sync triggers, and vec0 embedding tables. The `embedding_dim` parameter sets the vec0 dimension.

### v2 — Meta table

Adds the `meta` table for key-value metadata (e.g. `last_indexed_commit` for incremental reindex).

### v3 — Split embedding tables

Splits the old single `entity_embeddings` table into `code_embeddings` and `knowledge_embeddings`. Existing embeddings are migrated to the correct table based on entity type, then the old table is dropped.

On fresh databases (v1 already creates the two new tables), this migration is a no-op.

### v4 — Usage instrumentation

Adds `deliveries` (one row per context-pack or search-result delivery, with `closed` lifecycle) and `entity_usage` (one row per delivered entity: `pending` → `hit` | `miss`). Both tables are disposable derived state — they track whether delivered context was used, never canonical content.

### v5 — Delivery tiers

Adds `entity_usage.tier` (`baseline` | `full` | `pointer`, default `full`) recording which push tier delivered each entity — the measurement delivery-layer instrumentation reads. `deliveries.kind` also accepts `pull` (targeted graph-tool results). The migration guards the `ALTER TABLE` with a column-existence check — SQLite has no `ADD COLUMN IF NOT EXISTS`.

### v6 — Knowledge drift

Adds `entity_drift` — per-reference divergence between a knowledge entity's `verified_against` provenance (canonical frontmatter) and the referenced entity's current content hash. Recomputed by the post-index maintenance pass (`flag` → `backfill` → `recompute` → `heal`); `verified_against` itself lives in files, so the table is fully disposable.

### v7 — Git co-change memory

Adds `cochange` — one row per `(term, entity_id, commit_id)` pairing a normalized commit-message term with an entity that commit touched, plus `commit_ts` for temporal filtering. Mined by `cogz index`/`cogz reindex` via libgit2 tree diffs (last 20k commits, merges excluded, zero context lines): each commit's new-side hunk ranges are intersected with current entity `line_start`/`line_end` ranges, so a term maps to the functions and classes its diffs actually touched. Queried by the search co-change channel with inverse-frequency scoring over a bounded quota. Fully derived from repository history — `cogz reset` + `cogz index` rebuilds it. On non-git repos the table simply stays empty.

### v8 — Telemetry timestamp normalization

Normalizes legacy `YYYY-MM-DD HH:MM:SS` timestamps in `events`, `deliveries`, and `entity_usage` to RFC 3339 and adds `idx_events_created_at`, `idx_events_type_created`, `idx_deliveries_created_at` so retention sweeps and cutoff filters use plain indexable comparisons instead of `datetime()` wrapping.

### v9 — `vec_rowid` map

Adds the `vec_rowid` table and backfills it from both vec0 tables — the only deliberate vec0 scan remaining. See the table entry for why it exists.

### v10 — `search_terms` FTS column

Adds `entities.search_terms` (default `''`) and recreates `entities_fts` as a three-column FTS table — `(title, content, search_terms)` — with matching triggers and a full `rebuild`. When `index.split_identifiers` is enabled, `insert_entity`/`update_entity` derive camelCase/PascalCase/digit subtokens from the title into `search_terms`, closing the identifier tokenization gap (`verifyAuthToken` was previously a single opaque unicode61 token). Rows written while the flag is off keep `''`; `bm25` weights the column below title and content (`0.5`). The FTS rebuild is linear in content size: measured at 0.07 s for 2.9k entities (4.6 MB of content) and 2.0 s for 86k entities (138 MB). Hooks never run it inline — a `--hook-json` capture that finds a pending migration spawns `reindex-bg` and returns no output.

#### v11 — Canonical entity timestamps

Rewrites `entities.created_at`/`updated_at` to fixed-width UTC form (`YYYY-MM-DDTHH:MM:SS.ffffffZ`). Entity timestamps arrive as arbitrary valid RFC 3339 from canonical files — mixed UTC offsets and fractional precision make lexicographic order diverge from instant order, which inverted recency ordering and could pick the wrong merge survivor. After this migration the write funnel in `crud` normalizes every write, so string order remains instant order. Rows that fail to parse are left unchanged.


### v12 — Indexed-content state per file

Adds `file_index_state (path PRIMARY KEY, sha256, size, mtime_nanos)` — a record of what content was actually indexed for each source file. Git diff compares the working tree against the baseline commit, but the baseline says what was committed, not what was indexed: a file edited, hook-reindexed, then reverted to baseline content produces an empty diff while the index still carries the intermediate content. Incremental reindex compares disk content against this table (stat fast path, hash on stat mismatch) and reindexes drifted files. Files without a row are treated as drifted, so the first reindex after this migration re-parses everything once — which also heals any drift accumulated before tracking existed.

### v14 — Embedding provenance hardening and vector freshness

Wipes vectors in any space lacking a provenance row — v13 stamped the
current model at first store, falsely blessing legacy vectors of
unknown origin — and adds `embedding_content_hash`, recording which
content bytes each vector was computed from. The heal set now covers
vectors whose hash is missing or mismatched, so a failed re-embed can
no longer leave a stale vector permanently authoritative.

### v13 — Embedding-model provenance per vector space

Adds `embedding_provenance (space PRIMARY KEY, model_id)` — a record of which model produced the vectors in each embedding space. Vectors are only comparable within one model's space, but nothing previously stopped a same-dimension model switch from mixing old and new vectors in one table, silently corrupting semantic search. `store_embeddings` now stamps the space on first write and, on a model change, wipes the foreign vectors so mixed-space similarity can never be computed; wiped entities surface through missing-embedding discovery and re-embed on the next embed run.

## Version checking

`check_version()` verifies the DB schema version matches `SCHEMA_VERSION`. A mismatch returns `SchemaVersionMismatch { db, expected }`. This happens when a newer binary opens an older DB (or vice versa). The fix is `cogz reset` + `cogz index` to rebuild from files.

## Rebuildability

The DB is disposable. `cogz reset` deletes it; `cogz index` rebuilds it from:
- `.cogz/knowledge/`, `.cogz/rules/`, `.cogz/observations/` (file-backed entities)
- Source code (code entities via tree-sitter)
- Frontmatter `references` fields (graph edges)
- AST analysis (structural edges: calls, imports, extends, contains)
- Auto-linking (knowledge → code `auto_references` edges)

Embeddings are recomputed during reindex. The DB is fully derived from files and source code.

## See also

- [Architecture](../design/architecture.md) — system overview
- [Entity Model](../design/entity-model.md) — entity types and state machine
- [Conventions](conventions.md) — file-first invariant
