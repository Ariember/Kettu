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
  await assert.rejects(() => noHookService.handle(0, 2, { action: 'steer', entry: 'q-item-1' }), {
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
    [sessionA, { id: sessionA, archivedAt: null, agentId: 'codex' }],
    [sessionB, { id: sessionB, archivedAt: null, agentId: 'opencode' }],
  ])
  const views = new Map([
    [sessionA, makeSessionView(sessionA, [itemOne, itemTwo, approvalItem], { agentId: 'codex' })],
    [
      sessionB,
      makeSessionView(sessionB, [makeQueuedPrompt('q-beta-1', 'Beta message')], {
        agentId: 'opencode',
      }),
    ],
  ])
  const agentList = [
    {
      id: 'codex',
      name: 'Codex',
      capabilities: { steering: true },
      secretToken: SECRET,
    },
    {
      id: 'opencode',
      name: 'OpenCode',
      capabilities: { steering: false },
      secretToken: SECRET,
    },
  ]

  let nextError = null
  let nextRestoreResult = { restored: true }
  let onUnqueueHook = null
  let onAgentsListHook = null
  let blockSteer = null

  const service = new QueueundoService(
    {
      port: {
        async request(method, params) {
          calls.push({ method, params })
          assert.notEqual(
            method,
            'sessions.sideSteer',
            'Main queue service must stay distinct from sideagents sideSteer',
          )
          if (nextError) {
            const err = nextError
            nextError = null
            throw err
          }
          if (method === 'agents.list') {
            assert.equal(params, undefined, 'agents.list must pass explicit undefined params')
            if (onAgentsListHook) {
              const hook = onAgentsListHook
              onAgentsListHook = null
              hook()
            }
            return agentList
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
          if (method === 'sessions.steer') {
            if (blockSteer) {
              const gate = blockSteer
              blockSteer = null
              await gate
            }
            return undefined
          }
          if (method === 'sessions.sendNow') {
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
  await assert.rejects(() => service.handle(0, 1, { action: 'sideSteer', entry: 'q-item-1' }), {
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
  await assert.rejects(
    () =>
      service.handle(0, 1, {
        action: 'steer',
        entry: 'q-item-1',
        sessionId: sessionA,
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(() => service.handle(0, 1, { action: 'remove', entry: 'missing-id' }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  // Approval queue entries are excluded from user queue removal and steer.
  await assert.rejects(() => service.handle(0, 1, { action: 'remove', entry: 'q-approval-1' }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  await assert.rejects(() => service.handle(0, 1, { action: 'steer', entry: 'q-approval-1' }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  assert.equal(calls.length, 0)

  // 3. Capabilities probe returns whitelisted flags + firstSendableEntry (skipping system items).
  const kettuReminder = makeQueuedPrompt('q-kettu-1', 'Kettu reminder', [], { kettu: true })
  const childEnded = makeQueuedPrompt('q-report-1', 'Child finished', [], {
    from: { sessionId: 'child-1', title: 'Child', ended: { status: 'done', at: 1 } },
  })
  views.get(sessionA).queue = [approvalItem, kettuReminder, childEnded, itemOne, itemTwo]
  const capsA = await service.handle(0, 2, { action: 'capabilities' })
  assert.deepEqual(capsA, {
    kind: 'capabilities',
    agentId: 'codex',
    steering: true,
    canInterruptOrSteer: true,
    heldOutside: false,
    activeRunning: true,
    firstSendableEntry: 'q-item-1',
  })
  assert.ok(!JSON.stringify(capsA).includes(SECRET))

  // sendFirst rejects row drift (expectedEntry !== first sendable) and system entries.
  await assert.rejects(
    () =>
      service.handle(0, 200, {
        action: 'sendFirst',
        expectedEntry: 'q-kettu-1',
        mode: 'steer',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 201, {
        action: 'sendFirst',
        expectedEntry: 'q-item-2',
        mode: 'steer',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  // sendFirst shares in-flight with button steer and invokes sessions.steer for first sendable.
  let releaseFirstSteer
  blockSteer = new Promise((resolve) => {
    releaseFirstSteer = resolve
  })
  const firstSteerPromise = service.handle(0, 202, {
    action: 'sendFirst',
    expectedEntry: 'q-item-1',
    mode: 'steer',
  })
  await assert.rejects(() => service.handle(0, 203, { action: 'steer', entry: 'q-item-2' }), {
    name: 'PreviewError',
    code: 'session_busy',
  })
  await assert.rejects(
    () =>
      service.handle(0, 204, {
        action: 'sendFirst',
        expectedEntry: 'q-item-1',
        mode: 'steer',
      }),
    { name: 'PreviewError', code: 'session_busy' },
  )
  releaseFirstSteer()
  assert.deepEqual(await firstSteerPromise, { kind: 'steered', entry: 'q-item-1' })
  assert.deepEqual(calls.at(-1), {
    method: 'sessions.steer',
    params: { sessionId: sessionA, itemId: 'q-item-1' },
  })

  // When only non-sendable entries exist, capabilities reports null and sendFirst returns not_found.
  views.get(sessionA).queue = [approvalItem, kettuReminder, childEnded, { id: 'q-e', content: [] }]
  const capsEmptySendable = await service.handle(0, 205, { action: 'capabilities' })
  assert.equal(capsEmptySendable.firstSendableEntry, null)
  await assert.rejects(
    () =>
      service.handle(0, 206, {
        action: 'sendFirst',
        expectedEntry: 'q-kettu-1',
        mode: 'steer',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  // Restore original queue for subsequent tests.
  views.get(sessionA).queue = [itemOne, itemTwo, approvalItem]

  const capsB = await service.handle(1, 3, { action: 'capabilities' })
  assert.deepEqual(capsB, {
    kind: 'capabilities',
    agentId: 'opencode',
    steering: false,
    canInterruptOrSteer: true,
    heldOutside: false,
    activeRunning: true,
    firstSendableEntry: 'q-beta-1',
  })
  // Non-steering agent supports sendFirst with mode='sendNow' and refuses mode='steer'.
  await assert.rejects(
    () =>
      service.handle(1, 207, {
        action: 'sendFirst',
        expectedEntry: 'q-beta-1',
        mode: 'steer',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.deepEqual(
    await service.handle(1, 208, {
      action: 'sendFirst',
      expectedEntry: 'q-beta-1',
      mode: 'sendNow',
    }),
    { kind: 'sentNow', entry: 'q-beta-1' },
  )

  // 4. Remove with undo calls sessions.unqueue(holdForUndo: true) and leaks zero raw content/ids.
  const removed = await service.handle(0, 4, { action: 'remove', entry: 'q-item-1' })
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

  // 5. Explicit steer on another queued item works while an undo hold is active,
  // does NOT optimistically mutate view.queue, and does NOT cancel the prior undo window!
  let releaseSteer
  blockSteer = new Promise((resolve) => {
    releaseSteer = resolve
  })
  const steerPromise = service.handle(0, 5, { action: 'steer', entry: 'q-item-2' })
  // Concurrent steer on the same session is blocked with session_busy.
  await assert.rejects(() => service.handle(0, 6, { action: 'steer', entry: 'q-item-2' }), {
    name: 'PreviewError',
    code: 'session_busy',
  })
  releaseSteer()
  const steerResult = await steerPromise
  assert.deepEqual(steerResult, { kind: 'steered', entry: 'q-item-2' })
  assert.deepEqual(calls.at(-1), {
    method: 'sessions.steer',
    params: { sessionId: sessionA, itemId: 'q-item-2' },
  })
  // No optimistic deletion: item stays in replica queue until host patch arrives.
  assert.ok(views.get(sessionA).queue.some((item) => item.id === 'q-item-2'))

  // Steer failure maps safely without leaking secrets and STILL preserves the undo window.
  nextError = makePortError(PortRequestError, {
    code: 'busy',
    message: `Turn ended ${SECRET}`,
  })
  await assert.rejects(
    () => service.handle(0, 7, { action: 'steer', entry: 'q-item-2' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'session_busy')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )

  // Prior undo handle from step 4 is STILL intact and restorable!
  const restoredAfterSteer = await service.handle(0, 8, {
    action: 'restore',
    handle: removed.handle,
  })
  assert.deepEqual(restoredAfterSteer, {
    kind: 'restored',
    handle: removed.handle,
    restored: true,
  })

  // 6. Non-steering agent refuses sessions.steer, while explicit sendNow calls sessions.sendNow.
  const callsBeforeBeta = calls.length
  await assert.rejects(() => service.handle(1, 9, { action: 'steer', entry: 'q-beta-1' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  assert.equal(calls.length, callsBeforeBeta, 'must not call sessions.steer when steering is false')

  const sentBeta = await service.handle(1, 10, { action: 'sendNow', entry: 'q-beta-1' })
  assert.deepEqual(sentBeta, { kind: 'sentNow', entry: 'q-beta-1' })
  assert.deepEqual(calls.at(-1), {
    method: 'sessions.sendNow',
    params: { sessionId: sessionB, itemId: 'q-beta-1' },
  })

  // 7. Real eligibility guards block steer/sendNow when heldOutside, awaiting, waitingBackground,
  // unstarted subagent, empty content, or fake-agent.
  const viewA = views.get(sessionA)
  viewA.heldOutside = true
  await assert.rejects(() => service.handle(0, 11, { action: 'steer', entry: 'q-item-2' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  await assert.rejects(() => service.handle(0, 12, { action: 'sendNow', entry: 'q-item-2' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  viewA.heldOutside = false

  viewA.status = 'awaiting_permission'
  await assert.rejects(() => service.handle(0, 13, { action: 'steer', entry: 'q-item-2' }), {
    name: 'PreviewError',
    code: 'session_busy',
  })
  viewA.status = 'running'

  viewA.waitingBackground = true
  await assert.rejects(() => service.handle(0, 14, { action: 'steer', entry: 'q-item-2' }), {
    name: 'PreviewError',
    code: 'session_busy',
  })
  viewA.waitingBackground = false

  viewA.origin = 'subagent'
  viewA.turnStartedAt = null
  await assert.rejects(() => service.handle(0, 15, { action: 'steer', entry: 'q-item-2' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  viewA.origin = 'user'
  viewA.turnStartedAt = 1_700_000_000_000

  viewA.queue.push({ id: 'q-empty', content: [] })
  await assert.rejects(() => service.handle(0, 16, { action: 'steer', entry: 'q-empty' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  viewA.queue = viewA.queue.filter((item) => item.id !== 'q-empty')

  // 8. Row rebind during capability lookup aborts before calling sessions.steer.
  const rebindCallsBefore = calls.length
  service.receive({ type: 'agent.removed', agentId: 'codex' })
  onAgentsListHook = () => {
    rowToSession.set(0, sessionB)
  }
  await assert.rejects(() => service.handle(0, 17, { action: 'steer', entry: 'q-item-2' }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  assert.ok(
    !calls.slice(rebindCallsBefore).some((call) => call.method === 'sessions.steer'),
    'must not call sessions.steer after row rebind',
  )
  rowToSession.set(0, sessionA)

  // 9. agent.status & session.patches push capabilitiesChanged to watched rows.
  emitted.length = 0
  service.receive({
    type: 'agent.status',
    status: { id: 'codex', capabilities: { steering: false } },
  })
  assert.ok(emitted.some((event) => event.id === 0 && event.data.kind === 'capabilitiesChanged'))
  await assert.rejects(() => service.handle(0, 18, { action: 'steer', entry: 'q-item-2' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  service.receive({
    type: 'agent.status',
    status: { id: 'codex', capabilities: { steering: true } },
  })
  emitted.length = 0
  service.receive({
    type: 'session.patches',
    batch: {
      sessionId: sessionA,
      seq: 1,
      patches: [{ op: 'session.update', changes: { heldOutside: false } }],
    },
  })
  assert.ok(emitted.some((event) => event.id === 0 && event.data.kind === 'capabilitiesChanged'))
  emitted.length = 0
  service.receive({
    type: 'session.patches',
    batch: {
      sessionId: sessionA,
      seq: 2,
      patches: [{ op: 'session.update', changes: { queue: [] } }],
    },
  })
  assert.ok(emitted.some((event) => event.id === 0 && event.data.kind === 'capabilitiesChanged'))

  // 10. Cross-row isolation & empty-queue restore still work end-to-end.
  views.get(sessionA).queue = [itemOne, itemTwo]
  const rem1 = await service.handle(0, 19, { action: 'remove', entry: 'q-item-1' })
  await assert.rejects(() => service.handle(1, 20, { action: 'restore', handle: rem1.handle }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  await assert.rejects(() => service.handle(1, 21, { action: 'discard', handle: rem1.handle }), {
    name: 'PreviewError',
    code: 'conflict',
  })

  const remLast = await service.handle(0, 22, { action: 'remove', entry: 'q-item-2' })
  assert.notEqual(remLast.handle, rem1.handle)
  await assert.rejects(() => service.handle(0, 23, { action: 'restore', handle: rem1.handle }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  views.get(sessionA).queue = []

  // Transient restore failure stays retryable on empty queue.
  nextError = makePortError(PortRequestError, {
    code: 'busy',
    message: `Busy with ${SECRET}`,
  })
  await assert.rejects(() => service.handle(0, 24, { action: 'restore', handle: remLast.handle }), {
    name: 'PreviewError',
    code: 'session_busy',
  })
  const restoredEmpty = await service.handle(0, 25, { action: 'restore', handle: remLast.handle })
  assert.deepEqual(restoredEmpty, { kind: 'restored', handle: remLast.handle, restored: true })

  // 11. Host returning { restored: false } clears handle honestly.
  views.get(sessionA).queue = [makeQueuedPrompt('q-item-3', 'Third item')]
  const rem3 = await service.handle(0, 26, { action: 'remove', entry: 'q-item-3' })
  nextRestoreResult = { restored: false }
  const miss = await service.handle(0, 27, { action: 'restore', handle: rem3.handle })
  assert.deepEqual(miss, { kind: 'restored', handle: rem3.handle, restored: false })
  nextRestoreResult = { restored: true }

  // 12. Expiry window triggers discardUnqueued and emits expired push event.
  views.get(sessionA).queue = [makeQueuedPrompt('q-item-4', 'Fourth item')]
  const rem4 = await service.handle(0, 28, { action: 'remove', entry: 'q-item-4' })
  clock += 8_001
  await assert.rejects(() => service.handle(0, 29, { action: 'restore', handle: rem4.handle }), {
    name: 'PreviewError',
    code: 'not_found',
  })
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
        event.id === 0 && event.data.kind === 'expired' && event.data.handle === rem4.handle,
    ),
  )

  // 13. Explicit discard & row rebind during remove & session.removed cleanup.
  views.get(sessionA).queue = [makeQueuedPrompt('q-item-5', 'Fifth item')]
  const rem5 = await service.handle(0, 30, { action: 'remove', entry: 'q-item-5' })
  assert.deepEqual(await service.handle(0, 31, { action: 'discard', handle: rem5.handle }), {
    kind: 'discarded',
    handle: rem5.handle,
    discarded: true,
  })
  assert.deepEqual(await service.handle(0, 32, { action: 'discard', handle: rem5.handle }), {
    kind: 'discarded',
    handle: rem5.handle,
    discarded: false,
  })

  views.get(sessionA).queue = [makeQueuedPrompt('q-item-6', 'Sixth item')]
  onUnqueueHook = () => {
    rowToSession.set(0, sessionB)
  }
  await assert.rejects(() => service.handle(0, 33, { action: 'remove', entry: 'q-item-6' }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  rowToSession.set(0, sessionA)

  views.get(sessionB).queue = [makeQueuedPrompt('q-beta-2', 'Beta two')]
  const remBeta = await service.handle(1, 34, { action: 'remove', entry: 'q-beta-2' })
  service.receive({ type: 'session.removed', sessionId: sessionB })
  assert.ok(
    emitted.some(
      (event) =>
        event.id === 1 && event.data.kind === 'expired' && event.data.handle === remBeta.handle,
    ),
  )

  // 14. Closed service rejects further calls.
  await service.close()
  await assert.rejects(() => service.handle(0, 35, { action: 'capabilities' }), {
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
