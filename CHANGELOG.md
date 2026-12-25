# Changelog

All notable changes to this project are documented here. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
this project uses [Semantic Versioning](https://semver.org/).

Each tagged release also has full notes in `release-notes/vX.Y.Z.md`;
the release workflow publishes that file as the GitHub release body.
This file keeps a one-line summary per release and collects
unreleased changes until the next version is cut.

## [Unreleased]

## [0.7.2] - 2026-12-25

Maintenance patch — rmcp SDK 3.12.1 to 3.16.0 (exact-pinned pair moved
as a unit), refreshed SHA pins for CI actions, and a hardened release
verify rail that tolerates npm first-publish propagation lag — full
notes in `release-notes/v0.7.2.md`.

## [0.7.1] - 2026-12-23

Packaging-metadata patch — adds the `mcpName` field the official MCP
registry requires as ownership proof; no code changes.

Packaging metadata: `mcpName` field in the npm launcher enables MCP registry publication. No code changes. See `release-notes/v0.7.1.md`.

## [0.7.0] - 2026-12-14

Supply-chain security end-to-end (SHA-256 model pinning, attestation-
verified self-update, committed-clone containment), the npm install
rail (`npx @balaianu/cogz`), `cogz configure --remove` for real
uninstalls, working npm upgrade paths, and the end of silent migration
blackouts — full notes in `release-notes/v0.7.0.md`.


### Security

- The secret scanner no longer refuses files containing URLs with a
  port and an `@` path (`localhost:5173/@vite/client`) or settings like
  `SORT_KEY=created_at`.
- A confirmed `doctor --purge-telemetry` now zeroes freed pages,
  truncates the WAL and vacuums, so purged text is unrecoverable.
- Hook commands shell-quote the binary path, so install paths with `$`,
  backticks or quotes no longer reach `sh -c` unescaped.
- Models and the ONNX Runtime library are never resolved under the
  working directory when `HOME` is unset.
- Rules edited or added since the last commit render as
  `last change: uncommitted (unreviewed)`.

### Correctness

- The MCP server keeps each repo's `force_fts_only`, `auto_download`
  and `code_embeddings` settings to that repo.
- `index.split_identifiers` is recorded per database; changing it
  rewrites existing search terms on the next index.
- `--record-only` hook firings no longer close or log pack deliveries.
- Rule provenance renders for committed rules and no longer needs a
  `git` binary.
- A handed-off `embed-bg` takes `.bg.lock` itself, keeping one
  background worker per repo.
- `get_callers`, `get_impact` and `find_orphans` ignore stale entities;
  `get_impact` keeps the nearest dependents when it hits its limit.
- Changing a file's `id` in place retires the old database row.
- `update_knowledge` rollback and the ONNX Runtime install write
  atomically.
- `doctor --prune-observations --purge-telemetry --confirm` runs both.

### Operations

- Project-scope `cogz configure` writes a portable `cogz` command;
  `--global` writes the absolute binary path. It warns when `cogz` is
  not on PATH or when it would wire a cargo build output.
- The first hook after a schema upgrade hands the migration to a
  background worker instead of running it inside the hook timeout.
- `cogz index` adds new ignore patterns (`.*.tmp`) to generated
  `.cogz/.gitignore` files from older releases.
- CI: the file-size ratchet covers `tests/` and follows shrinking files
  down; the docs check also guards schema version, MSRV and tool counts.

## [0.6.13] - 2026-12-10

Fixes CI dependency drift; serde_json advisory refresh. See `release-notes/v0.6.13.md`.

## [0.6.12] - 2026-11-25

Dependency batch plus a fix for a transitive dependency advisory. See `release-notes/v0.6.12.md`.

## [0.6.11] - 2026-11-22

Dependency batch on top of the v0.6.10 fix. See `release-notes/v0.6.11.md`.

## [0.6.10] - 2026-11-22

Linux binaries no longer crash with SIGILL on CPUs without AVX2. See `release-notes/v0.6.10.md`.

## [0.6.9] - 2026-11-22

Dependency batch clearing five RUSTSEC advisories; CI hygiene. See `release-notes/v0.6.9.md`.

## [0.6.8] - 2026-10-31

Republishes v0.6.7 with the full platform asset set. See `release-notes/v0.6.8.md`.

## [0.6.7] - 2026-10-31

Hook output contracts fixed across supported agents. See `release-notes/v0.6.7.md`.

## [0.6.6] - 2026-10-27

`--hook-json` silent skips emit empty stdout instead of `{}`. See `release-notes/v0.6.6.md`.

## [0.6.5] - 2026-10-26

`configure` repairs stale entries and quotes paths with whitespace. See `release-notes/v0.6.5.md`.

## [0.6.4] - 2026-10-26

`configure` writes commands that work without `~/.local/bin` on PATH. See `release-notes/v0.6.4.md`.

## [0.6.3] - 2026-10-18

Fixes an intermittent Windows failure when two processes open one database. See `release-notes/v0.6.3.md`.

## [0.6.2] - 2026-10-16

Fixes a Windows bug that broke every write path in 0.6.0/0.6.1. See `release-notes/v0.6.2.md`.

## [0.6.1] - 2026-10-16

TLS stack security fixes, accurate MSRV, macOS CI fix. See `release-notes/v0.6.1.md`.

## [0.6.0] - 2026-10-16

Independent audit remediation pass (pre-release hardening). Full notes:
`release-notes/v0.6.0.md`.

### Security

- Extended the secret scanner and made it cover serialized frontmatter,
  not just the body.
- Detect duplicate entity IDs during sync and report them in
  `cogz doctor` — the winning file is deterministic.
- `cogz reset --purge` is safe by default: dry-run first, lock guards,
  WAL checkpoint.
- `update_knowledge` and other write paths enforce MCP input limits.

### Correctness

- Migrations run in a single `BEGIN IMMEDIATE` transaction — a failed
  migration rolls back instead of leaving a partial schema.
- Fixed stdin UTF-8 handling on multi-byte boundaries and recovery of
  truncated hook payloads.
- Tombstone transition errors report the actual current status.
- Replaced `String` error payloads in `ConfigError`/`StorageError`
  with typed variants carrying field names, paths, and source errors.
- Permanent read failures no longer pin the incremental baseline.
- Repository resolution moved off the async runtime thread in MCP
  handlers.
- All float comparisons use total ordering.

### Performance

- `vec_rowid` map (schema v9) removes vec0 `entity_id` full scans on
  every embedding write/delete.
- Reference re-sync is scoped to changed files plus referrers of newly
  created entities; post-index maintenance on `.cogz/` saves is
  debounced.
- Index telemetry timestamps are normalized and indexed; cutoff
  filters are indexable.
- Telemetry sweeps opportunistically (at most once per 24h) instead of
  only at `session_end`; `--days` clamps to the retention window.
- Indexed file size capped via `index.max_file_bytes` (default 1 MiB).
- Co-change mining streams commits in batches instead of buffering
  them all; edge sync consumes parse output instead of re-reading
  sources.
- Background workers are gated to one per repo via `.cogz/.bg.lock`;
  the canonical file lock is bounded.

### Operations

- `cogz configure` preserves user config: format-preserving `toml_edit`
  merges, atomic writes, timestamped backups.
- ORT stderr is captured to a tempfile and replayed on init failure.
- Co-change mining uses `git2` — the `git` binary is no longer needed
  at runtime.
- Library code no longer writes to stdout; hook output is returned and
  printed by the CLI.
- Unknown config keys warn instead of silently passing.
- Measured hook latency documented: `session_start` ~0.4 s,
  `prompt_submit` ~2.7 s FTS-only / ~6 s with models (~790 MB peak).

## [0.5.8] - 2026-10-05

- MCP registry publish automated via GitHub OIDC in the release
  workflow; fixed the OCI package shape.
- Dependency bumps: sha2 0.11, tokenizers 0.23, rmcp 3.5.1.

## [0.5.7] - 2026-10-05

- MCP registry publish assets: `server.json`, publish script, GHCR
  release tags, `glama.json`.
- Reworked the benchmark suite to public pinned corpora and new
  phases.
- Docker build stage pinned to bookworm; `g++` installed for the
  esaxx-rs C++ dependency.

## [0.5.6] - 2026-10-02

- Serialized real-repo index setup in MCP stdio tests.
- Dropped `tokenizers` default features (progressbar) — removes
  indicatif/number_prefix from the tree.

## [0.5.5] - 2026-10-02

- Adapted `walk_descendants` to tree-sitter 0.26 `u32` child indexing.
- Renamed deprecated rmcp `ServerInfo`/`ClientInfo` to
  `ServerConfig`/`ClientConfig`.
- `checks:write` granted to the audit job; external-PR verification
  policy added to AGENTS.md.

## [0.5.4] - 2026-10-02

- OpenSSF Scorecard workflow + badge, CodeQL analysis, `cargo audit`
  in CI.
- `cargo-fuzz` suite over parser and path-safety boundaries.
- Fixed frontmatter roundtrip drift and unbounded category slugs.
- git2 0.21 and rustls 0.23.45 for RUSTSEC advisories.

## [0.5.3] - 2026-10-02

- Measured agent outcomes and honest limits added to the README
  benchmarks.

## [0.5.2] - 2026-10-01

- Telemetry timestamps compare as instants across write formats.
- `hot_file` mining requires cross-day recurrence.
- Doc fact-check sweep (schema v7, silence-gate FTS escape, module
  map); benchmark results refreshed.

## [0.5.1] - 2026-10-01

- `cogz index` prints "already up to date" on a no-op.
- Hot-file mining filtered to indexed files — doc churn no longer
  produces noise nudges.
- Fixed the silence gate discarding literal-title FTS hits.

## [0.5.0] - 2026-10-01

- Windows build fixed via `GetFileInformationByHandle` file identity.
- Seed first-contact corpus on `init`; young-corpus ingestion nudge.
- Hook payloads fixed for Cursor, Copilot, and Gemini.
- Audit fixes: Windows path separators, sync-boundary secret scan,
  panic-safe context packs, telemetry retention.

[Unreleased]: https://github.com/balaianu/CogZ/compare/v0.5.8...HEAD
[0.5.8]: https://github.com/balaianu/CogZ/releases/tag/v0.5.8
[0.5.7]: https://github.com/balaianu/CogZ/releases/tag/v0.5.7
[0.5.6]: https://github.com/balaianu/CogZ/releases/tag/v0.5.6
[0.5.5]: https://github.com/balaianu/CogZ/releases/tag/v0.5.5
[0.5.4]: https://github.com/balaianu/CogZ/releases/tag/v0.5.4
[0.5.3]: https://github.com/balaianu/CogZ/releases/tag/v0.5.3
[0.5.2]: https://github.com/balaianu/CogZ/releases/tag/v0.5.2
[0.5.1]: https://github.com/balaianu/CogZ/releases/tag/v0.5.1
[0.5.0]: https://github.com/balaianu/CogZ/releases/tag/v0.5.0
