// Run alone with `node native/desktop/preview/live-sideagents.test.mjs` or pass the bundled modules.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET_TOKEN = 'sk-sideagents-canary-secret-1234567890abcdef'
const SECRET_GH = 'ghp_SideAgentsSecretCanary9876543210'

function makePortError(PortRequestError, error) {
  if (PortRequestError) return new PortRequestError(error)
  const err = new Error(error.message)
  err.name = 'PortRequestError'
  err.code = error.code
  err.data = error.data
  return err
}

function makeSummary(id, overrides = {}) {
  return {
    id,
    agentId: 'codex',
    projectPath: '/workspace/repo',
    title: 'Main thread',
    status: 'ready',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_001_000,
    permissionCount: 0,
    pinnedAt: null,
    archivedAt: null,
    child: false,
    ...overrides,
  }
}

function makeSessionView(id, overrides = {}) {
  return {
    id,
    origin: 'user',
    agentId: 'codex',
    status: 'ready',
    projectPath: '/workspace/repo',
    config: [],
    createdAt: 1,
    updatedAt: 2,
    queue: [],
    queuePaused: false,
    sideChat: {
      route: 'codex',
      answerAgent: null,
      canSteer: true,
      entries: [
        {
          id: 'ans-1',
          agentId: 'codex',
          question: 'Active?',
          quote: null,
          route: 'codex',
          status: 'answering',
          answer: 'Working...',
          steps: [],
          saw: null,
          error: null,
          askedAt: 100,
          answeredAt: null,
        },
      ],
      queue: [
        {
          id: 'q-1',
          question: 'Check auth',
          quote: null,
          agentId: null,
          queuedAt: 120,
        },
      ],
    },
    ...overrides,
  }
}

export async function verifyLiveSideagents(SideagentsService, sideMod, PortRequestError) {
  const { SideChannel, displaySideChat } = sideMod
  const calls = []
  const emitted = []
  const bindings = new Map()
  const directory = new Map()
  const views = new Map()
  let sideAgentsHandler = null
  let sideSteerHandler = null

  const bindRow = (rowId, sessionId, summary, view) => {
    bindings.set(rowId, sessionId)
    directory.set(sessionId, summary)
    if (view !== undefined) views.set(rowId, view)
  }

  const ctx = {
    locale: () => 'en',
    emit(id, data) {
      emitted.push({ id, data })
    },
    session(id) {
      const sessionId = bindings.get(id)
      if (!sessionId) {
        const err = new Error('session_not_started')
        err.name = 'PreviewError'
        err.code = 'session_not_started'
        throw err
      }
      return sessionId
    },
    listed(sessionId) {
      const summary = directory.get(sessionId)
      return Boolean(summary && summary.archivedAt == null)
    },
    sessionDirectory: {
      get(sessionId) {
        return directory.get(sessionId)
      },
      has(sessionId) {
        const summary = directory.get(sessionId)
        return Boolean(summary && summary.archivedAt == null)
      },
    },
    recoverySession(id) {
      return views.get(id)
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'sessions.sideAgents') {
          if (sideAgentsHandler) return sideAgentsHandler(params)
          return { agents: [] }
        }
        if (method === 'sessions.sideSteer') {
          if (sideSteerHandler) return sideSteerHandler(params)
          return { outcome: 'steered' }
        }
        throw new Error(`Unexpected host method: ${method}`)
      },
    },
  }

  const service = new SideagentsService(ctx)

  // 1. Lists allowed side agents with strict whitelist projection and secret redaction.
  bindRow(1, 'sess-1', makeSummary('sess-1', { agentId: 'codex' }), makeSessionView('sess-1'))
  sideAgentsHandler = () => ({
    agents: [
      {
        agentId: 'claude-code',
        name: `Claude Code ${SECRET_TOKEN}`,
        token: SECRET_GH,
        command: 'claude --dangerously-skip-permissions',
      },
      { agentId: 'claude-code', name: 'Duplicate Claude' },
      { agentId: 'opencode', name: 'OpenCode\x07\n  CLI' },
      { agentId: 'codex', name: 'Own agent should be filtered' },
      { agentId: 'fake-agent', name: 'Fake should be filtered' },
      { agentId: 'not-a-real-agent', name: 'Unknown harness' },
    ],
  })
  const listed = await service.handle(1, 10, { action: 'list' })
  assert.equal(listed.action, 'list')
  assert.equal(listed.ownAgentId, 'codex')
  assert.equal(listed.agents.length, 2)
  assert.equal(listed.agents[0].agentId, 'claude-code')
  assert.equal(listed.agents[1].agentId, 'opencode')
  assert.equal(listed.agents[1].name, 'OpenCode CLI')
  assert.deepEqual(Object.keys(listed.agents[0]).sort(), ['agentId', 'name'])
  const listedJson = JSON.stringify(listed)
  assert.ok(!listedJson.includes(SECRET_TOKEN))
  assert.ok(!listedJson.includes(SECRET_GH))
  assert.ok(!listedJson.includes('dangerously-skip-permissions'))
  assert.ok(!listedJson.includes('fake-agent'))

  // 2. Empty list is distinct from host errors (errors are never masked as empty list).
  sideAgentsHandler = () => ({ agents: [] })
  const emptyList = await service.handle(1, 11, { action: 'list' })
  assert.deepEqual(emptyList, { action: 'list', ownAgentId: 'codex', agents: [] })

  sideAgentsHandler = () => {
    throw makePortError(PortRequestError, {
      code: 'agent_unavailable',
      message: `failed with ${SECRET_TOKEN}`,
    })
  }
  await assert.rejects(
    () => service.handle(1, 12, { action: 'list' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'agent_unavailable')
      assert.ok(!err.message.includes(SECRET_TOKEN))
      return true
    },
  )
  sideAgentsHandler = () => ({ agents: [{ agentId: 'claude-code', name: 'Claude Code' }] })

  // 3. Rejects bad ids/tokens, unknown actions, unexpected fields, and restricted sessions.
  await assert.rejects(() => service.handle(-1, 13, { action: 'list' }), {
    name: 'PreviewError',
    code: 'invalid_session_id',
  })
  await assert.rejects(() => service.handle(1, 0, { action: 'list' }), {
    name: 'PreviewError',
    code: 'invalid_token',
  })
  for (const bad of [
    null,
    'list',
    { action: 'ask', question: 'hi' },
    { action: 'list', sessionId: 'sess-1' },
    { action: 'list', agentId: 'claude-code' },
    { action: 'steer', entry: 'q-1', sessionId: 'sess-1' },
    { action: 'steer', entry: 'q-1', model: 'gpt-5' },
    { action: 'steer', entry: '../bad' },
    { action: 'steer', entry: '' },
  ]) {
    await assert.rejects(
      () => service.handle(1, 14, bad),
      (err) => {
        assert.equal(err.name, 'PreviewError')
        assert.ok(
          err.code === 'invalid_request' ||
            err.code === 'unexpected_field' ||
            err.code === 'invalid_entry',
        )
        return true
      },
    )
  }

  bindRow(2, 'sess-child', makeSummary('sess-child', { child: true }))
  await assert.rejects(() => service.handle(2, 15, { action: 'list' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  bindRow(3, 'sess-fake', makeSummary('sess-fake', { agentId: 'fake-agent' }))
  await assert.rejects(() => service.handle(3, 16, { action: 'list' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  bindRow(4, 'sess-archived', makeSummary('sess-archived', { archivedAt: 100 }))
  await assert.rejects(() => service.handle(4, 17, { action: 'list' }), {
    name: 'PreviewError',
    code: 'session_not_started',
  })

  // 4. Mid-flight row switch rejects stale list result with conflict.
  sideAgentsHandler = async () => {
    bindings.set(1, 'sess-other')
    return { agents: [{ agentId: 'claude-code', name: 'Claude Code' }] }
  }
  await assert.rejects(() => service.handle(1, 18, { action: 'list' }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  bindings.set(1, 'sess-1')
  sideAgentsHandler = () => ({ agents: [{ agentId: 'claude-code', name: 'Claude Code' }] })

  // 5. Steer re-verifies queue ownership in replica before calling sessions.sideSteer.
  calls.length = 0
  await assert.rejects(() => service.handle(1, 19, { action: 'steer', entry: 'missing-q' }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  assert.equal(calls.length, 0, 'must not call host when entry is absent from replica queue')

  sideSteerHandler = () => ({ outcome: 'steered', internalSecret: SECRET_TOKEN })
  const steered = await service.handle(1, 20, { action: 'steer', entry: 'q-1' })
  assert.deepEqual(steered, { action: 'steer', entry: 'q-1', outcome: 'steered' })
  assert.deepEqual(calls.at(-1), ['sessions.sideSteer', { sessionId: 'sess-1', itemId: 'q-1' }])

  sideSteerHandler = () => ({ outcome: 'queued' })
  const fallbackQueued = await service.handle(1, 21, { action: 'steer', entry: 'q-1' })
  assert.deepEqual(fallbackQueued, { action: 'steer', entry: 'q-1', outcome: 'queued' })

  // Concurrent steer on the same session is rejected with session_busy.
  const gate = Promise.withResolvers()
  sideSteerHandler = async () => {
    await gate.promise
    return { outcome: 'steered' }
  }
  const firstSteer = service.handle(1, 22, { action: 'steer', entry: 'q-1' })
  await assert.rejects(() => service.handle(1, 23, { action: 'steer', entry: 'q-1' }), {
    name: 'PreviewError',
    code: 'session_busy',
  })
  gate.resolve()
  assert.equal((await firstSteer).outcome, 'steered')

  // 6. Push events notify invalidation and agent changes, and stop after close().
  await service.handle(1, 24, { action: 'list' })
  emitted.length = 0
  service.receive({ type: 'agent.status', status: { id: 'claude-code' } })
  assert.deepEqual(emitted, [{ id: 1, data: { event: 'agentsChanged' } }])
  emitted.length = 0
  service.receive({ type: 'session.removed', sessionId: 'sess-1' })
  assert.deepEqual(emitted, [{ id: 1, data: { event: 'invalidated' } }])

  await service.close()
  emitted.length = 0
  service.receive({ type: 'agent.removed', agentId: 'claude-code' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(1, 25, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })

  // 7. SideChannel & displaySideChat: live cross-agent validation, route='none', and fake isolation.
  const sideCalls = []
  let activeView = makeSessionView('sess-live', {
    agentId: 'codex',
    sideChat: {
      route: 'codex',
      answerAgent: null,
      canSteer: true,
      entries: [
        {
          id: 'e-own',
          agentId: 'codex',
          question: 'Own Q',
          quote: null,
          route: 'codex',
          status: 'answered',
          answer: 'Own A',
          steps: [],
          saw: null,
          error: null,
          askedAt: 100,
          answeredAt: 200,
        },
        {
          id: 'e-other',
          agentId: 'claude-code',
          question: 'Cross Q',
          quote: null,
          route: 'hidden',
          status: 'answered',
          answer: 'Cross A',
          steps: [],
          saw: null,
          error: null,
          askedAt: 200,
          answeredAt: 350,
        },
        {
          id: 'e-fake',
          agentId: 'fake-agent',
          question: SECRET_TOKEN,
          quote: null,
          route: 'hidden',
          status: 'answered',
          answer: SECRET_GH,
          steps: [],
          saw: null,
          error: null,
          askedAt: 300,
          answeredAt: 400,
        },
      ],
      queue: [
        {
          id: 'q-cross',
          question: 'Queued cross',
          quote: null,
          agentId: 'claude-code',
          queuedAt: 1,
        },
        { id: 'q-fake', question: SECRET_TOKEN, quote: null, agentId: 'fake-agent', queuedAt: 2 },
      ],
    },
  })

  const projectedLive = displaySideChat(activeView, true)
  assert.equal(projectedLive.route, 'codex')
  assert.equal(projectedLive.canSteer, true)
  assert.equal(projectedLive.entries.length, 2)
  assert.equal(projectedLive.entries[0].agentId, undefined)
  assert.equal(projectedLive.entries[1].agentId, 'claude-code')
  assert.equal(projectedLive.queue.length, 1)
  assert.equal(projectedLive.queue[0].agentId, 'claude-code')
  assert.equal(projectedLive.omitted, 2)
  assert.ok(!JSON.stringify(projectedLive).includes(SECRET_TOKEN))
  assert.ok(!JSON.stringify(projectedLive).includes(SECRET_GH))

  // Fake-agent test-host projection keeps exact minimal keys without canSteer/answerAgent/agentId.
  const fakeView = makeSessionView('sess-fake', {
    agentId: 'fake-agent',
    sideChat: {
      route: 'fork',
      answerAgent: null,
      canSteer: true,
      entries: [
        {
          id: 'f1',
          agentId: 'fake-agent',
          question: 'Fake Q',
          quote: null,
          route: 'fork',
          status: 'answered',
          answer: 'Fake A',
          steps: [],
          saw: null,
          error: null,
          askedAt: 100,
          answeredAt: null,
        },
      ],
      queue: [{ id: 'fq1', question: 'Fake queued', quote: null, queuedAt: 1 }],
    },
  })
  assert.deepEqual(displaySideChat(fakeView, false), {
    route: 'fork',
    entries: [{ id: 'f1', question: 'Fake Q', quote: null, status: 'answered', answer: 'Fake A' }],
    queue: [{ id: 'fq1', question: 'Fake queued', quote: null }],
    omitted: 0,
  })

  let allowedList = [{ agentId: 'claude-code', name: 'Claude Code' }]
  const sidePort = {
    async request(method, params) {
      sideCalls.push([method, params])
      if (method === 'sessions.sideAgents') return { agents: allowedList }
      if (method === 'sessions.sideAsk') return { outcome: 'started' }
      throw new Error(`Unexpected ${method}`)
    },
  }
  const liveChannel = new SideChannel(true)

  // Default own-agent ask does not call sessions.sideAgents and omits agentId.
  sideCalls.length = 0
  assert.equal(
    await liveChannel.dispatch(
      sidePort,
      { v: 1, op: 'sideask', id: 0, token: 1, question: 'Own question' },
      () => activeView,
      () => true,
    ),
    true,
  )
  assert.deepEqual(sideCalls, [
    ['sessions.sideAsk', { sessionId: 'sess-live', question: 'Own question' }],
  ])

  // Explicit cross-agent ask validates unique match via sessions.sideAgents and passes agentId only.
  sideCalls.length = 0
  assert.equal(
    await liveChannel.dispatch(
      sidePort,
      { v: 1, op: 'sideask', id: 0, token: 2, question: 'Ask Claude', agent: 'claude-code' },
      () => activeView,
      () => true,
    ),
    true,
  )
  assert.deepEqual(sideCalls, [
    ['sessions.sideAgents', { sessionId: 'sess-live' }],
    [
      'sessions.sideAsk',
      { sessionId: 'sess-live', question: 'Ask Claude', agentId: 'claude-code' },
    ],
  ])

  // Unauthorized or fake-agent target is rejected before calling sessions.sideAsk.
  sideCalls.length = 0
  assert.equal(
    await liveChannel.dispatch(
      sidePort,
      { v: 1, op: 'sideask', id: 0, token: 3, question: 'Unauthorized', agent: 'opencode' },
      () => activeView,
      () => true,
    ),
    false,
  )
  assert.ok(!sideCalls.some(([m]) => m === 'sessions.sideAsk'))

  sideCalls.length = 0
  assert.equal(
    await liveChannel.dispatch(
      sidePort,
      { v: 1, op: 'sideask', id: 0, token: 4, question: 'Fake target', agent: 'fake-agent' },
      () => activeView,
      () => true,
    ),
    false,
  )
  assert.equal(sideCalls.length, 0)

  // Ambiguous duplicate in sessions.sideAgents is rejected.
  allowedList = [
    { agentId: 'claude-code', name: 'Claude 1' },
    { agentId: 'claude-code', name: 'Claude 2' },
  ]
  sideCalls.length = 0
  assert.equal(
    await liveChannel.dispatch(
      sidePort,
      { v: 1, op: 'sideask', id: 0, token: 5, question: 'Ambiguous', agent: 'claude-code' },
      () => activeView,
      () => true,
    ),
    false,
  )
  assert.ok(!sideCalls.some(([m]) => m === 'sessions.sideAsk'))
  allowedList = [{ agentId: 'claude-code', name: 'Claude Code' }]

  // Route 'none' session works with explicit allowed agent, and rejects missing agent.
  activeView = makeSessionView('sess-none', {
    agentId: 'copilot',
    sideChat: { route: 'none', answerAgent: null, entries: [], queue: [] },
  })
  sideCalls.length = 0
  assert.equal(
    await liveChannel.dispatch(
      sidePort,
      { v: 1, op: 'sideask', id: 0, token: 6, question: 'No agent picked' },
      () => activeView,
      () => true,
    ),
    false,
  )
  assert.equal(sideCalls.length, 0)

  assert.equal(
    await liveChannel.dispatch(
      sidePort,
      { v: 1, op: 'sideask', id: 0, token: 7, question: 'Use Claude', agent: 'claude-code' },
      () => activeView,
      () => true,
    ),
    true,
  )
  assert.deepEqual(sideCalls.at(-1), [
    'sessions.sideAsk',
    { sessionId: 'sess-none', question: 'Use Claude', agentId: 'claude-code' },
  ])

  // Switching sessions mid-flight during sessions.sideAgents aborts before sessions.sideAsk.
  let stillCurrent = true
  const switchPort = {
    async request(method, params) {
      sideCalls.push([method, params])
      if (method === 'sessions.sideAgents') {
        stillCurrent = false
        return { agents: [{ agentId: 'claude-code', name: 'Claude Code' }] }
      }
      throw new Error(`Unexpected ${method}`)
    },
  }
  sideCalls.length = 0
  assert.equal(
    await liveChannel.dispatch(
      switchPort,
      { v: 1, op: 'sideask', id: 0, token: 9, question: 'Switched', agent: 'claude-code' },
      () => activeView,
      () => stillCurrent,
    ),
    null,
  )
  assert.deepEqual(sideCalls, [['sessions.sideAgents', { sessionId: 'sess-none' }]])

  // Live route='none' session with borrowed-agent entries/queue supports clear and unqueue.
  const borrowedView = makeSessionView('sess-none-active', {
    agentId: 'copilot',
    sideChat: {
      route: 'none',
      answerAgent: 'claude-code',
      entries: [
        {
          id: 'b-1',
          agentId: 'claude-code',
          question: 'Borrowed Q',
          quote: null,
          route: 'hidden',
          status: 'answered',
          answer: 'Borrowed A',
          steps: [],
          saw: null,
          error: null,
          askedAt: 10,
          answeredAt: 20,
        },
      ],
      queue: [
        {
          id: 'bq-1',
          question: 'Borrowed queued',
          quote: null,
          agentId: 'claude-code',
          queuedAt: 30,
        },
      ],
    },
  })
  const borrowedChannel = new SideChannel(true)
  const borrowedWire = borrowedChannel.changed(borrowedView, true)
  assert.equal(borrowedWire.answerAgent, 'claude-code')
  assert.equal(borrowedWire.queue.length, 1)
  const borrowedPort = {
    async request(method, params) {
      sideCalls.push([method, params])
      if (method === 'sessions.sideUnqueue') return { removed: true }
      if (method === 'sessions.sideClear') return
      throw new Error(`Unexpected ${method}`)
    },
  }
  sideCalls.length = 0
  assert.equal(
    await borrowedChannel.dispatch(
      borrowedPort,
      { v: 1, op: 'sideunqueue', id: 0, token: 10, entry: 'bq-1' },
      () => borrowedView,
      () => true,
    ),
    true,
  )
  assert.equal(
    await borrowedChannel.dispatch(
      borrowedPort,
      { v: 1, op: 'sideclear', id: 0, token: 11, undo: false },
      () => borrowedView,
      () => true,
    ),
    true,
  )
  assert.deepEqual(sideCalls, [
    ['sessions.sideUnqueue', { sessionId: 'sess-none-active', itemId: 'bq-1' }],
    ['sessions.sideClear', { sessionId: 'sess-none-active', undo: false }],
  ])

  // Non-live (fake-agent test-host) rejects any cross-agent parameter.
  const fakeChannel = new SideChannel(false)
  sideCalls.length = 0
  assert.equal(
    await fakeChannel.dispatch(
      sidePort,
      { v: 1, op: 'sideask', id: 0, token: 8, question: 'No override', agent: 'claude-code' },
      () => fakeView,
      () => true,
    ),
    false,
  )
  assert.equal(sideCalls.length, 0)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: sideagentsMod }, { module: sideMod }, { module: rpcMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-sideagents.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'side.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
  ])
  await verifyLiveSideagents(sideagentsMod.SideagentsService, sideMod, rpcMod.PortRequestError)
  console.log('Live sideagents checks passed.')
}
