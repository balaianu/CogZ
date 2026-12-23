#!/usr/bin/env bash
# Assemble versioned npm packages from release binaries.
#
# Usage: npm/assemble.sh <version> <assets-dir>
#   <version>     release version without the v prefix (e.g. 0.6.0)
#   <assets-dir>  directory containing the release binaries and SHA256SUMS
#
# Copies each release binary into its platform package after verifying it
# against SHA256SUMS, then stamps the release version into all five
# package.json files (platform packages + main, including the main
# package's optionalDependencies pins). Refuses to assemble unverified or
# unversioned packages — a wrong checksum or missing asset is fatal.
set -euo pipefail

VERSION="${1:?usage: assemble.sh <version> <assets-dir>}"
ASSETS="${2:?usage: assemble.sh <version> <assets-dir>}"

# Callers pass assets-dir relative to their own cwd — resolve it
# before moving into the script's directory.
ASSETS="$(cd "${ASSETS}" && pwd)"
cd "$(dirname "$0")"

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$@"
    else
        shasum -a 256 "$@"
    fi
}

# asset-file -> platform-package-dir/bin/binary-name
declare -A MAP=(
    [cogz-x86_64-unknown-linux-gnu]="cogz-linux-x64/bin/cogz"
    [cogz-aarch64-unknown-linux-gnu]="cogz-linux-arm64/bin/cogz"
    [cogz-aarch64-apple-darwin]="cogz-darwin-arm64/bin/cogz"
    [cogz-x86_64-pc-windows-msvc.exe]="cogz-win32-x64/bin/cogz.exe"
)

SUMS="${ASSETS}/SHA256SUMS"
[ -f "${SUMS}" ] || { echo "error: ${SUMS} not found"; exit 1; }

for asset in "${!MAP[@]}"; do
    src="${ASSETS}/${asset}"
    [ -f "${src}" ] || { echo "error: missing asset ${asset}"; exit 1; }

    # Text mode is `hash  name` (two spaces); Windows Git-bash binary
    # mode is `hash *name` (one space, asterisk). Match both exactly.
    expected=$(grep -E "  ${asset}$| \*${asset}$" "${SUMS}" | awk '{print $1}')
    [ -n "${expected}" ] || { echo "error: no SHA256SUMS entry for ${asset}"; exit 1; }
    actual=$(sha256 "${src}" | awk '{print $1}')
    [ "${expected}" = "${actual}" ] || {
        echo "error: checksum mismatch for ${asset}"
        exit 1
    }

    dest="platforms/${MAP[$asset]}"
    mkdir -p "$(dirname "${dest}")"
    cp "${src}" "${dest}"
    chmod +x "${dest}" 2>/dev/null || true
    echo "verified + staged ${asset} -> ${dest}"
done

# Stamp versions: every platform package, the main package, and the
# main package's optionalDependencies pins — all in exact lockstep.
for pkg in platforms/*/package.json package.json; do
    sed -i -e "s/\"version\": \"[^\"]*\"/\"version\": \"${VERSION}\"/" "${pkg}"
done
sed -i -e "s/\"@balaianu\/cogz-\(linux-x64\|linux-arm64\|darwin-arm64\|win32-x64\)\": \"[^\"]*\"/\"@balaianu\/cogz-\1\": \"${VERSION}\"/g" package.json

grep -q "\"version\": \"${VERSION}\"" package.json \
    || { echo "error: version stamp failed on package.json"; exit 1; }
for pkg in platforms/*/package.json; do
    grep -q "\"version\": \"${VERSION}\"" "${pkg}" \
        || { echo "error: version stamp failed on ${pkg}"; exit 1; }
    pinned=$(grep -c "\"@balaianu/cogz-.*\": \"${VERSION}\"" package.json)
done
[ "${pinned}" -eq 4 ] || { echo "error: expected 4 pinned optionalDependencies, got ${pinned}"; exit 1; }

echo "assembled @balaianu/cogz ${VERSION} — 5 packages ready to publish"
