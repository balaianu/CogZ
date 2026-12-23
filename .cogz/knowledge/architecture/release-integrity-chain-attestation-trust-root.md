---
id: 24ad82fa-c7b2-4903-856d-8f8ac4a7b1d3
title: Release integrity chain — checksums are circular, attestation is the trust root
type: knowledge
status: active
created_at: "2026-12-23T12:10:16.470983Z"
updated_at: "2026-12-23T12:10:16.470983Z"
references: []
category: architecture
tags: ["release", "supply-chain", "attestation", "self-update", "npm", "installer"]
---

# Release integrity chain

Every path that puts a released binary onto a machine — the curl
installer, the PowerShell installer, `cogz update`, the npm shim —
verifies the artifact before it runs. The verification is layered,
and the layering order matters.

## Why checksums alone are circular

SHA256SUMS and the binary come from the same release. An attacker
who can edit release assets replaces BOTH, and the checksum check
passes on the attacker's numbers. The build-provenance attestation
is the independent trust root: a sigstore-signed in-toto statement
binding the artifact digest to the GitHub Actions workflow that
built it — keyless signing backed by the Actions OIDC identity,
which release-asset editing cannot forge.

Verification therefore checks three things, not one: the digest
matches the artifact, the signing certificate's SAN matches this
repository's release workflow, and the attestation was issued for
the release tag being installed — not some other tag the workflow
once built. JSON parsing of the attestation API is whitespace-
tolerant (pretty-printed and compact payloads both parse); every
negative path fails closed: wrong tag, wrong digest, empty
attestation list.

## The installers

`install.sh` (Linux, macOS, Git Bash/MSYS2) and `install.ps1`
(Windows PowerShell) implement the same chain — the PowerShell
port is parity work, not a lesser copy, and was execution-verified
in a real PowerShell against the live attestation API. Platform
support is honest: linux x64/arm64, macOS arm64, windows x64.
macOS Intel is unsupported — Rosetta 2 translates x64 binaries ON
Apple Silicon, and nothing runs arm64 binaries on Intel hardware;
the installers say so rather than installing a binary that cannot
run.

## The npm shim

`@balaianu/cogz` is a binary launcher: zero dependencies,
`optionalDependencies` pull the platform package carrying the
prebuilt binary, no postinstall scripts, no runtime downloads.
Two design consequences:

- **Self-update refuses under the shim.** `cogz update` replaces
  the current executable in place — under npm that path lives in
  the npm cache, and overwriting it corrupts the package manager's
  state. Detected via `COGZ_NPM_PINSPEC`; the user is told to
  upgrade through npm instead.
- **darwin-x64 maps to nothing.** npm's platform filtering skips
  cpu:arm64 optional dependencies under an x64 node process, so a
  Rosetta mapping could never install anything — it only produced
  a confusing not-installed error. The honest unsupported-platform
  error is kinder and correct.

## Failure direction

Every verification failure stops the install or update — a corrupt
or partial download is never executed, never installed, never
fallen back to. The failure state is the previous working binary,
still in place.
