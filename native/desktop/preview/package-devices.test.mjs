// Standalone isolated verification for `native/desktop/preview/package-devices.mjs`.
// Uses only temporary directories and synthetic fixture files: never runs device SDKs,
// never downloads helpers, never spawns workers, and cleans up only its own temp folder.
// Run with `node native/desktop/preview/package-devices.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { existsSync } from 'node:fs'
import { chmod, mkdir, mkdtemp, readdir, readFile, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import {
  copyDevices,
  deviceHelperNotices,
  platformDeviceHelpers,
  platformDevicePackages,
  readPinnedScrcpy,
  resolveDeviceHelpers,
  resolveDevicePackages,
} from './package-devices.mjs'

const REPO_ROOT = path.resolve(import.meta.dirname, '../../..')

async function listRelativeFiles(dir, prefix = '') {
  const out = []
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      out.push(...(await listRelativeFiles(full, rel)))
    } else {
      out.push(rel)
    }
  }
  return out
}

function makeMachO64(cpuType) {
  const buf = Buffer.alloc(32)
  buf.writeUInt32LE(0xfeedfacf, 0)
  buf.writeUInt32LE(cpuType, 4)
  return buf
}

function makeUniversalMachO(sliceCount = 2) {
  const buf = Buffer.alloc(32)
  buf.writeUInt32BE(0xcafebabe, 0)
  buf.writeUInt32BE(sliceCount, 4)
  return buf
}

async function writeFakeAgentDevice(rootDir) {
  const pkgDir = path.join(rootDir, 'node_modules/agent-device')
  await mkdir(path.join(pkgDir, 'bin'), { recursive: true })
  await mkdir(path.join(pkgDir, 'dist/src/internal'), { recursive: true })
  await writeFile(
    path.join(pkgDir, 'package.json'),
    JSON.stringify({ name: 'agent-device', version: '0.21.36', license: 'MIT' }),
  )
  await writeFile(path.join(pkgDir, 'LICENSE'), 'MIT License\n')
  await writeFile(path.join(pkgDir, 'bin/agent-device.mjs'), 'export {}\n')
  await writeFile(path.join(pkgDir, 'dist/src/internal/bin.js'), 'export {}\n')
}

async function writeFakeServeSim(rootDir, { withWs = true } = {}) {
  const pkgDir = path.join(rootDir, 'node_modules/@expo/serve-sim')
  await mkdir(path.join(pkgDir, 'dist'), { recursive: true })
  await writeFile(
    path.join(pkgDir, 'package.json'),
    JSON.stringify({
      name: '@expo/serve-sim',
      version: '0.13.3',
      license: 'Apache-2.0',
      dependencies: { ws: '8.22.0' },
    }),
  )
  await writeFile(path.join(pkgDir, 'LICENSE'), 'Apache-2.0 License\n')
  await writeFile(path.join(pkgDir, 'dist/serve-sim.js'), 'export {}\n')
  if (withWs) {
    const wsDir = path.join(rootDir, 'node_modules/ws')
    await mkdir(wsDir, { recursive: true })
    await writeFile(
      path.join(wsDir, 'package.json'),
      JSON.stringify({ name: 'ws', version: '8.22.0', license: 'MIT' }),
    )
    await writeFile(path.join(wsDir, 'LICENSE'), 'MIT License\n')
    await writeFile(path.join(wsDir, 'index.js'), 'module.exports = {}\n')
  }
}

async function writeFakeHelpersScript(rootDir, version, sha256) {
  const dir = path.join(rootDir, 'tools/install')
  await mkdir(dir, { recursive: true })
  await writeFile(
    path.join(dir, 'device-helpers.mjs'),
    `const SCRCPY_VERSION = '${version}'\nconst SCRCPY_SHA256 = '${sha256}'\n`,
  )
}

export async function verifyPackageDevices() {
  // 1. Platform package and helper allowlists match supported targets.
  assert.deepEqual(platformDevicePackages('win32', 'x64'), {
    required: ['agent-device'],
    optional: [],
  })
  assert.deepEqual(platformDevicePackages('linux', 'arm64'), {
    required: ['agent-device'],
    optional: [],
  })
  assert.deepEqual(platformDevicePackages('darwin', 'x64'), {
    required: ['agent-device'],
    optional: [],
  })
  assert.deepEqual(platformDevicePackages('darwin', 'arm64'), {
    required: ['agent-device'],
    optional: ['@expo/serve-sim'],
  })
  assert.deepEqual(platformDeviceHelpers('win32'), ['scrcpy-server'])
  assert.deepEqual(platformDeviceHelpers('linux'), ['scrcpy-server'])
  assert.deepEqual(platformDeviceHelpers('darwin'), [
    'scrcpy-server',
    'kettu-ios-device',
    'kettu-ios-usb-capture',
  ])
  assert.deepEqual(platformDeviceHelpers('freebsd'), [])

  // 2. Pinned scrcpy version and hash are read statically from tools/install/device-helpers.mjs.
  const pinnedRepo = readPinnedScrcpy(REPO_ROOT)
  assert.match(pinnedRepo.version, /^\d+\.\d+(?:\.\d+)?(?:-[0-9A-Za-z.-]+)?$/)
  assert.match(pinnedRepo.sha256, /^[0-9a-f]{64}$/)

  const stage = await mkdtemp(path.join(tmpdir(), 'kettu-package-devices-test-'))
  try {
    // 3. Real checkout agent-device copies cleanly even when out/helpers is absent (no SDK build).
    const repoRuntime = path.join(stage, 'repo-runtime')
    await mkdir(repoRuntime, { recursive: true })
    const missingHelpersDir = path.join(stage, 'nonexistent-helpers')
    const repoWarnings = []
    const repoRes = await copyDevices(repoRuntime, {
      root: REPO_ROOT,
      helpersDir: missingHelpersDir,
      warn: (msg) => repoWarnings.push(msg),
    })
    assert.ok(repoRes.packages.includes('agent-device'))
    assert.deepEqual(repoRes.helpers, [])
    assert.ok(repoRes.missingHelpers.includes('scrcpy-server'))
    assert.ok(repoWarnings.some((msg) => /scrcpy-server/i.test(msg)))
    assert.equal(existsSync(path.join(repoRuntime, 'helpers')), false)
    assert.equal(
      existsSync(path.join(repoRuntime, 'node_modules/agent-device/bin/agent-device.mjs')),
      true,
    )
    assert.equal(existsSync(path.join(repoRuntime, 'node_modules/agent-device/LICENSE')), true)
    const copiedRepoFiles = await listRelativeFiles(path.join(repoRuntime, 'node_modules'))
    assert.ok(!copiedRepoFiles.some((f) => f.endsWith('.map')), 'Sourcemaps must not be shipped')
    assert.ok(!copiedRepoFiles.some((f) => f.endsWith('.d.ts')), 'Type defs must not be shipped')
    assert.ok(!copiedRepoFiles.some((f) => f.includes('.pnpm')), 'pnpm store must not be copied')
    assert.deepEqual(deviceHelperNotices({ root: REPO_ROOT, helpersDir: missingHelpersDir }), [])

    // 4. macOS Apple Silicon includes @expo/serve-sim + transitive deps and verifies platform helpers.
    const macRoot = path.join(stage, 'mac-root')
    await mkdir(macRoot, { recursive: true })
    await writeFile(path.join(macRoot, 'package.json'), JSON.stringify({ name: 'mac-root' }))
    await writeFakeAgentDevice(macRoot)
    await writeFakeServeSim(macRoot, { withWs: true })

    const scrcpyBytes = Buffer.from('synthetic-scrcpy-server-payload-for-test')
    const scrcpySha = createHash('sha256').update(scrcpyBytes).digest('hex')
    await writeFakeHelpersScript(macRoot, '5.0.1', scrcpySha)

    const macHelpers = path.join(macRoot, 'out/helpers')
    await mkdir(macHelpers, { recursive: true })
    await writeFile(path.join(macHelpers, 'scrcpy-server'), scrcpyBytes)
    await writeFile(path.join(macHelpers, 'kettu-ios-device'), makeMachO64(0x0100000c))
    await writeFile(path.join(macHelpers, 'kettu-ios-usb-capture'), makeUniversalMachO(2))
    await writeFile(path.join(macHelpers, 'kettu-protocol-bridge'), 'must-never-be-packaged')
    await writeFile(path.join(macHelpers, 'unexpected-binary'), 'must-never-be-packaged')
    if (process.platform !== 'win32') {
      await chmod(path.join(macHelpers, 'kettu-ios-device'), 0o755)
      await chmod(path.join(macHelpers, 'kettu-ios-usb-capture'), 0o755)
    }

    const macPkgRes = resolveDevicePackages({ root: macRoot, platform: 'darwin', arch: 'arm64' })
    assert.equal(macPkgRes.available, true)
    assert.deepEqual(macPkgRes.noticePackages, ['agent-device', '@expo/serve-sim'])
    assert.deepEqual(
      macPkgRes.packages.map((p) => p.name),
      ['agent-device', '@expo/serve-sim', 'ws'],
    )

    const macRuntime = path.join(stage, 'mac-runtime')
    await mkdir(macRuntime, { recursive: true })
    const macWarnings = []
    const macCopy = await copyDevices(macRuntime, {
      root: macRoot,
      platform: 'darwin',
      arch: 'arm64',
      warn: (msg) => macWarnings.push(msg),
    })
    assert.deepEqual(macWarnings, [])
    assert.deepEqual(macCopy.packages, ['agent-device', '@expo/serve-sim', 'ws'])
    assert.deepEqual(macCopy.helpers, [
      'scrcpy-server',
      'kettu-ios-device',
      'kettu-ios-usb-capture',
    ])
    assert.equal(existsSync(path.join(macRuntime, 'node_modules/@expo/serve-sim/LICENSE')), true)
    assert.equal(existsSync(path.join(macRuntime, 'node_modules/ws/LICENSE')), true)
    assert.equal(existsSync(path.join(macRuntime, 'helpers/scrcpy-server')), true)
    assert.equal(existsSync(path.join(macRuntime, 'helpers/kettu-ios-device')), true)
    assert.equal(existsSync(path.join(macRuntime, 'helpers/kettu-ios-usb-capture')), true)
    assert.equal(existsSync(path.join(macRuntime, 'helpers/kettu-protocol-bridge')), false)
    assert.equal(existsSync(path.join(macRuntime, 'helpers/unexpected-binary')), false)
    const notices = deviceHelperNotices({ root: macRoot, platform: 'darwin', arch: 'arm64' })
    assert.equal(notices.length, 1)
    assert.equal(notices[0].name, 'scrcpy-server')
    assert.equal(notices[0].version, '5.0.1')
    assert.equal(notices[0].license, 'Apache-2.0')

    // 5. Non-macOS targets never package macOS helpers or @expo/serve-sim even if present.
    const pinScriptPath = path.join(macRoot, 'tools/install/device-helpers.mjs')
    await writeFile(
      pinScriptPath,
      `const SCRCPY_VERSION = "5.1"\r\nconst SCRCPY_SHA256 = "${scrcpySha}"\r\n`,
    )
    assert.deepEqual(readPinnedScrcpy(macRoot), { version: '5.1', sha256: scrcpySha })
    const winNotices = deviceHelperNotices({ root: macRoot, platform: 'win32', arch: 'x64' })
    assert.equal(winNotices.length, 1)
    assert.equal(winNotices[0].version, '5.1')
    const winRuntime = path.join(stage, 'win-runtime')
    await mkdir(winRuntime, { recursive: true })
    const winWarnings = []
    const winCopy = await copyDevices(winRuntime, {
      root: macRoot,
      platform: 'win32',
      arch: 'x64',
      warn: (msg) => winWarnings.push(msg),
    })
    assert.deepEqual(winWarnings, [])
    assert.deepEqual(winCopy.packages, ['agent-device'])
    assert.deepEqual(winCopy.helpers, ['scrcpy-server'])
    assert.equal(existsSync(path.join(winRuntime, 'node_modules/@expo/serve-sim')), false)
    assert.equal(existsSync(path.join(winRuntime, 'helpers/scrcpy-server')), true)
    assert.equal(existsSync(path.join(winRuntime, 'helpers/kettu-ios-device')), false)
    assert.equal(existsSync(path.join(winRuntime, 'helpers/kettu-ios-usb-capture')), false)

    // 6. Wrong-arch Mach-O binary is skipped cleanly with warning on darwin/x64.
    const x64Helpers = resolveDeviceHelpers({ root: macRoot, platform: 'darwin', arch: 'x64' })
    assert.deepEqual(
      x64Helpers.verified.map((h) => h.name),
      ['scrcpy-server', 'kettu-ios-usb-capture'],
    )
    assert.deepEqual(
      x64Helpers.skipped.map((h) => [h.name, h.reason]),
      [['kettu-ios-device', 'invalid_binary']],
    )

    // 7. Tampered scrcpy-server and non-Mach-O iOS helpers are rejected without blocking build.
    const badHelpersDir = path.join(stage, 'bad-helpers')
    await mkdir(badHelpersDir, { recursive: true })
    await writeFile(path.join(badHelpersDir, 'scrcpy-server'), Buffer.from('tampered-bytes'))
    await writeFile(path.join(badHelpersDir, 'kettu-ios-device'), 'not a macho binary')
    await writeFile(path.join(badHelpersDir, 'kettu-ios-usb-capture'), '')
    const badRuntime = path.join(stage, 'bad-runtime')
    await mkdir(badRuntime, { recursive: true })
    const badWarnings = []
    const badCopy = await copyDevices(badRuntime, {
      root: macRoot,
      helpersDir: badHelpersDir,
      platform: 'darwin',
      arch: 'arm64',
      warn: (msg) => badWarnings.push(msg),
    })
    assert.deepEqual(badCopy.helpers, [])
    assert.equal(existsSync(path.join(badRuntime, 'helpers')), false)
    assert.deepEqual(
      badCopy.skippedHelpers.map((h) => [h.name, h.reason]),
      [
        ['scrcpy-server', 'invalid_hash'],
        ['kettu-ios-device', 'invalid_binary'],
        ['kettu-ios-usb-capture', 'not_file'],
      ],
    )
    assert.equal(badWarnings.length, 3)
    assert.deepEqual(
      deviceHelperNotices({
        root: macRoot,
        helpersDir: badHelpersDir,
        platform: 'darwin',
        arch: 'arm64',
      }),
      [],
    )

    // 8. Missing optional @expo/serve-sim or missing dep degrades with warning on darwin-arm64.
    const noSimRoot = path.join(stage, 'no-sim-root')
    await mkdir(noSimRoot, { recursive: true })
    await writeFile(path.join(noSimRoot, 'package.json'), JSON.stringify({ name: 'no-sim' }))
    await writeFakeAgentDevice(noSimRoot)
    await writeFakeServeSim(noSimRoot, { withWs: false })
    const noSimPkg = resolveDevicePackages({ root: noSimRoot, platform: 'darwin', arch: 'arm64' })
    assert.equal(noSimPkg.available, true)
    assert.deepEqual(noSimPkg.noticePackages, ['agent-device'])
    assert.deepEqual(
      noSimPkg.packages.map((p) => p.name),
      ['agent-device'],
    )
    assert.equal(noSimPkg.warnings.length, 1)
    assert.match(noSimPkg.warnings[0], /@expo\/serve-sim.*ws/i)

    // 9. Missing required agent-device fails explicitly (never simulates success).
    const emptyRoot = path.join(stage, 'empty-root')
    await mkdir(emptyRoot, { recursive: true })
    await writeFile(path.join(emptyRoot, 'package.json'), JSON.stringify({ name: 'empty' }))
    const emptyPkg = resolveDevicePackages({ root: emptyRoot })
    assert.equal(emptyPkg.available, false)
    assert.equal(emptyPkg.reason, 'missing_package')
    const emptyRuntime = path.join(stage, 'empty-runtime')
    await mkdir(emptyRuntime, { recursive: true })
    await assert.rejects(
      () => copyDevices(emptyRuntime, { root: emptyRoot }),
      /agent-device is not installed/i,
    )

    // 10. Symlink escape guards fail closed for both packages and helpers.
    const outsideDir = path.join(stage, 'outside')
    await mkdir(outsideDir, { recursive: true })
    await writeFile(
      path.join(outsideDir, 'package.json'),
      JSON.stringify({ name: 'agent-device', version: '0.0.0' }),
    )
    await writeFile(path.join(outsideDir, 'scrcpy-server'), scrcpyBytes)

    const escapeRoot = path.join(stage, 'escape-root')
    await mkdir(path.join(escapeRoot, 'node_modules'), { recursive: true })
    await writeFile(path.join(escapeRoot, 'package.json'), JSON.stringify({ name: 'escape' }))
    await symlink(
      outsideDir,
      path.join(escapeRoot, 'node_modules/agent-device'),
      process.platform === 'win32' ? 'junction' : 'dir',
    )
    assert.throws(() => resolveDevicePackages({ root: escapeRoot }), /escapes allowed boundary/i)

    const escapeHelpers = path.join(stage, 'escape-helpers')
    await mkdir(escapeHelpers, { recursive: true })
    let linkedHelper = false
    try {
      await symlink(
        path.join(outsideDir, 'scrcpy-server'),
        path.join(escapeHelpers, 'scrcpy-server'),
        'file',
      )
      linkedHelper = true
    } catch (error) {
      if (error?.code !== 'EPERM') throw error
      // Unprivileged Windows disallows file symlinks; a junction still exercises the realpath guard.
      await symlink(outsideDir, path.join(escapeHelpers, 'scrcpy-server'), 'junction')
      linkedHelper = true
    }
    assert.equal(linkedHelper, true)
    assert.throws(
      () => resolveDeviceHelpers({ root: macRoot, helpersDir: escapeHelpers }),
      /escapes allowed boundary/i,
    )

    // 11. Keep prerelease tags intact and reject malformed pins before copying any helpers.
    for (const version of ['5.1-rc.1', '5.0.1-beta.2']) {
      await writeFakeHelpersScript(macRoot, version, scrcpySha)
      assert.deepEqual(readPinnedScrcpy(macRoot), { version, sha256: scrcpySha })
    }
    const invalidPin = /Could not read pinned scrcpy-server version\/SHA-256/
    for (const version of [
      '',
      '5',
      '5.',
      '.1',
      '5.1.',
      '5.1.2.3',
      'v5.1',
      '5.1-',
      '5.a',
      '5.1/b',
    ]) {
      await writeFakeHelpersScript(macRoot, version, scrcpySha)
      assert.throws(() => readPinnedScrcpy(macRoot), invalidPin)
    }
    for (const sha of ['', 'a'.repeat(63), 'a'.repeat(65), 'A'.repeat(64), 'g'.repeat(64)]) {
      await writeFakeHelpersScript(macRoot, '5.1', sha)
      assert.throws(() => readPinnedScrcpy(macRoot), invalidPin)
    }
    for (const source of [
      `const SCRCPY_VERSION = '5.1"\nconst SCRCPY_SHA256 = '${scrcpySha}'`,
      `const SCRCPY_VERSION = '5.1'\nconst SCRCPY_SHA256 = '${scrcpySha}"`,
      `const SCRCPY_VERSION = '5.1' + extra\nconst SCRCPY_SHA256 = '${scrcpySha}'`,
    ]) {
      await writeFile(pinScriptPath, source)
      assert.throws(() => readPinnedScrcpy(macRoot), invalidPin)
    }

    // 12. Sanity check that vite.live.config.mts & package.mjs wire device-worker and copyDevices.
    const viteSource = await readFile(
      path.join(REPO_ROOT, 'native/desktop/preview/vite.live.config.mts'),
      'utf8',
    )
    assert.match(
      viteSource,
      /'device-worker':\s*resolve\(root,\s*'native\/desktop\/preview',\s*'device-worker\.ts'\)/,
    )
    assert.match(viteSource, /resolveDevicePackages\(\{\s*root\s*\}\)\.noticePackages/)
    assert.match(viteSource, /deviceHelperNotices\(\{\s*root\s*\}\)/)

    const packageSource = await readFile(path.join(REPO_ROOT, 'native/desktop/package.mjs'), 'utf8')
    assert.match(packageSource, /await copyDevices\(runtime,\s*\{\s*root\s*\}\)/)
    assert.match(packageSource, /'device-worker\.cjs'/)
  } finally {
    await rm(stage, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  await verifyPackageDevices()
  console.log('Package devices checks passed.')
}
