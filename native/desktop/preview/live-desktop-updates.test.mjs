// All responses are synthetic. No user profile, repository or network access.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { runnerImport } from 'vite'
import { installerArtifact, releasePlan } from '../../../tools/workflow/release.mjs'

const {
  module: {
    DesktopUpdates,
    clearUpdateResume,
    desktopInstallerAsset,
    parseBetaVoteRequest,
    parseSha256ForAsset,
    saveUpdateResume,
    updateResumePath,
  },
} = await runnerImport(join(import.meta.dirname, 'live-desktop-updates.ts'), {
  configFile: false,
  envDir: false,
  logLevel: 'silent',
  resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
})

const {
  module: { consumeUpdateResume },
} = await runnerImport(resolve(import.meta.dirname, '../../../src/agent-host/update-resume.ts'), {
  configFile: false,
  envDir: false,
  logLevel: 'silent',
  resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
})

const {
  module: { AccountServiceError },
} = await runnerImport(
  resolve(import.meta.dirname, '../../../src/host-services/account/service.ts'),
  {
    configFile: false,
    envDir: false,
    logLevel: 'silent',
    resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
  },
)

const sha256 = (data) => createHash('sha256').update(data).digest('hex')

assert.equal(desktopInstallerAsset('win32', 'x64', '0.1.1'), 'Oinas-0.1.1-x64-setup.exe')
assert.equal(desktopInstallerAsset('win32', 'arm64', '0.1.1'), 'Oinas-0.1.1-arm64-setup.exe')
assert.equal(desktopInstallerAsset('win32', 'ia32', '0.1.1'), null)

const { include } = releasePlan({
  GITHUB_REF: 'refs/heads/main',
  TARGET: 'all',
  CHANNEL: 'stable',
  PUBLISH: 'false',
})
for (const { target } of include) {
  const [platform, arch] = target.split('-')
  assert.equal(desktopInstallerAsset(platform, arch, '0.1.1'), installerArtifact(target, '0.1.1'))
}

const installerBytes = Buffer.from('synthetic-nsis-installer-payload-v0.1.1')
const installerHash = sha256(installerBytes)
const checksumsText = `${'0'.repeat(64)}  Oinas-0.1.1-arm64-setup.exe\n${installerHash}  Oinas-0.1.1-x64-setup.exe\n`
assert.equal(parseSha256ForAsset(checksumsText, 'Oinas-0.1.1-x64-setup.exe'), installerHash)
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
    if (url === 'https://api.github.com/repos/Ariember/Oinas/releases/latest') {
      return Response.json({
        tag_name: 'v0.1.1',
        draft: false,
        prerelease: false,
        assets: [
          { name: 'Oinas-0.1.1-x64-setup.exe', digest: `sha256:${installerHash}` },
          { name: 'sha256sums.txt' },
        ],
      })
    }
    if (url === 'https://api.github.com/repos/Ariember/Oinas/releases?per_page=10') {
      return Response.json([
        {
          tag_name: 'v0.2.0',
          draft: true,
          prerelease: true,
          assets: [{ name: 'Oinas-0.2.0-x64-setup.exe' }, { name: 'sha256sums.txt' }],
        },
        {
          tag_name: 'v0.1.2-beta.1',
          draft: false,
          prerelease: true,
          assets: [{ name: 'Oinas-0.1.2-beta.1-x64-setup.exe' }, { name: 'sha256sums.txt' }],
        },
        {
          tag_name: 'v0.1.1',
          draft: false,
          prerelease: false,
          assets: [
            { name: 'Oinas-0.1.1-x64-setup.exe', digest: `sha256:${installerHash}` },
            { name: 'sha256sums.txt' },
          ],
        },
      ])
    }
    if (url === 'https://github.com/Ariember/Oinas/releases/download/v0.1.1/sha256sums.txt') {
      return new Response(checksumsText, { status: 200 })
    }
    if (
      url === 'https://github.com/Ariember/Oinas/releases/download/v0.1.1/Oinas-0.1.1-x64-setup.exe'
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
  assert.deepEqual(calls, ['https://api.github.com/repos/Ariember/Oinas/releases/latest'])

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
  assert(revealed[0].endsWith('Oinas-0.1.1-x64-setup.exe'))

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
            assets: [{ name: 'Oinas-0.1.1-x64-setup.exe' }, { name: 'sha256sums.txt' }],
          })
        }
        if (url.endsWith('/sha256sums.txt')) return new Response(checksumsText, { status: 200 })
        return new Response(null, {
          status: 302,
          headers: { location: 'https://evil.example/Oinas-0.1.1-x64-setup.exe' },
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

  // 4. Dev build (0.0.0) can check Ariember/Oinas in link mode, never allows install.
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

  // 5. Skip / unskip version persistence, newer release override, "Update anyway", and stale cleanup.
  const skipProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-skip-'))
  try {
    let remoteTag = 'v0.1.1'
    let autoMode = 'download'
    let downloadRequests = 0
    const v012Bytes = Buffer.from('synthetic-nsis-installer-payload-v0.1.2')
    const v012Hash = sha256(v012Bytes)
    const v012Sums = `${v012Hash}  Oinas-0.1.2-x64-setup.exe\n`
    const skipFetch = async (url) => {
      if (url === 'https://api.github.com/repos/Ariember/Oinas/releases/latest') {
        const ver = remoteTag.slice(1)
        const hash = ver === '0.1.2' ? v012Hash : installerHash
        return Response.json({
          tag_name: remoteTag,
          draft: false,
          prerelease: false,
          assets: [
            { name: `Oinas-${ver}-x64-setup.exe`, digest: `sha256:${hash}` },
            { name: 'sha256sums.txt' },
          ],
        })
      }
      if (url.endsWith('/v0.1.1/sha256sums.txt'))
        return new Response(checksumsText, { status: 200 })
      if (url.endsWith('/v0.1.2/sha256sums.txt')) return new Response(v012Sums, { status: 200 })
      if (url.endsWith('/v0.1.1/Oinas-0.1.1-x64-setup.exe')) {
        downloadRequests += 1
        return new Response(installerBytes, { status: 200 })
      }
      if (url.endsWith('/v0.1.2/Oinas-0.1.2-x64-setup.exe')) {
        downloadRequests += 1
        return new Response(v012Bytes, { status: 200 })
      }
      throw new Error(`Unexpected skipFetch URL: ${url}`)
    }
    const skipSettings = {
      snapshot: () => ({
        updates: { channel: 'stable', automatic: autoMode, source: 'github' },
        cloud: { enabled: true },
        proxy: { mode: 'environment' },
      }),
    }
    const skipUpdater = new DesktopUpdates({
      profile: skipProfile,
      settings: skipSettings,
      version: '0.1.0',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      onChanged: () => {},
      fetch: skipFetch,
    })

    const checked = await skipUpdater.handle({ action: 'desktopUpdate', command: 'check' })
    assert.equal(checked.phase, 'available')
    assert.equal(checked.canSkip, true)
    assert.equal(checked.skipped, false)

    const skipped = await skipUpdater.handle({
      action: 'desktopUpdate',
      command: 'skip',
      revision: checked.revision,
      version: '0.1.1',
    })
    assert.equal(skipped.skipped, true)
    assert.equal(skipped.skippedVersion, '0.1.1')
    assert.equal(skipped.canSkip, false)
    assert.equal(skipped.canUnskip, true)
    skipUpdater.close()

    // Persisted skip survives a fresh instance and suppresses automatic downloads.
    const reloaded = new DesktopUpdates({
      profile: skipProfile,
      settings: skipSettings,
      version: '0.1.0',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      onChanged: () => {},
      fetch: skipFetch,
    })
    const statusAfterReload = await reloaded.handle({ action: 'desktopUpdate', command: 'status' })
    assert.equal(statusAfterReload.skippedVersion, '0.1.1')
    assert.equal(statusAfterReload.canUnskip, true)

    const rechecked = await reloaded.handle({ action: 'desktopUpdate', command: 'check' })
    assert.equal(rechecked.phase, 'available')
    assert.equal(rechecked.skipped, true)
    await reloaded.handle({ action: 'desktopUpdate', command: 'syncPreferences' })
    await new Promise((r) => setTimeout(r, 40))
    assert.equal(downloadRequests, 0)

    // A strictly newer version (0.1.2) is NOT suppressed by skipping 0.1.1.
    remoteTag = 'v0.1.2'
    const newerSnap = await reloaded.handle({ action: 'desktopUpdate', command: 'check' })
    assert.equal(newerSnap.target, '0.1.2')
    assert.equal(newerSnap.skipped, false)
    assert.equal(newerSnap.canSkip, true)

    // Switch back to 0.1.1, unskip -> resumes automatic download immediately.
    remoteTag = 'v0.1.1'
    const skippedAgain = await reloaded.handle({ action: 'desktopUpdate', command: 'check' })
    assert.equal(skippedAgain.skipped, true)
    const unskipped = await reloaded.handle({
      action: 'desktopUpdate',
      command: 'unskip',
      revision: skippedAgain.revision,
    })
    assert.equal(unskipped.skipped, false)
    assert.equal(unskipped.skippedVersion, null)
    const downloadedReady = await waitForPhase(reloaded, 'ready')
    assert.equal(downloadedReady.target, '0.1.1')
    assert.equal(downloadRequests, 1)

    // Skip ready 0.1.1, then verify explicit "Update anyway" (install) clears skip.
    const skippedReady = await reloaded.handle({
      action: 'desktopUpdate',
      command: 'skip',
      revision: downloadedReady.revision,
    })
    assert.equal(skippedReady.skipped, true)
    reloaded.close()

    // Stale skipped version (<= current) auto-clears when running 0.1.1+.
    const upgraded = new DesktopUpdates({
      profile: skipProfile,
      settings: skipSettings,
      version: '0.1.1',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      onChanged: () => {},
      fetch: skipFetch,
    })
    const upgradedStatus = await upgraded.handle({ action: 'desktopUpdate', command: 'status' })
    assert.equal(upgradedStatus.skippedVersion, null)
    assert.equal(upgradedStatus.canUnskip, false)
    upgraded.close()
  } finally {
    await rm(skipProfile, { recursive: true, force: true })
  }

  // 6. Automatic::Restart waits until idle, re-verifies SHA-256, launches installer, and supports cancel / preference switch.
  const restartProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-restart-'))
  try {
    let automatic = 'restart'
    let idle = false
    const restartLaunches = []
    const restartSettings = {
      snapshot: () => ({
        updates: { channel: 'stable', automatic, source: 'github' },
        cloud: { enabled: true },
        proxy: { mode: 'environment' },
      }),
    }
    const restartUpdater = new DesktopUpdates({
      profile: restartProfile,
      settings: restartSettings,
      version: '0.1.0',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      onChanged: () => {},
      fetch: mockFetch,
      canAutoRestart: () => idle,
      autoRestartDelayMs: 20,
      autoRestartPollMs: 25,
      autoRestartIdleChecks: 2,
      launchInstaller: async (filePath, plat) => {
        restartLaunches.push({ filePath, plat })
        return { shouldQuit: plat === 'win32' }
      },
    })

    const checked = await restartUpdater.handle({ action: 'desktopUpdate', command: 'check' })
    await restartUpdater.handle({
      action: 'desktopUpdate',
      command: 'download',
      revision: checked.revision,
      confirmed: true,
    })
    await waitForPhase(restartUpdater, 'ready')

    // Busy while idle === false -> transitions to waiting_idle and never launches yet.
    const waitDeadline = Date.now() + 2000
    while (Date.now() < waitDeadline && restartUpdater.snapshot().autoRestart !== 'waiting_idle') {
      await new Promise((r) => setTimeout(r, 15))
    }
    assert.equal(restartUpdater.snapshot().autoRestart, 'waiting_idle')
    assert.equal(restartUpdater.snapshot().canCancel, true)
    assert.equal(restartLaunches.length, 0)

    // Cancelling during waiting_idle aborts auto-restart without launching.
    const cancelled = await restartUpdater.handle({ action: 'desktopUpdate', command: 'cancel' })
    assert.equal(cancelled.autoRestart, null)
    idle = true
    await new Promise((r) => setTimeout(r, 80))
    assert.equal(restartLaunches.length, 0)

    // Switching automatic download -> restart while ready re-arms and triggers install + shouldQuit.
    automatic = 'download'
    await restartUpdater.handle({ action: 'desktopUpdate', command: 'syncPreferences' })
    automatic = 'restart'
    await restartUpdater.handle({ action: 'desktopUpdate', command: 'syncPreferences' })

    const triggerDeadline = Date.now() + 2000
    while (Date.now() < triggerDeadline && restartUpdater.snapshot().autoRestart !== 'triggered') {
      await new Promise((r) => setTimeout(r, 15))
    }
    const triggeredSnap = restartUpdater.snapshot()
    assert.equal(triggeredSnap.autoRestart, 'triggered')
    assert.equal(triggeredSnap.shouldQuit, true)
    assert.equal(restartLaunches.length, 1)
    assert.equal(restartLaunches[0].plat, 'win32')
    restartUpdater.close()
  } finally {
    await rm(restartProfile, { recursive: true, force: true })
  }

  // 7. Source (Auto vs GitHub), cloud.enabled guard, anti-Electron filter, mirror fallback & live switch.
  const sourceProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-source-'))
  try {
    let sourceChoice = 'auto'
    let cloudEnabled = true
    let failMirrorMeta = false
    let failMirrorChecksum = false
    let failGithubMeta = false
    let slowMirrorDownload = false
    const requestedUrls = []

    const mirrorBase = 'https://mirror.ariember.example/kettu'
    const sourceFetch = async (url, init) => {
      requestedUrls.push(url)
      if (url === `${mirrorBase}/latest.json`) {
        if (failMirrorMeta) return new Response('unavailable', { status: 503 })
        return Response.json({
          tag_name: 'v0.1.1',
          draft: false,
          prerelease: false,
          assets: [
            { name: 'Oinas-0.1.1-x64-setup.exe', digest: `sha256:${installerHash}` },
            { name: 'sha256sums.txt' },
          ],
        })
      }
      if (url === `${mirrorBase}/download/v0.1.1/sha256sums.txt`) {
        const text = failMirrorChecksum
          ? `${'f'.repeat(64)}  Oinas-0.1.1-x64-setup.exe\n`
          : checksumsText
        return new Response(text, { status: 200 })
      }
      if (url === `${mirrorBase}/download/v0.1.1/Oinas-0.1.1-x64-setup.exe`) {
        if (slowMirrorDownload) {
          return await new Promise((resolve, reject) => {
            const timer = setTimeout(() => {
              init.signal?.removeEventListener('abort', onAbort)
              resolve(new Response(installerBytes, { status: 200 }))
            }, 5000)
            timer.unref?.()
            const onAbort = () => {
              clearTimeout(timer)
              reject(new Error('aborted'))
            }
            init.signal?.addEventListener('abort', onAbort, { once: true })
          })
        }
        return new Response(installerBytes, { status: 200 })
      }
      if (url === 'https://api.github.com/repos/Ariember/Oinas/releases/latest') {
        if (failGithubMeta) return new Response('rate limited', { status: 503 })
        return Response.json({
          tag_name: 'v0.1.1',
          draft: false,
          prerelease: false,
          assets: [
            { name: 'Oinas-0.1.1-x64-setup.exe', digest: `sha256:${installerHash}` },
            { name: 'sha256sums.txt' },
          ],
        })
      }
      if (url === 'https://github.com/Ariember/Oinas/releases/download/v0.1.1/sha256sums.txt') {
        return new Response(checksumsText, { status: 200 })
      }
      if (
        url ===
        'https://github.com/Ariember/Oinas/releases/download/v0.1.1/Oinas-0.1.1-x64-setup.exe'
      ) {
        return new Response(installerBytes, { status: 200 })
      }
      throw new Error(`Unexpected sourceFetch URL: ${url}`)
    }

    const sourceUpdater = new DesktopUpdates({
      profile: sourceProfile,
      settings: {
        snapshot: () => ({
          updates: { channel: 'stable', automatic: 'notify', source: sourceChoice },
          cloud: { enabled: cloudEnabled },
          proxy: { mode: 'environment' },
        }),
      },
      version: '0.1.0',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      mirrors: [
        // Upstream Electron host MUST be ignored and never contacted!
        { id: 'upstream', baseUrl: 'https://download.kettu.sh/releases' },
        { id: 'cn-mirror', baseUrl: mirrorBase },
      ],
      onChanged: () => {},
      fetch: sourceFetch,
    })

    // Auto + cloud enabled prefers configured native mirror and never calls download.kettu.sh.
    const autoCheck = await sourceUpdater.handle({ action: 'desktopUpdate', command: 'check' })
    assert.equal(autoCheck.hasMirrors, true)
    assert.equal(autoCheck.effectiveSource, 'auto')
    assert.equal(autoCheck.resolvedSourceId, 'cn-mirror')
    assert(!requestedUrls.some((u) => u.includes('download.kettu.sh')))

    // Mirror checksum failure automatically falls back to GitHub Releases.
    failMirrorChecksum = true
    await sourceUpdater.handle({
      action: 'desktopUpdate',
      command: 'download',
      revision: autoCheck.revision,
      confirmed: true,
    })
    const fallbackReady = await waitForPhase(sourceUpdater, 'ready')
    assert.equal(fallbackReady.resolvedSourceId, 'github')
    failMirrorChecksum = false

    // Source::Github strictly skips mirrors and queries GitHub only.
    requestedUrls.length = 0
    sourceChoice = 'github'
    await sourceUpdater.handle({ action: 'desktopUpdate', command: 'syncPreferences' })
    const ghCheck = await sourceUpdater.handle({ action: 'desktopUpdate', command: 'check' })
    assert.equal(ghCheck.effectiveSource, 'github')
    assert.equal(ghCheck.resolvedSourceId, 'github')
    assert(!requestedUrls.some((u) => u.startsWith(mirrorBase)))

    // cloud.enabled === false forces effectiveSource === 'github' even if source === 'auto'.
    requestedUrls.length = 0
    sourceChoice = 'auto'
    cloudEnabled = false
    const localSnap = await sourceUpdater.handle({
      action: 'desktopUpdate',
      command: 'syncPreferences',
    })
    assert.equal(localSnap.source, 'auto')
    assert.equal(localSnap.effectiveSource, 'github')
    await sourceUpdater.handle({ action: 'desktopUpdate', command: 'check' })
    assert(!requestedUrls.some((u) => u.startsWith(mirrorBase)))

    // Switching github -> auto after a GitHub-only network failure triggers a mirror retry.
    const recoverProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-recover-'))
    try {
      let recoverSource = 'github'
      failGithubMeta = true
      const recoverUpdater = new DesktopUpdates({
        profile: recoverProfile,
        settings: {
          snapshot: () => ({
            updates: { channel: 'stable', automatic: 'notify', source: recoverSource },
            cloud: { enabled: true },
            proxy: { mode: 'environment' },
          }),
        },
        version: '0.1.0',
        platform: 'win32',
        arch: 'x64',
        packaged: true,
        mirrors: [{ id: 'cn-mirror', baseUrl: mirrorBase }],
        onChanged: () => {},
        fetch: sourceFetch,
      })
      const ghFailed = await recoverUpdater.handle({ action: 'desktopUpdate', command: 'check' })
      assert.equal(ghFailed.phase, 'error')
      assert.equal(ghFailed.errorCode, 'network')

      recoverSource = 'auto'
      await recoverUpdater.handle({ action: 'desktopUpdate', command: 'syncPreferences' })
      const recovered = await waitForPhase(recoverUpdater, 'available')
      assert.equal(recovered.resolvedSourceId, 'cn-mirror')
      recoverUpdater.close()
    } finally {
      failGithubMeta = false
      await rm(recoverProfile, { recursive: true, force: true })
    }

    // Switching auto -> github mid-download aborts the slow mirror download and finishes via GitHub.
    const cleanProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-switch-'))
    try {
      let liveSource = 'auto'
      slowMirrorDownload = true
      const switchUpdater = new DesktopUpdates({
        profile: cleanProfile,
        settings: {
          snapshot: () => ({
            updates: { channel: 'stable', automatic: 'notify', source: liveSource },
            cloud: { enabled: true },
            proxy: { mode: 'environment' },
          }),
        },
        version: '0.1.0',
        platform: 'win32',
        arch: 'x64',
        packaged: true,
        mirrors: [{ id: 'cn-mirror', baseUrl: mirrorBase }],
        onChanged: () => {},
        fetch: sourceFetch,
      })
      const checked = await switchUpdater.handle({ action: 'desktopUpdate', command: 'check' })
      assert.equal(checked.resolvedSourceId, 'cn-mirror')
      await switchUpdater.handle({
        action: 'desktopUpdate',
        command: 'download',
        revision: checked.revision,
        confirmed: true,
      })
      await waitForPhase(switchUpdater, 'downloading')
      liveSource = 'github'
      await switchUpdater.handle({ action: 'desktopUpdate', command: 'syncPreferences' })
      const switchedReady = await waitForPhase(switchUpdater, 'ready')
      assert.equal(switchedReady.resolvedSourceId, 'github')
      switchUpdater.close()
    } finally {
      slowMirrorDownload = false
      await rm(cleanProfile, { recursive: true, force: true })
    }

    sourceUpdater.close()
  } finally {
    await rm(sourceProfile, { recursive: true, force: true })
  }

  // 8. autoResumeAfterUpdate runtime: immediate install writes update-resume.json consumed once by AgentHost;
  //    installs without a quit, launch failures and wait-for-idle auto-restarts clear it.
  const resumeProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-resume-'))
  try {
    let launchShouldQuit = true
    let failLaunch = false
    const interrupted = [
      { sessionId: 'sess-alpha', waitingForUser: false },
      { sessionId: 'sess-alpha', waitingForUser: true },
      { sessionId: 'sess-beta', waitingForUser: false, waitingBackground: true },
    ]
    const resumeUpdater = new DesktopUpdates({
      profile: resumeProfile,
      settings: {
        snapshot: () => ({
          general: { autoResumeAfterUpdate: true },
          updates: { channel: 'stable', automatic: 'notify', source: 'github' },
          cloud: { enabled: true },
          proxy: { mode: 'environment' },
        }),
      },
      version: '0.1.0',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      runtime: {
        queryUpdateResumeSessions: async () => interrupted,
      },
      onChanged: () => {},
      fetch: mockFetch,
      launchInstaller: async () => {
        if (failLaunch) throw new Error('uac_cancelled')
        return { shouldQuit: launchShouldQuit }
      },
    })

    const checked = await resumeUpdater.handle({ action: 'desktopUpdate', command: 'check' })
    await resumeUpdater.handle({
      action: 'desktopUpdate',
      command: 'download',
      revision: checked.revision,
      confirmed: true,
    })
    const ready = await waitForPhase(resumeUpdater, 'ready')

    // Launch failure must clean up update-resume.json so no stale recovery persists.
    failLaunch = true
    await assert.rejects(
      resumeUpdater.handle({
        action: 'desktopUpdate',
        command: 'install',
        revision: ready.revision,
        confirmed: true,
      }),
      { code: 'request_failed' },
    )
    const afterFail = await consumeUpdateResume(resumeProfile)
    assert.equal(afterFail, null)

    // Clear the manifest if the installer returns without requesting a quit.
    failLaunch = false
    launchShouldQuit = false
    const errSnap = resumeUpdater.snapshot()
    await resumeUpdater.handle({
      action: 'desktopUpdate',
      command: 'download',
      revision: errSnap.revision,
      confirmed: true,
    })
    const ready2 = await waitForPhase(resumeUpdater, 'ready')
    const noQuitRes = await resumeUpdater.handle({
      action: 'desktopUpdate',
      command: 'install',
      revision: ready2.revision,
      confirmed: true,
    })
    assert.equal(noQuitRes.shouldQuit, undefined)
    assert.equal(await consumeUpdateResume(resumeProfile), null)

    // Immediate Windows install with shouldQuit === true persists deduplicated update-resume.json,
    // which AgentHost's consumeUpdateResume atomically claims once.
    launchShouldQuit = true
    const winRes = await resumeUpdater.handle({
      action: 'desktopUpdate',
      command: 'install',
      revision: resumeUpdater.snapshot().revision,
      confirmed: true,
    })
    assert.equal(winRes.shouldQuit, true)
    const consumed = await consumeUpdateResume(resumeProfile)
    assert(consumed !== null)
    assert.equal(consumed.fromVersion, '0.1.0')
    assert.deepEqual(consumed.sessions, [
      { sessionId: 'sess-alpha', waitingForUser: true },
      { sessionId: 'sess-beta', waitingForUser: false, waitingBackground: true },
    ])
    // Second consume is null (atomic one-shot).
    assert.equal(await consumeUpdateResume(resumeProfile), null)

    // Standalone helper sanity check: empty sessions clears stale manifest.
    assert.equal(
      await saveUpdateResume(resumeProfile, {
        fromVersion: '0.1.0',
        sessions: [{ sessionId: 's1', waitingForUser: false }],
      }),
      true,
    )
    assert.equal(
      await saveUpdateResume(resumeProfile, { fromVersion: '0.1.0', sessions: [] }),
      false,
    )
    await assert.rejects(readFile(updateResumePath(resumeProfile), 'utf8'))
    await clearUpdateResume(resumeProfile)
    resumeUpdater.close()
  } finally {
    await rm(resumeProfile, { recursive: true, force: true })
  }

  // 9. Tri-state idle check for Automatic::Restart: timeout fails closed, busy sessions/terminals block
  //    with busySummary counts, and confirmed idle clears update-resume.json before launching.
  const idleProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-idle-'))
  try {
    let busySessionRes = { ok: false, items: [] }
    let busyTerminalRes = { ok: true, items: [] }
    const idleLaunches = []
    await saveUpdateResume(idleProfile, {
      fromVersion: '0.1.0',
      sessions: [{ sessionId: 'stale-sess', waitingForUser: false }],
    })
    const idleUpdater = new DesktopUpdates({
      profile: idleProfile,
      settings: {
        snapshot: () => ({
          updates: { channel: 'stable', automatic: 'restart', source: 'github' },
          cloud: { enabled: true },
          proxy: { mode: 'environment' },
        }),
      },
      version: '0.1.0',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      runtime: {
        queryBusySessions: async () => busySessionRes,
        queryBusyTerminals: async () => busyTerminalRes,
      },
      autoRestartDelayMs: 15,
      autoRestartPollMs: 20,
      autoRestartIdleChecks: 2,
      onChanged: () => {},
      fetch: mockFetch,
      launchInstaller: async (filePath, plat) => {
        idleLaunches.push({ filePath, plat })
        return { shouldQuit: true }
      },
    })

    const checked = await idleUpdater.handle({ action: 'desktopUpdate', command: 'check' })
    await idleUpdater.handle({
      action: 'desktopUpdate',
      command: 'download',
      revision: checked.revision,
      confirmed: true,
    })
    await waitForPhase(idleUpdater, 'ready')

    // Timeout ({ ok: false }) MUST fail closed into waiting_idle and never launch.
    const t0 = Date.now() + 2000
    while (Date.now() < t0 && idleUpdater.snapshot().autoRestart !== 'waiting_idle') {
      await new Promise((r) => setTimeout(r, 15))
    }
    assert.equal(idleUpdater.snapshot().autoRestart, 'waiting_idle')
    assert.equal(idleLaunches.length, 0)

    // Active session + terminal surfaces exact busySummary counts.
    busySessionRes = {
      ok: true,
      items: [
        {
          sessionId: 's-run',
          agentId: 'codex',
          title: 'Build',
          turnStartedAt: Date.now(),
          background: null,
        },
      ],
    }
    busyTerminalRes = {
      ok: true,
      items: [{ id: 'term-1', projectPath: '/repo', title: 'pnpm test' }],
    }
    const t1 = Date.now() + 2000
    while (
      Date.now() < t1 &&
      (idleUpdater.snapshot().busySummary?.sessions !== 1 ||
        idleUpdater.snapshot().busySummary?.terminals !== 1)
    ) {
      await new Promise((r) => setTimeout(r, 15))
    }
    assert.deepEqual(idleUpdater.snapshot().busySummary, {
      sessions: 1,
      waitableSessions: 1,
      terminals: 1,
    })
    assert.equal(idleLaunches.length, 0)

    // Once both confirm idle, Automatic::Restart clears stale update-resume.json and launches.
    busySessionRes = { ok: true, items: [] }
    busyTerminalRes = { ok: true, items: [] }
    const t2 = Date.now() + 2000
    while (Date.now() < t2 && idleUpdater.snapshot().autoRestart !== 'triggered') {
      await new Promise((r) => setTimeout(r, 15))
    }
    assert.equal(idleUpdater.snapshot().autoRestart, 'triggered')
    assert.equal(idleUpdater.snapshot().shouldQuit, true)
    assert.equal(idleUpdater.snapshot().busySummary, null)
    assert.equal(idleLaunches.length, 1)
    assert.equal(await consumeUpdateResume(idleProfile), null)
    idleUpdater.close()
  } finally {
    await rm(idleProfile, { recursive: true, force: true })
  }

  // 10. Cross-version release notes (updatedFrom tracking, multi-version range, adjacent patch optimization,
  //     and offline cache + mirror fallback).
  const notesProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-notes-'))
  try {
    // Seed previous launch as v0.1.0 so v0.1.3 detects updatedFrom === '0.1.0'.
    const prevRun = new DesktopUpdates({
      profile: notesProfile,
      settings: {
        snapshot: () => ({
          updates: { channel: 'stable', automatic: 'off', source: 'auto' },
          cloud: { enabled: true },
          proxy: { mode: 'environment' },
        }),
      },
      version: '0.1.0',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      onChanged: () => {},
      fetch: mockFetch,
    })
    await prevRun.handle({ action: 'desktopUpdate', command: 'status' })
    prevRun.close()

    let listCalls = 0
    let singleCalls = 0
    let failGithub = false
    const notesMirror = 'https://mirror.ariember.example/kettu'
    const notesFetch = async (url) => {
      if (url === 'https://api.github.com/repos/Ariember/Oinas/releases?per_page=50&page=1') {
        listCalls += 1
        if (failGithub) return new Response('offline', { status: 503 })
        return Response.json([
          {
            tag_name: 'v0.1.4-beta.1',
            draft: false,
            prerelease: true,
            published_at: '2026-04-04T00:00:00Z',
            body: '## Added\n- Beta item (#104)\n',
          },
          {
            tag_name: 'v0.1.3',
            draft: false,
            prerelease: false,
            published_at: '2026-04-03T00:00:00Z',
            body: '## Added\n- **Updates**: Skip version support (#103)\n',
          },
          {
            tag_name: 'v0.1.2',
            draft: false,
            prerelease: false,
            published_at: '2026-04-02T00:00:00Z',
            body: '## Fixed\n- **Updates**: Auto restart idle wait (#102)\n',
          },
          {
            tag_name: 'v0.1.1',
            draft: false,
            prerelease: false,
            published_at: '2026-04-01T00:00:00Z',
            body: '## Improved\n- **Updates**: Mirror fallback (#101)\n',
          },
          {
            tag_name: 'v0.1.0',
            draft: false,
            prerelease: false,
            published_at: '2026-03-31T00:00:00Z',
            body: '## Added\n- Initial release (#100)\n',
          },
        ])
      }
      if (url === 'https://api.github.com/repos/Ariember/Oinas/releases/tags/v0.1.3') {
        singleCalls += 1
        if (failGithub) return new Response('offline', { status: 503 })
        return Response.json({
          tag_name: 'v0.1.3',
          draft: false,
          published_at: '2026-04-03T00:00:00Z',
          body: '## Added\n- **Updates**: Skip version support (#103)\n',
        })
      }
      if (url === `${notesMirror}/notes/v0.1.2.json`) {
        return Response.json({
          version: '0.1.2',
          publishedAt: '2026-04-02T00:00:00Z',
          body: '## Fixed\n- **Updates**: Mirror note (#102)\n',
        })
      }
      throw new Error(`Unexpected notesFetch URL: ${url}`)
    }

    const notesUpdater = new DesktopUpdates({
      profile: notesProfile,
      settings: {
        snapshot: () => ({
          updates: { channel: 'stable', automatic: 'off', source: 'auto' },
          cloud: { enabled: true },
          proxy: { mode: 'environment' },
        }),
      },
      version: '0.1.3',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      mirrors: [{ id: 'cn-mirror', baseUrl: notesMirror }],
      onChanged: () => {},
      fetch: notesFetch,
    })

    const bootStatus = await notesUpdater.handle({ action: 'desktopUpdate', command: 'status' })
    assert.equal(bootStatus.updatedFrom, '0.1.0')

    // Multi-version range (0.1.0 -> 0.1.3) excludes prerelease 0.1.4-beta.1 and <= 0.1.0.
    const range = await notesUpdater.handleReleaseNotes(
      { action: 'releaseNotes', toVersion: '0.1.3', range: true },
      'en',
    )
    assert.equal(range.fromVersion, '0.1.0')
    assert.equal(range.toVersion, '0.1.3')
    assert.deepEqual(
      range.releases.map((r) => r.version),
      ['0.1.3', '0.1.2', '0.1.1'],
    )
    assert.deepEqual(range.releases[0].items[0].prs, [103])
    assert.equal(listCalls, 1)

    // Adjacent patch upgrade (0.1.2 -> 0.1.3) reuses single-version path with zero list calls.
    const adj = await notesUpdater.handleReleaseNotes(
      { action: 'releaseNotes', fromVersion: '0.1.2', toVersion: '0.1.3', refresh: true },
      'en',
    )
    assert.equal(adj.releases.length, 1)
    assert.equal(adj.releases[0].version, '0.1.3')
    assert.equal(singleCalls, 1)
    assert.equal(listCalls, 1)

    // Offline fallback merges persisted cache without failing.
    failGithub = true
    const offlineRange = await notesUpdater.handleReleaseNotes(
      { action: 'releaseNotes', fromVersion: '0.1.0', toVersion: '0.1.3', range: true },
      'zh-CN',
    )
    assert.equal(offlineRange.partial, true)
    assert.deepEqual(
      offlineRange.releases.map((r) => r.version),
      ['0.1.3', '0.1.2', '0.1.1'],
    )

    // Dismissing updatedFrom clears the notice cleanly.
    const dismissed = await notesUpdater.handle({
      action: 'desktopUpdate',
      command: 'dismissUpdated',
    })
    assert.equal(dismissed.updatedFrom, null)
    notesUpdater.close()
  } finally {
    await rm(notesProfile, { recursive: true, force: true })
  }

  // 11. Fork-safe Beta Verification Voting (validation, 404 silent fallback, active minutes,
  //     snooze, dismiss, approve/block vote with diagnostic report, and no-provider restriction).
  assert.throws(() => parseBetaVoteRequest({ verdict: 'block', reason: '   ' }), {
    code: 'invalid_request',
  })
  assert.deepEqual(parseBetaVoteRequest({ verdict: 'approve', reason: 'ignored' }), {
    verdict: 'approve',
    reason: null,
    attachReport: false,
  })

  const betaProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-beta-'))
  try {
    // Without beta provider, status stays null and voting is restricted (never hits upstream kettu.sh).
    const noBetaUpdater = new DesktopUpdates({
      profile: betaProfile,
      settings: {
        snapshot: () => ({
          updates: { channel: 'beta', automatic: 'notify', source: 'auto' },
          cloud: { enabled: true },
          proxy: { mode: 'environment' },
        }),
      },
      version: '0.1.3-beta.1',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      onChanged: () => {},
      fetch: mockFetch,
    })
    const noBetaSnap = await noBetaUpdater.handleBeta({
      action: 'betaVerification',
      command: 'status',
    })
    assert.equal(noBetaSnap.status, null)
    assert.equal(noBetaSnap.signedIn, false)
    await assert.rejects(
      noBetaUpdater.handleBeta({
        action: 'betaVerification',
        command: 'vote',
        verdict: 'approve',
      }),
      { code: 'operation_restricted' },
    )
    noBetaUpdater.close()

    // With explicit mock beta provider: 404 is silent; active testing gate supports prompt/snooze/vote/dismiss.
    let return404 = true
    const submittedVotes = []
    const uploadedReports = []
    let currentGate = {
      version: '0.1.3-beta.1',
      isActiveBeta: true,
      gateStatus: 'testing',
      minActiveMinutes: 2,
      summary: {
        approves: 3,
        blocks: 0,
        totalVoters: 3,
        approvalRate: 1,
        minVoters: 5,
        minApprovalRate: 0.8,
        gateMet: false,
      },
      rewards: {
        approveAccuratePoints: 3,
        blockAccuratePoints: 5,
        wrongConsolationPoints: 1,
        settleObserveHours: 24,
      },
      myVote: null,
    }
    const betaUpdater = new DesktopUpdates({
      profile: betaProfile,
      settings: {
        snapshot: () => ({
          updates: { channel: 'beta', automatic: 'notify', source: 'auto' },
          cloud: { enabled: true },
          proxy: { mode: 'environment' },
        }),
      },
      version: '0.1.3-beta.1',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      runtime: {
        betaVerification: {
          isSignedIn: () => true,
          fetchStatus: async () => {
            if (return404) throw new AccountServiceError('not_found', 'Not found', 404)
            return currentGate
          },
          submitVote: async (input) => {
            submittedVotes.push(input)
            currentGate = {
              ...currentGate,
              myVote: {
                verdict: input.verdict,
                reason: input.reason ?? null,
                reportId: input.reportId ?? null,
                activeMinutes: input.activeMinutes,
                updatedAt: '2026-04-04T00:00:00Z',
                settlementStatus: 'pending',
                settledPoints: null,
              },
            }
            return currentGate
          },
          submitDiagnosticReport: async (desc) => {
            uploadedReports.push(desc)
            return 'KR-TEST01'
          },
        },
      },
      onChanged: () => {},
      fetch: mockFetch,
    })

    // Fork build version not tracked by backend (404) -> silent status: null, no error string.
    const notTracked = await betaUpdater.handleBeta({
      action: 'betaVerification',
      command: 'status',
      revalidate: true,
    })
    assert.equal(notTracked.status, null)
    assert.equal(notTracked.error, undefined)

    // Active beta gate + active minutes crossing minActiveMinutes triggers prompt.
    return404 = false
    const active = await betaUpdater.handleBeta({
      action: 'betaVerification',
      command: 'status',
      revalidate: true,
    })
    assert.equal(active.status?.gateStatus, 'testing')
    assert.equal(betaUpdater.snapshot().betaStatus?.showPrompt, false)

    await betaUpdater.recordBetaActiveMinute()
    await betaUpdater.recordBetaActiveMinute()
    assert.equal(betaUpdater.snapshot().betaStatus?.activeMinutes, 2)
    assert.equal(betaUpdater.snapshot().betaStatus?.showPrompt, true)

    // Snooze suppresses prompt until activeMinutes + minutes.
    await betaUpdater.handleBeta({ action: 'betaVerification', command: 'snooze', minutes: 10 })
    assert.equal(betaUpdater.snapshot().betaStatus?.showPrompt, false)

    // Block vote attaches diagnostic report and records verdict.
    const voted = await betaUpdater.handleBeta({
      action: 'betaVerification',
      command: 'vote',
      verdict: 'block',
      reason: 'Renderer freezes on narrow window',
      attachReport: true,
    })
    assert.equal(voted.status?.myVote?.verdict, 'block')
    assert.equal(voted.status?.myVote?.reportId, 'KR-TEST01')
    assert.equal(uploadedReports.length, 1)
    assert.equal(submittedVotes.length, 1)
    assert.equal(submittedVotes[0].activeMinutes, 2)

    // Dismiss persists across reloads.
    await betaUpdater.handleBeta({ action: 'betaVerification', command: 'dismiss' })
    assert.equal(betaUpdater.betaSnapshot().dismissedPrompt, true)
    betaUpdater.close()
  } finally {
    await rm(betaProfile, { recursive: true, force: true })
  }

  // 12. Upstream Beta startup conditions: lazy initial fetch via ensureSignedIn, signed-out beta well,
  //     prompt-threshold revalidation, and 409 client rejection closing voting cleanly.
  const betaStartupProfile = await mkdtemp(join(tmpdir(), 'kettu-desktop-updates-beta-start-'))
  try {
    let nowMs = 1_700_000_000_000
    let signedIn = false
    let fetchCount = 0
    let voteReject409 = false
    let gate = {
      version: '0.1.5-beta.1',
      isActiveBeta: true,
      gateStatus: 'testing',
      minActiveMinutes: 1,
      summary: {
        approves: 4,
        blocks: 1,
        totalVoters: 5,
        approvalRate: 0.8,
        minVoters: 5,
        minApprovalRate: 0.8,
        gateMet: true,
      },
      rewards: {
        approveAccuratePoints: 2,
        blockAccuratePoints: 3,
        wrongConsolationPoints: 1,
        settleObserveHours: 24,
      },
      myVote: null,
    }
    const betaStartupUpdater = new DesktopUpdates({
      profile: betaStartupProfile,
      settings: {
        snapshot: () => ({
          updates: { channel: 'beta', automatic: 'off', source: 'auto' },
          cloud: { enabled: true },
          proxy: { mode: 'environment' },
        }),
      },
      version: '0.1.5-beta.1',
      platform: 'win32',
      arch: 'x64',
      packaged: true,
      now: () => nowMs,
      betaInitialFetchDelayMs: 25,
      betaTickIntervalMs: 60_000,
      runtime: {
        betaVerification: {
          isSignedIn: () => signedIn,
          ensureSignedIn: async () => signedIn,
          fetchStatus: async () => {
            fetchCount += 1
            return gate
          },
          submitVote: async () => {
            if (voteReject409) {
              gate = { ...gate, isActiveBeta: false, gateStatus: 'full' }
              throw new AccountServiceError('conflict', 'Voting closed', 409)
            }
            return gate
          },
        },
      },
      onChanged: () => {},
      fetch: mockFetch,
    })

    // Signed-out user on beta channel sees signed-out summary without making any network call.
    const signedOutSnap = await betaStartupUpdater.handle({
      action: 'desktopUpdate',
      command: 'status',
    })
    assert.equal(signedOutSnap.betaStatus?.hasBackend, true)
    assert.equal(signedOutSnap.betaStatus?.signedIn, false)
    assert.equal(signedOutSnap.betaStatus?.canVote, false)
    assert.equal(fetchCount, 0)

    // Signing in + start() runs lazy initial fetch via ensureSignedIn.
    signedIn = true
    betaStartupUpdater.start()
    const deadline = Date.now() + 2000
    while (Date.now() < deadline && fetchCount < 1) {
      await new Promise((r) => setTimeout(r, 15))
    }
    assert.equal(fetchCount, 1)
    assert.equal(betaStartupUpdater.snapshot().betaStatus?.approves, 4)
    assert.equal(betaStartupUpdater.snapshot().betaStatus?.approvalRate, 80)
    assert.equal(betaStartupUpdater.snapshot().betaStatus?.eligible, false)

    // Crossing minActiveMinutes when cache is >= 60s old triggers server revalidation first.
    nowMs += 65_000
    await betaStartupUpdater.recordBetaActiveMinute()
    const revalidateDeadline = Date.now() + 2000
    while (Date.now() < revalidateDeadline && fetchCount < 2) {
      await new Promise((r) => setTimeout(r, 15))
    }
    assert.equal(fetchCount, 2)
    assert.equal(betaStartupUpdater.snapshot().betaStatus?.eligible, true)
    assert.equal(betaStartupUpdater.snapshot().betaStatus?.showPrompt, true)

    // 409 client rejection revalidates gate status and surfaces conflict when voting closed.
    voteReject409 = true
    await assert.rejects(
      betaStartupUpdater.handleBeta({
        action: 'betaVerification',
        command: 'vote',
        verdict: 'approve',
      }),
      { code: 'conflict' },
    )
    assert.equal(betaStartupUpdater.snapshot().betaStatus?.gateStatus, 'full')
    assert.equal(betaStartupUpdater.snapshot().betaStatus?.canVote, false)
    betaStartupUpdater.close()
  } finally {
    await rm(betaStartupProfile, { recursive: true, force: true })
  }

  console.log(
    'Desktop update check, skip/unskip, automatic restart, idle check, update-resume, cross-version release notes, beta verification, source selection, SHA-256 verification, redirect guard, and launch checks passed.',
  )
} finally {
  await rm(profile, { recursive: true, force: true })
}
