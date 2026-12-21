---
id: f9797ac9-b138-4df9-88d3-e99ed8354b93
title: Downloads fail closed without a verified checksum
type: rule
status: active
created_at: "2026-12-11T16:40:27Z"
updated_at: "2026-12-11T16:40:27Z"
references: []
category: security
tags: ["security", "checksum", "download", "update"]
confidence: 1
---

Every binary download must be verified against a known SHA-256
before it is installed or loaded. There is no degraded mode that
installs an unverified binary.

**Rule:**
- `cogz update`, `install.sh` and `install.ps1` refuse to install
  when the release has no `SHA256SUMS`, when it has no entry for the
  asset, or when the hash does not match.
- The ONNX Runtime download is checked against the per-target hash
  pinned in `embed/platform.rs`; a mismatch or a missing pin fails
  the download and the system continues in FTS-only mode.
- Installs are atomic (temp file, fsync, rename), so a failed check
  never leaves a partial binary in place.

**Why:** HTTPS protects the transport, not the release contents. A
compromised or truncated release must not reach the user's PATH or be
loaded into the process.

Supersedes the earlier rule that let downloads proceed with a warning
when `SHA256SUMS` was unavailable.
