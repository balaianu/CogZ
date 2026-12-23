---
id: a3eccd6e-c93e-4854-8fa3-24f16c553946
title: DB-derived paths are untrusted input — validate before joining
type: rule
status: active
created_at: "2026-12-23T12:11:08.575527Z"
updated_at: "2026-12-23T12:11:08.575527Z"
references: []
confidence: 1
validation_count: 0
supporting_ids: []
---

The database is derived state: rebuildable, disposable, and
writable without any file ever being checked. Any path read back
from it can be absolute, traversing, or symlink-shaped regardless
of what was ever true on disk.

`base.join(absolute)` REPLACES the base — the escape is silent and
total. Before joining or using a DB-stored path:

- reject `is_absolute()`
- reject any `ParentDir` component
- refuse with a warn and skip — never correct-and-continue, the
  attempt itself is the signal

This applies with most force anywhere destruction is possible:
prune deletion, tombstone writes, reset. A validated skip costs a
report line; an unvalidated join costs arbitrary files. See the
filesystem-containment knowledge entity for the full model.