// All responses are synthetic. No user profile, repository or network access.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { runnerImport } from 'vite'

const {
  module: { DesktopUpdates, desktopInstallerAsset, parseSha256ForAsset },
} = await runnerImport(join(import.meta.dirname, 'live-desktop-updates.ts'), {
  configFile: false,
  envDir: false,
  logLevel: 'silent',
  resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
})

const sha256 = (data) => createHash('sha256').update(data).digest('hex')

assert.equal(desktopInstallerAsset('win32', 'x64', '0.1.1'), 'Kettu-0.1.1-x64-setup.exe')
assert.equal(desktopInstallerAsset('win32', 'arm64', '0.1.1'), 'Kettu-0.1.1-arm64-setup.exe')
assert.equal(desktopInstallerAsset('darwin', 'arm64', '0.1.1'), 'Kettu-0.1.1-arm64.dmg')
assert.equal(desktopInstallerAsset('darwin', 'x64', '0.1.1'), 'Kettu-0.1.1-x64.dmg')
assert.equal(desktopInstallerAsset('linux', 'x64', '0.1.1'), 'Kettu-0.1.1-amd64.deb')
assert.equal(desktopInstallerAsset('linux', 'arm64', '0.1.1'), 'Kettu-0.1.1-arm64.deb')
assert.equal(desktopInstallerAsset('freebsd', 'x64', '0.1.1'), null)

const installerBytes = Buffer.from('synthetic-nsis-installer-payload-v0.1.1')
const installerHash = sha256(installerBytes)
const checksumsText = `${'0'.repeat(64)}  Kettu-0.1.1-amd64.deb\n${installerHash}  Kettu-0.1.1-x64-setup.exe\n`
assert.equal(parseSha256ForAsset(checksumsText, 'Kettu-0.1.1-x64-setup.exe'), installerHash)
assert.equal(parseSha256ForAsset(checksumsText, 'missing.exe'), null)

const profile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-'))

async function waitForPhase(updater, targetPhase, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    const snap = updater.snapshot()
    if (snap.phase === targetPhase) return snap
    await new Promise((r) => setTimeout(r, 15))
  }
  throw new Error(`Timed out waiting for phase ${targetPhase}, got ${updater.snapshot().phase}`)
}

try {
  // 1. Packaged Windows x64 update flow: check -> download with redirect + SHA-256 -> install (shouldQuit)
  const calls = []
  let channel = 'stable'
  const settings = {
    snapshot: () => ({
      updates: { channel, automatic: 'notify', source: 'auto' },
      proxy: { mode: 'environment' },
    }),
  }
  const redirectUrl =
    'https://release-assets.githubusercontent.com/github-production-release-asset/0.1.1/setup.exe'
  const mockFetch = async (url, init) => {
    calls.push(url)
    assert.equal(init.credentials, 'omit')
    if (url === 'https://api.github.com/repos/Ariember/Kettu/releases/latest') {
      return Response.json({
        tag_name: 'v0.1.1',
        draft: false,
        prerelease: false,
        assets: [
          { name: 'Kettu-0.1.1-x64-setup.exe', digest: `sha256:${installerHash}` },
          { name: 'sha256sums.txt' },
        ],
      })
    }
    if (url === 'https://api.github.com/repos/Ariember/Kettu/releases?per_page=10') {
      return Response.json([
        {
          tag_name: 'v0.2.0',
          draft: true,
          prerelease: true,
          assets: [{ name: 'Kettu-0.2.0-x64-setup.exe' }, { name: 'sha256sums.txt' }],
        },
        {
          tag_name: 'v0.1.2-beta.1',
          draft: false,
          prerelease: true,
          assets: [{ name: 'Kettu-0.1.2-beta.1-x64-setup.exe' }, { name: 'sha256sums.txt' }],
        },
        {
          tag_name: 'v0.1.1',
          draft: false,
          prerelease: false,
          assets: [
            { name: 'Kettu-0.1.1-x64-setup.exe', digest: `sha256:${installerHash}` },
            { name: 'sha256sums.txt' },
          ],
        },
      ])
    }
    if (url === 'https://github.com/Ariember/Kettu/releases/download/v0.1.1/sha256sums.txt') {
      return new Response(checksumsText, { status: 200 })
    }
    if (
      url === 'https://github.com/Ariember/Kettu/releases/download/v0.1.1/Kettu-0.1.1-x64-setup.exe'
    ) {
      return new Response(null, { status: 302, headers: { location: redirectUrl } })
    }
    if (url === redirectUrl) {
      return new Response(installerBytes, {
        status: 200,
        headers: { 'content-length': String(installerBytes.byteLength) },
      })
    }
    throw new Error(`Unexpected URL: ${url}`)
  }

  let changedEvents = 0
  const launched = []
  const revealed = []
  const updater = new DesktopUpdates({
    profile,
    settings,
    version: '0.1.0',
    platform: 'win32',
    arch: 'x64',
    packaged: true,
    onChanged: () => {
      changedEvents += 1
    },
    fetch: mockFetch,
    launchInstaller: async (filePath, plat) => {
      launched.push({ filePath, plat })
      return { shouldQuit: plat === 'win32' }
    },
    revealInstaller: async (filePath) => {
      revealed.push(filePath)
      return true
    },
  })

  // Rejects unexpected fields & invalid commands.
  await assert.rejects(
    updater.handle({ action: 'desktopUpdate', command: 'status', url: 'https://evil' }),
    {
      code: 'unexpected_field',
    },
  )
  await assert.rejects(updater.handle({ action: 'desktopUpdate', command: 'exec' }), {
    code: 'invalid_request',
  })

  const initial = await updater.handle({ action: 'desktopUpdate', command: 'status' })
  assert.equal(initial.phase, 'idle')
  assert.equal(initial.checked, false)
  assert.equal(initial.development, false)

  const afterCheck = await updater.handle({ action: 'desktopUpdate', command: 'check' })
  assert.equal(afterCheck.phase, 'available')
  assert.equal(afterCheck.target, '0.1.1')
  assert.equal(afterCheck.mode, 'install')
  assert.equal(afterCheck.canDownload, true)
  assert.equal(afterCheck.checked, true)
  assert.deepEqual(calls, ['https://api.github.com/repos/Ariember/Kettu/releases/latest'])

  // Download requires matching revision and confirmed === true.
  await assert.rejects(
    updater.handle({ action: 'desktopUpdate', command: 'download', revision: afterCheck.revision }),
    { code: 'operation_restricted' },
  )
  await assert.rejects(
    updater.handle({
      action: 'desktopUpdate',
      command: 'download',
      revision: afterCheck.revision - 1,
      confirmed: true,
    }),
    { code: 'conflict' },
  )

  await updater.handle({
    action: 'desktopUpdate',
    command: 'download',
    revision: afterCheck.revision,
    confirmed: true,
  })
  const ready = await waitForPhase(updater, 'ready')
  assert.equal(ready.target, '0.1.1')
  assert.equal(ready.canInstall, true)
  assert.equal(ready.canReveal, true)
  assert(changedEvents > 0)

  await updater.handle({
    action: 'desktopUpdate',
    command: 'reveal',
    revision: ready.revision,
  })
  assert.equal(revealed.length, 1)
  assert(revealed[0].endsWith('Kettu-0.1.1-x64-setup.exe'))

  // Tampering with the downloaded file before install must fail TOCTOU re-hash check!
  const downloadedPath = revealed[0]
  await writeFile(downloadedPath, 'tampered-after-download')
  await assert.rejects(
    updater.handle({
      action: 'desktopUpdate',
      command: 'install',
      revision: ready.revision,
      confirmed: true,
    }),
    { code: 'request_failed' },
  )
  assert.equal(launched.length, 0)
  assert.equal(updater.snapshot().phase, 'error')
  assert.equal(updater.snapshot().errorCode, 'checksum')

  // Re-download cleanly and verify install launches installer and requests quit on Windows.
  const errSnap = updater.snapshot()
  await updater.handle({
    action: 'desktopUpdate',
    command: 'download',
    revision: errSnap.revision,
    confirmed: true,
  })
  const readyAgain = await waitForPhase(updater, 'ready')
  const installReply = await updater.handle({
    action: 'desktopUpdate',
    command: 'install',
    revision: readyAgain.revision,
    confirmed: true,
  })
  assert.equal(installReply.shouldQuit, true)
  assert.equal(launched.length, 1)
  assert.equal(launched[0].plat, 'win32')

  // 2. Beta channel picks highest non-draft prerelease (skips draft v0.2.0).
  channel = 'beta'
  const betaSnap = await updater.handle({ action: 'desktopUpdate', command: 'check' })
  assert.equal(betaSnap.channel, 'beta')
  assert.equal(betaSnap.target, '0.1.2-beta.1')
  assert.equal(betaSnap.phase, 'available')
  assert.equal(betaSnap.mode, 'install')
  updater.close()

  // 3. Disallowed redirect host is rejected during download.
  const badRedirectProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-bad-'))
  try {
    const badUpdater = new DesktopUpdates({
      profile: badRedirectProfile,
      settings: {
        snapshot: () => ({
          updates: { channel: 'stable', automatic: 'notify', source: 'auto' },
          proxy: { mode: 'environment' },
        }),
      },
      version: '0.1.0',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      onChanged: () => {},
      fetch: async (url) => {
        if (url.endsWith('/releases/latest')) {
          return Response.json({
            tag_name: 'v0.1.1',
            draft: false,
            prerelease: false,
            assets: [{ name: 'Kettu-0.1.1-x64-setup.exe' }, { name: 'sha256sums.txt' }],
          })
        }
        if (url.endsWith('/sha256sums.txt')) return new Response(checksumsText, { status: 200 })
        return new Response(null, {
          status: 302,
          headers: { location: 'https://evil.example/Kettu-0.1.1-x64-setup.exe' },
        })
      },
    })
    const checked = await badUpdater.handle({ action: 'desktopUpdate', command: 'check' })
    await badUpdater.handle({
      action: 'desktopUpdate',
      command: 'download',
      revision: checked.revision,
      confirmed: true,
    })
    const failed = await waitForPhase(badUpdater, 'error')
    assert.equal(failed.errorCode, 'network')
    badUpdater.close()
  } finally {
    await rm(badRedirectProfile, { recursive: true, force: true })
  }

  // 4. Dev build (0.0.0) can check Ariember/Kettu in link mode, never allows install.
  const devUpdater = new DesktopUpdates({
    profile,
    settings: {
      snapshot: () => ({
        updates: { channel: 'stable', automatic: 'download', source: 'auto' },
        proxy: { mode: 'environment' },
      }),
    },
    version: '0.0.0',
    platform: 'win32',
    arch: 'x64',
    packaged: false,
    onChanged: () => {},
    fetch: mockFetch,
  })
  const devChecked = await devUpdater.handle({ action: 'desktopUpdate', command: 'check' })
  assert.equal(devChecked.development, true)
  assert.equal(devChecked.phase, 'available')
  assert.equal(devChecked.target, '0.1.1')
  assert.equal(devChecked.mode, 'link')
  assert.equal(devChecked.canDownload, false)
  assert.equal(devChecked.canInstall, false)
  devUpdater.close()

  console.log(
    'Desktop update check, SHA-256 verification, redirect guard, and launch checks passed.',
  )
} finally {
  await rm(profile, { recursive: true, force: true })
}
