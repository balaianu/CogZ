---
id: fafa51e8-83a0-41cf-896d-78ac2f4ad720
title: Hook and event lifecycle — capture-event as single entry point
type: knowledge
status: active
created_at: "2026-09-13T21:42:37.625349447+00:00"
updated_at: "2026-12-23T12:18:14.535816Z"
references: ["59203bdf-b181-50bc-94c2-eb5e755667c7", "2f2833b0-4956-5683-8c29-b5b06ede478c"]
category: architecture
tags: ["architecture", "hooks", "events", "lifecycle"]
verified_against: ["2f2833b0-4956-5683-8c29-b5b06ede478c=v2:dd255e7e7a2f3ebf50f2bb303b96efaaab33695f3f44d5ac6bee786fa73c5e81", "59203bdf-b181-50bc-94c2-eb5e755667c7=v2:c21e82e7dffb8ef3f271966c113c34f6665e2cd6f5ff242b4bf0a88c4ef4df71"]
---

# Hook and event lifecycle

`cogz capture-event <type>` is the single CLI entry point for all agent lifecycle events — the binary IS the hook handler (no wrapper scripts; see decisions knowledge). `run_capture_event` dispatches to `handle_lifecycle_event`.

**Input paths:** fields come from CLI args first; with `--hook-json` the remainder is parsed from stdin JSON (Claude Code / Devin hook payload shape: `prompt`, `tool_name`, `tool_response.output|error`, `tool_input.file_path`). Stdin capped at 1MB — larger tool outputs are truncated but the event still records. Remaining bytes are drained via `io::sink()` so the pipe doesn't break.

**Per-event behavior:**
- `session_start` / `prompt_submit` → assemble context pack → printed to stdout (or wrapped as `hookSpecificOutput.additionalContext` with --hook-json).
- `pre_tool_use` / `post_tool_use` → event recorded only (audit trail). The agent decides salience via `create_entity` — deliberate design: observation judgment is the agent's job, not the hook's.
- `file_save` → incremental code reindex + stale-knowledge flagging, then
  two push surfaces: a scoped rules pack (entities on the saved path →
  governing rules) when no pack exists, and a **write-time drift notice** —
  Scoped packs pass through the same injection scanner as main assembly —
  a rule carrying injection shapes is dropped from scoped delivery too,
  because scoped is not trusted.
  knowledge entities whose references to the saved file's code just drifted
  are named with `cogz verify <id>` instructions. The notice fires on every
  save of a drifted-on path until verified — agent and human edits alike,
  since the hook can't distinguish them.
- `session_end` → consolidation (promotion + merge) runs, counts reported.
- `stop` → accepted as a distinct type (7 types total) for harnesses
  whose lifecycle separates stop from session end.

**Silent-skip contract:** with `--hook-json`, missing `.cogz/` or missing DB prints `{}` and exits 0 — hooks must never break the agent loop. Without the flag, same conditions are hard errors (CLI users need the message).

**Latency escape hatch:** `--fts-only` skips ONNX model creation entirely — ~2s vs ~40s. Exists because synchronous hooks felt the 40s model-load pain.

**post_tool_use volume:** these events store full tool output and dominate the events table (~63% of rows). Retention pruning is backlog item 3.