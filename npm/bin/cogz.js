#!/usr/bin/env node
// Thin launcher: resolve the platform binary installed via
// optionalDependencies and exec it with inherited stdio.
// Zero dependencies — must run on any node >= 14.

'use strict';

const { spawn } = require('child_process');
const path = require('path');
const fs = require('fs');

// node platform+arch -> platform package suffix. darwin-x64 is
// deliberately absent: it once mapped to the arm64 package, but npm's
// own platform filtering skips cpu:arm64 optional dependencies under
// an x64 node process, so the mapping could never install anything —
// it only produced the confusing "not installed" error. The honest
// unsupported-platform error below is kinder. (Rosetta 2 translates
// x64 binaries ON Apple Silicon; nothing runs arm64 binaries on
// Intel Macs.)
const PLATFORMS = {
  'linux-x64': { pkg: '@balaianu/cogz-linux-x64', bin: 'cogz' },
  'linux-arm64': { pkg: '@balaianu/cogz-linux-arm64', bin: 'cogz' },
  'darwin-arm64': { pkg: '@balaianu/cogz-darwin-arm64', bin: 'cogz' },
  'win32-x64': { pkg: '@balaianu/cogz-win32-x64', bin: 'cogz.exe' },
};

const key = `${process.platform}-${process.arch}`;
const target = PLATFORMS[key];

if (!target) {
  process.stderr.write(
    `cogz: unsupported platform ${key}\n` +
      'Supported: linux x64/arm64, macOS arm64 (Apple Silicon), windows x64.\n' +
      (key === 'darwin-x64'
        ? 'macOS Intel is unsupported — Rosetta 2 runs x64 binaries on Apple Silicon, not the reverse.\n'
        : '') +
      'For other platforms, use the curl installer or build from source:\n' +
      '  https://github.com/balaianu/CogZ#install\n'
  );
  process.exit(1);
}

function resolveBinary() {
  // The platform package ships its binary at bin/<name>. Resolving the
  // package.json first keeps this working across npm's hoisting layouts.
  let pkgJson;
  try {
    pkgJson = require.resolve(`${target.pkg}/package.json`, {
      paths: [__dirname],
    });
  } catch (err) {
    return null;
  }
  const bin = path.join(path.dirname(pkgJson), 'bin', target.bin);
  return fs.existsSync(bin) ? bin : null;
}

const binary = resolveBinary();

if (!binary) {
  process.stderr.write(
    `cogz: platform package ${target.pkg} is not installed.\n` +
      'This usually means optional dependencies were skipped.\n' +
      'Retry without --no-optional / --ignore-optional, or install the\n' +
      'native binary directly:\n' +
      '  curl -fsSL https://raw.githubusercontent.com/balaianu/CogZ/master/install.sh | bash\n'
  );
  process.exit(1);
}

// Advertise the pinned npm invocation so `cogz configure` writes harness
// configs that survive npm cache eviction instead of volatile cache paths.
const ownPkg = require(path.join(__dirname, '..', 'package.json'));
process.env.COGZ_NPM_PINSPEC = `@balaianu/cogz@${ownPkg.version}`;

const child = spawn(binary, process.argv.slice(2), {
  stdio: 'inherit',
  env: process.env,
});

// Forward termination signals — MCP clients and shells expect the
// server process to die with its parent chain.
for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(sig, () => {
    if (!child.killed) child.kill(sig);
  });
}

child.on('error', (err) => {
  process.stderr.write(`cogz: failed to start ${binary}: ${err.message}\n`);
  process.exit(1);
});

child.on('exit', (code, signal) => {
  if (signal) {
    // Die by the same signal so invoking shells see a signal death.
    // Listeners must be removed first — while they're installed they
    // override termination and the re-raise would just re-invoke them.
    for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
      process.removeAllListeners(sig);
    }
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code === null ? 1 : code);
});
