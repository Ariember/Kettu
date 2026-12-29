// Run alone with `node native/desktop/preview/live-drafts.test.mjs` or pass bundled classes.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const SECRET_SK = 'sk-proj-canarySecretToken998877665544332211'
const SECRET_PEM = '-----BEGIN RSA PRIVATE KEY-----\nabcdef\n-----END RSA PRIVATE KEY-----'

async function fileExists(filePath) {
  try {
    await stat(filePath)
    return true
  } catch (error) {
    if (error && error.code === 'ENOENT') return false
    throw error
  }
}

export async function verifyLiveDrafts({
  DraftsService,
  LiveServices,
  LiveSettings,
  PreviewError,
  DRAFTS_FILE_NAME,
  MAX_ITEM_BYTES,
  MAX_STASH_ITEMS,
}) {
  const profile = await mkdtemp(path.join(tmpdir(), 'kettu-live-drafts-'))
  const storePath = path.join(profile, DRAFTS_FILE_NAME)
  const sentinelPath = path.join(profile, 'unrelated.txt')
  await writeFile(sentinelPath, 'keep-me-intact\n', 'utf8')

  try {
    const sessionsByRow = new Map([
      [0, 'sess-alpha'],
      [1, 'sess-beta'],
      [2, 'sess-archived'],
      [3, 'sess-child'],
      [4, 'sess-fake'],
      [5, 'sess-unsynced'],
      [6, 'sess-routine'],
    ])
    const summaries = new Map([
      ['sess-alpha', { id: 'sess-alpha', agentId: 'claude-code', archivedAt: null, child: false }],
      ['sess-beta', { id: 'sess-beta', agentId: 'codex', archivedAt: null, child: false }],
      [
        'sess-archived',
        {
          id: 'sess-archived',
          agentId: 'claude-code',
          archivedAt: 1_700_000_000_000,
          child: false,
        },
      ],
      ['sess-child', { id: 'sess-child', agentId: 'claude-code', archivedAt: null, child: true }],
      ['sess-fake', { id: 'sess-fake', agentId: 'fake-agent', archivedAt: null, child: false }],
      ['sess-unsynced', { id: 'sess-unsynced', agentId: 'codex', archivedAt: null, child: false }],
      ['sess-routine', { id: 'sess-routine', agentId: 'codex', archivedAt: null, child: false }],
    ])
    const replicaViews = new Map([
      [0, { id: 'sess-alpha', agentId: 'claude-code', parentId: null, origin: 'user' }],
      [1, { id: 'sess-beta', agentId: 'codex', parentId: null, origin: 'bot_main' }],
      [2, { id: 'sess-archived', agentId: 'claude-code', parentId: null, origin: 'user' }],
      [3, { id: 'sess-child', agentId: 'claude-code', parentId: 'sess-alpha', origin: 'subagent' }],
      [4, { id: 'sess-fake', agentId: 'fake-agent', parentId: null, origin: 'user' }],
      [6, { id: 'sess-routine', agentId: 'codex', parentId: null, origin: 'routine' }],
    ])

    let restoreEnabled = true
    const restoreDisableHandlers = new Set()
    const disableRestore = async () => {
      restoreEnabled = false
      for (const fn of [...restoreDisableHandlers]) await fn()
    }

    const settingsStub = {
      snapshot: () => ({ general: { restoreLastSession: restoreEnabled } }),
      onRestoreLastSessionDisable: (fn) => {
        restoreDisableHandlers.add(fn)
        return () => restoreDisableHandlers.delete(fn)
      },
    }

    const emitted = []
    const ctx = {
      profile,
      port: {
        async request(method) {
          throw new Error(`DraftsService must not call host RPC: ${method}`)
        },
      },
      sessionDirectory: { get: (id) => summaries.get(id) },
      listed: (id) => summaries.has(id),
      session: (rowId) => {
        const id = sessionsByRow.get(rowId)
        if (!id) throw new PreviewError('session_not_started')
        return id
      },
      recoverySession: (rowId) => replicaViews.get(rowId),
      emit(id, data) {
        emitted.push({ id, data })
      },
      locale: () => 'en',
      cloud: () => false,
    }

    const service = new DraftsService(ctx, settingsStub)

    // 1. Fresh load returns empty enabled state; save -> reload across service restart restores both.
    assert.deepEqual(await service.handle(0, 1, { action: 'load' }), {
      action: 'load',
      enabled: true,
      draft: null,
      stash: [],
    })
    assert.deepEqual(
      await service.handle(0, 2, {
        action: 'save',
        draft: 'Draft for alpha',
        stash: ['Stashed note 1', 'Stashed note 2'],
      }),
      { action: 'save', saved: true },
    )
    assert.deepEqual(
      await service.handle(1, 3, {
        action: 'save',
        draft: 'Draft for beta',
        stash: ['Beta stash'],
      }),
      { action: 'save', saved: true },
    )
    await service.close()

    const restarted = new DraftsService(ctx, settingsStub)
    assert.deepEqual(await restarted.handle(0, 4, { action: 'load' }), {
      action: 'load',
      enabled: true,
      draft: 'Draft for alpha',
      stash: ['Stashed note 1', 'Stashed note 2'],
    })
    assert.deepEqual(await restarted.handle(1, 5, { action: 'load' }), {
      action: 'load',
      enabled: true,
      draft: 'Draft for beta',
      stash: ['Beta stash'],
    })

    // 2. clearDraft clears only draft while keeping manual stash; second clearDraft returns false.
    assert.deepEqual(await restarted.handle(0, 6, { action: 'clearDraft' }), {
      action: 'clearDraft',
      cleared: true,
    })
    assert.deepEqual(await restarted.handle(0, 7, { action: 'clearDraft' }), {
      action: 'clearDraft',
      cleared: false,
    })
    assert.deepEqual(await restarted.handle(0, 8, { action: 'load' }), {
      action: 'load',
      enabled: true,
      draft: null,
      stash: ['Stashed note 1', 'Stashed note 2'],
    })

    await restarted.handle(0, 801, {
      action: 'save',
      draft: 'Use [@Local]',
      stash: ['Keep [@Server]'],
      computerBindings: { '[@Local]': null, '[@Server]': 'host-1', '[@Gone]': 'host-2' },
    })
    assert.deepEqual((await restarted.handle(0, 802, { action: 'load' })).computerBindings, {
      '[@Local]': null,
      '[@Server]': 'host-1',
    })
    await restarted.handle(0, 803, { action: 'clearDraft' })
    assert.deepEqual((await restarted.handle(0, 804, { action: 'load' })).computerBindings, {
      '[@Server]': 'host-1',
    })

    // 3. Partial save + anti-resurrection: sensitive draft clears old draft, saves safe stash, never writes secret.
    await restarted.handle(0, 9, {
      action: 'save',
      draft: 'Old safe draft that must not resurrect',
      stash: ['Old stash'],
    })
    const sensitiveRes = await restarted.handle(0, 10, {
      action: 'save',
      draft: `Use token ${SECRET_SK} to auth`,
      stash: ['Safe kept stash', SECRET_PEM],
    })
    assert.deepEqual(sensitiveRes, {
      action: 'save',
      saved: false,
      skipped: 'sensitive',
    })
    const rawDisk = await readFile(storePath, 'utf8')
    assert.equal(rawDisk.includes(SECRET_SK), false, 'secret key leaked to disk')
    assert.equal(rawDisk.includes('PRIVATE KEY'), false, 'PEM leaked to disk')
    assert.equal(rawDisk.includes('Old safe draft'), false, 'old draft resurrected')
    assert.deepEqual(await restarted.handle(0, 11, { action: 'load' }), {
      action: 'load',
      enabled: true,
      draft: null,
      stash: ['Safe kept stash'],
    })

    // 4. Slash commands are skipped and clear prior draft without resurrecting it.
    await restarted.handle(0, 12, {
      action: 'save',
      draft: 'Another safe draft',
      stash: [],
    })
    assert.deepEqual(
      await restarted.handle(0, 13, {
        action: 'save',
        draft: '  /btw inspect logs',
        stash: ['/compact', 'Plain note'],
      }),
      { action: 'save', saved: false, skipped: 'command' },
    )
    assert.deepEqual(await restarted.handle(0, 14, { action: 'load' }), {
      action: 'load',
      enabled: true,
      draft: null,
      stash: ['Plain note'],
    })

    // 5. Size & count caps: >32 KiB item, >50 stash items, and >128 KiB session total keep safe items and report too_large.
    const bigItem = 'a'.repeat(MAX_ITEM_BYTES + 1)
    assert.deepEqual(
      await restarted.handle(0, 15, {
        action: 'save',
        draft: bigItem,
        stash: ['Fits fine'],
      }),
      { action: 'save', saved: false, skipped: 'too_large' },
    )
    assert.deepEqual(await restarted.handle(0, 16, { action: 'load' }), {
      action: 'load',
      enabled: true,
      draft: null,
      stash: ['Fits fine'],
    })

    const manyStash = Array.from({ length: MAX_STASH_ITEMS + 3 }, (_, i) => `item-${i}`)
    assert.deepEqual(
      await restarted.handle(0, 17, {
        action: 'save',
        draft: 'ok',
        stash: manyStash,
      }),
      { action: 'save', saved: false, skipped: 'too_large' },
    )
    const loadedMany = await restarted.handle(0, 18, { action: 'load' })
    assert.equal(loadedMany.draft, 'ok')
    assert.equal(loadedMany.stash.length, MAX_STASH_ITEMS)

    // 128 KiB per-session cap: 5 items * 30 KiB = 150 KiB -> keeps 4 (120 KiB), skips 5th.
    const chunk30k = 'x'.repeat(30 * 1024)
    assert.deepEqual(
      await restarted.handle(0, 19, {
        action: 'save',
        draft: chunk30k,
        stash: [chunk30k, chunk30k, chunk30k, chunk30k],
      }),
      { action: 'save', saved: false, skipped: 'too_large' },
    )
    const loadedCapped = await restarted.handle(0, 20, { action: 'load' })
    assert.equal(loadedCapped.draft?.length, 30 * 1024)
    assert.equal(loadedCapped.stash.length, 3)

    // 6. Isolation: rejects draft row, unsynced, archived, child, fake-agent, routine, bad fields/ops.
    await assert.rejects(() => restarted.handle(99, 21, { action: 'load' }), {
      code: 'session_not_started',
    })
    await assert.rejects(() => restarted.handle(5, 22, { action: 'load' }), {
      code: 'session_not_started',
    })
    await assert.rejects(() => restarted.handle(2, 23, { action: 'load' }), {
      code: 'session_closed',
    })
    await assert.rejects(() => restarted.handle(3, 24, { action: 'load' }), {
      code: 'operation_restricted',
    })
    await assert.rejects(() => restarted.handle(4, 25, { action: 'load' }), {
      code: 'operation_restricted',
    })
    await assert.rejects(() => restarted.handle(6, 26, { action: 'load' }), {
      code: 'operation_restricted',
    })
    await assert.rejects(
      () =>
        restarted.handle(0, 27, {
          action: 'save',
          draft: 'hi',
          stash: [],
          attachments: [{ path: '/etc/passwd' }],
        }),
      { code: 'unexpected_field' },
    )
    await assert.rejects(() => restarted.handle(0, 28, { action: 'delete' }), {
      code: 'unsupported_op',
    })
    await assert.rejects(() => restarted.handle(0, 0, { action: 'load' }), {
      code: 'invalid_token',
    })

    // 7. session.removed and archived session.summary purge persisted entries.
    restarted.receive({ type: 'session.removed', sessionId: 'sess-beta' })
    await restarted.handle(0, 29, { action: 'load' })
    const afterRemoved = JSON.parse(await readFile(storePath, 'utf8'))
    assert.equal('sess-beta' in afterRemoved.sessions, false)
    assert.equal('sess-alpha' in afterRemoved.sessions, true)

    // 8. Corrupt store file surfaces explicit error; failed async archive/remove emits safe event and blocks stale reads.
    emitted.length = 0
    await writeFile(storePath, '{corrupt json', 'utf8')
    await assert.rejects(() => restarted.handle(0, 30, { action: 'load' }), {
      code: 'request_failed',
    })
    assert.equal(await readFile(storePath, 'utf8'), '{corrupt json')

    restarted.receive({
      type: 'session.summary',
      summary: { id: 'sess-alpha', archivedAt: 1_700_000_000_000 },
    })
    // Wait for queued purgeSession to finish via serialized load (which also fails on failedSessionPurges/corrupt).
    await assert.rejects(() => restarted.handle(0, 301, { action: 'load' }), {
      code: 'request_failed',
    })
    assert.equal(emitted.length, 1)
    assert.deepEqual(emitted[0], {
      id: 0,
      data: { event: 'cleanupFailed', error: 'request_failed' },
    })
    const emittedJson = JSON.stringify(emitted)
    assert.equal(emittedJson.includes('sess-alpha'), false, 'sessionId must not leak in event')
    assert.equal(emittedJson.includes(profile), false, 'profile path must not leak in event')
    assert.equal(emittedJson.includes('corrupt'), false, 'raw body must not leak in event')

    // 9. restoreLastSession=false refuses disk read/write and purges store on committed transition.
    await disableRestore()
    assert.deepEqual(await restarted.handle(0, 31, { action: 'load' }), {
      action: 'load',
      enabled: false,
      draft: null,
      stash: [],
    })
    assert.equal(await fileExists(storePath), false, 'drafts store must be purged on disable')
    assert.equal(await readFile(sentinelPath, 'utf8'), 'keep-me-intact\n')
    assert.deepEqual(
      await restarted.handle(0, 32, { action: 'save', draft: 'Memory only', stash: ['S'] }),
      { action: 'save', saved: false, skipped: 'disabled' },
    )
    assert.deepEqual(await restarted.handle(0, 33, { action: 'clearDraft' }), {
      action: 'clearDraft',
      cleared: false,
    })
    assert.equal(await fileExists(storePath), false)

    await restarted.close()
    await assert.rejects(() => restarted.handle(0, 34, { action: 'load' }), {
      code: 'request_failed',
    })

    // 10. LiveServices: rolled-back patch keeps store, committed disable purges before lazy init,
    // disable->re-enable never resurrects, and disable-purge failure surfaces explicitly.
    const lazyProfile = await mkdtemp(path.join(tmpdir(), 'kettu-live-drafts-lazy-'))
    const lazyStore = path.join(lazyProfile, DRAFTS_FILE_NAME)
    try {
      await writeFile(
        lazyStore,
        JSON.stringify({
          version: 1,
          sessions: { 'sess-alpha': { draft: 'stale', stash: [], updatedAt: 1 } },
        }) + '\n',
        'utf8',
      )
      assert.equal(await fileExists(lazyStore), true)

      // 10a. Rolled-back settings patch must NOT purge drafts file.
      const rollbackSettings = new LiveSettings(lazyProfile, 'en')
      await rollbackSettings.load()
      rollbackSettings.bind(async () => {
        throw new Error('host apply rejected')
      })
      const rollbackServices = new LiveServices(ctx, () => {}, {
        profile: lazyProfile,
        settings: rollbackSettings,
        agentsReady: async () => {},
      })
      await assert.rejects(
        () =>
          rollbackSettings.handle(0, 1, {
            action: 'patch',
            patch: { general: { restoreLastSession: false, language: 'zh-CN' } },
          }),
        { code: 'request_failed' },
      )
      await rollbackServices.drain()
      assert.equal(
        await fileExists(lazyStore),
        true,
        'Rolled-back restoreLastSession=false patch must not purge drafts file',
      )
      await rollbackServices.close()

      // 10b. Committed disable immediately followed by re-enable purges old file first and never resurrects.
      const liveSettings = new LiveSettings(lazyProfile, 'en')
      await liveSettings.load()
      liveSettings.bind(async () => {})
      const frames = []
      const services = new LiveServices(ctx, (frame) => frames.push(frame), {
        profile: lazyProfile,
        settings: liveSettings,
        agentsReady: async () => {},
      })
      await Promise.all([
        liveSettings.handle(0, 1, {
          action: 'patch',
          patch: { general: { restoreLastSession: false } },
        }),
        liveSettings.handle(0, 2, {
          action: 'patch',
          patch: { general: { restoreLastSession: true } },
        }),
      ])
      await services.drain()
      assert.equal(
        await fileExists(lazyStore),
        false,
        'disable before re-enable must purge stale store',
      )

      // Load after re-enable must not resurrect stale text.
      frames.length = 0
      services.process({
        op: 'service',
        service: 'drafts',
        id: 0,
        token: 40,
        data: { action: 'load' },
      })
      await services.drain()
      assert.deepEqual(frames[0].data, {
        action: 'load',
        enabled: true,
        draft: null,
        stash: [],
      })

      // 10c. Cross-process failed disable-purge: Process 1 fails to purge on disable (directory obstacle),
      // Process 2 restarts from settings.json (restoreLastSession=false) with fresh in-memory state.
      // Re-enabling while obstacle persists fails visibly and keeps restoreLastSession=false; once
      // obstacle is gone (even if stale pre-disable drafts remain), false->true purges stale drafts
      // before enabling, never resurrecting them, while normal enabled saves survive subsequent restarts.
      await mkdir(lazyStore)
      await assert.rejects(
        () =>
          liveSettings.handle(0, 3, {
            action: 'patch',
            patch: { general: { restoreLastSession: false } },
          }),
        { code: 'request_failed' },
      )
      assert.equal(liveSettings.snapshot().general.restoreLastSession, false)
      await services.close()

      // Simulated Process 2 (fresh LiveSettings + LiveServices loaded from disk).
      const proc2Settings = new LiveSettings(lazyProfile, 'en')
      await proc2Settings.load()
      proc2Settings.bind(async () => {})
      assert.equal(proc2Settings.snapshot().general.restoreLastSession, false)
      const proc2Frames = []
      const proc2Services = new LiveServices(ctx, (frame) => proc2Frames.push(frame), {
        profile: lazyProfile,
        settings: proc2Settings,
        agentsReady: async () => {},
      })

      // Before re-enable, load while disabled returns enabled=false without reading disk.
      proc2Frames.length = 0
      proc2Services.process({
        op: 'service',
        service: 'drafts',
        id: 0,
        token: 40,
        data: { action: 'load' },
      })
      await proc2Services.drain()
      assert.deepEqual(proc2Frames[0].data, {
        action: 'load',
        enabled: false,
        draft: null,
        stash: [],
      })

      // Attempting false->true while obstacle still blocks purge must fail explicitly and keep restore=false,
      // and subsequent drafts load surfaces the failure without reading stale content.
      await assert.rejects(
        () =>
          proc2Settings.handle(0, 4, {
            action: 'patch',
            patch: { general: { restoreLastSession: true } },
          }),
        { code: 'request_failed' },
      )
      assert.equal(proc2Settings.snapshot().general.restoreLastSession, false)
      proc2Frames.length = 0
      proc2Services.process({
        op: 'service',
        service: 'drafts',
        id: 0,
        token: 41,
        data: { action: 'load' },
      })
      await proc2Services.drain()
      assert.equal(proc2Frames[0].error, 'request_failed')
      assert.equal(proc2Frames[0].data, undefined)

      // Replace directory obstacle with a leftover pre-disable drafts file (simulating transient IO lock cleared).
      await rm(lazyStore, { recursive: true, force: true })
      await writeFile(
        lazyStore,
        JSON.stringify({
          version: 1,
          sessions: {
            'sess-alpha': { draft: 'must-never-resurrect', stash: ['old'], updatedAt: 2 },
          },
        }) + '\n',
        'utf8',
      )

      // Now false->true purges the leftover pre-disable file BEFORE enabling restore.
      await proc2Settings.handle(0, 5, {
        action: 'patch',
        patch: { general: { restoreLastSession: true } },
      })
      assert.equal(proc2Settings.snapshot().general.restoreLastSession, true)
      assert.equal(await fileExists(lazyStore), false)

      proc2Frames.length = 0
      proc2Services.process({
        op: 'service',
        service: 'drafts',
        id: 0,
        token: 42,
        data: { action: 'load' },
      })
      await proc2Services.drain()
      assert.deepEqual(proc2Frames[0].data, {
        action: 'load',
        enabled: true,
        draft: null,
        stash: [],
      })

      // Normal save while enabled + unrelated settings patch + Process 3 restart preserves the new draft.
      proc2Frames.length = 0
      proc2Services.process({
        op: 'service',
        service: 'drafts',
        id: 0,
        token: 43,
        data: { action: 'save', draft: 'Fresh post-reenable draft', stash: ['Fresh stash'] },
      })
      await proc2Services.drain()
      assert.deepEqual(proc2Frames[0].data, { action: 'save', saved: true })
      await proc2Settings.handle(0, 6, {
        action: 'patch',
        patch: { general: { language: 'zh-CN' } },
      })
      await proc2Services.close()

      const proc3Settings = new LiveSettings(lazyProfile, 'en')
      await proc3Settings.load()
      proc3Settings.bind(async () => {})
      const proc3Frames = []
      const proc3Services = new LiveServices(ctx, (frame) => proc3Frames.push(frame), {
        profile: lazyProfile,
        settings: proc3Settings,
        agentsReady: async () => {},
      })
      proc3Services.process({
        op: 'service',
        service: 'drafts',
        id: 0,
        token: 44,
        data: { action: 'load' },
      })
      await proc3Services.drain()
      assert.deepEqual(proc3Frames[0].data, {
        action: 'load',
        enabled: true,
        draft: 'Fresh post-reenable draft',
        stash: ['Fresh stash'],
      })
      await proc3Services.close()

      // 10d. Re-verifies binding across await: switching row mid-flight rejects with conflict.
      await rm(lazyStore, { recursive: true, force: true })
      let rowZeroCalls = 0
      const racyCtx = {
        ...ctx,
        profile: lazyProfile,
        session: (rowId) => {
          if (rowId === 0) {
            rowZeroCalls += 1
            return rowZeroCalls >= 2 ? 'sess-beta' : 'sess-alpha'
          }
          return ctx.session(rowId)
        },
      }
      const racyService = new DraftsService(racyCtx, {
        snapshot: () => ({ general: { restoreLastSession: true } }),
      })
      await assert.rejects(
        () => racyService.handle(0, 1, { action: 'save', draft: 'should not land', stash: [] }),
        { code: 'conflict' },
      )
      assert.equal(await fileExists(lazyStore), false)
      await racyService.close()

      // 11. Restart recovery for quote chips and quoted manual stash.
      await rm(lazyStore, { recursive: true, force: true })
      const richCtx = { ...ctx, profile: lazyProfile }
      const richSettings = { snapshot: () => ({ general: { restoreLastSession: true } }) }
      const rich1 = new DraftsService(richCtx, richSettings)
      const sampleQuotes = [
        {
          id: 'q1',
          text: '/usr/local/bin/kettu --check\n第二行 🦊',
          start: 0,
          end: 34,
          turnNumber: 2,
        },
      ]
      const sampleQuotedStash = [
        {
          text: '',
          quotes: [{ id: 'q9', text: 'stashed quote only', turnNumber: 4 }],
        },
      ]
      assert.deepEqual(
        await rich1.handle(0, 1, {
          action: 'save',
          draft: '',
          stash: ['Plain stash'],
          quotes: sampleQuotes,
          quotedStash: sampleQuotedStash,
        }),
        { action: 'save', saved: true },
      )
      await rich1.close()

      // Restarted service restores quote-only draft and quoted stash.
      const rich2 = new DraftsService(richCtx, richSettings)
      assert.deepEqual(await rich2.handle(0, 2, { action: 'load' }), {
        action: 'load',
        enabled: true,
        draft: null,
        stash: ['Plain stash'],
        quotes: sampleQuotes,
        quotedStash: sampleQuotedStash,
      })

      // clearDraft clears active draft + quotes while preserving stash & quotedStash.
      assert.deepEqual(await rich2.handle(0, 3, { action: 'clearDraft' }), {
        action: 'clearDraft',
        cleared: true,
      })
      assert.deepEqual(await rich2.handle(0, 4, { action: 'clearDraft' }), {
        action: 'clearDraft',
        cleared: false,
      })
      assert.deepEqual(await rich2.handle(0, 5, { action: 'load' }), {
        action: 'load',
        enabled: true,
        draft: null,
        stash: ['Plain stash'],
        quotedStash: sampleQuotedStash,
      })

      // Sensitive secret in quotes/quotedStash is blocked and never resurrects earlier safe quotes.
      await rich2.handle(0, 6, {
        action: 'save',
        draft: 'Keep safe',
        stash: [],
        quotes: sampleQuotes,
      })
      assert.deepEqual(
        await rich2.handle(0, 7, {
          action: 'save',
          draft: '',
          stash: [],
          quotes: [{ id: 'q2', text: `Leaked ${SECRET_SK}` }],
          quotedStash: [{ text: 'stash', quotes: [{ id: 'q3', text: SECRET_SK }] }],
        }),
        { action: 'save', saved: false, skipped: 'sensitive' },
      )
      assert.equal(
        await fileExists(lazyStore),
        false,
        'empty store after skipping sensitive quotes',
      )
      assert.deepEqual(await rich2.handle(0, 8, { action: 'load' }), {
        action: 'load',
        enabled: true,
        draft: null,
        stash: [],
      })

      // Oversize quote (>32 KiB) is skipped with too_large; bad IDs / extra keys fail cleanly.
      assert.deepEqual(
        await rich2.handle(0, 9, {
          action: 'save',
          draft: 'ok',
          stash: [],
          quotes: [{ id: 'q_big', text: 'z'.repeat(MAX_ITEM_BYTES + 1) }],
        }),
        { action: 'save', saved: false, skipped: 'too_large' },
      )
      await assert.rejects(
        () =>
          rich2.handle(0, 10, {
            action: 'save',
            draft: '',
            stash: [],
            quotes: [{ id: 'bad id!', text: 'ok' }],
          }),
        { code: 'invalid_request' },
      )
      await assert.rejects(
        () =>
          rich2.handle(0, 11, {
            action: 'save',
            draft: '',
            stash: [],
            quotes: [{ id: 'q1', text: 'ok', extra: 1 }],
          }),
        { code: 'unexpected_field' },
      )

      // Host-held attachments persist alongside drafts, reload cleanly, and clear on clearDraft.
      const attThumb = 'data:image/png;base64,iVBORw0KGgo='
      assert.deepEqual(
        await rich2.handle(0, 12, {
          action: 'save',
          draft: '',
          stash: [],
          attachments: [
            {
              id: 'att-draft-1',
              type: 'image',
              name: 'screenshot.png',
              mimeType: 'image/png',
              size: 4096,
              thumb: attThumb,
            },
          ],
        }),
        { action: 'save', saved: true },
      )
      assert.deepEqual(await rich2.handle(0, 13, { action: 'load' }), {
        action: 'load',
        enabled: true,
        draft: null,
        stash: [],
        attachments: [
          {
            id: 'att-draft-1',
            type: 'image',
            name: 'screenshot.png',
            mimeType: 'image/png',
            size: 4096,
            thumb: attThumb,
          },
        ],
      })
      assert.deepEqual(await rich2.handle(0, 14, { action: 'clearDraft' }), {
        action: 'clearDraft',
        cleared: true,
      })
      assert.deepEqual(await rich2.handle(0, 15, { action: 'load' }), {
        action: 'load',
        enabled: true,
        draft: null,
        stash: [],
      })
      await assert.rejects(
        () =>
          rich2.handle(0, 16, {
            action: 'save',
            draft: '',
            stash: [],
            attachments: [{ id: '../bad', type: 'file', name: 'x.txt' }],
          }),
        { code: 'invalid_request' },
      )
      await rich2.close()
    } finally {
      await rm(lazyProfile, { recursive: true, force: true, maxRetries: 3 })
    }
  } finally {
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-drafts-entry-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export { DraftsService, DRAFTS_FILE_NAME, MAX_ITEM_BYTES, MAX_STASH_ITEMS } from ${JSON.stringify(path.join(import.meta.dirname, 'live-drafts.ts'))}\n` +
        `export { LiveServices } from ${JSON.stringify(path.join(import.meta.dirname, 'live-services.ts'))}\n` +
        `export { LiveSettings } from ${JSON.stringify(path.join(import.meta.dirname, 'live-settings.ts'))}\n` +
        `export { PreviewError } from ${JSON.stringify(path.join(import.meta.dirname, 'protocol.ts'))}\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveDrafts(module)
    console.log('Live drafts checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
