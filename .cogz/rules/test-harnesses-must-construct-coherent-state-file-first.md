---
id: 61c6f075-2235-462d-9f74-daf251fbfae1
title: Test harnesses construct coherent state through canonical files — never DB-only shortcuts
type: rule
status: active
created_at: "2026-12-23T12:11:08.575527Z"
updated_at: "2026-12-23T12:11:08.575527Z"
references: []
confidence: 1
validation_count: 0
supporting_ids: []
---

A harness that writes the DB directly to set up a scenario
creates states the production system cannot contain — and then
either tests behavior no user can hit, or worse, "fails" tests
against defenses that are working correctly.

The canonical example: an entity whose DB row says `rejected`
while its file still says `active` is incoherent — production
rejection writes the file first. A prune-protection mechanism that
correctly refuses to delete file-active entities then looks like a
bug, and debugging chases the defense instead of the harness.

Construct scenarios through the same file-first paths production
uses: write the canonical file with the intended status, then sync.
Rollback and corruption scenarios are the deliberate exception —
when the incoherence IS the test subject, say so in the test name
and a comment, or the next reader mistakes it for a shortcut.

A test whose setup bypasses the invariant proves nothing about the
invariant.