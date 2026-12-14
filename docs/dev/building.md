# Building

This guide covers building CogZ from source, release builds, and cross-compilation.

## Prerequisites

- **Rust 1.89+** (edition 2024)
- **C compiler** — `rusqlite` bundles SQLite and needs a C toolchain (`gcc`/`clang` on Linux, Xcode CLT on macOS, MSVC on Windows)
- **~2 GB free RAM** for a release build (LTO + fat codegen-units)

No ONNX models or GPU are required to build. The binary dynamically loads the ONNX Runtime at first use.

## Debug build

```bash
cargo build
```

Fast compile, slower runtime. Good for development and testing.

## Release build

```bash
cargo build --release
```

The release profile uses:
- `opt-level = 3`
- `lto = "fat"`
- `codegen-units = 1`
- `strip = true`

This produces a stripped, optimized binary at `target/release/cogz`. The build takes ~5–10 minutes on a modern machine due to LTO.

## Install locally

```bash
cargo install --path .
```

Installs to `~/.cargo/bin/cogz`. Useful for testing the binary in the same way the install script delivers it.

## Cross-compilation

The release CI builds for four targets:

| Target | Runner | Asset name |
|---|---|---|
| `x86_64-unknown-linux-gnu` | ubuntu-latest | `cogz-x86_64-unknown-linux-gnu` |
| `aarch64-unknown-linux-gnu` | ubuntu-24.04-arm | `cogz-aarch64-unknown-linux-gnu` |
| `aarch64-apple-darwin` | macos-14 | `cogz-aarch64-apple-darwin` |
| `x86_64-pc-windows-msvc` | windows-latest | `cogz-x86_64-pc-windows-msvc.exe` |

To cross-compile locally:

```bash
rustup target add aarch64-unknown-linux-gnu
cargo build --release --target aarch64-unknown-linux-gnu
```

Cross-compilation may require additional system libraries (linker, C cross-compiler). The CI workflow handles this automatically.

## Release process

Releases are triggered by pushing a tag. Before tagging:

```bash
# 1. Bump `version` in Cargo.toml
# 2. Sync the lockfile — release builds run `cargo build --release --locked`,
#    so a stale `cogz` entry in Cargo.lock fails the whole release
cargo check
# 3. Write release notes at release-notes/vX.Y.Z.md — the workflow attaches
#    them to the GitHub release via body_path
# 4. In CHANGELOG.md, turn [Unreleased] into [X.Y.Z] - date with a one-line
#    summary pointing at the release notes, and start a new empty [Unreleased]
# 5. Commit bump + lockfile + notes + changelog together (e.g. `release: bump to 0.6.5`)
```

```bash
git tag v0.1.0
git push origin v0.1.0
```

The `release.yml` workflow:
1. Builds release binaries for all four targets.
2. Strips Unix binaries.
3. Generates SHA256 checksums per asset.
4. Creates a GitHub release with the binaries.
5. Generates a combined `SHA256SUMS` manifest.
6. Attests build provenance for each binary and for `SHA256SUMS` via `actions/attest-build-provenance`.
7. Builds the container image and pushes `ghcr.io/balaianu/cogz:{vX.Y.Z, X.Y.Z, latest}`.

The install scripts (`install.sh`, `install.ps1`) download from the latest GitHub release and verify checksums against `SHA256SUMS`. `install.sh` works on Linux, macOS, and Windows (Git Bash / MSYS2). `install.ps1` is the PowerShell alternative for Windows.

### Verifying a release artifact

Every binary asset and the `SHA256SUMS` manifest carry a GitHub
Sigstore build-provenance attestation. To verify a downloaded
binary came from this repo's release workflow:

```bash
gh attestation verify cogz-x86_64-unknown-linux-gnu --repo balaianu/CogZ
gh attestation verify SHA256SUMS --repo balaianu/CogZ
```

This proves the artifact was built by `release.yml` in this
repository — it is a stronger guarantee than the checksum alone
(which only proves the file matches whatever the release page
hosted).

## npm publish

The `npm-publish` job in `release.yml` assembles five packages (the
`@balaianu/cogz` launcher shim plus four platform binaries), verifies
every binary against `SHA256SUMS` before staging, publishes platform
packages first so the shim's `optionalDependencies` resolve the moment
it appears, and then proves the rail end-to-end by consuming the exact
pinned spec a generated config would use (`npx @balaianu/cogz@<version>`).
All publishes run with `--provenance`. Publishing is skip-if-exists, so
a retried release job survives partial prior success.

### One-time bootstrap (first publish only)

npm trusted publishing (pure OIDC, no stored token) **cannot be
configured for a package that does not exist yet** — the npmjs settings
UI only appears after the first version is live. The first publish is
therefore token-based; every later publish migrates to OIDC with zero
workflow changes. One-time steps, ~15 minutes:

1. Create an npmjs.com account (or sign in) and **enable 2FA** —
   required for publishing, non-negotiable.
2. Create a **granular access token**: read-write permission, scoped to
   the `@balaianu` scope (create the scope implicitly by publishing into
   it — no separate org setup needed for scoped user packages).
3. Add the token as the `NPM_TOKEN` repository secret in GitHub
   (Settings → Secrets and variables → Actions). The workflow consumes
   it as `NODE_AUTH_TOKEN` already — no code changes.
4. Tag the release. The npm-publish job publishes all five packages.

### Migrating to trusted publishing (after the first publish)

Once the packages exist, configure each of the five
(`@balaianu/cogz`, `@balaianu/cogz-linux-x64`, `@balaianu/cogz-linux-arm64`,
`@balaianu/cogz-darwin-arm64`, `@balaianu/cogz-win32-x64`) at
npmjs.com → package → Settings → Trusted Publisher:

- Provider: **GitHub Actions**
- Organization/user: `balaianu`
- Repository: `CogZ`
- Workflow filename: `release.yml`
- Environment: leave empty (the job uses no environment)

or in one sweep per package with npm >= 11.15 locally (flags verified
against npm 11.21.3):

```bash
npm trust github @balaianu/cogz --repo balaianu/CogZ --file release.yml --allow-publish
# repeat for each of the four platform packages
```

Authenticate with an interactive `npm login` first — granular tokens
cannot manage trust relationships.

The workflow needs no edits for the migration: it already grants the
job `id-token: write` and upgrades npm to 11.21.3 before publishing,
and npm >= 11.5.1 prefers OIDC automatically when a trusted publisher
is configured. Once all five packages migrate, the `NPM_TOKEN` secret
can be deleted — publish auth becomes short-lived per-run OIDC tokens
with nothing stored to leak or rotate.

## MCP registry publish

The `registry-publish` job in `release.yml` publishes to the official
MCP registry automatically after `docker-publish` succeeds — it
authenticates via GitHub Actions OIDC (no stored credentials), so every
tagged release registers itself with no manual step.

To publish or republish by hand:

```bash
mcp-publisher login github   # one-time, registry JWT expires quickly
./publish-registry.sh
```

The script stamps the `version` fields in `server.json` from the latest
git tag before validating and publishing — the committed file is never
bumped by hand. Local prerequisites: `mcp-publisher` on PATH
(`github.com/modelcontextprotocol/registry` releases) and the ghcr
package set to public visibility.

## ONNX Runtime

The `ort` crate loads the ONNX Runtime dynamically — it is not compiled into the binary. On first use, CogZ:

1. Checks for a system-installed ONNX Runtime.
2. If not found, downloads the appropriate shared library to CogZ's local data directory (`~/.local/share/cogz/` on Linux).
3. Extracts and loads it.

This keeps the binary small (~28 MB) and allows runtime upgrades without recompiling.

## Binary size

| Component | Size |
|---|---|
| Stripped release binary | ~28 MB |
| ONNX Runtime (downloaded on first use) | ~24 MB |
| CodeRankEmbed INT8 model | 139 MB |
| bge-base-en-v1.5 model | 210 MB |
| nli-deberta-v3-xsmall model (quantized) | 87 MB |
| Total with all models | ~550 MB |

## Trust boundaries and supply chain

CogZ downloads three categories of external code. Each has a different
trust model and different mitigations.

### Self-update (`cogz update`)

Downloads a new binary from GitHub releases. The SHA-256 checksum is
verified against `SHA256SUMS` from the same release. If the checksum
manifest is missing or lacks an entry for the target asset, the update
fails — it never proceeds with an unverified binary.

**Residual risk:** The checksum and binary live on the same GitHub
release. A compromised GitHub account or release could replace both.
There is no out-of-band signature verification (e.g. Sigstore/cosign).
This is the same trust model as `cargo install` trusting crates.io.
Users who want stronger guarantees should build from source.

### ONNX Runtime auto-download

Downloads the ONNX Runtime shared library from Microsoft's GitHub
releases. The SHA-256 checksum is verified against `SHA256SUMS` from
the same release. If the manifest exists but lacks the asset entry,
the download fails. If the manifest itself is unreachable (404 or
network error), the download proceeds over HTTPS as degraded mode —
Microsoft does not always ship `SHA256SUMS` for every release.

Archive extraction uses `tar --no-absolute-names` to prevent
path-traversal (tar slip). Extracted paths are verified to be inside
the extraction directory before loading.

**Residual risk:** A compromised Microsoft GitHub account could
replace both the library and the checksum. A shared library loaded
into the process is as powerful as the binary itself.

### HuggingFace model download

Downloads ONNX models from HuggingFace via `hf-hub` with
content-addressed caching. HuggingFace's git-LFS storage provides
integrity against transit-level corruption (failed downloads are
detected by hash mismatch), but not against repo compromise.

**Residual risk:** A compromised model repo could serve a malicious
model. CogZ does not maintain a hardcoded hash manifest because
community ONNX exports update independently. Users who want stronger
guarantees can download models manually, verify them, and place them
in the cache directory.

### Summary

| Download | Checksum verified | Out-of-band signature | Trust root |
|---|---|---|---|
| Self-update | Yes (SHA256SUMS, hard fail on missing) | No | GitHub releases |
| ONNX Runtime | Yes (SHA256SUMS, hard fail on missing entry) | No | Microsoft GitHub releases |
| HF models | Content-addressed (hf-hub) | No | HuggingFace Hub |

All downloads use HTTPS. No telemetry, no accounts, no cloud services.

## See also

- [Dependencies](dependencies.md) — pinned crate versions
- [Testing](testing.md) — test categories and mock models
