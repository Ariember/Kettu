// Run alone with `node native/desktop/preview/live-queueundo.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'sk-queueundo-canary-77221199'
const HEX_48 = /^[a-f0-9]{48}$/

function makePortError(PortRequestError, error) {
  if (PortRequestError) return new PortRequestError(error)
  const err = new Error(error.message)
  err.name = 'PortRequestError'
  err.code = error.code
  err.data = error.data
  return err
}

function makeQueuedPrompt(id, text, attachmentIds = [], extra = {}) {
  return {
    id,
    content: [
      { type: 'text', text },
      ...attachmentIds.map((attId) => ({
        type: 'ref',
        ref: {
          kind: 'attachment',
          attachment: {
            id: attId,
            name: `secret-${attId}.png`,
            mime: 'image/png',
            size: 128,
            path: `/Users/alice/private/${SECRET}/${attId}.png`,
          },
        },
      })),
    ],
    ...extra,
  }
}

function makeSessionView(id, queue = [], overrides = {}) {
  return {
    id,
    agentId: 'codex',
    projectPath: `/workspace/${SECRET}`,
    acpSessionId: null,
    status: 'running',
    title: 'Queued run',
    config: [],
    commands: [],
    usage: null,
    error: null,
    turnStartedAt: 1_700_000_000_000,
    turnStartUsed: null,
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_010_000,
    parentId: null,
    origin: 'user',
    subagent: null,
    routine: null,
    queue,
    queuePaused: false,
    ...overrides,
  }
}

export async function verifyLiveQueueundo(QueueundoService, PortRequestError) {
  const sessionA = 'sess-live-queue-alpha'
  const sessionB = 'sess-live-queue-beta'
  const itemOne = makeQueuedPrompt('q-item-1', `Secret user prompt ${SECRET}`, ['att-1', 'att-2'])
  const itemTwo = makeQueuedPrompt('q-item-2', `Second prompt ${SECRET}`)
  const approvalItem = makeQueuedPrompt('q-approval-1', 'Approve action', [], {
    approval: { requestId: 'req-1' },
  })

  // 1. Missing recoverySession hook refuses before any host call.
  const noHookService = new QueueundoService({
    port: {
      async request() {
        throw new Error('must not call host without recoverySession hook')
      },
    },
    sessionDirectory: new Map(),
    listed: () => true,
    session: () => sessionA,
    emit() {},
  })
  await assert.rejects(() => noHookService.handle(0, 1, { action: 'remove', entry: 'q-item-1' }), {
    name: 'PreviewError',
    code: 'session_not_started',
  })

  // Mock host & row bindings.
  let clock = 1_700_000_000_000
  const calls = []
  const emitted = []
  const rowToSession = new Map([
    [0, sessionA],
    [1, sessionB],
  ])
  const listedSessions = new Set([sessionA, sessionB])
  const summaries = new Map([
    [sessionA, { id: sessionA, archivedAt: null }],
    [sessionB, { id: sessionB, archivedAt: null }],
  ])
  const views = new Map([
    [sessionA, makeSessionView(sessionA, [itemOne, itemTwo, approvalItem])],
    [sessionB, makeSessionView(sessionB, [makeQueuedPrompt('q-beta-1', 'Beta message')])],
  ])

  let nextError = null
  let nextRestoreResult = { restored: true }
  let onUnqueueHook = null

  const service = new QueueundoService(
    {
      port: {
        async request(method, params) {
          calls.push({ method, params })
          assert.notEqual(method, 'sessions.sendNow', 'QueueundoService must never call sendNow')
          assert.notEqual(method, 'sessions.steer', 'QueueundoService must never call steer')
          if (nextError) {
            const err = nextError
            nextError = null
            throw err
          }
          if (method === 'sessions.unqueue') {
            if (onUnqueueHook) {
              const hook = onUnqueueHook
              onUnqueueHook = null
              hook()
            }
            const view = views.get(params.sessionId)
            if (view) {
              view.queue = view.queue.filter((item) => item.id !== params.itemId)
            }
            return undefined
          }
          if (method === 'sessions.restoreUnqueued') {
            return nextRestoreResult
          }
          if (method === 'sessions.discardUnqueued') {
            return undefined
          }
          throw new Error(`Unexpected host method: ${method}`)
        },
      },
      sessionDirectory: summaries,
      listed: (sid) => listedSessions.has(sid),
      session: (id) => rowToSession.get(id) ?? '',
      recoverySession: (id) => {
        const sid = rowToSession.get(id)
        return sid ? views.get(sid) : undefined
      },
      emit(id, data) {
        emitted.push({ id, data })
      },
    },
    { now: () => clock, windowMs: 8_000 },
  )

  // 2. Strict input & membership validation.
  await assert.rejects(() => service.handle(-1, 1, { action: 'remove', entry: 'q-item-1' }), {
    name: 'PreviewError',
    code: 'invalid_session_id',
  })
  await assert.rejects(() => service.handle(0, 0, { action: 'remove', entry: 'q-item-1' }), {
    name: 'PreviewError',
    code: 'invalid_token',
  })
  await assert.rejects(() => service.handle(0, 1, { action: 'sendNow', entry: 'q-item-1' }), {
    name: 'PreviewError',
    code: 'unsupported_op',
  })
  await assert.rejects(
    () =>
      service.handle(0, 1, {
        action: 'remove',
        entry: 'q-item-1',
        sessionId: sessionA,
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(() => service.handle(0, 1, { action: 'remove', entry: 'missing-id' }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  // Approval queue entries are excluded from user queue removal.
  await assert.rejects(() => service.handle(0, 1, { action: 'remove', entry: 'q-approval-1' }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  assert.equal(calls.length, 0)

  // 3. Remove with undo calls sessions.unqueue(holdForUndo: true) and leaks zero raw content/ids.
  const removed = await service.handle(0, 2, { action: 'remove', entry: 'q-item-1' })
  assert.equal(removed.kind, 'removed')
  assert.match(removed.handle, HEX_48)
  assert.equal(removed.windowMs, 8_000)
  assert.equal(removed.attachmentCount, 2)
  const serializedRemoved = JSON.stringify(removed)
  assert.ok(!serializedRemoved.includes(SECRET))
  assert.ok(!serializedRemoved.includes(sessionA))
  assert.ok(!serializedRemoved.includes('q-item-1'))
  assert.ok(!serializedRemoved.includes('att-1'))
  assert.deepEqual(calls.at(-1), {
    method: 'sessions.unqueue',
    params: { sessionId: sessionA, itemId: 'q-item-1', holdForUndo: true },
  })

  // 4. Cross-row isolation: row 1 cannot restore or discard row 0's handle.
  await assert.rejects(() => service.handle(1, 3, { action: 'restore', handle: removed.handle }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  await assert.rejects(() => service.handle(1, 4, { action: 'discard', handle: removed.handle }), {
    name: 'PreviewError',
    code: 'conflict',
  })

  // 5. Removing last remaining item supersedes earlier handle, and empty queue can still restore!
  const removedLast = await service.handle(0, 5, { action: 'remove', entry: 'q-item-2' })
  assert.equal(removedLast.kind, 'removed')
  assert.notEqual(removedLast.handle, removed.handle)
  assert.equal(removedLast.attachmentCount, 0)
  // Old handle is superseded.
  await assert.rejects(() => service.handle(0, 6, { action: 'restore', handle: removed.handle }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  // Simulate empty queue on the replica (last queued message was just removed).
  views.get(sessionA).queue = []

  // 6. Transient restore error keeps handle retryable within remaining window.
  nextError = makePortError(PortRequestError, {
    code: 'busy',
    message: `Busy with ${SECRET}`,
  })
  await assert.rejects(
    () => service.handle(0, 7, { action: 'restore', handle: removedLast.handle }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'session_busy')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )

  // Retry restore succeeds even while queue is empty!
  const restored = await service.handle(0, 8, { action: 'restore', handle: removedLast.handle })
  assert.deepEqual(restored, {
    kind: 'restored',
    handle: removedLast.handle,
    restored: true,
  })
  assert.deepEqual(calls.at(-1), {
    method: 'sessions.restoreUnqueued',
    params: { sessionId: sessionA, itemId: 'q-item-2' },
  })
  // Replay after restore is rejected.
  await assert.rejects(
    () => service.handle(0, 9, { action: 'restore', handle: removedLast.handle }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 7. Host returning { restored: false } is surfaced honestly and clears handle.
  views.get(sessionA).queue = [makeQueuedPrompt('q-item-3', 'Third item')]
  const removed3 = await service.handle(0, 10, { action: 'remove', entry: 'q-item-3' })
  nextRestoreResult = { restored: false }
  const restoreMiss = await service.handle(0, 11, { action: 'restore', handle: removed3.handle })
  assert.deepEqual(restoreMiss, {
    kind: 'restored',
    handle: removed3.handle,
    restored: false,
  })
  nextRestoreResult = { restored: true }
  await assert.rejects(
    () => service.handle(0, 12, { action: 'restore', handle: removed3.handle }),
    {
      name: 'PreviewError',
      code: 'not_found',
    },
  )

  // 8. Expiry window triggers discardUnqueued and emits expired push event.
  views.get(sessionA).queue = [makeQueuedPrompt('q-item-4', 'Fourth item')]
  const removed4 = await service.handle(0, 13, { action: 'remove', entry: 'q-item-4' })
  clock += 8_001
  await assert.rejects(
    () => service.handle(0, 14, { action: 'restore', handle: removed4.handle }),
    {
      name: 'PreviewError',
      code: 'not_found',
    },
  )
  assert.ok(
    calls.some(
      (call) =>
        call.method === 'sessions.discardUnqueued' &&
        call.params.sessionId === sessionA &&
        call.params.itemId === 'q-item-4',
    ),
  )
  assert.ok(
    emitted.some(
      (event) =>
        event.id === 0 && event.data.kind === 'expired' && event.data.handle === removed4.handle,
    ),
  )

  // 9. Explicit discard with handle & idempotent discard when already gone.
  views.get(sessionA).queue = [makeQueuedPrompt('q-item-5', 'Fifth item')]
  const removed5 = await service.handle(0, 15, { action: 'remove', entry: 'q-item-5' })
  const discarded = await service.handle(0, 16, { action: 'discard', handle: removed5.handle })
  assert.deepEqual(discarded, {
    kind: 'discarded',
    handle: removed5.handle,
    discarded: true,
  })
  const discardedAgain = await service.handle(0, 17, {
    action: 'discard',
    handle: removed5.handle,
  })
  assert.deepEqual(discardedAgain, {
    kind: 'discarded',
    handle: removed5.handle,
    discarded: false,
  })

  // 10. Row rebind during in-flight remove discards hold on old session and throws conflict.
  views.get(sessionA).queue = [makeQueuedPrompt('q-item-6', 'Sixth item')]
  onUnqueueHook = () => {
    rowToSession.set(0, sessionB)
  }
  await assert.rejects(() => service.handle(0, 18, { action: 'remove', entry: 'q-item-6' }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  assert.ok(
    calls.some(
      (call) =>
        call.method === 'sessions.discardUnqueued' &&
        call.params.sessionId === sessionA &&
        call.params.itemId === 'q-item-6',
    ),
  )
  rowToSession.set(0, sessionA)

  // 11. session.removed host event clears held undo and emits expired.
  views.get(sessionB).queue = [makeQueuedPrompt('q-beta-2', 'Beta two')]
  const removedBeta = await service.handle(1, 19, { action: 'remove', entry: 'q-beta-2' })
  service.receive({ type: 'session.removed', sessionId: sessionB })
  assert.ok(
    emitted.some(
      (event) =>
        event.id === 1 && event.data.kind === 'expired' && event.data.handle === removedBeta.handle,
    ),
  )
  await assert.rejects(
    () => service.handle(1, 20, { action: 'restore', handle: removedBeta.handle }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 12. Real timer expiry cleans up automatically (short window).
  const timerCalls = []
  const timerEmits = []
  const shortViews = new Map([
    [sessionA, makeSessionView(sessionA, [makeQueuedPrompt('q-t1', 'T1')])],
  ])
  const shortService = new QueueundoService(
    {
      port: {
        async request(method, params) {
          timerCalls.push({ method, params })
          return undefined
        },
      },
      sessionDirectory: new Map([[sessionA, { id: sessionA, archivedAt: null }]]),
      listed: () => true,
      session: () => sessionA,
      recoverySession: () => shortViews.get(sessionA),
      emit(id, data) {
        timerEmits.push({ id, data })
      },
    },
    { windowMs: 60 },
  )
  const shortRemoved = await shortService.handle(0, 1, { action: 'remove', entry: 'q-t1' })
  await new Promise((resolve) => setTimeout(resolve, 120))
  assert.ok(
    timerEmits.some(
      (event) =>
        event.id === 0 &&
        event.data.kind === 'expired' &&
        event.data.handle === shortRemoved.handle,
    ),
  )
  assert.ok(
    timerCalls.some(
      (call) =>
        call.method === 'sessions.discardUnqueued' &&
        call.params.sessionId === sessionA &&
        call.params.itemId === 'q-t1',
    ),
  )
  await shortService.close()

  // 13. Closed service rejects further calls.
  await service.close()
  await assert.rejects(() => service.handle(0, 21, { action: 'discard' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: queueundoMod }, { module: rpcMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-queueundo.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
  ])
  await verifyLiveQueueundo(queueundoMod.QueueundoService, rpcMod.PortRequestError)
  console.log('Live queueundo checks passed.')
}
