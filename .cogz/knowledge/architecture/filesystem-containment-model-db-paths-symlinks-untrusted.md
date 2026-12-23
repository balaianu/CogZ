---
id: 20180eea-8907-4213-b15a-1096ed241fab
title: Filesystem containment model — DB paths and committed symlinks are untrusted
type: knowledge
status: active
created_at: "2026-12-23T12:05:33.239518Z"
updated_at: "2026-12-23T12:05:33.239518Z"
references: ["4ca52cd3-42f5-4483-9a7a-d3f97180894a"]
category: architecture
tags: ["containment", "security", "filesystem", "symlinks", "prune"]
verified_against: ["4ca52cd3-42f5-4483-9a7a-d3f97180894a=f543833c72dccb6d78d6855467f4c3c63ce76810e973b374ab05ae212ffe384a"]
---

# Filesystem containment model

CogZ treats the filesystem as a trust boundary in both directions:
what it reads (scanning, indexing) and what it writes or deletes
(tombstones, prune, atomic writes). Two input classes are untrusted
by construction.

## DB-stored paths are untrusted input

The database is derived state — rebuildable, disposable, and
therefore force-addable or corruptible without any file ever being
checked. A row can carry absolute or traversing `file_path` values,
and `base.join(absolute_path)` REPLACES the base — a silent escape.
Consequence: every path read back from the DB is validated before
use. The prune flow is the reference implementation (both phases):

- Tombstone write phase: `rel.is_absolute() || components.any(ParentDir)`
  → refuse with warn, skip the candidate, count it.
- Deletion phase: same test — refuse, keep the row, report the skip.

An out-of-containment path therefore costs a skipped prune, never
an emptied file. The same rule applies anywhere a DB path is
joined onto a base — write the validation first, not after the
first incident.

## Committed symlinks are untrusted input

Anything committed to the repo can plant symlinks. `WalkDir`
follows root links by default, so a committed symlink at
`.cogz/knowledge` (or rules/observations) would import files from
anywhere on disk into the index — embedding them, which is an
exfiltration-shaped copy. `files/scan.rs` requires each canonical
entity root to resolve inside the canonical `.cogz` dir; a legit
symlinked `.cogz` itself resolves consistently and keeps working.

Control-file leaves get the same treatment on the write side:
a symlinked config or lock leaf is refused rather than followed,
because writing through it lands outside the repo.

## Every write path funnels through validated atomic writes

Canonical-file writes go through `files/atomic.rs` (crash-safe
write-replace). The containment validation lives at that funnel so
parallel write paths — sync, MCP writes, consolidation supersede —
cannot each grow their own forgettable guard. When a new write
path appears, the question is never "does it validate?" but "does
it funnel?"

## Failure direction

All containment failures degrade toward inaction: refused scans
mean less indexed, refused writes mean no write, refused deletes
mean the row survives. The failure state is the safe state — an
attacker who breaks the machinery of a gate gains nothing.
