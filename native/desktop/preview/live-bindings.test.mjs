// Run alone with `node native/desktop/preview/live-bindings.test.mjs` or pass bundled exports.
import assert from 'node:assert/strict'
import console from 'node:console'
import { realpath } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const SECRET = 'sk-bindings-canary-90210'

function makeMemoryEntry(overrides = {}) {
  return {
    kind: 'memory',
    id: 'mem-1',
    action: 'remember',
    layer: 'project',
    title: 'Keep build fast',
    status: 'proposed',
    undo: null,
    draft: {
      title: 'Keep build fast',
      description: 'Prefer targeted unit tests during parallel wiring',
      body: 'Use targeted regression tests for replica bindings.',
    },
    after: null,
    rawToken: SECRET,
    ...overrides,
  }
}

function makeToolEntry(id = 'tool-1') {
  return {
    kind: 'tool',
    id,
    title: 'Read file',
    status: 'completed',
    toolKind: 'read',
    content: [],
    locations: [],
    permission: null,
    permissionResult: null,
  }
}

function makeSessionView(project, overrides = {}) {
  return {
    id: 'sess-1',
    agentId: 'codex',
    projectPath: project,
    acpSessionId: SECRET,
    status: 'closed',
    title: 'Bindings check',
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
      fromVersion: '0.20.0',
      secretLeak: SECRET,
    },
    secretField: SECRET,
    ...overrides,
  }
}

export async function verifyLiveBindings({
  LiveClient,
  ReplicaManager,
  MessageMapper,
  diffThreadMessages,
  displayInfo,
  messageAnchor,
  parseLiveRequest,
}) {
  const project = await realpath(tmpdir())

  // 1. Live protocol service allowlist accepts the 4 new services and rejects raw RPC names.
  for (const service of ['access', 'worktrees', 'recovery', 'review']) {
    const parsed = parseLiveRequest(
      JSON.stringify({ v: 1, op: 'service', id: 0, service, token: 1, data: { action: 'list' } }),
    )
    assert.equal(parsed.op, 'service')
    assert.equal(parsed.service, service)
  }
  for (const bad of ['worktrees.inspect', 'devices.allowed', 'sessions.resumeInterrupted']) {
    assert.throws(
      () =>
        parseLiveRequest(
          JSON.stringify({ v: 1, op: 'service', id: 0, service: bad, token: 1, data: {} }),
        ),
      { name: 'PreviewError', code: 'unsupported_op' },
    )
  }

  // 2. MessageMapper projects review entries only in live mode; demo/test-host stays isolated.
  const reviewEntry = makeMemoryEntry()
  const toolEntry = makeToolEntry()
  const baseSession = makeSessionView(project)
  const threadState = {
    session: baseSession,
    order: [toolEntry.id, reviewEntry.id],
    byId: { [toolEntry.id]: toolEntry, [reviewEntry.id]: reviewEntry },
  }

  const demoMapper = new MessageMapper(project, false)
  const demoMessages = demoMapper.mapThread(threadState)
  assert.equal(demoMessages.length, 1)
  assert.equal(demoMessages[0].kind, 'tool')
  assert.equal(demoMessages[0].info?.review, undefined)

  const liveMapper = new MessageMapper(project, true)
  const liveMessages = liveMapper.mapThread(threadState)
  assert.equal(liveMessages.length, 2)
  const projectedReview = liveMessages[1]
  assert.equal(projectedReview.kind, 'tool')
  assert.equal(projectedReview.anchor, messageAnchor(baseSession.id, reviewEntry.id))
  assert.equal(projectedReview.info?.kind, 'other')
  assert.equal(projectedReview.info?.status, 'completed')
  assert.equal(projectedReview.info?.path, null)
  assert.deepEqual(projectedReview.info?.changes, [])
  assert.equal(projectedReview.info?.review?.kind, 'memory')
  assert.equal(projectedReview.info?.review?.status, 'pending')
  assert.ok(!JSON.stringify(projectedReview).includes(SECRET))

  // displayInfo & diffThreadMessages track interruption transitions.
  const infoWith = displayInfo(baseSession)
  const infoCleared = displayInfo({ ...baseSession, interrupted: null })
  assert.equal(infoWith.interruption?.at, 1_700_000_020_000)
  assert.equal(infoWith.interruption?.reason, 'update')
  assert.equal(infoCleared.interruption, undefined)
  assert.ok(!JSON.stringify(infoWith).includes(SECRET))

  const snapA = {
    info: infoWith,
    messages: liveMessages,
    running: false,
    more: false,
    queue: [],
    paused: false,
  }
  const snapB = { ...snapA, info: infoCleared }
  assert.equal(diffThreadMessages(snapA, snapA), null)
  assert.notEqual(diffThreadMessages(snapA, snapB), null)

  // 3. ReplicaManager reviewEntry and recoverySession guards.
  let openEntries = [toolEntry, reviewEntry]
  let openSession = makeSessionView(project)
  let openSeq = 1
  const emitted = []
  const replicaPort = {
    async request(method) {
      if (method === 'sessions.open' || method === 'sessions.snapshot') {
        return {
          session: openSession,
          entries: openEntries,
          older: null,
          plan: null,
          seq: openSeq,
        }
      }
      return undefined
    },
  }
  const replicas = new ReplicaManager({
    port: replicaPort,
    projectPath: null,
    live: true,
    emit: (frame) => emitted.push(frame),
    batchWindowMs: 5_000,
  })
  await replicas.attachNewSession(0, baseSession.id, { suppressInitialEmit: true })
  const reviewAnchor = messageAnchor(baseSession.id, reviewEntry.id)
  const toolAnchor = messageAnchor(baseSession.id, toolEntry.id)

  // Unpainted / suppressed replica must refuse both hooks.
  assert.equal(replicas.reviewEntry(0, baseSession.id, reviewAnchor), undefined)
  assert.equal(replicas.recoverySession(0, baseSession.id), undefined)

  // Once painted, valid review anchor and matching interruption succeed.
  replicas.setSuppressEmit(0, false)
  assert.equal(replicas.reviewEntry(0, baseSession.id, reviewAnchor)?.id, reviewEntry.id)
  assert.equal(replicas.recoverySession(0, baseSession.id)?.id, baseSession.id)

  // Rejects ordinary tool anchor, malformed anchor, and wrong row/session binding.
  assert.equal(replicas.reviewEntry(0, baseSession.id, toolAnchor), undefined)
  assert.equal(replicas.reviewEntry(0, baseSession.id, 'not-a-hex-anchor'), undefined)
  assert.equal(replicas.reviewEntry(0, 'other-session', reviewAnchor), undefined)
  assert.equal(replicas.reviewEntry(1, baseSession.id, reviewAnchor), undefined)
  assert.equal(replicas.recoverySession(0, 'other-session'), undefined)
  assert.equal(replicas.recoverySession(1, baseSession.id), undefined)

  // Unflushed patch changing interruption or review entry invalidates stale hooks.
  replicas.receivePatchBatch({
    sessionId: baseSession.id,
    seq: 2,
    patches: [
      {
        op: 'session.update',
        changes: {
          interrupted: {
            at: 1_700_000_099_999,
            reason: 'crash',
            waitingForUser: false,
            waitingBackground: false,
          },
        },
      },
    ],
  })
  assert.equal(replicas.recoverySession(0, baseSession.id), undefined)

  replicas.receivePatchBatch({
    sessionId: baseSession.id,
    seq: 3,
    patches: [
      {
        op: 'entry.update',
        id: reviewEntry.id,
        changes: { status: 'declined' },
      },
    ],
  })
  assert.equal(replicas.reviewEntry(0, baseSession.id, reviewAnchor), undefined)

  // Pending snapshot refetch (sequence gap) invalidates both hooks while in flight.
  let releaseSnapshot
  let holdSnapshot = true
  const originalRequest = replicaPort.request
  replicaPort.request = async (method, params) => {
    if (method === 'sessions.snapshot' && holdSnapshot) {
      await new Promise((resolve) => {
        releaseSnapshot = resolve
      })
    }
    return originalRequest(method, params)
  }
  replicas.receivePatchBatch({
    sessionId: baseSession.id,
    seq: 9,
    patches: [{ op: 'session.update', changes: { title: 'Gap' } }],
  })
  assert.equal(replicas.reviewEntry(0, baseSession.id, reviewAnchor), undefined)
  assert.equal(replicas.recoverySession(0, baseSession.id), undefined)
  openSeq = 9
  holdSnapshot = false
  releaseSnapshot?.()
  await new Promise((resolve) => globalThis.setTimeout(resolve, 20))

  // After snapshot recovers cleanly, both hooks work again.
  assert.equal(replicas.reviewEntry(0, baseSession.id, reviewAnchor)?.id, reviewEntry.id)
  assert.equal(replicas.recoverySession(0, baseSession.id)?.id, baseSession.id)

  // Thread reset clears entries immediately; reviewEntry must reject stale anchor.
  replicas.receivePatchBatch({
    sessionId: baseSession.id,
    seq: 10,
    patches: [{ op: 'thread.reset' }],
  })
  assert.equal(replicas.reviewEntry(0, baseSession.id, reviewAnchor), undefined)

  // Non-live ReplicaManager never exposes live hooks.
  const testReplicas = new ReplicaManager({
    port: replicaPort,
    projectPath: project,
    live: false,
    emit: () => {},
  })
  await testReplicas.attachNewSession(0, baseSession.id)
  assert.equal(testReplicas.reviewEntry(0, baseSession.id, reviewAnchor), undefined)
  assert.equal(testReplicas.recoverySession(0, baseSession.id), undefined)
  await testReplicas.close()
  await replicas.close()

  // 4. End-to-end LiveClient wiring for access, worktrees, recovery, and review.
  const clientFrames = []
  const hostCalls = []
  const savedSummary = {
    id: 'sess-live',
    agentId: 'codex',
    projectPath: project,
    title: 'Live session',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_010_000,
    permissionCount: 0,
    status: 'closed',
    origin: 'user',
    pinnedAt: null,
    archivedAt: null,
  }
  const liveMemory = makeMemoryEntry({ id: 'mem-live' })
  const liveSessionView = makeSessionView(project, { id: savedSummary.id })

  const clientPort = {
    async request(method, params) {
      hostCalls.push([method, params])
      switch (method) {
        case 'projects.list':
          return [{ name: 'proj', path: project, missing: false }]
        case 'sessions.list':
          return [savedSummary]
        case 'sessions.summary':
          return { summary: savedSummary }
        case 'sessions.open':
          return {
            session: liveSessionView,
            entries: [makeToolEntry('tool-live'), liveMemory],
            older: null,
            plan: null,
            seq: 1,
          }
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.show':
        case 'sessions.answerMemory':
        case 'sessions.dismissInterrupted':
          return undefined
        case 'sessions.resumeInterrupted':
          return { resumed: true }
        case 'devices.allowed':
          return { deviceIds: [] }
        case 'ssh.listLeases':
          return []
        case 'ssh.listForwards':
          return []
        default:
          throw new Error(`unexpected host method: ${method}`)
      }
    },
  }

  const client = new LiveClient(clientPort, (frame) => clientFrames.push(frame))
  await client.start()

  client.processLine(
    JSON.stringify({ v: 1, op: 'open', id: 0, epoch: 1, session: savedSummary.id }),
  )
  await client.drain()

  const threadFrame = clientFrames.find((f) => f.op === 'thread' && f.id === 0)
  assert.ok(threadFrame)
  assert.equal(threadFrame.info?.interruption?.at, 1_700_000_020_000)
  const reviewMsg = threadFrame.messages.find((m) => m.kind === 'tool' && m.info?.review)
  assert.ok(reviewMsg?.anchor)
  assert.ok(reviewMsg?.info?.review?.digest)

  // Never leak raw host canary through thread or service frames.
  assert.ok(!JSON.stringify(clientFrames).includes(SECRET))

  // Service: review -> resolves reviewEntry via LiveClient binding & ReplicaManager.
  client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'review',
      token: 10,
      data: {
        action: 'decide',
        anchor: reviewMsg.anchor,
        decision: 'skip',
        digest: reviewMsg.info.review.digest,
      },
    }),
  )
  // Service: recovery -> resolves recoverySession via LiveClient binding & ReplicaManager.
  client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'recovery',
      token: 11,
      data: {
        action: 'resume',
        at: 1_700_000_020_000,
        reason: 'update',
        confirmed: true,
      },
    }),
  )
  // Service: access & worktrees -> routed through LiveServices.
  client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'access',
      token: 12,
      data: { action: 'list' },
    }),
  )
  client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'worktrees',
      token: 13,
      data: { action: 'inspect' },
    }),
  )
  await client.drain()

  const serviceFrame = (token) => clientFrames.find((f) => f.op === 'service' && f.token === token)
  assert.equal(serviceFrame(10)?.data?.ok, true)
  assert.equal(serviceFrame(11)?.data?.resumed, true)
  assert.equal(serviceFrame(12)?.data?.revision, 1)
  assert.equal(serviceFrame(13)?.data?.kind, 'none')
  assert.ok(
    hostCalls.some(([m, p]) => m === 'sessions.resumeInterrupted' && p.sessionId === 'sess-live'),
  )
  assert.ok(
    hostCalls.some(
      ([m, p]) =>
        m === 'sessions.answerMemory' &&
        p.sessionId === 'sess-live' &&
        p.entryId === liveMemory.id &&
        p.decision === 'skip',
    ),
  )

  // Detaching the row revokes epoch/replica bindings for both review and recovery.
  client.processLine(JSON.stringify({ v: 1, op: 'detach', id: 0, epoch: 1 }))
  await client.drain()
  const callsBeforeDetached = hostCalls.length

  client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'review',
      token: 20,
      data: {
        action: 'decide',
        anchor: reviewMsg.anchor,
        decision: 'skip',
        digest: reviewMsg.info.review.digest,
      },
    }),
  )
  client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'recovery',
      token: 21,
      data: {
        action: 'dismiss',
        at: 1_700_000_020_000,
        reason: 'update',
      },
    }),
  )
  await client.drain()

  assert.equal(serviceFrame(20)?.error, 'not_found')
  assert.equal(serviceFrame(21)?.error, 'session_not_started')
  assert.equal(hostCalls.length, callsBeforeDetached)
  assert.ok(!JSON.stringify(clientFrames).includes(SECRET))

  await client.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [
    { module: clientMod },
    { module: replicaMod },
    { module: protoMod },
    { module: liveProtoMod },
  ] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-client.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'replica.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'live-protocol.ts'), opts),
  ])
  await verifyLiveBindings({
    LiveClient: clientMod.LiveClient,
    ReplicaManager: replicaMod.ReplicaManager,
    MessageMapper: protoMod.MessageMapper,
    diffThreadMessages: protoMod.diffThreadMessages,
    displayInfo: protoMod.displayInfo,
    messageAnchor: protoMod.messageAnchor,
    parseLiveRequest: liveProtoMod.parseLiveRequest,
  })
  console.log('Live bindings checks passed.')
}
