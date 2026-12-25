#!/usr/bin/env bash
# Verify the published npm rail end-to-end after a release publish.
#
# Usage: npm/verify-rail.sh <version>     (version without the v prefix)
#
# npm first-publish propagation is slow — new package versions can take
# several minutes to become visible across the registry. A verify step
# that probes once, or for only a couple of minutes, fails spuriously
# on a healthy publish. This script therefore polls in two phases:
#
#   1. metadata visibility — cheap `npm view` probes until the version
#      is visible registry-wide for the shim AND every platform package
#      (default: 20 attempts x 30s = 10 min). v0.7.2 proved why: the
#      shim propagated minutes before cogz-linux-x64 did, npx resolved
#      without it, and verification failed on a healthy publish
#   2. end-to-end proof — the real `npx` install-and-run, retried a few
#      times in case the tarball CDN lags the metadata index
#
# Attempt/interval knobs are env-overridable so the retry mechanics can
# be exercised locally without waiting out the full window:
#   VERIFY_META_ATTEMPTS VERIFY_META_INTERVAL VERIFY_NPX_ATTEMPTS VERIFY_NPX_INTERVAL
set -euo pipefail

VERSION="${1:?usage: verify-rail.sh <version>}"
PKG="@balaianu/cogz"

META_ATTEMPTS="${VERIFY_META_ATTEMPTS:-20}"
META_INTERVAL="${VERIFY_META_INTERVAL:-30}"
NPX_ATTEMPTS="${VERIFY_NPX_ATTEMPTS:-3}"
NPX_INTERVAL="${VERIFY_NPX_INTERVAL:-20}"

# The shim is useless without its platform package — npx resolves the
# optional dependency tree at install time, and a platform package
# whose metadata has not propagated yet is silently absent from it.
# All five must be visible before the end-to-end proof means anything.
PACKAGES=(
    "$PKG"
    "${PKG}-linux-x64"
    "${PKG}-linux-arm64"
    "${PKG}-darwin-arm64"
    "${PKG}-win32-x64"
)

visible=0
for i in $(seq 1 "$META_ATTEMPTS"); do
    missing=()
    for p in "${PACKAGES[@]}"; do
        npm view "${p}@${VERSION}" version >/dev/null 2>&1 || missing+=("$p")
    done
    if [ "${#missing[@]}" -eq 0 ]; then
        visible=1
        break
    fi
    echo "metadata not yet visible (attempt $i/$META_ATTEMPTS): ${missing[*]} — waiting ${META_INTERVAL}s"
    sleep "$META_INTERVAL"
done
if [ "$visible" != 1 ]; then
    echo "::error::metadata never propagated to the registry for: ${missing[*]}"
    exit 1
fi
echo "metadata visible: all 5 packages at ${VERSION}"

for i in $(seq 1 "$NPX_ATTEMPTS"); do
    if npx -y "${PKG}@${VERSION}" --version; then
        echo "npm rail verified: ${PKG}@${VERSION} installs and runs"
        exit 0
    fi
    echo "npx run failed (attempt $i/$NPX_ATTEMPTS) — waiting ${NPX_INTERVAL}s"
    sleep "$NPX_INTERVAL"
done
echo "::error::published package failed end-to-end verification"
exit 1
