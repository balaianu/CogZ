---
id: 3d5567f4-0294-4f88-923c-d449a1e14b67
title: "ONNX Runtime bootstrap — discovery, checksum policy, platform matrix"
type: knowledge
status: active
created_at: "2026-09-13T21:42:36.555826008+00:00"
updated_at: "2026-12-23T12:18:14.742414Z"
references: ["50362381-7da8-564d-acc8-fc88130ab3ba", "2cb3afdc-72f0-56c0-a4ff-401674f1e87d"]
category: architecture
tags: ["architecture", "onnx", "embedding", "degradation"]
verified_against: ["2cb3afdc-72f0-56c0-a4ff-401674f1e87d=v2:658be12331c285a36be1cfbb56880e95640ece2fc7df2e0892845d698a253b4f", "50362381-7da8-564d-acc8-fc88130ab3ba=v2:6912b6f03090bba944415ff6faba0327dbcf8bacda1e3ec92fe756ea4e5a86a5"]
---

# ONNX Runtime bootstrap — discovery, download, verification

`ensure_ort()` runs once per process (`OnceLock`) before any ort API usage.

**Discovery order:** `ORT_DYLIB_PATH` env var → `~/.local/share/cogz/lib/` (previous download) → system paths (per-platform candidates like `/usr/lib/x86_64-linux-gnu/`).

**Download:** ORT 1.27.0 CPU-only from GitHub releases — chosen to match FastEmbed's shipped version for comparable inference. Checksum policy is deliberately asymmetric: SHA256SUMS fetched and verified; if the manifest *exists but lacks our asset* → hard fail (supply-chain red flag); if the manifest is *unavailable* (404) → proceed as degraded HTTPS-only mode with a warning. Microsoft doesn't always ship SHA256SUMS.

**Extraction defenses:** `tar xf --no-absolute-names` (tar-slip), then canonical-path containment check before loading (defense in depth). Windows: bsdtar handles .zip (ships with Win10 1803+); companion DLLs copied alongside.

**Platform matrix:** linux x86_64/aarch64, macOS aarch64, windows x86_64. macOS Intel excluded — Microsoft dropped ORT x86_64-apple-darwin binaries after 1.22. There is no Rosetta path: Rosetta 2 translates x64 binaries ON Apple Silicon, nothing runs arm64 binaries on Intel. FTS-only or build-from-source are the honest answers.

**Init quirk:** ORT C++ emits ~1258 duplicate schema-registration warnings to fd 2 during init — `suppress_stderr_during` dup2s stderr to /dev/null around `init_from` and `commit`. Harmless noise, suppressed because it floods terminals.

**Model-file integrity (separate from ORT itself):** every model file
in the registry carries a pinned SHA-256; `embed/verify.rs` checks
integrity before load, and an unregistered model id is refused BEFORE
any download starts — never after. Downloads fail closed: no verified
checksum, no model.

**Download bounding:** connect_timeout 30s, read_timeout 120s — a
stalled connection errors out instead of hanging the index.

Failure → `ensure_ort` returns false → FTS-only mode. Never panics.