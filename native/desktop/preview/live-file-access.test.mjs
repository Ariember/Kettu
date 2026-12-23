// Isolated regression tests for macOS file access probing, start recovery classification,
// confined protected-file copy, single-file pick-and-copy, and reopen manifest persistence.
// Never touches user files, user settings, or OS TCC databases.
// Run with `node native/desktop/preview/live-file-access.test.mjs`.

import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path, { join } from 'node:path'

async function verify({
  FULL_DISK_ACCESS_PANE,
  LiveFileAccess,
  kettuAppBundlePath,
  openFullDiskAccessSettings,
  consumeFileAccessReopen,
}) {
  // 1. Bundle path normalization & System Settings opener (macOS vs non-macOS).
  assert.equal(
    kettuAppBundlePath('/Applications/Kettu.app/Contents/MacOS/kettu-desktop', 'darwin'),
    '/Applications/Kettu.app',
  )
  assert.equal(kettuAppBundlePath('/Applications/Kettu.app', 'darwin'), '/Applications/Kettu.app')
  assert.equal(kettuAppBundlePath('/usr/local/bin/kettu-desktop', 'darwin'), null)
  assert.equal(
    kettuAppBundlePath('/Applications/Kettu.app/Contents/MacOS/kettu-desktop', 'win32'),
    null,
  )

  const openedUrls = []
  await openFullDiskAccessSettings({
    platform: 'win32',
    openUrl: async (url) => {
      openedUrls.push(url)
    },
  })
  assert.deepEqual(openedUrls, [])
  await openFullDiskAccessSettings({
    platform: 'darwin',
    openUrl: async (url) => {
      openedUrls.push(url)
    },
  })
  assert.deepEqual(openedUrls, [FULL_DISK_ACCESS_PANE])

  const root = await mkdtemp(join(tmpdir(), 'gpui-file-access-'))
  try {
    const profile = join(root, 'profile')
    const fakeHome = '/Users/isolated-tester'
    const sentDir = join(profile, 'attachments', 'sent')
    const sourceDir = join(root, 'source')
    await mkdir(sentDir, { recursive: true })
    await mkdir(sourceDir, { recursive: true })
    const sampleFile = join(sourceDir, 'protected-note.txt')
    await writeFile(sampleFile, 'hello protected copy\n', 'utf8')

    // 2. Non-macOS platform returns safe 'unknown' / macOS-only refusals without touching disk.
    const winAccess = new LiveFileAccess({
      userDataPath: profile,
      platform: 'win32',
      homeDir: fakeHome,
      probeFullDiskAccess: async () => {
        throw new Error('must not probe on non-macOS')
      },
    })
    assert.equal(await winAccess.probeFullDiskAccess(), 'unknown')
    assert.equal(
      await winAccess.recoveryForFailedStart(
        `Error: EPERM: operation not permitted, open '${fakeHome}/Documents/a.txt'`,
      ),
      null,
    )
    assert.deepEqual(
      await winAccess.pickAndCopyFile({ sessionId: 'sess-1', defaultPath: sampleFile }),
      { error: 'Only available on macOS.' },
    )
    assert.deepEqual(
      await winAccess.reopenForFileAccess({
        sessionId: 'sess-1',
        entryId: 'entry-1',
        paths: [`${fakeHome}/Documents/a.txt`],
        access: 'read',
        source: 'tool',
      }),
      { ok: false, error: 'Only available on macOS.' },
    )

    // 3. macOS probe tracks `grantedThisRun` and `recoveryForFailedStart` distinguishes
    // 'settings' (never granted) vs 'restart' (stale after granted earlier in run).
    let probeState = 'denied'
    const macAccess = new LiveFileAccess({
      userDataPath: profile,
      platform: 'darwin',
      homeDir: fakeHome,
      execPath: '/Applications/Kettu.app/Contents/MacOS/kettu-desktop',
      probeFullDiskAccess: async () => probeState,
      readlink: async () => {
        throw new Error('EINVAL')
      },
      accessPath: async () => {},
    })
    assert.equal(await macAccess.probeFullDiskAccess(), 'denied')
    assert.equal(macAccess.wasGrantedThisRun(), false)
    const eperm = `Error: EPERM: operation not permitted, scandir '${fakeHome}/Desktop/work'`
    assert.equal(await macAccess.recoveryForFailedStart(eperm), 'settings')
    assert.equal(
      await macAccess.recoveryForFailedStart(
        "Error: EPERM: operation not permitted, open '/tmp/x'",
      ),
      null,
    )

    probeState = 'granted'
    assert.equal(await macAccess.probeFullDiskAccess(), 'granted')
    assert.equal(macAccess.wasGrantedThisRun(), true)
    assert.equal(await macAccess.recoveryForFailedStart(eperm), 'restart')

    // Even if a fresh child later reports 'denied' (stale TCC), `grantedThisRun` still yields 'restart'.
    probeState = 'denied'
    assert.equal(await macAccess.recoveryForFailedStart(eperm), 'restart')

    // 4. Confined copyProtectedAttachment writes inside profile/attachments/sent and rejects escapes.
    const copiedProtected = await macAccess.copyProtectedAttachment(sampleFile, sentDir)
    assert.equal(copiedProtected.error, undefined)
    assert.ok(copiedProtected.copiedPath)
    assert.ok(copiedProtected.copiedPath.startsWith(sentDir))
    assert.equal(await readFile(copiedProtected.copiedPath, 'utf8'), 'hello protected copy\n')

    const escapedDest = await macAccess.copyProtectedAttachment(sampleFile, sourceDir)
    assert.equal(escapedDest.copiedPath, null)
    assert.ok(escapedDest.error)

    // 5. pickAndCopyFile resolves missing defaultPath upward, copies chosen file into
    // attachments/sent/sessions/<sessionId>, and handles cancellation cleanly.
    const seenDefaults = []
    let pickMode = 'ok'
    const pickerAccess = new LiveFileAccess({
      userDataPath: profile,
      platform: 'darwin',
      homeDir: fakeHome,
      accessPath: async (candidate) => {
        if (candidate === sourceDir) return
        throw Object.assign(new Error('ENOENT'), { code: 'ENOENT' })
      },
      pickFile: async ({ defaultPath }) => {
        seenDefaults.push(defaultPath)
        if (pickMode === 'cancel') return { cancelled: true }
        if (pickMode === 'error') return { error: 'picker failed\nwith control' }
        return { pickedPath: sampleFile }
      },
    })
    const missingChild = join(sourceDir, 'sub-missing', 'target.txt')
    const pickedOk = await pickerAccess.pickAndCopyFile({
      sessionId: 'sess-alpha',
      defaultPath: missingChild,
    })
    assert.deepEqual(seenDefaults, [sourceDir])
    assert.equal(pickedOk.error, undefined)
    assert.equal(pickedOk.copied.originalPath, sampleFile)
    assert.equal(pickedOk.copied.name, 'protected-note.txt')
    assert.ok(pickedOk.copied.copiedPath.startsWith(join(sentDir, 'sessions', 'sess-alpha')))
    assert.equal(await readFile(pickedOk.copied.copiedPath, 'utf8'), 'hello protected copy\n')

    pickMode = 'cancel'
    assert.deepEqual(
      await pickerAccess.pickAndCopyFile({ sessionId: 'sess-alpha', defaultPath: sampleFile }),
      { cancelled: true },
    )

    pickMode = 'error'
    const pickedErr = await pickerAccess.pickAndCopyFile({
      sessionId: 'sess-alpha',
      defaultPath: sampleFile,
    })
    assert.equal(pickedErr.error, 'picker failed with control')

    // 6. reopenForFileAccess writes file-access-reopen.json atomically for AgentHost startup
    // consumption, and cleans it up if relaunch cannot proceed.
    const relaunchedBundles = []
    let allowRelaunch = true
    const reopenAccess = new LiveFileAccess({
      userDataPath: profile,
      platform: 'darwin',
      homeDir: fakeHome,
      execPath: '/Applications/Kettu.app/Contents/MacOS/kettu-desktop',
      reopenApp: async (bundlePath) => {
        relaunchedBundles.push(bundlePath)
        return allowRelaunch
      },
    })
    const reopenItem = {
      sessionId: 'sess-reopen',
      entryId: 'entry-reopen',
      paths: [`${fakeHome}/Documents/report.pdf`],
      access: 'read',
      source: 'tool',
    }
    const reopened = await reopenAccess.reopenForFileAccess(reopenItem)
    assert.deepEqual(reopened, { ok: true })
    assert.deepEqual(relaunchedBundles, ['/Applications/Kettu.app'])

    // Verify AgentHost's real consumeFileAccessReopen claims and removes the manifest once.
    const claimed = await consumeFileAccessReopen(profile)
    assert.ok(claimed)
    assert.equal(claimed.version, 1)
    assert.deepEqual(claimed.items, [reopenItem])
    assert.equal(await consumeFileAccessReopen(profile), null)

    // When relaunch fails or is unavailable, the manifest is rolled back and ok is false.
    allowRelaunch = false
    const failedReopen = await reopenAccess.reopenForFileAccess(reopenItem)
    assert.equal(failedReopen.ok, false)
    assert.ok(failedReopen.error)
    assert.equal(await consumeFileAccessReopen(profile), null)

    // Invalid reopen payload is rejected without writing manifest.
    const badReopen = await reopenAccess.reopenForFileAccess({
      sessionId: '',
      entryId: 'e1',
      paths: [],
      access: 'read',
      source: 'tool',
    })
    assert.equal(badReopen.ok, false)
    assert.equal(await consumeFileAccessReopen(profile), null)
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 6, retryDelay: 25 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: liveMod }, { module: reopenMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-file-access.ts'), opts),
    runnerImport(
      path.resolve(import.meta.dirname, '../../../src/agent-host/file-access/reopen.ts'),
      opts,
    ),
  ])
  await verify({
    FULL_DISK_ACCESS_PANE: liveMod.FULL_DISK_ACCESS_PANE,
    LiveFileAccess: liveMod.LiveFileAccess,
    kettuAppBundlePath: liveMod.kettuAppBundlePath,
    openFullDiskAccessSettings: liveMod.openFullDiskAccessSettings,
    consumeFileAccessReopen: reopenMod.consumeFileAccessReopen,
  })
  console.log('Live file access checks passed.')
}
