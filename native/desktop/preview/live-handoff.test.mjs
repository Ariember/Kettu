// Run alone with `node native/desktop/preview/live-handoff.test.mjs` or pass bundled exports.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'sk-handoff-canary-99812'

function makeAgent(id, overrides = {}) {
  const harnessId = id.split('~')[0]
  return {
    id,
    name: overrides.name ?? id,
    harnessId,
    harnessName: overrides.harnessName ?? harnessId,
    isDefault: true,
    hidden: false,
    disabled: false,
    uninstalled: false,
    apiKey: { set: true, providers: false },
    state: 'ready',
    version: '1.0.0',
    package: { name: `${harnessId}-pkg`, version: '1.0.0', installed: true },
    signIn: 'signed-in',
    authMethods: [],
    canLogout: false,
    account: { label: `user@example.com ${SECRET}` },
    limits: [],
    detail: `secret detail ${SECRET}`,
    installUrl: null,
    progress: [],
    launchCommand: `/usr/local/bin/${harnessId} --api-key ${SECRET}`,
    binaryOverride: null,
    binaryCommand: null,
    binaryPath: `/secret/${SECRET}/bin`,
    update: null,
    updateCheckedAt: null,
    updateSkipped: false,
    task: null,
    installMethods: [],
    cli: null,
    configDir: null,
    kettuServer: { runs: true, active: true },
    capabilities: {
      loadSession: true,
      listSessions: true,
      resumeSession: true,
      closeSession: true,
      deleteSession: true,
      forkSession: true,
      forkAtMessage: true,
      steering: false,
      branches: harnessId === 'pi',
      reports: false,
      context: false,
      liveContext: false,
      account: false,
      mcpHttp: null,
      prompt: null,
    },
    ...overrides,
  }
}

function makeSummary(id, overrides = {}) {
  return {
    id,
    agentId: 'pi',
    projectPath: '/workspace/demo',
    scratch: false,
    title: 'Refactor auth flow',
    status: 'ready',
    attention: 'none',
    permissionCount: 0,
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_010_000,
    parentId: null,
    origin: 'user',
    routine: null,
    description: null,
    missing: false,
    branch: 'main',
    pr: null,
    cache: null,
    model: 'sonnet',
    pinnedAt: null,
    archivedAt: null,
    acpSessionId: 'acp-1',
    stillRunning: null,
    secretLeak: SECRET,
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

export async function verifyLiveHandoff(HandoffService, PortRequestError, PreviewError) {
  const calls = []
  const emitted = []
  const bindings = new Map([
    [0, 'sess-pi'],
    [1, 'sess-codex'],
    [2, 'sess-archived'],
  ])
  const listedSet = new Set(['sess-pi', 'sess-codex', 'sess-archived'])
  const dirSummaries = new Map([
    [
      'sess-pi',
      {
        id: 'sess-pi',
        agentId: 'pi',
        projectPath: '/workspace/demo',
        archivedAt: null,
        child: false,
        handle: 'handle-parent-pi',
      },
    ],
    [
      'sess-codex',
      {
        id: 'sess-codex',
        agentId: 'codex',
        projectPath: '/workspace/demo',
        archivedAt: null,
        child: false,
        handle: 'handle-parent-codex',
      },
    ],
    [
      'sess-archived',
      {
        id: 'sess-archived',
        agentId: 'pi',
        projectPath: '/workspace/demo',
        archivedAt: 1_700_000_020_000,
        child: false,
        handle: 'handle-archived',
      },
    ],
  ])
  const trackedChildren = []
  let trackShouldFail = false
  const views = new Map([
    [0, { id: 'sess-pi', status: 'ready', queue: [], rewound: null }],
    [1, { id: 'sess-codex', status: 'ready', queue: [], rewound: null }],
  ])

  let hostSessions = [
    makeSummary('sess-pi', { agentId: 'pi' }),
    makeSummary('sess-codex', { agentId: 'codex', title: 'Codex session' }),
  ]
  let hostAgents = [
    makeAgent('pi', { name: 'Pi', harnessName: 'Pi' }),
    makeAgent('codex', {
      name: 'Codex',
      harnessName: 'Codex',
      state: 'ready',
      signIn: 'signed-in',
    }),
    makeAgent('claude-code', {
      name: 'Claude Code',
      harnessName: 'Claude Code',
      state: 'available',
      signIn: 'required',
    }),
    makeAgent('opencode', {
      name: 'OpenCode',
      harnessName: 'OpenCode',
      disabled: true,
    }),
    makeAgent('fake-agent', { name: 'Fake', harnessName: 'Fake' }),
  ]
  let runningWorkResult = { sessions: [] }
  let delegateAgentsHandler = async () => ({
    canDelegate: true,
    agents: [
      {
        id: 'codex',
        name: 'Codex',
        harnessId: 'codex',
        harnessName: 'Codex',
        isCurrent: false,
        status: 'ready',
        modes: [{ id: 'workspace-write', name: 'Workspace write', description: 'safe' }],
        inheritedMode: { id: 'workspace-write', name: 'Workspace write' },
        secretToken: SECRET,
      },
      {
        id: 'claude-code',
        name: 'Claude Code',
        harnessId: 'claude-code',
        harnessName: 'Claude Code',
        isCurrent: false,
        status: 'needs_sign_in',
        modes: [],
        inheritedMode: null,
      },
    ],
  })
  let branchesHandler = async () => ({
    activeLeafId: 'leaf-1',
    branchCount: 2,
    hasBranches: true,
    nodes: [
      {
        id: 'leaf-1',
        parentId: null,
        label: 'Mainline',
        preview: 'Implement login flow',
        previewRole: 'user',
        timestamp: 1_700_000_005_000,
        turnCount: 3,
        depth: 0,
        isLeaf: true,
        isCurrent: true,
        onActivePath: true,
        rawSecret: SECRET,
      },
      {
        id: 'leaf-2',
        parentId: 'leaf-1',
        label: null,
        preview: 'Try OAuth PKCE alternative',
        previewRole: 'assistant',
        timestamp: 1_700_000_009_000,
        turnCount: 2,
        depth: 1,
        isLeaf: true,
        isCurrent: false,
        onActivePath: false,
      },
    ],
  })
  let switchAgentHandler = async () => undefined
  let delegateHandler = async (params) =>
    makeSummary('sess-child-1', {
      agentId: params.agentId,
      parentId: params.sessionId,
      title: 'Delegated review',
    })
  let switchBranchHandler = async ({ branchId }) => ({
    activeLeafId: branchId,
    branchCount: 2,
    hasBranches: true,
    nodes: [
      {
        id: 'leaf-1',
        parentId: null,
        label: 'Mainline',
        preview: 'Implement login flow',
        previewRole: 'user',
        timestamp: 1_700_000_005_000,
        turnCount: 3,
        depth: 0,
        isLeaf: true,
        isCurrent: false,
        onActivePath: false,
      },
      {
        id: 'leaf-2',
        parentId: 'leaf-1',
        label: null,
        preview: 'Try OAuth PKCE alternative',
        previewRole: 'assistant',
        timestamp: 1_700_000_009_000,
        turnCount: 2,
        depth: 1,
        isLeaf: true,
        isCurrent: true,
        onActivePath: true,
      },
    ],
  })

  const ctx = {
    locale: () => 'zh-CN',
    emit(id, data) {
      emitted.push([id, data])
    },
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
        return dirSummaries.get(sessionId)
      },
      track(summary) {
        if (trackShouldFail) throw new PreviewError('operation_restricted')
        trackedChildren.push(summary.id)
        const tracked = {
          id: summary.id,
          agentId: summary.agentId,
          projectPath: summary.scratch ? '' : summary.projectPath,
          title: summary.title,
          status: summary.status,
          createdAt: summary.createdAt,
          updatedAt: summary.updatedAt,
          permissionCount: summary.permissionCount,
          pinnedAt: summary.pinnedAt,
          archivedAt: summary.archivedAt,
          child: summary.parentId != null,
          background: false,
          ...(summary.scratch ? { scratch: true } : {}),
          handle: `handle-${summary.id}`,
        }
        dirSummaries.set(summary.id, tracked)
        return tracked
      },
    },
    recoverySession(id) {
      return views.get(id)
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'sessions.list':
            return hostSessions
          case 'agents.list':
            return hostAgents
          case 'sessions.runningWork':
            return runningWorkResult
          case 'sessions.delegateAgents':
            return await delegateAgentsHandler(params)
          case 'sessions.branches':
            return await branchesHandler(params)
          case 'sessions.switchAgent':
            return await switchAgentHandler(params)
          case 'sessions.delegate':
            return await delegateHandler(params)
          case 'sessions.switchBranch':
            return await switchBranchHandler(params)
          default:
            throw new Error(`unexpected host RPC ${method}`)
        }
      },
    },
  }

  const service = new HandoffService(ctx)

  // 1. Inspect Pi session: projects switch targets, delegate targets, and branches with zero secret leaks.
  const piSnap = await service.handle(0, 1, { action: 'inspect' })
  assert.equal(piSnap.action, 'inspect')
  assert.equal(piSnap.version, 1)
  assert.equal(piSnap.session.agentId, 'pi')
  assert.equal(piSnap.session.idle, true)
  assert.equal(piSnap.switchAgent.canSwitch, true)
  // Excludes current agent (pi), disabled agent (opencode), and fake-agent.
  assert.deepEqual(
    piSnap.switchAgent.targets.map((t) => [t.id, t.state]),
    [
      ['codex', 'available'],
      ['claude-code', 'auth_required'],
    ],
  )
  assert.equal(piSnap.delegate.canDelegate, true)
  assert.deepEqual(
    piSnap.delegate.targets.map((t) => [t.id, t.status, t.inheritedModeName]),
    [
      ['codex', 'ready', 'Workspace write'],
      ['claude-code', 'needs_sign_in', null],
    ],
  )
  assert.equal(piSnap.branches.supported, true)
  assert.equal(piSnap.branches.branchCount, 2)
  assert.equal(piSnap.branches.nodes.length, 2)
  assert.ok(!JSON.stringify(piSnap).includes(SECRET))

  // 2. Inspect non-Pi session (Codex): branches clearly reported unsupported without calling sessions.branches.
  const callsBeforeCodex = calls.length
  const codexSnap = await service.handle(1, 2, { action: 'inspect' })
  assert.equal(codexSnap.branches.supported, false)
  assert.equal(codexSnap.branches.reason, 'unsupported')
  assert.ok(
    !calls.slice(callsBeforeCodex).some(([method]) => method === 'sessions.branches'),
    'must not call sessions.branches when harness lacks capability',
  )

  // 2b. Honest capability/failure reporting: nested delegation restriction & branch read failure never fake empty success.
  const prevDelegateAgents = delegateAgentsHandler
  const prevBranches = branchesHandler
  delegateAgentsHandler = async () => ({
    canDelegate: false,
    reason: 'nested_session',
    agents: [],
  })
  branchesHandler = async () => {
    throw new Error(`disk read failed ${SECRET}`)
  }
  const degradedSnap = await service.handle(0, 25, { action: 'inspect' })
  assert.equal(degradedSnap.delegate.canDelegate, false)
  assert.equal(degradedSnap.delegate.reason, 'nested_session')
  assert.equal(degradedSnap.branches.supported, true)
  assert.equal(degradedSnap.branches.reason, 'failed')
  assert.equal(degradedSnap.branches.error, 'request_failed')
  assert.ok(!JSON.stringify(degradedSnap).includes(SECRET))
  delegateAgentsHandler = prevDelegateAgents
  branchesHandler = prevBranches
  // Restore clean snapshot for row 0 before subsequent checks.
  const refreshedPiSnap = await service.handle(0, 26, { action: 'inspect' })
  piSnap.version = refreshedPiSnap.version

  // 3. Rejects invalid row/token, unexpected fields, unconfirmed calls, stale versions, arbitrary IDs, empty text.
  const callsBeforeRejects = calls.length
  await assert.rejects(() => service.handle(-1, 3, { action: 'inspect' }), {
    name: 'PreviewError',
    code: 'invalid_session_id',
  })
  await assert.rejects(() => service.handle(0, 0, { action: 'inspect' }), {
    name: 'PreviewError',
    code: 'invalid_token',
  })
  await assert.rejects(() => service.handle(9, 4, { action: 'inspect' }), {
    name: 'PreviewError',
    code: 'session_not_started',
  })
  await assert.rejects(() => service.handle(2, 5, { action: 'inspect' }), {
    name: 'PreviewError',
    code: 'session_closed',
  })
  await assert.rejects(
    () =>
      service.handle(0, 6, {
        action: 'switchAgent',
        version: piSnap.version,
        agentId: 'codex',
        text: 'Please continue',
        // missing confirmed: true
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 7, {
        action: 'switchAgent',
        version: piSnap.version,
        agentId: 'codex',
        text: 'Please continue',
        confirmed: true,
        provider: { providerId: 'custom', model: 'evil' },
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 8, {
        action: 'delegate',
        version: piSnap.version,
        agentId: 'codex',
        text: 'Run tests',
        confirmed: true,
        mode: 'full-access',
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 9, {
        action: 'switchAgent',
        version: piSnap.version,
        agentId: 'opencode', // not in snapshot allowlist
        text: 'Hi',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 10, {
        action: 'switchAgent',
        version: piSnap.version,
        agentId: 'claude-code', // auth_required, not selectable
        text: 'Hi',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 11, {
        action: 'switchBranch',
        version: piSnap.version,
        branchId: 'arbitrary-id',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 12, {
        action: 'switchBranch',
        version: piSnap.version,
        branchId: 'leaf-1', // already current
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 13, {
        action: 'delegate',
        version: piSnap.version,
        agentId: 'codex',
        text: '   ',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'empty_text' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 14, {
        action: 'delegate',
        version: 999, // stale version
        agentId: 'codex',
        text: 'Run tests',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(calls.length, callsBeforeRejects)

  // 4. Host state re-verification catches session becoming busy between inspect and switchAgent.
  hostSessions = [
    makeSummary('sess-pi', { agentId: 'pi', status: 'running' }),
    makeSummary('sess-codex', { agentId: 'codex' }),
  ]
  views.set(0, { id: 'sess-pi', status: 'running', queue: [], rewound: null })
  await assert.rejects(
    () =>
      service.handle(0, 15, {
        action: 'switchAgent',
        version: piSnap.version,
        agentId: 'codex',
        text: 'Continue work',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'session_busy' },
  )
  assert.ok(!calls.some(([method]) => method === 'sessions.switchAgent'))
  // Restore idle state.
  hostSessions = [
    makeSummary('sess-pi', { agentId: 'pi', status: 'ready' }),
    makeSummary('sess-codex', { agentId: 'codex', status: 'ready' }),
  ]
  views.set(0, { id: 'sess-pi', status: 'ready', queue: [], rewound: null })

  // 4b. Real non-null RewoundView object blocks inspect eligibility and all handoff mutations.
  views.set(0, { id: 'sess-pi', status: 'ready', queue: [], rewound: { turns: 2 } })
  const callsBeforeRewoundMutations = calls.length
  await assert.rejects(
    () =>
      service.handle(0, 27, {
        action: 'switchAgent',
        version: piSnap.version,
        agentId: 'codex',
        text: 'Take over while rewound',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 28, {
        action: 'delegate',
        version: piSnap.version,
        agentId: 'codex',
        text: 'Delegate while rewound',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 29, {
        action: 'switchBranch',
        version: piSnap.version,
        branchId: 'leaf-2',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.ok(
    !calls
      .slice(callsBeforeRewoundMutations)
      .some(
        ([method]) =>
          method === 'sessions.switchAgent' ||
          method === 'sessions.delegate' ||
          method === 'sessions.switchBranch',
      ),
  )
  const rewoundSnap = await service.handle(0, 30, { action: 'inspect' })
  assert.equal(rewoundSnap.session.rewound, true)
  assert.equal(rewoundSnap.switchAgent.canSwitch, false)
  assert.equal(rewoundSnap.switchAgent.reason, 'rewound')
  assert.equal(rewoundSnap.delegate.canDelegate, false)
  assert.equal(rewoundSnap.delegate.reason, 'rewound')
  assert.equal(rewoundSnap.branches.reason, 'rewound')

  // Restore non-rewound state (null) and refresh snapshot version for subsequent tests.
  views.set(0, { id: 'sess-pi', status: 'ready', queue: [], rewound: null })
  const unrewoundSnap = await service.handle(0, 31, { action: 'inspect' })
  assert.equal(unrewoundSnap.session.rewound, false)
  piSnap.version = unrewoundSnap.version

  // 5. Confirmed switchBranch invokes sessions.switchBranch and updates snapshot version.
  const branchRes = await service.handle(0, 16, {
    action: 'switchBranch',
    version: piSnap.version,
    branchId: 'leaf-2',
    confirmed: true,
  })
  assert.equal(branchRes.action, 'switchBranch')
  assert.equal(branchRes.branchId, 'leaf-2')
  assert.equal(branchRes.branches.activeLeafId, 'leaf-2')
  assert.ok(branchRes.version > piSnap.version)
  assert.deepEqual(calls.at(-1), [
    'sessions.switchBranch',
    { sessionId: 'sess-pi', branchId: 'leaf-2' },
  ])

  // 6. Confirmed delegate passes no mode override, validates child ownership, and returns tracked session.
  const delegateRes = await service.handle(0, 17, {
    action: 'delegate',
    version: branchRes.version,
    agentId: 'codex',
    text: 'Check auth edge cases',
    confirmed: true,
  })
  assert.equal(delegateRes.action, 'delegate')
  assert.equal(delegateRes.agentId, 'codex')
  assert.equal(delegateRes.agentName, 'Codex')
  assert.equal(delegateRes.childTitle, 'Delegated review')
  assert.equal(delegateRes.directorySyncFailed, undefined)
  assert.equal(delegateRes.session?.id, 'sess-child-1')
  assert.equal(delegateRes.session?.agentId, 'codex')
  assert.equal(delegateRes.session?.projectPath, '/workspace/demo')
  assert.equal(delegateRes.session?.child, true)
  assert.equal(delegateRes.session?.handle, 'handle-sess-child-1')
  assert.ok(!JSON.stringify(delegateRes).includes(SECRET))
  assert.deepEqual(calls.at(-1), [
    'sessions.delegate',
    {
      sessionId: 'sess-pi',
      agentId: 'codex',
      content: [{ type: 'text', text: 'Check auth edge cases' }],
      language: 'zh-CN',
    },
  ])
  assert.ok(trackedChildren.includes('sess-child-1'))

  // 6b. Replaying the same version after delegation fails with conflict.
  await assert.rejects(
    () =>
      service.handle(0, 32, {
        action: 'delegate',
        version: branchRes.version,
        agentId: 'codex',
        text: 'Duplicate replay',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 6c. Host returning mismatched projectPath / scratch / parentId / archivedAt rejects and never tracks.
  const prevDelegateHandler = delegateHandler
  for (const badOverrides of [
    { parentId: 'sess-other' },
    { projectPath: '/workspace/other' },
    { scratch: true },
    { archivedAt: 1_700_000_099_000 },
    { pinnedAt: 1_700_000_099_000 },
    { id: 'sess-child-1' }, // duplicate existing directory id
  ]) {
    const snapBeforeBad = await service.handle(0, 33, { action: 'inspect' })
    delegateHandler = async (params) =>
      makeSummary('sess-child-bad', {
        agentId: params.agentId,
        parentId: params.sessionId,
        ...badOverrides,
      })
    await assert.rejects(
      () =>
        service.handle(0, 34, {
          action: 'delegate',
          version: snapBeforeBad.version,
          agentId: 'codex',
          text: 'Check bad child',
          confirmed: true,
        }),
      { name: 'PreviewError', code: 'conflict' },
    )
    assert.equal(dirSummaries.has('sess-child-bad'), false)
  }

  // 6d. Confirmed host delegation whose directory track fails reports directorySyncFailed without fake session.
  const snapBeforeTrackFail = await service.handle(0, 35, { action: 'inspect' })
  delegateHandler = async (params) =>
    makeSummary('sess-child-track-fail', {
      agentId: params.agentId,
      parentId: params.sessionId,
      title: 'Untracked child',
    })
  trackShouldFail = true
  const syncFailedRes = await service.handle(0, 36, {
    action: 'delegate',
    version: snapBeforeTrackFail.version,
    agentId: 'codex',
    text: 'Delegate with directory error',
    confirmed: true,
  })
  trackShouldFail = false
  delegateHandler = prevDelegateHandler
  assert.deepEqual(syncFailedRes, {
    action: 'delegate',
    agentId: 'codex',
    agentName: 'Codex',
    childTitle: 'Untracked child',
    directorySyncFailed: true,
  })
  assert.equal('session' in syncFailedRes, false)

  // 7. Re-inspect then execute confirmed switchAgent without options/provider/role overrides.
  const piSnap2 = await service.handle(0, 18, { action: 'inspect' })
  const switchRes = await service.handle(0, 19, {
    action: 'switchAgent',
    version: piSnap2.version,
    agentId: 'codex',
    text: 'Take over from here',
    summarize: true,
    confirmed: true,
  })
  assert.deepEqual(switchRes, {
    action: 'switchAgent',
    agentId: 'codex',
    agentName: 'Codex',
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.switchAgent',
    {
      sessionId: 'sess-pi',
      agentId: 'codex',
      content: [{ type: 'text', text: 'Take over from here' }],
      summarize: true,
      language: 'zh-CN',
    },
  ])

  // 8. Push event invalidates cached snapshot and emits { event: 'changed' }.
  const piSnap3 = await service.handle(0, 20, { action: 'inspect' })
  service.receive({ type: 'session.summary', summary: makeSummary('sess-pi') })
  assert.deepEqual(emitted.at(-1), [0, { event: 'changed' }])
  await assert.rejects(
    () =>
      service.handle(0, 21, {
        action: 'switchBranch',
        version: piSnap3.version,
        branchId: 'leaf-2',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // 9. Host RPC error maps to safe code and never leaks secret message.
  const piSnap4 = await service.handle(0, 22, { action: 'inspect' })
  switchAgentHandler = async () => {
    throw makePortError(PortRequestError, {
      code: 'auth_required',
      message: `oauth token expired ${SECRET}`,
    })
  }
  await assert.rejects(
    () =>
      service.handle(0, 23, {
        action: 'switchAgent',
        version: piSnap4.version,
        agentId: 'codex',
        text: 'Try switch',
        confirmed: true,
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'auth_required')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )

  // 10. Closed service rejects all further calls.
  await service.close()
  await assert.rejects(() => service.handle(0, 24, { action: 'inspect' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })

  // 11. Lightweight `branches` action supports direct switching and read-only blocked states.
  const branchOnlyCalls = []
  let archivedBranchesList = [
    makeSummary('sess-pi', { agentId: 'pi', status: 'ready' }),
    makeSummary('sess-codex', { agentId: 'codex', status: 'ready' }),
    makeSummary('sess-archived', {
      agentId: 'pi',
      status: 'closed',
      archivedAt: 1_700_000_020_000,
    }),
  ]
  const branchCtx = {
    ...ctx,
    port: {
      async request(method, params) {
        branchOnlyCalls.push([method, params])
        switch (method) {
          case 'sessions.list':
            return archivedBranchesList
          case 'agents.list':
            return hostAgents
          case 'sessions.branches':
            return await branchesHandler(params)
          case 'sessions.switchBranch':
            return await switchBranchHandler(params)
          default:
            throw new Error(`unexpected host RPC in branch-only test: ${method}`)
        }
      },
    },
  }
  const branchSvc = new HandoffService(branchCtx)
  // Lightweight fetch does NOT call sessions.delegateAgents or sessions.runningWork.
  const lightBranches = await branchSvc.handle(0, 40, { action: 'branches' })
  assert.equal(lightBranches.action, 'branches')
  assert.equal(lightBranches.branches.supported, true)
  assert.equal(lightBranches.branches.branchCount, 2)
  assert.equal(lightBranches.branches.reason, null)
  assert.ok(
    !branchOnlyCalls.some(
      ([method]) => method === 'sessions.delegateAgents' || method === 'sessions.runningWork',
    ),
  )
  // Direct switchBranch works immediately from the lightweight snapshot without prior inspect.
  const directSwitched = await branchSvc.handle(0, 41, {
    action: 'switchBranch',
    version: lightBranches.version,
    branchId: 'leaf-2',
    confirmed: true,
  })
  assert.equal(directSwitched.action, 'switchBranch')
  assert.equal(directSwitched.branchId, 'leaf-2')
  // Archived session still surfaces branch tree read-only with reason 'archived' and blocks switching.
  const archivedBranches = await branchSvc.handle(2, 42, { action: 'branches' })
  assert.equal(archivedBranches.branches.supported, true)
  assert.equal(archivedBranches.branches.reason, 'archived')
  assert.equal(archivedBranches.branches.branchCount, 2)
  await assert.rejects(
    () =>
      branchSvc.handle(2, 43, {
        action: 'switchBranch',
        version: archivedBranches.version,
        branchId: 'leaf-2',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'session_closed' },
  )
  // Non-Pi session reports unsupported without calling sessions.branches.
  const beforeCodexBranch = branchOnlyCalls.length
  const codexBranch = await branchSvc.handle(1, 44, { action: 'branches' })
  assert.equal(codexBranch.branches.supported, false)
  assert.equal(codexBranch.branches.reason, 'unsupported')
  assert.ok(!branchOnlyCalls.slice(beforeCodexBranch).some(([m]) => m === 'sessions.branches'))
  await branchSvc.close()

  // 12. Cross-host delegation: paired host filtering, remote target loading, opt-in context,
  //     explicit permission/worktree params, sessions.dispatchRemote execution, and replay guard.
  const remoteListeners = new Set()
  const remotePortCalls = []
  const dispatchCalls = []
  const crossEmitted = []
  let remoteHosts = [
    {
      id: 'host-mac',
      name: 'Mac Studio',
      platform: 'macOS 15.3',
      version: '0.2.0',
      account: 'acct-1',
      connection: { state: 'online', address: { host: '10.0.0.2', port: 4444 } },
    },
    {
      id: 'host-linux-offline',
      name: 'Build Box',
      platform: 'linux',
      version: '0.2.0',
      account: 'acct-1',
      connection: { state: 'offline' },
    },
    {
      id: 'host-other-account',
      name: 'Foreign Host',
      platform: 'win32',
      version: '0.2.0',
      account: 'acct-other',
      connection: { state: 'online', address: { host: '10.0.0.9', port: 4444 } },
    },
    {
      id: 'host-removed',
      name: 'Old Mac',
      platform: 'darwin',
      version: '0.2.0',
      account: 'acct-1',
      removed: true,
      connection: { state: 'stopped', reason: 'removed' },
    },
  ]
  const fakeRemoteHub = {
    knownHosts: () => remoteHosts,
    port(hostId) {
      return {
        async request(method, params) {
          remotePortCalls.push([hostId, method, params])
          if (hostId !== 'host-mac') throw new PreviewError('agent_unavailable')
          if (method === 'projects.list') {
            return [
              { path: '/Users/dev/kettu', name: 'kettu', missing: false, archivedAt: null },
              { path: '/Users/dev/gone', name: 'gone', missing: true, archivedAt: null },
              {
                path: '/Users/dev/old',
                name: 'old',
                missing: false,
                archivedAt: 1_700_000_000_000,
              },
            ]
          }
          if (method === 'agents.list') {
            return [
              makeAgent('pi', { name: 'Pi Remote', harnessName: 'Pi', state: 'ready' }),
              makeAgent('codex', {
                name: 'Codex Remote',
                harnessName: 'Codex',
                state: 'available',
                signIn: 'required',
              }),
              makeAgent('opencode', {
                name: 'OpenCode',
                harnessName: 'OpenCode',
                state: 'installing',
              }),
              makeAgent('fake-agent', { name: 'Fake', harnessName: 'Fake' }),
            ]
          }
          throw new Error(`unexpected remote RPC ${method}`)
        },
      }
    },
    on(listener) {
      remoteListeners.add(listener)
      return () => remoteListeners.delete(listener)
    },
  }
  const crossCtx = {
    ...ctx,
    emit(id, data) {
      crossEmitted.push([id, data])
    },
    port: {
      async request(method, params) {
        switch (method) {
          case 'sessions.list':
            return [makeSummary('sess-pi', { agentId: 'pi', title: 'Origin Auth Task' })]
          case 'agents.list':
            return hostAgents
          case 'sessions.runningWork':
            return { sessions: [] }
          case 'sessions.delegateAgents':
            return await delegateAgentsHandler(params)
          case 'sessions.branches':
            return await branchesHandler(params)
          case 'sessions.snapshot':
            return {
              session: makeSummary('sess-pi', { agentId: 'pi', title: 'Origin Auth Task' }),
              entries: [
                {
                  kind: 'user',
                  id: 'u1',
                  content: [{ type: 'text', text: 'Investigate OAuth token refresh race' }],
                },
                {
                  kind: 'agent',
                  id: 'a1',
                  markdown: 'Found race condition in refresh lock.',
                },
              ],
            }
          case 'sessions.dispatchRemote':
            dispatchCalls.push(params)
            return {
              delegationId: 'rdel-test-1',
              summary: makeSummary('sess-remote-1', {
                agentId: params.targetAgentId,
                projectPath: params.targetProjectPath ?? '/tmp/scratch',
                title: 'Remote Mac fix',
              }),
            }
          default:
            throw new Error(`unexpected cross-host RPC ${method}`)
        }
      },
    },
  }
  const crossSvc = new HandoffService(crossCtx, {
    remoteHub: fakeRemoteHub,
    accountId: () => 'acct-1',
    selfName: () => 'My Windows PC',
  })

  const crossSnap = await crossSvc.handle(0, 50, { action: 'inspect' })
  assert.equal(crossSnap.crossHost.canDelegate, true)
  assert.equal(crossSnap.crossHost.reason, null)
  // Excludes foreign-account & removed hosts; online sorts before offline.
  assert.deepEqual(
    crossSnap.crossHost.hosts.map((h) => [h.hostId, h.availability, h.selectable]),
    [
      ['host-mac', 'online', true],
      ['host-linux-offline', 'offline', false],
    ],
  )
  assert.ok(crossSnap.crossHost.contextPreview.includes('Origin Auth Task'))
  assert.ok(crossSnap.crossHost.contextPreview.includes('Investigate OAuth token refresh race'))
  assert.ok(!JSON.stringify(crossSnap).includes(SECRET))

  // Load remote target projects & agents.
  const targetData = await crossSvc.handle(0, 51, {
    action: 'crossHostTarget',
    hostId: 'host-mac',
  })
  assert.equal(targetData.action, 'crossHostTarget')
  assert.equal(targetData.hostId, 'host-mac')
  assert.equal(targetData.defaultAgentId, 'pi')
  assert.deepEqual(
    targetData.projects.map((p) => [p.path, p.missing]),
    [
      ['/Users/dev/kettu', false],
      ['/Users/dev/gone', true],
    ],
  )
  assert.deepEqual(
    targetData.agents.map((a) => [a.id, a.state, a.selectable]),
    [
      ['pi', 'ready', true],
      ['codex', 'needs_sign_in', true],
      ['opencode', 'installing', false],
    ],
  )
  assert.ok(!JSON.stringify(targetData).includes(SECRET))

  // Reject offline/unknown host targets, missing project, non-selectable agent, unconfirmed dispatch.
  await assert.rejects(
    () => crossSvc.handle(0, 52, { action: 'crossHostTarget', hostId: 'host-linux-offline' }),
    { name: 'PreviewError', code: 'agent_unavailable' },
  )
  await assert.rejects(
    () => crossSvc.handle(0, 53, { action: 'crossHostTarget', hostId: 'host-other-account' }),
    { name: 'PreviewError', code: 'not_found' },
  )
  await assert.rejects(
    () =>
      crossSvc.handle(0, 54, {
        action: 'crossHostDelegate',
        version: crossSnap.version,
        targetHostId: 'host-mac',
        targetProjectPath: '/Users/dev/gone',
        targetAgentId: 'pi',
        taskText: 'Run tests',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      crossSvc.handle(0, 55, {
        action: 'crossHostDelegate',
        version: crossSnap.version,
        targetHostId: 'host-mac',
        targetProjectPath: '/Users/dev/kettu',
        targetAgentId: 'opencode',
        taskText: 'Run tests',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      crossSvc.handle(0, 56, {
        action: 'crossHostDelegate',
        version: crossSnap.version,
        targetHostId: 'host-mac',
        targetProjectPath: '/Users/dev/kettu',
        targetAgentId: 'pi',
        taskText: 'Run tests',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Confirmed crossHostDelegate without context sends raw task and omits mode when default.
  const dispatched1 = await crossSvc.handle(0, 57, {
    action: 'crossHostDelegate',
    version: crossSnap.version,
    targetHostId: 'host-mac',
    targetProjectPath: '/Users/dev/kettu',
    targetAgentId: 'pi',
    taskText: 'Run macOS build',
    includeContext: false,
    contextText: 'SHOULD NOT BE SENT',
    mode: 'default',
    worktree: true,
    confirmed: true,
  })
  assert.equal(dispatched1.action, 'crossHostDelegate')
  assert.equal(dispatched1.delegationId, 'rdel-test-1')
  assert.equal(dispatched1.targetHostId, 'host-mac')
  assert.equal(dispatched1.targetSessionId, 'sess-remote-1')
  assert.equal(dispatched1.targetTitle, 'Remote Mac fix')
  assert.deepEqual(dispatchCalls.at(-1), {
    originSessionId: 'sess-pi',
    targetHostId: 'host-mac',
    targetHostName: 'Mac Studio',
    targetHostPlatform: 'darwin',
    targetProjectPath: '/Users/dev/kettu',
    targetProjectName: 'kettu',
    targetAgentId: 'pi',
    targetAgentName: 'Pi Remote',
    taskText: 'Run macOS build',
    promptText: 'Run macOS build',
    worktree: true,
    language: 'zh-CN',
  })

  // Replay with stale version fails with conflict.
  await assert.rejects(
    () =>
      crossSvc.handle(0, 58, {
        action: 'crossHostDelegate',
        version: crossSnap.version,
        targetHostId: 'host-mac',
        targetProjectPath: null,
        targetAgentId: 'pi',
        taskText: 'Duplicate replay',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Re-inspect, then dispatch with includeContext: true + full-access + no project (worktree ignored).
  const crossSnap2 = await crossSvc.handle(0, 59, { action: 'inspect' })
  await crossSvc.handle(0, 60, { action: 'crossHostTarget', hostId: 'host-mac' })
  await crossSvc.handle(0, 61, {
    action: 'crossHostDelegate',
    version: crossSnap2.version,
    targetHostId: 'host-mac',
    targetProjectPath: null,
    targetAgentId: 'codex',
    taskText: 'Audit lockfile',
    includeContext: true,
    contextText: 'Edited summary from user',
    mode: 'full-access',
    worktree: true,
    confirmed: true,
  })
  const secondDispatch = dispatchCalls.at(-1)
  assert.equal(secondDispatch.targetProjectPath, null)
  assert.equal(secondDispatch.mode, 'full-access')
  assert.equal('worktree' in secondDispatch, false)
  assert.ok(secondDispatch.promptText.includes('Audit lockfile'))
  assert.ok(
    secondDispatch.promptText.includes('Shared context from My Windows PC (Origin Auth Task):'),
  )
  assert.ok(secondDispatch.promptText.includes('Edited summary from user'))

  // RemoteHub changed event invalidates cached snapshot and emits { event: 'changed' }.
  const crossSnap3 = await crossSvc.handle(0, 62, { action: 'inspect' })
  for (const listener of remoteListeners) listener({ type: 'changed' })
  assert.deepEqual(crossEmitted.at(-1), [0, { event: 'changed' }])
  await assert.rejects(
    () =>
      crossSvc.handle(0, 63, {
        action: 'crossHostDelegate',
        version: crossSnap3.version,
        targetHostId: 'host-mac',
        targetProjectPath: null,
        targetAgentId: 'pi',
        taskText: 'After host change',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await crossSvc.close()

  // Signed-out account and hosts without verified same-account ownership are excluded.
  const signedOutSvc = new HandoffService(crossCtx, {
    remoteHub: {
      knownHosts: () => [
        ...remoteHosts,
        {
          id: 'host-unpaired-no-account',
          name: 'Unpaired Box',
          platform: 'linux',
          version: '0.2.0',
          connection: { state: 'online', address: { host: '10.0.0.10', port: 4444 } },
        },
      ],
      port: fakeRemoteHub.port,
    },
    accountId: () => null,
  })
  const signedOutSnap = await signedOutSvc.handle(0, 64, { action: 'inspect' })
  assert.equal(signedOutSnap.crossHost.canDelegate, false)
  assert.equal(signedOutSnap.crossHost.reason, 'no_hosts')
  assert.deepEqual(signedOutSnap.crossHost.hosts, [])
  await signedOutSvc.close()

  const sameAccountOnlySvc = new HandoffService(crossCtx, {
    remoteHub: {
      knownHosts: () => [
        {
          id: 'host-no-account',
          name: 'Unowned Box',
          platform: 'linux',
          version: '0.2.0',
          connection: { state: 'online', address: { host: '10.0.0.11', port: 4444 } },
        },
      ],
      port: fakeRemoteHub.port,
    },
    accountId: () => 'acct-1',
  })
  const unownedSnap = await sameAccountOnlySvc.handle(0, 65, { action: 'inspect' })
  assert.equal(unownedSnap.crossHost.canDelegate, false)
  assert.equal(unownedSnap.crossHost.reason, 'no_hosts')
  assert.deepEqual(unownedSnap.crossHost.hosts, [])
  await sameAccountOnlySvc.close()

  // Cross-host delegation works while the origin session is actively running, and
  // switchBranch is allowed when running in waitingBackground state (upstream parity).
  const runningSummary = makeSummary('sess-pi', {
    agentId: 'pi',
    title: 'Active Background Task',
    status: 'running',
    phase: 'waiting_background',
  })
  const runningCtx = {
    ...crossCtx,
    recoverySession: (id) =>
      id === 0
        ? {
            id: 'sess-pi',
            status: 'running',
            waitingBackground: true,
            queue: [],
            rewound: null,
          }
        : undefined,
    port: {
      async request(method, params) {
        if (method === 'sessions.list') return [runningSummary]
        if (method === 'sessions.switchBranch') return await switchBranchHandler(params)
        return await crossCtx.port.request(method, params)
      },
    },
  }
  const runningSvc = new HandoffService(runningCtx, {
    remoteHub: fakeRemoteHub,
    accountId: () => 'acct-1',
    selfName: () => 'My Windows PC',
  })
  const runningSnap = await runningSvc.handle(0, 66, { action: 'inspect' })
  assert.equal(runningSnap.session.idle, false)
  assert.equal(runningSnap.switchAgent.canSwitch, false)
  assert.equal(runningSnap.delegate.canDelegate, false)
  assert.equal(runningSnap.crossHost.canDelegate, true)
  assert.equal(runningSnap.branches.reason, null)
  const switchedWhileWaitingBg = await runningSvc.handle(0, 67, {
    action: 'switchBranch',
    version: runningSnap.version,
    branchId: 'leaf-2',
    confirmed: true,
  })
  assert.equal(switchedWhileWaitingBg.action, 'switchBranch')
  assert.equal(switchedWhileWaitingBg.branchId, 'leaf-2')
  await runningSvc.handle(0, 68, { action: 'crossHostTarget', hostId: 'host-mac' })
  const dispatchedWhileRunning = await runningSvc.handle(0, 69, {
    action: 'crossHostDelegate',
    version: switchedWhileWaitingBg.version,
    targetHostId: 'host-mac',
    targetProjectPath: '/Users/dev/kettu',
    targetAgentId: 'pi',
    taskText: 'Parallel remote check',
    confirmed: true,
  })
  assert.equal(dispatchedWhileRunning.action, 'crossHostDelegate')
  assert.equal(dispatchedWhileRunning.targetHostId, 'host-mac')
  await runningSvc.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: handoffMod }, { module: rpcMod }, { module: protoMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-handoff.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), opts),
  ])
  await verifyLiveHandoff(handoffMod.HandoffService, rpcMod.PortRequestError, protoMod.PreviewError)
  console.log('Live handoff checks passed.')
}
