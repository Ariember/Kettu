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
