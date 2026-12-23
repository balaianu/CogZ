---
id: 4ca52cd3-42f5-4483-9a7a-d3f97180894a
title: Machine-local trust model — committed config is adversarial input
type: knowledge
status: active
created_at: "2026-12-23T12:04:13.230743Z"
updated_at: "2026-12-23T12:04:13.230743Z"
references: ["20180eea-8907-4213-b15a-1096ed241fab"]
category: architecture
tags: ["trust", "security", "config", "threat-model", "machine-local"]
verified_against: ["20180eea-8907-4213-b15a-1096ed241fab=2733e17d4da52d8e79586ed3f771bd4d187434689e809ef768da443810b97478"]
---

# Machine-local trust model

The threat model in one sentence: **anything committed to the repo
can be written by someone other than the machine owner** — a
malicious PR, a compromised dependency, a poisoned template — and
everything committed is therefore adversarial input. Config files
ship in repos. Rules are markdown in repos. Both land inside either
the machine's indexing behavior or an agent's instructions.

## The trust split

Decisions belong to two different owners, and the split is
load-bearing:

- **The repo** may express intent: `[index]` allow/deny globs,
  embedding model choices, consolidation thresholds.
- **The machine owner** decides which intents are honored, through
  `~/.config/cogz/config.toml` — a file no committed artifact can
  reach. `[trust]` holds `committed_index_allow` and
  `trusted_roots`. Missing keys are untrusted: fail closed.

## The three gates

1. **Committed `[index].allow` stripping** (`config::load`, the
   single funnel every entry point passes). The file-indexing
   allowlist can order the machine to read gitignored secrets —
   `.env`, key material — and indexing means embedding means
   exfiltration-shaped copies. Unless the machine owner sets
   `trust.committed_index_allow = true` locally, committed allow
   patterns are stripped with a warn at load time. Deny patterns
   need no gate: they can only reduce exposure.
2. **MCP repo resolution** (`resolve_repo` in the server, the
   single choke point — cache hit or miss, every tool call). The
   canonicalized path is checked against `trusted_roots` from the
   machine-local config. An agent instructed by injected content
   to open some other repo on the machine cannot.
3. **Model pinning** (registry SHA-256). An unregistered model id
   is refused BEFORE download, not after — download itself is the
   adversarial surface. Per-machine opt-in exists
   (`COGZ_ALLOW_UNPINNED_MODELS=1`) because the committed config
   cannot be allowed to grant it to itself.

## Companion surface: injection scanning

Rules are instructions-shaped text delivered into agent context.
The injection scanner (one shared implementation in `security/`)
runs at every assembly path — main context packs, scoped file_save
packs — and doctor surfaces suspicious content for review. A
dropped rule is recorded in pack metadata, never silently shipped
and never silently trusted.

## Why fail-closed everywhere

Every gate in this model degrades toward less capability, never
more access: stripped allowlists mean less indexing, refused repos
mean no access, unpinned models mean FTS-only. An attacker who
breaks a gate's machinery gains nothing — the failure state IS the
safe state.
