#!/usr/bin/env bash
# Installer end-to-end matrix — disposable environments, real network.
#
# Maintainer pre-release validation, not CI: downloads the real pinned
# release from GitHub, so run it against the previous release BEFORE
# tagging (the install paths users will actually exercise). Covers
# install.sh on linux, the Git Bash Windows asset path via a fake
# uname, fail-closed checksum behavior, honest platform errors, and
# reinstall-overwrite. install.ps1 cannot execute without PowerShell —
# its checksum parsing is regression-covered in tests instead.
#
# Usage: scripts/test-installer-matrix.sh [version]   (default v0.6.13)
set -u
MATRIX=/tmp/cogz-matrix
VERSION="${1:-v0.6.13}"
INSTALL_SH="$(cd "$(dirname "$0")/.." && pwd)/install.sh"
PASS=0; FAIL=0

report() {  # report <name> <0|1> <detail>
    if [ "$2" -eq 0 ]; then echo "PASS  $1 — $3"; PASS=$((PASS+1));
    else echo "FAIL  $1 — $3"; FAIL=$((FAIL+1)); fi
}

# ── T1: real linux install, pinned v0.6.13 ──────────────────────
T=$MATRIX/t1; rm -rf $T; mkdir -p $T/home
OUT=$(HOME=$T/home COGZ_VERSION=$VERSION bash $INSTALL_SH 2>&1)
if [ -x "$T/home/.local/bin/cogz" ] && echo "$OUT" | grep -q "Checksum verified"; then
    VER=$($T/home/.local/bin/cogz --version 2>&1)
    report T1-real-linux-install 0 "installed+verified, runs: $VER"
else
    report T1-real-linux-install 1 "$(echo "$OUT" | tail -2)"
fi

# ── T2: simulated Git Bash (fake uname) — '*' checksum path ─────
T=$MATRIX/t2; rm -rf $T; mkdir -p $T/home $T/bin
cat > $T/bin/uname <<'SH'
#!/usr/bin/env bash
[ "${1:-}" = "-m" ] && echo x86_64 || echo MINGW64_NT-10.0-22631
SH
chmod +x $T/bin/uname
OUT=$(PATH=$T/bin:$PATH HOME=$T/home COGZ_VERSION=$VERSION bash $INSTALL_SH 2>&1)
if [ -f "$T/home/.local/bin/cogz.exe" ] && echo "$OUT" | grep -q "Checksum verified"; then
    report T2-gitbash-windows-asset 0 "cogz.exe installed, '*' checksum entry resolved"
else
    report T2-gitbash-windows-asset 1 "$(echo "$OUT" | tail -2)"
fi

# ── T3: fail-closed on tampered hash ────────────────────────────
T=$MATRIX/t3; rm -rf $T; mkdir -p $T/home $T/bin
cat > $T/bin/sha256sum <<'SH'
#!/usr/bin/env bash
echo "0000000000000000000000000000000000000000000000000000000000000000  $1"
SH
chmod +x $T/bin/sha256sum
OUT=$(PATH=$T/bin:$PATH HOME=$T/home COGZ_VERSION=$VERSION bash $INSTALL_SH 2>&1)
if [ ! -f "$T/home/.local/bin/cogz" ] && echo "$OUT" | grep -q "checksum mismatch"; then
    report T3-tampered-hash-refused 0 "mismatch detected, nothing installed"
else
    report T3-tampered-hash-refused 1 "$(echo "$OUT" | tail -2); binary present: $(ls $T/home/.local/bin 2>/dev/null)"
fi

# ── T4: unsupported platform errors honestly ────────────────────
T=$MATRIX/t4; rm -rf $T; mkdir -p $T/home $T/bin
cat > $T/bin/uname <<'SH'
#!/usr/bin/env bash
[ "${1:-}" = "-m" ] && echo x86_64 || echo Darwin
SH
chmod +x $T/bin/uname
# darwin-x86_64 is intentionally unsupported (macOS Intel)
OUT=$(PATH=$T/bin:$PATH HOME=$T/home bash $INSTALL_SH 2>&1)
if [ $? -ne 0 ] && echo "$OUT" | grep -q "Unsupported platform"; then
    report T4-unsupported-platform-honest 0 "clean refusal, no partial install"
else
    report T4-unsupported-platform-honest 1 "$(echo "$OUT" | tail -2)"
fi

# ── T5: nonexistent pinned version fails honestly ───────────────
T=$MATRIX/t5; rm -rf $T; mkdir -p $T/home
OUT=$(HOME=$T/home COGZ_VERSION=v9.9.9 bash $INSTALL_SH 2>&1)
if [ ! -f "$T/home/.local/bin/cogz" ] && [ ! -d "$T/home/.local/bin" -o -z "$(ls -A $T/home/.local/bin 2>/dev/null)" ]; then
    report T5-nonexistent-version-fails 0 "no binary, honest failure"
else
    report T5-nonexistent-version-fails 1 "$(echo "$OUT" | tail -2)"
fi

# ── T6: reinstall over existing binary ──────────────────────────
T=$MATRIX/t6; rm -rf $T; mkdir -p $T/home/.local/bin
echo "garbage" > $T/home/.local/bin/cogz
OUT=$(HOME=$T/home COGZ_VERSION=$VERSION bash $INSTALL_SH 2>&1)
if $T/home/.local/bin/cogz --version >/dev/null 2>&1; then
    report T6-reinstall-overwrites 0 "stale binary replaced cleanly"
else
    report T6-reinstall-overwrites 1 "$(echo "$OUT" | tail -2)"
fi

echo
echo "matrix: $PASS passed, $FAIL failed"
