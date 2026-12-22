# Troubleshooting

Symptom → cause → fix. When in doubt, `cogz status` first — it reports
model availability, entity counts, and degraded-mode state, and most
problems are visible there.

## Installation and update

**`cogz update` fails attestation verification.**
Release binaries are verified against GitHub's Sigstore build
provenance before replacing the installed binary. Failure means the
download did not come from this repository's release workflow — do not
bypass it lightly. The one legitimate exception is a firewalled
environment that cannot reach GitHub's attestation API: set
`COGZ_UPDATE_SKIP_ATTESTATION=1` for that machine. Checksum
verification still applies either way.

**The installer says "Unsupported platform".**
Supported: linux x64/arm64, macOS arm64, windows x64. macOS Intel is
unsupported — Rosetta 2 translates x64 binaries on Apple Silicon, not
the reverse, so there is no way to run the arm64 build on Intel
hardware. Anything else: build from source (`docs/dev/building.md`),
FTS-only.

**Windows: `install.sh` cannot find the checksum entry.**
Fixed in 0.7.0 — the Windows line in SHA256SUMS uses binary-mode format
(`hash *name`), which older installers mis-parsed. Use `install.ps1`
from PowerShell, or re-fetch the current `install.sh`.

## Models and search quality

**First `cogz index` downloads hundreds of megabytes.**
Expected — the embedding and NLI models are fetched from HuggingFace
on first use and cached in `~/.local/share/cogz/models`
(`%LOCALAPPDATA%\cogz` on Windows). Offline or constrained
environments: `cogz index --no-download` runs FTS-only; everything
works except semantic ranking, dedup similarity, and contradiction
detection.

**"refusing to load unregistered model" after editing `config.toml`.**
0.7.0 pins every registered model by SHA-256 and refuses models it
cannot verify — a committed config file must not be able to redirect
ONNX loading to an arbitrary repo. If you deliberately run a custom
model, set `COGZ_ALLOW_UNPINNED_MODELS=1` in your own environment. It
is a per-machine trust decision by design; do not commit instructions
telling others to set it.

**Models re-download after upgrading to 0.7.0.**
Expected once: the new integrity pins cover `config.json`, which older
versions did not fetch — the cache fails verification, deletes itself,
and refetches. This is the verification working as designed, not a
regression.

**`cogz status` shows models unavailable.**
CogZ degrades rather than failing: search falls back to FTS-only,
everything keeps working with weaker ranking. Causes, in order of
likelihood: offline machine, a interrupted download (partial files
clean up automatically on the next run), or a corrupted cache —
delete `~/.local/share/cogz/models` and re-run `cogz index`; the pin
verification makes a bad cache impossible to load silently.

## Hooks and agents

**Hook output says background reindex is paused.**
The migration circuit breaker: after repeated background reindex
failures (usually a schema migration problem), CogZ stops spawning
workers instead of failing forever in the dark. Run `cogz index` in
the foreground — it performs the migration synchronously, reports the
real error if there is one, and clears the breaker on success.

**The agent does not pick up CogZ after `cogz configure`.**
Almost always one of: the agent needs a restart to reload MCP config;
the wired binary path moved (re-run `cogz configure` — repairs are
idempotent); or the project-scope file invokes bare `cogz` and it is
not on the agent's PATH (user scope — `--global` — wires the absolute
path for exactly this reason).

**A hook-command error mentions git ownership.**
Hooks run as whatever user the agent spawns; git refuses repositories
owned by someone else. CogZ applies `safe.directory` trust
automatically for the invoking user; multi-user machines can opt into
`COGZ_GIT_TRUST_ALL_OWNERS=1`. Never run agents as root against
user-owned checkouts.

## Docker

**The container indexes nothing or re-downloads models every run.**
The two documented constraints: the repo must be mounted at the exact
same absolute path inside the container as on the host (paths are part
of entity identity), and the model cache needs a persistent volume
(`-v cogz-models:/home/cogz/.local/share/cogz/models`). Both are in the
README's Docker section with a copy-pasteable example.

## Anything else

`cogz doctor` checks database health and can prune dead observations.
The background reindex
worker logs to `.cogz/reindex-bg.log` inside the repo. Failing that, the issue
tracker is <https://github.com/balaianu/CogZ/issues> — include
`cogz status` output and the exact error text.
