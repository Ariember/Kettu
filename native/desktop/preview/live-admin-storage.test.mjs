// Run alone with `node native/desktop/preview/live-admin-storage.test.mjs` or import `verifyLiveAdminStorage`.
// Uses only isolated temporary directories under os.tmpdir() and injected test doubles.
// Never touches real user data, profiles, sessions, or external services.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { existsSync } from 'node:fs'
import { link, mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const SECRET_MARKER = 'sk-storage-canary-99812'

async function writeSized(filePath, content) {
  await mkdir(path.dirname(filePath), { recursive: true })
  await writeFile(filePath, content)
  return Buffer.byteLength(content)
}

async function sha256File(filePath) {
  return createHash('sha256')
    .update(await readFile(filePath))
    .digest('hex')
}

function assertNoPathOrSecretLeak(value, forbiddenTokens) {
  const serialized = JSON.stringify(value)
  for (const token of forbiddenTokens) {
    assert.ok(
      !serialized.includes(token),
      `Storage wire payload must never contain raw path or secret marker: ${token}`,
    )
  }
  return value
}

async function makeTempProfile(root, name = 'Oinas', withLock = true) {
  const dir = path.join(root, name)
  await mkdir(dir, { recursive: true })
  if (withLock) {
    await writeFile(path.join(dir, 'gpui-lock.sqlite'), '')
  }
  return dir
}

function makeCtx(profile) {
  return {
    profile,
    locale: () => 'en',
    cloud: () => false,
    emit: () => {},
    port: {
      async request(method) {
        throw new Error(`Unexpected host RPC during storage test: ${method}`)
      },
    },
  }
}

export async function verifyLiveAdminStorage(AdminService) {
  const { runnerImport } = await import('./host-import.mjs')
  const {
    module: { INDEX_FILE },
  } = await runnerImport(
    path.resolve(import.meta.dirname, '../../../src/agent-host/search/index.ts'),
    {
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    },
  )
  const rawRoot = await mkdtemp(path.join(tmpdir(), 'kettu-live-admin-storage-'))
  const root = await realpath(rawRoot)

  try {
    // 1. End-to-end scan, re-verification, and cache-only cleanup on a real isolated temp profile.
    const profile = await makeTempProfile(root)
    const outsideDir = path.join(root, 'outside-user-docs')
    const outsideDoc = path.join(outsideDir, 'important-note.txt')
    await writeSized(outsideDoc, `user-document-${SECRET_MARKER}`)
    const outsideHash = await sha256File(outsideDoc)

    // Populate cleanable caches.
    const cache1 = await writeSized(
      path.join(profile, 'Cache', 'Cache_Data', 'f_001'),
      'a'.repeat(320),
    )
    const cache2 = await writeSized(path.join(profile, 'GPUCache', 'data_0'), 'b'.repeat(210))
    const cache3 = await writeSized(
      path.join(profile, 'Partitions', 'kettu-browser', 'Code Cache', 'js', 'entry'),
      'c'.repeat(160),
    )
    const cache4 = await writeSized(
      path.join(profile, 'release-notes-highlights', 'v1-dark.webp'),
      'd'.repeat(140),
    )
    const cache5 = await writeSized(
      path.join(profile, 'release-notes-cache.json'),
      '{"version":1,"entries":[]}',
    )
    const expectedCacheBytes = cache1 + cache2 + cache3 + cache4 + cache5

    // Plant a symlink inside Cache pointing outside the profile (must be ignored and never deleted).
    let symlinkCreated = false
    try {
      await symlink(outsideDoc, path.join(profile, 'Cache', 'escape-doc.txt'))
      symlinkCreated = true
    } catch {
      // Windows environments without Developer Mode may disallow file symlinks; test directory junction below.
    }
    const escapeDirLink = path.join(profile, 'Cache', 'escape-dir')
    await symlink(outsideDir, escapeDirLink, 'junction')

    // Populate protected/read-only files inside profile that MUST NEVER be touched.
    const cookiesFile = path.join(profile, 'Partitions', 'kettu-browser', 'Cookies')
    const settingsFile = path.join(profile, 'settings.json')
    const threadsFile = path.join(profile, 'state', 'threads.db')
    const threadsWal = path.join(profile, 'state', 'threads.db-wal')
    const searchActive = path.join(profile, 'state', INDEX_FILE)
    const searchLegacy = path.join(profile, 'state', 'search-2.db')
    await writeSized(cookiesFile, 'keep-cookies-state')
    await writeSized(settingsFile, '{"version":1}')
    const threadsBytes =
      (await writeSized(threadsFile, 'T'.repeat(1024))) +
      (await writeSized(threadsWal, 'W'.repeat(256)))
    const searchBytes =
      (await writeSized(searchActive, 'S'.repeat(640))) +
      (await writeSized(searchLegacy, 'O'.repeat(400)))
    const threadsHashBefore = await sha256File(threadsFile)
    const searchHashBefore = await sha256File(searchActive)

    const forbidden = [root, profile, outsideDir, SECRET_MARKER, 'Oinas', 'gpui-lock']
    const service = new AdminService(makeCtx(profile), { now: () => 1_700_000_000_000 })
    let token = 0

    // Scan reports exact categories, disabled reasons, and honest totals (only caches cleanable).
    const scan1 = assertNoPathOrSecretLeak(
      await service.handle(0, ++token, { action: 'storageScan' }),
      forbidden,
    )
    assert.equal(scan1.action, 'storageScan')
    assert.equal(scan1.revision, 1)
    assert.equal(scan1.scan.cleanableBytes, expectedCacheBytes)
    assert.equal(scan1.scan.protectedBytes, threadsBytes)
    assert.equal(scan1.scan.unavailableBytes, searchBytes)
    assert.equal(scan1.scan.totalBytes, expectedCacheBytes + threadsBytes + searchBytes)

    const byId = new Map(scan1.scan.categories.map((c) => [c.id, c]))
    assert.deepEqual(byId.get('caches'), {
      id: 'caches',
      bytes: expectedCacheBytes,
      fileCount: 5,
      protected: false,
      cleanable: true,
      rebuilds: false,
      obsoleteFileCount: 0,
      disabledReason: null,
    })
    assert.deepEqual(byId.get('rotatedLogs'), {
      id: 'rotatedLogs',
      bytes: 0,
      fileCount: 0,
      protected: false,
      cleanable: false,
      rebuilds: false,
      obsoleteFileCount: 0,
      disabledReason: 'no_process_log_dir',
    })
    assert.deepEqual(byId.get('staleUpdates'), {
      id: 'staleUpdates',
      bytes: 0,
      fileCount: 0,
      protected: false,
      cleanable: false,
      rebuilds: false,
      obsoleteFileCount: 0,
      disabledReason: 'no_updater_owner',
    })
    assert.deepEqual(byId.get('searchIndex'), {
      id: 'searchIndex',
      bytes: searchBytes,
      fileCount: 2,
      protected: false,
      cleanable: false,
      rebuilds: true,
      obsoleteFileCount: 1,
      disabledReason: 'no_online_index_rebuild',
    })
    assert.deepEqual(byId.get('threads'), {
      id: 'threads',
      bytes: threadsBytes,
      fileCount: 2,
      protected: true,
      cleanable: false,
      rebuilds: false,
      obsoleteFileCount: 0,
      disabledReason: 'protected_history',
    })

    // Strict input & policy rejection: arbitrary paths, unconfirmed, missing/wrong revision or expectations, non-cache categories.
    for (const [bad, code] of [
      [{ action: 'storageScan', path: profile }, 'unexpected_field'],
      [{ action: 'storageScan', profile }, 'unexpected_field'],
      [
        {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: false,
          expectedRevision: 1,
          expectedBytes: expectedCacheBytes,
          expectedFileCount: 5,
        },
        'invalid_request',
      ],
      [{ action: 'storageClean', categories: ['caches'], confirmed: true }, 'invalid_request'],
      [
        {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: 1,
        },
        'invalid_request',
      ],
      [
        {
          action: 'storageClean',
          categories: [],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: 0,
          expectedFileCount: 0,
        },
        'invalid_request',
      ],
      [
        {
          action: 'storageClean',
          categories: ['threads'],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: threadsBytes,
          expectedFileCount: 2,
        },
        'invalid_request',
      ],
      [
        {
          action: 'storageClean',
          categories: ['../Cache'],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: expectedCacheBytes,
          expectedFileCount: 5,
        },
        'invalid_request',
      ],
      [
        {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: expectedCacheBytes,
          expectedFileCount: 5,
          dir: outsideDir,
        },
        'unexpected_field',
      ],
      [
        {
          action: 'storageClean',
          categories: ['rotatedLogs'],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: 0,
          expectedFileCount: 0,
        },
        'operation_restricted',
      ],
      [
        {
          action: 'storageClean',
          categories: ['staleUpdates'],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: 0,
          expectedFileCount: 0,
        },
        'operation_restricted',
      ],
      [
        {
          action: 'storageClean',
          categories: ['searchIndex'],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: searchBytes,
          expectedFileCount: 2,
        },
        'operation_restricted',
      ],
      [
        {
          action: 'storageClean',
          categories: ['caches', 'searchIndex'],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: expectedCacheBytes + searchBytes,
          expectedFileCount: 7,
        },
        'operation_restricted',
      ],
      [
        {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: 99,
          expectedBytes: expectedCacheBytes,
          expectedFileCount: 5,
        },
        'conflict',
      ],
      [
        {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: expectedCacheBytes + 1,
          expectedFileCount: 5,
        },
        'conflict',
      ],
      [
        {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: 1,
          expectedBytes: expectedCacheBytes,
          expectedFileCount: 4,
        },
        'conflict',
      ],
    ]) {
      await assert.rejects(() => service.handle(0, ++token, bad), { name: 'PreviewError', code })
    }

    // Host re-verification: if cache changes on disk between scan and confirm, reject with conflict without deleting.
    const extraCache = await writeSized(
      path.join(profile, 'Cache', 'Cache_Data', 'f_002'),
      'z'.repeat(80),
    )
    await assert.rejects(
      () =>
        service.handle(0, ++token, {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: scan1.revision,
          expectedBytes: expectedCacheBytes,
          expectedFileCount: 5,
        }),
      { name: 'PreviewError', code: 'conflict' },
    )
    assert.ok(existsSync(path.join(profile, 'Cache', 'Cache_Data', 'f_001')))
    assert.ok(existsSync(path.join(profile, 'Cache', 'Cache_Data', 'f_002')))

    // Rescan captures updated size and confirmed cleanup cleans only regenerable caches.
    const scan2 = assertNoPathOrSecretLeak(
      await service.handle(0, ++token, { action: 'storageScan' }),
      forbidden,
    )
    assert.equal(scan2.revision, 3)
    assert.equal(scan2.scan.cleanableBytes, expectedCacheBytes + extraCache)

    const cleanRes = assertNoPathOrSecretLeak(
      await service.handle(0, ++token, {
        action: 'storageClean',
        categories: ['caches'],
        confirmed: true,
        expectedRevision: scan2.revision,
        expectedBytes: expectedCacheBytes + extraCache,
        expectedFileCount: 6,
      }),
      forbidden,
    )
    assert.equal(cleanRes.action, 'storageClean')
    assert.equal(cleanRes.revision, 4)
    assert.equal(cleanRes.result.freedBytes, expectedCacheBytes + extraCache)
    assert.equal(cleanRes.result.removedFiles, 6)
    assert.equal(cleanRes.result.partialFailure, true)
    assert.deepEqual(cleanRes.result.items, [
      {
        id: 'caches',
        beforeBytes: expectedCacheBytes + extraCache,
        afterBytes: 0,
        freedBytes: expectedCacheBytes + extraCache,
        removedFiles: 6,
        ok: false,
        partial: false,
        errorCode: 'cleanup_failed',
      },
    ])
    assert.equal(cleanRes.scan.cleanableBytes, 0)
    assert.equal(cleanRes.scan.protectedBytes, threadsBytes)
    assert.equal(cleanRes.scan.unavailableBytes, searchBytes)

    // Verify protected, read-only, lock, and outside symlink target files survived untouched.
    assert.equal(await sha256File(threadsFile), threadsHashBefore)
    assert.equal(await sha256File(searchActive), searchHashBefore)
    assert.equal(await sha256File(outsideDoc), outsideHash)
    assert.ok(existsSync(threadsWal))
    assert.ok(existsSync(searchLegacy))
    assert.ok(existsSync(cookiesFile))
    assert.ok(existsSync(settingsFile))
    assert.ok(existsSync(path.join(profile, 'gpui-lock.sqlite')))
    assert.ok(existsSync(escapeDirLink))
    if (symlinkCreated) {
      assert.ok(existsSync(path.join(profile, 'Cache', 'escape-doc.txt')))
    }

    // Re-running cleanup when caches are empty fails with not_found.
    await assert.rejects(
      () =>
        service.handle(0, ++token, {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: cleanRes.revision,
          expectedBytes: 0,
          expectedFileCount: 0,
        }),
      { name: 'PreviewError', code: 'not_found' },
    )

    // The bound desktop may clear its own rotated GPUI logs and ask its
    // live reader/writer to rebuild the derived index. No operation receives
    // arbitrary paths, touches the active journal, or deletes the current DB.
    const rotated = path.join(profile, 'logs', 'gpui-2026-04-03.1.log')
    const verbose = path.join(profile, 'logs', 'verbose-gpui-2026-04-03.1.log')
    const activeLog = path.join(profile, 'logs', 'gpui-2026-04-03.log')
    const unrelated = path.join(profile, 'logs', 'another-app.1.log')
    const hardlink = path.join(profile, 'logs', 'gpui-2026-04-02.1.log')
    const rotatedBytes =
      (await writeSized(rotated, 'r'.repeat(100))) + (await writeSized(verbose, 'v'.repeat(50)))
    await writeSized(activeLog, 'active')
    await writeSized(unrelated, 'other')
    await link(outsideDoc, hardlink)
    let journalLock = false
    let builds = 0
    let failRebuild = false
    const owner = {
      profile,
      journal: {
        journalState: 'recording',
        async withRotatedLogs(dir, operation) {
          assert.equal(dir, profile)
          assert.equal(journalLock, false)
          journalLock = true
          try {
            return await operation()
          } finally {
            journalLock = false
          }
        },
      },
      rebuildSearchIndex: async () => {
        builds++
        if (failRebuild) throw new Error('worker failed ' + SECRET_MARKER)
        assert(journalLock)
        assert.equal(await sha256File(searchActive), searchHashBefore)
        assert.equal(await sha256File(threadsFile), threadsHashBefore)
        await writeSized(searchActive, 'R'.repeat(128))
      },
    }
    const bound = new AdminService(makeCtx(profile), { storageOwner: owner })
    const boundScan = () => bound.handle(0, ++token, { action: 'storageScan' })
    const recording = assertNoPathOrSecretLeak(await boundScan(), forbidden)
    const journal = recording.scan.categories.find((c) => c.id === 'rotatedLogs')
    assert.equal(journal.cleanable, false)
    assert.equal(journal.disabledReason, 'recording')
    assert.equal(journal.bytes, rotatedBytes)
    owner.journal.journalState = 'unavailable'
    const unavailable = await boundScan()
    assert.equal(
      unavailable.scan.categories.find((c) => c.id === 'rotatedLogs').disabledReason,
      'no_process_log_dir',
    )
    owner.journal.journalState = 'available'
    const firstOwned = assertNoPathOrSecretLeak(await boundScan(), forbidden)
    assert.equal(firstOwned.scan.cleanableBytes, rotatedBytes + searchBytes)
    const owned = new Map(firstOwned.scan.categories.map((c) => [c.id, c]))
    for (const name of ['rotatedLogs', 'searchIndex']) {
      assert.equal(owned.get(name).cleanable, true)
      assert.equal(owned.get(name).disabledReason, null)
    }
    assert.equal(owned.get('rotatedLogs').fileCount, 2)
    assert.equal(owned.get('rotatedLogs').bytes, rotatedBytes)
    assert.equal(owned.get('searchIndex').rebuilds, true)
    assert.equal(owned.get('threads').cleanable, false)
    assert.equal(owned.get('staleUpdates').cleanable, false)
    const cleanOwned = (changes = {}) =>
      bound.handle(0, ++token, {
        action: 'storageClean',
        categories: ['rotatedLogs', 'searchIndex'],
        confirmed: true,
        expectedRevision: firstOwned.revision,
        expectedBytes: rotatedBytes + searchBytes,
        expectedFileCount: 4,
        ...changes,
      })
    await assert.rejects(cleanOwned({ confirmed: false }), { code: 'invalid_request' })
    await assert.rejects(cleanOwned({ expectedFileCount: 3 }), { code: 'conflict' })
    await assert.rejects(cleanOwned({ path: outsideDoc }), { code: 'unexpected_field' })
    assert.equal(builds, 0)
    assert(existsSync(rotated) && existsSync(verbose) && existsSync(searchLegacy))
    const [done, replay] = await Promise.allSettled([cleanOwned(), cleanOwned()])
    assert.equal(done.status, 'fulfilled')
    assert.equal(replay.status, 'rejected')
    assert.equal(replay.reason.code, 'conflict')
    const cleaned = assertNoPathOrSecretLeak(done.value, forbidden)
    assert.equal(cleaned.result.partialFailure, false)
    assert.equal(cleaned.result.freedBytes, rotatedBytes + searchBytes - 128)
    assert.equal(cleaned.scan.cleanableBytes, 128)
    assert.equal(builds, 1)
    assert(!existsSync(rotated) && !existsSync(verbose) && !existsSync(searchLegacy))
    assert.equal(await readFile(activeLog, 'utf8'), 'active')
    assert.equal(await readFile(unrelated, 'utf8'), 'other')
    assert.equal(await sha256File(hardlink), outsideHash)
    assert.equal(await sha256File(outsideDoc), outsideHash)
    assert.equal(await sha256File(threadsFile), threadsHashBefore)
    failRebuild = true
    const failed = assertNoPathOrSecretLeak(
      await cleanOwned({
        expectedRevision: cleaned.revision,
        categories: ['searchIndex'],
        expectedBytes: 128,
        expectedFileCount: 1,
      }),
      forbidden,
    )
    assert.equal(failed.result.partialFailure, true)
    assert.equal(failed.result.items[0].errorCode, 'cleanup_failed')
    assert.equal(builds, 2)
    assert.equal(await readFile(searchActive, 'utf8'), 'R'.repeat(128))
    await bound.close()
    await assert.rejects(boundScan(), { code: 'operation_restricted' })
    const wrongOwner = new AdminService(makeCtx(profile), {
      storageOwner: { ...owner, profile: outsideDir },
    })
    await assert.rejects(wrongOwner.handle(0, 1, { action: 'storageScan' }), {
      code: 'operation_restricted',
    })
    await wrongOwner.close()
    await service.close()

    // 2. Profile containment checks: reject relative, traversal, wrong name, unlocked, leaf/ancestor symlinks, reserved.
    const legacy = await makeTempProfile(root, 'Kettu GPUI Dev')
    const wrongName = await makeTempProfile(root, 'NotGPUI', true)
    const unlocked = await makeTempProfile(path.join(root, 'unlocked'), 'Oinas', false)
    const linkedParent = path.join(root, 'linked')
    await mkdir(linkedParent, { recursive: true })
    const linkedProfile = path.join(linkedParent, 'Oinas')
    await symlink(profile, linkedProfile, 'junction')
    const ancestorLink = path.join(root, 'ancestor-link')
    await symlink(root, ancestorLink, 'junction')
    const ancestorRedirectedProfile = path.join(ancestorLink, 'Oinas')
    const reservedParent = path.join(root, 'reserved-parent')
    const reservedProfile = await makeTempProfile(reservedParent, 'Oinas', true)

    for (const [badProfile, opts] of [
      ['relative-profile', {}],
      [path.join(root, '..', 'Oinas'), {}],
      [legacy, {}],
      [wrongName, {}],
      [unlocked, {}],
      [linkedProfile, {}],
      [ancestorRedirectedProfile, {}],
      [reservedProfile, { reservedRoots: [reservedParent] }],
    ]) {
      const restrictedSvc = new AdminService(makeCtx(badProfile), opts)
      await assert.rejects(() => restrictedSvc.handle(0, 1, { action: 'storageScan' }), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })
    }

    // Switching profile between scan and clean rejects with conflict even if sizes match.
    const altParent = path.join(root, 'alt-profile-parent')
    const altProfile = await makeTempProfile(altParent, 'Oinas Dev', true)
    const altCacheFile = path.join(altProfile, 'Cache', 'f_alt')
    const origCacheFile = path.join(profile, 'Cache', 'f_orig')
    await writeSized(origCacheFile, 'x'.repeat(128))
    await writeSized(altCacheFile, 'y'.repeat(128))
    const switchCtx = makeCtx(profile)
    const switchSvc = new AdminService(switchCtx)
    const switchScan = await switchSvc.handle(0, 1, { action: 'storageScan' })
    switchCtx.profile = altProfile
    await assert.rejects(
      () =>
        switchSvc.handle(0, 2, {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: switchScan.revision,
          expectedBytes: 128,
          expectedFileCount: 1,
        }),
      { name: 'PreviewError', code: 'conflict' },
    )
    assert.ok(existsSync(origCacheFile))
    assert.ok(existsSync(altCacheFile))

    // 3. Injected test double: partial failure, residual bytes, error redaction, and re-verification.
    let mode = 'permission_denied'
    let scanCount = 0
    let cleanCalls = 0
    const mockScan = (cacheBytes, cacheFiles) => ({
      scannedAt: 1_700_000_000_000,
      totalBytes: cacheBytes + 1000,
      cleanableBytes: cacheBytes,
      protectedBytes: 1000,
      categories: [
        { id: 'rotatedLogs', bytes: 0, fileCount: 0, protected: false, cleanable: true },
        {
          id: 'caches',
          bytes: cacheBytes,
          fileCount: cacheFiles,
          protected: false,
          cleanable: true,
        },
        { id: 'staleUpdates', bytes: 0, fileCount: 0, protected: false, cleanable: true },
        { id: 'searchIndex', bytes: 0, fileCount: 0, protected: false, cleanable: true },
        { id: 'threads', bytes: 1000, fileCount: 1, protected: true, cleanable: false },
      ],
    })

    const stubService = new AdminService(makeCtx(profile), {
      storageFactory: () => ({
        async scan() {
          scanCount += 1
          if (mode === 'scan_throws') {
            throw new Error(`EIO reading ${profile} ${SECRET_MARKER}`)
          }
          if (mode === 'vanished_before_clean' && scanCount >= 2) {
            return mockScan(0, 0)
          }
          return mockScan(500, 4)
        },
        async clean() {
          cleanCalls += 1
          if (mode === 'clean_throws') {
            throw new Error(`EBUSY ${profile} ${SECRET_MARKER}`)
          }
          if (mode === 'permission_denied') {
            return {
              cleanedAt: 1_700_000_001_000,
              freedBytes: 200,
              removedFiles: 2,
              items: [
                {
                  id: 'caches',
                  beforeBytes: 500,
                  afterBytes: 300,
                  freedBytes: 200,
                  removedFiles: 2,
                  ok: false,
                  error: `EACCES: permission denied, unlink '${profile}/Cache/a' ${SECRET_MARKER}`,
                },
              ],
              scan: mockScan(300, 2),
            }
          }
          // Residual bytes even when storage-cleanup reports ok: true -> surfaced as partialFailure.
          return {
            cleanedAt: 1_700_000_002_000,
            freedBytes: 380,
            removedFiles: 3,
            items: [
              {
                id: 'caches',
                beforeBytes: 500,
                afterBytes: 120,
                freedBytes: 380,
                removedFiles: 3,
                ok: true,
              },
            ],
            scan: mockScan(120, 1),
          }
        },
      }),
    })

    const s1 = await stubService.handle(0, 1, { action: 'storageScan' })
    const partialErr = assertNoPathOrSecretLeak(
      await stubService.handle(0, 2, {
        action: 'storageClean',
        categories: ['caches'],
        confirmed: true,
        expectedRevision: s1.revision,
        expectedBytes: 500,
        expectedFileCount: 4,
      }),
      forbidden,
    )
    assert.equal(partialErr.result.partialFailure, true)
    assert.equal(partialErr.result.items[0].ok, false)
    assert.equal(partialErr.result.items[0].errorCode, 'permission_denied')

    mode = 'residual_bytes'
    const s2 = await stubService.handle(0, 3, { action: 'storageScan' })
    const partialLeftover = assertNoPathOrSecretLeak(
      await stubService.handle(0, 4, {
        action: 'storageClean',
        categories: ['caches'],
        confirmed: true,
        expectedRevision: s2.revision,
        expectedBytes: 500,
        expectedFileCount: 4,
      }),
      forbidden,
    )
    assert.equal(partialLeftover.result.partialFailure, true)
    assert.equal(partialLeftover.result.items[0].ok, true)
    assert.equal(partialLeftover.result.items[0].partial, true)
    assert.equal(partialLeftover.result.items[0].afterBytes, 120)

    mode = 'vanished_before_clean'
    scanCount = 0
    cleanCalls = 0
    const s3 = await stubService.handle(0, 5, { action: 'storageScan' })
    await assert.rejects(
      () =>
        stubService.handle(0, 6, {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: s3.revision,
          expectedBytes: 500,
          expectedFileCount: 4,
        }),
      { name: 'PreviewError', code: 'not_found' },
    )
    assert.equal(cleanCalls, 0)

    mode = 'scan_throws'
    await assert.rejects(() => stubService.handle(0, 7, { action: 'storageScan' }), {
      name: 'PreviewError',
      code: 'request_failed',
    })

    mode = 'clean_throws'
    scanCount = 0
    const s4 = await stubService.handle(0, 8, { action: 'storageScan' })
    await assert.rejects(
      () =>
        stubService.handle(0, 9, {
          action: 'storageClean',
          categories: ['caches'],
          confirmed: true,
          expectedRevision: s4.revision,
          expectedBytes: 500,
          expectedFileCount: 4,
        }),
      { name: 'PreviewError', code: 'cleanup_failed' },
    )

    await stubService.close()
    await assert.rejects(() => stubService.handle(0, 10, { action: 'storageScan' }), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-admin.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveAdminStorage(module.AdminService)
  console.log('Live admin storage checks passed.')
}
