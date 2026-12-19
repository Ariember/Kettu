// Standalone isolated verification for `native/desktop/preview/package-peers.mjs`.
// Copies only peer runtime packages into a dedicated `mkdtemp` folder outside the checkout,
// verifies pure standalone module/polyfill loading without instantiating WebRTC connections or
// touching any network, and removes only its own temp folder.
// Run with `node native/desktop/preview/package-peers.test.mjs`.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import console from 'node:console'
import { existsSync, realpathSync } from 'node:fs'
import { mkdir, mkdtemp, readdir, readFile, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { copyPeers, platformPeerAddons, resolvePeerPackages } from './package-peers.mjs'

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

function normalizeForCompare(value) {
  return process.platform === 'win32' ? value.toLowerCase() : value
}

function isInside(parent, child) {
  const rel = path.relative(normalizeForCompare(parent), normalizeForCompare(child))
  return rel === '' || (!rel.startsWith('..') && !path.isAbsolute(rel))
}

export async function verifyPackagePeers() {
  // 1. Platform addon selection covers all supported OS/arch targets and rejects unsupported ones.
  assert.deepEqual(platformPeerAddons('win32', 'x64'), ['@node-datachannel/win32-x64-msvc'])
  assert.deepEqual(platformPeerAddons('win32', 'arm64'), ['@node-datachannel/win32-arm64-msvc'])
  assert.deepEqual(platformPeerAddons('darwin', 'arm64'), ['@node-datachannel/darwin-arm64'])
  assert.deepEqual(platformPeerAddons('darwin', 'x64'), ['@node-datachannel/darwin-x64'])
  assert.deepEqual(platformPeerAddons('linux', 'x64'), [
    '@node-datachannel/linux-x64-gnu',
    '@node-datachannel/linux-x64-musl',
  ])
  assert.deepEqual(platformPeerAddons('linux', 'arm64'), [
    '@node-datachannel/linux-arm64-gnu',
    '@node-datachannel/linux-arm64-musl',
  ])
  assert.deepEqual(platformPeerAddons('android', 'arm64'), ['@node-datachannel/android-arm64'])
  assert.deepEqual(platformPeerAddons('freebsd', 'x64'), [])

  const stage = await mkdtemp(path.join(tmpdir(), 'kettu-package-peers-test-'))
  try {
    // 2. Real checkout copy into a blank temp runtime outside E:\code\Kettu, then verify pure
    // standalone ESM + CJS resolution and polyfill export without instantiating any connection.
    const runtimeDir = path.join(stage, 'runtime')
    await mkdir(runtimeDir, { recursive: true })
    const warnings = []
    const copyResult = await copyPeers(runtimeDir, {
      root: REPO_ROOT,
      warn: (msg) => warnings.push(msg),
    })

    const expectedAddons = platformPeerAddons(process.platform, process.arch)
    assert.equal(copyResult.copied, true, `Expected peers to copy cleanly: ${copyResult.warning}`)
    assert.equal(copyResult.reason, null)
    assert.equal(copyResult.warning, null)
    assert.deepEqual(warnings, [])
    assert.ok(copyResult.packages.includes('node-datachannel'))
    assert.ok(copyResult.packages.includes('detect-libc'))
    const copiedAddons = copyResult.packages.filter((name) => name.startsWith('@node-datachannel/'))
    assert.ok(copiedAddons.length >= 1)
    for (const addon of copiedAddons) {
      assert.ok(expectedAddons.includes(addon), `Unexpected addon ${addon}`)
    }

    // Verify licenses are shipped and dev/source/debug bloat is excluded.
    assert.ok(existsSync(path.join(runtimeDir, 'node_modules/node-datachannel/LICENSE')))
    assert.ok(existsSync(path.join(runtimeDir, 'node_modules/detect-libc/LICENSE')))
    const copiedFiles = await listRelativeFiles(path.join(runtimeDir, 'node_modules'))
    assert.ok(!copiedFiles.some((f) => f.endsWith('.map')), 'Sourcemaps must not be shipped')
    assert.ok(!copiedFiles.some((f) => f.includes('/src/cpp/')), 'C++ sources must not be shipped')
    assert.ok(!copiedFiles.some((f) => f.includes('.pnpm')), 'pnpm store must not be copied')

    const addonManifest = JSON.parse(
      await readFile(
        path.join(runtimeDir, 'node_modules', copiedAddons[0], 'package.json'),
        'utf8',
      ),
    )
    assert.ok(typeof addonManifest.license === 'string' && addonManifest.license.length > 0)

    // Probe standalone resolution in a clean child Node process outside the checkout.
    const probeScript = path.join(runtimeDir, 'probe-peers.mjs')
    await writeFile(
      probeScript,
      [
        `import { realpathSync } from 'node:fs'`,
        `import { createRequire } from 'node:module'`,
        `const require = createRequire(import.meta.url)`,
        `const polyfillCjs = realpathSync(require.resolve('node-datachannel/polyfill'))`,
        `const detectLibc = realpathSync(require.resolve('detect-libc'))`,
        `const addon = realpathSync(require.resolve(${JSON.stringify(copiedAddons[0])}))`,
        `const mod = await import('node-datachannel/polyfill')`,
        `const Ctor = mod.RTCPeerConnection ?? mod.default?.RTCPeerConnection`,
        `console.log(JSON.stringify({`,
        `  hasCtor: typeof Ctor === 'function',`,
        `  polyfillCjs,`,
        `  detectLibc,`,
        `  addon,`,
        `}))`,
      ].join('\n'),
      'utf8',
    )

    const env = { ...process.env }
    delete env.NODE_OPTIONS
    delete env.NODE_PATH
    const rawOut = execFileSync(process.execPath, ['--no-global-search-paths', probeScript], {
      cwd: runtimeDir,
      encoding: 'utf8',
      windowsHide: true,
      env,
    })
    const probe = JSON.parse(rawOut.trim())
    const realRuntime = realpathSync(runtimeDir)
    assert.equal(probe.hasCtor, true, 'Standalone polyfill must export RTCPeerConnection')
    assert.ok(isInside(realRuntime, probe.polyfillCjs), 'polyfill must resolve inside temp runtime')
    assert.ok(
      isInside(realRuntime, probe.detectLibc),
      'detect-libc must resolve inside temp runtime',
    )
    assert.ok(isInside(realRuntime, probe.addon), 'native addon must resolve inside temp runtime')

    // 3. Missing optional prebuilt addon warns clearly and leaves runtime untouched (no crash).
    const fakeNoAddon = path.join(stage, 'fake-no-addon')
    await mkdir(path.join(fakeNoAddon, 'node_modules/node-datachannel'), { recursive: true })
    await mkdir(path.join(fakeNoAddon, 'node_modules/detect-libc'), { recursive: true })
    await writeFile(path.join(fakeNoAddon, 'package.json'), JSON.stringify({ name: 'fake-root' }))
    await writeFile(
      path.join(fakeNoAddon, 'node_modules/node-datachannel/package.json'),
      JSON.stringify({
        name: 'node-datachannel',
        version: '0.33.6',
        dependencies: { 'detect-libc': '^2.0.4' },
        optionalDependencies: { [expectedAddons[0]]: '0.33.6' },
      }),
    )
    await writeFile(
      path.join(fakeNoAddon, 'node_modules/detect-libc/package.json'),
      JSON.stringify({ name: 'detect-libc', version: '2.1.2' }),
    )
    const outNoAddon = path.join(stage, 'runtime-no-addon')
    await mkdir(outNoAddon, { recursive: true })
    const noAddonWarnings = []
    const noAddonRes = await copyPeers(outNoAddon, {
      root: fakeNoAddon,
      warn: (msg) => noAddonWarnings.push(msg),
    })
    assert.equal(noAddonRes.copied, false)
    assert.equal(noAddonRes.reason, 'missing_addon')
    assert.equal(noAddonWarnings.length, 1)
    assert.match(noAddonWarnings[0], /Peer-to-peer WebRTC unavailable/i)
    assert.match(noAddonWarnings[0], /direct and SSH/i)
    assert.equal(existsSync(path.join(outNoAddon, 'node_modules/node-datachannel')), false)

    // 4. Missing node-datachannel and unsupported platform both degrade cleanly with warnings.
    const emptyRoot = path.join(stage, 'empty-root')
    await mkdir(emptyRoot, { recursive: true })
    await writeFile(path.join(emptyRoot, 'package.json'), JSON.stringify({ name: 'empty' }))
    const emptyOut = path.join(stage, 'runtime-empty')
    await mkdir(emptyOut, { recursive: true })
    const emptyWarnings = []
    const emptyRes = await copyPeers(emptyOut, {
      root: emptyRoot,
      warn: (msg) => emptyWarnings.push(msg),
    })
    assert.equal(emptyRes.copied, false)
    assert.equal(emptyRes.reason, 'missing_package')
    assert.equal(emptyWarnings.length, 1)

    const unsupportedWarnings = []
    const unsupportedRes = await copyPeers(emptyOut, {
      root: REPO_ROOT,
      platform: 'freebsd',
      arch: 'x64',
      warn: (msg) => unsupportedWarnings.push(msg),
    })
    assert.equal(unsupportedRes.copied, false)
    assert.equal(unsupportedRes.reason, 'unsupported_platform')
    assert.equal(unsupportedWarnings.length, 1)

    // 5. Path guard rejects symlinks inside checkout node_modules that escape checkout root.
    const outsidePkg = path.join(stage, 'outside-pkg')
    await mkdir(outsidePkg, { recursive: true })
    await writeFile(
      path.join(outsidePkg, 'package.json'),
      JSON.stringify({ name: 'node-datachannel', version: '0.0.0' }),
    )
    const escapeRoot = path.join(stage, 'escape-root')
    await mkdir(path.join(escapeRoot, 'node_modules'), { recursive: true })
    await writeFile(path.join(escapeRoot, 'package.json'), JSON.stringify({ name: 'escape' }))
    await symlink(
      outsidePkg,
      path.join(escapeRoot, 'node_modules/node-datachannel'),
      process.platform === 'win32' ? 'junction' : 'dir',
    )
    assert.throws(() => resolvePeerPackages({ root: escapeRoot }), /escapes allowed boundary/i)
  } finally {
    await rm(stage, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  await verifyPackagePeers()
  console.log('Package peers checks passed.')
}
