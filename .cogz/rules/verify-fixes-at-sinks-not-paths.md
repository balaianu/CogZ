---
id: 2c1e57cd-29df-4088-b87c-f4df279e2828
title: Verify fixes at sinks, not at the path the test happened to exercise
type: rule
status: active
created_at: "2026-12-23T12:11:08.575527Z"
updated_at: "2026-12-23T12:11:08.575527Z"
references: []
confidence: 1
validation_count: 0
supporting_ids: []
---

A vulnerability lives at a sink — the point where damage becomes
possible — not in the diff that fixed one way of reaching it. Tests
exercise paths. A fix validated only on the path its test exercises
leaves every parallel path to the same sink open: the guarded CLI
write with the unguarded MCP write, the scanned main assembly with
the unscanned scoped pack.

When fixing a trust-boundary bug:

1. Name the sink — deletion, write, render-into-instructions,
   whatever the damage point is.
2. Enumerate every path that reaches it — grep the call tree
   forward from the sink, not backward from the bug report.
3. Close or explicitly justify each path in the same fix.
4. Write the regression test against the bypass, not against the
   path you already closed.

A review that reads the diff verifies the diff. A review that
enumerates sinks verifies the system.