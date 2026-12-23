---
id: f0ef60f0-bbcb-4435-9909-71b3a07aebbf
title: Canonical timestamps — fixed-width micros, one funnel, lexicographic correctness
type: knowledge
status: active
created_at: "2026-12-23T12:08:46.241238Z"
updated_at: "2026-12-23T12:08:46.241238Z"
references: []
category: architecture
tags: ["timestamps", "canonical-form", "storage", "ordering"]
---

# Canonical timestamps

Every timestamp the system writes funnels through
`timestamps::now_rfc3339()` (or `canonical_rfc3339` for computed
instants) — never `chrono::Utc::now().to_rfc3339()` at the call
site. The canonical form is RFC 3339 with exactly six fractional
digits and a `Z` suffix: `2026-12-23T11:30:00.123456Z`.

## Why fixed-width is load-bearing

Timestamps are stored as TEXT in SQLite and compared as strings —
in ORDER BY clauses, in retention cutoffs, in event sequencing.
String comparison is only chronological comparison when every
value has identical shape. The failure modes of mixed shapes:

- **Variable precision**: `...00.1Z` vs `...00.100000Z` — the
  short form sorts AFTER any longer same-second value because
  `Z` (0x5A) exceeds every digit. A one-digit-micros event appears
  newer than events that follow it.
- **Offset forms**: `+00:00` vs `Z` are the same instant with
  different byte sequences — equality checks miss, dedup
  double-counts, and the two forms sort inconsistently relative
  to each other.
- **Nanosecond emission**: `to_rfc3339()` emits nanos when the
  nanosecond component is nonzero — nine digits against six,
  same class of corruption.

Micros-fixed-width makes the byte length constant, so lexical
order IS chronological order and string equality IS instant
equality. Duration-offset cutoffs (retention windows, event
expiry) go through the same funnel — a cutoff computed in a
different shape would compare incorrectly against the rows it
filters.

## Where the funnel applies

Every DB write boundary: entity creation and update, events,
deliveries, tombstones, telemetry. File frontmatter timestamps
normalize through the same canonicalization on sync, so hand-edited
or historical files (older entities carry offset-form nanosecond
timestamps) converge to one shape in the DB regardless of what the
file says.

Unparseable input passes through unchanged in normalization —
deliberately: file validation rejects malformed timestamps
upstream, so the pass-through is defensive only and a bad string
can never corrupt ordering worse than it already is.
