// Run alone with `node native/desktop/preview/live-recovery.test.mjs` or pass the bundled exports.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'sk-recovery-canary-44109'

function makeSessionView(overrides = {}) {
  return {
    id: 'sess-alpha',
    agentId: 'codex',
    projectPath: '/workspace/demo',
    acpSessionId: null,
    status: 'closed',
    title: 'Interrupted session',
    config: [],
    commands: [],
    usage: null,
    error: null,
    turnStartedAt: null,
    turnStartUsed: null,
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_010_000,
    parentId: null,
    origin: 'user',
    subagent: null,
    routine: null,
    queue: [],
    queuePaused: false,
    interrupted: {
      at: 1_700_000_020_000,
      reason: 'update',
      waitingForUser: true,
      waitingBackground: false,
      fromVersion: '0.19.1',
      secretLeak: SECRET,
    },
    secretToken: SECRET,
    ...overrides,
  }
}

function makePortError(PortRequestError, error) {
  if (PortRequestError) return new PortRequestError(error)
  const err = new Error(error.message)
  err.name = 'PortRequestError'
  err.code = error.code
  err.data = error.data
  return err
}

export async function verifyLiveRecovery(
  RecoveryService,
  projectInterruption,
  PortRequestError,
  PreviewError,
) {
  // 1. projectInterruption strict whitelist & sanitization.
  const projected = projectInterruption(makeSessionView())
  assert.deepEqual(projected, {
    at: 1_700_000_020_000,
    reason: 'update',
    waitingForUser: true,
    waitingBackground: false,
    fromVersion: '0.19.1',
  })
  assert.ok(!JSON.stringify(projected).includes(SECRET))

  // Drops unsafe fromVersion values without failing valid interruption.
  const sanitizedVersion = projectInterruption(
    makeSessionView({
      interrupted: {
        at: 1_700_000_020_001,
        reason: 'restart',
        fromVersion: `0.19.1?token=${SECRET}`,
      },
    }),
  )
  assert.deepEqual(sanitizedVersion, {
    at: 1_700_000_020_001,
    reason: 'restart',
    waitingForUser: false,
    waitingBackground: false,
  })
  assert.equal('fromVersion' in sanitizedVersion, false)

  // Rejects invalid timestamps, reasons, origins, and subagents.
  assert.equal(projectInterruption(makeSessionView({ interrupted: null })), null)
  assert.equal(
    projectInterruption(makeSessionView({ interrupted: { at: -1, reason: 'crash' } })),
    null,
  )
  assert.equal(
    projectInterruption(makeSessionView({ interrupted: { at: 12.5, reason: 'crash' } })),
    null,
  )
  assert.equal(
    projectInterruption(makeSessionView({ interrupted: { at: 100, reason: 'unknown' } })),
    null,
  )
  assert.equal(projectInterruption(makeSessionView({ origin: 'subagent' })), null)
  assert.equal(projectInterruption(makeSessionView({ origin: 'bot_work' })), null)
  assert.equal(projectInterruption(makeSessionView({ origin: 'routine' })), null)
  assert.equal(projectInterruption(makeSessionView({ parentId: 'sess-parent' })), null)

  // Minimal partial SessionView (without origin) still projects cleanly.
  assert.deepEqual(
    projectInterruption({
      interrupted: { at: 500, reason: 'crash', waitingBackground: true },
    }),
    {
      at: 500,
      reason: 'crash',
      waitingForUser: false,
      waitingBackground: true,
    },
  )

  // 2. Service setup with mocked host requester and binding maps.
  const calls = []
  const bindings = new Map([[0, 'sess-alpha']])
  const listedSet = new Set(['sess-alpha', 'sess-gone', 'sess-archived'])
  const summaries = new Map([
    [
      'sess-alpha',
      {
        id: 'sess-alpha',
        archivedAt: null,
        child: false,
      },
    ],
    [
      'sess-gone',
      {
        id: 'sess-gone',
        archivedAt: null,
        child: false,
        worktree: { branch: 'feat', path: '/tmp/wt', base: 'main', state: 'gone' },
      },
    ],
    [
      'sess-archived',
      {
        id: 'sess-archived',
        archivedAt: 1_700_000_050_000,
        child: false,
      },
    ],
  ])
  const views = new Map([[0, makeSessionView()]])

  let resumeHandler = async () => ({ resumed: true })
  let dismissHandler = async () => undefined

  const ctx = {
    session(id) {
      const key = bindings.get(id)
      if (!key) throw new PreviewError('session_not_started')
      return key
    },
    listed(sessionId) {
      return listedSet.has(sessionId)
    },
    sessionDirectory: {
      get(sessionId) {
        return summaries.get(sessionId)
      },
    },
    recoverySession(id) {
      return views.get(id)
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'sessions.resumeInterrupted') return await resumeHandler(params)
        if (method === 'sessions.dismissInterrupted') return await dismissHandler(params)
        throw new Error(`unexpected method ${method}`)
      },
    },
  }

  const service = new RecoveryService(ctx)

  // 3. Rejects invalid inputs, unexpected fields, and unconfirmed resume.
  await assert.rejects(
    () =>
      service.handle(0, 1, {
        action: 'resume',
        at: 1_700_000_020_000,
        reason: 'update',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 2, {
        action: 'resume',
        at: 1_700_000_020_000,
        reason: 'update',
        confirmed: true,
        sessionId: 'sess-spoofed',
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () => service.handle(0, 0, { action: 'dismiss', at: 1_700_000_020_000, reason: 'update' }),
    { name: 'PreviewError', code: 'invalid_token' },
  )
  await assert.rejects(
    () => service.handle(-1, 3, { action: 'dismiss', at: 1_700_000_020_000, reason: 'update' }),
    { name: 'PreviewError', code: 'invalid_session_id' },
  )
  assert.equal(calls.length, 0)

  // 4. Rejects unbound row, missing recoverySession hook, and mismatched view.id.
  await assert.rejects(
    () => service.handle(9, 4, { action: 'dismiss', at: 1_700_000_020_000, reason: 'update' }),
    { name: 'PreviewError', code: 'session_not_started' },
  )
  const serviceWithoutHook = new RecoveryService({ ...ctx, recoverySession: undefined })
  await assert.rejects(
    () =>
      serviceWithoutHook.handle(0, 5, {
        action: 'dismiss',
        at: 1_700_000_020_000,
        reason: 'update',
      }),
    { name: 'PreviewError', code: 'session_not_started' },
  )
  views.set(0, makeSessionView({ id: 'sess-other' }))
  await assert.rejects(
    () =>
      service.handle(0, 6, {
        action: 'resume',
        at: 1_700_000_020_000,
        reason: 'update',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  views.set(0, makeSessionView())
  assert.equal(calls.length, 0)

  // 5. Rejects stale interrupted.at / reason and busy sessions.
  await assert.rejects(
    () =>
      service.handle(0, 7, {
        action: 'resume',
        at: 1_700_000_099_999,
        reason: 'update',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 8, {
        action: 'dismiss',
        at: 1_700_000_020_000,
        reason: 'crash',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  views.set(0, makeSessionView({ status: 'running' }))
  await assert.rejects(
    () =>
      service.handle(0, 9, {
        action: 'resume',
        at: 1_700_000_020_000,
        reason: 'update',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'session_busy' },
  )
  views.set(0, makeSessionView())
  assert.equal(calls.length, 0)

  // 6. Gone worktree blocks resume but allows dismiss; archived blocks both.
  bindings.set(1, 'sess-gone')
  views.set(
    1,
    makeSessionView({
      id: 'sess-gone',
      interrupted: { at: 2_000, reason: 'restart' },
    }),
  )
  await assert.rejects(
    () =>
      service.handle(1, 10, {
        action: 'resume',
        at: 2_000,
        reason: 'restart',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  const goneDismiss = await service.handle(1, 11, {
    action: 'dismiss',
    at: 2_000,
    reason: 'restart',
  })
  assert.deepEqual(goneDismiss, {
    action: 'dismiss',
    at: 2_000,
    dismissed: true,
    alreadyCleared: false,
  })
  assert.deepEqual(calls.at(-1), ['sessions.dismissInterrupted', { sessionId: 'sess-gone' }])

  bindings.set(2, 'sess-archived')
  views.set(2, makeSessionView({ id: 'sess-archived' }))
  await assert.rejects(
    () =>
      service.handle(2, 12, {
        action: 'dismiss',
        at: 1_700_000_020_000,
        reason: 'update',
      }),
    { name: 'PreviewError', code: 'session_closed' },
  )

  // 7. Already-cleared interruption returns alreadyCleared without calling host RPC.
  const callsBeforeCleared = calls.length
  views.set(0, makeSessionView({ interrupted: null }))
  const clearedResume = await service.handle(0, 13, {
    action: 'resume',
    at: 1_700_000_020_000,
    reason: 'update',
    confirmed: true,
  })
  assert.deepEqual(clearedResume, {
    action: 'resume',
    at: 1_700_000_020_000,
    resumed: false,
    alreadyCleared: true,
  })
  const clearedDismiss = await service.handle(0, 14, {
    action: 'dismiss',
    at: 1_700_000_020_000,
    reason: 'update',
  })
  assert.deepEqual(clearedDismiss, {
    action: 'dismiss',
    at: 1_700_000_020_000,
    dismissed: false,
    alreadyCleared: true,
  })
  assert.equal(calls.length, callsBeforeCleared)
  views.set(0, makeSessionView())

  // 8. Concurrent duplicate call is rejected while first request is in flight.
  let releaseResume
  resumeHandler = () =>
    new Promise((resolve) => {
      releaseResume = resolve
    })
  const firstResume = service.handle(0, 15, {
    action: 'resume',
    at: 1_700_000_020_000,
    reason: 'update',
    confirmed: true,
  })
  await assert.rejects(
    () =>
      service.handle(0, 16, {
        action: 'resume',
        at: 1_700_000_020_000,
        reason: 'update',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'session_busy' },
  )
  releaseResume({ resumed: true })
  assert.deepEqual(await firstResume, {
    action: 'resume',
    at: 1_700_000_020_000,
    resumed: true,
    alreadyCleared: false,
  })
  assert.deepEqual(calls.at(-1), ['sessions.resumeInterrupted', { sessionId: 'sess-alpha' }])

  // 9. Honest `{ resumed: false }` reporting.
  resumeHandler = async () => ({ resumed: false })
  const notResumed = await service.handle(0, 17, {
    action: 'resume',
    at: 1_700_000_020_000,
    reason: 'update',
    confirmed: true,
  })
  assert.deepEqual(notResumed, {
    action: 'resume',
    at: 1_700_000_020_000,
    resumed: false,
    alreadyCleared: false,
  })

  // 10. Host errors map to safe error codes and never leak secrets.
  resumeHandler = async () => {
    throw makePortError(PortRequestError, {
      code: 'auth_required',
      message: `login expired ${SECRET}`,
    })
  }
  await assert.rejects(
    () =>
      service.handle(0, 18, {
        action: 'resume',
        at: 1_700_000_020_000,
        reason: 'update',
        confirmed: true,
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'auth_required')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )

  dismissHandler = async () => {
    throw new Error(`sqlite write failed ${SECRET}`)
  }
  await assert.rejects(
    () =>
      service.handle(0, 19, {
        action: 'dismiss',
        at: 1_700_000_020_000,
        reason: 'update',
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )

  // 11. Closed service rejects all requests.
  await service.close()
  await assert.rejects(
    () =>
      service.handle(0, 20, {
        action: 'dismiss',
        at: 1_700_000_020_000,
        reason: 'update',
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )

  // 12. Non-destructive returned drafts (sessions.previewReturned / sessions.dismissReturned).
  await verifyReturnedDrafts(RecoveryService, PortRequestError, PreviewError)
}

export async function verifyReturnedDrafts(RecoveryService, PortRequestError, PreviewError) {
  const RAW_KEY_1 = 'host-key-opaque-alpha-1'
  const RAW_KEY_2 = 'host-key-opaque-alpha-2'
  const RAW_KEY_3 = 'host-key-opaque-alpha-3'
  const RAW_KEY_DRAFT = 'host-key-opaque-draft-1'
  const API_SECRET = 'sk-proj-1234567890abcdefghijklmnop'

  const calls = []
  const emitted = []
  const bindings = new Map([[0, 'sess-alpha']])
  const rowKeys = new Map([[0, 'sess-alpha']])
  const listedSet = new Set(['sess-alpha'])
  const summaries = new Map([['sess-alpha', { id: 'sess-alpha', archivedAt: null, child: false }]])
  const views = new Map([[0, makeSessionView()]])

  let previewHandler = async ({ sessionId }) => {
    if (sessionId === null) {
      return {
        drafts: [{ key: RAW_KEY_DRAFT, at: 5000, text: '/plan new project task' }],
        more: false,
      }
    }
    return {
      drafts: [
        { key: RAW_KEY_1, at: 1000, text: '/review src/main.rs' },
        { key: RAW_KEY_2, at: 1001, text: null },
        { key: RAW_KEY_3, at: 1002, text: `Authorization: Bearer ${API_SECRET}` },
        { key: 'host-key-nul', at: 1003, text: 'bad\0text' },
        { key: 'host-key-huge', at: 1004, text: 'x'.repeat(65_537) },
        { key: 'bad.key.with.dots', at: 1005, text: 'dropped invalid key' },
        { key: 'k'.repeat(65), at: 1006, text: 'dropped overlong key' },
        { key: 'bad/key', at: 1007, text: 'dropped slash key' },
        { key: '中文key', at: 1008, text: 'dropped non-ascii key' },
      ],
      more: true,
    }
  }
  let dismissReturnedHandler = async () => ({ dismissed: true })

  const ctx = {
    session(id) {
      const key = bindings.get(id)
      if (!key) throw new PreviewError('session_not_started')
      return key
    },
    listed(sessionId) {
      return listedSet.has(sessionId)
    },
    sessionDirectory: {
      get(sessionId) {
        return summaries.get(sessionId)
      },
      rowKey(id) {
        return rowKeys.get(id)
      },
    },
    recoverySession(id) {
      return views.get(id)
    },
    emit(id, data) {
      emitted.push({ id, data })
    },
    port: {
      async request(method, params) {
        assert.notEqual(method, 'sessions.takeReturned', 'must never call sessions.takeReturned')
        calls.push([method, params])
        if (method === 'sessions.previewReturned') return await previewHandler(params)
        if (method === 'sessions.dismissReturned') return await dismissReturnedHandler(params)
        throw new Error(`unexpected method ${method}`)
      },
    },
  }

  const service = new RecoveryService(ctx)

  // A. Session-scoped read-only preview projects text, unsupported, and sensitive items safely.
  const preview = await service.handle(0, 101, { action: 'returnedPreview', scope: 'session' })
  assert.equal(preview.action, 'returnedPreview')
  assert.equal(preview.scope, 'session')
  assert.equal(preview.supported, true)
  assert.equal(preview.more, true)
  assert.equal(preview.drafts.length, 5)
  assert.equal(preview.drafts[0].kind, 'text')
  assert.equal(preview.drafts[0].text, '/review src/main.rs')
  assert.equal(preview.drafts[1].kind, 'unsupported')
  assert.equal(preview.drafts[1].text, null)
  assert.equal(preview.drafts[2].kind, 'sensitive')
  assert.equal(preview.drafts[2].text, null)
  assert.equal(preview.drafts[3].kind, 'unsupported')
  assert.equal(preview.drafts[3].text, null)
  assert.equal(preview.drafts[4].kind, 'unsupported')
  assert.equal(preview.drafts[4].text, null)

  // Raw host keys and secrets must never cross the wire.
  const serialized = JSON.stringify(preview)
  assert.ok(!serialized.includes(RAW_KEY_1))
  assert.ok(!serialized.includes(RAW_KEY_2))
  assert.ok(!serialized.includes(RAW_KEY_3))
  assert.ok(!serialized.includes(API_SECRET))
  assert.deepEqual(calls.at(-1), ['sessions.previewReturned', { sessionId: 'sess-alpha' }])

  // B. Draft scope rejected on bound session row, allowed on unbound draft row (sessionId: null).
  await assert.rejects(
    () => service.handle(0, 102, { action: 'returnedPreview', scope: 'draft' }),
    {
      name: 'PreviewError',
      code: 'conflict',
    },
  )
  // Unopened real session tracked in rowKeys also rejects draft scope.
  rowKeys.set(3, 'sess-alpha')
  await assert.rejects(
    () => service.handle(3, 103, { action: 'returnedPreview', scope: 'draft' }),
    {
      name: 'PreviewError',
      code: 'conflict',
    },
  )
  rowKeys.delete(3)

  const draftPreview = await service.handle(3, 104, { action: 'returnedPreview', scope: 'draft' })
  assert.equal(draftPreview.scope, 'draft')
  assert.equal(draftPreview.supported, true)
  assert.equal(draftPreview.drafts.length, 1)
  assert.equal(draftPreview.drafts[0].kind, 'text')
  assert.equal(draftPreview.drafts[0].text, '/plan new project task')
  assert.ok(!JSON.stringify(draftPreview).includes(RAW_KEY_DRAFT))
  assert.deepEqual(calls.at(-1), ['sessions.previewReturned', { sessionId: null }])

  // C. Dismiss guards: requires confirmed: true, rejects unsupported/sensitive/stale revision/at.
  const textHandle = preview.drafts[0].handle
  const unsupportedHandle = preview.drafts[1].handle
  const sensitiveHandle = preview.drafts[2].handle
  const callsBeforeRejects = calls.length

  await assert.rejects(
    () =>
      service.handle(0, 105, {
        action: 'returnedDismiss',
        scope: 'session',
        handle: textHandle,
        at: 1000,
        revision: preview.revision,
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 106, {
        action: 'returnedDismiss',
        scope: 'session',
        handle: unsupportedHandle,
        at: 1001,
        revision: preview.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 107, {
        action: 'returnedDismiss',
        scope: 'session',
        handle: sensitiveHandle,
        at: 1002,
        revision: preview.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 108, {
        action: 'returnedDismiss',
        scope: 'session',
        handle: textHandle,
        at: 1000,
        revision: preview.revision + 99,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 109, {
        action: 'returnedDismiss',
        scope: 'session',
        handle: textHandle,
        at: 9999,
        revision: preview.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(calls.length, callsBeforeRejects)

  // D. Event invalidation emits safe notice only to matching row and invalidates stale dismiss.
  emitted.length = 0
  service.receive({
    type: 'session.returnedCleared',
    sessionId: 'sess-alpha',
    text: `secret ${API_SECRET}`,
    attachmentIds: ['att-1'],
  })
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0], {
    id: 0,
    data: { event: 'returnedChanged', scope: 'session' },
  })
  assert.ok(!JSON.stringify(emitted).includes(API_SECRET))

  // Stale snapshot after event invalidation cannot dismiss until re-previewed.
  await assert.rejects(
    () =>
      service.handle(0, 110, {
        action: 'returnedDismiss',
        scope: 'session',
        handle: textHandle,
        at: 1000,
        revision: preview.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Draft event invalidates only draft row (id: 3).
  emitted.length = 0
  service.receive({ type: 'session.returned', sessionId: null })
  assert.deepEqual(emitted, [{ id: 3, data: { event: 'returnedChanged', scope: 'draft' } }])

  // E. Re-preview + confirmed dismiss translates opaque handle to host key and blocks duplicates.
  const fresh = await service.handle(0, 111, { action: 'returnedPreview', scope: 'session' })
  assert.equal(fresh.drafts[0].handle, textHandle)

  let releaseDismiss
  dismissReturnedHandler = () =>
    new Promise((resolve) => {
      releaseDismiss = resolve
    })
  const firstDismiss = service.handle(0, 112, {
    action: 'returnedDismiss',
    scope: 'session',
    handle: textHandle,
    at: 1000,
    revision: fresh.revision,
    confirmed: true,
  })
  await assert.rejects(
    () =>
      service.handle(0, 113, {
        action: 'returnedDismiss',
        scope: 'session',
        handle: textHandle,
        at: 1000,
        revision: fresh.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'session_busy' },
  )
  releaseDismiss({ dismissed: true })
  assert.deepEqual(await firstDismiss, {
    action: 'returnedDismiss',
    scope: 'session',
    handle: textHandle,
    at: 1000,
    dismissed: true,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.dismissReturned',
    { sessionId: 'sess-alpha', key: RAW_KEY_1 },
  ])

  // Repeat dismiss of already-removed handle fails closed.
  await assert.rejects(
    () =>
      service.handle(0, 114, {
        action: 'returnedDismiss',
        scope: 'session',
        handle: textHandle,
        at: 1000,
        revision: fresh.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // F. Host returning `{ dismissed: false }` is reported honestly and marks snapshot stale.
  const draftFresh = await service.handle(3, 115, { action: 'returnedPreview', scope: 'draft' })
  dismissReturnedHandler = async () => ({ dismissed: false })
  const notDismissed = await service.handle(3, 116, {
    action: 'returnedDismiss',
    scope: 'draft',
    handle: draftFresh.drafts[0].handle,
    at: 5000,
    revision: draftFresh.revision,
    confirmed: true,
  })
  assert.equal(notDismissed.dismissed, false)

  // G. Real transient error on preview is surfaced cleanly without faking empty success.
  previewHandler = async () => {
    throw new Error(`disk io failure ${SECRET}`)
  }
  await assert.rejects(
    () => service.handle(0, 117, { action: 'returnedPreview', scope: 'session' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )

  // H. Cap at 8 drafts and force `more: true` when host exceeds 8.
  previewHandler = async () => ({
    drafts: Array.from({ length: 10 }, (_, idx) => ({
      key: `k-${idx}`,
      at: 2000 + idx,
      text: `message ${idx}`,
    })),
    more: false,
  })
  const capped = await service.handle(0, 118, { action: 'returnedPreview', scope: 'session' })
  assert.equal(capped.drafts.length, 8)
  assert.equal(capped.more, true)

  // I. Old host (`unknown_method`) degrades cleanly with `supported: false` and stops calling host.
  const oldHostCalls = []
  const oldService = new RecoveryService({
    ...ctx,
    port: {
      async request(method, params) {
        oldHostCalls.push([method, params])
        throw makePortError(PortRequestError, {
          code: 'unknown_method',
          message: `unknown method ${method}`,
        })
      },
    },
  })
  const unsupported1 = await oldService.handle(0, 119, {
    action: 'returnedPreview',
    scope: 'session',
  })
  assert.equal(unsupported1.supported, false)
  assert.deepEqual(unsupported1.drafts, [])
  assert.equal(unsupported1.more, false)
  assert.equal(oldHostCalls.length, 1)

  const unsupported2 = await oldService.handle(0, 120, {
    action: 'returnedPreview',
    scope: 'session',
  })
  assert.equal(unsupported2.supported, false)
  assert.equal(oldHostCalls.length, 1)

  await assert.rejects(
    () =>
      oldService.handle(0, 121, {
        action: 'returnedDismiss',
        scope: 'session',
        handle: 'rd_1',
        at: 1000,
        revision: unsupported1.revision,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // J. Real failures from ctx.session(id) must NEVER be treated as an unbound draft.
  let sessionFailure = null
  const failingCtx = {
    ...ctx,
    session(id) {
      if (sessionFailure) throw sessionFailure
      return ctx.session(id)
    },
  }
  const failingService = new RecoveryService(failingCtx)
  const callsBeforeSessionFail = calls.length
  sessionFailure = new Error(`internal binding error ${SECRET}`)
  await assert.rejects(
    () => failingService.handle(4, 122, { action: 'returnedPreview', scope: 'draft' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  sessionFailure = new PreviewError('invalid_session_id')
  await assert.rejects(
    () => failingService.handle(4, 123, { action: 'returnedPreview', scope: 'draft' }),
    { name: 'PreviewError', code: 'invalid_session_id' },
  )
  assert.equal(calls.length, callsBeforeSessionFail)

  // Tracked draft row stops receiving draft invalidation if ctx.session(id) starts failing.
  sessionFailure = null
  await failingService.handle(4, 124, { action: 'returnedPreview', scope: 'draft' })
  sessionFailure = new Error(`corrupt row map ${SECRET}`)
  emitted.length = 0
  failingService.receive({ type: 'session.returned', sessionId: null })
  assert.equal(emitted.length, 0)
  await failingService.close()

  await oldService.close()
  await service.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: recMod }, { module: rpcMod }, { module: protoMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-recovery.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), opts),
  ])
  await verifyLiveRecovery(
    recMod.RecoveryService,
    recMod.projectInterruption,
    rpcMod.PortRequestError,
    protoMod.PreviewError,
  )
  console.log('Live recovery checks passed.')
}
