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
  parseAdapterRequest,
  parseLiveRequest,
}) {
  const project = await realpath(tmpdir())

  // 1. Live protocol service allowlist accepts the new services and rejects raw RPC names.
  for (const service of [
    'access',
    'worktrees',
    'recovery',
    'review',
    'handoff',
    'turnundo',
    'sideagents',
    'admin',
    'commands',
    'rewind',
    'queueundo',
    'board',
  ]) {
    const parsed = parseLiveRequest(
      JSON.stringify({ v: 1, op: 'service', id: 0, service, token: 1, data: { action: 'list' } }),
    )
    assert.equal(parsed.op, 'service')
    assert.equal(parsed.service, service)
  }
  for (const bad of [
    'worktrees.inspect',
    'devices.allowed',
    'sessions.resumeInterrupted',
    'sessions.undoTurn',
    'sessions.switchAgent',
    'sessions.sideAgents',
    'commands.list',
    'admin.reset',
    'sessions.rewind',
    'sessions.restoreUnqueued',
    'sessions.taskLog',
    'sessions.taskOutput',
    'sessions.stopTask',
  ]) {
    assert.throws(
      () =>
        parseLiveRequest(
          JSON.stringify({ v: 1, op: 'service', id: 0, service: bad, token: 1, data: {} }),
        ),
      { name: 'PreviewError', code: 'unsupported_op' },
    )
  }

  // 1b. sideask allows optional non-empty non-fake agent only in live mode; fake/test-host rejects it.
  const liveSideNoAgent = parseLiveRequest(
    JSON.stringify({ v: 1, op: 'sideask', id: 0, token: 1, question: 'Explain diff?' }),
  )
  assert.equal(liveSideNoAgent.op, 'sideask')
  assert.equal('agent' in liveSideNoAgent, false)

  const side = {
    v: 1,
    op: 'sideask',
    id: 0,
    token: 7,
    question: 'Explain the failure',
    model: 'model-a',
    effort: 'high',
    fast: false,
    mode: 'steer',
  }
  assert.deepEqual(parseLiveRequest(JSON.stringify(side)), side)
  for (const patch of [{ model: ' ' }, { effort: 'x'.repeat(65) }, { fast: 1 }, { mode: 'send' }]) {
    assert.throws(() => parseLiveRequest(JSON.stringify({ ...side, ...patch })), /invalid_request/)
  }

  const liveSideWithAgent = parseLiveRequest(
    JSON.stringify({
      v: 1,
      op: 'sideask',
      id: 0,
      token: 2,
      question: 'Explain diff?',
      agent: 'claude-code',
    }),
  )
  assert.equal(liveSideWithAgent.op, 'sideask')
  assert.equal(liveSideWithAgent.agent, 'claude-code')

  const liveSideCustomAgent = parseLiveRequest(
    JSON.stringify({
      v: 1,
      op: 'sideask',
      id: 0,
      token: 3,
      question: 'Explain diff?',
      agent: 'claude-code~work',
    }),
  )
  assert.equal(liveSideCustomAgent.agent, 'claude-code~work')

  for (const badAgent of ['', '   ', ' claude-code ', 'fake-agent', 'not-a-harness', null, 42]) {
    assert.throws(
      () =>
        parseLiveRequest(
          JSON.stringify({
            v: 1,
            op: 'sideask',
            id: 0,
            token: 4,
            question: 'Explain diff?',
            agent: badAgent,
          }),
        ),
      { name: 'PreviewError', code: 'invalid_request' },
    )
  }

  const fakeSideWithAgent = parseAdapterRequest(
    JSON.stringify({
      v: 1,
      op: 'sideask',
      id: 0,
      token: 5,
      question: 'Explain diff?',
      agent: 'claude-code',
    }),
  )
  assert.equal(fakeSideWithAgent.ok, false)
  assert.equal(fakeSideWithAgent.error, 'unexpected_field')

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
  // Service: board -> resolves recoverySession via LiveClient binding & ReplicaManager.
  client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'board',
      token: 14,
      data: { action: 'list' },
    }),
  )
  await client.drain()

  const serviceFrame = (token) => clientFrames.find((f) => f.op === 'service' && f.token === token)
  assert.equal(serviceFrame(10)?.data?.ok, true)
  assert.equal(serviceFrame(11)?.data?.resumed, true)
  assert.equal(serviceFrame(12)?.data?.revision, 1)
  assert.equal(serviceFrame(13)?.data?.kind, 'none')
  assert.deepEqual(serviceFrame(14)?.data, {
    action: 'list',
    tasks: [],
    totalTasks: 0,
    truncated: false,
  })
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
  client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'board',
      token: 22,
      data: { action: 'list' },
    }),
  )
  await client.drain()

  assert.equal(serviceFrame(20)?.error, 'not_found')
  assert.equal(serviceFrame(21)?.error, 'session_not_started')
  assert.equal(serviceFrame(22)?.error, 'session_not_started')
  assert.equal(hostCalls.length, callsBeforeDetached)
  assert.ok(!JSON.stringify(clientFrames).includes(SECRET))

  await client.close()

  // 5. ReplicaManager turnTools strict turn boundary, trailing tools, truncation, staleness & handoff checks.
  const makeEditTool = (id, file, oldText, newText, extra = {}) => ({
    kind: 'tool',
    id,
    title: `Edit ${file}`,
    status: 'completed',
    toolKind: 'edit',
    content: [{ type: 'diff', path: path.join(project, file), oldText, newText }],
    locations: [{ path: path.join(project, file) }],
    permission: null,
    permissionResult: null,
    ...extra,
  })
  const makeUser = (id, text) => ({
    kind: 'user',
    id,
    content: [{ type: 'text', text }],
  })
  const makeAgent = (id, markdown, streaming = false) => ({
    kind: 'agent',
    id,
    markdown,
    attachments: [],
    streaming,
  })

  const u1 = makeUser('u-1', 'Fix alpha')
  const t1Read = makeToolEntry('t-read-1')
  const t1EditA = makeEditTool('t-edit-1a', 'a.ts', 'old1\n', 'new1\n')
  const a1First = makeAgent('a-1-mid', 'Working on it')
  const t1EditB = makeEditTool('t-edit-1b', 'b.ts', 'old2\n', 'new2\n')
  const a1Close = makeAgent('a-1-end', 'Updated a.ts and b.ts')
  const t1Tail = makeEditTool('t-edit-1c', 'c.ts', null, 'created\n')
  const u2 = makeUser('u-2', 'Now fix delta')
  const t2Edit = makeEditTool('t-edit-2', 'd.ts', 'd1\n', 'd2\n')
  const a2Close = makeAgent('a-2-end', 'Updated d.ts')

  let turnOlder = null
  let turnSeq = 1
  let turnSession = makeSessionView(project, {
    id: 'sess-turns',
    status: 'ready',
    interrupted: null,
  })
  let turnEntries = [u1, t1Read, t1EditA, a1First, t1EditB, a1Close, t1Tail, u2, t2Edit, a2Close]
  const turnPermissionCalls = []
  const turnPort = {
    async request(method, params) {
      if (method === 'sessions.open' || method === 'sessions.snapshot') {
        return {
          session: turnSession,
          entries: turnEntries,
          older: turnOlder,
          plan: null,
          seq: turnSeq,
        }
      }
      if (method === 'permissions.respond') {
        turnPermissionCalls.push(params)
      }
      return undefined
    },
  }

  const turnReplicas = new ReplicaManager({
    port: turnPort,
    projectPath: null,
    live: true,
    emit: () => {},
    batchWindowMs: 5_000,
  })
  await turnReplicas.attachNewSession(0, turnSession.id)

  const a1MidAnchor = messageAnchor(turnSession.id, a1First.id)
  const a1CloseAnchor = messageAnchor(turnSession.id, a1Close.id)
  const a2CloseAnchor = messageAnchor(turnSession.id, a2Close.id)
  const t1EditAnchor = messageAnchor(turnSession.id, t1EditA.id)

  // Turn 1 includes edits before AND trailing tool after closing assistant, excludes read tool & Turn 2 edits.
  assert.deepEqual(turnReplicas.turnTools(0, turnSession.id, a1CloseAnchor), {
    sessionId: turnSession.id,
    toolIds: [t1EditA.id, t1EditB.id, t1Tail.id],
  })
  // Non-closing mid-turn assistant anchor must be rejected.
  assert.equal(turnReplicas.turnTools(0, turnSession.id, a1MidAnchor), undefined)
  // Tool anchor is not an assistant anchor.
  assert.equal(turnReplicas.turnTools(0, turnSession.id, t1EditAnchor), undefined)
  // Turn 2 is strictly isolated from Turn 1.
  assert.deepEqual(turnReplicas.turnTools(0, turnSession.id, a2CloseAnchor), {
    sessionId: turnSession.id,
    toolIds: [t2Edit.id],
  })

  // Unflushed patch adding a new edit tool to Turn 2 invalidates stale turnTools.
  turnReplicas.receivePatchBatch({
    sessionId: turnSession.id,
    seq: 2,
    patches: [{ op: 'entry.add', entry: makeEditTool('t-edit-2-unflushed', 'e.ts', 'x\n', 'y\n') }],
  })
  assert.equal(turnReplicas.turnTools(0, turnSession.id, a2CloseAnchor), undefined)

  // Truncated page boundary (older !== null with no preceding user before turn 1) rejects Turn 1, allows Turn 2.
  turnOlder = 10
  turnEntries = [t1EditA, a1Close, u2, t2Edit, a2Close]
  turnSeq = 1
  await turnReplicas.attachNewSession(1, turnSession.id)
  assert.equal(turnReplicas.turnTools(1, turnSession.id, a1CloseAnchor), undefined)
  assert.deepEqual(turnReplicas.turnTools(1, turnSession.id, a2CloseAnchor), {
    sessionId: turnSession.id,
    toolIds: [t2Edit.id],
  })

  // Handoff contract: changing non-fake agentId on the same session keeps open replica & permission checks working,
  // while switching to fake-agent is rejected by liveSlot.
  const permEntry = {
    kind: 'tool',
    id: 'perm-after-handoff',
    title: 'Run check',
    status: 'pending',
    toolKind: 'execute',
    content: [],
    locations: [],
    permissionResult: null,
    permission: {
      requestId: 'req-handoff-1',
      options: [{ id: 'allow', name: 'Allow', kind: 'allow_once' }],
    },
  }
  const handoffEmitted = []
  turnOlder = null
  turnEntries = [u2, t2Edit, a2Close, permEntry]
  turnSeq = 1
  const handoffReplicas = new ReplicaManager({
    port: turnPort,
    projectPath: null,
    live: true,
    emit: (frame) => handoffEmitted.push(frame),
    batchWindowMs: 5_000,
  })
  await handoffReplicas.attachNewSession(0, turnSession.id)
  // Valid handoff patch: codex -> claude-code (same sessionId).
  handoffReplicas.receivePatchBatch({
    sessionId: turnSession.id,
    seq: 2,
    patches: [{ op: 'session.update', changes: { agentId: 'claude-code', status: 'ready' } }],
  })
  assert.equal(handoffReplicas.activeOptions(0)?.agentId, 'claude-code')
  assert.equal(handoffReplicas.forkReplyEntry(0, turnSession.id, a2CloseAnchor), a2Close.id)

  const latestThread = handoffEmitted.filter((f) => f.op === 'thread').at(-1)
  const permCard = latestThread?.messages.find(
    (m) => m.kind === 'permission' && m.request === 'req-handoff-1',
  )
  assert.ok(permCard?.binding)
  await handoffReplicas.respondPermission(0, permEntry.id, {
    request: 'req-handoff-1',
    option: 'allow',
    binding: permCard.binding,
  })
  assert.equal(turnPermissionCalls.length, 1)
  assert.equal(turnPermissionCalls[0].sessionId, turnSession.id)

  // Corrupted/fake agentId in live mode must be refused by liveSlot hooks.
  handoffReplicas.receivePatchBatch({
    sessionId: turnSession.id,
    seq: 3,
    patches: [{ op: 'session.update', changes: { agentId: 'fake-agent', status: 'ready' } }],
  })
  assert.equal(handoffReplicas.turnTools(0, turnSession.id, a2CloseAnchor), undefined)
  assert.equal(handoffReplicas.recoverySession(0, turnSession.id), undefined)

  await handoffReplicas.close()
  await turnReplicas.close()

  // 6. End-to-end LiveClient wiring for handoff, turnundo, and sideagents without leaking raw toolIds.
  const b7Frames = []
  const b7Calls = []
  const b7Summary = {
    id: 'sess-b7',
    agentId: 'codex',
    projectPath: project,
    title: 'Batch 7 session',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_010_000,
    permissionCount: 0,
    status: 'ready',
    origin: 'user',
    pinnedAt: null,
    archivedAt: null,
  }
  const b7ToolId = `secret-tool-id-${SECRET}`
  const b7Edit = makeEditTool(b7ToolId, 'src/demo.ts', 'before\n', 'after\n')
  const b7Reply = makeAgent('a-b7', 'Edited src/demo.ts')
  const b7View = makeSessionView(project, {
    id: b7Summary.id,
    status: 'ready',
    interrupted: null,
    sideChat: { route: 'fork', entries: [], queue: [] },
  })
  const b7Port = {
    async request(method, params) {
      b7Calls.push([method, params])
      switch (method) {
        case 'projects.list':
          return [{ name: 'proj', path: project, missing: false }]
        case 'sessions.list':
          return [b7Summary]
        case 'sessions.open':
          return {
            session: b7View,
            entries: [makeUser('u-b7', 'Edit file'), b7Edit, b7Reply],
            older: null,
            plan: null,
            seq: 1,
          }
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.show':
          return undefined
        case 'sessions.previewUndoTurn':
          return {
            fingerprint: 'a'.repeat(64),
            fileDigests: [{ path: 'src/demo.ts', exists: true, sha256: 'b'.repeat(64), size: 6 }],
            affectedFiles: [
              {
                path: 'src/demo.ts',
                displayPath: 'src/demo.ts',
                action: 'revert',
                status: 'ready',
                beforeText: 'after\n',
                afterText: 'before\n',
                editCount: 1,
              },
            ],
            conflicts: [],
            canApply: true,
            alreadyUndone: false,
          }
        case 'sessions.sideAgents':
          return { agents: [{ agentId: 'claude-code', name: 'Claude Code' }] }
        case 'sessions.runningWork':
          return { running: false, subagents: 0, background: 0 }
        case 'sessions.branches':
          return { current: 'main', branches: [] }
        case 'sessions.delegateAgents':
          return { canDelegate: false, reason: 'unsupported', agents: [] }
        case 'agents.list':
          return [
            { id: 'codex', name: 'Codex', harnessName: 'Codex', state: 'ready' },
            { id: 'claude-code', name: 'Claude Code', harnessName: 'Claude Code', state: 'ready' },
          ]
        default:
          throw new Error(`unexpected host method: ${method}`)
      }
    },
  }
  const b7Client = new LiveClient(b7Port, (frame) => b7Frames.push(frame))
  await b7Client.start()
  b7Client.processLine(JSON.stringify({ v: 1, op: 'open', id: 0, epoch: 1, session: b7Summary.id }))
  await b7Client.drain()

  const b7ReplyAnchor = messageAnchor(b7Summary.id, b7Reply.id)
  b7Client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'turnundo',
      token: 30,
      data: { action: 'preview', anchor: b7ReplyAnchor },
    }),
  )
  b7Client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'sideagents',
      token: 31,
      data: { action: 'list' },
    }),
  )
  b7Client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      id: 0,
      service: 'handoff',
      token: 32,
      data: { action: 'inspect' },
    }),
  )
  await b7Client.drain()

  const b7Service = (token) => b7Frames.find((f) => f.op === 'service' && f.token === token)
  assert.equal(b7Service(30)?.data?.kind, 'preview')
  assert.equal(b7Service(30)?.data?.canApply, true)
  assert.ok(b7Service(30)?.data?.files?.[0]?.preview?.includes('- after'))
  assert.ok(b7Service(30)?.data?.files?.[0]?.preview?.includes('+ before'))
  assert.ok(
    b7Calls.some(
      ([m, p]) =>
        m === 'sessions.previewUndoTurn' &&
        p.sessionId === b7Summary.id &&
        p.toolIds.length === 1 &&
        p.toolIds[0] === b7ToolId,
    ),
  )
  assert.equal(b7Service(31)?.data?.agents?.[0]?.agentId, 'claude-code')
  assert.equal(b7Service(32)?.error, undefined)
  // Raw tool entry IDs and host secrets must never cross the wire.
  assert.ok(!JSON.stringify(b7Frames).includes(b7ToolId))
  assert.ok(!JSON.stringify(b7Frames).includes(SECRET))

  await b7Client.close()

  // 7. ReplicaManager rewindTarget strict user-message, sync, non-fake, and detachment checks.
  const rwUser1 = {
    kind: 'user',
    id: 'rw-u-1',
    content: [{ type: 'text', text: 'First prompt' }],
    secretNote: SECRET,
  }
  const rwApproval = {
    kind: 'user',
    id: 'rw-u-approval',
    approval: true,
    content: [{ type: 'text', text: 'Approved' }],
  }
  const rwEmptyUser = {
    kind: 'user',
    id: 'rw-u-empty',
    content: [{ type: 'text', text: '' }],
  }
  const rwAgent1 = makeAgent('rw-a-1', 'First reply')
  const rwUser2 = {
    kind: 'user',
    id: 'rw-u-2',
    content: [{ type: 'text', text: 'Second prompt' }],
  }
  const rwAgent2 = makeAgent('rw-a-2', 'Second reply')

  let rwSeq = 1
  let rwHoldSnapshot = false
  let rwReleaseSnapshot
  const rwSession = makeSessionView(project, {
    id: 'sess-rewind',
    status: 'ready',
    interrupted: null,
  })
  const rwPort = {
    async request(method) {
      if (method === 'sessions.open' || method === 'sessions.snapshot') {
        if (method === 'sessions.snapshot' && rwHoldSnapshot) {
          await new Promise((resolve) => {
            rwReleaseSnapshot = resolve
          })
        }
        return {
          session: rwSession,
          entries: [rwUser1, rwApproval, rwEmptyUser, rwAgent1, rwUser2, rwAgent2],
          older: null,
          plan: null,
          seq: rwSeq,
        }
      }
      return undefined
    },
  }

  const rwReplicas = new ReplicaManager({
    port: rwPort,
    projectPath: null,
    live: true,
    emit: () => {},
    batchWindowMs: 5_000,
  })
  const rwU1Anchor = messageAnchor(rwSession.id, rwUser1.id)
  const rwU2Anchor = messageAnchor(rwSession.id, rwUser2.id)
  const rwApprovalAnchor = messageAnchor(rwSession.id, rwApproval.id)
  const rwEmptyAnchor = messageAnchor(rwSession.id, rwEmptyUser.id)
  const rwAgentAnchor = messageAnchor(rwSession.id, rwAgent1.id)

  await rwReplicas.attachNewSession(0, rwSession.id, { suppressInitialEmit: true })
  // Unpainted / suppressed replica must refuse rewindTarget.
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwU1Anchor), undefined)

  rwReplicas.setSuppressEmit(0, false)
  // Valid visible synced user messages resolve cleanly.
  const rwHit1 = rwReplicas.rewindTarget(0, rwSession.id, rwU1Anchor)
  assert.equal(rwHit1?.sessionId, rwSession.id)
  assert.equal(rwHit1?.entry.id, rwUser1.id)
  const rwHit2 = rwReplicas.rewindTarget(0, rwSession.id, rwU2Anchor)
  assert.equal(rwHit2?.entry.id, rwUser2.id)

  // Rejects non-user, approval, empty/unprojected user, malformed, wrong row, and wrong session.
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwAgentAnchor), undefined)
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwApprovalAnchor), undefined)
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwEmptyAnchor), undefined)
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, 'bad-anchor'), undefined)
  assert.equal(rwReplicas.rewindTarget(1, rwSession.id, rwU1Anchor), undefined)
  assert.equal(rwReplicas.rewindTarget(0, 'wrong-session', rwU1Anchor), undefined)

  // Unflushed content change on target user entry invalidates rewindTarget.
  rwReplicas.receivePatchBatch({
    sessionId: rwSession.id,
    seq: 2,
    patches: [
      {
        op: 'entry.update',
        id: rwUser2.id,
        changes: { content: [{ type: 'text', text: 'Mutated second prompt' }] },
      },
    ],
  })
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwU2Anchor), undefined)
  // Unflushed change after u1 also makes u1 suffix unsynced until flushed.
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwU1Anchor), undefined)

  // Sequence-gap snapshot refetch in flight invalidates rewindTarget.
  rwHoldSnapshot = true
  rwReplicas.receivePatchBatch({
    sessionId: rwSession.id,
    seq: 9,
    patches: [{ op: 'session.update', changes: { title: 'Gap' } }],
  })
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwU1Anchor), undefined)
  rwSeq = 9
  rwHoldSnapshot = false
  rwReleaseSnapshot?.()
  await new Promise((resolve) => globalThis.setTimeout(resolve, 20))
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwU1Anchor)?.entry.id, rwUser1.id)

  // Fake agentId in live mode must be refused.
  rwReplicas.receivePatchBatch({
    sessionId: rwSession.id,
    seq: 10,
    patches: [{ op: 'session.update', changes: { agentId: 'fake-agent', status: 'ready' } }],
  })
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwU1Anchor), undefined)

  // Detaching removes replica binding.
  await rwReplicas.detach(0)
  assert.equal(rwReplicas.rewindTarget(0, rwSession.id, rwU1Anchor), undefined)

  // Non-live ReplicaManager must refuse rewindTarget.
  const rwFakeReplicas = new ReplicaManager({
    port: rwPort,
    projectPath: project,
    live: false,
    emit: () => {},
  })
  await rwFakeReplicas.attachNewSession(0, rwSession.id)
  assert.equal(rwFakeReplicas.rewindTarget(0, rwSession.id, rwU1Anchor), undefined)
  await rwFakeReplicas.close()
  await rwReplicas.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('./host-import.mjs')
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
    parseAdapterRequest: protoMod.parseAdapterRequest,
    parseLiveRequest: liveProtoMod.parseLiveRequest,
  })
  console.log('Live bindings checks passed.')
}
