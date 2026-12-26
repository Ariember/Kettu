// Windows file access and protected attachment copies in an isolated profile.
// Run with `node native/desktop/preview/live-file-access.test.mjs`.

import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path, { join } from 'node:path'

async function verify({ LiveFileAccess, kettuAppBundlePath, openFullDiskAccessSettings }) {
  assert.equal(kettuAppBundlePath('C:\\Apps\\Kettu\\Kettu.exe', 'win32'), null)

  const openedUrls = []
  await openFullDiskAccessSettings({
    platform: 'win32',
    openUrl: async (url) => {
      openedUrls.push(url)
    },
  })
  assert.deepEqual(openedUrls, [])

  const root = await mkdtemp(join(tmpdir(), 'gpui-file-access-'))
  try {
    const profile = join(root, 'profile')
    const fakeHome = join(root, 'home')
    const sentDir = join(profile, 'attachments', 'sent')
    const sourceDir = join(root, 'source')
    await mkdir(sentDir, { recursive: true })
    await mkdir(sourceDir, { recursive: true })
    const sampleFile = join(sourceDir, 'protected-note.txt')
    await writeFile(sampleFile, 'hello protected copy\n', 'utf8')

    // Windows must not probe or request Full Disk Access.
    let probes = 0
    const winAccess = new LiveFileAccess({
      userDataPath: profile,
      platform: 'win32',
      homeDir: fakeHome,
      probeFullDiskAccess: async () => {
        probes++
        return 'granted'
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
    assert.equal(probes, 0)

    // A protected attachment must stay in the profile's sent directory.
    const copiedProtected = await winAccess.copyProtectedAttachment(sampleFile, sentDir)
    assert.equal(copiedProtected.error, undefined)
    assert.ok(copiedProtected.copiedPath)
    assert.ok(copiedProtected.copiedPath.startsWith(sentDir))
    assert.equal(await readFile(copiedProtected.copiedPath, 'utf8'), 'hello protected copy\n')

    const escapedDest = await winAccess.copyProtectedAttachment(sampleFile, sourceDir)
    assert.equal(escapedDest.copiedPath, null)
    assert.ok(escapedDest.error)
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
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-file-access.ts'), opts)
  await verify(module)
  console.log('Live file access checks passed.')
}
