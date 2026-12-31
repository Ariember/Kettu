import assert from 'node:assert/strict'
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import {
  BASE_NAME,
  parseArgs,
  parseCargoExecutable,
  parseRustcHost,
  readCargoVersion,
  readVersion,
  resolveBuildPlan,
  resolveRustTarget,
  RUST_TARGET_MAP,
  validateRustTarget,
  writeOutputsAtomically,
} from '../build.mjs'

const BRIDGE_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

test('parseArgs covers all six release targets and defaults macOS to host arch', () => {
  const expected = [
    ['darwin', 'arm64', 'darwin', 'arm64', 'kettu-protocol-bridge-0.2.0-darwin-arm64'],
    ['darwin', 'x64', 'darwin', 'amd64', 'kettu-protocol-bridge-0.2.0-darwin-x64'],
    ['linux', 'arm64', 'linux', 'arm64', 'kettu-protocol-bridge-0.2.0-linux-arm64'],
    ['linux', 'x64', 'linux', 'amd64', 'kettu-protocol-bridge-0.2.0-linux-x64'],
    ['win32', 'arm64', 'windows', 'arm64', 'kettu-protocol-bridge-0.2.0-win32-arm64.exe'],
    ['win32', 'x64', 'windows', 'amd64', 'kettu-protocol-bridge-0.2.0-win32-x64.exe'],
  ]
  for (const [osArg, archArg, targetOS, targetArch, assetName] of expected) {
    assert.deepEqual(
      parseArgs(['protocol-bridge', '--os', osArg, '--arch', archArg, '--name', assetName]),
      { destination: 'protocol-bridge', targetOS, targetArch, outputName: assetName },
    )
  }

  assert.deepEqual(parseArgs(['out'], { platform: 'darwin', arch: 'arm64' }), {
    destination: 'out',
    targetOS: 'darwin',
    targetArch: 'arm64',
    outputName: BASE_NAME,
  })
  assert.deepEqual(parseArgs(['out'], { platform: 'darwin', arch: 'x64' }), {
    destination: 'out',
    targetOS: 'darwin',
    targetArch: 'amd64',
    outputName: BASE_NAME,
  })
  assert.deepEqual(parseArgs(['out', '--universal'], { platform: 'darwin', arch: 'arm64' }), {
    destination: 'out',
    targetOS: 'darwin',
    targetArch: 'universal',
    outputName: BASE_NAME,
  })
  assert.deepEqual(parseArgs(['out', '--os', 'win32', '--arch', 'aarch64']), {
    destination: 'out',
    targetOS: 'windows',
    targetArch: 'arm64',
    outputName: `${BASE_NAME}.exe`,
  })
})

test('parseArgs rejects conflicting flags and unsafe output names', () => {
  assert.equal(parseArgs([]), null)
  assert.equal(parseArgs(['out', '--os', 'linux', '--universal']), null)
  assert.equal(parseArgs(['out', '--os', 'win32', '--arch', 'universal']), null)
  assert.equal(parseArgs(['out', '--os', 'darwin', '--universal', '--arch', 'arm64']), null)
  for (const badName of [
    '../evil',
    'a/b',
    'a\\b',
    '.',
    '..',
    'foo..bar',
    ' leading',
    'bridge.licenses.txt',
    'bridge.meta.json',
  ]) {
    assert.equal(parseArgs(['out', '--name', badName]), null, badName)
  }
})

test('readVersion and readCargoVersion stay in sync in native/bridge', () => {
  const version = readVersion(BRIDGE_DIR)
  const cargoVersion = readCargoVersion(BRIDGE_DIR)
  assert.match(version, /^\d+\.\d+\.\d+$/)
  assert.equal(cargoVersion, version)

  const dir = mkdtempSync(path.join(tmpdir(), 'kettu-bridge-ver-'))
  try {
    writeFileSync(path.join(dir, 'version.json'), JSON.stringify({ version: '1.2.3' }))
    writeFileSync(
      path.join(dir, 'Cargo.toml'),
      '[package]\nname = "kettu-protocol-bridge"\nversion = "1.2.3" # comment\n\n[dependencies]\nfoo = "9.9.9"\n',
    )
    assert.equal(readVersion(dir), '1.2.3')
    assert.equal(readCargoVersion(dir), '1.2.3')

    writeFileSync(path.join(dir, 'version.json'), JSON.stringify({ version: '1.2' }))
    assert.throws(() => readVersion(dir), /X\.Y\.Z/)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('resolveBuildPlan handles Windows arm64, Linux musl, and macOS targets', () => {
  for (const [key, triple] of Object.entries(RUST_TARGET_MAP)) {
    const [targetOS, targetArch] = key.split('/')
    assert.equal(
      validateRustTarget(
        /** @type {'darwin' | 'linux' | 'windows'} */ (targetOS),
        /** @type {'arm64' | 'amd64'} */ (targetArch),
        triple,
      ),
      true,
    )
  }
  assert.equal(validateRustTarget('linux', 'amd64', 'x86_64-unknown-linux-musl'), true)
  assert.equal(validateRustTarget('linux', 'arm64', 'aarch64-unknown-linux-musl'), true)
  assert.equal(validateRustTarget('linux', 'arm64', 'x86_64-unknown-linux-musl'), false)
  assert.equal(validateRustTarget('windows', 'arm64', 'x86_64-pc-windows-msvc'), false)
  assert.equal(validateRustTarget('darwin', 'amd64', 'aarch64-apple-darwin'), false)
  assert.equal(validateRustTarget('linux', 'amd64', 'x86_64-unknown-linux-musl --bad'), false)

  // Native Windows arm64 builds without --target; x64 rustup on Windows arm64 forces aarch64.
  assert.deepEqual(
    resolveBuildPlan({
      targetOS: 'windows',
      targetArch: 'arm64',
      env: {},
      hostPlatform: 'win32',
      hostArch: 'arm64',
      rustcHost: 'aarch64-pc-windows-msvc',
    }),
    { cargoTargets: [null], metadataTargets: ['aarch64-pc-windows-msvc'], lipo: false },
  )
  assert.deepEqual(
    resolveBuildPlan({
      targetOS: 'windows',
      targetArch: 'arm64',
      env: {},
      hostPlatform: 'win32',
      hostArch: 'arm64',
      rustcHost: 'x86_64-pc-windows-msvc',
    }),
    {
      cargoTargets: ['aarch64-pc-windows-msvc'],
      metadataTargets: ['aarch64-pc-windows-msvc'],
      lipo: false,
    },
  )

  // Linux musl remote-compatible release builds pass the exact musl target to Cargo and metadata.
  assert.deepEqual(
    resolveBuildPlan({
      targetOS: 'linux',
      targetArch: 'arm64',
      env: { KETTU_BRIDGE_RUST_TARGET: 'aarch64-unknown-linux-musl' },
      hostPlatform: 'linux',
      hostArch: 'arm64',
      rustcHost: 'aarch64-unknown-linux-gnu',
    }),
    {
      cargoTargets: ['aarch64-unknown-linux-musl'],
      metadataTargets: ['aarch64-unknown-linux-musl'],
      lipo: false,
    },
  )

  // Native musl host preserves its musl triple for cargo metadata.
  assert.deepEqual(
    resolveBuildPlan({
      targetOS: 'linux',
      targetArch: 'amd64',
      env: {},
      hostPlatform: 'linux',
      hostArch: 'x64',
      rustcHost: 'x86_64-unknown-linux-musl',
    }),
    { cargoTargets: [null], metadataTargets: ['x86_64-unknown-linux-musl'], lipo: false },
  )

  // A stray CARGO_BUILD_TARGET cannot silently redirect a native build to another triple.
  assert.equal(
    resolveRustTarget('windows', 'amd64', {
      env: { CARGO_BUILD_TARGET: 'aarch64-pc-windows-msvc' },
      hostPlatform: 'win32',
      hostArch: 'x64',
      rustcHost: 'x86_64-pc-windows-msvc',
    }),
    'x86_64-pc-windows-msvc',
  )

  // Universal macOS resolves both Apple targets and rejects single-target overrides.
  assert.deepEqual(
    resolveBuildPlan({
      targetOS: 'darwin',
      targetArch: 'universal',
      env: {},
      hostPlatform: 'darwin',
      hostArch: 'arm64',
      rustcHost: 'aarch64-apple-darwin',
    }),
    {
      cargoTargets: ['aarch64-apple-darwin', 'x86_64-apple-darwin'],
      metadataTargets: ['aarch64-apple-darwin', 'x86_64-apple-darwin'],
      lipo: true,
    },
  )
  assert.throws(
    () =>
      resolveBuildPlan({
        targetOS: 'darwin',
        targetArch: 'universal',
        env: { KETTU_BRIDGE_RUST_TARGET: 'aarch64-apple-darwin' },
      }),
    /cannot be combined/,
  )
  assert.throws(
    () =>
      resolveBuildPlan({
        targetOS: 'linux',
        targetArch: 'arm64',
        env: { KETTU_BRIDGE_RUST_TARGET: 'x86_64-unknown-linux-musl' },
      }),
    /does not match linux\/arm64/,
  )
})

test('parseRustcHost and parseCargoExecutable extract exact metadata from tool output', () => {
  assert.equal(
    parseRustcHost('rustc 1.86.0\r\nbinary: rustc\r\nhost: aarch64-pc-windows-msvc\r\n'),
    'aarch64-pc-windows-msvc',
  )
  assert.equal(parseRustcHost('no host line'), null)

  const cargoStdout = [
    'not json',
    JSON.stringify({
      reason: 'compiler-artifact',
      target: { name: 'kettu_protocol_bridge', kind: ['lib'] },
      executable: null,
    }),
    JSON.stringify({
      reason: 'compiler-artifact',
      target: { name: BASE_NAME, kind: ['test'] },
      executable: '/tmp/test-bin',
    }),
    JSON.stringify({
      reason: 'compiler-artifact',
      target: { name: BASE_NAME, kind: ['bin'] },
      executable: '/tmp/target/aarch64-unknown-linux-musl/release/kettu-protocol-bridge',
    }),
  ].join('\n')
  assert.equal(
    parseCargoExecutable(cargoStdout),
    '/tmp/target/aarch64-unknown-linux-musl/release/kettu-protocol-bridge',
  )
  assert.equal(parseCargoExecutable(''), null)
})

test('writeOutputsAtomically sets Unix executable bits and cleans up on failure', () => {
  const dir = mkdtempSync(path.join(tmpdir(), 'kettu-bridge-out-'))
  try {
    const builtPath = path.join(dir, 'built-bin')
    const outDir = path.join(dir, 'dist')
    writeFileSync(builtPath, '#!/bin/sh\necho 0.2.0\n', { mode: 0o600 })

    const target = writeOutputsAtomically({
      builtPath,
      destination: outDir,
      outputName: 'kettu-protocol-bridge-0.2.0-linux-arm64',
      notices: 'Oinas protocol bridge notices\n',
    })
    assert.equal(readFileSync(target, 'utf8'), '#!/bin/sh\necho 0.2.0\n')
    assert.equal(readFileSync(`${target}.licenses.txt`, 'utf8'), 'Oinas protocol bridge notices\n')
    assert.deepEqual(readdirSync(outDir).sort(), [
      'kettu-protocol-bridge-0.2.0-linux-arm64',
      'kettu-protocol-bridge-0.2.0-linux-arm64.licenses.txt',
    ])

    if (process.platform !== 'win32') {
      assert.equal(statSync(target).mode & 0o777, 0o755)
      assert.equal(statSync(`${target}.licenses.txt`).mode & 0o777, 0o644)
    }

    assert.throws(() =>
      writeOutputsAtomically({
        builtPath: path.join(dir, 'missing-bin'),
        destination: outDir,
        outputName: 'kettu-protocol-bridge-0.2.0-darwin-x64',
        notices: 'notices\n',
      }),
    )
    assert.equal(
      readdirSync(outDir).some((name) => name.endsWith('.new')),
      false,
    )
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
